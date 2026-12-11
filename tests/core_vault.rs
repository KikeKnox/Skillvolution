#[path = "support/mod.rs"]
mod support;

use skillvolution::clients::{ClientKind, Version};
use skillvolution::vault::{ModelSelector, Proposal, Vault};
use support::Draft;

fn open() -> (tempfile::TempDir, Vault) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(&dir.path().join("skills.db")).unwrap();
    (dir, vault)
}

// --- validation --------------------------------------------------------

#[test]
fn get_and_inspect_return_not_found_for_unknown_ids() {
    let (_dir, vault) = open();
    for id in ["missing", "unknown-id"] {
        assert!(vault.get(id, None, None).is_err());
        assert!(vault.inspect(id, 1).is_err());
    }
}

#[test]
fn get_inspect_outcomes_and_deprecate_reject_malformed_ids() {
    let (_dir, vault) = open();
    let bad_id = "Upper";
    assert!(
        vault
            .get(bad_id, None, None)
            .unwrap_err()
            .to_string()
            .contains("id must")
    );
    assert!(
        vault
            .inspect(bad_id, 1)
            .unwrap_err()
            .to_string()
            .contains("id must")
    );
    assert!(
        vault
            .outcomes(bad_id)
            .unwrap_err()
            .to_string()
            .contains("id must")
    );
    assert!(
        vault
            .set_deprecated(bad_id, true)
            .unwrap_err()
            .to_string()
            .contains("id must")
    );
}

#[test]
fn get_and_inspect_reject_non_positive_versions() {
    let (_dir, vault) = open();
    assert!(
        vault
            .get("valid-id", Some(0), None)
            .unwrap_err()
            .to_string()
            .contains("version must")
    );
    assert!(
        vault
            .inspect("valid-id", 0)
            .unwrap_err()
            .to_string()
            .contains("version must")
    );
}

#[test]
fn rejects_invalid_proposals_before_writing() {
    let (_dir, mut vault) = open();
    let valid_content = support::sectioned("Content body");
    let base = |id, description, content, evidence, expected_version| Proposal {
        id,
        description,
        tags: &[],
        content,
        evidence,
        expected_version,
        scope: None,
        verdict: "keep global",
        verdict_reason: "Verified and reusable",
        replaces_proven: false,
    };
    let long_id = "a".repeat(65);
    for id in ["", "Upper", long_id.as_str()] {
        let proposal = base(id, "Use when testing", &valid_content, "Evidence text", 0);
        assert!(vault.propose(&proposal).is_err(), "accepted id {id:?}");
    }
    let long_description = "d".repeat(281);
    for description in ["", long_description.as_str(), "two\nlines"] {
        let proposal = base("valid-id", description, &valid_content, "Evidence text", 0);
        assert!(
            vault.propose(&proposal).is_err(),
            "accepted description {description:?}"
        );
    }
    let long_content = "x".repeat(65_537);
    for content in ["", long_content.as_str(), "nul\0body"] {
        let proposal = base("valid-id", "Use when testing", content, "Evidence text", 0);
        assert!(
            vault.propose(&proposal).is_err(),
            "accepted content {content:?}"
        );
    }
    let long_evidence = "x".repeat(16_385);
    for evidence in ["", long_evidence.as_str(), "nul\0evidence"] {
        let proposal = base("valid-id", "Use when testing", &valid_content, evidence, 0);
        assert!(
            vault.propose(&proposal).is_err(),
            "accepted evidence {evidence:?}"
        );
    }
    assert!(
        vault
            .propose(&base(
                "valid-id",
                "Use when testing",
                &valid_content,
                "Evidence text",
                -1
            ))
            .is_err()
    );
    let valid = Draft::new("valid-id").propose(&mut vault);
    assert_eq!(valid.version, 1);
}

#[test]
fn rejects_invalid_tags_and_keeps_valid_ones_in_order() {
    let (_dir, mut vault) = open();
    let too_many = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
    assert!(
        vault
            .propose(&Draft::new("skill-a").tags(&too_many).proposal())
            .is_err()
    );
    assert!(
        vault
            .propose(&Draft::new("skill-b").tags(&["Bad_Tag"]).proposal())
            .is_err()
    );
    let long_tag = "a".repeat(33);
    assert!(
        vault
            .propose(&Draft::new("skill-c").tags(&[long_tag.as_str()]).proposal())
            .is_err()
    );
    let revision = vault
        .propose(&Draft::new("skill-d").tags(&["rust", "sqlite"]).proposal())
        .unwrap();
    assert_eq!(revision.tags, vec!["rust", "sqlite"]);
}

#[test]
fn content_missing_any_required_section_is_rejected() {
    let (_dir, mut vault) = open();
    let sections = [
        "## When to use\nDo the thing.\n",
        "## Procedure\n1. Do it.\n",
        "## Pitfalls\n- None.\n",
        "## Verification\nCheck it.\n",
    ];
    for skip in 0..sections.len() {
        let content: String = sections
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != skip)
            .map(|(_, s)| *s)
            .collect();
        assert!(
            vault
                .propose(&Draft::new("skill").raw_content(&content).proposal())
                .is_err(),
            "accepted content missing section {skip}: {content:?}"
        );
    }
}

#[test]
fn sections_present_but_out_of_order_are_rejected() {
    let (_dir, mut vault) = open();
    let content = "## Procedure\n1. Do it.\n## When to use\nDo the thing.\n\
                   ## Verification\nCheck it.\n## Pitfalls\n- None.\n";
    assert!(
        vault
            .propose(&Draft::new("skill").raw_content(content).proposal())
            .is_err()
    );
}

#[test]
fn sections_accept_case_variation_whitespace_extra_sections_and_leading_prose() {
    let (_dir, mut vault) = open();
    let content = "Some prose before the first heading.\n\n  ## WHEN TO USE  \n\
                   Do the thing.\n## Rollback\nUndo if needed.\n## Procedure\n1. Do it.\n\
                   ## Pitfalls\n- None.\n## Verification\nCheck it.\n";
    assert!(
        vault
            .propose(&Draft::new("skill").raw_content(content).proposal())
            .is_ok()
    );
}

#[test]
fn requires_a_keep_verdict_and_records_it_as_the_review_note() {
    let (_dir, mut vault) = open();
    let reason = "Reproduced twice and reusable outside this repository";
    let published = Draft::new("skill")
        .verdict_reason(reason)
        .propose(&mut vault);
    assert_eq!(
        published.review_note.as_deref(),
        Some(format!("keep global: {reason}").as_str())
    );
    assert!(published.reviewed_at.is_some());
    let stored = vault.inspect("skill", published.version).unwrap();
    assert_eq!(stored.review_note, published.review_note);
    assert_eq!(stored.reviewed_at, published.reviewed_at);
}

#[test]
fn rejects_a_discard_verdict_and_a_verdict_that_contradicts_the_scope() {
    let (_dir, mut vault) = open();
    let discarded = vault
        .propose(&Draft::new("skill-a").verdict("discard").proposal())
        .unwrap_err()
        .to_string();
    assert!(discarded.contains("discard"), "{discarded}");

    let project_as_global = vault
        .propose(
            &Draft::new("skill-b")
                .scope("proja")
                .verdict("keep global")
                .proposal(),
        )
        .unwrap_err()
        .to_string();
    assert!(
        project_as_global.contains("does not match scope"),
        "{project_as_global}"
    );

    let global_as_project = vault
        .propose(&Draft::new("skill-c").verdict("keep project").proposal())
        .unwrap_err()
        .to_string();
    assert!(
        global_as_project.contains("does not match scope"),
        "{global_as_project}"
    );

    let paraphrased = vault
        .propose(&Draft::new("skill-d").verdict("keep it, global").proposal())
        .unwrap_err()
        .to_string();
    assert!(
        paraphrased.contains("verdict must be exactly"),
        "{paraphrased}"
    );

    // Nothing was written by any of the four.
    assert_eq!(vault.search("", Some("proja"), 20, 0).unwrap().total, 0);
}

#[test]
fn replacing_a_proven_version_requires_an_acknowledgement() {
    let (_dir, mut vault) = open();
    let v1 = Draft::new("proven").publish(&mut vault);
    // Two projects, since one project's same-day reports collapse into one.
    for project in ["proja", "projb"] {
        vault
            .record_outcome("proven", v1, "helped", "worked", Some(project))
            .unwrap();
    }
    let replacement = Draft::new("proven").expected_version(v1);
    let refused = vault
        .propose(&replacement.proposal())
        .unwrap_err()
        .to_string();
    assert!(refused.contains("proven"), "{refused}");
    assert!(refused.contains("helped 2"), "{refused}");
    assert_eq!(vault.get("proven", None, None).unwrap().version, v1);

    let acknowledged = vault
        .propose(&replacement.replaces_proven(true).proposal())
        .unwrap();
    assert_eq!(acknowledged.version, 2);

    // Control: a version with as many failures as successes is not proven, so
    // it can be replaced freely.
    let net_zero = Draft::new("unproven").publish(&mut vault);
    for (result, project) in [("helped", "proja"), ("failed", "projb")] {
        vault
            .record_outcome("unproven", net_zero, result, "note", Some(project))
            .unwrap();
    }
    let free = vault
        .propose(&Draft::new("unproven").expected_version(net_zero).proposal())
        .unwrap();
    assert_eq!(free.version, 2);
}

