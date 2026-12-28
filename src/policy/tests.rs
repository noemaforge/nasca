use super::*;

fn metrics() -> PolicyMetrics {
    PolicyMetrics {
        route_coverage: Rate::from_counts(9, 10),
        drop_rate: Rate::from_counts(1, 20),
        response_schema_coverage: Rate::from_counts(8, 10),
        type_mismatches: 1,
        semantic_findings: 2,
        unknown_completeness: 3,
        hygiene_requeues: 4,
        observed_evidence: 1,
        stale_citations: 1,
        unresolved_mounts: 2,
    }
}

fn baseline_from(metrics: PolicyMetrics) -> Baseline {
    Baseline::new("abc123", "2026-12-19T00:00:00Z", "0.1.1", metrics)
}

fn evaluate(policy: &PolicyConfig, current: &PolicyMetrics) -> PolicyReport {
    policy.evaluate(current, BaselineState::NotConfigured)
}

fn rules(report: &PolicyReport) -> Vec<&str> {
    report
        .violations
        .iter()
        .map(|violation| violation.rule.as_str())
        .collect()
}

// ---- config parsing -------------------------------------------------

#[test]
fn policy_defaults_are_empty() {
    let policy = PolicyConfig::from_toml_str("").expect("empty document");
    assert_eq!(policy, PolicyConfig::default());
    assert!(!policy.fail_on_stale);
    assert_eq!(policy.max_drop_rate_bps, None);
    assert_eq!(policy.baseline, None);
}

#[test]
fn policy_overrides_and_issue_example_parse() {
    let policy = PolicyConfig::from_toml_str(
        r#"
[policy]
fail_on_stale = true
fail_on_type_mismatch = true
fail_on_unresolved_mounts = true
max_drop_rate_bps = 100
min_route_coverage = 95
min_response_schema_coverage = 85
baseline = ".nasca/baseline.json"
"#,
    )
    .expect("parse issue example");
    assert!(policy.fail_on_stale);
    assert!(policy.fail_on_type_mismatch);
    assert!(policy.fail_on_unresolved_mounts);
    assert_eq!(policy.max_drop_rate_bps, Some(100));
    assert_eq!(policy.min_route_coverage, Some(95));
    assert_eq!(policy.min_response_schema_coverage, Some(85));
    assert_eq!(policy.baseline, Some(PathBuf::from(".nasca/baseline.json")));
    assert!(!policy.allow_regressions_vs_baseline);
}

#[test]
fn policy_extension_keys_and_drop_rate_alias_parse() {
    let policy = PolicyConfig::from_toml_str(
        r#"
[policy]
max_drop_rate_bp = 50
max_type_mismatches = 2
max_semantic_findings = 3
max_hygiene_requeues = 4
max_unknown_completeness = 5
require_probe_observed = true
allow_regressions_vs_baseline = true
"#,
    )
    .expect("parse extensions");
    assert_eq!(policy.max_drop_rate_bps, Some(50));
    assert_eq!(policy.max_type_mismatches, Some(2));
    assert_eq!(policy.max_semantic_findings, Some(3));
    assert_eq!(policy.max_hygiene_requeues, Some(4));
    assert_eq!(policy.max_unknown_completeness, Some(5));
    assert!(policy.require_probe_observed);
    assert!(policy.allow_regressions_vs_baseline);
}

#[test]
fn policy_rejects_unknown_keys() {
    let err =
        PolicyConfig::from_toml_str("[policy]\nmax_drop_rate = 1\n").expect_err("unknown key");
    assert!(matches!(err, PolicyError::Toml(_)), "{err}");
    assert!(err.to_string().contains("max_drop_rate"));
}

#[test]
fn policy_rejects_misspelled_section() {
    // A misspelled table must not silently disable the whole gate.
    let err = PolicyConfig::from_toml_str("[polcy]\nmin_route_coverage = 95\n")
        .expect_err("misspelled section");
    assert!(matches!(err, PolicyError::Toml(_)), "{err}");
    assert!(err.to_string().contains("polcy"), "{err}");
}

#[test]
fn policy_rejects_malformed_toml() {
    let err = PolicyConfig::from_toml_str("[policy\n").expect_err("malformed");
    assert!(matches!(err, PolicyError::Toml(_)), "{err}");
}

