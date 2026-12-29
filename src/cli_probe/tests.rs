use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::core::evidence::Evidence;
use crate::io::sha256::sha256_hex;

use super::*;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// Scoped test workspace under `<repo>/scratch/tmp` (never `/tmp`).
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(label: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("scratch")
            .join("tmp");
        fs::create_dir_all(&root).expect("create scratch/tmp");
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = root.join(format!("cli-probe-test-{pid}-{nanos}-{seq}-{label}"));
        fs::create_dir_all(&dir).expect("create unique scratch test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn work_root(&self) -> PathBuf {
        let p = self.0.join("work");
        fs::create_dir_all(&p).expect("create work_root");
        p
    }

    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.0.join(name);
        let content = format!("#!/bin/sh\n{body}\n");
        fs::write(&path, content).expect("write script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&path).expect("stat script").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("chmod +x script");
        }
        path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ---------------------------------------------------------------------------
// Plan parsing and validation
// ---------------------------------------------------------------------------

#[test]
fn plan_defaults_and_validation() {
    let plan = parse_cli_probe_plan(
        r#"
[[step]]
id = "help"
command_path = ["help"]
args = ["--help"]
"#,
        None,
    )
    .expect("valid plan");
    assert_eq!(plan.effective_timeout_ms(), DEFAULT_TIMEOUT_MS);
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].stdout_mode, OutputCompareMode::Exact);
    assert_eq!(plan.steps[0].stderr_mode, OutputCompareMode::Exact);
    assert!(!plan.steps[0].should_compare_files());
}

#[test]
fn plan_rejects_zero_timeout_empty_id_and_duplicate_id() {
    let zero_timeout = parse_cli_probe_plan(
        r#"
timeout_ms = 0
[[step]]
id = "a"
command_path = ["a"]
"#,
        None,
    );
    assert!(matches!(zero_timeout, Err(CliProbeError::InvalidPlan(_))));

    let empty_id = parse_cli_probe_plan(
        r#"
[[step]]
id = "   "
command_path = ["a"]
"#,
        None,
    );
    assert!(matches!(empty_id, Err(CliProbeError::InvalidPlan(_))));

    let dup_id = parse_cli_probe_plan(
        r#"
[[step]]
id = "dup"
command_path = ["a"]
[[step]]
id = "dup"
command_path = ["b"]
"#,
        None,
    );
    assert!(matches!(dup_id, Err(CliProbeError::InvalidPlan(_))));
}

#[test]
fn plan_rejects_traversing_fixture_and_output_paths() {
    let scratch = ScratchDir::new("traversal");
    let escape_fixture = parse_cli_probe_plan(
        r#"
[[step]]
id = "s1"
command_path = ["s1"]
fixture_dir = "../outside"
"#,
        Some(scratch.path()),
    );
    assert!(matches!(
        escape_fixture,
        Err(CliProbeError::UnsafePath { .. })
    ));

    let escape_output = parse_cli_probe_plan(
        r#"
[[step]]
id = "s1"
command_path = ["s1"]
output_files = ["../secret.txt"]
"#,
        Some(scratch.path()),
    );
    assert!(matches!(
        escape_output,
        Err(CliProbeError::UnsafePath { .. })
    ));

    let abs_output = parse_cli_probe_plan(
        r#"
[[step]]
id = "s1"
command_path = ["s1"]
output_files = ["/etc/passwd"]
"#,
        Some(scratch.path()),
    );
    assert!(matches!(abs_output, Err(CliProbeError::UnsafePath { .. })));
}

