// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Lengths in two units. Views, layouts, events and state are in
//! points and know no monitor. The canvas takes pixels. A paint
//! handler stands between them: it is handed a `Grid` and converts.

/// Device pixels per point: 1 on a plain monitor, 2 on a retina one.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Density(pub f32);

/// A length in points: what a theme, a layout, an event and view
/// state are in. The same on every monitor. A theme file writes it
/// as a plain number.
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd, serde::Deserialize)]
#[serde(transparent)]
pub struct Pt(pub f32);

/// A length in device pixels: what the canvas takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub struct Px(pub f32);

impl Pt {
    /// This length on a monitor of `density`, on the pixel grid: the
    /// nearest whole pixel, and never zero for a length that is not
    /// zero (a hairline stays one pixel wide).
    pub fn px(self, density: Density) -> Px {
        let exact = self.0 * density.0;
        if !exact.is_finite() || exact == 0.0 {
            return Px(exact);
        }
        Px(exact.abs().round().max(1.0).copysign(exact))
    }
}

/// What `Pt` and `Px` share: a length is a number with a unit. It
/// adds to its own kind, scales by a plain number, and the ratio of
/// two lengths is a plain number.
pub trait Length:
    Copy
    + Default
    + PartialEq
    + PartialOrd
    + std::fmt::Debug
    + std::ops::Add<Output = Self>
    + std::ops::Sub<Output = Self>
    + std::ops::Neg<Output = Self>
    + std::ops::Mul<f32, Output = Self>
    + std::ops::Div<f32, Output = Self>
    + std::ops::Div<Self, Output = f32>
{
    const ZERO: Self;
    /// One unit of this length.
    const ONE: Self;

    fn min(self, other: Self) -> Self;
    fn max(self, other: Self) -> Self;
    fn floor(self) -> Self;
    fn ceil(self) -> Self;
    fn round(self) -> Self;
}

macro_rules! length {
    ($unit:ident) => {
        impl $unit {
            pub const ZERO: $unit = $unit(0.0);
            /// The ceiling that means "unbounded".
            pub const MAX: $unit = $unit(f32::MAX);
            pub const INFINITY: $unit = $unit(f32::INFINITY);
            pub const NAN: $unit = $unit(f32::NAN);

            pub fn min(self, other: $unit) -> $unit {
                $unit(self.0.min(other.0))
            }

            pub fn max(self, other: $unit) -> $unit {
                $unit(self.0.max(other.0))
            }

            pub fn clamp(self, min: $unit, max: $unit) -> $unit {
                $unit(self.0.clamp(min.0, max.0))
            }

            pub fn abs(self) -> $unit {
                $unit(self.0.abs())
            }

            pub fn floor(self) -> $unit {
                $unit(self.0.floor())
            }

            pub fn ceil(self) -> $unit {
                $unit(self.0.ceil())
            }

            pub fn round(self) -> $unit {
                $unit(self.0.round())
            }

            pub fn copysign(self, sign: $unit) -> $unit {
                $unit(self.0.copysign(sign.0))
            }

            pub fn is_nan(self) -> bool {
                self.0.is_nan()
            }

            pub fn is_finite(self) -> bool {
                self.0.is_finite()
            }
        }

        impl Length for $unit {
            const ZERO: $unit = $unit(0.0);
            const ONE: $unit = $unit(1.0);

            fn min(self, other: $unit) -> $unit {
                $unit(self.0.min(other.0))
            }

            fn max(self, other: $unit) -> $unit {
                $unit(self.0.max(other.0))
            }

            fn floor(self) -> $unit {
                $unit(self.0.floor())
            }

            fn ceil(self) -> $unit {
                $unit(self.0.ceil())
            }

            fn round(self) -> $unit {
                $unit(self.0.round())
            }
        }

        impl std::ops::Add for $unit {
            type Output = $unit;
            fn add(self, other: $unit) -> $unit {
                $unit(self.0 + other.0)
            }
        }

        impl std::ops::Sub for $unit {
            type Output = $unit;
            fn sub(self, other: $unit) -> $unit {
                $unit(self.0 - other.0)
            }
        }

        impl std::ops::Neg for $unit {
            type Output = $unit;
            fn neg(self) -> $unit {
                $unit(-self.0)
            }
        }

        impl std::ops::Mul<f32> for $unit {
            type Output = $unit;
            fn mul(self, factor: f32) -> $unit {
                $unit(self.0 * factor)
            }
        }

        impl std::ops::Mul<$unit> for f32 {
            type Output = $unit;
            fn mul(self, length: $unit) -> $unit {
                $unit(self * length.0)
            }
        }

        impl std::ops::Div<f32> for $unit {
            type Output = $unit;
            fn div(self, divisor: f32) -> $unit {
                $unit(self.0 / divisor)
            }
        }

        impl std::ops::Div for $unit {
            type Output = f32;
            fn div(self, other: $unit) -> f32 {
                self.0 / other.0
            }
        }

        impl std::ops::AddAssign for $unit {
            fn add_assign(&mut self, other: $unit) {
                self.0 += other.0;
            }
        }

        impl std::ops::SubAssign for $unit {
            fn sub_assign(&mut self, other: $unit) {
                self.0 -= other.0;
            }
        }

        impl std::ops::MulAssign<f32> for $unit {
            fn mul_assign(&mut self, factor: f32) {
                self.0 *= factor;
            }
        }

        impl std::ops::DivAssign<f32> for $unit {
            fn div_assign(&mut self, divisor: f32) {
                self.0 /= divisor;
            }
        }

        impl std::iter::Sum for $unit {
            fn sum<I: Iterator<Item = $unit>>(lengths: I) -> $unit {
                $unit(lengths.map(|length| length.0).sum())
            }
        }

        impl std::fmt::Display for $unit {
            fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(out)
            }
        }
    };
}

