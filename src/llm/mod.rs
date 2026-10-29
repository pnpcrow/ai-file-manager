//! Local models: the on-demand installer for `llama-server` and model files (plan,
//! sections 3.2 and 3.5), and the supervisor that runs the server (sections 3.3, 3.4).

pub mod child;
pub mod disk;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod fake_http;
pub mod fetch;
pub mod installer;
pub mod launch;
pub mod legacy;
pub mod lock;
pub mod manifest;
pub mod store;
pub mod supervisor;
pub mod unpack;
