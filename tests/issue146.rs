//! End-to-end tests for issue #146: `nasca lock`, and signed bundles.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use nasca::io::sha256::sha256_hex;
use nasca::signing::SecretKey;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

const COMMIT: &str = "1111111111111111111111111111111111111111";
const LATER: &str = "2222222222222222222222222222222222222222";

const SPEC: &str = "\
openapi: 3.1.0
info:
  title: Fixture
  version: 1.0.0
paths:
  /health:
    get:
      responses:
        '200':
          description: OK
";

fn evidence(commit: &str, time: &str) -> Value {
    let cited = json!({
        "evidence": "cited",
        "citation": {"file": "main.go", "start_line": 1, "end_line": 1},
    });
    let status = json!({
        "evidence": "cited",
        "citation": {"file": "main.go", "start_line": 1, "end_line": 1},
    });
    let description = json!({"evidence": "inferred"});
    json!({
        "openapi": "3.1.0",
        "format_version": "1.1",
        "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
        "provenance": {"commit": commit, "nasca_version": "0.7.0", "generated_at": time},
        "elements": {
            "/paths/GET ~1health": cited,
            "/paths/GET ~1health/responses/200": status,
            "/paths/GET ~1health/responses/200/description": description,
        },
    })
}

fn write_json(path: &Path, value: &Value) {
    fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

fn repo() -> TempDir {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("main.go"),
        "http.HandleFunc(\"GET /health\", ok)\n",
    )
    .unwrap();
    fs::write(dir.path().join("openapi.yaml"), SPEC).unwrap();
    write_json(
        &dir.path().join("evidence.json"),
        &evidence(COMMIT, "2026-01-01T00:00:00Z"),
    );
    dir
}

fn nasca(repo: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .current_dir(repo)
        .args(args)
        .output()
        .expect("run nasca")
}

