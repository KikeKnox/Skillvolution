use super::*;
use crate::hook::synonyms::ES_EN;

#[test]
fn dictionary_entries_are_well_formed_and_fit_the_query_cap() {
    let mut keys = HashSet::new();
    for entry in ES_EN.split_whitespace() {
        let (spanish, english) = entry.split_once('=').expect(entry);
        assert!(
            spanish.len() >= 3 && spanish.chars().all(|c| c.is_ascii_lowercase()),
            "{entry}: keys are folded words keywords() can produce"
        );
        assert!(keys.insert(spanish), "{spanish} is listed twice");
        assert!(
            !STOPWORDS.split_whitespace().any(|word| word == spanish),
            "{spanish} is a stopword, so its entry is never reached"
        );
        assert!(
            english.replace('+', " ").len() <= MAX_TERM_BYTES,
            "{entry}: a translation must fit where its keyword did"
        );
        assert!(
            english.is_empty() || english.split('+').all(|word| !word.is_empty()),
            "{entry}"
        );
    }
}

#[test]
fn inflected_spanish_words_find_their_entry() {
    for (word, english) in [
        ("fallo", vec!["fail", "failure"]),
        ("fallan", vec!["fail"]),
        ("contenedores", vec!["container"]),
        ("reiniciando", vec!["restart"]),
        ("pruebas", vec!["test"]),
        ("vieja", vec!["old"]),
        ("bloqueada", vec!["lock", "block"]),
        ("desplegaron", vec!["deploy", "deployment"]),
    ] {
        assert_eq!(translate(word), Some(english), "{word}");
    }
}

#[test]
fn english_words_and_cross_language_homographs_are_never_translated() {
    // Spanish words that are common English words are left out of the
    // dictionary; English words an inflection rule could read as Spanish
    // ("cargo" as a form of "carga") are pinned untranslated.
    for word in [
        "red",
        "once",
        "come",
        "pie",
        "sin",
        "cola",
        "media",
        "principal",
        "cargo",
        "cargos",
        "files",
        "fallen",
        "compile",
        "configure",
        "table",
        "error",
        "tests",
        "deploy",
        "container",
    ] {
        assert_eq!(translate(word), None, "{word}");
    }
}

#[test]
fn a_spanish_word_with_two_translations_is_one_keyword() {
    let keyword = Keyword::new("fallo".to_owned());
    assert_eq!(keyword.forms, ["fail", "failure"]);
    assert!(keyword.translated);
    assert!(keyword.matches("fails") && keyword.matches("failure"));
    assert!(
        !keyword.matches("failover"),
        "translations match whole words"
    );
    let generic = Keyword::new("arreglar".to_owned());
    assert_eq!(generic.forms, ["fix"]);
    assert!(!generic.matches("fix"), "generic words never count");
}
