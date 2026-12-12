//! Lexical skill relevance: the keyword filters and the relevance gate behind the MCP
//! lexical search paths and the evaluation. No hook calls them: the per-prompt hook is a
//! fixed reminder that never reads the prompt. "Prompt" below means the query text.

use crate::vault::{SkillMetadata, Vault, VocabStats};
use anyhow::Result;
use std::collections::HashSet;

/// Prompt retrieval limits: at most `PROMPT_TERMS` keywords of at most
/// `MAX_TERM_BYTES` each (16 * 30 bytes plus separators stays under `search`'s
/// 512-byte query cap). Search hits are read in pages of `SEARCH_PAGE` (`search`'s
/// maximum) until they score below `RELATIVE_CUTOFF`; every hit that passes is suggested,
/// with no count cap: the model picks among them.
const PROMPT_TERMS: usize = 16;
const MAX_TERM_BYTES: usize = 30;
const SEARCH_PAGE: i64 = 100;
/// A prompt needs this many keywords before it is searched at all: one word left
/// after filtering ("tests", "hola") says too little about the task to suggest a skill.
const MIN_PROMPT_TERMS: usize = 2;
/// Net failures (failed - helped) on the current version that keep a skill out of
/// prompt suggestions: search only demotes it, but an unprompted suggestion should not
/// push a procedure that keeps failing.
const MAX_NET_FAILURES: i64 = 2;
/// Net not-applicable reports (not_applicable - helped) on the current version that
/// keep a skill out of prompt suggestions: agents keep loading it for tasks it doesn't
/// fit, so its description triggers wrongly. Search ranking ignores not_applicable, so
/// an explicit search still finds it.
const MAX_NET_NOT_APPLICABLE: i64 = 2;
/// Filters from the vault's own vocabulary (`VocabStats`), in place of hand-kept word
/// lists, chosen on the calibration set for the best English recall at no more false
/// positives than the lists had (docs/plans/2026-12-10-system1-hook-results.md).
/// A prompt word in at least `STOP_FRACTION` of the skills is filler ("the", "when", "use":
/// every description starts "Use when") and is dropped. One in at least
/// `GENERIC_FRACTION` ("fix", "test") still goes to search, which weighs it by rarity, but
/// never counts toward `clears_gate`: nearly every skill could claim it.
const STOP_FRACTION: f64 = 0.6;
const GENERIC_FRACTION: f64 = 0.25;
/// A prompt is in the vault's language when at least this fraction of its words of 3+
/// characters are vault terms; otherwise its words would only prefix-match unrelated
/// ones (Spanish "para" -> "parallel"), so it gets no suggestion.
const LANGUAGE_FRACTION: f64 = 0.7;
/// Below this many skills the vocabulary says nothing about which words are filler or
/// which language the vault speaks, so the three filters above stay off.
const MIN_STATS_SKILLS: usize = 10;
/// In a smaller vault of at least this many skills, a word every skill contains is
/// still filler and is dropped ("use", "when": every description opens "Use when", so
/// together they would clear the gate for every skill). With fewer skills, sharing a
/// word says nothing.
const MIN_SHARED_SKILLS: usize = 3;

