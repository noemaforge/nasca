//! Issue #159: a draft can say which values a schema allows and which bounds and
//! pattern it keeps, each with a citation of its own.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

fn nasca(repo: &Path, args: &[&str], input: Option<&Value>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nasca"))
        .args(args)
        .args(["--repo", repo.to_str().expect("utf8"), "--json"])
        .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nasca");
    let mut stdin = child.stdin.take().expect("stdin");
    if let Some(input) = input {
        stdin
            .write_all(input.to_string().as_bytes())
            .expect("write input");
    }
    drop(stdin);
    child.wait_with_output().expect("wait")
}

fn ok(repo: &Path, args: &[&str], input: Option<&Value>) -> Value {
    let output = nasca(repo, args, input);
    let shown = format!(
        "{args:?}: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{shown}");
    serde_json::from_slice(&output.stdout).expect(&shown)
}

/// The one line of `file` that contains `needle`.
fn cite(repo: &Path, file: &str, needle: &str) -> Value {
    let source = fs::read_to_string(repo.join(file)).expect("source");
    let mut found = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle));
    let (index, line) = found.next().expect(needle);
    assert!(found.next().is_none(), "{needle} is on more than one line");
    json!({"file": file, "start_line": index + 1, "end_line": index + 1, "snippet": line})
}

const SOURCE: &str = r#"import express from "express";
const app = express();

const Order = z.object({
  state: z.enum(["open", "closed"]).nullable(),
  size: z.number().int().min(1).max(100).default(20),
  code: z.string().length(8).regex(/^[A-Z]\d+$/),
  tags: z.array(z.string()).max(5),
});

app.get("/orders", (req, res) => {
  const limit = Number(req.query.limit);
  if (limit < 1 || limit > 50) return res.status(400).json({ error: "limit" });
  const sort = req.query.sort;
  if (!["asc", "desc"].includes(sort)) return res.status(400).end();
  res.status(200).json({ state: "open", size: 1, code: "A1234567", tags: [] });
});
"#;

fn at(repo: &Path, needle: &str) -> Value {
    cite(repo, "server.ts", needle)
}

fn repo() -> (TempDir, String) {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(
        repo.join("package.json"),
        r#"{"name": "x", "dependencies": {"express": "4"}}"#,
    )
    .expect("package");
    fs::write(repo.join("server.ts"), SOURCE).expect("source");
    ok(repo, &["init", repo.to_str().expect("utf8")], None);
    ok(repo, &["discover"], None);
    let batch = ok(repo, &["next", "--kind", "route"], None);
    let claim = batch["claim_id"].as_str().expect("claim").to_owned();
    (dir, claim)
}

fn route(repo: &Path) -> Value {
    let cited = |value: Value, line: &str| json!({"value": value, "citation": at(repo, line)});
    let property = |kind: &str, line: &str| json!({"schema_type": kind, "required": true, "citation": at(repo, line)});
    let mut state = property("string", "state: z");
    state["nullable"] = json!(true);
    state["enum"] = json!([
        cited(json!("open"), "state: z"),
        cited(json!("closed"), "state: z")
    ]);
    let mut size = property("integer", "size: z");
    size["minimum"] = cited(json!(1), "size: z");
    size["maximum"] = cited(json!(100), "size: z");
    let mut code = property("string", "code: z");
    code["min_length"] = cited(json!(8), "code: z");
    code["max_length"] = cited(json!(8), "code: z");
    code["pattern"] = cited(json!("^[A-Z]\\d+$"), "code: z");
    let mut tags = property("array", "tags: z");
    tags["max_items"] = cited(json!(5), "tags: z");
    tags["items"] = property("string", "tags: z");
    json!({
        "kind": "route",
        "task_id": "route:GET /orders",
        "method": "GET",
        "path": "/orders",
        "transport": "http",
        "operation_citation": at(repo, "app.get"),
        "handler_citation": at(repo, "app.get"),
        "parameters": [
            {
                "name": "limit", "in": "query", "schema_type": "integer",
                "citation": at(repo, "const limit"),
                "minimum": cited(json!(1), "limit < 1"),
                "maximum": cited(json!(50), "limit < 1"),
            },
            {
                "name": "sort", "in": "query", "schema_type": "string",
                "citation": at(repo, "const sort"),
                "enum": [
                    cited(json!("asc"), "\"asc\""),
                    cited(json!("desc"), "\"asc\"")
                ],
            }
        ],
        "responses": {
            "200": {
                "content_type": "application/json",
                "citation": at(repo, "res.status(200)"),
                "properties": {"state": state, "size": size, "code": code, "tags": tags},
            }
        }
    })
}

fn spec(repo: &Path) -> Value {
    let text = fs::read_to_string(repo.join("openapi.yaml")).expect("spec");
    serde_yaml_ng::from_str(&text).expect("yaml")
}