#[test]
fn rejects_credential_shaped_values_in_content_and_evidence() {
    let (_dir, mut vault) = open();
    let content_secret = "AKIA1234567890ABCDEF";
    let content = support::sectioned(&format!("export AWS_ACCESS_KEY_ID={content_secret}"));
    let error = vault
        .propose(&Draft::new("skill").raw_content(&content).proposal())
        .unwrap_err()
        .to_string();
    assert!(error.contains("AWS access key id"), "{error}");
    assert!(error.contains("line 2"), "{error}");
    assert!(!error.contains(content_secret), "{error}");

    let evidence_secret = "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ123456";
    let error = vault
        .propose(
            &Draft::new("skill2")
                .evidence(&format!("Observed token {evidence_secret} in logs"))
                .proposal(),
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("GitHub token"), "{error}");
    assert!(error.contains("line 1"), "{error}");
    assert!(!error.contains(evidence_secret), "{error}");
}

#[test]
fn accepts_credential_documentation_without_real_values() {
    let (_dir, mut vault) = open();
    let content = "\
## When to use
Configuring credentials for the GitHub and OpenAI CLIs.
## Procedure
1. `export GITHUB_TOKEN=ghp_<your token>`
2. `api_key=$OPENAI_API_KEY`
3. `Authorization: Bearer $TOKEN`
4. keys look like sk-... or AKIA...
5. `git switch task-1a2b3c4d5e6f7a8b`
## Pitfalls
- Never paste a real token into a skill body.
## Verification
Re-run the command with the placeholder substituted.
";
    let result = vault.propose(&Draft::new("skill").raw_content(content).proposal());
    assert!(result.is_ok(), "{:?}", result.err());
}

#[test]
fn rejects_credential_shaped_values_in_the_verdict_reason_and_outcome_note() {
    let (_dir, mut vault) = open();
    let token = "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ123456";
    let error = vault
        .propose(
            &Draft::new("skill")
                .verdict_reason(&format!("Reproduced with {token}"))
                .proposal(),
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("verdict_reason"), "{error}");
    assert!(!error.contains(token), "{error}");

    let published = Draft::new("skill").publish(&mut vault);
    let error = vault
        .record_outcome("skill", published, "helped", &format!("used {token}"), None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("note"), "{error}");
    assert!(!error.contains(token), "{error}");
    assert!(vault.outcomes("skill").unwrap().is_empty());
}

// --- lifecycle -----------------------------------------------------------

#[test]
fn proposals_are_immutable_persistent_published_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let mut vault = Vault::open(&path).unwrap();
    let first = Draft::new("rust-tests")
        .description("Run tests")
        .content("Run cargo test")
        .evidence("Passed locally")
        .propose(&mut vault);
    let second = Draft::new("rust-tests")
        .expected_version(1)
        .description("Run better tests")
        .content("Run cargo test --all-targets")
        .evidence("Passed twice")
        .propose(&mut vault);
    assert_eq!(first.version, 1);
    assert_eq!(second.version, 2);
    assert_eq!(first.status, "published");
    assert_eq!(first.expected_version, 0);
    drop(vault);
    let vault = Vault::open(&path).unwrap();
    assert_eq!(vault.inspect("rust-tests", 1).unwrap(), first);
    assert_eq!(vault.inspect("rust-tests", 2).unwrap(), second);
}

#[test]
fn proposals_publish_immediately_and_keep_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let mut vault = Vault::open(&path).unwrap();
    Draft::new("rust-tests")
        .description("First")
        .content("First body")
        .evidence("First evidence")
        .propose(&mut vault);
    assert!(vault.get("rust-tests", None, None).is_ok());
    Draft::new("rust-tests")
        .expected_version(1)
        .description("Second")
        .content("Second body")
        .evidence("Second evidence")
        .propose(&mut vault);
    assert_eq!(vault.get("rust-tests", None, None).unwrap().version, 2);
    drop(vault);
    let vault = Vault::open(&path).unwrap();
    assert_eq!(vault.get("rust-tests", None, None).unwrap().version, 2);
    assert_eq!(
        vault.get("rust-tests", Some(1), None).unwrap().content,
        support::sectioned("First body")
    );
    assert!(vault.get("rust-tests", Some(99), None).is_err());
}

#[test]
fn stale_bases_never_overwrite_a_publication() {
    let (_dir, mut vault) = open();
    assert!(
        vault
            .propose(&Draft::new("skill").expected_version(9).proposal())
            .is_err()
    );
    let first = Draft::new("skill").description("First").propose(&mut vault);
    // A competing proposal on the same base fails: v1 is already published.
    assert!(
        vault
            .propose(&Draft::new("skill").description("Competing").proposal())
            .is_err()
    );
    assert_eq!(
        vault.get("skill", None, None).unwrap().version,
        first.version
    );
    let fresh = Draft::new("skill")
        .expected_version(1)
        .description("Fresh")
        .propose(&mut vault);
    assert_eq!(fresh.version, 2);
}

#[test]
fn deprecate_hides_from_search_but_get_still_works() {
    let (_dir, mut vault) = open();
    Draft::new("skill").publish(&mut vault);
    vault.set_deprecated("skill", true).unwrap();
    assert_eq!(vault.search("", None, 20, 0).unwrap().total, 0);
    assert!(vault.get("skill", None, None).is_ok());
    vault.set_deprecated("skill", false).unwrap();
    assert_eq!(vault.search("", None, 20, 0).unwrap().total, 1);
    assert!(vault.set_deprecated("missing", true).is_err());
}

#[test]
fn diff_shows_unified_diff_against_base_and_empty_for_new_skill() {
    let (_dir, mut vault) = open();
    let first = Draft::new("skill")
        .content("line one\nline two\n")
        .propose(&mut vault);
    let new_diff = vault.diff("skill", first.version).unwrap();
    assert!(new_diff.contains("+line one"), "{new_diff}");
    assert!(new_diff.contains("+line two"), "{new_diff}");
    let second = Draft::new("skill")
        .expected_version(1)
        .content("line one\nline three\n")
        .propose(&mut vault);
    let diff = vault.diff("skill", second.version).unwrap();
    assert!(diff.contains("-line two"), "{diff}");
    assert!(diff.contains("+line three"), "{diff}");
}

#[test]
fn latest_version_is_the_highest_version_of_any_status() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let mut vault = Vault::open(&path).unwrap();
    Draft::new("skill").publish(&mut vault);
    Draft::new("skill").expected_version(1).publish(&mut vault);
    assert_eq!(vault.latest_version("skill").unwrap(), 2);

    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO revisions (id, version, description, tags, content, evidence, expected_version, status)
         VALUES ('skill', 3, 'Superseded', '', 'body', 'evidence', 2, 'superseded');",
    )
    .unwrap();
    assert_eq!(vault.latest_version("skill").unwrap(), 3);

    let error = vault.latest_version("missing").unwrap_err().to_string();
    assert!(error.contains("unknown skill: missing"), "{error}");
}

#[test]
fn new_revisions_default_to_published() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let vault = Vault::open(&path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "INSERT INTO skills (id) VALUES ('skill');
         INSERT INTO revisions (id, version, description, tags, content, evidence, expected_version)
         VALUES ('skill', 1, 'Raw', '', 'body', 'evidence', 0);",
    )
    .unwrap();
    assert_eq!(vault.inspect("skill", 1).unwrap().status, "published");
}

// --- scope -----------------------------------------------------------

#[test]
fn global_skill_is_visible_from_every_project() {
    let (_dir, mut vault) = open();
    Draft::new("global-skill").publish(&mut vault);
    for project in [None, Some("proja"), Some("projb")] {
        assert_eq!(
            vault.search("", project, 20, 0).unwrap().total,
            1,
            "project {project:?}"
        );
        assert!(vault.get("global-skill", None, project).is_ok());
    }
}

#[test]
fn project_scoped_skill_is_visible_only_to_its_project() {
    let (_dir, mut vault) = open();
    Draft::new("proj-skill").scope("proja").publish(&mut vault);
    assert_eq!(vault.search("", Some("proja"), 20, 0).unwrap().total, 1);
    assert_eq!(vault.search("", Some("projb"), 20, 0).unwrap().total, 0);
    assert_eq!(vault.search("", None, 20, 0).unwrap().total, 0);
    assert!(vault.get("proj-skill", None, Some("proja")).is_ok());
    assert!(vault.get("proj-skill", None, Some("projb")).is_err());
    assert!(vault.get("proj-skill", None, None).is_err());
}

#[test]
fn scope_cannot_change_after_the_first_proposal() {
    let (_dir, mut vault) = open();
    Draft::new("skill").scope("proja").propose(&mut vault);
    let error = vault
        .propose(&Draft::new("skill").scope("projb").proposal())
        .unwrap_err()
        .to_string();
    assert!(error.contains("already exists with scope"), "{error}");
    let error = vault
        .propose(&Draft::new("skill").proposal())
        .unwrap_err()
        .to_string();
    assert!(error.contains("already exists with scope"), "{error}");
    let matching = vault
        .propose(
            &Draft::new("skill")
                .scope("proja")
                .expected_version(1)
                .proposal(),
        )
        .unwrap();
    assert_eq!(matching.version, 2);
}