/// Lowercases `token` and strips the Latin diacritics FTS5's `remove_diacritics 2`
/// folds too, so "Cómo"/"como" and "configuración"/"configuracion" compare equal.
fn fold(token: &str) -> String {
    token
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

/// The search keywords in `text`: split on non-alphanumerics, folded (see `fold`),
/// dropping tokens shorter than 3 characters (except a 2-letter one that is a whole vault
/// term, such as "ci" or "go") or longer than `MAX_TERM_BYTES` (hashes, paths), vault
/// filler (`STOP_FRACTION`; in a small vault, `MIN_SHARED_SKILLS`), and repeats, in
/// first-seen order, capped at `PROMPT_TERMS`.
/// None at all for a prompt not in the vault's language (`LANGUAGE_FRACTION`). FTS
/// matches any prefix of any term of 3+ characters, so every word let through here can
/// pull in skills; this keeps a prompt's filler from flooding the results.
pub fn keywords(text: &str, stats: &VocabStats) -> Vec<String> {
    let mut seen = HashSet::new();
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .map(fold)
        .filter(|word| {
            let length = word.chars().count();
            (length >= 3 || (length == 2 && stats.skills_with(word) > 0))
                && word.len() <= MAX_TERM_BYTES
        })
        .filter(|word| seen.insert(word.clone()))
        .collect();
    if stats.skills < MIN_STATS_SKILLS {
        return words
            .into_iter()
            .filter(|word| {
                stats.skills < MIN_SHARED_SKILLS || stats.skills_with(word) < stats.skills
            })
            .take(PROMPT_TERMS)
            .collect();
    }
    let long: Vec<&String> = words
        .iter()
        .filter(|word| word.chars().count() >= 3)
        .collect();
    let known = long
        .iter()
        .filter(|word| stats.skills_with(word) > 0)
        .count();
    if (known as f64) < LANGUAGE_FRACTION * long.len() as f64 {
        return Vec::new();
    }
    words
        .into_iter()
        .filter(|word| fraction(stats, word) < STOP_FRACTION)
        .take(PROMPT_TERMS)
        .collect()
}

/// The share of the vault's skills that contain `word`.
fn fraction(stats: &VocabStats, word: &str) -> f64 {
    stats.skills_with(word) as f64 / stats.skills as f64
}

/// Search hits scoring below this fraction of the top hit are not suggested: they
/// matched a word or two of the prompt where the top hit matched its gist, and they
/// are what crowded suggestions with same-domain skills.
const RELATIVE_CUTOFF: f64 = 0.5;

/// One prompt keyword as `clears_gate` counts it.
struct Keyword {
    word: String,
    /// In at least `GENERIC_FRACTION` of a vault big enough for the statistics.
    generic: bool,
}

impl Keyword {
    fn new(word: String, stats: &VocabStats) -> Self {
        let generic =
            stats.skills >= MIN_STATS_SKILLS && fraction(stats, &word) >= GENERIC_FRACTION;
        Keyword { word, generic }
    }

    /// Whether a non-generic keyword matches the folded `word` the way FTS matches its
    /// `"term"*` expression: as a prefix, or as the whole word when shorter than 3
    /// characters.
    fn matches(&self, word: &str) -> bool {
        if self.generic {
            false
        } else if self.word.chars().count() < 3 {
            word == self.word
        } else {
            word.starts_with(self.word.as_str())
        }
    }

    /// Whether two keywords name one concept: they are equal up to `stem`, or one is a 5+
    /// character prefix of the other ("deploy" / "deployment").
    // ponytail: prefix heuristic; "config" also folds "configmap" into one keyword,
    // which only makes suggestions stricter. Use a real stemmer if that costs hits.
    fn same_concept(&self, other: &Keyword) -> bool {
        let (a, b) = (stem(&self.word), stem(&other.word));
        let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
        short == long || (short.len() >= 5 && long.starts_with(short))
    }
}

/// `word` without one trailing "s", "ing", or "ed".
// ponytail: naive English stemmer, good enough to tell two forms of one prompt word;
// swap for a real stemmer if suggestions start missing obvious inflections.
fn stem(word: &str) -> &str {
    ["ing", "ed", "s"]
        .iter()
        .find_map(|suffix| word.strip_suffix(suffix).filter(|rest| rest.len() >= 3))
        .unwrap_or(word)
}

/// `text` split into folded words.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(fold)
        .collect()
}

