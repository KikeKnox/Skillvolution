use super::clients::session_of;
use super::synonyms::translate;
use crate::{
    clients::ClientKind,
    vault::{Event, SkillMetadata, Vault},
};
use anyhow::Result;
use serde_json::Value;
use serde_json::json;
use std::{collections::HashSet, fmt::Write as _};

/// Prompt retrieval limits: at most `PROMPT_TERMS` keywords of at most
/// `MAX_TERM_BYTES` each (16 * 30 bytes plus separators stays under `search`'s
/// 512-byte query cap), `PROMPT_CANDIDATES` FTS hits judged, `PROMPT_MATCHES` kept.
const PROMPT_TERMS: usize = 16;
const MAX_TERM_BYTES: usize = 30;
const PROMPT_CANDIDATES: i64 = 5;
const PROMPT_MATCHES: usize = 3;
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

/// Two-letter technical terms (folded) that `keywords` keeps although shorter than 3
/// characters; they match whole words only, never as prefixes.
const SHORT_TERMS: [&str; 15] = [
    "ci", "cd", "go", "js", "ts", "ui", "ux", "db", "os", "vm", "ai", "ml", "qa", "pr", "io",
];

/// Words that carry no task meaning, English then Spanish (users prompt in both),
/// whitespace-separated, already lowercased and stripped of diacritics the way `fold`
/// leaves a token. Words shorter than 3 characters are dropped separately (bar
/// `SHORT_TERMS`), so they need no entry here. "use" and "when" matter most: every skill description starts with
/// "Use when", so either one would otherwise match the whole vault.
const STOPWORDS: &str = "\
about above after again all also and any anything are aren because been before \
being below between both but can cannot could couldn did didn does doesn doing \
don done down during each else even every everything few for from further get \
gets getting give got had has hasn have haven having hello help her here hers \
herself hey him himself his how into isn its itself just know let lets like \
look make may might more most much must myself need needs new not now off once \
one only other our ours ourselves out over own please put really same see she \
should shouldn some something still such sure take than thank thanks that the \
their theirs them themselves then there these they thing things this those \
through too try under until upon use used uses using very want wants was wasn \
way well were weren what when where which while who whom why will with within \
without won would wouldn yes yet you your yours yourself yourselves \
ahora algo alguien alguna algunas alguno algunos ante antes aqui asi aun aunque \
ayuda ayudame ayudar bien cada casi como con contra cosa cosas cual cuales \
cuando cuanto dame deberia deja dejan del desde despues dime donde dos durante \
ella ellas ellos entonces entre era eres esa esas ese eso esos esta estaba estan \
estar estas este esto estos estoy favor forma fue gracias haber hace hacer hacia \
hago hasta hay haz hola igual igualmente las les los luego mal manera mas \
mientras mio mis misma mismo monton mucha muchas mucho muchos muy nada nadie \
necesita necesito ningun ninguna ninguno nos nosotros nuestra nuestro nunca otra \
otras otro otros para parece pasa pero poco podria por porque puede puedes puedo \
pues que queda quedan quien quienes quiere quieres quiero quisiera sea segun ser \
sido siempre sigo sigue sin sino sobre solo son sus suya suyo tal tambien tan \
tanto tengo tiene tienes toda todas todavia todo todos tras tres tus tuyo una \
unas uno unos usa usar uso varias varios veces vez vosotros";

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
/// dropping stopwords, tokens shorter than 3 characters (except the 2-letter
/// `SHORT_TERMS` such as "ci" or "go") or longer than `MAX_TERM_BYTES` (hashes,
/// paths), and repeats, in first-seen order, capped at `PROMPT_TERMS`. FTS matches
/// any prefix of any term of 3+ characters, so every word let through here can pull
/// in skills; this keeps a prompt's filler from flooding the results.
pub fn keywords(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    text.split(|c: char| !c.is_alphanumeric())
        .map(fold)
        .filter(|term| {
            (term.chars().count() >= 3 || SHORT_TERMS.contains(&term.as_str()))
                && term.len() <= MAX_TERM_BYTES
        })
        .filter(|term| !STOPWORDS.split_whitespace().any(|word| word == term))
        .filter(|term| seen.insert(term.clone()))
        .take(PROMPT_TERMS)
        .collect()
}