#[test]
fn id_collision_across_projects_errors_clearly() {
    let (_dir, mut vault) = open();
    Draft::new("shared-id").scope("proja").propose(&mut vault);
    let error = vault
        .propose(&Draft::new("shared-id").scope("projb").proposal())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("shared-id") && error.contains("scope"),
        "{error}"
    );
}

// --- search ------------------------------------------------------------

#[test]
fn multi_word_queries_match_when_words_are_not_adjacent() {
    let (_dir, mut vault) = open();
    Draft::new("network-retry")
        .description("Handles timeout errors")
        .content("retry the flaky network call")
        .publish(&mut vault);
    assert_eq!(vault.search("timeout flaky", None, 20, 0).unwrap().total, 1);
}

#[test]
fn body_content_words_are_searchable() {
    let (_dir, mut vault) = open();
    Draft::new("skill")
        .description("Something else entirely")
        .content("mentions xylophone somewhere in the body")
        .publish(&mut vault);
    assert_eq!(vault.search("xylophone", None, 20, 0).unwrap().total, 1);
}

#[test]
fn ranking_prefers_id_and_description_matches_over_content_only_matches() {
    let (_dir, mut vault) = open();
    Draft::new("widget-cache")
        .description("Widget caching guide")
        .content("unrelated body")
        .publish(&mut vault);
    Draft::new("other-skill")
        .description("Unrelated description")
        .content("uses a widget somewhere")
        .publish(&mut vault);
    let page = vault.search("widget", None, 20, 0).unwrap();
    assert_eq!(page.total, 2);
    assert_eq!(page.skills[0].id, "widget-cache");
}

#[test]
fn a_net_negative_history_demotes_a_stronger_text_match() {
    let (_dir, mut vault) = open();
    let cache = Draft::new("widget-cache")
        .description("Widget caching guide")
        .content("unrelated body")
        .publish(&mut vault);
    Draft::new("other-skill")
        .description("Unrelated description")
        .content("uses a widget somewhere")
        .publish(&mut vault);
    let page = vault.search("widget", None, 20, 0).unwrap();
    assert_eq!(page.skills[0].id, "widget-cache");

    for project in ["proja", "projb", "projc"] {
        vault
            .record_outcome(
                "widget-cache",
                cache,
                "failed",
                "did not work",
                Some(project),
            )
            .unwrap();
    }
    let page = vault.search("widget", None, 20, 0).unwrap();
    assert_eq!(
        page.skills
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        ["other-skill", "widget-cache"],
        "three failures must outweigh a stronger text match"
    );
    assert_eq!(page.total, 2);
}

#[test]
fn equal_helped_and_failed_counts_leave_the_text_ranking_unchanged() {
    let (_dir, mut vault) = open();
    let cache = Draft::new("widget-cache")
        .description("Widget caching guide")
        .content("unrelated body")
        .publish(&mut vault);
    Draft::new("other-skill")
        .description("Unrelated description")
        .content("uses a widget somewhere")
        .publish(&mut vault);
    let results = ["helped", "failed", "helped", "failed", "helped", "failed"];
    for (index, result) in results.into_iter().enumerate() {
        let project = format!("proj{index}");
        vault
            .record_outcome("widget-cache", cache, result, "n", Some(&project))
            .unwrap();
    }
    assert_eq!(
        vault.search("widget", None, 20, 0).unwrap().skills[0].id,
        "widget-cache"
    );
}

#[test]
fn search_tokenizer_ignores_diacritics_prefix_and_case() {
    let (_dir, mut vault) = open();
    Draft::new("coffee-skill")
        .description("Como preparar un buen café")
        .publish(&mut vault);
    Draft::new("release-skill")
        .description("Deployment checklist")
        .publish(&mut vault);
    Draft::new("tests-skill")
        .description("Useful Tests")
        .publish(&mut vault);
    assert_eq!(vault.search("cafe", None, 20, 0).unwrap().total, 1);
    assert_eq!(vault.search("deploy", None, 20, 0).unwrap().total, 1);
    assert_eq!(vault.search("TESTS", None, 20, 0).unwrap().total, 1);
    // Porter stems query and text alike: an inflection finds another one.
    assert_eq!(vault.search("testing", None, 20, 0).unwrap().total, 1);
}

#[test]
fn two_letter_search_terms_match_whole_words_only() {
    let (_dir, mut vault) = open();
    Draft::new("cloud-skill")
        .description("Use when google services misbehave")
        .publish(&mut vault);
    Draft::new("lang-skill")
        .description("Use when go builds fail")
        .publish(&mut vault);
    let hits = vault.search("go", None, 20, 0).unwrap();
    assert_eq!(hits.total, 1);
    assert_eq!(hits.skills[0].id, "lang-skill");
}

#[test]
fn fts_special_characters_never_error() {
    let (_dir, mut vault) = open();
    Draft::new("skill").publish(&mut vault);
    for query in ["*", "\"", "OR", "NEAR(", "' OR 1=1 --", "AND", "-", "((("] {
        assert!(
            vault.search(query, None, 20, 0).is_ok(),
            "query {query:?} errored"
        );
    }
}

#[test]
fn empty_query_lists_the_full_catalog_ordered_by_score_then_id() {
    let (_dir, mut vault) = open();
    Draft::new("beta").publish(&mut vault);
    Draft::new("alpha").publish(&mut vault);
    let page = vault.search("", None, 20, 0).unwrap();
    assert_eq!(page.total, 2);
    assert_eq!(
        page.skills
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>(),
        ["alpha", "beta"]
    );
}

fn ids(page: &skillvolution::vault::SearchPage) -> Vec<&str> {
    page.skills.iter().map(|s| s.id.as_str()).collect()
}

#[test]
fn a_new_version_inherits_half_of_the_previous_versions_record_in_ranking() {
    let (_dir, mut vault) = open();
    // Identical text, so only the track record (then the id) orders them.
    for id in ["alpha", "zeta"] {
        Draft::new(id)
            .description("Use when a widget breaks")
            .content("widget body")
            .publish(&mut vault);
    }
    for project in ["proja", "projb"] {
        vault
            .record_outcome("zeta", 1, "helped", "n", Some(project))
            .unwrap();
    }
    assert_eq!(
        ids(&vault.search("", None, 20, 0).unwrap()),
        ["zeta", "alpha"]
    );

    // v2 starts fresh counts but keeps half of v1's net (+1), so it still
    // outranks the unreported skill instead of falling back behind it by id.
    Draft::new("zeta")
        .description("Use when a widget breaks")
        .content("widget body")
        .expected_version(1)
        .replaces_proven(true)
        .publish(&mut vault);
    for query in ["", "widget"] {
        let page = vault.search(query, None, 20, 0).unwrap();
        assert_eq!(ids(&page), ["zeta", "alpha"], "query {query:?}");
        assert_eq!(
            (
                page.skills[0].version,
                page.skills[0].helped,
                page.skills[0].failed
            ),
            (2, 0, 0),
            "displayed counts stay the current version's"
        );
    }

    // Only the immediately preceding version counts: v3 inherits v2's empty record.
    Draft::new("zeta")
        .description("Use when a widget breaks")
        .content("widget body")
        .expected_version(2)
        .publish(&mut vault);
    for query in ["", "widget"] {
        let page = vault.search(query, None, 20, 0).unwrap();
        assert_eq!(ids(&page), ["alpha", "zeta"], "query {query:?}");
    }
}

#[test]
fn an_inherited_failure_record_demotes_the_new_version_at_half_weight() {
    let (_dir, mut vault) = open();
    for id in ["alpha", "zeta"] {
        Draft::new(id)
            .description("Use when a widget breaks")
            .publish(&mut vault);
    }
    // alpha: one net failure on its only version (-1). zeta: four on v1,
    // inherited by v2 as -2, so zeta still ranks last after its republish.
    vault
        .record_outcome("alpha", 1, "failed", "n", Some("proja"))
        .unwrap();
    for project in ["proja", "projb", "projc", "projd"] {
        vault
            .record_outcome("zeta", 1, "failed", "n", Some(project))
            .unwrap();
    }
    Draft::new("zeta")
        .description("Use when a widget breaks")
        .expected_version(1)
        .publish(&mut vault);
    assert_eq!(
        ids(&vault.search("", None, 20, 0).unwrap()),
        ["alpha", "zeta"]
    );
}

#[test]
fn pagination_reports_total_and_has_more_correctly() {
    let (_dir, mut vault) = open();
    for id in ["a", "b", "c"] {
        Draft::new(id).publish(&mut vault);
    }
    let page = vault.search("", None, 2, 0).unwrap();
    assert_eq!(page.total, 3);
    assert!(page.has_more);
    assert_eq!(page.skills.len(), 2);
    let page = vault.search("", None, 2, 2).unwrap();
    assert_eq!(page.total, 3);
    assert!(!page.has_more);
    assert_eq!(page.skills.len(), 1);
    let page = vault.search("", None, 2, 99).unwrap();
    assert_eq!(page.total, 3);
    assert!(page.skills.is_empty());
    assert!(!page.has_more);
}