#[test]
fn policy_rejects_out_of_range_values() {
    for (text, field) in [
        ("[policy]\nmax_drop_rate_bps = 10001\n", "max_drop_rate_bps"),
        ("[policy]\nmin_route_coverage = 101\n", "min_route_coverage"),
        (
            "[policy]\nmin_response_schema_coverage = 101\n",
            "min_response_schema_coverage",
        ),
        ("[policy]\nbaseline = \"\"\n", "baseline"),
    ] {
        let err = PolicyConfig::from_toml_str(text).expect_err(field);
        assert!(matches!(err, PolicyError::Invalid { .. }), "{err}");
        assert!(err.to_string().contains(field), "{err}");
    }
}

#[test]
fn policy_missing_file_is_not_found_and_optional_loads_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let err = PolicyConfig::load(dir.path(), None).expect_err("missing");
    assert!(matches!(err, PolicyError::NotFound { .. }));
    assert_eq!(err.code(), "policy_io");
    let (policy, path) = PolicyConfig::load_optional(dir.path(), None).expect("optional");
    assert_eq!(policy, PolicyConfig::default());
    assert_eq!(path, dir.path().join(DEFAULT_POLICY_FILE));
    // An explicit path must exist: a typo is not silently ignored.
    let err = PolicyConfig::load_optional(dir.path(), Some(Path::new("typo.toml")))
        .expect_err("explicit missing path");
    assert!(matches!(err, PolicyError::NotFound { .. }));
}

#[test]
fn policy_show_round_trips_through_toml() {
    let policy = PolicyConfig {
        max_drop_rate_bps: Some(100),
        min_route_coverage: Some(95),
        baseline: Some(PathBuf::from("baseline.json")),
        ..PolicyConfig::default()
    };
    let rendered = policy.to_toml().expect("serialize");
    let reparsed = PolicyConfig::from_toml_str(&rendered).expect("parse back");
    assert_eq!(policy, reparsed);
}

// ---- per-rule pass/fail --------------------------------------------

#[test]
fn drop_rate_rule_passes_at_limit_and_fails_above() {
    let policy = PolicyConfig {
        max_drop_rate_bps: Some(500),
        ..PolicyConfig::default()
    };
    let mut current = metrics();
    current.drop_rate = Rate::from_counts(5, 100); // 500 bps
    assert!(evaluate(&policy, &current).passed);
    current.drop_rate = Rate::from_counts(6, 100); // 600 bps
    let report = evaluate(&policy, &current);
    assert!(!report.passed);
    assert_eq!(rules(&report), ["drop_rate"]);
    assert_eq!(report.violations[0].limit, serde_json::json!(500));
    assert_eq!(report.violations[0].actual, serde_json::json!(600));
    assert_eq!(report.violations[0].source, "policy");
}

#[test]
fn route_coverage_rule_converts_percent_and_fails_below() {
    let policy = PolicyConfig {
        min_route_coverage: Some(95),
        ..PolicyConfig::default()
    };
    let mut current = metrics();
    current.route_coverage = Rate::from_counts(95, 100);
    assert!(evaluate(&policy, &current).passed);
    current.route_coverage = Rate::from_counts(94, 100);
    let report = evaluate(&policy, &current);
    assert_eq!(rules(&report), ["route_coverage"]);
    assert_eq!(report.violations[0].limit, serde_json::json!(9500));
    assert_eq!(report.violations[0].actual, serde_json::json!(9400));
}

#[test]
fn response_schema_coverage_rule_fails_below() {
    let policy = PolicyConfig {
        min_response_schema_coverage: Some(85),
        ..PolicyConfig::default()
    };
    let mut current = metrics();
    current.response_schema_coverage = Rate::from_counts(84, 100);
    assert_eq!(
        rules(&evaluate(&policy, &current)),
        ["response_schema_coverage"]
    );
    current.response_schema_coverage = Rate::from_counts(85, 100);
    assert!(evaluate(&policy, &current).passed);
}

#[test]
fn boolean_rules_fail_on_any_occurrence() {
    let policy = PolicyConfig {
        fail_on_stale: true,
        fail_on_type_mismatch: true,
        fail_on_unresolved_mounts: true,
        ..PolicyConfig::default()
    };
    let mut current = metrics();
    current.stale_citations = 0;
    current.type_mismatches = 0;
    current.unresolved_mounts = 0;
    assert!(evaluate(&policy, &current).passed);
    current.stale_citations = 1;
    current.type_mismatches = 1;
    current.unresolved_mounts = 1;
    let report = evaluate(&policy, &current);
    assert_eq!(
        rules(&report),
        ["type_mismatches", "stale_citations", "unresolved_mounts"]
    );
}

