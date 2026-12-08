//! The messages between a client and the System 1 daemon: one JSON object per line, such as
//! `{"hello":{"version":"0.7.3"}}`. Every request gets exactly one response.
//!
//! Externally tagged on purpose: an internally tagged enum buffers its fields, and with
//! serde_json's `arbitrary_precision` (on in the main crate) buffered numbers no longer
//! deserialize as `f32`.

use serde::{Deserialize, Serialize};

/// An item to score, named by its content hash so the daemon can cache its text and vectors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemRef {
    pub id: String,
    pub version: i64,
    pub hash: String,
}

/// The text of an item the daemon asked for with `NeedTexts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemText {
    pub hash: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    Hello {
        version: String,
    },
    Score {
        query: String,
        items: Vec<ItemRef>,
    },
    /// The answer to `NeedTexts`; the daemon then scores the pending `Score`.
    Texts {
        texts: Vec<ItemText>,
    },
    /// Asks the daemon to exit, whoever else is connected.
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Welcome {
        version: String,
        ready: bool,
    },
    /// `(id, score)` in the order of the request's items.
    Scores {
        scores: Vec<(String, f32)>,
    },
    NeedTexts {
        hashes: Vec<String>,
    },
    Error {
        message: String,
    },
    /// The answer to `Shutdown`; the daemon exits right after sending it.
    Bye,
}