#[test]
fn search_returns_only_the_latest_published_version_and_never_bodies() {
    let (_dir, mut vault) = open();
    Draft::new("skill")
        .content("SECRET body v1")
        .publish(&mut vault);
    let v2 = Draft::new("skill")
        .expected_version(1)
        .content("SECRET body v2")
        .publish(&mut vault);
    let page = vault.search("", None, 20, 0).unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.skills[0].id, "skill");
    assert_eq!(page.skills[0].version, v2);
    let json = serde_json::to_value(&page).unwrap();
    assert!(!json.to_string().contains("SECRET"));
    let fields: Vec<String> = json["skills"][0]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert!(!fields.contains(&"content".to_string()));
}

#[test]
fn search_validates_limit_offset_and_query_length() {
    let (_dir, vault) = open();
    assert!(vault.search("", None, 0, 0).is_err());
    assert!(vault.search("", None, 101, 0).is_err());
    assert!(vault.search("", None, 1, -1).is_err());
    assert!(vault.search(&"a".repeat(513), None, 1, 0).is_err());
}

#[test]
fn republishing_replaces_the_search_entry_of_the_previous_version() {
    let (_dir, mut vault) = open();
    Draft::new("skill").content("alpha").publish(&mut vault);
    Draft::new("skill")
        .expected_version(1)
        .content("beta")
        .publish(&mut vault);
    assert_eq!(vault.search("alpha", None, 20, 0).unwrap().total, 0);
    assert_eq!(vault.search("beta", None, 20, 0).unwrap().total, 1);
}

#[test]
fn open_and_search_do_not_wait_for_a_concurrent_writer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let mut vault = Vault::open(&path).unwrap();
    Draft::new("skill").publish(&mut vault);
    drop(vault);

    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = std::time::Instant::now();
    let vault = Vault::open(&path).unwrap();
    assert_eq!(vault.search("", None, 20, 0).unwrap().total, 1);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "open waited {:?} for the writer",
        started.elapsed()
    );
}

// --- outcomes ------------------------------------------------------------

#[test]
fn outcomes_are_recorded_only_for_published_revisions() {
    let (_dir, mut vault) = open();
    assert!(
        vault
            .record_outcome("missing", 1, "helped", "note", None)
            .is_err()
    );
    let published = Draft::new("skill").publish(&mut vault);
    assert!(
        vault
            .record_outcome("skill", published, "helped", "note", None)
            .is_ok()
    );
}

#[test]
fn record_outcome_rejects_invalid_result() {
    let (_dir, mut vault) = open();
    let published = Draft::new("skill").publish(&mut vault);
    assert!(
        vault
            .record_outcome("skill", published, "bogus", "note", None)
            .is_err()
    );
}

#[test]
fn search_metadata_counts_reset_on_new_published_version_and_support_failing_filter() {
    let (_dir, mut vault) = open();
    let v1 = Draft::new("skill").publish(&mut vault);
    vault
        .record_outcome("skill", v1, "helped", "n", Some("proja"))
        .unwrap();
    vault
        .record_outcome("skill", v1, "failed", "n", Some("projb"))
        .unwrap();
    let page = vault.search("", None, 20, 0).unwrap();
    assert_eq!((page.skills[0].helped, page.skills[0].failed), (1, 1));
    assert_eq!(vault.outcome_summaries(true, false).unwrap().len(), 1);
    assert_eq!(vault.outcome_summaries(false, false).unwrap().len(), 1);

    let v2 = Draft::new("skill").expected_version(1).publish(&mut vault);
    let page = vault.search("", None, 20, 0).unwrap();
    assert_eq!(
        (
            page.skills[0].version,
            page.skills[0].helped,
            page.skills[0].failed
        ),
        (v2, 0, 0)
    );
    assert!(vault.outcome_summaries(true, false).unwrap().is_empty());
}

#[test]
fn outcomes_returns_the_full_log_for_a_skill_newest_first() {
    let (_dir, mut vault) = open();
    let published = Draft::new("skill").publish(&mut vault);
    vault
        .record_outcome("skill", published, "helped", "first", Some("proja"))
        .unwrap();
    vault
        .record_outcome("skill", published, "failed", "second", Some("projb"))
        .unwrap();
    let log = vault.outcomes("skill").unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].note, "second");
    assert_eq!(log[1].note, "first");
}

#[test]
fn same_day_reports_from_one_project_collapse_into_the_last_one() {
    let (_dir, mut vault) = open();
    let published = Draft::new("skill").publish(&mut vault);
    for (result, note) in [
        ("helped", "first"),
        ("failed", "second"),
        ("helped", "third"),
    ] {
        vault
            .record_outcome("skill", published, result, note, None)
            .unwrap();
    }
    vault
        .record_outcome("skill", published, "failed", "other project", Some("proja"))
        .unwrap();
    let log = vault.outcomes("skill").unwrap();
    assert_eq!(log.len(), 2, "{log:?}");
    let global = log.iter().find(|record| record.project.is_none()).unwrap();
    assert_eq!(
        (global.result.as_str(), global.note.as_str()),
        ("helped", "third")
    );
}

#[test]
fn summaries_count_loads_once_per_project_and_day_and_flag_unreported_ones() {
    let (_dir, mut vault) = open();
    let v1 = Draft::new("skill").publish(&mut vault);
    Draft::new("quiet").publish(&mut vault);
    for project in [Some("proja"), Some("proja"), Some("projb"), None] {
        vault.record_load("skill", v1, project).unwrap();
    }
    vault
        .record_outcome("skill", v1, "helped", "n", Some("proja"))
        .unwrap();

    let summaries = vault.outcome_summaries(false, false).unwrap();
    let skill = summaries.iter().find(|s| s.id == "skill").unwrap();
    assert_eq!((skill.loaded, skill.unreported), (3, 2));
    let quiet = summaries.iter().find(|s| s.id == "quiet").unwrap();
    assert_eq!((quiet.loaded, quiet.unreported), (0, 0));

    let unreported = vault.outcome_summaries(false, true).unwrap();
    assert_eq!(
        unreported.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        ["skill"]
    );

    // Loads are per version: a new version starts with none.
    Draft::new("skill")
        .expected_version(v1)
        .replaces_proven(true)
        .publish(&mut vault);
    assert!(vault.outcome_summaries(false, true).unwrap().is_empty());
}

#[test]
fn outcomes_of_an_unknown_skill_is_an_error() {
    let (_dir, vault) = open();
    let error = vault.outcomes("missing").unwrap_err().to_string();
    assert!(error.contains("unknown skill: missing"), "{error}");
}

// --- hook state ------------------------------------------------------------

/// Marks every hook-state row as last touched on `timestamp`, bypassing the
/// triggers that stamp `updated_at` on real writes.
fn backdate_hook_state(path: &std::path::Path, timestamp: &str) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute("UPDATE hook_state SET updated_at = ?1", [timestamp])
        .unwrap();
    conn.execute("UPDATE devin_hook_state SET updated_at = ?1", [timestamp])
        .unwrap();
}

#[test]
fn prune_hook_state_drops_only_sessions_idle_past_the_cutoff() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let vault = Vault::open(&path).unwrap();
    vault.set_transcript_offset("old", 10).unwrap();
    vault.set_transcript_offset("touched", 20).unwrap();
    vault.mark_devin_work("old-devin").unwrap();
    backdate_hook_state(&path, "2000-01-01T00:00:00Z");
    // A later write refreshes updated_at, so this session survives the prune.
    vault.set_transcript_offset("touched", 30).unwrap();

    vault.prune_hook_state(30).unwrap();

    assert_eq!(vault.transcript_offset("old").unwrap(), 0);
    assert_eq!(vault.transcript_offset("touched").unwrap(), 30);
    assert_eq!(
        vault.take_devin_hook_state("old-devin").unwrap(),
        (false, false)
    );
}

#[test]
fn open_prunes_hook_state_older_than_thirty_days() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let vault = Vault::open(&path).unwrap();
    vault.set_transcript_offset("stale", 10).unwrap();
    vault.mark_devin_work("stale-devin").unwrap();
    vault.mark_devin_review("stale-devin").unwrap();
    backdate_hook_state(&path, "2000-01-01T00:00:00Z");
    drop(vault);

    let vault = Vault::open(&path).unwrap();
    assert_eq!(vault.transcript_offset("stale").unwrap(), 0);
    assert_eq!(
        vault.take_devin_hook_state("stale-devin").unwrap(),
        (false, false)
    );
}

// --- migration -----------------------------------------------------------

const APPLICATION_ID: i64 = 0x534B_5631;

