//! End-to-end integration tests for #223 (file-format contract verification),
//! modeled on Keel's exact structured, caption, config, and golden formats:
//! - `testdata/wire/` JSON wire fixtures
//! - `.srt` and `.vtt` caption files (BOM, CRLF, timestamp tolerance, malformed header)
//! - `mediastore/manifest.json` (key-order invariance, `ignore_pointers`, schema validation)
//! - `config.toml`
//! - `plan.golden` (`wire_text` with `redact_patterns`)
//! - Citation anchoring across Go tags, Rust serde, Blood fields, caption markers,
//!   anti-spoofing comment rejection, and fixture paths.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::TempDir;

fn nasca_bin() -> &'static str {
    env!("CARGO_BIN_EXE_nasca")
}

fn run_nasca(cwd: &Path, args: &[&str]) -> Output {
    let tmp = cwd.join("tmp");
    let _ = fs::create_dir_all(&tmp);
    Command::new(nasca_bin())
        .args(args)
        .current_dir(cwd)
        .env("TMPDIR", &tmp)
        .output()
        .expect("spawn nasca binary")
}

fn write_file(root: &Path, rel: &str, content: impl AsRef<[u8]>) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(&path, content).expect("write file");
    path
}

fn build_keel_fixture_repo() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("create tempdir");
    let root = dir.path();

    // Go source with json/toml tags and WEBVTT string literal.
    write_file(
        root,
        "internal/mediastore/manifest.go",
        r#"package mediastore

type Manifest struct {
	ClipID      string `json:"clip_id"`
	GeneratedAt string `json:"generated_at,omitempty"`
}
"#,
    );

    // Rust source with serde rename attribute.
    write_file(
        root,
        "src/config.rs",
        r#"#[derive(serde::Serialize)]
pub struct Config {
    #[serde(rename = "sample_rate")]
    pub rate: u32,
}
"#,
    );

    // Blood source with struct field.
    write_file(
        root,
        "src/plan.blood",
        r#"pub struct RenderPlan {
    pipeline: String,
}
"#,
    );

    // Go caption emitter with WEBVTT literal.
    write_file(
        root,
        "internal/captions/vtt.go",
        "package captions\n\nfunc Header() string {\n\treturn \"WEBVTT\\n\\n\"\n}\n",
    );

    // Golden fixtures.
    write_file(
        root,
        "testdata/wire/response.json",
        r#"{"status": "ok", "request_id": "req-0001", "items": [1, 2]}"#,
    );
    write_file(
        root,
        "testdata/mediastore/manifest.json",
        r#"{"clip_id": "clip-42", "duration_ms": 1200, "generated_at": "2026-01-01T00:00:00Z"}"#,
    );
    write_file(
        root,
        "testdata/config.toml",
        "title = \"keel\"\n[audio]\nsample_rate = 48000\n",
    );
    write_file(
        root,
        "testdata/captions/sub.srt",
        "1\n00:00:01,000 --> 00:00:02,500\nHello Keel\n",
    );
    write_file(
        root,
        "testdata/captions/sub.vtt",
        "WEBVTT\n\n00:01.000 --> 00:02.500\nHello Keel\n",
    );
    write_file(
        root,
        "testdata/plan.golden",
        "plan run-001\nstep transcode ok\n",
    );

    let contract = json!({
        "version": "1.0",
        "name": "keel-files",
        "artifacts": [
            {
                "id": "wire-response",
                "path_pattern": "wire/response.json",
                "format": "json",
                "normalize": {
                    "sort_keys": true,
                    "ignore_pointers": ["/request_id"]
                },
                "golden_path": "testdata/wire/response.json",
                "required_fields": ["status", "items"],
                "citations": [{
                    "file": "testdata/wire/response.json",
                    "start_line": 1,
                    "end_line": 1,
                    "snippet": "{\"status\": \"ok\", \"request_id\": \"req-0001\", \"items\": [1, 2]}"
                }]
            },
            {
                "id": "manifest",
                "path_pattern": "mediastore/manifest.json",
                "format": "json",
                "normalize": {
                    "sort_keys": true,
                    "ignore_pointers": ["/generated_at"]
                },
                "schema": {
                    "type": "object",
                    "required": ["clip_id", "duration_ms"],
                    "properties": {
                        "clip_id": { "type": "string", "pattern": "^clip-[0-9]+$" },
                        "duration_ms": { "type": "integer", "minimum": 1 }
                    }
                },
                "golden_path": "testdata/mediastore/manifest.json",
                "required_fields": ["clip_id", "duration_ms"],
                "cli_command": "keel store export",
                "citations": [{
                    "file": "internal/mediastore/manifest.go",
                    "start_line": 4,
                    "end_line": 4,
                    "snippet": "\tClipID      string `json:\"clip_id\"`"
                }]
            },
            {
                "id": "config",
                "path_pattern": "config.toml",
                "format": "toml",
                "golden_path": "testdata/config.toml",
                "required_fields": ["/audio/sample_rate"],
                "citations": [{
                    "file": "src/config.rs",
                    "start_line": 3,
                    "end_line": 4,
                    "snippet": "    #[serde(rename = \"sample_rate\")]\n    pub rate: u32,"
                }]
            },
            {
                "id": "sub-srt",
                "path_pattern": "captions/sub.srt",
                "format": "srt",
                "normalize": {
                    "strip_bom": true,
                    "normalize_newlines": true,
                    "trim_trailing_whitespace": true,
                    "timestamp_tolerance_ms": 50
                },
                "golden_path": "testdata/captions/sub.srt",
                "citations": [{
                    "file": "testdata/captions/sub.srt",
                    "start_line": 2,
                    "end_line": 2,
                    "snippet": "00:00:01,000 --> 00:00:02,500"
                }]
            },
            {
                "id": "sub-vtt",
                "path_pattern": "captions/sub.vtt",
                "format": "vtt",
                "normalize": {
                    "strip_bom": true,
                    "normalize_newlines": true,
                    "trim_trailing_whitespace": true,
                    "timestamp_tolerance_ms": 50
                },
                "golden_path": "testdata/captions/sub.vtt",
                "citations": [{
                    "file": "internal/captions/vtt.go",
                    "start_line": 4,
                    "end_line": 4,
                    "snippet": "\treturn \"WEBVTT\\n\\n\""
                }]
            },
            {
                "id": "plan-golden",
                "path_pattern": "plan.golden",
                "format": "wire_text",
                "normalize": {
                    "redact_patterns": ["run-[0-9]+"]
                },
                "golden_path": "testdata/plan.golden",
                "citations": [{
                    "file": "src/plan.blood",
                    "start_line": 1,
                    "end_line": 3,
                    "snippet": "pub struct RenderPlan {\n    pipeline: String,\n}"
                }]
            }
        ]
    });

    // Fix plan-golden required_fields to include `pipeline` so Blood field anchors it cleanly.
    let mut contract = contract;
    contract["artifacts"][5]["required_fields"] = json!(["pipeline"]);

    let contract_path = write_file(
        root,
        "file-contract.json",
        serde_json::to_string_pretty(&contract).unwrap(),
    );
    (dir, contract_path)
}

