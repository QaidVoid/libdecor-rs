## 0.1.3 — 2026-12-08

### Bug Fixes

- Leave fullscreen correctly with SDL (#9)
- Honour frame visibility for borderless windows (#8)

### Documentation

- Describe decoration behaviour correctly in crate docs
- Update README for current status

## 0.1.2 — 2026-09-15

### C-api

- Stop passing a second linker version script (#6)

## 0.1.1 — 2026-06-12

### Bug Fixes

- Deliver decoration events without relying on libdecor_dispatch (#4)

## 0.1.0 — 2026-06-01

### Bug Fixes

- CSD rendering, font rendering, improve theme detection
- Discover fonts by walking dirs and bundle Cantarell fallback

### Features

- Ship libdecor-0.so.0 drop-in C ABI shared library
- Draw drop shadows around CSD borders
- Change cursor shape on resize border hover
- Render titlebar title text with ab_glyph
- Implement CSD with titlebar, borders, buttons, and input dispatch
- Add ShmBuffer helper and refactor demo
- Add minimal demo example
- Implement Context and Frame with xdg-shell
- Add error, state, and configuration types


