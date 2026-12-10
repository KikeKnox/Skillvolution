//! The stemmer of the `porter` tokenizer `skills_fts` uses (`fts5PorterCb` in SQLite's
//! `fts5_tokenize.c`), ported so a prompt word can be looked up among the index's terms
//! without handing the prompt to SQLite. Like the C code it works on bytes: anything but
//! an ASCII vowel (or a "y" after a consonant) is a consonant.

/// A suffix, the condition its stem must meet, and what replaces it.
type Rule = (&'static str, fn(&[u8]) -> bool, &'static str);

const STEP1B: [Rule; 3] = [
    ("at", always, "ate"),
    ("bl", always, "ble"),
    ("iz", always, "ize"),
];

const STEP2: [Rule; 21] = [
    ("ational", m_gt0, "ate"),
    ("tional", m_gt0, "tion"),
    ("enci", m_gt0, "ence"),
    ("anci", m_gt0, "ance"),
    ("izer", m_gt0, "ize"),
    ("logi", m_gt0, "log"),
    ("bli", m_gt0, "ble"),
    ("alli", m_gt0, "al"),
    ("entli", m_gt0, "ent"),
    ("eli", m_gt0, "e"),
    ("ousli", m_gt0, "ous"),
    ("ization", m_gt0, "ize"),
    ("ation", m_gt0, "ate"),
    ("ator", m_gt0, "ate"),
    ("alism", m_gt0, "al"),
    ("iveness", m_gt0, "ive"),
    ("fulness", m_gt0, "ful"),
    ("ousness", m_gt0, "ous"),
    ("aliti", m_gt0, "al"),
    ("iviti", m_gt0, "ive"),
    ("biliti", m_gt0, "ble"),
];

const STEP3: [Rule; 7] = [
    ("ical", m_gt0, "ic"),
    ("ness", m_gt0, ""),
    ("icate", m_gt0, "ic"),
    ("iciti", m_gt0, "ic"),
    ("ful", m_gt0, ""),
    ("ative", m_gt0, ""),
    ("alize", m_gt0, "al"),
];

const STEP4: [Rule; 19] = [
    ("al", m_gt1, ""),
    ("ance", m_gt1, ""),
    ("ence", m_gt1, ""),
    ("er", m_gt1, ""),
    ("ic", m_gt1, ""),
    ("able", m_gt1, ""),
    ("ible", m_gt1, ""),
    ("ant", m_gt1, ""),
    ("ement", m_gt1, ""),
    ("ment", m_gt1, ""),
    ("ent", m_gt1, ""),
    ("ion", m_gt1_and_s_or_t, ""),
    ("ou", m_gt1, ""),
    ("ism", m_gt1, ""),
    ("ate", m_gt1, ""),
    ("iti", m_gt1, ""),
    ("ous", m_gt1, ""),
    ("ive", m_gt1, ""),
    ("ize", m_gt1, ""),
];

/// `word` (lowercase, diacritics folded) as the index stores it.
pub(super) fn stem(word: &str) -> String {
    let mut b = word.as_bytes().to_vec();
    if !(3..=64).contains(&b.len()) {
        return word.to_owned();
    }
    step1a(&mut b);
    if step1b(&mut b) && !replace_first(&mut b, &STEP1B) {
        // A doubled final consonant ("hopp") loses one; a short stem ("fil") gains an "e".
        let n = b.len();
        let last = b[n - 1];
        if !is_vowel(last, false)
            && !matches!(last, b'l' | b's' | b'z')
            && n >= 2
            && last == b[n - 2]
        {
            b.pop();
        } else if m_eq1(&b) && ostar(&b) {
            b.push(b'e');
        }
    }
    // Step 1c.
    let n = b.len();
    if b[n - 1] == b'y' && has_vowel(&b[..n - 1]) {
        b[n - 1] = b'i';
    }
    replace_first(&mut b, &STEP2);
    replace_first(&mut b, &STEP3);
    replace_first(&mut b, &STEP4);
    // Step 5a.
    if b.last() == Some(&b'e') {
        let rest = &b[..b.len() - 1];
        if m_gt1(rest) || (m_eq1(rest) && !ostar(rest)) {
            b.pop();
        }
    }
    // Step 5b.
    let n = b.len();
    if n > 1 && b[n - 1] == b'l' && b[n - 2] == b'l' && m_gt1(&b[..n - 1]) {
        b.pop();
    }
    String::from_utf8_lossy(&b).into_owned()
}

/// Plurals: "sses" -> "ss", "ies" -> "i", a final "s" dropped unless it follows another.
fn step1a(b: &mut Vec<u8>) {
    let n = b.len();
    if b[n - 1] != b's' {
        return;
    }
    if b[n - 2] == b'e' {
        let cut = if (n > 4 && &b[n - 4..n - 2] == b"ss") || (n > 3 && b[n - 3] == b'i') {
            2
        } else {
            1
        };
        b.truncate(n - cut);
    } else if b[n - 2] != b's' {
        b.truncate(n - 1);
    }
}

/// "eed" -> "ee" when the stem has a measure; "ed" and "ing" dropped after a vowel.
/// Whether "ed" or "ing" was dropped, which step 1b goes on to repair.
fn step1b(b: &mut Vec<u8>) -> bool {
    let n = b.len();
    if n > 3 && b.ends_with(b"eed") {
        if m_gt0(&b[..n - 3]) {
            b.pop();
        }
        return false;
    }
    let cut = if n > 2 && b.ends_with(b"ed") {
        2
    } else if n > 3 && b.ends_with(b"ing") {
        3
    } else {
        return false;
    };
    if !has_vowel(&b[..n - cut]) {
        return false;
    }
    b.truncate(n - cut);
    true
}

