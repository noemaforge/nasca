//! End-to-end tests for issue #145: `nasca review-security`. The matching itself
//! is modelled in `formal/NascaProofs/Security.lean`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

#[path = "support/port_fixture.rs"]
mod port_fixture;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const SARIF_SCHEMA: &str = include_str!("fixtures/sarif/sarif-schema-2.1.0.json");

const SPEC: &str = r##"openapi: "3.1.0"
info: {title: Shop, version: "1"}
paths:
  /login:
    parameters:
      - {name: session_token, in: cookie, schema: {type: string}}
    post:
      parameters:
        - {name: X-API-Key, in: header, schema: {type: string}}
        - {name: next_token, in: query, schema: {type: string}}
        - {name: counter_token, in: query, schema: {type: string}}
      requestBody:
        content:
          application/json: {schema: {$ref: "#/components/schemas/Login"}}
      responses:
        "200":
          description: OK
          headers:
            Set-Cookie: {schema: {type: string}}
          content:
            application/json:
              schema: {type: object, properties: {code: {type: integer}, note: {type: integer}}}
            text/json:
              schema: {type: object, properties: {code: {type: string, format: password}}}
components:
  schemas:
    Alias: {$ref: "#/components/schemas/Loop"}
    Card:
      type: object
      properties: {number: {type: string}, label: {type: string}}
    Contact: {type: string, format: email}
    Login:
      type: object
      properties:
        password: {type: string}
        password_required: {type: boolean}
        token_count: {type: integer}
        tokens: {type: [integer, "null"]}
        reach: {$ref: "#/components/schemas/Contact"}
        current: {$ref: "#/components/schemas/Pwd"}
        payment_cards: {type: array, items: {$ref: "#/components/schemas/Card"}}
        extra: {anyOf: [{type: object, properties: {ssn: {type: string}}}, {type: "null"}]}
        token: {type: object, properties: {value: {type: string}, id: {type: string}}}
    Pwd: {type: string}
    Loop:
      type: object
      properties: {next: {$ref: "#/components/schemas/Alias"}}
"##;

const LOGIN: &str = "/components/schemas/Login/properties";
const POST: &str = "/paths/POST ~1login";

/// Evidence for every element that must have it, each with a line of its own.
fn evidence() -> Value {
    let mut pointers = vec![
        POST.to_owned(),
        format!("{POST}/parameters/0"),
        format!("{POST}/parameters/1"),
        format!("{POST}/parameters/2"),
        format!("{POST}/requestBody"),
        format!("{POST}/responses/200"),
        format!("{POST}/responses/200/headers/Set-Cookie"),
        format!("{POST}/responses/200/properties/code"),
        format!("{POST}/responses/200/properties/note"),
        "/components/schemas/Card/properties/number".to_owned(),
        "/components/schemas/Card/properties/label".to_owned(),
        "/components/schemas/Loop/properties/next".to_owned(),
        format!("{LOGIN}/payment_cards/items"),
        format!("{LOGIN}/token/properties/value"),
        format!("{LOGIN}/token/properties/id"),
    ];
    for schema in ["Alias", "Card", "Contact", "Login", "Loop", "Pwd"] {
        pointers.push(format!("/components/schemas/{schema}"));
    }
    for property in [
        "password",
        "password_required",
        "token_count",
        "tokens",
        "reach",
        "current",
        "payment_cards",
        "extra",
        "token",
    ] {
        pointers.push(format!("{LOGIN}/{property}"));
    }
    let elements: serde_json::Map<String, Value> = pointers
        .into_iter()
        .enumerate()
        .map(|(index, pointer)| {
            let line = index + 1;
            let citation = json!({"file": "src/shop.py", "start_line": line, "end_line": line});
            (pointer, json!({"evidence": "cited", "citation": citation}))
        })
        .collect();
    json!({
        "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
        "format_version": "1.1",
        "openapi": "3.1.0",
        "provenance": {
            "commit": "1111111111111111111111111111111111111111",
            "nasca_version": "0.7.0",
            "generated_at": "2026-12-25T00:00:00Z",
        },
        "elements": elements,
    })
}

