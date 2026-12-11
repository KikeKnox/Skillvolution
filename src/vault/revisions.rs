use super::agent::{AgentMeta, parse_meta, skill_unavailable, validate_agent};
use super::{
    Vault, join_tags, split_tags, validate_id, validate_no_secrets, validate_sections,
    validate_single_line, validate_tags, validate_text,
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

const REVISION_SELECT: &str = "SELECT r.id, r.version, s.scope, r.description, r.tags, r.content,
    r.evidence, r.expected_version, r.status, r.created_at, r.reviewed_at, r.review_note,
    s.kind, r.meta
    FROM revisions r JOIN skills s ON s.id = r.id";
const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%SZ', 'now')";
/// The only evaluator verdicts that may be published; `discard` and anything
/// else is refused.
const KEEP_VERDICTS: [&str; 2] = ["keep global", "keep project"];

fn is_skill(kind: &str) -> bool {
    kind == "skill"
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Revision {
    pub id: String,
    pub version: i64,
    pub scope: Option<String>,
    pub description: String,
    pub tags: Vec<String>,
    pub content: String,
    pub evidence: String,
    pub expected_version: i64,
    pub status: String,
    pub created_at: String,
    pub reviewed_at: Option<String>,
    pub review_note: Option<String>,
    /// `skill` or `agent`; left out of JSON for skills.
    #[serde(skip_serializing_if = "is_skill")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<AgentMeta>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SkillView {
    pub id: String,
    pub version: i64,
    pub scope: Option<String>,
    pub deprecated: bool,
    pub description: String,
    pub tags: Vec<String>,
    pub content: String,
    /// `skill` or `agent`; left out of JSON for skills.
    #[serde(skip_serializing_if = "is_skill")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<AgentMeta>,
}

pub struct Proposal<'a> {
    pub id: &'a str,
    pub description: &'a str,
    pub tags: &'a [String],
    pub content: &'a str,
    pub evidence: &'a str,
    pub expected_version: i64,
    pub scope: Option<&'a str>,
    /// The fresh-context evaluator's verdict line, verbatim.
    pub verdict: &'a str,
    /// Its one-line reason, verbatim.
    pub verdict_reason: &'a str,
    /// Acknowledges that the version being replaced has more helped than
    /// failed reports and that its content was merged, not rewritten.
    pub replaces_proven: bool,
}

fn revision_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Revision> {
    Ok(Revision {
        id: row.get(0)?,
        version: row.get(1)?,
        scope: row.get(2)?,
        description: row.get(3)?,
        tags: split_tags(&row.get::<_, String>(4)?),
        content: row.get(5)?,
        evidence: row.get(6)?,
        expected_version: row.get(7)?,
        status: row.get(8)?,
        created_at: row.get(9)?,
        reviewed_at: row.get(10)?,
        review_note: row.get(11)?,
        kind: row.get(12)?,
        meta: parse_meta(row.get(13)?)?,
    })
}

fn current_version(conn: &Connection, id: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM revisions WHERE id = ?1 AND status = 'published'",
        [id],
        |row| row.get(0),
    )?)
}

/// The helped/failed reports recorded against `version` — the history a
/// wholesale replacement mostly gives up: outcome counts are per revision, and
/// the next version inherits only half of this net record in ranking.
fn outcome_score(conn: &Connection, id: &str, version: i64) -> Result<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(result = 'helped'), 0), COALESCE(SUM(result = 'failed'), 0)
         FROM outcomes WHERE id = ?1 AND version = ?2",
        params![id, version],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

fn load(conn: &Connection, id: &str, version: i64) -> Result<Revision> {
    validate_id(id)?;
    ensure!(version > 0, "version must be positive");
    conn.query_row(
        &format!("{REVISION_SELECT} WHERE r.id = ?1 AND r.version = ?2"),
        params![id, version],
        revision_row,
    )
    .optional()?
    .with_context(|| format!("no revision {id} version {version}"))
}