fn ok(repo: &Path, args: &[&str]) -> String {
    let output = nasca(repo, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn report(repo: &Path, args: &[&str]) -> (i32, Value) {
    let output = nasca(repo, args);
    let value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|err| panic!("{args:?}: {err}: {output:?}"));
    (output.status.code().unwrap(), value)
}

fn verify(repo: &Path) -> (i32, Value) {
    let (code, value) = report(repo, &["--json", "verify", "--spec", "openapi.yaml"]);
    (code, value["lock"].clone())
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

// ---- nasca lock ----

#[test]
fn a_locked_contract_verifies_and_the_lock_is_reproducible() {
    let repo = repo();
    let root = repo.path();
    let (code, lock) = verify(root);
    assert_eq!(
        (code, lock),
        (0, Value::Null),
        "no lockfile, nothing reported"
    );

    ok(root, &["lock"]);
    let first = fs::read(root.join("nasca.lock")).unwrap();
    let lock = read(&root.join("nasca.lock"));
    assert_eq!(lock["format_version"], "1.0");
    assert_eq!(lock["spec"]["path"], "openapi.yaml");
    assert_eq!(lock["spec"]["sha256"], sha256_hex(SPEC.as_bytes()));
    assert_eq!(lock["fingerprint_version"], 1);
    assert_eq!(lock["commit"], COMMIT);

    let (code, lock) = verify(root);
    assert_eq!((code, &lock["status"]), (0, &json!("matched")));
    ok(root, &["lock"]);
    assert_eq!(fs::read(root.join("nasca.lock")).unwrap(), first);
    let left: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().contains("tmp"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn assembling_an_unchanged_contract_again_is_not_drift() {
    let repo = repo();
    let root = repo.path();
    ok(root, &["lock"]);
    let again = evidence(LATER, "2026-02-02T00:00:00Z");
    fs::write(root.join("evidence.json"), again.to_string()).unwrap();
    let (code, lock) = verify(root);
    assert_eq!((code, &lock["status"]), (0, &json!("matched")));
}

#[test]
fn each_drift_has_its_exit_code_and_every_drift_is_reported() {
    let repo = repo();
    let root = repo.path();
    ok(root, &["lock"]);
    let items = |lock: &Value| -> Vec<String> {
        lock["drifts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|drift| drift["item"].as_str().unwrap().to_owned())
            .collect()
    };

    fs::write(root.join("openapi.yaml"), format!("{SPEC}\n")).unwrap();
    let (code, lock) = verify(root);
    assert_eq!((code, items(&lock)), (3, vec!["spec".to_owned()]));

    let mut edited = evidence(COMMIT, "2026-01-01T00:00:00Z");
    edited["elements"]["/paths/GET ~1health"]["citation"]["end_line"] = json!(2);
    write_json(&root.join("evidence.json"), &edited);
    let (code, lock) = verify(root);
    assert_eq!(code, 4);
    assert_eq!(items(&lock), ["evidence", "spec"]);

    let mut pinned = read(&root.join("nasca.lock"));
    pinned["fingerprint_version"] = json!(99);
    write_json(&root.join("nasca.lock"), &pinned);
    let (code, lock) = verify(root);
    assert_eq!(code, 5);
    assert_eq!(items(&lock), ["fingerprintVersion", "evidence", "spec"]);

    let human = nasca(root, &["verify", "--spec", "openapi.yaml"]);
    let text = String::from_utf8(human.stdout).unwrap();
    assert!(text.contains("lock: drifted"), "{text}");
    assert!(text.contains("run `nasca lock`"), "{text}");

    ok(root, &["lock"]);
    assert_eq!(verify(root).0, 0, "a deliberate change is locked again");
}

#[test]
fn a_missing_or_ambiguous_sidecar_is_drift() {
    let repo = repo();
    let root = repo.path();
    ok(root, &["lock"]);
    let text = fs::read_to_string(root.join("evidence.json")).unwrap();
    let repeated = text.replacen('{', "{\"elements\": {},", 1);
    fs::write(root.join("evidence.json"), repeated).unwrap();
    let (code, lock) = verify(root);
    assert_eq!(code, 4);
    assert_eq!(lock["drifts"][0]["actual"], Value::Null);
    let problem = lock["drifts"][0]["problem"].as_str().unwrap();
    assert!(problem.contains("repeated key"), "{problem}");

    // The command itself fails here; it still names the drift.
    fs::remove_file(root.join("evidence.json")).unwrap();
    let output = nasca(root, &["verify", "--spec", "openapi.yaml"]);
    assert_eq!(output.status.code(), Some(4), "the drift keeps its code");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("lock: drifted"), "{text}");
}

#[test]
fn locked_needs_a_lockfile_and_a_broken_one_always_fails() {
    let repo = repo();
    let root = repo.path();
    let args = ["--json", "verify", "--spec", "openapi.yaml", "--locked"];
    let (code, value) = report(root, &args);
    assert_eq!((code, &value["lock"]["status"]), (1, &json!("missingLock")));

    ok(root, &["lock"]);
    assert_eq!(report(root, &args).0, 0);
    let good = read(&root.join("nasca.lock"));
    let edit = |change: &dyn Fn(&mut Value)| {
        let mut lock = good.clone();
        change(&mut lock);
        lock.to_string()
    };
    let broken = [
        String::new(),
        "{}".to_owned(),
        edit(&|lock| lock["format_version"] = json!("2.0")),
        edit(&|lock| lock["note"] = json!("x")),
        edit(&|lock| lock["spec"]["path"] = json!("../openapi.yaml")),
        edit(&|lock| lock["spec"]["path"] = json!("/etc/hosts")),
        good.to_string().replacen('{', "{\"commit\":null,", 1),
    ];
    for text in broken {
        fs::write(root.join("nasca.lock"), &text).unwrap();
        let (code, lock) = verify(root);
        assert_eq!(
            (code, &lock["status"]),
            (1, &json!("invalidLock")),
            "{text}"
        );
        assert!(lock["problem"].is_string(), "{text}");
    }
}

#[test]
fn lock_refuses_what_it_cannot_pin() {
    let repo = repo();
    let root = repo.path();
    let outside = tempdir().unwrap();
    fs::write(outside.path().join("openapi.yaml"), SPEC).unwrap();
    write_json(
        &outside.path().join("evidence.json"),
        &evidence(COMMIT, "2026-01-01T00:00:00Z"),
    );
    let spec = outside.path().join("openapi.yaml");
    let output = nasca(root, &["lock", "--spec", spec.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("outside the repository"));

    write_json(&root.join("evidence.json"), &json!({"elements": {}}));
    let output = nasca(root, &["lock"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("not a valid sidecar"));

    fs::remove_file(root.join("evidence.json")).unwrap();
    assert_eq!(nasca(root, &["lock"]).status.code(), Some(1));
    assert!(!root.join("nasca.lock").exists());

    fs::create_dir(root.join("api")).unwrap();
    fs::rename(root.join("openapi.yaml"), root.join("api/v1.yaml")).unwrap();
    write_json(
        &root.join("api/evidence.json"),
        &evidence(COMMIT, "2026-01-01T00:00:00Z"),
    );
    ok(root, &["lock", "--spec", "api/v1.yaml"]);
    assert_eq!(
        read(&root.join("nasca.lock"))["evidence"]["path"],
        "api/evidence.json"
    );
}

#[test]
fn workspace_verify_and_check_enforce_the_lock() {
    let repo = repo();
    let root = repo.path();
    ok(root, &["init"]);
    ok(root, &["lock"]);
    let (code, value) = report(root, &["--json", "verify"]);
    assert_eq!((code, &value["lock"]["status"]), (0, &json!("matched")));

    fs::remove_file(root.join("openapi.yaml")).unwrap();
    let (code, value) = report(root, &["--json", "verify"]);
    assert_eq!(code, 3);
    assert!(value["checked_elements"].is_number(), "{value}");
    // SARIF on stdout stays SARIF; the lock report moves to stderr.
    let output = nasca(root, &["verify", "--sarif"]);
    assert_eq!(output.status.code(), Some(3));
    assert!(serde_json::from_slice::<Value>(&output.stdout).unwrap()["runs"].is_array());
    assert!(String::from_utf8_lossy(&output.stderr).contains("lock: drifted"));

    // `check` may assemble the missing contract; the lock is compared first.
    let output = nasca(root, &["check", "--vimanam", "/nonexistent/vimanam"]);
    assert_eq!(output.status.code(), Some(3));
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("lock: drifted"), "{text}");
}

#[test]
fn locked_and_policy_reports_carry_the_lock() {
    let repo = repo();
    let root = repo.path();
    ok(root, &["init"]);
    let output = nasca(
        root,
        &["check", "--locked", "--vimanam", "/nonexistent/vimanam"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("lock: missingLock"));

    fs::write(root.join("policy.toml"), "[policy]\nfail_on_stale = true\n").unwrap();
    ok(root, &["lock"]);
    let args = ["--json", "verify", "--policy", "policy.toml"];
    let output = nasca(root, &args);
    let value: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|err| panic!("{err}: {output:?}"));
    assert_eq!(value["lock"]["status"], "matched");
}

#[cfg(unix)]
#[test]
fn a_link_is_followed_again() {
    use std::os::unix::fs::symlink;
    let repo = repo();
    let root = repo.path();
    fs::create_dir(root.join("versions")).unwrap();
    fs::rename(root.join("openapi.yaml"), root.join("versions/v1.yaml")).unwrap();
    fs::write(root.join("versions/v2.yaml"), SPEC.replace("OK", "Fine")).unwrap();
    symlink("versions/v1.yaml", root.join("openapi.yaml")).unwrap();
    ok(root, &["lock"]);
    assert_eq!(
        read(&root.join("nasca.lock"))["spec"]["path"],
        "openapi.yaml"
    );
    assert_eq!(verify(root).0, 0);
    fs::remove_file(root.join("openapi.yaml")).unwrap();
    symlink("versions/v2.yaml", root.join("openapi.yaml")).unwrap();
    assert_eq!(verify(root).0, 3);

    // The same through a linked directory, and from another directory.
    symlink("versions", root.join("current")).unwrap();
    fs::copy(
        root.join("evidence.json"),
        root.join("versions/evidence.json"),
    )
    .unwrap();
    let away = tempdir().unwrap();
    let (repo_arg, spec) = (root.to_str().unwrap(), root.join("current/v1.yaml"));
    ok(
        away.path(),
        &["--repo", repo_arg, "lock", "--spec", spec.to_str().unwrap()],
    );
    assert_eq!(
        read(&root.join("nasca.lock"))["spec"]["path"],
        "current/v1.yaml"
    );

    // A lockfile that is a dangling link is broken, not absent.
    fs::remove_file(root.join("nasca.lock")).unwrap();
    symlink("nowhere", root.join("nasca.lock")).unwrap();
    assert_eq!(verify(root).1["status"], "invalidLock");
}

// ---- signed bundles ----

/// Two signers, and a file that trusts both.
struct Keys {
    dir: TempDir,
    old: String,
    new: String,
}

impl Keys {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let entry = |name: &str| {
            let (_, value) = report(dir.path(), &["--json", "keygen", "--out", name]);
            (
                value["key_id"].as_str().unwrap().to_owned(),
                format!(
                    "[[key]]\npublic_key = \"{}\"\ncomment = \"{name}\"\n",
                    value["public_key"].as_str().unwrap()
                ),
            )
        };
        let (old, old_entry) = entry("old.key");
        let (new, new_entry) = entry("new.key");
        fs::write(dir.path().join("old.toml"), &old_entry).unwrap();
        fs::write(dir.path().join("new.toml"), &new_entry).unwrap();
        fs::write(
            dir.path().join("both.toml"),
            format!("{old_entry}\n{new_entry}"),
        )
        .unwrap();
        Self { dir, old, new }
    }

    fn path(&self, name: &str) -> String {
        self.dir.path().join(name).to_str().unwrap().to_owned()
    }

    fn verify(&self, repo: &Path, bundle: &str, trusted: &str) -> (i32, Value) {
        let trusted = self.path(trusted);
        report(
            repo,
            &[
                "--json",
                "verify",
                "--bundle",
                bundle,
                "--trusted-keys",
                &trusted,
            ],
        )
    }
}

fn export(repo: &Path, out: &str, key: Option<&str>) {
    let mut args = vec!["export", "--spec", "openapi.yaml", "--out", out];
    if let Some(key) = key {
        args.extend(["--sign-key", key]);
    }
    ok(repo, &args);
}

#[test]
fn a_signed_bundle_is_accepted_and_reproducible() {
    let (repo, keys) = (repo(), Keys::new());
    let root = repo.path();
    let key = keys.path("new.key");
    export(root, "a", Some(&key));
    export(root, "b", Some(&key));
    assert_eq!(
        fs::read(root.join("a/manifest.json")).unwrap(),
        fs::read(root.join("b/manifest.json")).unwrap()
    );
    let (code, value) = keys.verify(root, "a", "new.toml");
    assert_eq!((code, &value["verdict"]), (0, &json!("accepted")));
    assert_eq!(value["key_id"], keys.new);
    assert_eq!(value["commit"], COMMIT);
    assert_eq!(value["kind"], "contract");

    // By default the keys come from the consuming repository.
    let args = ["verify", "--bundle", "a"];
    assert_eq!(nasca(root, &args).status.code(), Some(1));
    fs::copy(keys.path("new.toml"), root.join("nasca-keys.toml")).unwrap();
    assert!(ok(root, &args).starts_with("bundle: contract\naccepted: signed by ed25519:"));

    let schema: Value =
        serde_json::from_str(include_str!("../schemas/bundle-v1.schema.json")).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&read(&root.join("a/manifest.json"))));
}

/// The signed bytes, byte for byte: a change here breaks every signature made
/// before it.
#[test]
fn canonical_manifest_bytes_are_fixed() {
    let (repo, dir) = (repo(), tempdir().unwrap());
    let root = repo.path();
    let key = dir.path().join("fixed.key");
    fs::write(&key, format!("{}\n", "07".repeat(32))).unwrap();
    export(root, "out", Some(key.to_str().unwrap()));
    let digest = |name: &str| sha256_hex(&fs::read(root.join("out").join(name)).unwrap());
    let unsigned = format!(
        r#"{{
  "$schema": "https://vimanam.dev/nasca/schemas/bundle-v1.schema.json",
  "format_version": "1.0",
  "nasca_version": "{version}",
  "repo": null,
  "commit": "{COMMIT}",
  "generated_at": "2026-01-01T00:00:00Z",
  "spec_sha256": "{spec}",
  "evidence_sha256": "{evidence}",
  "files": {{
    "README.md": "{readme}",
    "evidence.json": "{evidence}",
    "openapi.yaml": "{spec}",
    "operations.json": "{operations}",
    "source-map.json": "{map}"
  }}
}}
"#,
        version = env!("CARGO_PKG_VERSION"),
        spec = digest("openapi.yaml"),
        evidence = digest("evidence.json"),
        readme = digest("README.md"),
        operations = digest("operations.json"),
        map = digest("source-map.json"),
    );
    let signature = read(&root.join("out/manifest.json"))["signature"].clone();
    let value = signature["value"].as_str().unwrap();
    let id = signature["key_id"].as_str().unwrap();
    // RFC 8032 key derivation: the public key of this seed is fixed.
    assert_eq!(
        SecretKey::read(&key).unwrap().public_key(),
        "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c"
    );
    let body = unsigned.strip_suffix("\n}\n").unwrap();
    let expected = format!(
        "{body},\n  \"signature\": {{\n    \"algorithm\": \"ed25519\",\n    \"key_id\": \"{id}\",\n    \"value\": \"{value}\"\n  }}\n}}\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("out/manifest.json")).unwrap(),
        expected
    );
    // An independent check that exactly the unsigned text was signed.
    let bytes: Vec<u8> = (0..64)
        .map(|index| u8::from_str_radix(&value[2 * index..2 * index + 2], 16).unwrap())
        .collect();
    let public = ed25519_dalek::SigningKey::from_bytes(&[7; 32]).verifying_key();
    public
        .verify_strict(
            unsigned.as_bytes(),
            &ed25519_dalek::Signature::from_slice(&bytes).unwrap(),
        )
        .expect("the signature covers the unsigned manifest");

    export(root, "plain", None);
    assert_eq!(
        fs::read_to_string(root.join("plain/manifest.json")).unwrap(),
        unsigned
    );
}

