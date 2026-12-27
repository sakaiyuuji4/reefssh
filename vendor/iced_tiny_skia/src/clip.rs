use crate::core::Rectangle;

// All clips here are non-antialiased, axis-aligned rectangles. Reuse the
// compositor's mask across primitives without clearing a whole window per glyph.
pub(crate) struct Clip<'a> {
    mask: &'a mut tiny_skia::Mask,
    active: Option<[usize; 4]>,
}

impl<'a> Clip<'a> {
    pub fn new(mask: &'a mut tiny_skia::Mask) -> Self {
        Self { mask, active: None }
    }

    pub fn mask(&mut self, bounds: Rectangle) -> &tiny_skia::Mask {
        let rect = pixel_edges(bounds, self.mask.width(), self.mask.height());
        if self.active != Some(rect) {
            if let Some(old) = self.active {
                self.fill(old, 0);
            } else {
                self.mask.clear();
            }
            self.fill(rect, 255);
            self.active = Some(rect);
        }
        self.mask
    }

    fn fill(&mut self, [x, y, right, bottom]: [usize; 4], value: u8) {
        let stride = self.mask.width() as usize;
        let data = self.mask.data_mut();
        for row in y..bottom {
            let offset = row * stride;
            data[offset + x..offset + right].fill(value);
        }
    }
}

// Snap both edges independently, including at fractional display scales.
pub fn pixel_edges(rect: Rectangle, width: u32, height: u32) -> [usize; 4] {
    let x = |v: f32| (v.round() as usize).min(width as usize);
    let y = |v: f32| (v.round() as usize).min(height as usize);
    [
        x(rect.x),
        y(rect.y),
        x(rect.x + rect.width),
        y(rect.y + rect.height),
    ]
}