#[test]
fn count_rules_fail_above_their_limits() {
    let policy = PolicyConfig {
        max_type_mismatches: Some(1),
        max_semantic_findings: Some(1),
        max_hygiene_requeues: Some(1),
        max_unknown_completeness: Some(1),
        ..PolicyConfig::default()
    };
    let mut current = metrics();
    current.type_mismatches = 1;
    current.semantic_findings = 1;
    current.hygiene_requeues = 1;
    current.unknown_completeness = 1;
    assert!(evaluate(&policy, &current).passed);
    current.type_mismatches = 2;
    current.semantic_findings = 2;
    current.hygiene_requeues = 2;
    current.unknown_completeness = 2;
    assert_eq!(
        rules(&evaluate(&policy, &current)),
        [
            "type_mismatches",
            "semantic_findings",
            "unknown_completeness",
            "hygiene_requeues",
        ]
    );
}

#[test]
fn fail_on_type_mismatch_wins_over_max_type_mismatches() {
    let policy = PolicyConfig {
        fail_on_type_mismatch: true,
        max_type_mismatches: Some(5),
        ..PolicyConfig::default()
    };
    let mut current = metrics();
    current.type_mismatches = 1;
    assert_eq!(rules(&evaluate(&policy, &current)), ["type_mismatches"]);
}

#[test]
fn probe_observed_rule_requires_at_least_one() {
    let policy = PolicyConfig {
        require_probe_observed: true,
        ..PolicyConfig::default()
    };
    let mut current = metrics();
    current.observed_evidence = 0;
    let report = evaluate(&policy, &current);
    assert_eq!(rules(&report), ["probe_observed"]);
    assert_eq!(report.violations[0].limit, serde_json::json!(1));
    current.observed_evidence = 1;
    assert!(evaluate(&policy, &current).passed);
}

// ---- baseline -------------------------------------------------------

#[test]
fn baseline_round_trips_through_json_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("nested/baseline.json");
    let baseline = baseline_from(metrics());
    baseline.write(&path).expect("write");
    let read = Baseline::read(&path).expect("read");
    assert_eq!(read, baseline);
    let text = fs::read_to_string(&path).expect("text");
    assert!(text.ends_with('\n'));
    assert!(text.contains("\"format_version\": 1"));
    assert!(text.contains("\"commit\": \"abc123\""));
}

#[test]
fn baseline_rejects_unknown_format_version() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("baseline.json");
    let mut baseline = baseline_from(metrics());
    baseline.format_version = 99;
    fs::write(&path, serde_json::to_string(&baseline).expect("json")).expect("write");
    let err = Baseline::read(&path).expect_err("version");
    assert!(matches!(
        err,
        PolicyError::UnsupportedBaselineVersion { found: 99, .. }
    ));
    assert_eq!(err.code(), "invalid_baseline");
}

#[test]
fn baseline_detects_drop_rate_regression_even_without_a_policy_limit() {
    let policy = PolicyConfig::default();
    let baseline = baseline_from(metrics());
    let mut current = metrics();
    current.drop_rate = Rate::from_counts(2, 20); // 1000 bps > baseline 500
    let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
    assert_eq!(rules(&report), ["drop_rate"]);
    assert_eq!(report.violations[0].source, "baseline");
    assert!(report.violations[0].message.contains("abc123"));
    assert_eq!(report.baseline, Some(baseline));
}

#[test]
fn baseline_detects_coverage_regression() {
    let policy = PolicyConfig::default();
    let baseline = baseline_from(metrics());
    let mut current = metrics();
    current.route_coverage = Rate::from_counts(8, 10);
    let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
    assert_eq!(rules(&report), ["route_coverage"]);
}

#[test]
fn baseline_detects_finding_increases() {
    let policy = PolicyConfig::default();
    let baseline = baseline_from(metrics());
    let mut current = metrics();
    current.type_mismatches = 5;
    current.semantic_findings = 5;
    let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
    assert_eq!(rules(&report), ["type_mismatches", "semantic_findings"]);
}

#[test]
fn baseline_improvements_never_fail() {
    let policy = PolicyConfig::default();
    let baseline = baseline_from(metrics());
    let mut current = metrics();
    current.route_coverage = Rate::from_counts(10, 10);
    current.drop_rate = Rate::from_counts(0, 20);
    current.type_mismatches = 0;
    assert!(
        policy
            .evaluate(&current, BaselineState::Loaded(&baseline))
            .passed
    );
}

