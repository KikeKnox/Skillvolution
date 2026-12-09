//! The messages between a client and the System 1 daemon: one JSON object per line, such as
//! `{"hello":{"version":"0.7.3"}}`. Every request gets exactly one response.
//!
//! Externally tagged on purpose: an internally tagged enum buffers its fields, and with
//! serde_json's `arbitrary_precision` (on in the main crate) buffered numbers no longer
//! deserialize as `f32`.

use serde::{Deserialize, Serialize};

/// The lowest score, as `shown_score` gives it, that counts as a match.
pub const THRESHOLD: f64 = 0.700;
/// How much of an item's body is scored with its description and tags.
pub const BODY_CHARS: usize = 2000;

/// The text System 1 scores for an item: its description, its tags, and the start of its
/// body. Changing it calls for a new `cache::ITEM_TEXT_VERSION`.
pub fn item_text(description: &str, tags: &[String], body: &str) -> String {
    let body: String = body.chars().take(BODY_CHARS).collect();
    format!("{description}\n{}\n{body}", tags.join(" "))
}

/// A score as the search tools show it and compare it to `THRESHOLD`: rounded to 3 decimals.
pub fn shown_score(score: f32) -> f64 {
    (f64::from(score) * 1000.0).round() / 1000.0
}

/// What kind of item a request is about; each kind has its own calibration head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Skill,
    Agent,
}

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
        kind: Kind,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_item_text_is_description_tags_and_the_start_of_the_body() {
        let body = "é".repeat(BODY_CHARS + 5);
        let text = item_text("Partition data", &["duckdb".into(), "etl".into()], &body);
        assert_eq!(
            text,
            format!("Partition data\nduckdb etl\n{}", "é".repeat(BODY_CHARS))
        );
    }

    #[test]
    fn score_requests_carry_their_kind() {
        for kind in [Kind::Skill, Kind::Agent] {
            let request = Request::Score {
                query: "q".into(),
                items: Vec::new(),
                kind,
            };
            let line = serde_json::to_string(&request).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }
        let agent = r#"{"score":{"query":"q","items":[],"kind":"agent"}}"#;
        assert!(matches!(
            serde_json::from_str(agent),
            Ok(Request::Score {
                kind: Kind::Agent,
                ..
            })
        ));
    }

    #[test]
    fn a_score_is_compared_to_the_threshold_as_shown() {
        assert_eq!(shown_score(0.6995), 0.7);
        assert!(shown_score(0.6995) >= THRESHOLD);
        assert!(shown_score(0.6994) < THRESHOLD);
    }
}
