use super::*;

impl Vault {
    /// Serializes every skill, revision, and outcome as a versioned JSON
    /// document (excluding the hook-state tables and `loads`, which are
    /// per-machine session bookkeeping and telemetry, not vault content). Skills are ordered by id,
    /// revisions by version, and outcomes by version then creation time.
    pub fn export_json(&self) -> Result<String> {
        let exported_at: String =
            self.conn
                .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%SZ', 'now')", [], |row| {
                    row.get(0)
                })?;
        let mut skill_statement = self
            .conn
            .prepare("SELECT id, scope, deprecated, kind FROM skills ORDER BY id")?;
        let mut revision_statement = self.conn.prepare(
            "SELECT id, version, description, tags, content, evidence, expected_version,
                    status, created_at, reviewed_at, review_note, meta
             FROM revisions WHERE id = ?1 ORDER BY version",
        )?;
        let mut outcome_statement = self.conn.prepare(
            "SELECT id, version, result, note, project, created_at
             FROM outcomes WHERE id = ?1 ORDER BY version, created_at",
        )?;
        let skill_rows: Vec<(String, Option<String>, bool, String)> = skill_statement
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut skills = Vec::with_capacity(skill_rows.len());
        for (id, scope, deprecated, kind) in skill_rows {
            let revisions = revision_statement
                .query_map([&id], |row| {
                    Ok(ExportRevision {
                        id: row.get(0)?,
                        version: row.get(1)?,
                        description: row.get(2)?,
                        tags: split_tags(&row.get::<_, String>(3)?),
                        content: row.get(4)?,
                        evidence: row.get(5)?,
                        expected_version: row.get(6)?,
                        status: row.get(7)?,
                        created_at: row.get(8)?,
                        reviewed_at: row.get(9)?,
                        review_note: row.get(10)?,
                        meta: row
                            .get::<_, Option<String>>(11)?
                            .map(|text| serde_json::from_str(&text))
                            .transpose()
                            .map_err(|e| {
                                rusqlite::Error::FromSqlConversionFailure(
                                    11,
                                    rusqlite::types::Type::Text,
                                    Box::new(e),
                                )
                            })?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let outcomes = outcome_statement
                .query_map([&id], |row| {
                    Ok(ExportOutcome {
                        id: row.get(0)?,
                        version: row.get(1)?,
                        result: row.get(2)?,
                        note: row.get(3)?,
                        project: row.get(4)?,
                        created_at: row.get(5)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            skills.push(ExportSkill {
                id,
                scope,
                deprecated,
                kind,
                revisions,
                outcomes,
            });
        }
        Ok(serde_json::to_string_pretty(&ExportDocument {
            format: EXPORT_FORMAT.to_owned(),
            version: if skills.iter().any(|s| s.kind == "agent") {
                EXPORT_VERSION_AGENTS
            } else {
                EXPORT_VERSION
            },
            exported_at,
            skills,
        })?)
    }

    /// Merges a document produced by `export_json` into this vault, in one
    /// IMMEDIATE transaction: any conflict aborts the whole import with no
    /// partial writes.
    ///
    /// A skill absent locally is created with its exported scope; a skill
    /// present locally must share that scope, or its whole import is
    /// refused, as is a skill listing a revision or outcome of another id.
    /// `deprecated` becomes the OR of the local and imported values.
    /// A revision that doesn't exist yet is validated exactly as `propose`
    /// validates a new one (sections, secrets) and inserted; one that exists
    /// with identical description/tags/content/evidence is skipped; one that
    /// exists but differs is a conflict that aborts the import. A `draft` or
    /// `rejected` revision (exports from before schema v5) is inserted as
    /// `superseded` with its note prefixed `legacy <status>`. Outcomes are
    /// inserted, skipping duplicates under the vault's one-report-per-day
    /// index. Every imported skill's search row is then refreshed to its
    /// latest published revision.
    pub fn import_json(&mut self, json: &str) -> Result<ImportReport> {
        let document: ExportDocument =
            serde_json::from_str(json).context("parse export document")?;
        ensure!(
            document.format == EXPORT_FORMAT
                && (document.version == EXPORT_VERSION
                    || document.version == EXPORT_VERSION_AGENTS),
            "unsupported export document (format {:?}, version {})",
            document.format,
            document.version
        );
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut report = ImportReport {
            revisions_imported: 0,
            revisions_skipped: 0,
            outcomes_imported: 0,
            outcomes_skipped: 0,
            agents_imported: Vec::new(),
        };
        for skill in &document.skills {
            validate_id(&skill.id)?;
            // A row filed under another id would bypass that skill's scope
            // check and leave its search row stale.
            for (kind, id) in skill
                .revisions
                .iter()
                .map(|r| ("revision", &r.id))
                .chain(skill.outcomes.iter().map(|o| ("outcome", &o.id)))
            {
                ensure!(
                    *id == skill.id,
                    "{kind} for skill {id} is listed under skill {}; aborting import",
                    skill.id
                );
            }
            ensure!(
                matches!(skill.kind.as_str(), "skill" | "agent"),
                "skill {} has unknown kind {:?}; aborting import",
                skill.id,
                skill.kind
            );
            if skill.kind == "agent"
                && let Some(reason) = super::super::reserved_agent_id(&skill.id)
            {
                bail!(
                    "agent id {} is reserved: {reason}; aborting import",
                    skill.id
                );
            }
            let existing: Option<(Option<String>, String)> = tx
                .query_row(
                    "SELECT scope, kind FROM skills WHERE id = ?1",
                    [&skill.id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            match existing {
                None => {
                    tx.execute(
                        "INSERT INTO skills (id, scope, deprecated, kind) VALUES (?1, ?2, ?3, ?4)",
                        params![skill.id, skill.scope, skill.deprecated, skill.kind],
                    )?;
                }
                Some((scope, kind)) => {
                    ensure!(
                        scope == skill.scope,
                        "skill {} exists with a different scope; aborting import",
                        skill.id
                    );
                    let article = |kind: &str| {
                        if kind == "agent" {
                            "an agent"
                        } else {
                            "a skill"
                        }
                    };
                    ensure!(
                        kind == skill.kind,
                        "{} already exists as {}; aborting import (the import file has it as {})",
                        skill.id,
                        article(&kind),
                        article(&skill.kind)
                    );
                    if skill.deprecated {
                        tx.execute(
                            "UPDATE skills SET deprecated = 1 WHERE id = ?1",
                            [&skill.id],
                        )?;
                    }
                }
            }
            for revision in &skill.revisions {
                ensure!(
                    (skill.kind == "agent") == revision.meta.is_some(),
                    "revision {} v{}: agent revisions need meta and skill revisions must not have it; aborting import",
                    revision.id,
                    revision.version
                );
                let meta: Option<AgentMeta> = revision
                    .meta
                    .clone()
                    .map(serde_json::from_value)
                    .transpose()?;
                let existing: Option<(String, String, String, String, Option<String>)> = tx
                    .query_row(
                        "SELECT description, tags, content, evidence, meta FROM revisions
                         WHERE id = ?1 AND version = ?2",
                        params![revision.id, revision.version],
                        |row| {
                            Ok((
                                row.get(0)?,
                                row.get(1)?,
                                row.get(2)?,
                                row.get(3)?,
                                row.get(4)?,
                            ))
                        },
                    )
                    .optional()?;
                match existing {
                    None => {
                        validate_single_line("description", &revision.description, 280)?;
                        validate_tags(&revision.tags)?;
                        validate_text("content", &revision.content, 65_536)?;
                        // No validate_sections: revisions published before the heading
                        // rule existed are legitimate history and must round-trip.
                        validate_text("evidence", &revision.evidence, 16_384)?;
                        validate_no_secrets("description", &revision.description)?;
                        validate_no_secrets("content", &revision.content)?;
                        validate_no_secrets("evidence", &revision.evidence)?;
                        if let Some(meta) = &meta {
                            let problems = agent_content_problems(&revision.content, meta);
                            ensure!(
                                problems.is_empty(),
                                "revision {} v{}: {}",
                                revision.id,
                                revision.version,
                                problems.join("; ")
                            );
                        }
                        // Exports from before schema v5 can carry draft or rejected
                        // revisions; they land superseded, as the v5 migration maps them.
                        let (status, review_note) = match revision.status.as_str() {
                            legacy @ ("draft" | "rejected") => (
                                "superseded",
                                Some(match &revision.review_note {
                                    Some(note) => format!("legacy {legacy}: {note}"),
                                    None => format!("legacy {legacy}"),
                                }),
                            ),
                            status => (status, revision.review_note.clone()),
                        };
                        tx.execute(
                            "INSERT INTO revisions (id, version, description, tags, content, evidence,
                                expected_version, status, created_at, reviewed_at, review_note, meta)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                            params![
                                revision.id,
                                revision.version,
                                revision.description,
                                join_tags(&revision.tags),
                                revision.content,
                                revision.evidence,
                                revision.expected_version,
                                status,
                                revision.created_at,
                                revision.reviewed_at,
                                review_note,
                                meta.as_ref().map(serde_json::to_string).transpose()?,
                            ],
                        )?;
                        report.revisions_imported += 1;
                        if skill.kind == "agent" && !report.agents_imported.contains(&skill.id) {
                            report.agents_imported.push(skill.id.clone());
                        }
                    }
                    Some((description, tags, content, evidence, stored_meta)) => {
                        ensure!(
                            description == revision.description
                                && split_tags(&tags) == revision.tags
                                && content == revision.content
                                && evidence == revision.evidence
                                && parse_meta(stored_meta)? == meta,
                            "revision {} v{} conflicts with an existing revision with different content",
                            revision.id,
                            revision.version
                        );
                        report.revisions_skipped += 1;
                    }
                }
            }
            for outcome in &skill.outcomes {
                let inserted = tx.execute(
                    "INSERT OR IGNORE INTO outcomes (id, version, result, note, project, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        outcome.id,
                        outcome.version,
                        outcome.result,
                        outcome.note,
                        outcome.project,
                        outcome.created_at,
                    ],
                )?;
                if inserted == 1 {
                    report.outcomes_imported += 1;
                } else {
                    report.outcomes_skipped += 1;
                }
            }
            refresh_fts(&tx, &skill.id)?;
        }
        tx.commit()?;
        Ok(report)
    }
}
