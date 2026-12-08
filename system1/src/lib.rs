//! System 1: the fast skill-selection stage evaluated by `skillvolution-eval`.

#[cfg(feature = "daemon")]
pub mod daemon;
#[cfg(feature = "engine")]
pub mod model;
#[cfg(feature = "protocol")]
pub mod paths;
#[cfg(feature = "protocol")]
pub mod protocol;