#[test]
fn plan_loads_relative_fixture_and_blocks_escaping_fixture_symlink() {
    let scratch = ScratchDir::new("plan-load");
    let plan_dir = scratch.path().join("plan");
    let fixture_dir = plan_dir.join("fixtures");
    fs::create_dir_all(&fixture_dir).expect("create fixtures");
    fs::write(fixture_dir.join("input.txt"), "hello").expect("write input");

    let plan_file = plan_dir.join("probe.toml");
    fs::write(
        &plan_file,
        r#"
timeout_ms = 5000

[[step]]
id = "ok"
command_path = ["run"]
fixture_dir = "fixtures"
"#,
    )
    .expect("write plan");

    let loaded = load_cli_probe_plan(&plan_file).expect("load valid plan");
    assert_eq!(loaded.effective_timeout_ms(), 5_000);
    assert!(loaded.steps[0].should_compare_files());
    assert_eq!(
        loaded.steps[0].fixture_dir,
        Some(fs::canonicalize(&fixture_dir).expect("canon fixture"))
    );

    #[cfg(unix)]
    {
        let outside = scratch.path().join("outside");
        fs::create_dir_all(&outside).expect("create outside");
        std::os::unix::fs::symlink(&outside, plan_dir.join("link_out")).expect("symlink outside");
        let escaping_plan = parse_cli_probe_plan(
            r#"
[[step]]
id = "escape"
command_path = ["run"]
fixture_dir = "link_out"
"#,
            Some(&plan_dir),
        );
        assert!(matches!(
            escaping_plan,
            Err(CliProbeError::UnsafePath { .. })
        ));
    }
}

// ---------------------------------------------------------------------------
// Differential execution and comparison
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn exact_match_and_fixture_isolation() {
    let scratch = ScratchDir::new("exact-match");
    let fixture = scratch.path().join("fx");
    fs::create_dir_all(&fixture).expect("create fixture");
    fs::write(fixture.join("seed.txt"), "orig-seed").expect("write seed");

    let script = scratch.write_script(
        "cli.sh",
        r#"
printf 'arg=%s\n' "$1"
printf 'warn\n' >&2
echo "mutated" > seed.txt
echo "created" > out.txt
"#,
    );

    let plan = parse_cli_probe_plan(
        &format!(
            r#"
[[step]]
id = "run"
command_path = ["run"]
args = ["val1"]
fixture_dir = {:?}
expect_exit = 0
"#,
            fixture.display().to_string()
        ),
        Some(scratch.path()),
    )
    .expect("parse plan");

    let report =
        compare_cli_binaries(&script, &script, &plan, Some(&scratch.work_root())).expect("compare");
    assert!(report.all_passed);
    assert_eq!(report.passed_steps, 1);
    assert_eq!(report.failed_steps, 0);
    assert!(report.steps[0].file_diffs.is_empty());

    // Original fixture directory must remain untouched.
    assert_eq!(
        fs::read_to_string(fixture.join("seed.txt")).expect("read seed"),
        "orig-seed"
    );
    assert!(!fixture.join("out.txt").exists());
}

#[cfg(unix)]
#[test]
fn exit_code_and_expect_exit_drift_detected() {
    let scratch = ScratchDir::new("exit-drift");
    let orig = scratch.write_script("orig.sh", "exit 0");
    let port = scratch.write_script("port.sh", "exit 3");

    let plan = parse_cli_probe_plan(
        r#"
[[step]]
id = "exit-mismatch"
command_path = ["check"]

[[step]]
id = "expect-exit-fail"
command_path = ["strict"]
expect_exit = 2
"#,
        None,
    )
    .expect("parse plan");

    let report =
        compare_cli_binaries(&orig, &port, &plan, Some(&scratch.work_root())).expect("compare");
    assert!(!report.all_passed);
    assert_eq!(report.failed_steps, 2);
    assert!(!report.steps[0].exit_matched);
    assert_eq!(report.steps[0].orig_exit_code, Some(0));
    assert_eq!(report.steps[0].port_exit_code, Some(3));
    assert!(!report.steps[1].exit_matched);

    // Same exit code still fails when expect_exit does not match.
    let same_exit =
        compare_cli_binaries(&orig, &orig, &plan, Some(&scratch.work_root())).expect("compare");
    assert!(same_exit.steps[0].passed);
    assert!(!same_exit.steps[1].passed);
    assert!(!same_exit.steps[1].exit_matched);
}

