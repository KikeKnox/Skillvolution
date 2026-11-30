use super::{AgentMeta, agent::agent_content_problems};
use anyhow::{Result, bail, ensure};

const MAX_TAGS: usize = 8;
const MAX_TAG_BYTES: usize = 32;
const CONTENT_SECTIONS: [&str; 4] = [
    "## When to use",
    "## Procedure",
    "## Pitfalls",
    "## Verification",
];

pub fn validate_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 64
            && id.split('-').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            }),
        "id must be 1..64 bytes of lowercase letters or digits separated by single hyphens"
    );
    Ok(())
}

pub(super) fn validate_text(name: &str, text: &str, maximum: usize) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && text.len() <= maximum && !text.contains('\0'),
        "{name} must be nonempty, at most {maximum} UTF-8 bytes, and contain no NUL"
    );
    Ok(())
}

pub(super) fn validate_single_line(name: &str, text: &str, maximum: usize) -> Result<()> {
    validate_text(name, text, maximum)?;
    ensure!(
        !text
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')),
        "{name} must be a single line without control characters"
    );
    Ok(())
}

pub(super) fn validate_tags(tags: &[String]) -> Result<()> {
    ensure!(
        tags.len() <= MAX_TAGS,
        "at most {MAX_TAGS} tags are allowed"
    );
    for tag in tags {
        ensure!(
            tag.len() <= MAX_TAG_BYTES && validate_id(tag).is_ok(),
            "tag {tag:?} must be at most {MAX_TAG_BYTES} bytes of lowercase letters or digits separated by single hyphens"
        );
    }
    Ok(())
}

/// The required sections that are absent from `content`, or (when none is absent)
/// the sections that appear out of order. Extra `##` sections and prose before the
/// first heading are fine; the order is enforced by advancing one heading iterator
/// across all four searches.
pub fn section_problems(content: &str) -> Vec<&'static str> {
    let headings = || {
        content
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("## "))
    };
    let absent: Vec<&str> = CONTENT_SECTIONS
        .into_iter()
        .filter(|s| !headings().any(|h| h.eq_ignore_ascii_case(s)))
        .collect();
    if !absent.is_empty() {
        return absent;
    }
    let mut it = headings();
    CONTENT_SECTIONS
        .into_iter()
        .filter(|s| !it.any(|h| h.eq_ignore_ascii_case(s)))
        .collect()
}

pub(super) fn validate_sections(content: &str) -> Result<()> {
    ensure!(
        section_problems(content).is_empty(),
        "content must contain the headings {}, each on its own line and in that order",
        CONTENT_SECTIONS.join(", ")
    );
    Ok(())
}

/// Every problem `propose` would find in a manually written skill that doesn't
/// need the vault, so a human sees all of them at once.
pub fn skill_problems(
    id: Option<&str>,
    description: Option<&str>,
    tags: &[String],
    content: &str,
) -> Vec<String> {
    entry_problems(id, description, tags, content, None)
}

/// `skill_problems` for an agent: its sections and metadata instead of a skill's.
pub fn agent_problems(
    id: Option<&str>,
    description: Option<&str>,
    tags: &[String],
    content: &str,
    meta: &AgentMeta,
) -> Vec<String> {
    entry_problems(id, description, tags, content, Some(meta))
}

fn entry_problems(
    id: Option<&str>,
    description: Option<&str>,
    tags: &[String],
    content: &str,
    agent: Option<&AgentMeta>,
) -> Vec<String> {
    let mut problems = Vec::new();
    match id {
        None => {
            problems.push("missing id: add `name: <id>` to the frontmatter or pass --id".into())
        }
        Some(id) => {
            if let Err(e) = validate_id(id) {
                problems.push(format!("invalid id {id:?}: {e}"));
            }
        }
    }
    match description {
        None => problems
            .push("missing description: add a `description:` line to the frontmatter".into()),
        Some(d) => {
            if let Err(e) = validate_single_line("description", d, 280) {
                problems.push(e.to_string());
            }
        }
    }
    if let Err(e) = validate_tags(tags) {
        problems.push(e.to_string());
    }
    if let Some(meta) = agent {
        problems.extend(agent_content_problems(content, meta));
        return problems;
    }
    let sections = section_problems(content);
    if !sections.is_empty() {
        problems.push(format!(
            "content must contain the headings {}, each on its own line and in that order; missing or out of order: {}",
            CONTENT_SECTIONS.join(", "),
            sections.join(", ")
        ));
    }
    problems
}