#[test]
fn any_changed_added_or_removed_file_is_refused_by_name() {
    let (repo, keys) = (repo(), Keys::new());
    let root = repo.path();
    export(root, "out", Some(&keys.path("new.key")));
    let out = root.join("out");
    for name in [
        "README.md",
        "evidence.json",
        "openapi.yaml",
        "operations.json",
        "source-map.json",
    ] {
        let path = out.join(name);
        let good = fs::read(&path).unwrap();
        let mut bad = good.clone();
        bad[10] ^= 1;
        fs::write(&path, bad).unwrap();
        let (code, value) = keys.verify(root, "out", "new.toml");
        assert_eq!((code, &value["verdict"]), (1, &json!("contents")));
        assert_eq!(value["mismatched"], json!([name]));
        assert_eq!(value["key_id"], keys.new);
        let trusted = keys.path("new.toml");
        let human = nasca(
            root,
            &["verify", "--bundle", "out", "--trusted-keys", &trusted],
        );
        let text = String::from_utf8(human.stdout).unwrap();
        assert!(text.contains(&keys.new) && text.contains(name), "{text}");

        fs::remove_file(&path).unwrap();
        assert_eq!(
            keys.verify(root, "out", "new.toml").1["mismatched"],
            json!([name])
        );
        fs::write(&path, good).unwrap();
    }
    // A nested manifest.json is a file like any other.
    fs::create_dir(out.join("sub")).unwrap();
    fs::write(out.join("sub/manifest.json"), "{}").unwrap();
    let (code, value) = keys.verify(root, "out", "new.toml");
    assert_eq!((code, &value["extra"]), (1, &json!(["sub/manifest.json"])));
}