#[cfg(unix)]
#[test]
fn stdout_exact_ignore_and_canonical_json_modes() {
    let scratch = ScratchDir::new("stdout-modes");
    let orig = scratch.write_script(
        "orig.sh",
        r#"
case "$1" in
  exact) printf 'hello world\n' ;;
  ignore) printf 'ts=100\n' ; printf 'err-a\n' >&2 ;;
  json-ok) printf '{"b":2,"a":{"z":true,"y":[1,2]}}\n' ;;
  json-val) printf '{"a":1,"b":2}\n' ;;
  json-bad) printf 'not-json\n' ;;
esac
"#,
    );
    let port = scratch.write_script(
        "port.sh",
        r#"
case "$1" in
  exact) printf 'hello world!\n' ;;
  ignore) printf 'ts=999\n' ; printf 'err-b\n' >&2 ;;
  json-ok) printf '{ "a": { "y": [1, 2], "z": true }, "b": 2 }\n' ;;
  json-val) printf '{"b":2,"a":99}\n' ;;
  json-bad) printf '{"a":1}\n' ;;
esac
"#,
    );

    let plan = parse_cli_probe_plan(
        r#"
[[step]]
id = "exact"
command_path = ["exact"]
args = ["exact"]
stdout_mode = "exact"

[[step]]
id = "ignore"
command_path = ["ignore"]
args = ["ignore"]
stdout_mode = "ignore"
stderr_mode = "ignore"

[[step]]
id = "json-ok"
command_path = ["json-ok"]
args = ["json-ok"]
stdout_mode = "canonical_json"

[[step]]
id = "json-val"
command_path = ["json-val"]
args = ["json-val"]
stdout_mode = "canonical_json"

[[step]]
id = "json-bad"
command_path = ["json-bad"]
args = ["json-bad"]
stdout_mode = "canonical_json"
"#,
        None,
    )
    .expect("parse plan");

    let report =
        compare_cli_binaries(&orig, &port, &plan, Some(&scratch.work_root())).expect("compare");
    assert!(!report.steps[0].passed);
    assert!(!report.steps[0].stdout.matched);

    assert!(report.steps[1].passed);
    assert!(report.steps[1].stdout.matched);
    assert!(report.steps[1].stderr.matched);

    assert!(report.steps[2].passed);
    assert!(report.steps[2].stdout.matched);

    assert!(!report.steps[3].passed);
    assert!(!report.steps[3].stdout.matched);
    assert!(
        report.steps[3]
            .stdout
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("canonical JSON differs"))
    );

    assert!(!report.steps[4].passed);
    assert!(!report.steps[4].stdout.matched);
    assert!(
        report.steps[4]
            .stdout
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("invalid JSON"))
    );
}

