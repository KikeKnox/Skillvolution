use super::*;

/// Tables keyed by the id in `subject`: a purge removes the id's usage history with it,
/// so a later skill published under the same id does not inherit it.
const TELEMETRY_TABLES: [&str; 3] = ["events", "event_counts", "event_totals"];

impl Vault {
    /// Rebuilds `skills_fts` from scratch in one IMMEDIATE transaction: clears it,
    /// then indexes every skill's latest published revision (deprecated skills
    /// included; `search` hides them at query time) and repoints `fts_rowid`.
    /// Returns how many skills ended up indexed. Used by `doctor --fix`.
    pub fn rebuild_search_index(&mut self) -> Result<usize> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM skills_fts", [])?;
        tx.execute("UPDATE skills SET fts_rowid = NULL", [])?;
        let ids: Vec<String> = tx
            .prepare("SELECT id FROM skills ORDER BY id")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in &ids {
            refresh_fts(&tx, id)?;
        }
        let indexed: i64 = tx.query_row(
            "SELECT COUNT(*) FROM skills WHERE fts_rowid IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        tx.commit()?;
        Ok(indexed as usize)
    }

    /// Permanently deletes one revision (`version = Some`) or a whole skill,
    /// including its outcomes, loads, and search-index row, in one IMMEDIATE
    /// transaction. `secure_delete` is turned on for this connection first so
    /// SQLite overwrites the freed pages instead of merely unlinking them,
    /// then `VACUUM` (and a WAL checkpoint) after commit rewrites the file so
    /// the purged content does not linger in either the main database file or
    /// the `-wal` file. That compaction is best effort, reported in
    /// `compacted`: the deletion is already committed by then.
    ///
    /// Refuses to remove a skill that a current agent revision lists in
    /// `skills:`; `purge_forced` skips that check.
    pub fn purge(&mut self, id: &str, version: Option<i64>) -> Result<PurgeReport> {
        self.purge_checked(id, version, false)
    }

    pub fn purge_forced(&mut self, id: &str, version: Option<i64>) -> Result<PurgeReport> {
        self.purge_checked(id, version, true)
    }

    fn purge_checked(
        &mut self,
        id: &str,
        version: Option<i64>,
        force: bool,
    ) -> Result<PurgeReport> {
        validate_id(id)?;
        self.conn.pragma_update(None, "secure_delete", "ON")?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM skills WHERE id = ?1)",
                [id],
                |row| row.get::<_, bool>(0)
            )?,
            "unknown skill: {id}"
        );
        let removes_skill = version.is_none()
            || tx.query_row(
                "SELECT COUNT(*) FROM revisions
                 WHERE id = ?1 AND status = 'published' AND version != ?2",
                params![id, version],
                |row| row.get::<_, i64>(0),
            )? == 0;
        // Computed whenever the skill stops being published (even if superseded rows
        // remain) or its current version goes away: agents pin the current version.
        let removes_current = version.is_some_and(|v| {
            tx.query_row(
                "SELECT COALESCE(MAX(version), 0) FROM revisions WHERE id = ?1 AND status = 'published'",
                [id],
                |row| row.get::<_, i64>(0),
            )
            .is_ok_and(|current| current == v)
        });
        let users: Vec<String> = if removes_skill || removes_current {
            tx.prepare(
                "SELECT c.id FROM current_skills c, json_each(c.meta, '$.skills') j
                 WHERE c.kind = 'agent' AND j.value = ?1 ORDER BY c.id",
            )?
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?
        } else {
            Vec::new()
        };
        if !force {
            ensure!(
                users.is_empty(),
                "{id} is used by agent(s) {}; purging it (or its current version) breaks or re-pins them (pass --force to purge anyway)",
                users.join(", ")
            );
        }
        let mut report = match version {
            None => {
                tx.execute("DELETE FROM loads WHERE id = ?1", [id])?;
                for table in TELEMETRY_TABLES {
                    tx.execute(&format!("DELETE FROM {table} WHERE subject = ?1"), [id])?;
                }
                let outcomes = tx.execute("DELETE FROM outcomes WHERE id = ?1", [id])?;
                let revisions = tx.execute("DELETE FROM revisions WHERE id = ?1", [id])?;
                revisions::clear_fts_row(&tx, id)?;
                tx.execute("DELETE FROM skills WHERE id = ?1", [id])?;
                PurgeReport {
                    revisions,
                    outcomes,
                    skill_removed: true,
                    compacted: false,
                    agents_listing: users,
                    agent_warnings: Vec::new(),
                    still_published: false,
                }
            }
            Some(version) => {
                ensure!(version > 0, "version must be positive");
                ensure!(
                    tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM revisions WHERE id = ?1 AND version = ?2)",
                        params![id, version],
                        |row| row.get::<_, bool>(0)
                    )?,
                    "unknown version: {id} v{version}"
                );
                tx.execute(
                    "DELETE FROM loads WHERE id = ?1 AND version = ?2",
                    params![id, version],
                )?;
                for table in TELEMETRY_TABLES {
                    tx.execute(
                        &format!("DELETE FROM {table} WHERE subject = ?1 AND version = ?2"),
                        params![id, version],
                    )?;
                }
                let outcomes = tx.execute(
                    "DELETE FROM outcomes WHERE id = ?1 AND version = ?2",
                    params![id, version],
                )?;
                let revisions = tx.execute(
                    "DELETE FROM revisions WHERE id = ?1 AND version = ?2",
                    params![id, version],
                )?;
                let remaining: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM revisions WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )?;
                let skill_removed = remaining == 0;
                if skill_removed {
                    revisions::clear_fts_row(&tx, id)?;
                    tx.execute("DELETE FROM skills WHERE id = ?1", [id])?;
                } else {
                    refresh_fts(&tx, id)?;
                }
                let mut agent_warnings = Vec::new();
                if removes_current && !skill_removed {
                    let current: Option<(String, Option<String>, Option<String>)> = tx
                        .query_row(
                            "SELECT kind, scope, meta FROM current_skills WHERE id = ?1",
                            [id],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                        )
                        .optional()?;
                    if let Some((kind, scope, meta)) = current
                        && kind == "agent"
                        && let Some(meta) = parse_meta(meta)?
                    {
                        for skill in &meta.skills {
                            if let Some(reason) = super::super::agent::skill_unavailable(
                                &tx,
                                skill,
                                scope.as_deref(),
                            )? {
                                agent_warnings.push(format!(
                                    "[warning] agent {id}: skill {skill} is not available ({reason})"
                                ));
                            }
                        }
                    }
                }
                PurgeReport {
                    revisions,
                    outcomes,
                    skill_removed,
                    compacted: false,
                    agents_listing: users,
                    agent_warnings,
                    still_published: !removes_skill,
                }
            }
        };
        tx.commit()?;
        report.compacted = self.compact().unwrap_or(false);
        Ok(report)
    }

    /// Rewrites the database file and truncates the WAL. Returns whether the
    /// checkpoint completed; other connections' open read transactions make
    /// it report busy (and can make `VACUUM` fail outright).
    fn compact(&self) -> Result<bool> {
        self.conn.execute("VACUUM", [])?;
        let busy: i64 = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        Ok(busy == 0)
    }
}
