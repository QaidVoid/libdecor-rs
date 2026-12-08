//! Client-side decoration rendering.
//!
//! When the compositor refuses or cannot provide server-side
//! decorations, libdecor draws its own titlebar and drop shadow
//! using SHM-backed subsurfaces. This module owns that state
//! and provides the drawing routines.

use wayland_client::QueueHandle;
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_shm::Format, wl_shm::WlShm,
    wl_shm_pool::WlShmPool, wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
};

use crate::error::Result;
use crate::input::BorderEdge;
use crate::shm::ShmBuffer;
use crate::theme::Palette;

/// Height of the titlebar in surface-local pixels.
pub(crate) const TITLEBAR_HEIGHT: i32 = 32;

/// Thickness of the invisible resize grips around the window.
pub(crate) const BORDER_WIDTH: i32 = 4;

/// Size of the corner hit-zone for diagonal resize, in pixels.
pub(crate) const CORNER_SIZE: i32 = 20;

/// How far the drop shadow extends from the window frame, in pixels.
const SHADOW_RADIUS: i32 = 16;

/// Side length of each titlebar button (close/maximize/minimize).
const BUTTON_SIZE: i32 = 22;

/// Horizontal padding from the right edge of the titlebar.
const BUTTON_RIGHT_PADDING: i32 = 6;

/// Gap between buttons.
const BUTTON_GAP: i32 = 2;

/// Identifies one of the three titlebar buttons.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub(crate) enum ButtonKind {
    /// Close the window.
    Close,
    /// Toggle maximized state.
    Maximize,
    /// Minimize the window.
    Minimize,
}

/// CSD state attached to a frame whose decorations libdecor draws.
pub(crate) struct Decoration {
    /// Drop-shadow subsurface. Stacked above the resize borders and
    /// below the titlebar; click-through via an empty input region so
    /// pointer events on the shadow's footprint still reach the
    /// border surfaces underneath.
    pub(crate) shadow: Subsurface,
    pub(crate) titlebar: Subsurface,
    /// Invisible resize grips: indexed by [`BorderEdge`] in the order
    /// `[Top, Bottom, Left, Right]`.
    pub(crate) borders: [Subsurface; 4],
    /// Colour palette selected from the system theme.
    palette: &'static Palette,
    /// Whether the window currently has keyboard focus.
    pub(crate) active: bool,
    /// Which button (if any) the pointer is currently hovering.
    pub(crate) hover: Option<ButtonKind>,
    /// Which button the user pressed on; releasing on the same button
    /// triggers the action.
    pub(crate) pressed: Option<ButtonKind>,
    /// Which titlebar buttons are visible. Updated each render based on
    /// the client's [`Capabilities`](crate::Capabilities) and the
    /// compositor's [`WmCapabilities`](crate::WmCapabilities).
    pub(crate) buttons: ButtonSet,
    /// Set while the frame's decorations are hidden. Suppresses
    /// rendering so pointer feedback cannot re-attach buffers.
    hidden: bool,
}

/// Bitfield-ish struct describing which titlebar buttons are visible.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) struct ButtonSet {
    pub(crate) close: bool,
    pub(crate) maximize: bool,
    pub(crate) minimize: bool,
}

impl ButtonSet {
    pub(crate) const fn all() -> Self {
        Self {
            close: true,
            maximize: true,
            minimize: true,
        }
    }

    fn visible_right_to_left(self) -> impl Iterator<Item = ButtonKind> {
        [
            (self.close, ButtonKind::Close),
            (self.maximize, ButtonKind::Maximize),
            (self.minimize, ButtonKind::Minimize),
        ]
        .into_iter()
        .filter_map(|(show, k)| show.then_some(k))
    }
}

/// A single decoration subsurface.
pub(crate) struct Subsurface {
    pub(crate) wl_surface: WlSurface,
    pub(crate) wl_subsurface: WlSubsurface,
    pub(crate) current: Option<RenderedBuffer>,
    pub(crate) width: i32,
    pub(crate) height: i32,
}

/// A live wl_shm-backed `wl_buffer` together with its mmap and pool.
pub(crate) struct RenderedBuffer {
    pub(crate) shm: ShmBuffer,
    pub(crate) pool: WlShmPool,
    pub(crate) buffer: WlBuffer,
}

