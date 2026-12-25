---
name: ui-gallery
description: Draw every page and state of the desktop app offscreen to PNG files and look at them. Use before and after any visual change to rusplay-app, or when asked for a screenshot of the app.
---

# UI gallery

1. Before the change, `cargo xtask gallery target/gallery-before`. After it, `cargo xtask gallery`
   (writes `target/gallery`). It needs a GPU but no compositor.
2. Read the PNGs of the pages the change touches and their `-compact` variant (860×620). ImageMagick's
   `montage a.png b.png -tile 2x -geometry 1000x+8+8 sheet.png` puts several in one picture.
3. A new page or state gets a `Scene` in `crates/rusplay-app/src/gallery.rs`. Its data is set by a
   `stage_*` method in the `stage.rs` beside that view, never by a real scan, probe or session.
4. `every_scene_draws` lays every scene out in the ordinary test run, so a scene that panics fails
   `cargo xtask test`.
