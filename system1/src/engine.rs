//! The real scorer behind the daemon: granite embeddings of the items, read from the vault,
//! against the chunks of the query.

use crate::{
    calibration::Calibration,
    chunk::chunks,
    daemon::{ItemScorer, Outcome},
    features::ItemSignals,
    fetch::{ModelPin, verify},
    model::{Embedder, granite::Granite},
    protocol::{ItemRef, Kind},
    store::{self, Store},
};
use anyhow::{Result, anyhow, ensure};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    thread,
    time::Duration,
};

/// Items embedded per forward pass: bounds the padding and the memory of a batch.
const EMBED_BATCH: usize = 16;

/// How long a daemon without a verified model waits before trying to load it again.
const LOAD_RETRY: Duration = Duration::from_secs(15);

pub struct ModelScorer {
    /// Set once by the loading thread, only after the model files verified.
    model: Arc<OnceLock<Granite>>,
    /// The name the model's vectors are stored under in the vault.
    model_id: String,
    calibration: Calibration,
}

impl ModelScorer {
    /// Returns at once and loads the model in a thread: until it is loaded `ready` is false
    /// and `score` fails. A missing or unverified model is reported on stderr once and
    /// retried every `LOAD_RETRY`, so a daemon started during a download or before a
    /// `fetch --from` repair becomes ready without a restart.
    pub fn start(pin: &'static ModelPin, model_dir: PathBuf) -> Result<Self> {
        let model = Arc::new(OnceLock::new());
        let slot = Arc::clone(&model);
        thread::spawn(move || {
            let mut reported = false;
            loop {
                match verify(pin, &model_dir).and_then(|()| Granite::load(&model_dir)) {
                    Ok(granite) => {
                        let _ = slot.set(granite);
                        return;
                    }
                    Err(err) if !reported => {
                        eprintln!("System 1 model not available (run `fetch`): {err:#}");
                        reported = true;
                    }
                    Err(_) => {}
                }
                thread::sleep(LOAD_RETRY);
            }
        });
        Self::with_model(pin, model)
    }

    /// Verifies and loads the model now, failing if it cannot: for a one-off command.
    pub fn load(pin: &'static ModelPin, model_dir: &Path) -> Result<Self> {
        verify(pin, model_dir)?;
        let model = OnceLock::new();
        let _ = model.set(Granite::load(model_dir)?);
        Self::with_model(pin, Arc::new(model))
    }

    fn with_model(pin: &ModelPin, model: Arc<OnceLock<Granite>>) -> Result<Self> {
        Ok(Self {
            model,
            model_id: pin.id(),
            calibration: Calibration::embedded()?,
        })
    }

    fn model(&self) -> Result<&Granite> {
        self.model
            .get()
            .ok_or_else(|| anyhow!("the System 1 model is not loaded"))
    }

    /// The vector of each of `texts`, in order, embedded as items are.
    pub fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let model = self.model()?;
        let mut vectors = Vec::with_capacity(texts.len());
        for batch in texts.chunks(EMBED_BATCH) {
            vectors.extend(model.embed(batch)?);
        }
        Ok(vectors)
    }
}

impl ItemScorer for ModelScorer {
    fn ready(&self) -> bool {
        self.model.get().is_some()
    }

    fn backfill(&self, vault: &Path) -> Result<usize> {
        self.model()?;
        store::backfill(vault, &self.model_id, |texts| self.embed(texts))
    }

    fn score(&self, query: &str, vault: &Path, items: &[ItemRef], kind: Kind) -> Result<Outcome> {
        self.model()?;
        let keys: Vec<(String, i64)> = items
            .iter()
            .map(|item| (item.id.clone(), item.version))
            .collect();
        let lookup = Store::vectors(vault, &self.model_id, &keys)?;
        if lookup.missing {
            return Ok(Outcome::NotReady);
        }
        // One entry per text of each item, as `score_vectors` takes them.
        let vectors: Vec<(String, Vec<f32>)> = lookup
            .found
            .into_iter()
            .flat_map(|(id, slots)| slots.into_iter().map(move |vector| (id.clone(), vector)))
            .collect();
        Ok(Outcome::Scores(self.score_vectors(query, &vectors, kind)?))
    }

    fn similar(&self, texts: &[String], vault: &Path, items: &[ItemRef]) -> Result<Outcome> {
        self.model()?;
        let keys: Vec<(String, i64)> = items
            .iter()
            .map(|item| (item.id.clone(), item.version))
            .collect();
        let lookup = Store::vectors(vault, &self.model_id, &keys)?;
        if lookup.missing {
            return Ok(Outcome::NotReady);
        }
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let candidate = self.embed(&texts)?;
        Ok(Outcome::Scores(similarities(&candidate, lookup.found)?))
    }
}

impl ModelScorer {
    /// `(id, score)` for each distinct id, in order of first appearance, from the head of
    /// `kind`. `items` holds one vector per text: an item with several texts scores as the
    /// best of them.
    pub fn score_vectors(
        &self,
        query: &str,
        items: &[(String, Vec<f32>)],
        kind: Kind,
    ) -> Result<Vec<(String, f32)>> {
        let (ids, signals): (Vec<String>, Vec<ItemSignals>) =
            best_per_item(self.chunk_scores(query, items)?)
                .into_iter()
                .map(|(id, chunk_cos)| {
                    (
                        id,
                        ItemSignals {
                            chunk_cos,
                            bm25: 0.0,
                        },
                    )
                })
                .unzip();
        let probabilities = self.calibration.head(kind).scores(&signals);
        Ok(ids.into_iter().zip(probabilities).collect())
    }

