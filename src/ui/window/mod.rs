//! Window chrome, the tab strip, tab-link menu, the update indicator and the sheet it opens.

pub mod chrome;
pub mod secondary;
#[cfg_attr(target_arch = "wasm32", path = "corners_web.rs")]
pub mod corners;
pub mod tab_bar;
pub mod tab_link_menu;
pub mod update_indicator;
pub mod update_sheet;
