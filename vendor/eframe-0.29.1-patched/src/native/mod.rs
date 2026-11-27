mod app_icon;
mod epi_integration;
mod event_loop_context;
pub mod run;

/// File storage which can be used by native backends.
#[cfg(feature = "persistence")]
pub mod file_storage;

pub(crate) mod winit_integration;

#[cfg(feature = "glow")]
mod glow_integration;

#[cfg(all(feature = "glow", feature = "accesskit"))]
pub use glow_integration::child_viewport_show_after_accesskit;

#[cfg(feature = "wgpu")]
mod wgpu_integration;
