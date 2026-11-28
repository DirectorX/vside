//! Native underlay geometry uses logical top-left GPUI coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
impl Rect {
    fn valid(self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite())
            && self.width > 0.
            && self.height > 0.
    }
    #[cfg(any(test, target_os = "macos"))]
    pub(super) fn cocoa(self, bounds: Self, flipped: bool) -> Self {
        Self {
            x: bounds.x + self.x,
            y: bounds.y
                + if flipped {
                    self.y
                } else {
                    bounds.height - self.y - self.height
                },
            ..self
        }
    }
    #[cfg(test)]
    pub(super) fn to_gpui(self, bounds: Self, flipped: bool) -> Self {
        Self {
            x: self.x - bounds.x,
            y: if flipped {
                self.y - bounds.y
            } else {
                bounds.y + bounds.height - self.y - self.height
            },
            ..self
        }
    }
    fn intersect(self, other: Self) -> Option<Self> {
        if !self.valid() || !other.valid() {
            return None;
        }
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let rect = Self {
            x,
            y,
            width: (self.x + self.width).min(other.x + other.width) - x,
            height: (self.y + self.height).min(other.y + other.height) - y,
        };
        rect.valid().then_some(rect)
    }
}
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SurfaceUniforms {
    pub image: [f32; 4],
    pub source: [f32; 4],
    pub viewport: [f32; 4],
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Geometry {
    pub visible: Rect,
    pub pixels: (usize, usize),
    pub uniforms: SurfaceUniforms,
}
impl Geometry {
    pub(super) fn new(
        canvas: Rect,
        clip: Rect,
        image: Rect,
        source: Rect,
        scale: f64,
    ) -> Option<Self> {
        let visible = canvas.intersect(clip)?;
        if !image.valid()
            || !source.valid()
            || source.x < 0.
            || source.y < 0.
            || source.x + source.width > 1. + 1e-9
            || source.y + source.height > 1. + 1e-9
            || !scale.is_finite()
            || !(0.5..=8.).contains(&scale)
        {
            return None;
        }
        let width = (visible.width * scale).ceil();
        let height = (visible.height * scale).ceil();
        if !(1. ..=16384.).contains(&width) || !(1. ..=16384.).contains(&height) {
            return None;
        }
        let pixels = (width as usize, height as usize);
        // Two RGBA16Float drawables, bounded separately from source textures.
        if pixels.0.checked_mul(pixels.1)?.checked_mul(16)? > 256 * 1024 * 1024 {
            return None;
        }
        let uniforms = SurfaceUniforms {
            image: [
                ((image.x - visible.x) / visible.width) as f32,
                ((image.y - visible.y) / visible.height) as f32,
                (image.width / visible.width) as f32,
                (image.height / visible.height) as f32,
            ],
            source: [
                source.x as f32,
                source.y as f32,
                source.width as f32,
                source.height as f32,
            ],
            viewport: [width as f32, height as f32, 0., 0.],
        };
        if uniforms.image.iter().any(|v| !v.is_finite())
            || uniforms.image[2] <= 0.
            || uniforms.image[3] <= 0.
        {
            return None;
        }
        Some(Self {
            visible,
            pixels,
            uniforms,
        })
    }
    #[cfg(test)]
    fn source_at(self, x: f64, y: f64) -> Option<(f64, f64)> {
        if x < self.visible.x
            || y < self.visible.y
            || x > self.visible.x + self.visible.width
            || y > self.visible.y + self.visible.height
        {
            return None;
        }
        let p = &self.uniforms;
        let u = ((x - self.visible.x) / self.visible.width - f64::from(p.image[0]))
            / f64::from(p.image[2]);
        let v = ((y - self.visible.y) / self.visible.height - f64::from(p.image[1]))
            / f64::from(p.image[3]);
        if !(0. ..=1.).contains(&u) || !(0. ..=1.).contains(&v) {
            return None;
        }
        Some((
            f64::from(p.source[0]) + u * f64::from(p.source[2]),
            f64::from(p.source[1]) + v * f64::from(p.source[3]),
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const FULL: Rect = Rect {
        x: 0.,
        y: 0.,
        width: 1.,
        height: 1.,
    };
    #[test]
    fn clipping_zoom_scroll_crop_and_retina_preserve_source_coordinates() {
        let canvas = Rect {
            x: 10.,
            y: 20.,
            width: 600.,
            height: 400.,
        };
        let image = Rect {
            x: -90.,
            y: -30.,
            width: 1200.,
            height: 800.,
        };
        let crop = Rect {
            x: 0.1,
            y: 0.2,
            width: 0.8,
            height: 0.6,
        };
        let clip = Rect {
            x: 30.,
            y: 40.,
            width: 200.,
            height: 180.,
        };
        let g = Geometry::new(canvas, clip, image, crop, 2.).unwrap();
        assert_eq!(g.visible, clip);
        assert_eq!(g.pixels, (400, 360));
        let (u, v) = g.source_at(30., 40.).unwrap();
        assert!((u - (0.1 + 120. / 1200. * 0.8)).abs() < 1e-7);
        assert!((v - (0.2 + 70. / 800. * 0.6)).abs() < 1e-7);
        let fit = Rect {
            x: 110.,
            y: 20.,
            width: 400.,
            height: 400.,
        };
        let g = Geometry::new(canvas, canvas, fit, FULL, 1.).unwrap();
        assert!(g.source_at(20., 200.).is_none());
        let (u, v) = g.source_at(310., 220.).unwrap();
        assert!((u - 0.5).abs() < 1e-7 && (v - 0.5).abs() < 1e-7);
    }
    #[test]
    fn cocoa_conversion_handles_unflipped_gpui_views_and_nonzero_bounds_origins() {
        let canvas = Rect {
            x: 0.,
            y: 70.,
            width: 800.,
            height: 398.,
        };
        let bounds = Rect {
            x: 5.,
            y: 7.,
            width: 800.,
            height: 500.,
        };
        assert_eq!(
            canvas.cocoa(bounds, false),
            Rect {
                x: 5.,
                y: 39.,
                width: 800.,
                height: 398.
            }
        );
        assert_eq!(canvas.cocoa(bounds, false).to_gpui(bounds, false), canvas);
        assert_eq!(canvas.cocoa(bounds, true).to_gpui(bounds, true), canvas);
        assert_eq!(
            canvas.cocoa(bounds, true),
            Rect {
                x: 5.,
                y: 77.,
                width: 800.,
                height: 398.
            }
        );
    }
    #[test]
    fn invalid_or_empty_bounds_never_request_drawables() {
        let r = Rect {
            x: 0.,
            y: 0.,
            width: 100.,
            height: 100.,
        };
        for scale in [0., f64::NAN, 9.] {
            assert!(Geometry::new(r, r, r, FULL, scale).is_none());
        }
        assert!(Geometry::new(r, Rect { x: 200., ..r }, r, FULL, 1.).is_none());
        assert!(Geometry::new(r, r, Rect { width: 0., ..r }, FULL, 1.).is_none());
        assert!(Geometry::new(r, r, r, Rect { x: 0.5, ..FULL }, 1.).is_none());
        assert_eq!(std::mem::size_of::<SurfaceUniforms>(), 48);
    }
}
