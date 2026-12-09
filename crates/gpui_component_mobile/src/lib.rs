//! Layout helpers for windows too narrow for desktop arrangements, such as phones.
//!
//! `gpui-component`'s own render code calls into this crate at the handful of
//! places where a component's layout changes on a narrow window, so that
//! logic common to several components lives in one place instead of being
//! duplicated at each call site.

use gpui::{Pixels, Window, px};

/// Windows narrower than this stack what would otherwise sit side by side.
pub const NARROW_WIDTH: Pixels = px(600.);

/// True when `window` is narrower than [`NARROW_WIDTH`].
pub fn is_narrow(window: &Window) -> bool {
    window.viewport_size().width < NARROW_WIDTH
}

/// Caps `width` so an overlay (a dialog, sheet or notification) never
/// extends past the window's edge, leaving `margin` clear on each side.
pub fn clamp_to_viewport(width: Pixels, available: Pixels, margin: Pixels) -> Pixels {
    width.min(available - margin)
}