#[test]
fn baseline_rejects_inconsistent_rate_basis_points() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("baseline.json");
    let mut baseline = baseline_from(metrics());
    baseline.metrics.drop_rate.basis_points = 9_999;
    fs::write(&path, serde_json::to_string(&baseline).expect("json")).expect("write");
    let err = Baseline::read(&path).expect_err("inconsistent rate");
    assert!(
        matches!(
            err,
            PolicyError::InvalidBaselineRate {
                field: "drop_rate",
                stored: 9_999,
                ..
            }
        ),
        "{err}"
    );
    assert_eq!(err.code(), "invalid_baseline");
}

#[test]
fn baseline_write_refuses_inconsistent_rate() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("baseline.json");
    let mut baseline = baseline_from(metrics());
    baseline.metrics.route_coverage.basis_points = 1;
    let err = baseline.write(&path).expect_err("refuse to write");
    assert!(matches!(err, PolicyError::InvalidBaselineRate { .. }));
    assert!(!path.exists());
}

#[test]
fn zero_denominator_baseline_rate_keeps_the_policy_limit() {
    let policy = PolicyConfig {
        min_route_coverage: Some(95),
        max_drop_rate_bps: Some(100),
        ..PolicyConfig::default()
    };
    // Unmeasured rates at baseline time: 0/0 is not a measurement.
    let mut unmeasured = metrics();
    unmeasured.route_coverage = Rate::from_counts(0, 0);
    unmeasured.drop_rate = Rate::from_counts(0, 0);
    let baseline = baseline_from(unmeasured);

    // At-least: the 95% floor is not disabled by a 0 bp unmeasured baseline.
    let mut current = metrics();
    current.route_coverage = Rate::from_counts(0, 1);
    current.drop_rate = Rate::from_counts(0, 10);
    let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
    assert_eq!(rules(&report), ["route_coverage"]);
    assert_eq!(report.violations[0].source, "policy");
    assert_eq!(report.violations[0].limit, serde_json::json!(9500));

    // At-most: the 100 bp ceiling is not pinned to zero.
    let mut current = metrics();
    current.route_coverage = Rate::from_counts(10, 10);
    current.drop_rate = Rate::from_counts(1, 100); // exactly 100 bps
    assert!(
        policy
            .evaluate(&current, BaselineState::Loaded(&baseline))
            .passed
    );

    // A measured baseline still wins over the policy limit.
    let mut measured = metrics();
    measured.route_coverage = Rate::from_counts(10, 10);
    let baseline = baseline_from(measured);
    let mut current = metrics();
    current.route_coverage = Rate::from_counts(9, 10);
    let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
    assert_eq!(rules(&report), ["route_coverage"]);
    assert_eq!(report.violations[0].source, "baseline");
}

#[test]
fn baseline_keeps_an_already_bad_metric_but_blocks_further_regression() {
    let policy = PolicyConfig {
        max_drop_rate_bps: Some(100),
        ..PolicyConfig::default()
    };
    let mut bad = metrics();
    bad.drop_rate = Rate::from_counts(5, 100); // 500 bps, already over policy
    let baseline = baseline_from(bad.clone());
    // Same bad value: no regression, policy limit is relaxed to the baseline.
    assert!(
        policy
            .evaluate(&bad, BaselineState::Loaded(&baseline))
            .passed
    );
    let mut worse = bad;
    worse.drop_rate = Rate::from_counts(6, 100);
    let report = policy.evaluate(&worse, BaselineState::Loaded(&baseline));
    assert_eq!(rules(&report), ["drop_rate"]);
    assert_eq!(report.violations[0].limit, serde_json::json!(500));
}

#[test]
fn allow_regressions_reports_the_baseline_without_failing() {
    let policy = PolicyConfig {
        allow_regressions_vs_baseline: true,
        ..PolicyConfig::default()
    };
    let baseline = baseline_from(metrics());
    let mut current = metrics();
    current.drop_rate = Rate::from_counts(9, 10);
    let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
    assert!(report.passed);
    assert_eq!(report.baseline, Some(baseline));
}