/// The version-1 schema as it shipped, before devin_hook_state existed.
const V1_SCHEMA: &str = "
CREATE TABLE skills (
    id TEXT PRIMARY KEY,
    scope TEXT,
    deprecated INTEGER NOT NULL DEFAULT 0 CHECK(deprecated IN (0, 1))
);
CREATE TABLE revisions (
    id TEXT NOT NULL REFERENCES skills(id),
    version INTEGER NOT NULL CHECK(version > 0),
    description TEXT NOT NULL,
    tags TEXT NOT NULL,
    content TEXT NOT NULL,
    evidence TEXT NOT NULL,
    expected_version INTEGER NOT NULL CHECK(expected_version >= 0),
    status TEXT NOT NULL DEFAULT 'draft' CHECK(status IN ('draft', 'published', 'rejected', 'superseded')),
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    reviewed_at TEXT,
    review_note TEXT,
    PRIMARY KEY (id, version)
);
CREATE TABLE outcomes (
    id TEXT NOT NULL,
    version INTEGER NOT NULL,
    result TEXT NOT NULL CHECK(result IN ('helped', 'failed', 'not_applicable')),
    note TEXT NOT NULL,
    project TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    FOREIGN KEY (id, version) REFERENCES revisions(id, version)
);
CREATE INDEX outcomes_by_revision ON outcomes(id, version, result);
CREATE TABLE hook_state (
    session_id TEXT PRIMARY KEY,
    transcript_offset INTEGER NOT NULL
);
CREATE VIRTUAL TABLE skills_fts USING fts5(
    id, description, tags, content,
    tokenize = 'unicode61 remove_diacritics 2'
);
CREATE VIEW current_skills AS
SELECT r.id, r.version, r.description, r.tags, r.content, s.scope, s.deprecated,
    (SELECT COUNT(*) FROM outcomes o WHERE o.id = r.id AND o.version = r.version AND o.result = 'helped') AS helped,
    (SELECT COUNT(*) FROM outcomes o WHERE o.id = r.id AND o.version = r.version AND o.result = 'failed') AS failed,
    (SELECT COUNT(*) FROM outcomes o WHERE o.id = r.id AND o.version = r.version AND o.result = 'not_applicable') AS not_applicable
FROM skills s
JOIN revisions r ON r.id = s.id
WHERE r.status = 'published'
    AND r.version = (SELECT MAX(p.version) FROM revisions p WHERE p.id = r.id AND p.status = 'published');
";

/// What version 2 added on top of version 1.
const V2_ADDITIONS: &str = "
CREATE TABLE devin_hook_state (
    session_id TEXT PRIMARY KEY,
    worked INTEGER NOT NULL DEFAULT 0 CHECK(worked IN (0, 1)),
    reviewed INTEGER NOT NULL DEFAULT 0 CHECK(reviewed IN (0, 1))
);
";

/// Builds a database at schema `version` (1 or 2) the way older releases left
/// it: two published revisions, a legacy draft, a search index still holding
/// the superseded v1 text, and a duplicated same-day outcome.
fn legacy_database(version: i64) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(V1_SCHEMA).unwrap();
    if version >= 2 {
        conn.execute_batch(V2_ADDITIONS).unwrap();
        conn.execute_batch("INSERT INTO devin_hook_state VALUES ('devin-session', 1, 0);")
            .unwrap();
    }
    let alpha = support::sectioned("alpha");
    let beta = support::sectioned("beta");
    conn.execute_batch("INSERT INTO skills (id) VALUES ('skill');")
        .unwrap();
    for (revision, content, status) in [
        (1, &alpha, "published"),
        (2, &beta, "published"),
        (3, &beta, "draft"),
    ] {
        conn.execute(
            "INSERT INTO revisions (id, version, description, tags, content, evidence, expected_version, status)
             VALUES ('skill', ?1, 'Use when testing', 'rust', ?2, 'evidence', ?1 - 1, ?3)",
            rusqlite::params![revision, content, status],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO skills_fts (id, description, tags, content) VALUES ('skill', 'Use when testing', 'rust', ?1)",
        [&alpha],
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO outcomes (id, version, result, note) VALUES ('skill', 2, 'helped', 'first');
         INSERT INTO outcomes (id, version, result, note) VALUES ('skill', 2, 'failed', 'second');
         INSERT INTO outcomes (id, version, result, note, project) VALUES ('skill', 2, 'helped', 'elsewhere', 'proja');
         INSERT INTO hook_state VALUES ('claude-session', 42);",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", version).unwrap();
    (dir, path)
}

fn pragma(path: &std::path::Path, name: &str) -> i64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .pragma_query_value(None, name, |row| row.get(0))
        .unwrap()
}

fn open_error(path: &std::path::Path) -> String {
    match Vault::open(path) {
        Ok(_) => panic!("expected {} to be refused", path.display()),
        Err(error) => error.to_string(),
    }
}

#[test]
fn new_databases_are_stamped_with_the_version_and_application_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    drop(Vault::open(&path).unwrap());
    assert_eq!(pragma(&path, "user_version"), 11);
    assert_eq!(pragma(&path, "application_id"), APPLICATION_ID);
}

#[test]
fn migrates_a_v1_database_to_v8() {
    let (_dir, path) = legacy_database(1);
    let vault = Vault::open(&path).unwrap();
    assert_eq!(pragma(&path, "user_version"), 11);
    assert_eq!(pragma(&path, "application_id"), APPLICATION_ID);
    // v1 defaulted new revisions to draft; the v5 rebuild drops that too.
    let conn = rusqlite::Connection::open(&path).unwrap();
    let revisions_sql = schema_sql(&conn, "revisions");
    assert!(!revisions_sql.contains("draft"), "{revisions_sql}");
    // v5 also rebuilds the search index with the porter stemmer, so an inflection
    // finds the indexed form ("tested" -> "testing").
    let fts_sql = schema_sql(&conn, "skills_fts");
    assert!(fts_sql.contains("porter"), "{fts_sql}");
    assert_eq!(vault.search("tested", None, 20, 0).unwrap().total, 1);
    vault.mark_devin_work("devin-session").unwrap();
    assert_eq!(
        vault.take_devin_hook_state("devin-session").unwrap(),
        (true, false)
    );
    assert_eq!(vault.search("beta", None, 20, 0).unwrap().total, 1);
}

#[test]
fn migrates_a_v2_database_to_v8_preserving_data() {
    let (_dir, path) = legacy_database(2);
    let mut vault = Vault::open(&path).unwrap();
    assert_eq!(pragma(&path, "user_version"), 11);
    assert_eq!(pragma(&path, "application_id"), APPLICATION_ID);

    // Revisions survive; the legacy draft is retired.
    assert_eq!(
        vault.inspect("skill", 1).unwrap().content,
        support::sectioned("alpha")
    );
    assert_eq!(vault.get("skill", None, None).unwrap().version, 2);
    let draft = vault.inspect("skill", 3).unwrap();
    assert_eq!(draft.status, "superseded");
    assert_eq!(
        draft.review_note.as_deref(),
        Some("legacy draft retired by schema v3")
    );

    // The search index is rebuilt from the current published revision.
    assert_eq!(vault.search("alpha", None, 20, 0).unwrap().total, 0);
    assert_eq!(vault.search("beta", None, 20, 0).unwrap().total, 1);

    // Duplicate same-day outcomes keep only the latest report.
    let notes: Vec<String> = vault
        .outcomes("skill")
        .unwrap()
        .into_iter()
        .map(|record| record.note)
        .collect();
    assert_eq!(notes, ["elsewhere", "second"]);

    assert_eq!(vault.transcript_offset("claude-session").unwrap(), 42);
    assert_eq!(
        vault.take_devin_hook_state("devin-session").unwrap(),
        (true, false)
    );

    // Republishing after the migration still replaces the search entry.
    Draft::new("skill")
        .expected_version(2)
        .content("gamma")
        .publish(&mut vault);
    assert_eq!(vault.search("beta", None, 20, 0).unwrap().total, 0);
    assert_eq!(vault.search("gamma", None, 20, 0).unwrap().total, 1);
}

#[test]
fn migrates_a_v3_database_to_v8_with_loads_and_inherited_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let mut vault = Vault::open(&path).unwrap();
    Draft::new("alpha").publish(&mut vault);
    Draft::new("zeta").publish(&mut vault);
    for project in ["proja", "projb"] {
        vault
            .record_outcome("zeta", 1, "helped", "n", Some(project))
            .unwrap();
    }
    Draft::new("zeta")
        .expected_version(1)
        .replaces_proven(true)
        .publish(&mut vault);
    drop(vault);

    // Put the database back in its v3 shape: no loads table, and the view
    // without prior counts (unchanged from v1 through v3).
    let v3_view = &V1_SCHEMA[V1_SCHEMA.find("CREATE VIEW").unwrap()..];
    let conn = rusqlite::Connection::open(&path).unwrap();
    strip_v6(&conn);
    conn.execute_batch("DROP TABLE loads; DROP VIEW current_skills;")
        .unwrap();
    conn.execute_batch(v3_view).unwrap();
    conn.pragma_update(None, "user_version", 3).unwrap();
    drop(conn);

    let vault = Vault::open(&path).unwrap();
    assert_eq!(pragma(&path, "user_version"), 11);
    let page = vault.search("", None, 20, 0).unwrap();
    assert_eq!(
        ids(&page),
        ["zeta", "alpha"],
        "v2 inherits half of v1's record"
    );
    assert_eq!((page.skills[0].helped, page.skills[0].failed), (0, 0));
    vault.record_load("zeta", 2, None).unwrap();
    let summaries = vault.outcome_summaries(false, true).unwrap();
    assert_eq!(
        summaries
            .iter()
            .map(|s| (s.id.as_str(), s.loaded, s.unreported))
            .collect::<Vec<_>>(),
        [("zeta", 1, 1)]
    );
}

