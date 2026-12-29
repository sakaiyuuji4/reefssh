# ReefSSH renderer patch

This directory contains the MIT-licensed source and normalized Cargo manifest from
`iced_tiny_skia` 0.14.1 (crates.io SHA-256
`c267596d742714b1853cc10c3983a367762816fc4836bd3b79f76ce76787d6f8`).
The license is from Iced 0.14.0. The root manifest selects this copy with a
Cargo patch. The implementation stays on the native tiny-skia backend.

* `layer.rs` and `primitive.rs` track old and new shadow extents, compare live
  canvas geometry and group fragmented damage from scrolling lists.
* `lib.rs`, `clip.rs` and `engine.rs` bound shadows to the intersection of the
  layer and the current damage region, reuse rectangular masks and avoid
  rasterizing covered surfaces. The gradient coordinate system is unchanged.
* `engine.rs` clips editor and paragraph glyphs to the visible area even when
  their layout bounds fit. Partially visible lines and glyph overhangs can
  otherwise paint beyond the area cleared on the next scroll.
* `text.rs` intersects glyph bitmaps with the rounded clip in physical pixels.
  This skips offscreen draws on long lines and avoids filling a window-sized
  mask for text. Partial glyphs keep their original texture coordinates.
* `window/compositor.rs` reuses the previous layer snapshot for an unchanged
  single-buffer surface. Window presentation still follows softbuffer.

When updating Iced, run `cargo test --release --locked native::tests::redraw`.
The tests retain pixels between frames, move shadows at multiple display scales
and exercise a populated process manager. Set `REEFSSH_RENDER_DIR` to an
existing writable directory to save the offscreen image and compare updates
with fresh full renders on the same machine. A single full screenshot cannot
reproduce the original stale-shadow bug.
