//! Issue #164: the members of an enum are its allowed values, not properties of
//! an object, and `verify --spec` accepts what `assemble` writes for them.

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

const FASTAPI: &str = r#"from enum import Enum, IntEnum, StrEnum, auto

from fastapi import FastAPI

app = FastAPI()


class Speed(str, Enum):
    FAST = "Extreme Speed"
    SLOW = "slow"


class Level(IntEnum):
    LOW = 1
    HIGH = 2


class Kind(StrEnum):
    BIG_ONE = auto()


class Odd(Enum):
    A = compute()
    B = "b"


@app.get("/speed")
def read_speed() -> Speed:
    return Speed.FAST
"#;

fn fastapi() -> TempDir {
    let dir = tempdir().expect("tempdir");
    fs::write(dir.path().join("requirements.txt"), "fastapi\n").expect("requirements");
    fs::write(dir.path().join("main.py"), FASTAPI).expect("source");
    start(&dir);
    dir
}

fn axum() -> TempDir {
    let dir = tempdir().expect("tempdir");
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"x\"\n[dependencies]\naxum = \"0.8\"\nserde = \"1\"\n",
    )
    .expect("cargo");
    fs::create_dir(dir.path().join("src")).expect("src");
    fs::write(
        dir.path().join("src/main.rs"),
        r#"use axum::{Json, Router, routing::get};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    InTransit,
    #[serde(rename = "done")]
    Delivered,
}

pub fn app() -> Router {
    Router::new().route("/status", get(status))
}

async fn status() -> Json<Status> {
    Json(Status::InTransit)
}
"#,
    )
    .expect("source");
    start(&dir);
    dir
}

fn start(dir: &TempDir) {
    let repo = dir.path();
    ok(repo, &["init", repo.to_str().expect("utf8")], None);
    ok(repo, &["discover", "--schemas", "all"], None);
}

/// Claim every schema task.
fn claim(repo: &Path) -> (String, Vec<Value>) {
    let batch = ok(repo, &["next", "--kind", "schema", "--batch", "20"], None);
    let tasks = batch["tasks"].as_array().expect("tasks").clone();
    (batch["claim_id"].as_str().expect("claim").to_owned(), tasks)
}

fn members(tasks: &[Value], name: &str) -> Value {
    let task = tasks
        .iter()
        .find(|task| task["target_key"] == name)
        .unwrap_or_else(|| panic!("no task {name} in {tasks:?}"));
    assert_eq!(task["source_spans"]["property_spans"], Value::Null);
    let members = task["source_spans"]["enum_values"].as_array().cloned();
    members
        .into_iter()
        .flatten()
        .map(|member| member["value"].clone())
        .collect()
}

fn draft(name: &str, declaration: &Value, kind: &str, values: &Value) -> Value {
    json!({
        "kind": "schema",
        "task_id": format!("schema:{name}"),
        "name": name,
        "source_kind": "deterministic_static",
        "citation": declaration,
        "schema_type": kind,
        "enum": values,
        "properties": {},
    })
}

#[test]
fn tasks_list_the_members_with_what_is_sent_for_them() {
    let dir = fastapi();
    let (_, tasks) = claim(dir.path());
    assert_eq!(members(&tasks, "Speed"), json!(["Extreme Speed", "slow"]));
    assert_eq!(members(&tasks, "Level"), json!([1, 2]));
    assert_eq!(members(&tasks, "Kind"), json!(["big_one"]));
    // One member cannot be read, so the list would have a gap.
    assert_eq!(members(&tasks, "Odd"), json!([]));

    let dir = axum();
    let (_, tasks) = claim(dir.path());
    assert_eq!(members(&tasks, "Status"), json!(["in_transit", "done"]));
}

#[test]
fn a_draft_has_to_list_every_member() {
    let dir = fastapi();
    let repo = dir.path();
    let (claim, _) = claim(repo);
    let class = cite(repo, "main.py", "class Speed");
    let fast = json!({"value": "Extreme Speed", "citation": cite(repo, "main.py", "FAST = ")});
    let refused = |draft: &Value| {
        let output = nasca(repo, &["submit", "-", "--claim-id", &claim], Some(draft));
        assert!(!output.status.success());
        String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned()
    };
    let error = refused(&draft("Speed", &class, "string", &json!([fast])));
    assert!(
        error.contains("enum_mismatch") && error.contains("slow"),
        "{error}"
    );

    let error = refused(&draft("Speed", &class, "string", &json!([])));
    assert!(error.contains("enum_mismatch"), "{error}");
    let slow = json!({"value": "slow", "citation": cite(repo, "main.py", "SLOW = ")});
    let other = json!({"value": "big_one", "citation": cite(repo, "main.py", "BIG_ONE = ")});
    let more = json!([fast, slow, other]);
    let error = refused(&draft("Speed", &class, "string", &more));
    assert!(
        error.contains("enum_mismatch") && error.contains("big_one"),
        "{error}"
    );

    let mut object = draft("Speed", &class, "object", &json!([]));
    object["properties"] = json!({
        "slow": {"schema_type": "string", "citation": cite(repo, "main.py", "SLOW = ")}
    });
    let error = refused(&object);
    assert!(error.contains("enum_mismatch"), "{error}");
}