/// Applies the first rule whose suffix ends `b` (shorter than `b`), if its stem meets the
/// condition: a later rule is never tried once a suffix matched. Whether it applied.
fn replace_first(b: &mut Vec<u8>, rules: &[Rule]) -> bool {
    let Some(&(suffix, condition, output)) = rules
        .iter()
        .find(|(suffix, ..)| b.len() > suffix.len() && b.ends_with(suffix.as_bytes()))
    else {
        return false;
    };
    let stem = b.len() - suffix.len();
    if !condition(&b[..stem]) {
        return false;
    }
    b.truncate(stem);
    b.extend_from_slice(output.as_bytes());
    true
}

fn always(_: &[u8]) -> bool {
    true
}

fn is_vowel(c: u8, y_is_vowel: bool) -> bool {
    matches!(c, b'a' | b'e' | b'i' | b'o' | b'u') || (y_is_vowel && c == b'y')
}

/// Past the first vowel-consonant sequence of `z`: the index after it, or 0 if none.
fn gobble_vc(z: &[u8], previous_is_consonant: bool) -> usize {
    let mut consonant = previous_is_consonant;
    let mut i = 0;
    while i < z.len() {
        consonant = !is_vowel(z[i], consonant);
        if !consonant {
            break;
        }
        i += 1;
    }
    i += 1;
    while i < z.len() {
        consonant = !is_vowel(z[i], consonant);
        if consonant {
            return i + 1;
        }
        i += 1;
    }
    0
}

/// The measure m of the stem (its count of vowel-consonant sequences) is above 0.
fn m_gt0(z: &[u8]) -> bool {
    gobble_vc(z, false) != 0
}

fn m_gt1(z: &[u8]) -> bool {
    let n = gobble_vc(z, false);
    n != 0 && gobble_vc(&z[n..], true) != 0
}

fn m_eq1(z: &[u8]) -> bool {
    let n = gobble_vc(z, false);
    n != 0 && gobble_vc(&z[n..], true) == 0
}

fn m_gt1_and_s_or_t(z: &[u8]) -> bool {
    matches!(z.last(), Some(b's' | b't')) && m_gt1(z)
}

/// The stem ends consonant-vowel-consonant, the last not "w", "x" or "y" (Porter's *o).
fn ostar(z: &[u8]) -> bool {
    if matches!(z.last(), None | Some(b'w' | b'x' | b'y')) {
        return false;
    }
    let mut mask = 0u32;
    let mut consonant = false;
    for &c in z {
        consonant = !is_vowel(c, consonant);
        mask = (mask << 1) | u32::from(consonant);
    }
    mask & 0b111 == 0b101
}

/// The stem holds a vowel (Porter's *v*); "y" counts as one past the first letter.
fn has_vowel(z: &[u8]) -> bool {
    z.iter().enumerate().any(|(i, &c)| is_vowel(c, i > 0))
}

#[cfg(test)]
mod tests {
    use super::stem;
    use rusqlite::Connection;
    use std::collections::BTreeSet;

    /// Every word of the retrieval fixtures stems as the `porter` tokenizer stems it.
    #[test]
    fn stems_match_the_index_tokenizer() {
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/retrieval");
        let text = ["skills.json", "queries.json"]
            .map(|name| std::fs::read_to_string(format!("{fixtures}/{name}")).unwrap())
            .join(" ");
        let words: BTreeSet<String> = text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_ascii_lowercase)
            .chain(
                // Classic cases for each step.
                "caresses ponies ties caress cats feed agreed plastered bled motoring sing \
                 conflated troubled sized hopping tanned falling hissing fizzed failing filing \
                 happy sky relational conditional rational valenci hesitanci digitizer \
                 conformabli radicalli differentli vileli analogousli vietnamization \
                 predication operator feudalism decisiveness hopefulness callousness \
                 formaliti sensitiviti sensibiliti triplicate formative formalize \
                 electriciti electrical hopeful goodness revival allowance inference \
                 airliner gyroscopic adjustable defensible irritant replacement adjustment \
                 dependent adoption homologou communism activate angulariti homologous \
                 effective bowdlerize probate rate cease controll roll deploy deployment \
                 eing ying aing yes"
                    .split_whitespace()
                    .map(str::to_owned),
            )
            .collect();

        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE VIRTUAL TABLE t USING fts5(w, tokenize = 'porter unicode61 remove_diacritics 2');
             CREATE VIRTUAL TABLE v USING fts5vocab(t, instance);",
        )
        .unwrap();
        for word in &words {
            conn.execute("INSERT INTO t (w) VALUES (?1)", [word])
                .unwrap();
        }
        let mut indexed = conn
            .prepare("SELECT t.w, v.term FROM v JOIN t ON t.rowid = v.doc")
            .unwrap();
        let pairs: Vec<(String, String)> = indexed
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(pairs.len(), words.len());
        let wrong: Vec<String> = pairs
            .iter()
            .filter(|(word, term)| stem(word) != *term)
            .map(|(word, term)| format!("{word}: {} != {term}", stem(word)))
            .collect();
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}