length!(Pt);
length!(Px);

/// Where a paint handler stands: the monitor's density and the
/// handler's own origin in window points. Paint is the one place
/// points become pixels, and `Grid` is what it converts with.
///
/// A position converts from its place in the WINDOW, so an edge two
/// neighbours share lands on the same pixel for both, and no gap
/// opens between them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub density: Density,
    pub origin: crate::Point<Pt>,
}

impl Grid {
    /// The pixel column of `x`, counted from the handler's origin.
    pub fn x(self, x: Pt) -> Px {
        self.along(self.origin.x, x)
    }

    /// The pixel row of `y`, counted from the handler's origin.
    pub fn y(self, y: Pt) -> Px {
        self.along(self.origin.y, y)
    }

    pub fn point(self, point: crate::Point<Pt>) -> crate::Point<Px> {
        crate::Point::new(self.x(point.x), self.y(point.y))
    }

    /// `rect` with each edge on its own pixel line. A rect that is not
    /// empty keeps at least one pixel each way, so a hairline thinner
    /// than a pixel is still drawn.
    pub fn rect(self, rect: crate::Rect<Pt>) -> crate::Rect<Px> {
        let (left, top) = (self.x(rect.left), self.y(rect.top));
        let far_edge = |near: Px, far: Px, empty: bool| match empty {
            true => far,
            false => far.max(near + Px(1.0)),
        };
        crate::Rect::new(
            left,
            top,
            far_edge(left, self.x(rect.right), rect.right <= rect.left),
            far_edge(top, self.y(rect.bottom), rect.bottom <= rect.top),
        )
    }

    /// A length with no place of its own (a radius, a stroke width):
    /// the nearest whole pixel, and never zero for a length that is
    /// not zero.
    pub fn length(self, length: Pt) -> Px {
        length.px(self.density)
    }

    /// The grid of a child standing at (`dx`, `dy`) from this origin.
    pub fn translated(self, dx: Pt, dy: Pt) -> Grid {
        Grid {
            density: self.density,
            origin: crate::Point::new(self.origin.x + dx, self.origin.y + dy),
        }
    }

    fn along(self, origin: Pt, offset: Pt) -> Px {
        let scale = self.density.0;
        Px(((origin.0 + offset.0) * scale).round() - (origin.0 * scale).round())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_is_as_many_pixels_as_the_density() {
        assert_eq!(Pt(17.0).px(Density(1.0)), Px(17.0));
        assert_eq!(Pt(17.0).px(Density(2.0)), Px(34.0));
    }

    #[test]
    fn a_conversion_lands_on_the_pixel_grid() {
        assert_eq!(Pt(2.5).px(Density(1.0)), Px(3.0));
        assert_eq!(Pt(17.0).px(Density(1.5)), Px(26.0));
        assert_eq!(Pt(-2.4).px(Density(1.0)), Px(-2.0));
    }

    #[test]
    fn a_hairline_is_never_lost() {
        assert_eq!(Pt(0.5).px(Density(1.0)), Px(1.0));
        assert_eq!(Pt(0.5).px(Density(2.0)), Px(1.0));
        assert_eq!(Pt(-0.2).px(Density(1.0)), Px(-1.0));
        assert_eq!(Pt(0.0).px(Density(2.0)), Px(0.0));
    }

    #[test]
    fn an_open_ceiling_stays_open() {
        assert_eq!(Pt::INFINITY.px(Density(2.0)), Px::INFINITY);
        assert!(Pt::NAN.px(Density(2.0)).is_nan());
    }

    #[test]
    fn neighbours_share_the_pixel_line_of_their_common_edge() {
        // Two 16.5pt rows inside a 33pt parent, on a plain monitor.
        let parent = Grid {
            density: Density(1.0),
            origin: crate::Point::new(Pt(0.0), Pt(10.0)),
        };
        let row = crate::Rect::new(Pt(0.0), Pt(0.0), Pt(40.0), Pt(16.5));
        let first = parent.rect(row);
        let second_grid = parent.translated(Pt(0.0), Pt(16.5));
        let second = second_grid.rect(row);
        let second_top = parent.y(Pt(16.5));
        assert_eq!(first.bottom, second_top, "no gap and no overlap");
        assert_eq!(second_top + second.bottom, parent.y(Pt(33.0)));
    }

    #[test]
    fn a_retina_grid_keeps_half_points_exact() {
        let grid = Grid {
            density: Density(2.0),
            origin: crate::Point::new(Pt(3.5), Pt(0.5)),
        };
        assert_eq!(grid.x(Pt(16.5)), Px(33.0));
        assert_eq!(grid.length(Pt(0.5)), Px(1.0));
    }

    #[test]
    fn a_hairline_thinner_than_a_pixel_keeps_one_pixel() {
        let grid = Grid {
            density: Density(1.0),
            origin: crate::Point::new(Pt::ZERO, Pt::ZERO),
        };
        let hairline = grid.rect(crate::Rect::new(Pt(0.0), Pt(10.0), Pt(40.0), Pt(10.5)));
        assert_eq!((hairline.top, hairline.bottom), (Px(10.0), Px(11.0)));
        let empty = grid.rect(crate::Rect::new(Pt(0.0), Pt(10.0), Pt(40.0), Pt(10.0)));
        assert_eq!(empty.top, empty.bottom);
    }
}