#[test]
fn an_assembled_enum_passes_standalone_verification() {
    for (dir, name, file, declaration, values) in [
        (
            fastapi(),
            "Speed",
            "main.py",
            "class Speed",
            [("Extreme Speed", "FAST = "), ("slow", "SLOW = ")],
        ),
        (
            axum(),
            "Status",
            "src/main.rs",
            "pub enum Status",
            [
                ("in_transit", "    InTransit,"),
                ("done", "rename = \"done\""),
            ],
        ),
    ] {
        let repo = dir.path();
        let (claim, _) = claim(repo);
        let values: Value = values
            .iter()
            .map(|(value, line)| json!({"value": value, "citation": cite(repo, file, line)}))
            .collect();
        let draft = draft(name, &cite(repo, file, declaration), "string", &values);
        let result = ok(repo, &["submit", "-", "--claim-id", &claim], Some(&draft));
        assert_eq!(result["kept"], 3, "{result}");
        assert_eq!(result["dropped"], 0, "{result}");
        ok(repo, &["assemble"], None);

        let spec = fs::read_to_string(repo.join("openapi.yaml")).expect("spec");
        let spec: Value = serde_yaml_ng::from_str(&spec).expect("yaml");
        let schema = &spec["components"]["schemas"][name];
        assert_eq!(schema["type"], "string");
        assert_eq!(schema["enum"][0], values[0]["value"]);
        assert_eq!(schema["enum"][1], values[1]["value"]);
        assert_eq!(schema["properties"], Value::Null);

        let path = repo.join("openapi.yaml");
        let path = path.to_str().expect("utf8");
        let report = ok(repo, &["verify", "--spec", path, "--strict"], None);
        assert_eq!(report["stale"], json!([]), "{report}");
        assert_eq!(report["missing_evidence"], json!([]), "{report}");

        // An allowed value that somebody adds by hand has no evidence.
        let text = fs::read_to_string(repo.join("openapi.yaml")).expect("spec");
        let more = text.replacen("enum:\n", "enum:\n        - \"extra\"\n", 1);
        assert_ne!(more, text);
        fs::write(repo.join("openapi.yaml"), more).expect("spec");
        let output = nasca(repo, &["verify", "--spec", path, "--strict"], None);
        assert!(!output.status.success());
    }
}

fn workspace(files: &[(&str, &str)]) -> TempDir {
    let dir = tempdir().expect("tempdir");
    for (name, text) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        fs::write(path, text).expect("file");
    }
    start(&dir);
    dir
}

/// Draft every schema task from its payload alone, as an agent does.
fn draft_all(repo: &Path) -> Vec<Value> {
    let (claim, tasks) = claim(repo);
    for task in &tasks {
        let spans = &task["source_spans"];
        let members = spans["enum_values"].as_array().cloned().unwrap_or_default();
        let number = members
            .first()
            .is_some_and(|member| member["value"].is_number());
        let values: Value = members
            .iter()
            .map(|member| json!({"value": member["value"], "citation": member["citation"]}))
            .collect();
        let name = task["target_key"].as_str().expect("name");
        let kind = if number { "integer" } else { "string" };
        let draft = draft(name, &spans["declaration_span"], kind, &values);
        let result = ok(repo, &["submit", "-", "--claim-id", &claim], Some(&draft));
        assert_eq!(result["dropped"], 0, "{name}: {result}");
    }
    tasks
}

fn passes_everywhere(repo: &Path) {
    ok(repo, &["assemble", "--strict"], None);
    let path = repo.join("openapi.yaml");
    let path = path.to_str().expect("utf8");
    let report = ok(repo, &["verify", "--spec", path, "--strict"], None);
    assert_eq!(report["stale"], json!([]), "{report}");
}

const PYTHON: &str = r##"from enum import Enum, IntEnum, StrEnum, auto
from fastapi import FastAPI

app = FastAPI()


class Kind(StrEnum):
    BIG_ONE = auto()
    TWO = "2nd"


class Colour(str, Enum):
    """About colours."""

    RED = "#ff0000"  # red
    LINK = "http://b"
    CAFE = "caf\u00e9"
    QUOTE = 'it\'s'
    _HIDDEN = "hidden"
    label: str

    def title_of(self):
        return "x"


class Level(IntEnum):
    LOW = -1
    HIGH = 1_000


class Accent(str, Enum):
    A = "a"
    ÉTÉ = "ete"


class Branch(str, Enum):
    A = "a"
    if True:
        B = "b"


class Large(Enum):
    A = 123456789012345678901234567890


class Made(str, Enum):
    A = "a"

    def __new__(cls, value):
        return str.__new__(cls, value + "!")
"##;

