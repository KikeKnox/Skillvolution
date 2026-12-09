//! BM25 scoring of a query against a small set of documents, shared by the eval and, if it
//! needs it, the MCP: pure and dependency-free.

const K1: f32 = 1.2;
const B: f32 = 0.75;

/// One BM25 score per document, in order. The IDF is computed over `docs` themselves and each
/// distinct query term counts once.
pub fn bm25_scores(query: &str, docs: &[&str]) -> Vec<f32> {
    let docs: Vec<Vec<String>> = docs.iter().map(|doc| tokenize(doc)).collect();
    let mut terms = tokenize(query);
    terms.sort();
    terms.dedup();

    let doc_count = docs.len() as f32;
    let avg_len = docs.iter().map(Vec::len).sum::<usize>() as f32 / doc_count;

    let mut scores = vec![0.0; docs.len()];
    for term in &terms {
        let doc_freq = docs.iter().filter(|doc| doc.contains(term)).count() as f32;
        let idf = (1.0 + (doc_count - doc_freq + 0.5) / (doc_freq + 0.5)).ln();
        for (score, doc) in scores.iter_mut().zip(&docs) {
            let tf = doc.iter().filter(|token| *token == term).count() as f32;
            if tf == 0.0 {
                continue;
            }
            let norm = 1.0 - B + B * doc.len() as f32 / avg_len;
            *score += idf * tf * (K1 + 1.0) / (tf + K1 * norm);
        }
    }
    scores
}

fn tokenize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_with_the_term_beats_one_without() {
        let scores = bm25_scores("tokio", &["tokio runtime", "serde json"]);
        assert!(scores[0] > scores[1]);
        assert_eq!(scores[1], 0.0);
    }

    #[test]
    fn a_rare_term_weighs_more_than_one_in_every_document() {
        // "rust" is in every document, "tokio" in one: matching "tokio" must win.
        let docs = ["rust tokio", "rust serde", "rust clap"];
        let scores = bm25_scores("rust tokio", &docs);
        assert!(scores[0] > scores[1]);
        assert!(scores[0] > scores[2]);
        assert!(scores[1] > 0.0);
    }

    #[test]
    fn no_shared_terms_give_all_zeros() {
        assert_eq!(
            bm25_scores("tokio", &["serde json", "clap"]),
            vec![0.0, 0.0]
        );
    }

    #[test]
    fn an_empty_query_or_no_docs_give_zeros_or_empty() {
        assert_eq!(bm25_scores("", &["serde json", "clap"]), vec![0.0, 0.0]);
        assert_eq!(bm25_scores("  -- ", &["serde"]), vec![0.0]);
        assert!(bm25_scores("tokio", &[]).is_empty());
    }

    #[test]
    fn case_and_punctuation_do_not_matter() {
        let scores = bm25_scores("Tokio-runtime", &["tokio runtime", "serde"]);
        assert!(scores[0] > 0.0);
        assert_eq!(scores[1], 0.0);
    }
}