fn populate_matching_output_dir(out: &Path) {
    // Intentionally shuffled keys, volatile fields, BOM, CRLF, trailing spaces, within-tolerance ms.
    write_file(
        out,
        "wire/response.json",
        r#"{"items": [1, 2], "request_id": "req-9999", "status": "ok"}"#,
    );
    write_file(
        out,
        "mediastore/manifest.json",
        r#"{"generated_at": "2027-06-06T06:06:06Z", "duration_ms": 1200, "clip_id": "clip-42"}"#,
    );
    write_file(out, "config.toml", "[audio]\nsample_rate = 48000\n");
    // Add top-level title after table? No, in TOML top-level keys must precede tables.
    write_file(
        out,
        "config.toml",
        "title = \"keel\"\n\n[audio]\nsample_rate = 48000\n",
    );
    let mut srt = vec![0xEF, 0xBB, 0xBF];
    srt.extend_from_slice(b"1\r\n00:00:01,030 --> 00:00:02,470\r\nHello Keel   \r\n");
    write_file(out, "captions/sub.srt", srt);
    let mut vtt = vec![0xEF, 0xBB, 0xBF];
    vtt.extend_from_slice(b"WEBVTT\r\n\r\n00:01.020 --> 00:02.520\r\nHello Keel  \r\n");
    write_file(out, "captions/sub.vtt", vtt);
    write_file(
        out,
        "plan.golden",
        "plan run-777\r\nstep transcode ok  \r\n",
    );
}