    /// `(id, best cosine over the query's chunks)` for each vector, in order: the score
    /// before the calibration. The evaluation fits the calibration on these.
    pub fn raw_scores(
        &self,
        query: &str,
        items: &[(String, Vec<f32>)],
    ) -> Result<Vec<(String, f32)>> {
        let scores = self.chunk_scores(query, items)?;
        Ok(scores
            .into_iter()
            .map(|(id, chunks)| (id, chunks.into_iter().fold(f32::NEG_INFINITY, f32::max)))
            .collect())
    }

    /// `(id, cosine of each chunk of the query)` for each vector, in order.
    pub fn chunk_scores(
        &self,
        query: &str,
        items: &[(String, Vec<f32>)],
    ) -> Result<Vec<(String, Vec<f32>)>> {
        let model = self.model()?;
        let chunks = chunks(query);
        let chunks: Vec<&str> = chunks.iter().map(String::as_str).collect();
        // One forward pass for every chunk: granite embeds a query as it embeds an item.
        let query_vectors = model.embed(&chunks)?;
        Ok(items
            .iter()
            .map(|(id, vector)| {
                let cosines = query_vectors.iter().map(|chunk| dot(chunk, vector));
                (id.clone(), cosines.collect())
            })
            .collect())
    }
}

/// One entry per id, in order of first appearance, with the best cosine of each query chunk
/// over the texts of that id.
fn best_per_item(per_text: Vec<(String, Vec<f32>)>) -> Vec<(String, Vec<f32>)> {
    let mut best: Vec<(String, Vec<f32>)> = Vec::new();
    let mut position: HashMap<String, usize> = HashMap::new();
    for (id, cosines) in per_text {
        match position.get(&id) {
            Some(&at) => {
                for (kept, new) in best[at].1.iter_mut().zip(cosines) {
                    *kept = kept.max(new);
                }
            }
            None => {
                position.insert(id.clone(), best.len());
                best.push((id, cosines));
            }
        }
    }
    best
}

/// How much a candidate resembles an item: the mean of the cosines of their first texts
/// (description with tags) and of their second (start of the body), each a unit vector.
/// Both have exactly the two vectors of `item_texts`, else it is an error.
pub fn similarity(candidate: &[Vec<f32>], item: &[Vec<f32>]) -> Result<f32> {
    ensure!(
        candidate.len() == 2 && item.len() == 2,
        "a similarity takes two vectors per side, got {} and {}",
        candidate.len(),
        item.len()
    );
    Ok(mean_of_slots(
        dot(&candidate[0], &item[0]),
        dot(&candidate[1], &item[1]),
    ))
}

/// The combination of the two slots' cosines that `similarity` uses.
pub fn mean_of_slots(description: f32, body: f32) -> f32 {
    (description + body) / 2.0
}

/// `(id, similarity)` for each distinct id of `items` (id, vectors per text), in order of
/// first appearance; an id with several revisions scores as the most similar of them.
pub fn similarities(
    candidate: &[Vec<f32>],
    items: Vec<(String, Vec<Vec<f32>>)>,
) -> Result<Vec<(String, f32)>> {
    let mut scores: Vec<(String, f32)> = Vec::new();
    for (id, vectors) in items {
        let score = similarity(candidate, &vectors)?;
        match scores.iter_mut().find(|(seen, _)| *seen == id) {
            Some((_, best)) => *best = best.max(score),
            None => scores.push((id, score)),
        }
    }
    Ok(scores)
}

/// The cosine similarity of two unit vectors.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_similarity_is_the_mean_of_the_two_slots() {
        let candidate = vec![vec![1.0, 0.0], vec![0.0, 1.0]];
        // Cosine 1.0 on the description, 0.0 on the body.
        let item = vec![vec![1.0, 0.0], vec![1.0, 0.0]];
        assert_eq!(similarity(&candidate, &item).unwrap(), 0.5);
        assert_eq!(similarity(&candidate, &candidate).unwrap(), 1.0);
        // The slots do not cross: description against body is ignored.
        let swapped = vec![vec![0.0, 1.0], vec![1.0, 0.0]];
        assert_eq!(similarity(&candidate, &swapped).unwrap(), 0.0);
    }

    #[test]
    fn a_vector_count_other_than_two_is_an_error() {
        let two = vec![vec![1.0], vec![1.0]];
        let one = vec![vec![1.0]];
        let three = vec![vec![1.0]; 3];
        for (candidate, item) in [(&one, &two), (&two, &three), (&two, &Vec::new())] {
            assert!(similarity(candidate, item).is_err());
        }
        assert!(similarities(&one, vec![("a".into(), two)]).is_err());
    }

    #[test]
    fn similarities_are_one_per_id_in_order_of_first_appearance() {
        let candidate = vec![vec![1.0, 0.0]; 2];
        let near = vec![vec![1.0, 0.0]; 2];
        let far = vec![vec![0.0, 1.0]; 2];
        let items = vec![
            ("a".to_owned(), far.clone()),
            ("b".to_owned(), far),
            ("a".to_owned(), near),
        ];
        assert_eq!(
            similarities(&candidate, items).unwrap(),
            [("a".to_owned(), 1.0), ("b".to_owned(), 0.0)]
        );
    }

    #[test]
    fn an_item_sent_as_two_texts_scores_its_chunkwise_max() {
        let per_text = vec![
            ("a".to_owned(), vec![0.2, 0.9]),
            ("b".to_owned(), vec![0.4, 0.4]),
            ("a".to_owned(), vec![0.5, 0.1]),
        ];
        // One entry per id, in order of first appearance.
        assert_eq!(
            best_per_item(per_text),
            [
                ("a".to_owned(), vec![0.5, 0.9]),
                ("b".to_owned(), vec![0.4, 0.4])
            ]
        );
    }
}