#[test]
fn missing_required_baseline_is_a_violation_unless_allowed() {
    let policy = PolicyConfig {
        baseline: Some(PathBuf::from(".nasca/baseline.json")),
        ..PolicyConfig::default()
    };
    let path = Path::new("/tmp/missing-baseline.json");
    let report = policy.evaluate(&metrics(), BaselineState::Missing { path });
    assert!(!report.passed);
    assert_eq!(rules(&report), ["baseline"]);
    assert_eq!(report.violations[0].source, "config");

    let allowed = PolicyConfig {
        allow_regressions_vs_baseline: true,
        ..policy
    };
    assert!(
        allowed
            .evaluate(&metrics(), BaselineState::Missing { path })
            .passed
    );
}

#[test]
fn baseline_location_defaults_to_workspace_file_and_honors_overrides() {
    let dir = tempfile::tempdir().expect("tempdir");
    let policy = PolicyConfig::default();
    let location = policy.baseline_location(dir.path(), None);
    assert_eq!(location.path, dir.path().join(DEFAULT_BASELINE_FILE));
    assert!(!location.required);
    let configured = PolicyConfig {
        baseline: Some(PathBuf::from("ci/baseline.json")),
        ..PolicyConfig::default()
    };
    let location = configured.baseline_location(dir.path(), None);
    assert_eq!(location.path, dir.path().join("ci/baseline.json"));
    assert!(location.required);
    let location = configured.baseline_location(dir.path(), Some(Path::new("/abs/base.json")));
    assert_eq!(location.path, PathBuf::from("/abs/base.json"));
    assert!(location.required);
}

// ---- report shape ---------------------------------------------------

#[test]
fn policy_report_json_shape_is_stable() {
    let policy = PolicyConfig {
        max_drop_rate_bps: Some(100),
        ..PolicyConfig::default()
    };
    let report = evaluate(&policy, &metrics());
    let value = serde_json::to_value(&report).expect("json");
    let object = value.as_object().expect("object");
    // serde_json's default map sorts keys, so the stable shape is checked
    // as a sorted set.
    assert_eq!(
        object.keys().collect::<Vec<_>>(),
        ["current", "passed", "violations"]
    );
    let violation = &value["violations"][0];
    assert_eq!(
        violation
            .as_object()
            .expect("violation")
            .keys()
            .collect::<Vec<_>>(),
        ["actual", "limit", "message", "rule", "source"]
    );
    assert_eq!(value["passed"], serde_json::json!(false));
    assert_eq!(value["current"]["drop_rate"]["basis_points"], 500);
}

#[test]
fn metrics_from_report_reuses_rate_from_counts() {
    let report = Report {
        schema_coverage: Default::default(),
        route_coverage: crate::app::RouteCoverage {
            total: 6,
            done: 3,
            pending: 2,
            claimed: 1,
            excluded: 0,
            unaccounted: 0,
            excluded_reasons: std::collections::BTreeMap::from([
                ("mounted_router_unresolved".to_owned(), 2usize),
                ("route_service".to_owned(), 1),
            ]),
        },
        drop_rate: crate::app::DropRate {
            dropped: 1,
            kept: 3,
            proposed: 4,
            rate: Rate::from_counts(1, 4),
            by_element_kind: Default::default(),
            by_drop_reason: Default::default(),
        },
        evidence_mix: crate::app::EvidenceMix {
            total: 4,
            static_count: 2,
            cited: 1,
            inferred: 0,
            observed: 1,
        },
        dependencies: Default::default(),
        hygiene: crate::app::HygieneStats {
            requeue_tasks: 5,
            pending: 2,
            claimed: 1,
            done: 2,
            excluded: 0,
            by_reason: Default::default(),
            hygiene_findings: 0,
            by_hygiene_finding: Default::default(),
        },
        type_mismatches: Default::default(),
        semantic_findings: Default::default(),
        completeness: crate::completeness::CompletenessReport::default(),
        probes: crate::app::ProbeStats {
            runs: 0,
            finished: 0,
            unfinished: 0,
            entries: Vec::new(),
        },
    };
    let metrics = PolicyMetrics::from_report(&report, 2);
    assert_eq!(metrics.route_coverage, Rate::from_counts(3, 6));
    assert_eq!(metrics.drop_rate, Rate::from_counts(1, 4));
    assert_eq!(metrics.observed_evidence, 1);
    assert_eq!(metrics.hygiene_requeues, 3);
    assert_eq!(metrics.stale_citations, 2);
    assert_eq!(metrics.unresolved_mounts, 2);
}