/// Takes a current database back to its v5 shape: no agent kind, revision
/// metadata, or tier-to-model table (and no recorded client versions, which v7 adds).
fn strip_v6(conn: &rusqlite::Connection) {
    let view = schema_sql(conn, "current_skills").replace(", s.kind, r.meta", "");
    conn.execute_batch(&format!(
        "DROP VIEW current_skills;
         DROP TABLE vectors;
         DROP TABLE client_models;
         DROP TABLE client_versions;
         DROP TABLE event_counts; DROP TABLE event_totals;
         DROP TABLE events;
         DROP TABLE vault_meta;
         ALTER TABLE skills DROP COLUMN kind;
         ALTER TABLE revisions DROP COLUMN meta;
         {view};"
    ))
    .unwrap();
}

#[test]
fn migrates_a_v5_database_to_v8_keeping_skills_as_skills() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let mut vault = Vault::open(&path).unwrap();
    Draft::new("skill").publish(&mut vault);
    drop(vault);
    let conn = rusqlite::Connection::open(&path).unwrap();
    strip_v6(&conn);
    conn.pragma_update(None, "user_version", 5).unwrap();
    drop(conn);

    let vault = Vault::open(&path).unwrap();
    assert_eq!(pragma(&path, "user_version"), 11);
    let skill = vault.get("skill", None, None).unwrap();
    assert_eq!((skill.kind.as_str(), skill.meta.is_none()), ("skill", true));
    assert_eq!(ids(&vault.search("", None, 20, 0).unwrap()), ["skill"]);
    vault
        .set_agent_model("claude-code", "mid", "sonnet", None)
        .unwrap();
}

/// The `CREATE` statement sqlite_master stores for `name`.
fn schema_sql(conn: &rusqlite::Connection, name: &str) -> String {
    conn.query_row(
        "SELECT sql FROM sqlite_master WHERE name = ?1",
        [name],
        |row| row.get(0),
    )
    .unwrap()
}

#[test]
fn migrates_a_v7_database_adding_events() {
    let (_dir, path) = legacy_database(1);
    drop(Vault::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE vectors; DROP TABLE event_counts; DROP TABLE event_totals; DROP TABLE events; DROP TABLE vault_meta; DROP TABLE client_models;
         CREATE TABLE agent_models (
             client TEXT NOT NULL,
             tier TEXT NOT NULL CHECK(tier IN ('high', 'mid', 'low')),
             model TEXT NOT NULL,
             effort TEXT,
             PRIMARY KEY (client, tier)
         );",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 7).unwrap();
    drop(conn);

    drop(Vault::open(&path).unwrap());
    assert_eq!(pragma(&path, "user_version"), 11);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('events') ORDER BY cid")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        columns,
        [
            "id",
            "at",
            "client",
            "client_version",
            "project",
            "session",
            "kind",
            "subject",
            "version",
            "data"
        ]
    );
}

/// Events whose JSON has an unexpected shape: the count trigger and the v10 backfill must
/// skip what they cannot read, not abort the insert or the migration.
const ODD_EVENTS: &str = r#"INSERT INTO events (kind, data) VALUES
    ('suggest', '{"suggested":["x", 3, null, {"id": 7}, {"id": "ok", "version": 2}]}'),
    ('suggest', '{"suggested":"x"}'),
    ('suggest', '[1, 2]'),
    ('search', '{"total":1,"ids":"x"}'),
    ('search', '{"ids":{"a":"b"}}');"#;

