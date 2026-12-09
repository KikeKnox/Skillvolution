//! The item texts stage 3 compares, and the signals each gives the queries.

use crate::{data::Query, items::Item};
use anyhow::Result;
use skillvolution_system1::{
    bm25::bm25_scores,
    features::ItemSignals,
    protocol::{BODY_CHARS, item_texts},
};

/// How much of the body `T3` scores.
const SHORT_BODY_CHARS: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum TextVariant {
    /// Description, tags and body in one text.
    T0,
    /// Description and tags, no body.
    T1,
    /// Two texts, as the daemon scores them: `T1`'s, and the first `BODY_CHARS` of the body.
    T2,
    /// As `T0`, with `SHORT_BODY_CHARS` of body.
    T3,
}

/// The texts scored for `item` under `variant`, in order.
pub fn texts(variant: TextVariant, item: &Item) -> Vec<String> {
    let head = format!("{}\n{}", item.description, item.tags.join(" "));
    let body = |chars: usize| -> String { item.content.chars().take(chars).collect() };
    match variant {
        TextVariant::T0 => vec![format!("{head}\n{}", body(BODY_CHARS))],
        TextVariant::T1 => vec![head],
        TextVariant::T2 => item_texts(&item.description, &item.tags, &item.content),
        TextVariant::T3 => vec![format!("{head}\n{}", body(SHORT_BODY_CHARS))],
    }
}

/// What BM25 scores for `item` under `variant`: its texts joined by a newline.
pub fn bm25_doc(variant: TextVariant, item: &Item) -> String {
    texts(variant, item).join("\n")
}

/// The signals of every item for each query, in the order of `queries` and `items`.
/// `chunk_similarities(query, texts)` gives the cosine of each query chunk for each text. An
/// item with several texts takes, chunk by chunk, the best of them; BM25 scores its
/// `bm25_doc`, with the IDF over `items`.
pub fn signals(
    variant: TextVariant,
    items: &[Item],
    queries: &[Query],
    chunk_similarities: impl Fn(&str, &[String]) -> Result<Vec<Vec<f32>>>,
) -> Result<Vec<Vec<ItemSignals>>> {
    let per_item: Vec<Vec<String>> = items.iter().map(|item| texts(variant, item)).collect();
    let all_texts = per_item.concat();
    let docs: Vec<String> = items.iter().map(|item| bm25_doc(variant, item)).collect();
    let docs: Vec<&str> = docs.iter().map(String::as_str).collect();
    queries
        .iter()
        .map(|query| {
            let mut cosines = chunk_similarities(&query.query, &all_texts)?.into_iter();
            let bm25 = bm25_scores(&query.query, &docs);
            Ok(per_item
                .iter()
                .zip(bm25)
                .map(|(item_texts, bm25)| ItemSignals {
                    chunk_cos: cosines
                        .by_ref()
                        .take(item_texts.len())
                        .reduce(chunkwise_max)
                        .unwrap_or_default(),
                    bm25,
                })
                .collect())
        })
        .collect()
}

fn chunkwise_max(a: Vec<f32>, b: Vec<f32>) -> Vec<f32> {
    a.iter().zip(&b).map(|(x, y)| x.max(*y)).collect()
}