/// Whether a search hit is relevant enough to suggest unprompted. bm25 depends on the
/// whole corpus, so instead of a score threshold this re-checks the hit's own metadata:
/// at least two distinct non-generic keywords must match its id, tags, or
/// description, in at least two different places. A place is the whole id, one whole
/// tag, or one distinct whitespace-separated description token, so "docker compose"
/// matching only the tag `docker-compose` (or only a hyphenated id, or only
/// "ipfs-http-client", in a tag and the description alike) counts once: it names one
/// thing. A hit that matched only in its body, or only on generic words, never
/// clears. A skill whose current version has `MAX_NET_FAILURES` or more net failures,
/// or `MAX_NET_NOT_APPLICABLE` or more net not-applicable reports, is never suggested.
/// Both use current-version counts only, so a fixed version gets a fresh chance.
fn clears_gate(keywords: &[Keyword], skill: &SkillMetadata) -> bool {
    if reported_unfit(skill) {
        return false;
    }
    // The same compound in a tag and in the description is still one place.
    let mut seen = HashSet::new();
    let places: Vec<Vec<String>> = std::iter::once(skill.id.as_str())
        .chain(skill.tags.iter().map(String::as_str))
        .chain(skill.description.split_whitespace())
        .map(words)
        .filter(|place| !place.is_empty() && seen.insert(place.clone()))
        .collect();
    let mut matched_keywords: Vec<&Keyword> = Vec::new();
    let mut matched_places = HashSet::new();
    for keyword in keywords {
        let hits: Vec<usize> = (0..places.len())
            .filter(|&place| places[place].iter().any(|word| keyword.matches(word)))
            .collect();
        if !hits.is_empty() {
            // "deploy deployment" or "reiniciar reinicio" is one concept, one keyword.
            if !matched_keywords
                .iter()
                .any(|seen| seen.same_concept(keyword))
            {
                matched_keywords.push(keyword);
            }
            matched_places.extend(hits);
        }
    }
    let matched_keywords = matched_keywords.len();
    // Two matched keywords and two matched places always contain a pair of keywords
    // matching in different places: two keywords confined to one place share it.
    matched_keywords >= 2 && matched_places.len() >= 2
}

/// Whether reports keep `skill` out of prompt suggestions: `MAX_NET_FAILURES` or more net
/// failures, or `MAX_NET_NOT_APPLICABLE` or more net not-applicable reports, on its current
/// version.
fn reported_unfit(skill: &SkillMetadata) -> bool {
    skill.failed - skill.helped >= MAX_NET_FAILURES
        || skill.not_applicable - skill.helped >= MAX_NET_NOT_APPLICABLE
}

/// The skills worth suggesting for `prompt`: every search hit for its keywords, in
/// search order, that scores at least `RELATIVE_CUTOFF` of the top hit and clears
/// `clears_gate`. Empty for a prompt with fewer than `MIN_PROMPT_TERMS` keywords.
pub fn relevant_skills(
    vault: &Vault,
    project: Option<&str>,
    prompt: &str,
) -> Result<Vec<SkillMetadata>> {
    let stats = vault.vocab_stats()?;
    gated_hits(vault, project, keywords(prompt, &stats), &stats)
}

/// `relevant_skills` for the prompt keywords `terms`.
fn gated_hits(
    vault: &Vault,
    project: Option<&str>,
    terms: Vec<String>,
    stats: &VocabStats,
) -> Result<Vec<SkillMetadata>> {
    if terms.len() < MIN_PROMPT_TERMS {
        return Ok(Vec::new());
    }
    let query = terms.join(" ");
    // The cutoff is relative to the top search hit even when that hit fails the gate:
    // measured against only the hits that pass, it admitted wrong suggestions.
    let mut hits: Vec<SkillMetadata> = Vec::new();
    loop {
        let page = vault.search(&query, project, SEARCH_PAGE, hits.len() as i64)?;
        hits.extend(page.skills);
        let top = hits.first().map_or(0.0, |skill| skill.score);
        // Hits come best first: once one falls below the cutoff, the rest do too.
        if !page.has_more
            || hits
                .last()
                .is_some_and(|hit| hit.score < RELATIVE_CUTOFF * top)
        {
            break;
        }
    }
    let top = hits.first().map_or(0.0, |skill| skill.score);
    let keywords: Vec<Keyword> = terms
        .into_iter()
        .map(|term| Keyword::new(term, stats))
        .collect();
    Ok(hits
        .into_iter()
        .filter(|skill| skill.score >= RELATIVE_CUTOFF * top)
        .filter(|skill| clears_gate(&keywords, skill))
        .collect())
}
