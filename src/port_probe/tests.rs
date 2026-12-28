use super::*;
use serde_json::json;

#[test]
fn an_ambiguous_step_reaches_no_operation() {
    let reached = |ambiguous: Value| {
        let step = json!({
            "name": "one", "method": "GET", "path_template": "/c/{{v}}", "status": 200,
            "status_matched": true, "expected_status": [200], "unauthenticated_status": null,
            "saved_variables": [], "response_json_present": true,
            "response_content_type": null, "error": null,
        });
        let summary: StoredSummary = serde_json::from_value(json!({
            "base_url": "http://127.0.0.1", "auth_configured": false, "steps": [step],
            "all_statuses_matched": true, "has_errors": false, "ambiguous_steps": ambiguous,
        }))
        .expect("summary");
        let route = |path: &str| ("GET".to_owned(), path.to_owned());
        let side = Side {
            info: ComparedRun {
                repo: PathBuf::new(),
                run_id: 1,
                base_url: String::new(),
                finished_at: String::new(),
            },
            steps: summary.run.steps,
            observations: Vec::new(),
            ambiguous_steps: summary.ambiguous_steps,
            operations: vec![route("/c/<int:id>"), route("/c/<uuid:u>")],
        };
        side.coverage()
            .into_values()
            .filter(|reached| *reached)
            .count()
    };
    assert_eq!(reached(json!([])), 1);
    assert_eq!(reached(json!(["one"])), 0);
}