fn nasca(repo: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("--repo")
        .arg(repo)
        .args(args)
        .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
        .output()
        .expect("spawn nasca")
}

fn shop() -> TempDir {
    let dir = tempdir().expect("tempdir");
    fs::write(dir.path().join("openapi.yaml"), SPEC).expect("spec");
    fs::write(dir.path().join("evidence.json"), evidence().to_string()).expect("evidence");
    dir
}

fn review(dir: &TempDir, extra: &[&str]) -> Output {
    let spec = dir.path().join("openapi.yaml");
    let mut args = vec!["review-security", "--spec", spec.to_str().expect("path")];
    args.extend(extra);
    nasca(dir.path(), &args)
}

fn report(dir: &TempDir) -> Value {
    let output = review(dir, &["--json"]);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).expect("json")
}

/// Pointer to `category confidence rule basis` of the listed elements.
fn listed(report: &Value, list: &str) -> BTreeMap<String, String> {
    report[list]
        .as_array()
        .expect("list")
        .iter()
        .map(|element| {
            let text = |value: &Value| value.as_str().unwrap_or("-").to_owned();
            let parts = [
                text(&element["category"]),
                text(&element["confidence"]),
                text(&element["dictionary"]["rule"]),
                text(&element["dictionary"]["basis"]),
            ];
            (text(&element["pointer"]), parts.join(" "))
        })
        .collect()
}

fn pairs(expected: &[(String, &str)]) -> BTreeMap<String, String> {
    expected
        .iter()
        .map(|(pointer, what)| (pointer.clone(), (*what).to_owned()))
        .collect()
}

#[test]
fn findings_name_the_element_the_rule_and_the_line() {
    let dir = shop();
    let report = report(&dir);
    assert_eq!(
        listed(&report, "findings"),
        pairs(&[
            // An alias of an email field, and the field that refers to it.
            (
                "/components/schemas/Contact".to_owned(),
                "pii high email format"
            ),
            (format!("{LOGIN}/reach"), "pii high email format"),
            // Its type is a schema for passwords.
            (format!("{LOGIN}/current"), "secret high password name"),
            (
                "/components/schemas/Pwd".to_owned(),
                "secret high password name"
            ),
            // `payment_cards.number`, through the reference in the array.
            (
                "/components/schemas/Card/properties/number".to_owned(),
                "financial high card-number name"
            ),
            (format!("{LOGIN}/password"), "secret high password name"),
            (format!("{LOGIN}/token"), "secret high token name"),
            (
                format!("{LOGIN}/token/properties/value"),
                "secret high token name"
            ),
            (format!("{POST}/parameters/0"), "secret high api-key name"),
            (format!("{POST}/parameters/2"), "secret high token name"),
            (
                format!("{POST}/responses/200/headers/Set-Cookie"),
                "secret high authorization name"
            ),
            // The second media type says that it is a password.
            (
                format!("{POST}/responses/200/properties/code"),
                "secret high password format"
            ),
        ])
    );
    // What evidence does not cover is listed, not left out.
    assert_eq!(
        listed(&report, "uncited"),
        pairs(&[
            (
                "/paths/~1login/parameters/0".to_owned(),
                "secret high token name"
            ),
            (
                format!("{LOGIN}/extra/anyOf/0/properties/ssn"),
                "pii high national-id name"
            ),
        ])
    );
    let evidence = evidence();
    for finding in report["findings"].as_array().expect("findings") {
        let pointer = finding["pointer"].as_str().expect("pointer");
        assert_eq!(
            finding["citation"], evidence["elements"][pointer]["citation"],
            "{pointer}"
        );
    }
    for finding in report["findings"].as_array().expect("findings") {
        let current = finding["pointer"] == format!("{LOGIN}/current");
        let schema = if current { json!("Pwd") } else { Value::Null };
        assert_eq!(finding["schema"], schema, "{finding}");
    }
    let human = String::from_utf8(review(&dir, &[]).stdout).expect("utf8");
    assert!(
        human.contains("(rule password, by the name of schema Pwd)"),
        "{human}"
    );
    assert_eq!(report["advisory"], true);
    assert_eq!(report["dictionary_version"], "1.0");
    assert_eq!(report["overrides_file"], Value::Null);
    assert_eq!(report["dismissed"], json!([]));
}