/// Credential shapes with a fixed, high-signal prefix: (prefix, minimum body
/// length, label). Case-sensitive on purpose: real credentials have fixed case,
/// so `GHP_` or `Akia` in prose never matches.
const SECRET_SHAPES: [(&str, usize, &str); 22] = [
    ("AKIA", 16, "an AWS access key id"),
    ("ASIA", 16, "an AWS temporary access key id"),
    ("ghp_", 30, "a GitHub token"),
    ("gho_", 30, "a GitHub token"),
    ("ghu_", 30, "a GitHub token"),
    ("ghs_", 30, "a GitHub token"),
    ("ghr_", 30, "a GitHub token"),
    ("github_pat_", 30, "a GitHub token"),
    ("sk-", 20, "an OpenAI API key"),
    ("AIza", 35, "a Google API key"),
    ("xoxb-", 24, "a Slack bot token"),
    ("xoxp-", 24, "a Slack user token"),
    ("xoxa-", 24, "a Slack workspace app token"),
    ("xoxr-", 24, "a Slack refresh token"),
    ("xapp-", 24, "a Slack app-level token"),
    ("sk_live_", 24, "a Stripe secret key"),
    ("rk_live_", 24, "a Stripe restricted key"),
    ("glpat-", 20, "a GitLab personal access token"),
    ("npm_", 30, "an npm token"),
    ("hf_", 30, "a Hugging Face token"),
    ("pypi-", 30, "a PyPI token"),
    ("ya29.", 24, "a Google OAuth access token"),
];
const BEARER_MINIMUM: usize = 32;

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// The credential-shaped run at the start of `rest`: real credentials are long
/// and mix letters with digits, which placeholders (`ghp_xxx`, `<token>`,
/// `$GITHUB_TOKEN`, `sk-...`) never are.
fn credential_body(rest: &str, minimum: usize) -> bool {
    let body = rest
        .split(|c: char| !is_token_char(c))
        .next()
        .unwrap_or_default();
    body.len() >= minimum
        && body.bytes().any(|b| b.is_ascii_digit())
        && body.bytes().any(|b| b.is_ascii_alphabetic())
}

/// `prefix` must start the token or follow a character that cannot be part of a
/// credential, so `task-1a2b3c4d5e6f7a8b` is never read as an OpenAI key.
fn has_credential(token: &str, prefix: &str, minimum: usize) -> bool {
    token.match_indices(prefix).any(|(at, _)| {
        (at == 0 || !token[..at].chars().next_back().is_some_and(is_token_char))
            && credential_body(&token[at + prefix.len()..], minimum)
    })
}

/// Placeholder-shaped stand-ins for a credential: an environment variable
/// reference (`$PASS`, `${PASS}`), an angle-bracketed name (`<password>`), a
/// redaction marker (`***`), the literal word `password`, or empty.
fn is_placeholder_value(value: &str) -> bool {
    value.is_empty()
        || value.starts_with('$')
        || (value.starts_with('<') && value.ends_with('>'))
        || value.chars().all(|c| c == '*')
        || value.eq_ignore_ascii_case("password")
}

/// A `scheme://user:password@host` URL whose password looks real: not one of
/// the placeholder forms `is_placeholder_value` accepts, not a repeat of the user
/// name (`postgres:postgres`, `guest:guest`), and at least 8 characters mixing two
/// or more character classes, so conventional local-development defaults such as
/// `root:secret@localhost` stay publishable.
fn url_credential(token: &str) -> bool {
    let Some((_, after_scheme)) = token.split_once("://") else {
        return false;
    };
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let Some((userinfo, _host)) = authority.rsplit_once('@') else {
        return false;
    };
    let Some((user, password)) = userinfo.split_once(':') else {
        return false;
    };
    let classes = [
        password.bytes().any(|b| b.is_ascii_lowercase()),
        password.bytes().any(|b| b.is_ascii_uppercase()),
        password.bytes().any(|b| b.is_ascii_digit()),
        password.bytes().any(|b| !b.is_ascii_alphanumeric()),
    ];
    !is_placeholder_value(password)
        && password != user
        && password.len() >= 8
        && classes.iter().filter(|&&present| present).count() >= 2
}