#[test]
fn an_edited_manifest_is_refused() {
    let (repo, keys) = (repo(), Keys::new());
    let root = repo.path();
    export(root, "out", Some(&keys.path("new.key")));
    let path = root.join("out/manifest.json");
    let good = fs::read_to_string(&path).unwrap();

    // Edit a file and its digest: the signature no longer covers the manifest.
    let spec = root.join("out/openapi.yaml");
    let changed = SPEC.replace("/health", "/admin");
    fs::write(&spec, &changed).unwrap();
    let digest = |text: &str| sha256_hex(text.as_bytes());
    fs::write(&path, good.replace(&digest(SPEC), &digest(&changed))).unwrap();
    let (code, value) = keys.verify(root, "out", "new.toml");
    assert_eq!((code, &value["verdict"]), (1, &json!("badSignature")));
    assert_eq!(value["key_id"], keys.new);
    assert_eq!(
        value["commit"],
        Value::Null,
        "nothing unauthenticated is repeated"
    );
    fs::write(&spec, SPEC).unwrap();

    // Another spelling of the same JSON, an unknown member, a repeated one.
    for text in [
        good.replacen("  ", " ", 1),
        good.replacen('{', "{\n  \"note\": \"x\",", 1),
        good.replacen('{', "{\n  \"repo\": \"x\",", 1),
        good.trim_end().to_owned(),
    ] {
        assert_ne!(text, good);
        fs::write(&path, text).unwrap();
        let trusted = keys.path("new.toml");
        let output = nasca(
            root,
            &["verify", "--bundle", "out", "--trusted-keys", &trusted],
        );
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
    }

    // Without its signature the manifest is well formed, and not trusted.
    fs::remove_dir_all(root.join("out")).unwrap();
    export(root, "out", None);
    let (code, value) = keys.verify(root, "out", "new.toml");
    assert_eq!((code, &value["verdict"]), (1, &json!("unsigned")));
}