/// Replaces `id`'s `skills_fts` row with fresh content, keyed by rowid so a
/// stale entry can never linger under the old id text. Shared by `propose`,
/// whose own new revision is the content, and by `transfer`'s purge/import,
/// which repoint the row at whichever revision ends up latest-published.
pub(super) fn replace_fts_row(
    tx: &Connection,
    id: &str,
    description: &str,
    tags: &str,
    content: &str,
) -> Result<()> {
    tx.execute(
        "DELETE FROM skills_fts WHERE rowid = (SELECT fts_rowid FROM skills WHERE id = ?1)",
        [id],
    )?;
    tx.execute(
        "INSERT INTO skills_fts (id, description, tags, content) VALUES (?1, ?2, ?3, ?4)",
        params![id, description, tags, content],
    )?;
    tx.execute(
        "UPDATE skills SET fts_rowid = ?2 WHERE id = ?1",
        params![id, tx.last_insert_rowid()],
    )?;
    Ok(())
}

/// Removes `id`'s `skills_fts` row without replacing it, for when no
/// published revision remains to index.
pub(super) fn clear_fts_row(tx: &Connection, id: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM skills_fts WHERE rowid = (SELECT fts_rowid FROM skills WHERE id = ?1)",
        [id],
    )?;
    tx.execute("UPDATE skills SET fts_rowid = NULL WHERE id = ?1", [id])?;
    Ok(())
}