/// Developer words too common to say WHICH procedure applies ("fix the tests", "add a
/// file", "the build errors"): nearly every skill could claim them. They still go to
/// search, which weighs them by rarity, but never count toward `clears_gate`. Folded,
/// whitespace-separated, every inflection listed (no stemming here). "make", "new",
/// "get", and "use" are already stopwords.
const GENERIC: &str = "\
add adds added adding app apps build builds building built change changes changed \
changing code create creates created creating error errors file files fix fixes \
fixed fixing issue issues problem problems run runs running script scripts set sets \
test tests tested testing update updates updated updating work works worked working \
write writes writing written";

/// Search hits scoring below this fraction of the top hit are not suggested: they
/// matched a word or two of the prompt where the top hit matched its gist, and they
/// are what crowded suggestions with same-domain skills.
const RELATIVE_CUTOFF: f64 = 0.5;

/// One prompt keyword as `clears_gate` counts it: the folded word, or the English
/// translations of a Spanish word in `ES_EN`, all standing for the one keyword.
struct Keyword {
    forms: Vec<String>,
    translated: bool,
}

impl Keyword {
    fn new(word: String) -> Self {
        match translate(&word) {
            Some(english) => Keyword {
                forms: english.into_iter().map(String::from).collect(),
                translated: true,
            },
            None => Keyword {
                forms: vec![word],
                translated: false,
            },
        }
    }

    /// Whether a non-generic form matches the folded `word`. A prompt word matches the
    /// way FTS matches its `"term"*` expression: as a prefix, or as the whole word
    /// when shorter than 3 characters. A translation must be the whole word, give or
    /// take a plural or -ing/-ed ending: the dictionary chose the exact word, and a
    /// prefix would let "fail" match "failover".
    fn matches(&self, word: &str) -> bool {
        self.forms
            .iter()
            .filter(|form| !GENERIC.split_whitespace().any(|generic| generic == *form))
            .any(|form| {
                if self.translated {
                    stem(word) == stem(form)
                } else if form.chars().count() < 3 {
                    word == form
                } else {
                    word.starts_with(form.as_str())
                }
            })
    }
}

impl Keyword {
    /// Whether two keywords name one concept: a form of one equals a form of the other
    /// up to `stem`, or is a 5+ character prefix of it ("deploy" / "deployment").
    // ponytail: prefix heuristic; "config" also folds "configmap" into one keyword,
    // which only makes suggestions stricter. Use a real stemmer if that costs hits.
    fn same_concept(&self, other: &Keyword) -> bool {
        self.forms.iter().any(|a| {
            other.forms.iter().any(|b| {
                let (a, b) = (stem(a), stem(b));
                let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
                short == long || (short.len() >= 5 && long.starts_with(short))
            })
        })
    }
}