impl Decoration {
    pub(crate) fn new(
        compositor: &WlCompositor,
        subcompositor: &WlSubcompositor,
        parent: &WlSurface,
        qh: &QueueHandle<crate::inner::Inner>,
        palette: &'static Palette,
    ) -> Self {
        let shadow = make_subsurface(compositor, subcompositor, parent, qh);
        let empty_region = compositor.create_region(qh, ());
        shadow.wl_surface.set_input_region(Some(&empty_region));
        shadow.wl_surface.commit();
        empty_region.destroy();

        let borders = [
            make_subsurface(compositor, subcompositor, parent, qh),
            make_subsurface(compositor, subcompositor, parent, qh),
            make_subsurface(compositor, subcompositor, parent, qh),
            make_subsurface(compositor, subcompositor, parent, qh),
        ];
        for border in &borders {
            border.wl_subsurface.place_below(&shadow.wl_surface);
        }

        let titlebar = make_subsurface(compositor, subcompositor, parent, qh);

        Self {
            shadow,
            titlebar,
            borders,
            palette,
            active: false,
            hover: None,
            pressed: None,
            buttons: ButtonSet::all(),
            hidden: false,
        }
    }

    pub(crate) fn destroy(self) {
        for sub in std::iter::once(self.shadow)
            .chain(self.borders)
            .chain(std::iter::once(self.titlebar))
        {
            if let Some(rb) = sub.current {
                rb.buffer.destroy();
                rb.pool.destroy();
            }
            sub.wl_subsurface.destroy();
            sub.wl_surface.destroy();
        }
    }

    /// Surface id for the titlebar (used for pointer-event routing).
    pub(crate) fn titlebar_surface_id(&self) -> ObjectId {
        use wayland_client::Proxy;
        self.titlebar.wl_surface.id()
    }

    /// Surface id for the border at the given edge.
    pub(crate) fn border_surface_id(&self, edge: BorderEdge) -> ObjectId {
        use wayland_client::Proxy;
        self.borders[edge_index(edge)].wl_surface.id()
    }

    /// Re-layout all subsurfaces for the given content area and redraw
    /// each. Should be called from `Frame::commit` once the content
    /// width and height are known.
    pub(crate) fn render(
        &mut self,
        shm: &WlShm,
        qh: &QueueHandle<crate::inner::Inner>,
        content_width: i32,
        content_height: i32,
        title: Option<&str>,
    ) -> Result<()> {
        if self.hidden || content_width <= 0 || content_height <= 0 {
            return Ok(());
        }

        let pal = self.palette;

        let frame_w = content_width;
        let frame_h = TITLEBAR_HEIGHT + content_height;
        let shadow_w = frame_w + 2 * SHADOW_RADIUS;
        let shadow_h = frame_h + 2 * SHADOW_RADIUS;

        self.shadow
            .wl_subsurface
            .set_position(-SHADOW_RADIUS, -TITLEBAR_HEIGHT - SHADOW_RADIUS);
        render_subsurface(
            &mut self.shadow,
            shm,
            qh,
            shadow_w,
            shadow_h,
            Format::Argb8888,
            |pixels, w, h| {
                draw_box_shadow(
                    pixels,
                    w,
                    h,
                    SHADOW_RADIUS,
                    SHADOW_RADIUS,
                    frame_w,
                    frame_h,
                    pal.shadow_peak_alpha,
                );
            },
        )?;

        let (active, hover, pressed, buttons) =
            (self.active, self.hover, self.pressed, self.buttons);

        self.titlebar
            .wl_subsurface
            .set_position(0, -TITLEBAR_HEIGHT);
        render_subsurface(
            &mut self.titlebar,
            shm,
            qh,
            content_width,
            TITLEBAR_HEIGHT,
            Format::Argb8888,
            |pixels, w, h| draw_titlebar(pixels, w, h, active, hover, pressed, buttons, title, pal),
        )?;

        let h_span = content_width + 2 * BORDER_WIDTH;
        let v_span = TITLEBAR_HEIGHT + content_height;

        self.borders[edge_index(BorderEdge::Top)]
            .wl_subsurface
            .set_position(-BORDER_WIDTH, -TITLEBAR_HEIGHT - BORDER_WIDTH);
        render_invisible_border(
            &mut self.borders[edge_index(BorderEdge::Top)],
            shm,
            qh,
            h_span,
            BORDER_WIDTH,
        )?;

        self.borders[edge_index(BorderEdge::Bottom)]
            .wl_subsurface
            .set_position(-BORDER_WIDTH, content_height);
        render_invisible_border(
            &mut self.borders[edge_index(BorderEdge::Bottom)],
            shm,
            qh,
            h_span,
            BORDER_WIDTH,
        )?;

        self.borders[edge_index(BorderEdge::Left)]
            .wl_subsurface
            .set_position(-BORDER_WIDTH, -TITLEBAR_HEIGHT);
        render_invisible_border(
            &mut self.borders[edge_index(BorderEdge::Left)],
            shm,
            qh,
            BORDER_WIDTH,
            v_span,
        )?;

        self.borders[edge_index(BorderEdge::Right)]
            .wl_subsurface
            .set_position(content_width, -TITLEBAR_HEIGHT);
        render_invisible_border(
            &mut self.borders[edge_index(BorderEdge::Right)],
            shm,
            qh,
            BORDER_WIDTH,
            v_span,
        )?;

        Ok(())
    }

