//! Interface-scale-aware spacing tokens on the Fluent 2 4px grid.
//!
//! Values name their size at FluentLogi's 16 px baseline and resolve to rems, so
//! the existing interface-scale setting changes text and spacing together.

use gpui::{Rems, rems};

const BASE_REM_SIZE_IN_PX: f32 = 16.;

/// A finite 4px-grid spacing scale for layout that follows the interface size.
///
/// The variant name is the token's size in pixels at the standard 16 px rem.
/// Fixed geometry such as one-pixel borders and device artwork should continue
/// to use pixels directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DynamicSpacing {
    /// 4 px at standard scale.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "4px Fluent 2 grid token exposed for Milestone 4 layout migration"
        )
    )]
    Base4,
    /// 8 px at standard scale.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "4px Fluent 2 grid token exposed for Milestone 4 layout migration"
        )
    )]
    Base8,
    /// 12 px at standard scale.
    Base12,
    /// 16 px at standard scale.
    Base16,
    /// 20 px at standard scale.
    Base20,
    /// 24 px at standard scale.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "4px Fluent 2 grid token exposed for Milestone 4 layout migration"
        )
    )]
    Base24,
    /// 32 px at standard scale.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "4px Fluent 2 grid token exposed for Milestone 4 layout migration"
        )
    )]
    Base32,
}

impl DynamicSpacing {
    /// Resolve this token in rems so the window's interface scale applies it.
    #[must_use]
    pub const fn rems(self) -> Rems {
        rems(self.base_pixels() / BASE_REM_SIZE_IN_PX)
    }

    const fn base_pixels(self) -> f32 {
        match self {
            Self::Base4 => 4.,
            Self::Base8 => 8.,
            Self::Base12 => 12.,
            Self::Base16 => 16.,
            Self::Base20 => 20.,
            Self::Base24 => 24.,
            Self::Base32 => 32.,
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::*;

    #[test]
    fn tokens_preserve_their_baseline_pixel_values() {
        let cases = [
            (DynamicSpacing::Base4, 4.),
            (DynamicSpacing::Base8, 8.),
            (DynamicSpacing::Base12, 12.),
            (DynamicSpacing::Base16, 16.),
            (DynamicSpacing::Base20, 20.),
            (DynamicSpacing::Base24, 24.),
            (DynamicSpacing::Base32, 32.),
        ];

        for (spacing, expected) in cases {
            assert_eq!(
                spacing.rems().to_pixels(px(BASE_REM_SIZE_IN_PX)),
                px(expected)
            );
            assert!(
                (expected % 4.0).abs() < f32::EPSILON,
                "{spacing:?} must lie on the 4px Fluent 2 grid"
            );
        }
    }
}
