//! Splits a task description into the pieces that are scored against each item.

/// The whole query plus the most this many pieces in total.
const MAX_CHUNKS: usize = 8;

/// The whole query first, then each non-empty line with its bullet or step number removed.
/// A task made of several steps matches an item that covers only one of them.
pub fn chunks(query: &str) -> Vec<String> {
    let whole = query.trim().to_string();
    let mut chunks = vec![whole.clone()];
    for line in query.lines().map(strip_marker) {
        if chunks.len() == MAX_CHUNKS {
            break;
        }
        if !line.is_empty() && line != whole {
            chunks.push(line.to_string());
        }
    }
    chunks
}

/// Removes a leading `-`, `*`, `•`, `1.` or `1)`.
fn strip_marker(line: &str) -> &str {
    let line = line.trim();
    let digits = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let rest = match digits.strip_prefix(['.', ')']) {
        Some(rest) if digits.len() < line.len() => rest,
        _ => line.trim_start_matches(['-', '*', '•']),
    };
    rest.trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_steps_and_bullets_become_chunks_plus_the_whole_query() {
        let query =
            "Migrate the db:\n1. dump the schema\n2) copy the rows\n- verify counts\n\n* clean up";
        assert_eq!(
            chunks(query),
            [
                query,
                "Migrate the db:",
                "dump the schema",
                "copy the rows",
                "verify counts",
                "clean up"
            ]
        );
    }

    #[test]
    fn a_single_line_query_is_one_chunk() {
        assert_eq!(chunks("  query a duckdb file "), ["query a duckdb file"]);
    }

    #[test]
    fn chunks_are_capped_at_eight() {
        let query = (1..=20)
            .map(|n| format!("{n}. step {n}\n"))
            .collect::<String>();
        let chunks = chunks(&query);
        assert_eq!(chunks.len(), 8);
        assert_eq!(chunks[0], query.trim());
    }
}
