use super::{Check, Fix};
use crate::setup::{self, ClientKind, Edit};
use crate::vault::{self, Vault};
use anyhow::{Context, Result};
use std::path::Path;

/// Applies every check's `Fix`, returning one line per repair. A failed repair is
/// reported and the rest still run.
pub(super) fn repair(db: &Path, checks: &[Check]) -> Vec<String> {
    let mut lines = Vec::new();
    for check in checks {
        let Some(fix) = &check.fix else { continue };
        lines.push(match fix {
            Fix::Manual(guidance) => format!("[not fixable] {}: {guidance}", check.name),
            fix => match apply(fix, db) {
                Ok(done) => format!("[fixed] {}: {done}", check.name),
                Err(error) => format!("[fix failed] {}: {error:#}", check.name),
            },
        });
    }
    lines
}

fn apply(fix: &Fix, db: &Path) -> Result<String> {
    match fix {
        Fix::Migrate => {
            Vault::open(db).with_context(|| format!("open {}", db.display()))?;
            Ok(format!("migrated to v{}", vault::schema_version()))
        }
        Fix::RebuildSearchIndex => {
            let mut vault = Vault::open(db).with_context(|| format!("open {}", db.display()))?;
            let indexed = vault.rebuild_search_index()?;
            Ok(format!("rebuilt, {indexed} skill(s) indexed"))
        }
        Fix::Client { kind, bin, changes } => {
            setup::write_all(
                changes
                    .iter()
                    .map(|(path, content)| Edit::Write(path.clone(), content.clone()))
                    .collect(),
            )?;
            let mut done = format!(
                "re-applied `skillvolution setup --client {}` (bin {})",
                kind.token(),
                bin.display()
            );
            if *kind == ClientKind::ClaudeCode {
                done = format!("{done}; {}", setup::register_claude_code_mcp(bin, db)?);
            }
            Ok(done)
        }
        Fix::RegisterClaudeMcp(bin) => setup::register_claude_code_mcp(bin, db),
        Fix::RecordVersion { kind, version } => {
            let vault = Vault::open(db).with_context(|| format!("open {}", db.display()))?;
            vault.record_client_version(*kind, *version)?;
            Ok(format!("recorded {} {version}", kind.display_name()))
        }
        Fix::PromoteAgents => {
            let vault = Vault::open(db).with_context(|| format!("open {}", db.display()))?;
            let status = vault.promotion_status()?;
            let mut errors = Vec::new();
            let promoted =
                crate::agent_session::promote(&vault, &status.candidates, &mut |e| errors.push(e));
            if let Some(error) = errors.into_iter().next() {
                return Err(error);
            }
            let left: Vec<&str> = status
                .candidates
                .iter()
                .map(|c| c.id.as_str())
                .filter(|id| !promoted.iter().any(|p| p == id))
                .collect();
            let mut message = format!("installed per user: {}", promoted.join(", "));
            if !left.is_empty() {
                message.push_str(&format!(
                    "; still candidates (no per-user copy of ours: edited by hand, or no client set up per user): {}",
                    left.join(", ")
                ));
            }
            Ok(message)
        }
        Fix::Manual(guidance) => Ok((*guidance).to_owned()),
    }
}