#[cfg(unix)]
#[test]
fn output_file_created_modified_deleted_and_sha256_diffs() {
    let scratch = ScratchDir::new("file-diffs");
    let fixture = scratch.path().join("fx");
    fs::create_dir_all(&fixture).expect("create fixture");
    fs::write(fixture.join("keep.txt"), "same").expect("write keep");
    fs::write(fixture.join("mod.txt"), "init").expect("write mod");
    fs::write(fixture.join("gone.txt"), "temp").expect("write gone");

    let orig = scratch.write_script(
        "orig.sh",
        r#"
printf 'orig-mod' > mod.txt
printf 'only-orig' > orig_only.txt
"#,
    );
    let port = scratch.write_script(
        "port.sh",
        r#"
printf 'port-mod' > mod.txt
rm gone.txt
printf 'only-port' > port_only.txt
"#,
    );

    let plan = parse_cli_probe_plan(
        &format!(
            r#"
[[step]]
id = "files"
command_path = ["gen"]
fixture_dir = {:?}
compare_files = true

[[step]]
id = "scoped-files"
command_path = ["gen-scoped"]
fixture_dir = {:?}
output_files = ["keep.txt"]
"#,
            fixture.display().to_string(),
            fixture.display().to_string()
        ),
        Some(scratch.path()),
    )
    .expect("parse plan");

    let report =
        compare_cli_binaries(&orig, &port, &plan, Some(&scratch.work_root())).expect("compare");
    let diffs = &report.steps[0].file_diffs;
    assert!(!report.steps[0].passed);
    assert_eq!(diffs.len(), 4);

    let find = |p: &str| diffs.iter().find(|d| d.path == p).expect("diff present");
    let gone = find("gone.txt");
    assert_eq!(gone.kind, FileDiffKind::Removed);
    assert_eq!(gone.orig_sha256, Some(sha256_hex(b"temp")));
    assert_eq!(gone.port_sha256, None);

    let modified = find("mod.txt");
    assert_eq!(modified.kind, FileDiffKind::Modified);
    assert_eq!(modified.orig_sha256, Some(sha256_hex(b"orig-mod")));
    assert_eq!(modified.port_sha256, Some(sha256_hex(b"port-mod")));

    let orig_only = find("orig_only.txt");
    assert_eq!(orig_only.kind, FileDiffKind::Removed);
    assert_eq!(orig_only.orig_sha256, Some(sha256_hex(b"only-orig")));

    let port_only = find("port_only.txt");
    assert_eq!(port_only.kind, FileDiffKind::Added);
    assert_eq!(port_only.port_sha256, Some(sha256_hex(b"only-port")));

    // Scoped comparison checks only keep.txt, which matched.
    assert!(report.steps[1].passed);
    assert!(report.steps[1].file_diffs.is_empty());
}

#[cfg(unix)]
#[test]
fn timeout_kills_slow_process_promptly() {
    let scratch = ScratchDir::new("timeout");
    let fast = scratch.write_script("fast.sh", "printf 'ok'");
    let slow = scratch.write_script("slow.sh", "sleep 5");

    let plan = parse_cli_probe_plan(
        r#"
timeout_ms = 120
[[step]]
id = "hang"
command_path = ["hang"]
"#,
        None,
    )
    .expect("parse plan");

    let start = Instant::now();
    let report =
        compare_cli_binaries(&fast, &slow, &plan, Some(&scratch.work_root())).expect("compare");
    let elapsed = start.elapsed();

    assert!(elapsed.as_millis() < 2_000, "timeout kill took {elapsed:?}");
    assert!(!report.all_passed);
    assert!(!report.steps[0].passed);
    assert!(!report.steps[0].orig_timed_out);
    assert!(report.steps[0].port_timed_out);

    let reconciled = reconcile_cli_evidence(&BTreeMap::new(), &report);
    assert_eq!(reconciled.mismatches.len(), 1);
    assert!(
        reconciled.mismatches[0]
            .kinds
            .contains(&CliMismatchKind::Timeout)
    );
}

#[cfg(unix)]
#[test]
fn stdin_large_payload_and_env_vars_passed_without_deadlock() {
    let scratch = ScratchDir::new("stdin-env");
    let script = scratch.write_script(
        "echo_env.sh",
        r#"
printf 'MODE=%s\n' "$MY_MODE"
cat
"#,
    );
    let large_input = "0123456789abcdef\n".repeat(8 * 1024); // ~136 KiB (> pipe buffer)

    let plan = parse_cli_probe_plan(
        &format!(
            r#"
timeout_ms = 5000
[[step]]
id = "pipe"
command_path = ["pipe"]
stdin = {large_input:?}
[step.env]
MY_MODE = "strict"
"#
        ),
        None,
    )
    .expect("parse plan");

    let work_root = scratch.work_root();
    let exec = run_cli_probe_step(&script, &plan.steps[0], 5_000, Some(&work_root)).expect("run");
    assert!(!exec.timed_out);
    assert_eq!(exec.exit_code, Some(0));
    let expected = format!("MODE=strict\n{large_input}");
    assert_eq!(exec.stdout, expected.as_bytes());
}