fn suggested_subjects(conn: &rusqlite::Connection) -> Vec<(String, i64)> {
    conn.prepare("SELECT subject, n FROM event_totals WHERE kind = 'suggested'")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn recording_events_with_unexpected_json_shapes_does_not_fail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    drop(Vault::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(ODD_EVENTS).unwrap();
    assert_eq!(suggested_subjects(&conn), [("ok".to_owned(), 1)]);
    let search_results: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM event_totals WHERE kind = 'search_result'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(search_results, 0);
}

#[test]
fn migrating_a_v9_database_with_events_of_unexpected_json_shapes_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    drop(Vault::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE vectors; DROP TRIGGER events_count; DROP TABLE event_counts; DROP TABLE event_totals;",
    )
    .unwrap();
    conn.execute_batch(ODD_EVENTS).unwrap();
    conn.pragma_update(None, "user_version", 9).unwrap();
    drop(conn);

    drop(Vault::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(pragma(&path, "user_version"), 11);
    assert_eq!(suggested_subjects(&conn), [("ok".to_owned(), 1)]);
}

#[test]
fn migrates_a_v9_database_backfilling_event_counts_from_kept_events() {
    let dir = tempfile::tempdir().unwrap();
    let fresh = dir.path().join("fresh.db");
    drop(Vault::open(&fresh).unwrap());
    let path = dir.path().join("skills.db");
    drop(Vault::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        r#"DROP TABLE vectors; DROP TRIGGER events_count; DROP TABLE event_counts; DROP TABLE event_totals;
           INSERT INTO events (at, kind, client, project, subject, version) VALUES
             ('2099-01-01T10:00:00Z', 'load', 'codex', 'p', 'skill', 1),
             ('2099-01-01T11:00:00Z', 'load', 'codex', 'p', 'skill', 1),
             ('2099-01-02T00:00:00Z', 'delegation', 'claude-code', 'p', 'agent', 2);
           INSERT INTO events (at, kind, data) VALUES
             ('2099-01-01T00:00:00Z', 'search', '{"total":2,"ids":["skill","other"]}'),
             ('2099-01-01T00:00:00Z', 'search', '{"total":0,"ids":[]}'),
             ('2099-01-01T00:00:00Z', 'suggest', '{"suggested":[{"id":"skill","version":1}]}');"#,
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 9).unwrap();
    drop(conn);

    drop(Vault::open(&path).unwrap());
    assert_eq!(pragma(&path, "user_version"), 11);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let fresh_conn = rusqlite::Connection::open(&fresh).unwrap();
    // Same definitions as a new vault, up to indentation.
    let words = |sql: String| sql.split_whitespace().collect::<Vec<_>>().join(" ");
    for name in [
        "event_counts",
        "event_counts_subject",
        "event_totals",
        "event_totals_subject",
        "events_count",
    ] {
        assert_eq!(
            words(schema_sql(&conn, name)),
            words(schema_sql(&fresh_conn, name)),
            "{name}"
        );
    }
    let rows =
        |conn: &rusqlite::Connection| -> Vec<(String, String, String, String, i64, String, i64)> {
            conn.prepare(
                "SELECT day, kind, client, subject, version, detail, n FROM event_counts
             ORDER BY day, kind, subject, detail",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
        };
    let row = |day: &str, kind: &str, client: &str, subject: &str, version, detail: &str, n| {
        (
            day.into(),
            kind.into(),
            client.into(),
            subject.into(),
            version,
            detail.into(),
            n,
        )
    };
    let expected = vec![
        row("2099-01-01", "load", "codex", "skill", 1, "", 2),
        row("2099-01-01", "search", "", "", 0, "", 1),
        row("2099-01-01", "search", "", "", 0, "empty", 1),
        row("2099-01-01", "search_result", "", "other", 0, "", 1),
        row("2099-01-01", "search_result", "", "skill", 0, "", 1),
        row("2099-01-01", "suggest", "", "", 0, "", 1),
        row("2099-01-01", "suggested", "", "skill", 1, "", 1),
        row("2099-01-02", "delegation", "claude-code", "agent", 2, "", 1),
    ];
    assert_eq!(rows(&conn), expected);
    let totals =
        |conn: &rusqlite::Connection| -> Vec<(String, String, i64, String, i64, String, String)> {
            conn.prepare(
                "SELECT kind, subject, version, detail, n, first_at, last_at FROM event_totals
             ORDER BY kind, subject, detail",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
        };
    let total = |kind: &str, subject: &str, version, detail: &str, n, first: &str, last: &str| {
        (
            kind.into(),
            subject.into(),
            version,
            detail.into(),
            n,
            first.into(),
            last.into(),
        )
    };
    let (day1, day2) = ("2099-01-01T00:00:00Z", "2099-01-02T00:00:00Z");
    let mut expected_totals = vec![
        total("delegation", "agent", 2, "", 1, day2, day2),
        total(
            "load",
            "skill",
            1,
            "",
            2,
            "2099-01-01T10:00:00Z",
            "2099-01-01T11:00:00Z",
        ),
        total("search", "", 0, "", 1, day1, day1),
        total("search", "", 0, "empty", 1, day1, day1),
        total("search_result", "other", 0, "", 1, day1, day1),
        total("search_result", "skill", 0, "", 1, day1, day1),
        total("suggest", "", 0, "", 1, day1, day1),
        total("suggested", "skill", 1, "", 1, day1, day1),
    ];
    assert_eq!(totals(&conn), expected_totals);
    // The trigger keeps counting new events, and pruning events leaves the counts.
    conn.execute_batch(
        "INSERT INTO events (at, kind, client, project, subject, version)
             VALUES ('2099-01-01T12:00:00Z', 'load', 'codex', 'p', 'skill', 1);
         DELETE FROM events;",
    )
    .unwrap();
    let mut expected = expected;
    expected[0].6 = 3;
    assert_eq!(rows(&conn), expected);
    expected_totals[1].4 = 3;
    expected_totals[1].6 = "2099-01-01T12:00:00Z".into();
    assert_eq!(totals(&conn), expected_totals);
}

#[test]
fn migrates_a_v6_database_adding_client_versions_and_keeping_agent_models() {
    let (_dir, path) = legacy_database(1);
    drop(Vault::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "DROP TABLE vectors; DROP TABLE client_versions; DROP TABLE event_counts; DROP TABLE event_totals; DROP TABLE events; DROP TABLE vault_meta;",
    )
        .unwrap();
    conn.execute_batch(
        "DROP TABLE client_models;
         CREATE TABLE agent_models (
             client TEXT NOT NULL,
             tier TEXT NOT NULL CHECK(tier IN ('high', 'mid', 'low')),
             model TEXT NOT NULL,
             effort TEXT,
             PRIMARY KEY (client, tier)
         );
         INSERT INTO agent_models (client, tier, model, effort) VALUES ('claude-code', 'mid', 'sonnet', 'high');
         INSERT INTO agent_models (client, tier, model) VALUES ('opencode', 'low', 'openai/gpt-5-mini');",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 6).unwrap();
    drop(conn);

    let vault = Vault::open(&path).unwrap();
    assert_eq!(pragma(&path, "user_version"), 11);
    let rows = vault.client_models().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (
            rows[0].provider.as_str(),
            rows[0].effort.as_deref(),
            rows[0].priority,
            rows[0].enabled
        ),
        ("anthropic", Some("high"), 0, true)
    );
    assert_eq!(
        (rows[1].provider.as_str(), rows[1].effort.as_deref()),
        ("openai", None)
    );
    assert_eq!(
        pragma_table(&path, "agent_models"),
        0,
        "agent_models is dropped"
    );
    assert_eq!(vault.client_version(ClientKind::OpenCode).unwrap(), None);
    vault
        .record_client_version(ClientKind::OpenCode, Version(2, 2, 5))
        .unwrap();
    let stored = vault.client_version(ClientKind::OpenCode).unwrap().unwrap();
    assert_eq!(stored.version, Version(2, 2, 5));
    assert!(stored.detected_at.ends_with('Z'), "{}", stored.detected_at);
    vault
        .record_client_version(ClientKind::OpenCode, Version(1, 19, 6))
        .unwrap();
    assert_eq!(
        vault
            .client_version(ClientKind::OpenCode)
            .unwrap()
            .unwrap()
            .version,
        Version(1, 19, 6)
    );
    assert_eq!(
        vault.client_caps(ClientKind::OpenCode).unwrap().delegation[0].tool,
        "task"
    );
}

#[test]
fn client_caps_without_a_stored_version_are_the_latest_known() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(&dir.path().join("skills.db")).unwrap();
    assert_eq!(
        vault.client_caps(ClientKind::OpenCode).unwrap().delegation[0].tool,
        "subagent"
    );
}

#[test]
fn migrates_a_v4_database_retiring_draft_and_rejected_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let mut vault = Vault::open(&path).unwrap();
    Draft::new("skill").publish(&mut vault);
    vault
        .record_outcome("skill", 1, "helped", "n", Some("proja"))
        .unwrap();
    vault.record_load("skill", 1, Some("proja")).unwrap();
    drop(vault);

    // Put revisions back in its v4 shape (draft and rejected still allowed),
    // then add one of each, plus an outcome and a load on the draft.
    let conn = rusqlite::Connection::open(&path).unwrap();
    strip_v6(&conn);
    let view = schema_sql(&conn, "current_skills");
    let v4_revisions = schema_sql(&conn, "revisions")
        .replace("CREATE TABLE revisions", "CREATE TABLE revisions_v4")
        .replace(
            "CHECK(status IN ('published', 'superseded'))",
            "CHECK(status IN ('draft', 'published', 'rejected', 'superseded'))",
        );
    assert!(v4_revisions.contains("'rejected'"), "{v4_revisions}");
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = OFF;
         DROP VIEW current_skills;
         {v4_revisions};
         INSERT INTO revisions_v4 SELECT * FROM revisions;
         DROP TABLE revisions;
         ALTER TABLE revisions_v4 RENAME TO revisions;
         {view};
         INSERT INTO revisions (id, version, description, tags, content, evidence, expected_version, status)
         VALUES ('skill', 2, 'Draft', '', 'body', 'evidence', 1, 'draft');
         INSERT INTO revisions (id, version, description, tags, content, evidence, expected_version, status, review_note)
         VALUES ('skill', 3, 'Rejected', '', 'body', 'evidence', 1, 'rejected', 'too vague');
         INSERT INTO outcomes (id, version, result, note) VALUES ('skill', 2, 'failed', 'on draft');
         INSERT INTO loads (id, version) VALUES ('skill', 2);"
    ))
    .unwrap();
    conn.pragma_update(None, "user_version", 4).unwrap();
    drop(conn);

    let vault = Vault::open(&path).unwrap();
    assert_eq!(pragma(&path, "user_version"), 11);
    let draft = vault.inspect("skill", 2).unwrap();
    assert_eq!(draft.status, "superseded");
    assert_eq!(draft.review_note.as_deref(), Some("legacy draft"));
    let rejected = vault.inspect("skill", 3).unwrap();
    assert_eq!(rejected.status, "superseded");
    assert_eq!(
        rejected.review_note.as_deref(),
        Some("legacy rejected: too vague")
    );
    assert_eq!(vault.inspect("skill", 1).unwrap().status, "published");
    assert_eq!(vault.get("skill", None, None).unwrap().version, 1);
    let page = vault.search("", None, 20, 0).unwrap();
    assert_eq!(ids(&page), ["skill"]);
    assert_eq!(page.skills[0].helped, 1);
    assert_eq!(vault.outcomes("skill").unwrap().len(), 2);

    let conn = rusqlite::Connection::open(&path).unwrap();
    let count = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM loads"), 2);
    assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
    let revisions_sql = schema_sql(&conn, "revisions");
    assert!(!revisions_sql.contains("draft"), "{revisions_sql}");
    assert!(
        conn.execute(
            "INSERT INTO revisions (id, version, description, tags, content, evidence, expected_version, status)
             VALUES ('skill', 4, 'Draft', '', 'body', 'evidence', 1, 'draft')",
            [],
        )
        .is_err()
    );

    // Foreign keys are back on for the vault's own connection.
    assert!(vault.record_load("skill", 99, None).is_err());
}

#[test]
fn refuses_a_newer_schema_version() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    drop(Vault::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    let error = open_error(&path);
    assert!(error.contains("upgrade skillvolution"), "{error}");
}

#[test]
fn refuses_a_foreign_nonempty_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE notes (body TEXT);")
        .unwrap();
    let error = open_error(&path);
    assert!(error.contains("not a skillvolution database"), "{error}");
}

#[test]
fn refuses_to_migrate_a_pre_1_schema_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE revisions (id TEXT PRIMARY KEY);")
        .unwrap();
    drop(conn);
    let error = open_error(&path);
    assert!(error.contains("pre-1 schema"), "{error}");
}

#[test]
fn migration_tolerates_foreign_key_violations_already_in_the_vault() {
    let (_dir, path) = legacy_database(2);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO outcomes (id, version, result, note) VALUES ('ghost', 9, 'helped', 'orphan');",
    )
    .unwrap();
    drop(conn);

    drop(Vault::open(&path).unwrap());
    assert_eq!(pragma(&path, "user_version"), 11);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let orphans: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM outcomes WHERE id = 'ghost'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(orphans, 1);
}

#[test]
fn proposing_an_agent_over_a_skill_id_fails_and_leaves_the_skill_unchanged() {
    let (_dir, mut vault) = open();
    Draft::new("shared-id").publish(&mut vault);
    let before = vault.inspect("shared-id", 1).unwrap();

    let draft = Draft::new("shared-id")
        .raw_content("## Role\nR.\n## Procedure\n1. P.\n## Output contract\nO.\n## Limits\nL.\n")
        .expected_version(1);
    let meta = skillvolution::vault::AgentMeta {
        role: "subagent".into(),
        tier: "mid".into(),
        effort: None,
        tools: None,
        skills: vec![],
    };
    let error = vault
        .propose_agent(&draft.proposal(), &meta)
        .unwrap_err()
        .to_string();
    assert!(error.contains("already exists as a skill"), "{error}");

    assert_eq!(vault.latest_version("shared-id").unwrap(), 1);
    let after = vault.inspect("shared-id", 1).unwrap();
    assert_eq!(after.content, before.content);
    assert!(vault.inspect("shared-id", 2).is_err());
}

