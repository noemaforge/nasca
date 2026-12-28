use super::helpers::*;
use super::*;

#[test]
fn tools_find_operation_filters_fields_and_paginates() {
    let (_dir, repo) = axum_repo();
    seed_query_workspace(&repo);

    let all = run_find_operation(&repo, &FindOperationArgs::default()).expect("find all");
    assert_eq!(all.total, 1);
    assert_eq!(all.returned, 1);
    assert_eq!(all.offset, 0);
    assert!(!all.truncated);
    let operation = &all.matches[0];
    assert_eq!(operation.task_id, "route:GET /api/runs");
    assert_eq!(operation.method, "GET");
    assert_eq!(operation.path, "/api/runs");
    assert_eq!(operation.status, "done");
    assert_eq!(operation.service, "api");
    assert_eq!(operation.tag, "runs");
    assert_eq!(operation.summary.as_deref(), Some("List simulation runs"));
    assert_eq!(operation.handler.as_deref(), Some("src/server.rs:16"));
    assert_eq!(operation.spec_pointer, "/paths/GET ~1api~1runs");
    assert_eq!(operation.schemas, vec!["RunSummary".to_owned()]);
    assert!(operation.evidence.kept >= 2, "{operation:?}");
    assert_eq!(operation.evidence.observed_runs, 0);
    assert!(
        operation
            .evidence
            .grades
            .get("cited")
            .is_some_and(|count| *count >= 2),
        "{operation:?}"
    );
    assert_eq!(operation.evidence.verification.as_deref(), Some("unknown"));

    fn find_args(edit: impl FnOnce(&mut FindOperationArgs)) -> FindOperationArgs {
        let mut args = FindOperationArgs::default();
        edit(&mut args);
        args
    }
    for (needle, matches) in [
        ("get", 1),        // method, case-insensitive
        ("runs", 1),       // path substring
        ("get_runs", 1),   // handler
        ("simulation", 1), // summary
        ("api", 1),        // service
        ("missing", 0),    // free text miss
    ] {
        let args = find_args(|args| args.query = Some(needle.to_owned()));
        let found = run_find_operation(&repo, &args).expect(needle);
        assert_eq!(found.total, matches, "query {needle:?}");
    }
    let by_method = run_find_operation(
        &repo,
        &find_args(|args| args.method = Some("post".to_owned())),
    )
    .expect("method");
    assert_eq!(by_method.total, 0);
    let by_pattern = run_find_operation(
        &repo,
        &find_args(|args| args.pattern = Some("/api/*".to_owned())),
    )
    .expect("pattern");
    assert_eq!(by_pattern.total, 1);
    let by_tag = run_find_operation(&repo, &find_args(|args| args.tag = Some("run".to_owned())))
        .expect("tag");
    assert_eq!(by_tag.total, 1);

    let paged = run_find_operation(
        &repo,
        &find_args(|args| {
            args.limit = 1;
            args.offset = 1;
        }),
    )
    .expect("second page");
    assert_eq!(paged.total, 1);
    assert_eq!(paged.returned, 0);
    assert!(paged.matches.is_empty());
    assert!(!paged.truncated);

    let zero =
        run_find_operation(&repo, &find_args(|args| args.limit = 0)).expect_err("zero limit");
    assert_eq!(zero.code, "invalid_arguments");

    let clamped = run_find_operation(&repo, &find_args(|args| args.limit = MAX_QUERY_LIMIT + 1))
        .expect("clamped limit");
    assert_eq!(clamped.returned, 1);
}

