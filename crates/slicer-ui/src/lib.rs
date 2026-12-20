//! Desktop user interface for the slicer: the logic behind the window.
//!
//! Everything in this library is plain code without drawing: loading a
//! model and placing it on the plate, building settings, running a slice in
//! the background and mapping the plate to the screen. The window itself
//! (egui) lives in the binary and only calls into these modules, so they
//! can be tested and reused by a later web build.

pub mod brush_cursor;
pub mod calibration;
pub mod camera;
mod circle;
pub mod distance;
pub mod filaments;
mod fill;
pub mod i18n;
pub mod job;
pub mod layer_edit;
pub mod layer_view;
pub mod paint;
pub mod plate;
pub mod plates;
pub mod profiles;
pub mod project;
mod refine;
pub mod scene;
pub mod settings;
pub mod settings_list;
pub mod view;
pub mod wire;
#[cfg(target_arch = "wasm32")]
pub mod worker;
