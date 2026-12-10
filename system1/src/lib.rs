//! System 1: the fast skill-selection stage evaluated by `skillvolution-eval`.

#[cfg(feature = "protocol")]
pub mod bm25;
#[cfg(feature = "engine")]
pub mod cache;
#[cfg(feature = "engine")]
pub mod calibration;
#[cfg(feature = "engine")]
pub mod chunk;
#[cfg(feature = "daemon")]
pub mod daemon;
#[cfg(feature = "engine")]
pub mod engine;
#[cfg(feature = "engine")]
pub mod features;
#[cfg(feature = "engine")]
pub mod fetch;
#[cfg(feature = "engine")]
pub mod model;
#[cfg(feature = "protocol")]
pub mod paths;
#[cfg(feature = "protocol")]
pub mod protocol;
#[cfg(feature = "engine")]
pub mod store;

/// The version of this crate, kept equal to the main binary's (a root test checks it): the
/// daemon announces it and the client compares it to its own.
#[cfg(feature = "protocol")]
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