/// Sign what a hostile signer would write, with the canonical bytes.
fn resign(repo: &Path, bundle: &str, key: &str, edit: impl Fn(&mut nasca::export::BundleManifest)) {
    let path = repo.join(bundle).join("manifest.json");
    let mut manifest: nasca::export::BundleManifest =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest.signature = None;
    nasca::signing::sign(&mut manifest, &SecretKey::read(Path::new(key)).unwrap());
    edit(&mut manifest);
    fs::write(&path, nasca::signing::manifest_json(&manifest)).unwrap();
}

#[test]
fn a_bundle_cannot_bring_its_own_keys() {
    let (repo, keys) = (repo(), Keys::new());
    let root = repo.path();
    export(root, "out", Some(&keys.path("old.key")));
    let own = root.join("out/nasca-keys.toml");
    fs::copy(keys.path("old.toml"), &own).unwrap();
    let path = root.join("out/manifest.json");
    let mut manifest: nasca::export::BundleManifest =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest.files.insert(
        "nasca-keys.toml".to_owned(),
        sha256_hex(&fs::read(&own).unwrap()),
    );
    fs::write(&path, nasca::signing::manifest_json(&manifest)).unwrap();
    resign(root, "out", &keys.path("old.key"), |_| {});

    let out = root.join("out");
    for (dir, args) in [
        (&*out, vec!["verify", "--bundle", "."]),
        (root, vec!["--repo", "out", "verify", "--bundle", "out"]),
        (
            root,
            vec![
                "verify",
                "--bundle",
                "out",
                "--trusted-keys",
                "out/nasca-keys.toml",
            ],
        ),
    ] {
        let output = nasca(dir, &args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("inside the bundle"));
    }
    assert_eq!(
        keys.verify(root, "out", "new.toml").1["verdict"],
        "unknownKey"
    );
    assert_eq!(
        keys.verify(root, "out", "old.toml").0,
        0,
        "it is otherwise genuine"
    );
}

