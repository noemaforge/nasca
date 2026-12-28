use super::*;

#[test]
fn summary_counts_each_status() {
    let checks = vec![
        DoctorCheck::ok("a", "ok"),
        DoctorCheck::warn("b", "warn"),
        DoctorCheck::warn("c", "warn"),
        DoctorCheck::fail("d", "fail"),
    ];
    let report = finish(checks, None);
    assert_eq!(
        report.summary,
        DoctorSummary {
            ok: 1,
            warn: 2,
            fail: 1
        }
    );
    assert!(report.has_failures());
}

#[test]
fn status_serializes_as_lowercase() {
    assert_eq!(CheckStatus::Ok.as_str(), "ok");
    assert_eq!(CheckStatus::Warn.as_str(), "warn");
    assert_eq!(CheckStatus::Fail.as_str(), "fail");
    let json = serde_json::to_value(DoctorCheck::warn("x", "m")).expect("serialize");
    assert_eq!(json["status"], "warn");
    assert_eq!(json["id"], "x");
    assert_eq!(json["message"], "m");
    assert!(json.get("hint").is_none());
}

#[test]
fn nasca_paths_are_filtered_from_git_status() {
    assert!(status_line_touches_nasca("?? .nasca/state.db"));
    assert!(status_line_touches_nasca("?? .nasca/"));
    assert!(status_line_touches_nasca(" M .nasca/state.db"));
    assert!(!status_line_touches_nasca(" M src/lib.rs"));
    assert!(!status_line_touches_nasca("?? notes/.nasca.md"));
}

#[test]
fn short_commit_is_bounded() {
    let sha = "0123456789abcdef0123456789abcdef01234567";
    assert_eq!(short_commit(sha), "0123456789ab");
    assert_eq!(short_commit("abc"), "abc");
}

#[test]
fn unsupported_framework_markers_are_named() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("requirements.txt"), "flask==3.0\n").expect("write");
    fs::write(
        dir.path().join("go.mod"),
        "require github.com/gin-gonic/gin v1\n",
    )
    .expect("write");
    assert_eq!(
        unsupported_frameworks(dir.path()),
        vec!["Flask (Python)".to_owned(), "Gin (Go)".to_owned()]
    );
}

#[test]
fn supported_framework_manifests_are_not_flagged() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(
        dir.path().join("Cargo.toml"),
        "[dependencies]\naxum = \"0.8\"\n",
    )
    .expect("write");
    fs::write(
        dir.path().join("package.json"),
        "{\"dependencies\":{\"express\":\"4\"}}",
    )
    .expect("write");
    assert!(unsupported_frameworks(dir.path()).is_empty());
}

#[test]
fn task_counts_are_ordered_and_totaled() {
    let mut counts = BTreeMap::new();
    counts.insert("excluded".to_owned(), 1);
    counts.insert("pending".to_owned(), 3);
    counts.insert("claimed".to_owned(), 2);
    assert_eq!(
        format_task_counts(&counts),
        "tasks: total=6 pending=3 claimed=2 excluded=1"
    );
}

#[test]
fn output_check_compares_the_recorded_hash() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("openapi.yaml"), "spec").expect("write");
    let sha = crate::io::sha256::sha256_hex(b"spec");
    assert_eq!(
        output_check(dir.path(), "openapi.yaml", "spec.openapi", Some(&sha)).status,
        CheckStatus::Ok
    );
    assert_eq!(
        output_check(dir.path(), "openapi.yaml", "spec.openapi", Some("deadbeef")).status,
        CheckStatus::Warn
    );
    assert_eq!(
        output_check(dir.path(), "openapi.yaml", "spec.openapi", None).status,
        CheckStatus::Warn
    );
    assert_eq!(
        output_check(dir.path(), "missing.json", "spec.evidence", None).status,
        CheckStatus::Warn
    );
}
