use super::render::hash8;
use crate::vault::validate_id;
use anyhow::{Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) const MARKER_PREFIX: &str = "<!-- skillvolution-managed:agent:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    pub id: String,
    pub version: i64,
    pub hash: String,
    /// The model pinned at install (`:model=<model>`), which `sync` keeps while the tier
    /// still has it enabled.
    pub pin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    Missing,
    /// Exists but is not a regular file of ours (no valid marker, a symlink, ...).
    Foreign,
    /// Has our marker but its content no longer matches the marker's hash.
    Edited(Marker),
    Managed(Marker),
}

impl FileState {
    pub fn marker(&self) -> Option<&Marker> {
        match self {
            FileState::Edited(m) | FileState::Managed(m) => Some(m),
            _ => None,
        }
    }
}

/// The marker on the line right after the closing `---`, in its strict form and with an
/// id equal to the file stem; anything else is not ours.
pub(super) fn parse_marker(text: &str, stem: &str) -> Option<Marker> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    lines.find(|line| line.trim_end() == "---")?;
    let inner = lines
        .next()?
        .strip_prefix(MARKER_PREFIX)?
        .strip_suffix(" -->")?;
    // The pin comes last and may itself contain ':' (`ollama/llama3:8b`).
    let mut parts = inner.splitn(4, ':');
    let (id, version, hash) = (parts.next()?, parts.next()?, parts.next()?);
    let pin = match parts.next() {
        None => None,
        Some(rest) => Some(
            rest.strip_prefix("model=")
                .filter(|m| !m.is_empty() && !m.contains(char::is_whitespace))?
                .to_owned(),
        ),
    };
    let version = version.strip_prefix('v')?;
    let ok = validate_id(id).is_ok()
        && id == stem
        && !version.is_empty()
        && version.bytes().all(|b| b.is_ascii_digit())
        && hash.len() == 8
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !ok {
        return None;
    }
    Some(Marker {
        id: id.to_owned(),
        version: version.parse().ok()?,
        hash: hash.to_owned(),
        pin,
    })
}

pub fn file_state(path: &Path) -> Result<FileState> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(FileState::Missing),
        Err(e) => return Err(e).with_context(|| format!("inspect {}", path.display())),
    };
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let Some(text) = meta
        .is_file()
        .then(|| fs::read_to_string(path).ok())
        .flatten()
    else {
        return Ok(FileState::Foreign);
    };
    Ok(match parse_marker(&text, stem) {
        None => FileState::Foreign,
        Some(marker) if marker.hash == hash8(&text) => FileState::Managed(marker),
        Some(marker) => FileState::Edited(marker),
    })
}

/// The `*.md` files of `dir` that carry our marker, sorted by name.
pub fn managed_files(dir: &Path) -> Vec<(PathBuf, FileState)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| {
            let state = file_state(&path).ok()?;
            state.marker().is_some().then_some((path, state))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agents::{Agent, Target, render, render::render_pinned},
        vault::AgentMeta,
    };

    fn agent(id: &str) -> Agent {
        Agent {
            id: id.to_owned(),
            version: 1,
            description: "Reviews diffs.".to_owned(),
            content: "## Output contract\nA verdict.".to_owned(),
            meta: AgentMeta {
                role: "subagent".to_owned(),
                tier: "mid".to_owned(),
                effort: None,
                tools: None,
                skills: Vec::new(),
            },
            deprecated: false,
            scope: None,
            skill_versions: Vec::new(),
        }
    }

    #[test]
    fn marker_must_be_strict_and_match_the_stem() {
        let ok =
            "---\nname: a\n---\n<!-- skillvolution-managed:agent:my-agent:v3:0123abcd -->\nbody\n";
        let marker = parse_marker(ok, "my-agent").unwrap();
        assert_eq!((marker.version, marker.hash.as_str()), (3, "0123abcd"));
        assert!(parse_marker(ok, "other").is_none());
        for bad in [
            "---\nname: a\n---\n\n<!-- skillvolution-managed:agent:my-agent:v3:0123abcd -->\n",
            "---\nname: a\n---\n<!-- skillvolution-managed:agent:my-agent:v3:0123ABCD -->\n",
            "---\nname: a\n---\n<!-- skillvolution-managed:agent:../x:v3:0123abcd -->\n",
            "---\nname: a\n---\n<!-- skillvolution-managed:agent:my-agent:v3:0123abcd -->x\n",
            "name: a\n<!-- skillvolution-managed:agent:my-agent:v3:0123abcd -->\n",
        ] {
            assert!(parse_marker(bad, "my-agent").is_none(), "{bad}");
        }
    }

    #[test]
    fn a_pinned_model_round_trips_through_the_marker_without_touching_the_hash() {
        let agent = agent("reviewer");
        let model = Some(("ollama/llama3:8b".to_owned(), None));
        let (pinned, _) = render_pinned(
            Target::OpenCode,
            &agent,
            model.clone(),
            Some("ollama/llama3:8b"),
        );
        let (plain, _) = render(Target::OpenCode, &agent, model);
        let marker = parse_marker(&pinned, "reviewer").unwrap();
        assert_eq!(marker.pin.as_deref(), Some("ollama/llama3:8b"));
        assert_eq!(marker.hash, hash8(&pinned));
        assert_eq!(hash8(&pinned), hash8(&plain));
        assert_eq!(parse_marker(&plain, "reviewer").unwrap().pin, None);
        for bad in [":model=", ":model=a b", ":other=x"] {
            let text = format!(
                "---\nname: a\n---\n<!-- skillvolution-managed:agent:my-agent:v3:0123abcd{bad} -->\n"
            );
            assert!(parse_marker(&text, "my-agent").is_none(), "{text}");
        }
    }

    #[test]
    fn hash_ignores_markers_line_endings_and_trailing_newline() {
        let a = "---\nx: 1\n---\n<!-- skillvolution-managed:agent:a:v1:00000000 -->\nbody\n";
        let b = "---\r\nx: 1\r\n---\r\nbody";
        assert_eq!(hash8(a), hash8(b));
        // Only the marker at its position is ignored: an extra marker-looking line is an edit.
        let extra = "---\nx: 1\n---\n<!-- skillvolution-managed:agent:a:v1:00000000 -->\n<!-- skillvolution-managed:agent:a:v1:11111111 -->\nbody\n";
        assert_ne!(hash8(a), hash8(extra));
        assert_ne!(hash8(a), hash8("---\nx: 2\n---\nbody\n"));
    }

    #[test]
    fn rendered_files_are_managed() {
        let agent = agent("reviewer");
        for target in Target::all() {
            let (text, _) = render(target, &agent, None);
            let marker = parse_marker(&text, "reviewer").unwrap();
            assert_eq!(marker.hash, hash8(&text));
        }
    }
}