    /// Detach every buffer so no decoration is drawn or receives input.
    /// Rendering stays suppressed until [`show`](Self::show) is called.
    pub(crate) fn hide(&mut self) {
        if self.hidden {
            return;
        }
        self.hidden = true;
        self.hover = None;
        self.pressed = None;
        for sub in std::iter::once(&mut self.shadow)
            .chain(self.borders.iter_mut())
            .chain(std::iter::once(&mut self.titlebar))
        {
            sub.wl_surface.attach(None, 0, 0);
            sub.wl_surface.commit();
            if let Some(rb) = sub.current.take() {
                rb.buffer.destroy();
                rb.pool.destroy();
            }
            sub.width = 0;
            sub.height = 0;
        }
    }

    /// Allow rendering again after [`hide`](Self::hide).
    pub(crate) fn show(&mut self) {
        self.hidden = false;
    }

    /// Hit-test a titlebar-local pointer position against the buttons.
    pub(crate) fn hit_test(&self, x: f64, y: f64) -> Option<ButtonKind> {
        if y < 0.0 || y > TITLEBAR_HEIGHT as f64 {
            return None;
        }
        for (idx, kind) in self.buttons.visible_right_to_left().enumerate() {
            let bx = button_x(self.titlebar.width, idx as i32);
            if x >= bx as f64 && x < (bx + BUTTON_SIZE) as f64 {
                let by = (TITLEBAR_HEIGHT - BUTTON_SIZE) / 2;
                if y >= by as f64 && y < (by + BUTTON_SIZE) as f64 {
                    return Some(kind);
                }
            }
        }
        None
    }
}

pub(crate) fn edge_index(edge: BorderEdge) -> usize {
    match edge {
        BorderEdge::Top => 0,
        BorderEdge::Bottom => 1,
        BorderEdge::Left => 2,
        BorderEdge::Right => 3,
    }
}

fn make_subsurface(
    compositor: &WlCompositor,
    subcompositor: &WlSubcompositor,
    parent: &WlSurface,
    qh: &QueueHandle<crate::inner::Inner>,
) -> Subsurface {
    let wl_surface = compositor.create_surface(qh, ());
    let wl_subsurface = subcompositor.get_subsurface(&wl_surface, parent, qh, ());
    wl_subsurface.set_sync();
    Subsurface {
        wl_surface,
        wl_subsurface,
        current: None,
        width: 0,
        height: 0,
    }
}