#[test]
fn agent_skills_must_be_published_skills_visible_from_the_agents_scope() {
    let (_dir, mut vault) = open();
    Draft::new("global-skill").publish(&mut vault);
    Draft::new("mine-skill").scope("mine").publish(&mut vault);
    Draft::new("theirs-skill")
        .scope("theirs")
        .publish(&mut vault);
    Draft::new("an-agent").publish_agent(&mut vault);
    let body = "## Output contract\nFindings.\n";
    let meta = |skills: &[&str]| skillvolution::vault::AgentMeta {
        role: "subagent".into(),
        tier: "mid".into(),
        effort: None,
        tools: None,
        skills: skills.iter().map(|s| (*s).to_owned()).collect(),
    };
    let publish = |vault: &mut Vault, id: &str, scope: Option<&str>, skills: &[&str]| {
        let mut draft = Draft::new(id).raw_content(body);
        if let Some(scope) = scope {
            draft = draft.scope(scope);
        }
        vault.propose_agent(&draft.proposal(), &meta(skills))
    };
    let error = publish(
        &mut vault,
        "bad-agent",
        Some("mine"),
        &[
            "global-skill",
            "mine-skill",
            "gone",
            "an-agent",
            "theirs-skill",
        ],
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("gone (missing or purged)")
            && error.contains("an-agent (is an agent, not a skill)")
            && error.contains("theirs-skill (project-scoped to another project)")
            && !error.contains("mine-skill")
            && !error.contains("global-skill"),
        "{error}"
    );
    let error = publish(&mut vault, "global-agent", None, &["mine-skill"])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("skills: `mine-skill` is project-scoped; a global agent can only use global skills (or give the agent `scope: project`)"),
        "{error}"
    );
    assert!(
        publish(
            &mut vault,
            "ok-agent",
            Some("mine"),
            &["global-skill", "mine-skill"]
        )
        .is_ok()
    );
}

#[test]
fn agent_messages_name_the_tier_and_the_entry_kind() {
    let (_dir, mut vault) = open();
    let missing_tier = skillvolution::vault::AgentMeta {
        role: "subagent".into(),
        tier: String::new(),
        effort: None,
        tools: None,
        skills: vec![],
    };
    let draft = Draft::new("some-agent").raw_content("## Role\nx\n");
    let problems = skillvolution::vault::agent_problems(
        Some("some-agent"),
        Some("d"),
        &[],
        "## Role\nx\n",
        &missing_tier,
    );
    assert!(
        problems
            .iter()
            .any(|p| p == "tier is required (high, mid or low)")
            && problems.iter().any(|p| p.contains("## Output contract")),
        "{problems:?}"
    );
    drop(draft);
    Draft::new("scoped-agent")
        .scope("mine")
        .publish_agent(&mut vault);
    let error = vault
        .propose_agent(
            &Draft::new("scoped-agent")
                .raw_content("## Output contract\nx\n")
                .expected_version(1)
                .proposal(),
            &skillvolution::vault::AgentMeta {
                role: "subagent".into(),
                tier: "mid".into(),
                effort: None,
                tools: None,
                skills: vec![],
            },
        )
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("agent scoped-agent already exists with scope mine"),
        "{error}"
    );
}

fn pragma_table(path: &std::path::Path, name: &str) -> i64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn client_models_rank_by_priority_and_reject_duplicates_and_bad_input() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(&dir.path().join("v.db")).unwrap();
    let a = vault
        .add_client_model("claude-code", "mid", "sonnet", None, Some("high"), None)
        .unwrap();
    assert_eq!((a.provider.as_str(), a.priority), ("anthropic", 0));
    let b = vault
        .add_client_model("claude-code", "mid", "opus", None, None, None)
        .unwrap();
    assert_eq!(b.priority, 1);
    vault
        .add_client_model("claude-code", "mid", "haiku", None, None, Some(1))
        .unwrap();
    let order: Vec<_> = vault
        .client_models()
        .unwrap()
        .into_iter()
        .map(|m| m.model)
        .collect();
    assert_eq!(
        order,
        ["sonnet", "opus", "haiku"],
        "ties break by insertion"
    );
    assert!(
        vault
            .add_client_model("claude-code", "mid", "sonnet", None, Some("high"), None)
            .is_err()
    );
    // Same model with another effort is another row.
    vault
        .add_client_model("claude-code", "mid", "sonnet", None, Some("low"), None)
        .unwrap();
    assert!(
        vault
            .add_client_model("opencode", "mid", "sonnet", None, None, None)
            .is_err()
    );
    assert!(
        vault
            .add_client_model(
                "opencode",
                "mid",
                "openai/gpt-5",
                Some("anthropic"),
                None,
                None
            )
            .is_err()
    );
    let c = vault
        .add_client_model("opencode", "mid", "gpt-5", Some("openai"), None, None)
        .unwrap();
    assert_eq!(c.provider, "openai");
    assert!(
        vault
            .add_client_model("cursor", "mid", "x", None, None, None)
            .is_err()
    );
    assert!(
        vault
            .add_client_model("claude-code", "top", "x", None, None, None)
            .is_err()
    );
    assert!(
        vault
            .add_client_model("claude-code", "mid", "x", None, Some("huge"), None)
            .is_err()
    );
    assert!(
        vault
            .add_client_model("claude-code", "mid", "x", None, None, Some(-1))
            .is_err()
    );
}

#[test]
fn client_models_set_replaces_priority_zero_and_enable_disable_remove_select_rows() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(&dir.path().join("v.db")).unwrap();
    vault
        .set_agent_model("claude-code", "mid", "sonnet", Some("low"))
        .unwrap();
    vault
        .add_client_model("claude-code", "mid", "opus", None, None, Some(5))
        .unwrap();
    vault
        .set_agent_model("claude-code", "mid", "haiku", None)
        .unwrap();
    let rows = vault.client_models().unwrap();
    assert_eq!(
        rows.iter()
            .map(|m| (m.model.as_str(), m.priority))
            .collect::<Vec<_>>(),
        [("haiku", 0), ("opus", 5)]
    );
    let sel = |model| ModelSelector {
        client: "claude-code",
        tier: "mid",
        model,
        provider: None,
        effort: None,
    };
    assert_eq!(
        vault
            .set_client_model_enabled(&sel("haiku"), false)
            .unwrap(),
        1
    );
    assert!(!vault.client_models().unwrap()[0].enabled);
    assert_eq!(
        vault.set_client_model_enabled(&sel("haiku"), true).unwrap(),
        1
    );
    assert_eq!(vault.remove_client_model(&sel("nope")).unwrap(), 0);
    assert_eq!(vault.remove_client_model(&sel("opus")).unwrap(), 1);
    assert!(vault.unset_agent_model("claude-code", "mid").unwrap());
    assert!(vault.client_models().unwrap().is_empty());
    assert!(!vault.unset_agent_model("claude-code", "mid").unwrap());
}

// --- vectors -------------------------------------------------------------

const INSERT_VECTOR: &str =
    "INSERT INTO vectors (id, version, slot, model, text_version, dim, vector)
    VALUES ('skill-a', 1, 0, 'model', 2, 1, x'00000000')";

#[test]
fn a_new_and_a_migrated_vault_have_the_vectors_table() {
    let dir = tempfile::tempdir().unwrap();
    let fresh = dir.path().join("fresh.db");
    drop(Vault::open(&fresh).unwrap());
    let migrated = dir.path().join("migrated.db");
    drop(Vault::open(&migrated).unwrap());
    let conn = rusqlite::Connection::open(&migrated).unwrap();
    conn.execute_batch("DROP TABLE vectors").unwrap();
    conn.pragma_update(None, "user_version", 10).unwrap();
    drop(conn);

    drop(Vault::open(&migrated).unwrap());
    assert_eq!(pragma(&migrated, "user_version"), 11);
    let words = |sql: String| sql.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        words(schema_sql(
            &rusqlite::Connection::open(&migrated).unwrap(),
            "vectors"
        )),
        words(schema_sql(
            &rusqlite::Connection::open(&fresh).unwrap(),
            "vectors"
        )),
    );
}

#[test]
fn purging_a_skill_removes_its_vectors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let mut vault = Vault::open(&path).unwrap();
    Draft::new("skill-a").propose(&mut vault);
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(INSERT_VECTOR, []).unwrap();

    vault.purge("skill-a", None).unwrap();
    let left: i64 = conn
        .query_row("SELECT COUNT(*) FROM vectors", [], |row| row.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn the_vault_reports_the_path_it_opened() {
    let (dir, vault) = open();
    // Resolved: SQLite follows symbolic links, as macOS's /var to /private/var.
    assert_eq!(
        vault.path().unwrap().canonicalize().unwrap(),
        dir.path().join("skills.db").canonicalize().unwrap()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_vault_at_a_non_utf8_path_reports_none() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join(std::ffi::OsStr::from_bytes(b"skills-\xff.db"));
    let vault = Vault::open(&path).unwrap();
    assert_eq!(vault.path(), None);
}