const OVERRIDES: &str = r#"
[[override]]
name = "counterToken"
sensitive = false
reason = "counts turnstiles"

[[override]]
pointer = "/components/schemas/Login/properties/password_required"
sensitive = true
category = "pii"
confidence = "low"
reason = "shows who has an account"

[[override]]
name = "gone"
sensitive = false
reason = "removed last year"

[[rule]]
id = "till-note"
category = "financial"
confidence = "medium"
names = ["No-Te"]
"#;

#[test]
fn overrides_win_and_are_reported() {
    let dir = shop();
    fs::write(dir.path().join("security-overrides.toml"), OVERRIDES).expect("overrides");
    let report = report(&dir);
    let findings = listed(&report, "findings");
    assert!(!findings.contains_key(&format!("{POST}/parameters/2")));
    assert_eq!(
        findings[&format!("{LOGIN}/password_required")],
        "pii low - -"
    );
    assert_eq!(
        findings[&format!("{POST}/responses/200/properties/note")],
        "financial medium till-note name"
    );
    assert_eq!(
        report["dismissed"],
        json!([{
            "pointer": format!("{POST}/parameters/2"),
            "dictionary": {
                "rule": "token", "category": "secret", "confidence": "high", "basis": "name",
            },
            "override": {"name": "counterToken", "reason": "counts turnstiles"},
        }])
    );
    assert_eq!(
        report["unused_overrides"],
        json!([{"name": "gone", "reason": "removed last year"}])
    );
    let human = String::from_utf8(review(&dir, &[]).stdout).expect("utf8");
    for part in [
        "override for the name \"counterToken\": counts turnstiles",
        "shows who has an account",
        "overrides that applied to nothing: 1",
        "Advisory",
    ] {
        assert!(human.contains(part), "{part}: {human}");
    }
}

