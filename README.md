# libdecor-rs

A pure-Rust reimplementation of [libdecor], the client-side decoration
library for Wayland.

libdecor-rs has two parts:

- `libdecor-0.so.0`, a drop-in replacement for the upstream libdecor shared
  library. Applications that use libdecor, such as SDL3 and GLFW, load it with
  no changes.
- `libdecor`, a Rust crate with an idiomatic API.

Neither part needs GTK, Cairo, Pango or D-Bus.

[libdecor]: https://gitlab.freedesktop.org/libdecor/libdecor

## Features

- Sets up `xdg_surface` and `xdg_toplevel` for each window.
- Uses `xdg-decoration-unstable-v1` to agree on the decoration mode with the
  compositor. If the compositor draws the decorations, libdecor-rs draws
  nothing.
- Otherwise, draws a small frame: a titlebar with the window title and close,
  maximize and minimize buttons, resize borders and a drop shadow.
- Selects light or dark colors from the desktop theme.
- Sets the cursor shape on the resize borders (`wp_cursor_shape_v1`).
- Draws no frame for borderless and fullscreen windows.
- Includes the Cantarell font for systems that have no usable font, for
  example AppImages and containers.

## Status

libdecor-rs is ready for use. AppImages use it in place of upstream libdecor.

The frame has a simple, fixed look. It does not copy the GNOME (Adwaita)
theme, and it does not load libdecor plugins.

## Usage

### C applications

Build the shared library:

```sh
cargo build --release -p libdecor-c
```

Install `target/release/libdecor_0.so` as `libdecor-0.so.0` in a directory
that the dynamic linker searches. Arch Linux users can use the `PKGBUILD`.

Set `LIBDECOR_FORCE_CSD=1` to always draw the frame, even when the compositor
supports server-side decorations.

### Rust applications

```toml
[dependencies]
libdecor = { git = "https://github.com/QaidVoid/libdecor-rs" }
```

Enable the `system` feature to use the system `libwayland-client` in place of
the pure-Rust Wayland backend.

```rust,no_run
use libdecor::{Context, Event, State};

let mut ctx = Context::connect().unwrap();
let frame_id = ctx.create_frame().unwrap();
{
    let mut frame = ctx.frame(frame_id).unwrap();
    frame.set_title("demo").unwrap();
    frame.map().unwrap();
}

loop {
    ctx.dispatch(None).unwrap();
    while let Some(event) = ctx.poll_event() {
        match event {
            Event::Configure { frame, configuration } => {
                let (w, h) = configuration.content_size().unwrap_or((640, 480));
                let state = State::new(w, h);
                ctx.frame(frame)
                    .unwrap()
                    .commit(&state, Some(&configuration))
                    .unwrap();
                // Attach a buffer to the frame's wl_surface and commit it.
            }
            Event::Close { .. } => return,
            _ => {}
        }
    }
}
```

For a complete program that draws content, see `examples/demo.rs`:

```sh
cargo run --example demo
```

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

The bundled Cantarell font is licensed under the SIL Open Font License 1.1. See
[assets/LICENSE.Cantarell.txt](assets/LICENSE.Cantarell.txt).

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall
be dual licensed as above, without any additional terms or conditions.