fn render(revision: &Revision) -> String {
    let mut text = format!(
        "description: {}\ntags: {}\n\n{}",
        revision.description,
        revision.tags.join(", "),
        revision.content
    );
    if let Some(meta) = &revision.meta {
        // serde_json can't fail on this plain struct.
        text = format!(
            "meta: {}\n{text}",
            serde_json::to_string(meta).unwrap_or_default()
        );
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// The error for reusing an id whose stored entry is of another kind.
pub fn kind_conflict(id: &str, stored_kind: &str) -> String {
    let article = if stored_kind == "agent" { "an" } else { "a" };
    format!("{id} already exists as {article} {stored_kind}; choose a different id")
}

/// `Vault::check_proposal`.
fn check_proposal(proposal: &Proposal<'_>, meta: Option<&AgentMeta>) -> Result<()> {
    let Proposal {
        id,
        description,
        tags,
        content,
        evidence,
        expected_version,
        scope,
        verdict,
        verdict_reason,
        ..
    } = *proposal;
    validate_id(id)?;
    if meta.is_some()
        && let Some(reason) = super::reserved_agent_id(id)
    {
        bail!("agent id {id} is reserved: {reason}");
    }
    validate_single_line("description", description, 280)?;
    validate_tags(tags)?;
    validate_text("content", content, 65_536)?;
    match meta {
        Some(meta) => validate_agent(content, meta)?,
        None => validate_sections(content)?,
    }
    validate_text("evidence", evidence, 16_384)?;
    validate_single_line("verdict_reason", verdict_reason, 280)?;
    let verdict = verdict.trim().to_ascii_lowercase();
    ensure!(
        verdict != "discard",
        "the evaluator discarded this candidate; do not publish it — tell the user the lesson was evaluated and dropped"
    );
    ensure!(
        KEEP_VERDICTS.contains(&verdict.as_str()),
        "verdict must be exactly {} — relay the evaluator's verdict line, do not paraphrase it",
        KEEP_VERDICTS.join(" or ")
    );
    ensure!(
        expected_version >= 0,
        "expected_version must be nonnegative"
    );
    if let Some(scope) = scope {
        validate_id(scope).context("invalid project scope")?;
    }
    ensure!(
        (verdict == "keep project") == scope.is_some(),
        "verdict {verdict} does not match scope {}; keep project requires scope project and keep global requires scope global",
        scope.unwrap_or("global")
    );
    validate_no_secrets("description", description)?;
    validate_no_secrets("content", content)?;
    validate_no_secrets("evidence", evidence)?;
    validate_no_secrets("verdict_reason", verdict_reason)?;
    Ok(())
}

impl Vault {
    pub fn propose(&mut self, proposal: &Proposal<'_>) -> Result<Revision> {
        self.propose_entry(proposal, None)
    }

    /// Publishes an agent: `content` needs `## Output contract` instead of the
    /// skill sections, and `meta` is validated and stored with the revision. An
    /// id is a skill or an agent for good, fixed at its first publication.
    pub fn propose_agent(&mut self, proposal: &Proposal<'_>, meta: &AgentMeta) -> Result<Revision> {
        self.propose_entry(proposal, Some(meta))
    }

    /// Everything `propose` and `propose_agent` check of a proposal before looking at the
    /// vault: the text fields, the verdict and the scope. Writes nothing.
    pub fn check_proposal(&self, proposal: &Proposal<'_>, meta: Option<&AgentMeta>) -> Result<()> {
        check_proposal(proposal, meta)
    }

    fn propose_entry(
        &mut self,
        proposal: &Proposal<'_>,
        meta: Option<&AgentMeta>,
    ) -> Result<Revision> {
        let Proposal {
            id,
            description,
            tags,
            content,
            evidence,
            expected_version,
            scope,
            verdict,
            verdict_reason,
            replaces_proven,
        } = *proposal;
        check_proposal(proposal, meta)?;
        let kind = if meta.is_some() { "agent" } else { "skill" };
        let meta_json = meta.map(serde_json::to_string).transpose()?;
        let verdict = verdict.trim().to_ascii_lowercase();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT OR IGNORE INTO skills (id, scope, kind) VALUES (?1, ?2, ?3)",
            params![id, scope, kind],
        )?;
        let (stored_scope, stored_kind): (Option<String>, String) = tx.query_row(
            "SELECT scope, kind FROM skills WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        ensure!(stored_kind == kind, "{}", kind_conflict(id, &stored_kind));
        ensure!(
            stored_scope.as_deref() == scope,
            "{kind} {id} already exists with scope {}; choose a different id",
            stored_scope.as_deref().unwrap_or("global")
        );
        if let Some(meta) = meta {
            let (mut bad, mut global) = (Vec::new(), Vec::new());
            for skill in &meta.skills {
                match skill_unavailable(&tx, skill, scope)? {
                    Some(reason) if reason.starts_with("project-scoped;") => {
                        global.push(format!("skills: `{skill}` is {reason}"));
                    }
                    Some(reason) => bad.push(format!("{skill} ({reason})")),
                    None => {}
                }
            }
            if !bad.is_empty() {
                global.insert(
                    0,
                    format!(
                        "skills: must be published skills visible from the agent's scope; not available: {}",
                        bad.join(", ")
                    ),
                );
            }
            ensure!(global.is_empty(), "{}", global.join("; "));
        }
        let current = current_version(&tx, id)?;
        ensure!(
            current == expected_version,
            "stale base: expected {expected_version}, current published version is {current}"
        );
        let (helped, failed) = outcome_score(&tx, id, expected_version)?;
        ensure!(
            replaces_proven || helped <= failed,
            "version {expected_version} of {id} is proven (helped {helped}, failed {failed}); publishing over it starts fresh counts and carries this record into ranking at only half weight; \
             merge it into your lesson instead of rewriting it and set replaces_proven true, or publish the new lesson under its own id"
        );
        let version: i64 = tx.query_row(
            "SELECT COALESCE(MAX(version), 0) + 1 FROM revisions WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?;
        let review_note = format!("{verdict}: {verdict_reason}");
        let revision = tx.query_row(
            &format!(
                "INSERT INTO revisions (id, version, description, tags, content, evidence, expected_version, status, reviewed_at, review_note, meta)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'published', {NOW}, ?8, ?9)
                 RETURNING description, tags, content, evidence, status, created_at, reviewed_at, review_note"
            ),
            params![id, version, description, join_tags(tags), content, evidence, expected_version, review_note, meta_json],
            |row| {
                Ok(Revision {
                    id: id.to_owned(),
                    version,
                    scope: stored_scope,
                    description: row.get(0)?,
                    tags: split_tags(&row.get::<_, String>(1)?),
                    content: row.get(2)?,
                    evidence: row.get(3)?,
                    expected_version,
                    status: row.get(4)?,
                    created_at: row.get(5)?,
                    reviewed_at: row.get(6)?,
                    review_note: row.get(7)?,
                    kind: kind.to_owned(),
                    meta: meta.cloned(),
                })
            },
        )?;
        // Agents are never indexed: they would skew the skills' bm25 statistics.
        if meta.is_none() {
            replace_fts_row(
                &tx,
                id,
                &revision.description,
                &revision.tags.join(" "),
                &revision.content,
            )?;
        }
        tx.commit()?;
        Ok(revision)
    }

    pub fn get(&self, id: &str, version: Option<i64>, project: Option<&str>) -> Result<SkillView> {
        validate_id(id)?;
        ensure!(version.is_none_or(|v| v > 0), "version must be positive");
        let version = match version {
            Some(version) => version,
            None => current_version(&self.conn, id)?,
        };
        self.conn
            .query_row(
                "SELECT r.id, r.version, s.scope, s.deprecated, r.description, r.tags, r.content,
                        s.kind, r.meta
                 FROM revisions r JOIN skills s ON s.id = r.id
                 WHERE r.id = ?1 AND r.version = ?2 AND r.status = 'published'
                   AND (s.scope IS NULL OR s.scope = ?3)",
                params![id, version, project],
                |row| {
                    Ok(SkillView {
                        id: row.get(0)?,
                        version: row.get(1)?,
                        scope: row.get(2)?,
                        deprecated: row.get(3)?,
                        description: row.get(4)?,
                        tags: split_tags(&row.get::<_, String>(5)?),
                        content: row.get(6)?,
                        kind: row.get(7)?,
                        meta: parse_meta(row.get(8)?)?,
                    })
                },
            )
            .optional()?
            .with_context(|| format!("no published skill {id} is visible from this project"))
    }

    pub fn inspect(&self, id: &str, version: i64) -> Result<Revision> {
        load(&self.conn, id, version)
    }

    /// The current published version of `id`, or 0 when it has none.
    pub fn published_version(&self, id: &str) -> Result<i64> {
        validate_id(id)?;
        current_version(&self.conn, id)
    }

    /// The stored kind (`skill` or `agent`) of `id`, or `None` when unknown.
    pub fn kind(&self, id: &str) -> Result<Option<String>> {
        validate_id(id)?;
        Ok(self
            .conn
            .query_row("SELECT kind FROM skills WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?)
    }

    /// The highest version of `id` in any status, so `show` can default to the
    /// newest revision even when it isn't published.
    pub fn latest_version(&self, id: &str) -> Result<i64> {
        validate_id(id)?;
        self.conn
            .query_row(
                "SELECT MAX(version) FROM revisions WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<i64>>(0),
            )?
            .with_context(|| format!("unknown skill: {id}"))
    }

    pub fn diff(&self, id: &str, version: i64) -> Result<String> {
        let revision = self.inspect(id, version)?;
        // The base revision can be gone (purged): diff against nothing rather
        // than failing, so a later revision stays inspectable.
        let mut base_label = format!("{id} v{}", revision.expected_version);
        let base = match revision.expected_version {
            0 => String::new(),
            base_version => match self.inspect(id, base_version) {
                Ok(base_revision) => render(&base_revision),
                Err(_) => {
                    base_label.push_str(" (purged)");
                    String::new()
                }
            },
        };
        let new = render(&revision);
        if base == new {
            return Ok(format!("{id} v{version}: no changes from its base\n"));
        }
        Ok(similar::TextDiff::from_lines(&base, &new)
            .unified_diff()
            .context_radius(3)
            .header(&base_label, &format!("{id} v{version}"))
            .to_string())
    }
}
