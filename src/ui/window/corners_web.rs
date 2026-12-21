//! Rounded corners in the browser build: a page is not a window, so nothing is rounded or erased.
//! The native module is `corners.rs` (its wgpu objects are not `Send` in a threaded page build).

use eframe::egui;
use eframe::egui_wgpu::RenderState;

/// The corner radius, in points, as on native targets.
pub const WINDOW_CORNER_RADIUS: f32 = 10.0;

/// Never: a page has no window corners.
pub const fn corners_wanted(_rounded: bool, _maximized: bool, _fullscreen: bool) -> bool {
    false
}

/// Nothing to erase in a page.
pub fn erase(_ctx: &egui::Context, _radius_points: f32) {}

/// Nothing to install in a page.
pub fn install(_render_state: &RenderState) {}