/// Stage `paint` into the subsurface's buffer and attach + damage, but
/// do not commit. The caller is responsible for any further surface
/// state (such as `set_input_region`) and the final `commit`.
fn paint_subsurface<F>(
    sub: &mut Subsurface,
    shm: &WlShm,
    qh: &QueueHandle<crate::inner::Inner>,
    width: i32,
    height: i32,
    format: Format,
    paint: F,
) -> Result<()>
where
    F: FnOnce(&mut [u32], i32, i32),
{
    if width <= 0 || height <= 0 {
        return Ok(());
    }

    let needs_realloc = sub
        .current
        .as_ref()
        .map(|_| sub.width != width || sub.height != height)
        .unwrap_or(true);

    if needs_realloc {
        if let Some(rb) = sub.current.take() {
            rb.buffer.destroy();
            rb.pool.destroy();
        }
        let stride = width * 4;
        let len = (stride * height) as usize;
        let buffer_shm = ShmBuffer::new(len)?;
        let pool = shm.create_pool(buffer_shm.as_fd(), len as i32, qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, format, qh, ());
        sub.current = Some(RenderedBuffer {
            shm: buffer_shm,
            pool,
            buffer,
        });
        sub.width = width;
        sub.height = height;
    }

    let rb = sub.current.as_mut().unwrap();
    paint(rb.shm.as_pixels(), width, height);
    sub.wl_surface.attach(Some(&rb.buffer), 0, 0);
    sub.wl_surface.damage_buffer(0, 0, width, height);
    Ok(())
}

fn render_subsurface<F>(
    sub: &mut Subsurface,
    shm: &WlShm,
    qh: &QueueHandle<crate::inner::Inner>,
    width: i32,
    height: i32,
    format: Format,
    paint: F,
) -> Result<()>
where
    F: FnOnce(&mut [u32], i32, i32),
{
    paint_subsurface(sub, shm, qh, width, height, format, paint)?;
    if width > 0 && height > 0 {
        sub.wl_surface.commit();
    }
    Ok(())
}