#[cfg(unix)]
#[test]
fn escaping_output_symlink_and_fixture_symlink_are_rejected() {
    let scratch = ScratchDir::new("symlink-escape");
    let outside = scratch.path().join("outside.txt");
    fs::write(&outside, "secret").expect("write outside");

    let creator = scratch.write_script(
        "mklink.sh",
        &format!("ln -s {} leak.txt", outside.display()),
    );
    let step = CliProbeStep {
        id: "leak".to_owned(),
        command_path: vec!["leak".to_owned()],
        args: Vec::new(),
        stdin: None,
        env: BTreeMap::new(),
        fixture_dir: None,
        stdout_mode: OutputCompareMode::Exact,
        stderr_mode: OutputCompareMode::Exact,
        compare_files: Some(true),
        output_files: Vec::new(),
        expect_exit: None,
    };
    let err = run_cli_probe_step(&creator, &step, 5_000, Some(&scratch.work_root()));
    assert!(matches!(err, Err(CliProbeError::UnsafePath { .. })));

    let fixture = scratch.path().join("bad_fx");
    fs::create_dir_all(&fixture).expect("create bad_fx");
    std::os::unix::fs::symlink(&outside, fixture.join("leak.txt")).expect("symlink");
    let fx_step = CliProbeStep {
        fixture_dir: Some(fixture),
        ..step
    };
    let err = run_cli_probe_step(&creator, &fx_step, 5_000, Some(&scratch.work_root()));
    assert!(matches!(err, Err(CliProbeError::UnsafePath { .. })));
}

// ---------------------------------------------------------------------------
// Monotone evidence reconciliation
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn monotone_evidence_upgrade_and_mismatch_no_upgrade() {
    let scratch = ScratchDir::new("reconcile");
    let orig = scratch.write_script(
        "orig.sh",
        r#"
case "$1" in
  ok) printf 'same' ;;
  drift) printf 'orig' ;;
  partial-ok) printf 'ok' ;;
  partial-bad) printf 'a' ;;
esac
"#,
    );
    let port_ok = scratch.write_script(
        "port_ok.sh",
        r#"
case "$1" in
  ok) printf 'same' ;;
  drift) printf 'orig' ;;
  partial-ok) printf 'ok' ;;
  partial-bad) printf 'a' ;;
esac
"#,
    );
    let port_drift = scratch.write_script(
        "port_drift.sh",
        r#"
case "$1" in
  ok) printf 'same' ;;
  drift) printf 'port' ;;
  partial-ok) printf 'ok' ;;
  partial-bad) printf 'b' ;;
