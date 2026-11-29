use super::{Agent, Target, marker::MARKER_PREFIX};

/// Appended to the body of an agent with vault skills; `import` strips it back out.
pub(super) const SKILLS_LINE: &str = "Before starting, load these vault skills with get_skill, passing the version number shown (the #hash only detects content changes; do not pass it): ";
/// Follows `SKILLS_LINE`, asking the subagent to report the skills it loaded.
pub(super) const REPORT_LINE: &str = "Before returning, call report_skill_outcome once for each of them (helped, failed with the wrong step, or not_applicable).";

fn body(agent: &Agent) -> String {
    let mut body = agent.content.trim_end().to_owned();
    // Skills that are not available are left out: there is no version to pin.
    let items: Vec<String> = agent
        .meta
        .skills
        .iter()
        .filter_map(|skill| {
            let (_, version, hash) = agent.skill_versions.iter().find(|(id, ..)| id == skill)?;
            Some(format!("{skill} v{version} (#{hash})"))
        })
        .collect();
    if !items.is_empty() {
        body += &format!("\n\n{SKILLS_LINE}{}.\n{REPORT_LINE}", items.join(", "));
    }
    body.push('\n');
    body
}

// ponytail: FNV-1a 32-bit instead of a hash crate; it only has to notice hand edits.
/// 8 lowercase hex digits of FNV-1a over `bytes`.
pub(super) fn fnv8(bytes: &[u8]) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for &byte in bytes {
        hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

/// 8 lowercase hex digits of FNV-1a over the file's lines minus the marker line (the one
/// right after the closing `---`; any other marker-looking line is content) and a leading
/// BOM, joined by `\n`, so line endings and a trailing newline don't matter.
pub(super) fn hash8(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines: Vec<&str> = text.lines().collect();
    let closing = lines.iter().skip(1).position(|l| l.trim_end() == "---");
    if let Some(at) = closing.map(|i| i + 2)
        && lines.get(at).is_some_and(|l| l.starts_with(MARKER_PREFIX))
    {
        lines.remove(at);
    }
    fnv8(lines.join("\n").as_bytes())
}

/// The file `target` gets for `agent`, and warnings about what it cannot express.
pub fn render(
    target: Target,
    agent: &Agent,
    model: Option<(String, Option<String>)>,
) -> (String, Vec<String>) {
    render_pinned(target, agent, model, None)
}

/// `render`, recording `pin` (a model chosen explicitly at install) in the marker as
/// `:model=<pin>`, so `sync` keeps it. The marker line is outside the hash.
pub(super) fn render_pinned(
    target: Target,
    agent: &Agent,
    model: Option<(String, Option<String>)>,
    pin: Option<&str>,
) -> (String, Vec<String>) {
    let (front, mut warnings) = (target.spec().render)(agent, model.as_ref());
    if model.is_none() {
        warnings.push(format!(
            "no {} model for tier {}; the client inherits its own (set one with \
             `skillvolution agents models set {} {} <model>`)",
            target.display_name(),
            agent.meta.tier,
            target.token(),
            agent.meta.tier
        ));
    }
    let front = front.join("\n");
    let body = body(agent);
    let hash = hash8(&format!("---\n{front}\n---\n{body}"));
    let pin = pin.map(|m| format!(":model={m}")).unwrap_or_default();
    let marker = format!(
        "{MARKER_PREFIX}{}:v{}:{hash}{pin} -->",
        agent.id, agent.version
    );
    (format!("---\n{front}\n---\n{marker}\n{body}"), warnings)
}