#[test]
fn end_to_end_keel_verify_register_brief_changes_and_compare() {
    let (repo_dir, contract_path) = build_keel_fixture_repo();
    let repo = repo_dir.path();
    let out_dir = repo.join("emitted");
    populate_matching_output_dir(&out_dir);

    // 1. register-file passes across Go tags, Rust serde, Blood struct fields, WEBVTT, and fixture paths.
    let reg_out = repo.join("registered.json");
    let reg = run_nasca(
        repo,
        &[
            "--repo",
            repo.to_str().unwrap(),
            "--json",
            "register-file",
            "--contract",
            contract_path.to_str().unwrap(),
            "--out",
            reg_out.to_str().unwrap(),
        ],
    );
    assert_eq!(
        reg.status.code(),
        Some(0),
        "register-file stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&reg.stderr),
        String::from_utf8_lossy(&reg.stdout)
    );
    assert!(reg_out.exists());

    // 2. verify-files passes (exit 0) with key-order invariance, BOM/CRLF, tolerance, and redactions.
    let verify_ok = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "verify-files",
            "--contract",
            contract_path.to_str().unwrap(),
            "--dir",
            out_dir.to_str().unwrap(),
            "--port-source",
            repo.to_str().unwrap(),
        ],
    );
    assert_eq!(
        verify_ok.status.code(),
        Some(0),
        "verify-files stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&verify_ok.stdout),
        String::from_utf8_lossy(&verify_ok.stderr)
    );
    let parsed_ok: Value = serde_json::from_slice(&verify_ok.stdout).unwrap();
    assert_eq!(parsed_ok["passed"], true);
    assert_eq!(parsed_ok["passed_artifacts"], 6);

    // 3. Schema violation + cue timestamp drift beyond tolerance + malformed VTT header => exit 3.
    let drifted_dir = repo.join("drifted");
    populate_matching_output_dir(&drifted_dir);
    write_file(
        &drifted_dir,
        "mediastore/manifest.json",
        r#"{"clip_id": "INVALID", "duration_ms": 1200}"#,
    );
    write_file(
        &drifted_dir,
        "captions/sub.srt",
        "1\n00:00:01,500 --> 00:00:02,500\nHello Keel\n",
    );
    write_file(
        &drifted_dir,
        "captions/sub.vtt",
        "NOT-WEBVTT\n\n00:01.000 --> 00:02.500\nHello Keel\n",
    );
    let verify_drift = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "verify-files",
            "--contract",
            contract_path.to_str().unwrap(),
            "--dir",
            drifted_dir.to_str().unwrap(),
            "--golden-root",
            repo.to_str().unwrap(),
        ],
    );
    assert_eq!(verify_drift.status.code(), Some(3));
    let parsed_drift: Value = serde_json::from_slice(&verify_drift.stdout).unwrap();
    assert_eq!(parsed_drift["exit_code"], 3);
    assert_eq!(parsed_drift["passed"], false);

    // 4. Missing file => exit 4.
    let missing_dir = repo.join("missing");
    fs::create_dir_all(&missing_dir).unwrap();
    let verify_missing = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "verify-files",
            "--contract",
            contract_path.to_str().unwrap(),
            "--dir",
            missing_dir.to_str().unwrap(),
            "--golden-root",
            repo.to_str().unwrap(),
        ],
    );
    assert_eq!(verify_missing.status.code(), Some(4));

    // 5. Anti-spoofing: comment-only citation fails register-file & verify-files with exit 4.
    write_file(
        repo,
        "internal/spoof.go",
        "package spoof\n// json:\"clip_id\"\n// WEBVTT\nfunc noop() {}\n",
    );
    let spoof_contract = json!({
        "version": "1.0",
        "name": "spoof",
        "artifacts": [{
            "id": "manifest",
            "path_pattern": "mediastore/manifest.json",
            "format": "json",
            "required_fields": ["clip_id"],
            "citations": [{
                "file": "internal/spoof.go",
                "start_line": 2,
                "end_line": 2,
                "snippet": "// json:\"clip_id\""
            }]
        }]
    });
    let spoof_path = write_file(
        repo,
        "spoof-contract.json",
        serde_json::to_string_pretty(&spoof_contract).unwrap(),
    );
    let spoof_reg = run_nasca(
        repo,
        &[
            "--repo",
            repo.to_str().unwrap(),
            "--json",
            "register-file",
            "--contract",
            spoof_path.to_str().unwrap(),
        ],
    );
    assert_eq!(spoof_reg.status.code(), Some(4));

    // 6. port brief --profile file emits deterministic JSON & Markdown files.
    let briefs_dir = repo.join("briefs");
    let brief = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "brief",
            "--profile",
            "file",
            "--contract",
            contract_path.to_str().unwrap(),
            "--source",
            repo.to_str().unwrap(),
            "--out",
            briefs_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(
        brief.status.code(),
        Some(0),
        "brief stderr: {}",
        String::from_utf8_lossy(&brief.stderr)
    );
    assert!(briefs_dir.join("file-port-brief.json").exists());
    let md = fs::read_to_string(briefs_dir.join("file-port-brief.md")).unwrap();
    assert!(md.contains("# File-Format Port Brief: keel-files"));
    assert!(md.contains("## `manifest`"));
    assert!(md.contains("testdata/mediastore/manifest.json"));

    // 7. changes --profile file-port: missing evidence (4), pass with --port-source (0), drift (3).
    let ch_no_ev = run_nasca(
        repo,
        &[
            "--json",
            "changes",
            "--profile",
            "file-port",
            "--contract-a",
            contract_path.to_str().unwrap(),
            "--contract-b",
            contract_path.to_str().unwrap(),
        ],
    );
    assert_eq!(ch_no_ev.status.code(), Some(4));

    let ch_ok = run_nasca(
        repo,
        &[
            "--json",
            "changes",
            "--profile",
            "file-port",
            "--contract-a",
            contract_path.to_str().unwrap(),
            "--contract-b",
            contract_path.to_str().unwrap(),
            "--port-source",
            repo.to_str().unwrap(),
        ],
    );
    assert_eq!(ch_ok.status.code(), Some(0));

    let mut modified: Value =
        serde_json::from_str(&fs::read_to_string(&contract_path).unwrap()).unwrap();
    modified["artifacts"][0]["format"] = json!("yaml");
    let modified_path = write_file(
        repo,
        "file-contract-mod.json",
        serde_json::to_string_pretty(&modified).unwrap(),
    );
    let ch_drift = run_nasca(
        repo,
        &[
            "--json",
            "changes",
            "--profile",
            "file-port",
            "--contract-a",
            contract_path.to_str().unwrap(),
            "--contract-b",
            modified_path.to_str().unwrap(),
            "--port-source",
            repo.to_str().unwrap(),
        ],
    );
    assert_eq!(ch_drift.status.code(), Some(3));

    // 8. compare-files directory mode: pass (0) & drift (3).
    let cmp_ok = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "compare-files",
            "--contract",
            contract_path.to_str().unwrap(),
            "--original",
            out_dir.to_str().unwrap(),
            "--ported",
            out_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(cmp_ok.status.code(), Some(0));

    let cmp_drift = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "compare-files",
            "--contract",
            contract_path.to_str().unwrap(),
            "--original",
            out_dir.to_str().unwrap(),
            "--ported",
            drifted_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(cmp_drift.status.code(), Some(3));

    // 9. compare-files plan mode (direct argv script execution in isolated temp dirs).
    let script_ok = write_file(
        repo,
        "bin/emit-ok.sh",
        "#!/usr/bin/env bash\nset -euo pipefail\nout=\"$1\"\nmkdir -p \"$out/mediastore\"\nprintf '{\"clip_id\":\"clip-42\",\"duration_ms\":1200,\"generated_at\":\"%s\"}\\n' \"$2\" > \"$out/mediastore/manifest.json\"\n",
    );
    let script_bad = write_file(
        repo,
        "bin/emit-bad.sh",
        "#!/usr/bin/env bash\nset -euo pipefail\nout=\"$1\"\nmkdir -p \"$out/mediastore\"\nprintf '{\"clip_id\":\"clip-99\",\"duration_ms\":1200}\\n' > \"$out/mediastore/manifest.json\"\n",
    );
    fs::set_permissions(&script_ok, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&script_bad, fs::Permissions::from_mode(0o755)).unwrap();

    let plan_ok = write_file(
        repo,
        "plan-ok.toml",
        format!(
            "name = \"keel-plan-ok\"\n\n[[steps]]\nid = \"manifest-step\"\noriginal_argv = [{:?}, \"{{out_dir}}\", \"t1\"]\nported_argv = [{:?}, \"{{out_dir}}\", \"t2\"]\nartifacts = [\"manifest\"]\n",
            script_ok.to_str().unwrap(),
            script_ok.to_str().unwrap()
        ),
    );
    let cmp_plan_ok = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "compare-files",
            "--contract",
            contract_path.to_str().unwrap(),
            "--plan",
            plan_ok.to_str().unwrap(),
        ],
    );
    assert_eq!(
        cmp_plan_ok.status.code(),
        Some(0),
        "plan ok stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&cmp_plan_ok.stderr),
        String::from_utf8_lossy(&cmp_plan_ok.stdout)
    );

    let plan_bad = write_file(
        repo,
        "plan-bad.toml",
        format!(
            "name = \"keel-plan-bad\"\n\n[[steps]]\nid = \"manifest-step\"\noriginal_argv = [{:?}, \"{{out_dir}}\", \"t1\"]\nported_argv = [{:?}, \"{{out_dir}}\"]\nartifacts = [\"manifest\"]\n",
            script_ok.to_str().unwrap(),
            script_bad.to_str().unwrap()
        ),
    );
    let cmp_plan_bad = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "compare-files",
            "--contract",
            contract_path.to_str().unwrap(),
            "--plan",
            plan_bad.to_str().unwrap(),
        ],
    );
    assert_eq!(cmp_plan_bad.status.code(), Some(3));

    // 10. Path traversal in contract is rejected with exit 2.
    let bad_contract = json!({
        "version": "1.0",
        "name": "escape",
        "artifacts": [{
            "id": "bad",
            "path_pattern": "../escape.json",
            "format": "json"
        }]
    });
    let bad_path = write_file(
        repo,
        "bad-contract.json",
        serde_json::to_string_pretty(&bad_contract).unwrap(),
    );
    let escape_res = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "verify-files",
            "--contract",
            bad_path.to_str().unwrap(),
            "--dir",
            out_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(escape_res.status.code(), Some(2));
}