#[test]
fn tools_impact_resolves_schema_file_route_and_task_targets() {
    let (_dir, repo) = axum_repo();
    seed_query_workspace(&repo);

    let schema = run_impact(
        &repo,
        &ImpactArgs {
            target: "RunSummary".to_owned(),
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("schema impact");
    assert!(schema.resolved);
    assert!(
        schema
            .matched_tasks
            .iter()
            .any(|task| task.task_id == "schema:RunSummary"),
        "{schema:?}"
    );
    let route = schema
        .dependent_routes
        .iter()
        .find(|route| route.task_id == "route:GET /api/runs")
        .unwrap_or_else(|| panic!("route dependent missing: {schema:?}"));
    assert!(
        route
            .reasons
            .iter()
            .any(|reason| reason.contains("RunSummary")),
        "{route:?}"
    );
    assert!(route.kept >= 2, "{route:?}");
    assert!(!schema.completeness_unknowns.is_empty(), "{schema:?}");

    let file = run_impact(
        &repo,
        &ImpactArgs {
            target: "src/server.rs".to_owned(),
            line: Some(5),
            limit: 20,
            offset: 0,
        },
    )
    .expect("file impact");
    assert!(file.resolved);
    assert!(
        file.citing_fragments.iter().any(|citation| {
            citation.citation.file == "src/server.rs" && citation.citation.start_line == 5
        }),
        "{file:?}"
    );

    let key = run_impact(
        &repo,
        &ImpactArgs {
            target: "route:GET /api/runs".to_owned(),
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("task impact");
    assert!(key.resolved);
    assert!(
        key.matched_tasks
            .iter()
            .any(|task| task.task_id == "route:GET /api/runs")
    );

    let pointer = run_impact(
        &repo,
        &ImpactArgs {
            target: "/components/schemas/RunSummary".to_owned(),
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("pointer impact");
    assert!(pointer.resolved);
    assert!(!pointer.dependent_routes.is_empty(), "{pointer:?}");
    assert!(
        !pointer.dependency_edges.is_empty(),
        "schema pointer must match $ref dependencies by name: {pointer:?}"
    );
    assert!(
        !pointer.citing_fragments.is_empty(),
        "schema pointer must match kept element pointers: {pointer:?}"
    );

    let route_pointer = run_impact(
        &repo,
        &ImpactArgs {
            target: "/paths/GET ~1api~1runs".to_owned(),
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("route pointer impact");
    assert!(route_pointer.resolved, "{route_pointer:?}");
    assert!(
        route_pointer
            .matched_tasks
            .iter()
            .any(|task| task.task_id == "route:GET /api/runs"),
        "{route_pointer:?}"
    );
    assert!(
        route_pointer.dependent_routes.iter().any(|route| {
            route.task_id == "route:GET /api/runs" && route.reasons.contains(&"target".to_owned())
        }),
        "{route_pointer:?}"
    );
    assert!(
        !route_pointer.citing_fragments.is_empty(),
        "{route_pointer:?}"
    );

    let file_no_line = run_impact(
        &repo,
        &ImpactArgs {
            target: "src/server.rs".to_owned(),
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("file impact without line");
    assert!(
        file_no_line
            .dependent_routes
            .iter()
            .any(|route| { route.reasons.iter().any(|reason| reason == "cites target") }),
        "citation matches must report the cites target reason: {file_no_line:?}"
    );

    let first_page = run_impact(
        &repo,
        &ImpactArgs {
            target: "src/server.rs".to_owned(),
            line: None,
            limit: 1,
            offset: 0,
        },
    )
    .expect("first impact page");
    let second_page = run_impact(
        &repo,
        &ImpactArgs {
            target: "src/server.rs".to_owned(),
            line: None,
            limit: 1,
            offset: 1,
        },
    )
    .expect("second impact page");
    assert_eq!(first_page.counts, second_page.counts);
    assert_ne!(
        first_page.citing_fragments, second_page.citing_fragments,
        "offset must page each section"
    );

    let missing = run_impact(
        &repo,
        &ImpactArgs {
            target: "no-such-target".to_owned(),
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("missing impact");
    assert!(!missing.resolved);
    assert_eq!(missing.counts.matched_tasks, 0);
    assert!(missing.notes.iter().any(|note| note.contains("no stored")));

    let empty = run_impact(
        &repo,
        &ImpactArgs {
            target: "   ".to_owned(),
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect_err("blank target");
    assert_eq!(empty.code, "invalid_arguments");
    let zero_line = run_impact(
        &repo,
        &ImpactArgs {
            target: "src/server.rs".to_owned(),
            line: Some(0),
            limit: 20,
            offset: 0,
        },
    )
    .expect_err("zero line");
    assert_eq!(zero_line.code, "invalid_arguments");
}