#[test]
fn invalid_overrides_are_refused() {
    let dir = shop();
    let file = dir.path().join("mine.toml");
    let named = ["--overrides", "mine.toml"];
    let missing = review(&dir, &named);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    let entry = |body: &str| format!("[[override]]\n{body}\n");
    let rule = |body: &str| format!("[[rule]]\ncategory = \"pii\"\nconfidence = \"low\"\n{body}\n");
    let no = "sensitive = false\nreason = \"r\"";
    for (text, message) in [
        (entry(no), "either `pointer` or `name`"),
        (
            entry(&format!("name = \"a\"\npointer = \"/a\"\n{no}")),
            "either `pointer` or `name`",
        ),
        (
            entry(&format!("name = \"_\"\n{no}")),
            "no letters or digits",
        ),
        (
            entry("name = \"a\"\nsensitive = false\nreason = \" \""),
            "empty `reason`",
        ),
        (entry("name = \"a\"\nsensitive = false"), "reason"),
        (
            entry("name = \"a\"\nsensitive = true\nreason = \"r\""),
            "needs `category` and `confidence`",
        ),
        (
            entry(&format!("name = \"a\"\ncategory = \"pii\"\n{no}")),
            "has no `category`",
        ),
        (
            entry(&format!("name = \"a_b\"\n{no}")) + &entry(&format!("name = \"aB\"\n{no}")),
            "two overrides",
        ),
        (entry(&format!("name = \"a\"\nnmae = \"b\"\n{no}")), "nmae"),
        (
            entry(&format!("pointer = \"#/components\"\n{no}")),
            "does not start with `/`",
        ),
        (rule("id = \"mine\"\nformats = [\"\"]"), "an empty format"),
        (rule("id = \"token\"\nnames = [\"a\"]"), "already a rule"),
        (rule("id = \"My rule\"\nnames = [\"a\"]"), "the rule id"),
        (rule("id = \"mine\""), "no names, stems or formats"),
        (
            rule("id = \"mine\"\nnames = [\"--\"]"),
            "no letters or digits",
        ),
    ] {
        fs::write(&file, &text).expect("overrides");
        let output = review(&dir, &named);
        assert_eq!(output.status.code(), Some(1), "{text}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(message), "{text}: {stderr}");
    }
}

#[test]
fn the_sarif_file_is_valid_and_has_no_errors() {
    let dir = shop();
    let overrides = OVERRIDES.replace("reason = \"shows", "reason = \"PII: shows");
    fs::write(dir.path().join("security-overrides.toml"), overrides).expect("overrides");
    let output = review(
        &dir,
        &["--sarif", "out/review.sarif", "--out", "out/review.json"],
    );
    assert!(output.status.success(), "{output:?}");
    let read = |name: &str| -> Value {
        let text = fs::read_to_string(dir.path().join("out").join(name)).expect(name);
        serde_json::from_str(&text).expect("json")
    };
    assert_eq!(read("review.json"), report(&dir));
    let sarif = read("review.sarif");
    let schema: Value = serde_json::from_str(SARIF_SCHEMA).expect("schema");
    let validator = jsonschema::validator_for(&schema).expect("validator");
    let errors: Vec<String> = validator
        .iter_errors(&sarif)
        .map(|error| error.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let results = sarif["runs"][0]["results"].as_array().expect("results");
    let report = report(&dir);
    let count = |list: &str| report[list].as_array().expect("list").len();
    assert_eq!(results.len(), count("findings") + count("uncited"));
    for result in results {
        let expected = match result["properties"]["confidence"].as_str() {
            Some("low") => "note",
            _ => "warning",
        };
        assert_eq!(result["level"], expected, "{result}");
        assert!(
            result["ruleId"]
                .as_str()
                .is_some_and(|id| id.starts_with("nasca/security/"))
        );
    }
    let conflict = review(&dir, &["--sarif", "--json"]);
    assert_eq!(conflict.status.code(), Some(1));
    let stdout = review(&dir, &["--sarif"]).stdout;
    let printed: Value = serde_json::from_slice(&stdout).expect("only SARIF on stdout");
    assert_eq!(printed, sarif);
}

#[test]
fn a_review_changes_nothing_and_gates_nothing() {
    let dir = shop();
    let read = || {
        ["openapi.yaml", "evidence.json"]
            .map(|name| fs::read(dir.path().join(name)).expect("contract"))
    };
    let port = |spec: &str| {
        let spec = dir.path().join(spec);
        let spec = spec.to_str().expect("path");
        nasca(
            dir.path(),
            &[
                "--json",
                "changes",
                "--profile",
                "port",
                "--spec-a",
                spec,
                "--spec-b",
                spec,
            ],
        )
    };
    let (contract, gate) = (read(), port("openapi.yaml"));
    let lock = || {
        let spec = dir.path().join("openapi.yaml");
        nasca(
            dir.path(),
            &["lock", "--spec", spec.to_str().expect("path")],
        )
    };
    let first = lock();
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let locked = fs::read(dir.path().join("nasca.lock")).expect("lock");

    fs::write(dir.path().join("security-overrides.toml"), OVERRIDES).expect("overrides");
    assert_eq!(review(&dir, &[]).status.code(), Some(0));

    assert_eq!(read(), contract);
    assert_eq!(port("openapi.yaml").status.code(), gate.status.code());
    assert_eq!(port("openapi.yaml").stdout, gate.stdout);
    assert_eq!(lock().status.code(), Some(0));
    assert_eq!(
        fs::read(dir.path().join("nasca.lock")).expect("lock"),
        locked
    );
}

#[test]
fn a_workspace_is_reviewed_without_its_files() {
    let dir = tempdir().expect("tempdir");
    drop(port_fixture::seed_workspace("fastapi", dir.path()));
    let output = nasca(dir.path(), &["--json", "review-security"]);
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert!(report["reviewed"].as_u64().is_some_and(|count| count > 5));
    assert!(!dir.path().join("openapi.yaml").exists());
}
