//! Local models: the on-demand installer for `llama-server` and model files.
//!
//! Nothing here starts a server; it only downloads, verifies, unpacks and records
//! files (see the plan, sections 3.2 and 3.5).

pub mod disk;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod fake_http;
pub mod fetch;
pub mod installer;
pub mod legacy;
pub mod lock;
pub mod manifest;
pub mod store;
pub mod unpack;
