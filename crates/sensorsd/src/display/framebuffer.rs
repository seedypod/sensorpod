//! The picture in memory. Screens are drawn here first and the finished
//! frame goes to the panel in one write, so the panel never shows a
//! half-drawn screen, and the same frames can be checked in tests and saved
//! as images without a panel.

use std::convert::Infallible;

use embedded_graphics::pixelcolor::{Rgb565, Rgb888};
use embedded_graphics::prelude::*;

#[derive(Clone, PartialEq, Eq)]
pub struct Framebuffer {
    size: Size,
    pixels: Vec<Rgb565>,
    clipped: usize,
}

impl Framebuffer {
    pub fn new(size: Size) -> Self {
        Self {
            size,
            pixels: vec![Rgb565::BLACK; (size.width * size.height) as usize],
            clipped: 0,
        }
    }

    /// Row by row from the top left.
    pub fn pixels(&self) -> &[Rgb565] {
        &self.pixels
    }

    pub fn pixel(&self, at: Point) -> Option<Rgb565> {
        self.index(at).map(|i| self.pixels[i])
    }

    /// How many pixels were drawn outside the frame and dropped. A layout
    /// that fits draws none.
    pub fn clipped(&self) -> usize {
        self.clipped
    }

    /// The frame as 8-bit RGB triples, for saving as an image.
    pub fn to_rgb888(&self) -> Vec<u8> {
        self.pixels
            .iter()
            .flat_map(|&p| {
                let c = Rgb888::from(p);
                [c.r(), c.g(), c.b()]
            })
            .collect()
    }

    fn index(&self, at: Point) -> Option<usize> {
        let (x, y) = (u32::try_from(at.x).ok()?, u32::try_from(at.y).ok()?);
        (x < self.size.width && y < self.size.height).then(|| (y * self.size.width + x) as usize)
    }
}

/// The pixels are left out: a failed comparison shouldn't print 54,400 of them.
impl std::fmt::Debug for Framebuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let lit = self.pixels.iter().filter(|&&p| p != Rgb565::BLACK).count();
        write!(
            f,
            "Framebuffer({}x{}, {lit} lit)",
            self.size.width, self.size.height
        )
    }
}

impl OriginDimensions for Framebuffer {
    fn size(&self) -> Size {
        self.size
    }
}

impl DrawTarget for Framebuffer {
    type Color = Rgb565;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Infallible>
    where
        I: IntoIterator<Item = Pixel<Rgb565>>,
    {
        for Pixel(at, color) in pixels {
            match self.index(at) {
                Some(i) => self.pixels[i] = color,
                None => self.clipped += 1,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};

    use super::*;

    #[test]
    fn pixels_land_where_they_are_drawn_and_outside_ones_are_counted() {
        let mut frame = Framebuffer::new(Size::new(4, 3));
        Rectangle::new(Point::new(2, 1), Size::new(4, 1))
            .into_styled(PrimitiveStyle::with_fill(Rgb565::RED))
            .draw(&mut frame)
            .unwrap();
        assert_eq!(frame.pixel(Point::new(2, 1)), Some(Rgb565::RED));
        assert_eq!(frame.pixel(Point::new(3, 1)), Some(Rgb565::RED));
        assert_eq!(frame.pixel(Point::new(1, 1)), Some(Rgb565::BLACK));
        assert_eq!(frame.pixel(Point::new(4, 1)), None);
        assert_eq!(frame.clipped(), 2);
        assert_eq!(frame.pixels().len(), 12);
        assert_eq!(&frame.to_rgb888()[18..21], [255, 0, 0]);
    }
}