/// A Slack incoming-webhook URL (`hooks.slack.com/services/<team>/<bot>/<secret>`).
/// The URL itself is a usable credential, so unlike the prefix shapes above
/// there is no placeholder carve-out: any three nonempty segments count.
fn is_slack_webhook(token: &str) -> bool {
    let Some((_, rest)) = token.split_once("hooks.slack.com/services/") else {
        return false;
    };
    let mut segments = rest.split('/');
    matches!(
        (segments.next(), segments.next(), segments.next()),
        (Some(team), Some(bot), Some(secret))
            if team.starts_with('T') && bot.starts_with('B') && !secret.is_empty()
    )
}

/// Whether `tokens[at]` is the value half of a `Bearer <token>` pair, allowing
/// for a leading/trailing quote or trailing colon on the `Bearer` marker (as in
/// `'Bearer <tok>'` or `Authorization: Bearer <tok>`) and around the token
/// itself.
fn bearer_label(tokens: &[&str], at: usize) -> Option<&'static str> {
    const QUOTES: [char; 2] = ['\'', '"'];
    if at == 0 {
        return None;
    }
    let marker = tokens[at - 1].trim_matches(|c| QUOTES.contains(&c) || c == ':');
    if !marker.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let candidate = tokens[at].trim_matches(|c| QUOTES.contains(&c));
    credential_body(candidate, BEARER_MINIMUM).then_some("a bearer token")
}

/// A complete three-segment JWT; truncated teaching examples
/// (`eyJhbGciOiJIUzI1NiJ9.<payload>.<sig>`) don't match.
fn is_jwt(token: &str) -> bool {
    let token = token.trim_matches(|c: char| !is_token_char(c) && c != '.');
    let segments: Vec<&str> = token.split('.').collect();
    matches!(segments.as_slice(), [header, payload, signature]
        if header.starts_with("eyJ") && header.len() >= 16
            && payload.len() >= 24 && signature.len() >= 16
            && segments.iter().all(|s| s.chars().all(is_token_char)))
}

/// Refuses credential-shaped tokens before anything is written to a vault that
/// publishes immediately. Line- and token-local: no entropy scoring, and no
/// generic `key=value` rule (deliberately — see the false-positive discussion
/// in docs/architecture.md).
pub(super) fn validate_no_secrets(name: &str, text: &str) -> Result<()> {
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        // `contains`, not a line-start check: a key can be embedded mid-line,
        // e.g. as an escaped `\n`-joined value inside a JSON string.
        if line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
            bail!(
                "{name} must not contain credentials: a private key block appears on line {number}; \
                 describe the key instead of pasting it, then publish again"
            );
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for (at, token) in tokens.iter().enumerate() {
            let label = SECRET_SHAPES
                .iter()
                .find(|(prefix, minimum, _)| has_credential(token, prefix, *minimum))
                .map(|(_, _, label)| *label)
                .or_else(|| is_jwt(token).then_some("a JSON Web Token"))
                .or_else(|| bearer_label(&tokens, at))
                .or_else(|| url_credential(token).then_some("a URL with an embedded password"))
                .or_else(|| is_slack_webhook(token).then_some("a Slack webhook URL"));
            if let Some(label) = label {
                bail!(
                    "{name} must not contain credentials: {label} appears on line {number}; \
                     replace the value with a placeholder like <token> or $ENV_VAR and publish again"
                );
            }
        }
    }
    Ok(())
}

pub(super) fn join_tags(tags: &[String]) -> String {
    let mut unique: Vec<&str> = Vec::new();
    for tag in tags {
        if !unique.contains(&tag.as_str()) {
            unique.push(tag);
        }
    }
    unique.join(" ")
}

pub(super) fn split_tags(tags: &str) -> Vec<String> {
    tags.split_whitespace().map(str::to_owned).collect()
}

#[cfg(test)]
mod tests;