esac
"#,
    );

    let plan = parse_cli_probe_plan(
        r#"
[[step]]
id = "s-ok"
command_path = ["build"]
args = ["ok"]

[[step]]
id = "s-drift"
command_path = ["deploy"]
args = ["drift"]

[[step]]
id = "s-p1"
command_path = ["partial"]
args = ["partial-ok"]

[[step]]
id = "s-p2"
command_path = ["partial"]
args = ["partial-bad"]
"#,
        None,
    )
    .expect("parse plan");

    let mut existing = BTreeMap::new();
    existing.insert(vec!["build".to_owned()], Evidence::Cited);
    existing.insert(vec!["deploy".to_owned()], Evidence::Observed(3));
    existing.insert(vec!["partial".to_owned()], Evidence::Static);
    existing.insert(vec!["untouched".to_owned()], Evidence::Cited);

    // Run 1: all pass -> cited->observed:1, observed:3->observed:4, static->observed:1
    let r1 =
        compare_cli_binaries(&orig, &port_ok, &plan, Some(&scratch.work_root())).expect("run 1");
    let rec1 = reconcile_cli_evidence(&existing, &r1);
    assert!(rec1.mismatches.is_empty());
    assert_eq!(rec1.confirmed_commands, 3);
    assert_eq!(rec1.mismatched_commands, 0);
    assert_eq!(
        rec1.evidence[&vec!["build".to_owned()]],
        Evidence::Observed(1)
    );
    assert_eq!(
        rec1.evidence[&vec!["deploy".to_owned()]],
        Evidence::Observed(4)
    );
    assert_eq!(
        rec1.evidence[&vec!["partial".to_owned()]],
        Evidence::Observed(1)
    );
    assert_eq!(
        rec1.evidence[&vec!["untouched".to_owned()]],
        Evidence::Cited
    );

    // Run 2: build passes -> observed:2; deploy fails -> stays observed:4 with requeue;
    // partial has 1 pass + 1 fail -> stays observed:1 with requeue only for s-p2.
    let r2 =
        compare_cli_binaries(&orig, &port_drift, &plan, Some(&scratch.work_root())).expect("run 2");
    let rec2 = reconcile_cli_evidence(&rec1.evidence, &r2);
    assert_eq!(rec2.confirmed_commands, 1);
    assert_eq!(rec2.mismatched_commands, 2);
    assert_eq!(
        rec2.evidence[&vec!["build".to_owned()]],
        Evidence::Observed(2)
    );
    assert_eq!(
        rec2.evidence[&vec!["deploy".to_owned()]],
        Evidence::Observed(4)
    );
    assert_eq!(
        rec2.evidence[&vec!["partial".to_owned()]],
        Evidence::Observed(1)
    );
    assert_eq!(
        rec2.evidence[&vec!["untouched".to_owned()]],
        Evidence::Cited
    );
    assert_eq!(rec2.mismatches.len(), 2);
    assert!(rec2.mismatches.iter().all(|m| m.requeue));
    assert!(rec2.mismatches.iter().any(|m| m.step_id == "s-drift"
        && m.previous_evidence == "observed:4"
        && m.next_evidence == "observed:4"
        && m.kinds == vec![CliMismatchKind::Stdout]));
    assert!(rec2.mismatches.iter().any(|m| m.step_id == "s-p2"
        && m.previous_evidence == "observed:1"
        && m.next_evidence == "observed:1"
        && m.kinds == vec![CliMismatchKind::Stdout]));

    // Ensure report and mismatch records serialize cleanly to JSON.
    let report_json = serde_json::to_string(&r2).expect("serialize report");
    assert!(report_json.contains("\"all_passed\":false"));
    let mismatch_json = serde_json::to_string(&rec2.mismatches).expect("serialize mismatches");
    assert!(mismatch_json.contains("\"requeue\":true"));
}

#[test]
fn evidence_label_round_trip() {
    for ev in [
        Evidence::Inferred,
        Evidence::Cited,
        Evidence::Static,
        Evidence::Observed(1),
        Evidence::Observed(42),
    ] {
        let label = evidence_label(ev);
        assert_eq!(parse_evidence_label(&label), Some(ev));
    }
    assert_eq!(parse_evidence_label("observed:0"), None);
    assert_eq!(parse_evidence_label("unknown"), None);
}

#[cfg(unix)]
#[test]
fn fixture_symlink_cycle_fails_with_unsafe_path() {
    let dir = ScratchDir::new("symlink-cycle");
    let fixture = dir.path().join("fixtures");
    fs::create_dir_all(&fixture).expect("create fixture dir");
    std::os::unix::fs::symlink(".", fixture.join("self")).expect("create self symlink");
    let script = dir.write_script("ok.sh", "#!/bin/sh\nexit 0\n");

    let step = CliProbeStep {
        id: "cycle".to_owned(),
        command_path: vec!["cycle".to_owned()],
        args: Vec::new(),
        stdin: None,
        env: BTreeMap::new(),
        fixture_dir: Some(fixture),
        stdout_mode: OutputCompareMode::Exact,
        stderr_mode: OutputCompareMode::Exact,
        compare_files: Some(true),
        output_files: Vec::new(),
        expect_exit: Some(0),
    };
    let err = run_cli_probe_step(&script, &step, 2_000, Some(&dir.work_root()))
        .expect_err("self-referencing symlink cycle must fail");
    assert!(
        matches!(err, CliProbeError::UnsafePath { .. }),
        "expected UnsafePath, got {err:?}"
    );
}
