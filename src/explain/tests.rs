use super::*;

#[test]
fn pointer_prefix_matching_respects_token_boundaries() {
    assert!(pointer_matches("/paths/GET ~1a", "/paths/GET ~1a"));
    assert!(pointer_matches(
        "/paths/GET ~1a/responses/200",
        "/paths/GET ~1a"
    ));
    assert!(!pointer_matches("/paths/GET ~1ab", "/paths/GET ~1a"));
    assert!(!pointer_matches(
        "/paths/GET ~1a",
        "/paths/GET ~1a/responses"
    ));
}

#[test]
fn a_probe_run_is_found_by_the_path_of_its_steps() {
    let found = |template: &str, ambiguous: serde_json::Value, path: &str| {
        let step = serde_json::json!({
            "name": "one", "method": "GET", "path_template": template, "status": 200,
            "status_matched": true, "expected_status": [200], "unauthenticated_status": null,
            "saved_variables": [], "response_json_present": true,
            "response_content_type": null, "error": null,
        });
        let summary = serde_json::json!({
            "base_url": "http://127.0.0.1", "auth_configured": false, "steps": [step],
            "all_statuses_matched": true, "has_errors": false, "ambiguous_steps": ambiguous,
        });
        let run = ProbeRun {
            id: Some(1),
            base_url: String::new(),
            started_at: String::new(),
            finished_at: None,
            summary_json: Some(summary.to_string()),
        };
        !matching_probe_runs(&[run], &[("GET".to_owned(), path.to_owned())]).is_empty()
    };
    let none = serde_json::Value::Null;
    for path in ["/x/{id}", "/x/:id", "/x/{id:[0-9]+}"] {
        assert!(found("/x/{{v}}", none.clone(), path), "{path}");
        assert!(found("/x/{{v}}?a=/", none.clone(), path), "{path}");
        assert!(!found("/x/{{v}}/", none.clone(), path), "{path}");
        assert!(!found("/y/{{v}}", none.clone(), path), "{path}");
        assert!(
            !found("/x/{{v}}", serde_json::json!(["one"]), path),
            "{path}"
        );
    }
}

#[test]
fn route_key_parsing_requires_method_and_absolute_path() {
    assert_eq!(
        split_route_key("get /api/runs"),
        Some((Method::Get, "/api/runs".to_owned()))
    );
    assert_eq!(
        split_route_key("POST /"),
        Some((Method::Post, "/".to_owned()))
    );
    assert_eq!(split_route_key("GET api/runs"), None);
    assert_eq!(split_route_key("FETCH /api/runs"), None);
    assert_eq!(split_route_key("/api/runs"), None);
}

#[test]
fn verification_state_compares_verified_commit_to_pin() {
    assert_eq!(verification_state("abc", "abc"), VERIFICATION_FRESH);
    assert_eq!(verification_state("abc", "def"), VERIFICATION_STALE);
    assert_eq!(verification_state("", "def"), VERIFICATION_UNKNOWN);
    assert_eq!(verification_state("abc", ""), VERIFICATION_UNKNOWN);
}

#[test]
fn source_stage_maps_every_grade() {
    assert_eq!(source_stage("static"), STAGE_ADAPTER);
    assert_eq!(source_stage("cited"), STAGE_DRAFT);
    assert_eq!(source_stage("observed:4"), STAGE_PROBE);
    assert_eq!(source_stage("inferred"), STAGE_INFERRED);
    assert_eq!(source_stage("mystery"), STAGE_UNKNOWN);
}

#[test]
fn edit_distance_matches_known_values() {
    assert_eq!(edit_distance("runs", "runs"), 0);
    assert_eq!(edit_distance("runz", "runs"), 1);
    assert_eq!(edit_distance("", "abc"), 3);
    assert_eq!(edit_distance("kitten", "sitting"), 3);
    assert_eq!(edit_distance("a", "b"), 1);
}

#[test]
fn unique_task_for_pointer_attaches_only_unambiguous_non_requeue_tasks() {
    let single = Task::pending("schema:A", TaskKind::Schema, "A");
    let pointer = "/components/schemas/A/properties/field";
    assert_eq!(
        unique_task_for_pointer(std::slice::from_ref(&single), pointer)
            .map(|task| task.id.as_str()),
        Some("schema:A")
    );

    // Two tasks claiming the same prefix are ambiguous: no guess.
    let duplicate = Task::pending("schema:A-copy", TaskKind::Schema, "A");
    assert!(unique_task_for_pointer(&[single, duplicate], pointer).is_none());

    // Requeue rows are reported in the requeue section, not as owners.
    let requeue = Task::pending("requeue:A", TaskKind::Requeue, "A");
    assert!(unique_task_for_pointer(&[requeue], pointer).is_none());
}

#[test]
fn finding_from_requeue_projects_stored_hygiene_payload() {
    let task = Task::pending("requeue:RunSummary", TaskKind::Requeue, "RunSummary");
    let mut payload = RequeuePayload::new("requeue:RunSummary", "RunSummary", "type-mismatch");
    payload.canonical_task_id = Some("schema:RunSummary".to_owned());
    payload.pointer = Some("/components/schemas/RunSummary/properties/seed".to_owned());
    payload.element_kind = Some("requestField".to_owned());
    payload.expected = Some("integer".to_owned());
    payload.observed = Some("string".to_owned());
    payload.hygiene_finding = Some("type-mismatch".to_owned());

    let finding = finding_from_requeue(&task, &payload).expect("finding");
    assert_eq!(finding.source, "type-mismatch");
    assert_eq!(finding.kind, "type-mismatch");
    assert_eq!(finding.task_id.as_deref(), Some("schema:RunSummary"));
    assert_eq!(
        finding.pointer,
        "/components/schemas/RunSummary/properties/seed"
    );
    assert!(finding.detail.contains("expected integer"));
    assert!(finding.detail.contains("observed string"));

    // A requeue without a persisted finding code is not a finding.
    let probe = RequeuePayload::new("requeue:GET /api/runs", "GET /api/runs", "unexpectedStatus");
    assert!(finding_from_requeue(&task, &probe).is_none());
}
