//! The messages between a client and the System 1 daemon: one JSON object per line, such as
//! `{"hello":{"version":"0.7.3","vault":"/home/me/.skillvolution/skills.db"}}`. Every request
//! gets exactly one response.
//!
//! Externally tagged on purpose: an internally tagged enum buffers its fields, and with
//! serde_json's `arbitrary_precision` (on in the main crate) buffered numbers no longer
//! deserialize as `f32`.

use serde::{Deserialize, Serialize};

/// The vault schema version this build of Skillvolution expects; a test in the main crate keeps
/// it equal to the vault's own, so the daemon can tell a vault it can read from one it cannot.
pub const VAULT_SCHEMA_VERSION: i64 = 11;
/// Bump when the texts embedded for an item change (`item_texts`), so vectors made from the old
/// texts are never reused.
pub const TEXT_VERSION: u32 = 2;
/// The lowest score, as `shown_score` gives it, that counts as a match.
pub const THRESHOLD: f64 = 0.350;
/// The lowest similarity, as `shown_score` gives it, at which a candidate lesson counts as
/// resembling a vault item (`Request::Similar`). Measured by `skillvolution-eval duplicates`.
pub const SIMILAR_THRESHOLD: f64 = 0.859;
/// How much of an item's body is scored.
pub const BODY_CHARS: usize = 2000;

/// The texts System 1 scores for an item: its description with its tags, and the start of its
/// body. The item scores as the best of them. Changing them calls for a new
/// `TEXT_VERSION`.
pub fn item_texts(description: &str, tags: &[String], body: &str) -> Vec<String> {
    let body: String = body.chars().take(BODY_CHARS).collect();
    vec![format!("{description}\n{}", tags.join(" ")), body]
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

/// An item to score: a revision of a skill or agent, whose vectors the daemon reads from the
/// vault.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemRef {
    pub id: String,
    pub version: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// Answered at once; it also starts filling the vectors `vault` lacks, in the background.
    Hello { version: String, vault: String },
    Score {
        query: String,
        vault: String,
        kind: Kind,
        items: Vec<ItemRef>,
    },
    /// How much a candidate resembles each item: `texts` are the candidate's `item_texts`,
    /// which are only embedded, never stored. Answered like `Score`, without a calibration.
    Similar {
        texts: Vec<String>,
        vault: String,
        items: Vec<ItemRef>,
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
    /// `(id, score)` for each distinct id among the request's items, in the order each id first
    /// appears.
    Scores {
        scores: Vec<(String, f32)>,
    },
    /// Some item has no vector yet: the daemon is filling them in the background.
    NotReady,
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
    fn an_item_is_scored_as_its_description_with_tags_and_the_start_of_its_body() {
        let body = "é".repeat(BODY_CHARS + 5);
        let texts = item_texts("Partition data", &["duckdb".into(), "etl".into()], &body);
        assert_eq!(
            texts,
            [
                "Partition data\nduckdb etl".to_owned(),
                "é".repeat(BODY_CHARS)
            ]
        );
    }

    #[test]
    fn score_requests_carry_their_kind() {
        for kind in [Kind::Skill, Kind::Agent] {
            let request = Request::Score {
                query: "q".into(),
                vault: "/v.db".into(),
                kind,
                items: Vec::new(),
            };
            let line = serde_json::to_string(&request).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }
        let agent = r#"{"score":{"query":"q","vault":"/v.db","kind":"agent","items":[]}}"#;
        assert!(matches!(
            serde_json::from_str(agent),
            Ok(Request::Score {
                kind: Kind::Agent,
                ..
            })
        ));
    }

    #[test]
    fn similar_requests_round_trip() {
        let request = Request::Similar {
            texts: vec!["description".into(), "body".into()],
            vault: "/v.db".into(),
            items: vec![ItemRef {
                id: "a".into(),
                version: 2,
            }],
        };
        let line = serde_json::to_string(&request).unwrap();
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        assert!(line.starts_with(r#"{"similar":{"texts":["#), "{line}");
    }

    #[test]
    fn a_score_is_compared_to_the_threshold_as_shown() {
        assert_eq!(shown_score(0.6995), 0.7);
        assert!(shown_score(0.3496) >= THRESHOLD);
        assert!(shown_score(0.3494) < THRESHOLD);
    }
}