fn render_invisible_border(
    sub: &mut Subsurface,
    shm: &WlShm,
    qh: &QueueHandle<crate::inner::Inner>,
    width: i32,
    height: i32,
) -> Result<()> {
    if width <= 0 || height <= 0 {
        return Ok(());
    }
    paint_subsurface(
        sub,
        shm,
        qh,
        width,
        height,
        Format::Argb8888,
        |pixels, _w, _h| pixels.fill(0),
    )?;
    sub.wl_surface.commit();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_box_shadow(
    pixels: &mut [u32],
    width: i32,
    height: i32,
    frame_x: i32,
    frame_y: i32,
    frame_w: i32,
    frame_h: i32,
    peak_alpha: u32,
) {
    pixels.fill(0);
    let r = SHADOW_RADIUS as f32;
    let peak = peak_alpha as f32;
    let x0 = frame_x;
    let y0 = frame_y;
    let x1 = frame_x + frame_w;
    let y1 = frame_y + frame_h;
    for y in 0..height {
        for x in 0..width {
            let dx = (x0 - x).max(0).max(x - x1) as f32;
            let dy = (y0 - y).max(0).max(y - y1) as f32;
            if dx == 0.0 && dy == 0.0 {
                continue;
            }
            let dist = (dx * dx + dy * dy).sqrt();
            if dist >= r {
                continue;
            }
            let t = 1.0 - dist / r;
            let alpha = (t * peak).round() as u32;
            let idx = (y * width + x) as usize;
            pixels[idx] = premultiplied_black(alpha);
        }
    }
}

fn premultiplied_black(alpha: u32) -> u32 {
    (alpha & 0xff) << 24
}

/// Compute the left edge of the `idx`-th button. Buttons are laid out
/// right-to-left as [Minimize, Maximize, Close].
fn button_x(width: i32, idx: i32) -> i32 {
    let right_edge = width - BUTTON_RIGHT_PADDING;
    right_edge - (idx + 1) * BUTTON_SIZE - idx * BUTTON_GAP
}

/// Paint the titlebar background, title text, and visible buttons.
#[allow(clippy::too_many_arguments)]
fn draw_titlebar(
    pixels: &mut [u32],
    width: i32,
    height: i32,
    active: bool,
    hover: Option<ButtonKind>,
    pressed: Option<ButtonKind>,
    buttons: ButtonSet,
    title: Option<&str>,
    pal: &Palette,
) {
    let (bar_color, fg, hover_color, pressed_color, close_pressed) = if active {
        (
            pal.titlebar_active,
            pal.title_fg_active,
            pal.button_hover_active,
            pal.button_pressed_active,
            pal.close_pressed_active,
        )
    } else {
        (
            pal.titlebar_inactive,
            pal.title_fg_inactive,
            pal.button_hover_inactive,
            pal.button_pressed_inactive,
            pal.close_pressed_inactive,
        )
    };

    fill_rect(pixels, width, 0, 0, width, height, bar_color);

    if let Some(title) = title.filter(|s| !s.is_empty()) {
        let font_size = 14.0;
        let measured = crate::font::measure(title, font_size);
        let visible_count = buttons.visible_right_to_left().count() as i32;
        let buttons_left = if visible_count > 0 {
            button_x(width, visible_count - 1)
        } else {
            width
        };
        let available = (buttons_left - 12).max(0);
        if measured > 0 && available > 0 {
            let x = ((width - measured) / 2).clamp(12, available.saturating_sub(measured).max(12));
            let y_baseline = (height + (font_size * 0.7) as i32) / 2;
            crate::font::draw_text(pixels, width, height, x, y_baseline, font_size, title, fg);
        }
    }

    for (idx, kind) in buttons.visible_right_to_left().enumerate() {
        let bx = button_x(width, idx as i32);
        let by = (height - BUTTON_SIZE) / 2;
        let bg = if pressed == Some(kind) {
            if kind == ButtonKind::Close {
                close_pressed
            } else {
                pressed_color
            }
        } else if hover == Some(kind) {
            hover_color
        } else {
            bar_color
        };
        fill_rect(pixels, width, bx, by, BUTTON_SIZE, BUTTON_SIZE, bg);
        draw_icon(pixels, width, bx, by, BUTTON_SIZE, kind, fg);
    }
}

fn fill_rect(pixels: &mut [u32], stride: i32, x: i32, y: i32, w: i32, h: i32, color: u32) {
    let stride = stride as usize;
    let total = pixels.len();
    let x0 = x.max(0) as usize;
    let y0 = y.max(0) as usize;
    let x1 = (x + w).min(stride as i32) as usize;
    let y1 = ((y + h) as usize).min(total / stride.max(1));
    for row in y0..y1 {
        let start = row * stride + x0;
        let end = row * stride + x1;
        pixels[start..end].fill(color);
    }
}

fn put_pixel(pixels: &mut [u32], stride: i32, x: i32, y: i32, color: u32) {
    if x < 0 || y < 0 || x >= stride {
        return;
    }
    let stride = stride as usize;
    let idx = (y as usize) * stride + (x as usize);
    if idx < pixels.len() {
        pixels[idx] = color;
    }
}

fn draw_line(
    pixels: &mut [u32],
    stride: i32,
    mut x0: i32,
    mut y0: i32,
    x1: i32,
    y1: i32,
    color: u32,
) {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        put_pixel(pixels, stride, x0, y0, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

fn draw_rect_outline(pixels: &mut [u32], stride: i32, x: i32, y: i32, w: i32, h: i32, color: u32) {
    draw_line(pixels, stride, x, y, x + w - 1, y, color);
    draw_line(pixels, stride, x, y + h - 1, x + w - 1, y + h - 1, color);
    draw_line(pixels, stride, x, y, x, y + h - 1, color);
    draw_line(pixels, stride, x + w - 1, y, x + w - 1, y + h - 1, color);
}

fn draw_icon(
    pixels: &mut [u32],
    stride: i32,
    bx: i32,
    by: i32,
    size: i32,
    kind: ButtonKind,
    color: u32,
) {
    let inset = size / 4;
    let x0 = bx + inset;
    let y0 = by + inset;
    let x1 = bx + size - 1 - inset;
    let y1 = by + size - 1 - inset;

    match kind {
        ButtonKind::Close => {
            draw_line(pixels, stride, x0, y0, x1, y1, color);
            draw_line(pixels, stride, x0 + 1, y0, x1 + 1, y1, color);
            draw_line(pixels, stride, x0, y1, x1, y0, color);
            draw_line(pixels, stride, x0 + 1, y1, x1 + 1, y0, color);
        }
        ButtonKind::Maximize => {
            draw_rect_outline(pixels, stride, x0, y0, x1 - x0, y1 - y0, color);
            draw_line(pixels, stride, x0 + 1, y0 + 1, x1 - 1, y0 + 1, color);
        }
        ButtonKind::Minimize => {
            draw_line(pixels, stride, x0, y1, x1, y1, color);
            draw_line(pixels, stride, x0, y1 - 1, x1, y1 - 1, color);
        }
    }
}
