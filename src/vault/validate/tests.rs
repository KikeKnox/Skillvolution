use super::*;

/// 40 bytes, mixes letters and digits, contains none of the fixed
/// prefixes below — a generic stand-in for "a long random credential".
const REAL_BODY: &str = "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8S9t0";

#[test]
fn secret_shapes_detect_a_real_credential_shaped_value() {
    for (prefix, minimum, label) in SECRET_SHAPES {
        let token = format!("{prefix}{REAL_BODY}");
        assert!(
            has_credential(&token, prefix, minimum),
            "expected {label} ({prefix:?}) to match {token:?}"
        );
    }
}

#[test]
fn secret_shapes_do_not_flag_their_placeholder_forms() {
    let placeholders = [
        ("AKIA", "AKIAEXAMPLE"),
        ("ASIA", "ASIAEXAMPLE"),
        ("ghp_", "ghp_xxx"),
        ("gho_", "gho_xxx"),
        ("ghu_", "ghu_xxx"),
        ("ghs_", "ghs_xxx"),
        ("ghr_", "ghr_xxx"),
        ("github_pat_", "github_pat_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"),
        ("sk-", "sk-..."),
        ("AIza", "AIza..."),
        ("xoxb-", "xoxb-your-token"),
        ("xoxp-", "xoxp-your-token"),
        ("xoxa-", "xoxa-your-token"),
        ("xoxr-", "xoxr-your-token"),
        ("xapp-", "xapp-your-token"),
        ("sk_live_", "sk_live_xxx"),
        ("rk_live_", "rk_live_xxx"),
        ("glpat-", "glpat-xxx"),
        ("npm_", "npm_xxx"),
        ("hf_", "hf_xxx"),
        ("pypi-", "pypi-xxx"),
        ("ya29.", "ya29.xxx"),
    ];
    for (prefix, placeholder) in placeholders {
        let (_, minimum, label) = SECRET_SHAPES
            .into_iter()
            .find(|(p, _, _)| *p == prefix)
            .unwrap();
        assert!(
            !has_credential(placeholder, prefix, minimum),
            "expected placeholder {placeholder:?} not to match {label}"
        );
    }
}

#[test]
fn credential_prefix_inside_a_larger_identifier_is_not_flagged() {
    // `sk-` is preceded by a token character (`a` of `task`, `i` of
    // `disk`) in both cases, so it is part of a larger word, not the
    // start of a credential.
    assert!(!has_credential("task-1a2b3c4d5e6f7a8b", "sk-", 20));
    assert!(!has_credential("disk-abc123456789012345", "sk-", 20));
}

#[test]
fn private_key_block_is_detected() {
    let text = format!("before\n-----BEGIN RSA PRIVATE KEY-----\n{REAL_BODY}\nafter");
    let error = validate_no_secrets("content", &text)
        .unwrap_err()
        .to_string();
    assert!(error.contains("private key"), "{error}");
    assert!(error.contains("line 2"), "{error}");
}

#[test]
fn full_jwt_is_detected_but_a_truncated_teaching_example_is_not() {
    let full = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.\
eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.\
SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    assert!(is_jwt(full), "{full}");
    assert!(!is_jwt("eyJhbGciOiJIUzI1NiJ9.<payload>.<sig>"));
}

#[test]
fn bearer_prefixed_long_token_is_detected_but_env_var_placeholder_is_not() {
    let real = format!("Authorization: Bearer {REAL_BODY}");
    let error = validate_no_secrets("content", &real)
        .unwrap_err()
        .to_string();
    assert!(error.contains("bearer token"), "{error}");
    assert!(validate_no_secrets("content", "Authorization: Bearer $TOKEN").is_ok());
}

#[test]
fn quoted_bearer_token_is_detected() {
    let single = format!("'Bearer {REAL_BODY}'");
    let error = validate_no_secrets("content", &single)
        .unwrap_err()
        .to_string();
    assert!(error.contains("bearer token"), "{error}");

    let double = format!("\"Bearer {REAL_BODY}\"");
    let error = validate_no_secrets("content", &double)
        .unwrap_err()
        .to_string();
    assert!(error.contains("bearer token"), "{error}");
}

#[test]
fn private_key_embedded_mid_line_is_detected() {
    // A JSON string carrying a key as an escaped `\n`-joined value, not on
    // a line by itself.
    let text = format!(
        r#"{{"key": "-----BEGIN RSA PRIVATE KEY-----\n{REAL_BODY}\n-----END RSA PRIVATE KEY-----"}}"#
    );
    let error = validate_no_secrets("content", &text)
        .unwrap_err()
        .to_string();
    assert!(error.contains("private key"), "{error}");
}

#[test]
fn url_with_a_real_password_is_detected() {
    let real = format!("postgres://admin:{REAL_BODY}@db.example.com:5432/app");
    let error = validate_no_secrets("content", &real)
        .unwrap_err()
        .to_string();
    assert!(error.contains("URL with an embedded password"), "{error}");
    assert!(!error.contains(REAL_BODY), "{error}");
}

#[test]
fn url_credential_placeholder_forms_are_not_flagged() {
    for safe in [
        "postgres://user:<password>@host/db",
        "https://$USER:$TOKEN@host/path",
        "https://user:${PASS}@host/path",
        "https://user:***@host/path",
        "https://user:password@host/path",
        "https://user@host/path",
        "postgres://postgres:postgres@localhost:5432/app",
        "amqp://guest:guest@localhost:5672",
        "mysql://root:secret@localhost/db",
    ] {
        assert!(validate_no_secrets("content", safe).is_ok(), "{safe}");
    }
}

#[test]
fn slack_webhook_url_is_detected() {
    // Split so no contiguous webhook URL appears in the source for secret
    // scanners (e.g. GitHub push protection) to flag.
    let webhook = concat!(
        "https://hooks.slack.com/services/T0123456789/",
        "B0123456789/abcdefghijklmnopqrstuvwx"
    );
    let error = validate_no_secrets("content", webhook)
        .unwrap_err()
        .to_string();
    assert!(error.contains("Slack webhook"), "{error}");
}