#[test]
fn an_untrusted_manifest_cannot_forge_output() {
    let (repo, keys) = (repo(), Keys::new());
    let root = repo.path();
    let trusted = keys.path("new.toml");
    let args = ["verify", "--bundle", "out", "--trusted-keys", &trusted];
    export(root, "out", None);
    let hostile = "x\naccepted: signed by ed25519:0000000000000000\u{1b}[2K\r";
    resign(root, "out", &keys.path("old.key"), |manifest| {
        manifest.signature.as_mut().unwrap().key_id = hostile.to_owned();
    });
    let output = nasca(root, &args);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let text = String::from_utf8(output.stderr).unwrap();
    assert_eq!(text.lines().count(), 1, "{text:?}");
    assert!(!text.contains('\u{1b}'), "{text:?}");

    // Another algorithm name, and another spelling of the signature.
    resign(root, "out", &keys.path("new.key"), |manifest| {
        manifest.signature.as_mut().unwrap().algorithm = "none".to_owned();
    });
    assert_eq!(
        keys.verify(root, "out", "new.toml").1["verdict"],
        "badSignature"
    );
    resign(root, "out", &keys.path("new.key"), |manifest| {
        let value = &mut manifest.signature.as_mut().unwrap().value;
        *value = value.to_uppercase();
    });
    assert_eq!(
        keys.verify(root, "out", "new.toml").1["verdict"],
        "badSignature"
    );
}