#[test]
fn regression_audit_findings_1_through_6() {
    use std::os::unix::fs::symlink;

    let (repo_dir, _contract_path) = build_keel_fixture_repo();
    let repo = repo_dir.path();
    let outside_dir = tempfile::tempdir().expect("create outside tempdir");
    let secret = write_file(outside_dir.path(), "secret.txt", "TOP_SECRET_VALUE\n");

    // #1: Symlink escape in `port brief --profile file` must fail closed (exit 2) without leaking.
    let leak_link = repo.join("testdata/leak.golden");
    symlink(&secret, &leak_link).expect("create escaping symlink");
    let leak_contract = write_file(
        repo,
        "leak-contract.json",
        serde_json::to_string_pretty(&json!({
            "version": "1.0",
            "name": "leak",
            "artifacts": [{
                "id": "leak",
                "path_pattern": "leak.golden",
                "format": "wire_text",
                "golden_path": "testdata/leak.golden"
            }]
        }))
        .unwrap(),
    );
    let leak_brief = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "brief",
            "--profile",
            "file",
            "--contract",
            leak_contract.to_str().unwrap(),
            "--source",
            repo.to_str().unwrap(),
        ],
    );
    assert_eq!(leak_brief.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&leak_brief.stdout).contains("TOP_SECRET_VALUE"));
    assert!(!String::from_utf8_lossy(&leak_brief.stderr).contains("TOP_SECRET_VALUE"));

    // #2: Noisy child stdout must not corrupt `--json`, and hung child must time out cleanly.
    let noisy_script = write_file(
        repo,
        "bin/emit-noisy.sh",
        "#!/usr/bin/env bash\nset -euo pipefail\necho 'NOISY CHILD STDOUT'\nout=\"$1\"\nmkdir -p \"$out\"\nprintf '{\"clip_id\":\"clip-1\"}\\n' > \"$out/m.json\"\n",
    );
    let hang_script = write_file(repo, "bin/hang.sh", "#!/usr/bin/env bash\nsleep 10\n");
    fs::set_permissions(&noisy_script, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&hang_script, fs::Permissions::from_mode(0o755)).unwrap();
    let m_contract = write_file(
        repo,
        "m-contract.json",
        serde_json::to_string_pretty(&json!({
            "version": "1.0",
            "name": "m",
            "artifacts": [{
                "id": "m",
                "path_pattern": "m.json",
                "format": "json",
                "required_fields": ["clip_id"]
            }]
        }))
        .unwrap(),
    );
    let noisy_plan = write_file(
        repo,
        "noisy-plan.toml",
        format!(
            "name = \"noisy\"\n\n[[steps]]\nid = \"s1\"\noriginal_argv = [{:?}, \"{{out_dir}}\"]\nported_argv = [{:?}, \"{{out_dir}}\"]\n",
            noisy_script.to_str().unwrap(),
            noisy_script.to_str().unwrap()
        ),
    );
    let noisy_res = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "compare-files",
            "--contract",
            m_contract.to_str().unwrap(),
            "--plan",
            noisy_plan.to_str().unwrap(),
        ],
    );
    assert_eq!(noisy_res.status.code(), Some(0));
    let noisy_json: Value =
        serde_json::from_slice(&noisy_res.stdout).expect("stdout must remain pure JSON");
    assert_eq!(noisy_json["passed"], true);

    let hang_plan = write_file(
        repo,
        "hang-plan.toml",
        format!(
            "name = \"hang\"\ntimeout_ms = 150\n\n[[steps]]\nid = \"s1\"\noriginal_argv = [{:?}, \"{{out_dir}}\"]\nported_argv = [{:?}, \"{{out_dir}}\"]\n",
            hang_script.to_str().unwrap(),
            noisy_script.to_str().unwrap()
        ),
    );
    let hang_res = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "compare-files",
            "--contract",
            m_contract.to_str().unwrap(),
            "--plan",
            hang_plan.to_str().unwrap(),
        ],
    );
    assert_eq!(hang_res.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&hang_res.stderr).contains("timed out"));

    // #3, #4, #5: Anti-spoofing bypasses must all fail `register-file` with exit 4.
    write_file(
        repo,
        "src/spoof_tag.go",
        "package spoof\nvar msg = `json:\"clip_id\"`\nfunc f() { clip_id := 1; _ = clip_id }\n",
    );
    write_file(
        repo,
        "src/spoof_notjson.go",
        "package spoof\ntype S struct {\n\tX string `notjson:\"clip_id\"`\n}\n",
    );
    write_file(
        repo,
        "src/spoof_rust.rs",
        "pub fn f() { clip_id::foo(); }\n",
    );
    write_file(repo, "README.md", "clip_id: just prose in markdown\n");
    write_file(
        repo,
        "src/comment_only.go",
        "package spoof\n// clip_id\nfunc noop() {}\n",
    );
    symlink(
        repo.join("src/comment_only.go"),
        repo.join("testdata/fake.txt"),
    )
    .expect("create internal symlink");

    for (label, file, line, snippet) in [
        (
            "go-var-backtick",
            "src/spoof_tag.go",
            2,
            "var msg = `json:\"clip_id\"`",
        ),
        (
            "go-short-decl",
            "src/spoof_tag.go",
            3,
            "func f() { clip_id := 1; _ = clip_id }",
        ),
        (
            "go-notjson",
            "src/spoof_notjson.go",
            3,
            "\tX string `notjson:\"clip_id\"`",
        ),
        (
            "rust-path",
            "src/spoof_rust.rs",
            1,
            "pub fn f() { clip_id::foo(); }",
        ),
        (
            "markdown-prose",
            "README.md",
            1,
            "clip_id: just prose in markdown",
        ),
        (
            "fixture-symlink-to-go",
            "testdata/fake.txt",
            2,
            "// clip_id",
        ),
    ] {
        let p = write_file(
            repo,
            &format!("spoof-{label}.json"),
            serde_json::to_string_pretty(&json!({
                "version": "1.0",
                "name": label,
                "artifacts": [{
                    "id": "m",
                    "path_pattern": "m.json",
                    "format": "json",
                    "required_fields": ["clip_id"],
                    "citations": [{
                        "file": file,
                        "start_line": line,
                        "end_line": line,
                        "snippet": snippet
                    }]
                }]
            }))
            .unwrap(),
        );
        let res = run_nasca(
            repo,
            &[
                "--repo",
                repo.to_str().unwrap(),
                "--json",
                "register-file",
                "--contract",
                p.to_str().unwrap(),
            ],
        );
        assert_eq!(
            res.status.code(),
            Some(4),
            "spoof case {label} unexpectedly passed: {}",
            String::from_utf8_lossy(&res.stdout)
        );
    }

    // #6: compare-files enforces required_fields (exit 3) and keeps passed/failed_artifacts consistent under --allow-missing.
    let empty_a = repo.join("empty_a");
    let empty_b = repo.join("empty_b");
    write_file(&empty_a, "m.json", "{}");
    write_file(&empty_b, "m.json", "{}");
    let req_cmp = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "compare-files",
            "--contract",
            m_contract.to_str().unwrap(),
            "--original",
            empty_a.to_str().unwrap(),
            "--ported",
            empty_b.to_str().unwrap(),
        ],
    );
    assert_eq!(req_cmp.status.code(), Some(3));

    let present_a = repo.join("present_a");
    let missing_b = repo.join("missing_b");
    write_file(&present_a, "m.json", r#"{"clip_id":"clip-1"}"#);
    fs::create_dir_all(&missing_b).unwrap();
    let allow_missing = run_nasca(
        repo,
        &[
            "--json",
            "port",
            "compare-files",
            "--contract",
            m_contract.to_str().unwrap(),
            "--original",
            present_a.to_str().unwrap(),
            "--ported",
            missing_b.to_str().unwrap(),
            "--allow-missing",
        ],
    );
    assert_eq!(allow_missing.status.code(), Some(0));
    let allow_json: Value = serde_json::from_slice(&allow_missing.stdout).unwrap();
    assert_eq!(allow_json["passed"], true);
    assert_eq!(allow_json["failed_artifacts"], 0);
    assert_eq!(allow_json["artifacts"][0]["passed"], true);
}