/// `word` without one trailing "s", "ing", or "ed".
// ponytail: naive English stemmer, good enough to equate translations with tag and
// description word forms; swap for a real stemmer if suggestions start missing
// obvious inflections.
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
/// thing. A hit that matched only in its body, or only on `GENERIC` words, never
/// clears. A skill whose current version has `MAX_NET_FAILURES` or more net failures,
/// or `MAX_NET_NOT_APPLICABLE` or more net not-applicable reports, is never suggested.
/// Both use current-version counts only, so a fixed version gets a fresh chance.
fn clears_gate(keywords: &[Keyword], skill: &SkillMetadata) -> bool {
    if skill.failed - skill.helped >= MAX_NET_FAILURES
        || skill.not_applicable - skill.helped >= MAX_NET_NOT_APPLICABLE
    {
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

/// The skills worth suggesting for `prompt`: the top `PROMPT_CANDIDATES` search hits
/// for its keywords (Spanish ones translated through `ES_EN`), in search order, that
/// score at least `RELATIVE_CUTOFF` of the top hit and clear `clears_gate`, at most
/// `PROMPT_MATCHES` of them. Empty for a prompt with fewer than `MIN_PROMPT_TERMS`
/// keywords.
pub fn relevant_skills(
    vault: &Vault,
    project: Option<&str>,
    prompt: &str,
) -> Result<Vec<SkillMetadata>> {
    let terms = keywords(prompt);
    if terms.len() < MIN_PROMPT_TERMS {
        return Ok(Vec::new());
    }
    let keywords: Vec<Keyword> = terms.into_iter().map(Keyword::new).collect();
    let mut seen = HashSet::new();
    let query: Vec<&str> = keywords
        .iter()
        .flat_map(|keyword| &keyword.forms)
        .map(String::as_str)
        .filter(|form| seen.insert(*form))
        .collect();
    let page = vault.search(&query.join(" "), project, PROMPT_CANDIDATES, 0)?;
    // The cutoff is relative to the top search hit even when that hit fails the gate:
    // measured against only the hits that pass, it admitted wrong suggestions.
    let top = page.skills.first().map_or(0.0, |skill| skill.score);
    Ok(page
        .skills
        .into_iter()
        .filter(|skill| skill.score >= RELATIVE_CUTOFF * top)
        .filter(|skill| clears_gate(&keywords, skill))
        .take(PROMPT_MATCHES)
        .collect())
}

/// Prompt-submit hook: the context naming the vault skills that match the prompt in
/// the `prompt` field of `input` (the field Claude Code, Codex, Devin, and Gemini CLI
/// all use), or `None` when nothing is relevant, so the client adds nothing.
pub fn prompt(vault: &Vault, project: Option<&str>, input: &str) -> Result<Option<String>> {
    Ok(suggest(vault, project, input)?.text)
}

/// `prompt`, recording a `suggest` event (the ids and scores suggested, never the
/// prompt) for the `client` that emitted it. A prompt with enough keywords to be searched
/// but no match records an empty list: what goes unmatched is the signal.
pub fn prompt_recorded(
    vault: &Vault,
    project: Option<&str>,
    input: &str,
    client: ClientKind,
) -> Result<Option<String>> {
    let suggestion = suggest(vault, project, input)?;
    if suggestion.searched {
        let session = serde_json::from_str::<Value>(input)
            .ok()
            .and_then(|input| session_of(&input).map(str::to_owned));
        vault.log_event(
            Event::new("suggest")
                .client(Some(client))
                .project(project)
                .session(session.as_deref())
                .data(json!({
                    "suggested": suggestion.skills
                        .iter()
                        .map(|skill| json!({
                            "id": skill.id,
                            "version": skill.version,
                            "score": skill.score,
                        }))
                        .collect::<Vec<_>>(),
                })),
        );
    }
    Ok(suggestion.text)
}

/// What the prompt hook found for a prompt.
struct Suggestion {
    /// The context to inject; `None` when nothing is relevant.
    text: Option<String>,
    skills: Vec<SkillMetadata>,
    /// Whether the prompt had enough keywords to be searched at all.
    searched: bool,
}

fn suggest(vault: &Vault, project: Option<&str>, input: &str) -> Result<Suggestion> {
    let input: Value = serde_json::from_str(input)?;
    let Some(prompt) = input["prompt"].as_str() else {
        return Ok(Suggestion {
            text: None,
            skills: Vec::new(),
            searched: false,
        });
    };
    let searched = keywords(prompt).len() >= MIN_PROMPT_TERMS;
    let skills = relevant_skills(vault, project, prompt)?;
    if skills.is_empty() {
        return Ok(Suggestion {
            text: None,
            skills,
            searched,
        });
    }
    let mut text = String::from("Skillvolution: vault skills matching this request:\n");
    for skill in &skills {
        writeln!(
            text,
            "- {} v{}: {} [helped {}, failed {}]",
            skill.id, skill.version, skill.description, skill.helped, skill.failed
        )?;
    }
    text.push_str(
        "Before starting, call get_skill for the best match and tell the user in one line \
         which vault skill you are applying (id and version), or that none fits. After \
         applying it, call report_skill_outcome.",
    );
    Ok(Suggestion {
        text: Some(text),
        skills,
        searched,
    })
}

#[cfg(test)]
mod tests;