#[test]
fn python_members_are_read_as_they_are_sent() {
    let dir = workspace(&[("requirements.txt", "fastapi\n"), ("main.py", PYTHON)]);
    let tasks = draft_all(dir.path());
    assert_eq!(members(&tasks, "Kind"), json!(["big_one", "2nd"]));
    assert_eq!(
        members(&tasks, "Colour"),
        json!(["#ff0000", "http://b", "café", "it's", "hidden"])
    );
    assert_eq!(members(&tasks, "Level"), json!([-1, 1000]));
    for unreadable in ["Accent", "Branch", "Large", "Made"] {
        assert_eq!(members(&tasks, unreadable), json!([]), "{unreadable}");
    }
    passes_everywhere(dir.path());
}

const RUST: &str = r#"use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub enum Raw {
    r#Type,
    Plain,
}

#[derive(Serialize, Deserialize)]
pub enum Inline { #[serde(rename = "f")] Fast, SlowOne }

#[derive(Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
pub enum Converted {
    Fast,
    Slow,
}

#[derive(Serialize, Deserialize)]
pub enum Open {
    Known,
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize)]
pub enum Conditional {
    #[cfg_attr(feature = "serde", serde(rename = "f"))]
    Fast,
    #[cfg_attr(
        feature = "serde",
        serde(rename = "s")
    )]
    Slow,
}

#[derive(Serialize, Deserialize)]
pub enum TwoNames {
    #[serde(rename(serialize = "s", deserialize = "d"))]
    Fast,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    Fast,
    Été,
}
"#;

#[test]
fn rust_variants_are_listed_only_when_they_are_certain() {
    let cargo = "[package]\nname = \"x\"\n[dependencies]\naxum = \"0.8\"\nserde = \"1\"\n";
    let dir = workspace(&[("Cargo.toml", cargo), ("src/main.rs", RUST)]);
    let tasks = draft_all(dir.path());
    assert_eq!(members(&tasks, "Raw"), json!(["Type", "Plain"]));
    assert_eq!(members(&tasks, "Inline"), json!(["f", "SlowOne"]));
    assert_eq!(members(&tasks, "Conditional"), json!(["f", "s"]));
    for uncertain in ["Converted", "Open", "TwoNames", "Accent"] {
        assert_eq!(members(&tasks, uncertain), json!([]), "{uncertain}");
    }
    passes_everywhere(dir.path());
}

fn git(repo: &Path, args: &[&str]) {
    let home = repo.join("no-such-home");
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    let output = command
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("HOME", &home)
        .output()
        .expect("spawn git");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {error}");
}

#[test]
fn a_new_member_asks_for_a_new_draft() {
    for command in [
        &["discover", "--schemas", "all"][..],
        &["refresh", "--since", "HEAD~1"][..],
    ] {
        let dir = fastapi();
        let repo = dir.path();
        git(repo, &["init", "-q"]);
        git(repo, &["add", "main.py", "requirements.txt"]);
        git(repo, &["commit", "-q", "-m", "before"]);
        draft_all(repo);
        // Move the enum as well, so that spans from before would be wrong.
        let slow = "    SLOW = \"slow\"\n";
        let source = FASTAPI
            .replace(slow, &format!("{slow}    MID = \"mid\"\n"))
            .replace("app = FastAPI()\n", "app = FastAPI()\nLIMIT = 1\n");
        fs::write(repo.join("main.py"), source).expect("source");
        git(repo, &["commit", "-q", "-a", "-m", "after"]);
        ok(repo, command, None);

        let batch = ok(repo, &["next", "--kind", "requeue", "--batch", "20"], None);
        let tasks = batch["tasks"].as_array().expect("tasks");
        assert_eq!(
            members(tasks, "Speed"),
            json!(["Extreme Speed", "slow", "mid"]),
            "{command:?}"
        );
        // The new draft, written from that task, is accepted.
        let task = tasks
            .iter()
            .find(|task| task["target_key"] == "Speed")
            .expect("Speed");
        let spans = &task["source_spans"];
        let values: Value = spans["enum_values"]
            .as_array()
            .expect("members")
            .iter()
            .map(|member| json!({"value": member["value"], "citation": member["citation"]}))
            .collect();
        let draft = draft("Speed", &spans["declaration_span"], "string", &values);
        let claim = batch["claim_id"].as_str().expect("claim");
        let result = ok(repo, &["submit", "-", "--claim-id", claim], Some(&draft));
        assert_eq!(result["dropped"], 0, "{result}");
        // Nothing asks for it a second time.
        ok(repo, &["discover", "--schemas", "all"], None);
        let batch = ok(repo, &["next", "--kind", "requeue", "--batch", "20"], None);
        let tasks = batch["tasks"].as_array().cloned().unwrap_or_default();
        assert_eq!(members_or_null(&tasks, "Speed"), Value::Null);
    }
}

fn members_or_null(tasks: &[Value], name: &str) -> Value {
    let task = tasks.iter().find(|task| task["target_key"] == name);
    task.map_or(Value::Null, |task| {
        task["source_spans"]["enum_values"].clone()
    })
}