#[test]
fn keys_rotate() {
    let (repo, keys) = (repo(), Keys::new());
    let root = repo.path();
    export(root, "old", Some(&keys.path("old.key")));
    export(root, "new", Some(&keys.path("new.key")));
    for bundle in ["old", "new"] {
        assert_eq!(keys.verify(root, bundle, "both.toml").0, 0);
    }
    let (code, value) = keys.verify(root, "old", "new.toml");
    assert_eq!((code, &value["verdict"]), (1, &json!("unknownKey")));
    assert_eq!(value["key_id"], keys.old);

    // A trusted id over another key's signature.
    let path = root.join("old/manifest.json");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replace(&keys.old, &keys.new)).unwrap();
    let (code, value) = keys.verify(root, "old", "both.toml");
    assert_eq!((code, &value["verdict"]), (1, &json!("badSignature")));
}

#[test]
fn bad_key_files_are_errors() {
    let (repo, keys) = (repo(), Keys::new());
    let root = repo.path();
    export(root, "out", Some(&keys.path("new.key")));
    let entry = fs::read_to_string(keys.path("new.toml")).unwrap();
    let weak = format!("[[key]]\npublic_key = \"01{}\"\n", "00".repeat(31));
    for text in [
        String::new(),
        format!("{entry}{entry}"),
        entry.replace("[[key]]", "[[key]]\nid = \"mine\""),
        "[[key]]\npublic_key = \"abcd\"\n".to_owned(),
        weak,
    ] {
        fs::write(keys.path("bad.toml"), &text).unwrap();
        let trusted = keys.path("bad.toml");
        let output = nasca(
            root,
            &["verify", "--bundle", "out", "--trusted-keys", &trusted],
        );
        assert_eq!(output.status.code(), Some(1), "{text}");
        assert!(output.stdout.is_empty(), "{text}");
    }

    // A secret key is never replaced, and only its owner can read it.
    let before = fs::read(keys.path("new.key")).unwrap();
    let output = nasca(keys.dir.path(), &["keygen", "--out", "new.key"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(fs::read(keys.path("new.key")).unwrap(), before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(keys.path("new.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[cfg(unix)]
fn args_for(trusted: &str) -> [&str; 5] {
    ["verify", "--bundle", "out", "--trusted-keys", trusted]
}

#[cfg(unix)]
#[test]
fn a_link_in_a_bundle_is_refused() {
    let (repo, keys) = (repo(), Keys::new());
    let root = repo.path();
    export(root, "out", Some(&keys.path("new.key")));
    let spec = root.join("out/openapi.yaml");
    fs::remove_file(&spec).unwrap();
    std::os::unix::fs::symlink(root.join("openapi.yaml"), &spec).unwrap();
    let trusted = keys.path("new.toml");
    let output = nasca(
        root,
        &["verify", "--bundle", "out", "--trusted-keys", &trusted],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("not a regular file"));

    fs::remove_file(&spec).unwrap();
    fs::write(&spec, SPEC).unwrap();
    assert_eq!(keys.verify(root, "out", "new.toml").0, 0);
    let manifest = root.join("out/manifest.json");
    fs::rename(&manifest, root.join("kept.json")).unwrap();
    std::os::unix::fs::symlink(root.join("kept.json"), &manifest).unwrap();
    assert_eq!(nasca(root, &args_for(&trusted)).status.code(), Some(1));
}