#[test]
fn constraints_reach_the_contract_with_evidence() {
    let (dir, claim) = repo();
    let repo = dir.path();
    let submit = ["submit", "-", "--claim-id", &claim];
    let result = ok(repo, &submit, Some(&route(repo)));
    assert_eq!(result["dropped"], 0, "{result}");
    assert_eq!(ok(repo, &["verify"], None)["stale"], json!([]));
    ok(repo, &["assemble", "--strict"], None);

    let spec = spec(repo);
    let operation = &spec["paths"]["/orders"]["get"];
    assert_eq!(
        operation["parameters"][0]["schema"],
        json!({"type": "integer", "minimum": 1, "maximum": 50})
    );
    assert_eq!(
        operation["parameters"][1]["schema"],
        json!({"type": "string", "enum": ["asc", "desc"]})
    );
    let content = &operation["responses"]["200"]["content"]["application/json"];
    let properties = &content["schema"]["properties"];
    // JSON Schema applies `enum` to null as well.
    assert_eq!(properties["state"]["type"], json!(["string", "null"]));
    assert_eq!(properties["state"]["enum"], json!(["open", "closed", null]));
    assert_eq!(properties["size"]["minimum"], 1);
    assert_eq!(properties["size"]["maximum"], 100);
    assert_eq!(properties["code"]["minLength"], 8);
    assert_eq!(properties["code"]["pattern"], "^[A-Z]\\d+$");
    assert_eq!(properties["tags"]["maxItems"], 5);

    let sidecar = fs::read_to_string(repo.join("evidence.json")).expect("evidence");
    let sidecar: Value = serde_json::from_str(&sidecar).expect("json");
    let base = "/paths/GET ~1orders";
    for pointer in [
        "parameters/0/minimum",
        "parameters/1/enum/1",
        "responses/200/properties/state/enum/0",
        "responses/200/properties/code/pattern",
        "responses/200/properties/tags/maxItems",
    ] {
        let element = &sidecar["elements"][format!("{base}/{pointer}")];
        assert_eq!(element["evidence"], "cited", "{pointer}");
    }

    let path = repo.join("openapi.yaml");
    let path = path.to_str().expect("utf8");
    let report = ok(repo, &["verify", "--spec", path, "--strict"], None);
    assert_eq!(report["stale"], json!([]), "{report}");
}

#[test]
fn a_dropped_value_takes_the_whole_enum_and_a_bound_only_itself() {
    let (dir, claim) = repo();
    let repo = dir.path();
    let mut draft = route(repo);
    let sort = &mut draft["parameters"][1]["enum"];
    sort.as_array_mut().expect("enum").push(json!({
        "value": "random", "citation": at(repo, "\"asc\"")
    }));
    // 20 is the default and not the maximum.
    draft["responses"]["200"]["properties"]["size"]["maximum"]["value"] = json!(20);
    let submit = ["submit", "-", "--claim-id", &claim];
    let result = ok(repo, &submit, Some(&draft));
    let mut drops: Vec<(&str, &str)> = result["drops"]
        .as_array()
        .expect("drops")
        .iter()
        .map(|drop| {
            let pointer = drop["pointer"].as_str().expect("pointer");
            let pointer = pointer.strip_prefix("/paths/GET ~1orders/").expect("base");
            (pointer, drop["drop_reason"].as_str().expect("reason"))
        })
        .collect();
    drops.sort_unstable();
    assert_eq!(
        drops,
        [
            ("parameters/1/enum/0", "anchorMismatch"),
            ("parameters/1/enum/1", "anchorMismatch"),
            ("parameters/1/enum/2", "anchorMismatch"),
            ("responses/200/properties/size/maximum", "anchorMismatch"),
        ]
    );
    ok(repo, &["assemble"], None);
    let spec = spec(repo);
    let operation = &spec["paths"]["/orders"]["get"];
    assert_eq!(
        operation["parameters"][1]["schema"],
        json!({"type": "string"})
    );
    let content = &operation["responses"]["200"]["content"]["application/json"];
    let size = &content["schema"]["properties"]["size"];
    assert_eq!(
        (&size["minimum"], &size["maximum"]),
        (&json!(1), &Value::Null)
    );
}

#[test]
fn a_changed_value_makes_the_whole_enum_stale() {
    let (dir, claim) = repo();
    let repo = dir.path();
    let mut draft = route(repo);
    draft["parameters"][1]["enum"][1]["citation"] = at(repo, "state: z");
    draft["parameters"][1]["enum"][1]["value"] = json!("closed");
    let submit = ["submit", "-", "--claim-id", &claim];
    assert_eq!(ok(repo, &submit, Some(&draft))["dropped"], 0);
    let source = SOURCE.replace("\"closed\"", "\"shut\"");
    fs::write(repo.join("server.ts"), source).expect("source");
    let output = nasca(repo, &["verify"], None);
    let report: Value = serde_json::from_slice(&output.stdout).expect("json");
    let stale: Vec<&str> = report["stale"]
        .as_array()
        .expect("stale")
        .iter()
        .filter_map(|stale| stale["pointer"].as_str())
        .collect();
    for index in 0..2 {
        let pointer = format!("/paths/GET ~1orders/parameters/1/enum/{index}");
        assert!(stale.contains(&pointer.as_str()), "{stale:?}");
    }
}

#[test]
fn constraints_that_do_not_fit_are_refused() {
    let (dir, claim) = repo();
    let repo = dir.path();
    let citation = at(repo, "const limit");
    let cited = |value: Value| json!({"value": value, "citation": citation});
    for (field, value, reason) in [
        (
            "max_length",
            cited(json!(5)),
            "does not apply to type integer",
        ),
        ("minimum", cited(json!(51)), "is above maximum"),
        ("enum", json!([cited(json!("a"))]), "is no integer"),
        (
            "enum",
            json!([cited(json!(1)), cited(json!(1.0))]),
            "listed twice",
        ),
    ] {
        let mut draft = route(repo);
        draft["parameters"][0][field] = value;
        let output = nasca(repo, &["submit", "-", "--claim-id", &claim], Some(&draft));
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
        assert!(error.contains(reason), "{field}: {error}");
    }
}
