use super::helpers::route_payload;
use super::helpers::*;
use super::*;

#[test]
fn probe_runs_classify_live_verification() {
    let fragment = route_fragment(Method::Get, "/api/runs");
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);
    let base = route_fragment_pointer(&fragment);
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["responses", "200"]), "static"),
        ],
    );

    let no_probe = derive_completeness(
        std::slice::from_ref(&task),
        std::slice::from_ref(&verified),
        &[],
        None,
    );
    assert_eq!(
        row(&no_probe, &task.id, CAPABILITY_LIVE_VERIFICATION)
            .reason
            .as_deref(),
        Some("no probe run")
    );

    let probe = ProbeRun {
        id: Some(1),
        base_url: "http://127.0.0.1:8080".to_owned(),
        started_at: "2026-01-01T00:00:00Z".to_owned(),
        finished_at: Some("2026-01-01T00:00:01Z".to_owned()),
        summary_json: Some(
            r#"{"steps":[{"method":"GET","path_template":"/api/runs","status":200,"status_matched":true}]}"#
                .to_owned(),
        ),
    };
    let probed = derive_completeness(
        std::slice::from_ref(&task),
        std::slice::from_ref(&verified),
        std::slice::from_ref(&probe),
        None,
    );
    assert_eq!(
        row(&probed, &task.id, CAPABILITY_LIVE_VERIFICATION).status,
        CompletenessStatus::Known
    );

    // A covering step that got a status but recorded an error (or no
    // matching status) is not evidence of live verification.
    let failed = ProbeRun {
        summary_json: Some(
            r#"{"steps":[{"method":"GET","path_template":"/api/runs","status":500,"status_matched":false,"error":{"kind":"unexpectedStatus"}}]}"#
                .to_owned(),
        ),
        ..probe.clone()
    };
    let failed_report = derive_completeness(
        std::slice::from_ref(&task),
        std::slice::from_ref(&verified),
        std::slice::from_ref(&failed),
        None,
    );
    let live = row(&failed_report, &task.id, CAPABILITY_LIVE_VERIFICATION);
    assert_eq!(live.status, CompletenessStatus::Unknown);
    assert_eq!(live.reason.as_deref(), Some("probe step failed"));

    // A step with no received status is a failure too.
    let no_status = ProbeRun {
        summary_json: Some(
            r#"{"steps":[{"method":"GET","path_template":"/api/runs","status":null,"status_matched":false}]}"#
                .to_owned(),
        ),
        ..probe.clone()
    };
    let no_status_report = derive_completeness(
        std::slice::from_ref(&task),
        std::slice::from_ref(&verified),
        std::slice::from_ref(&no_status),
        None,
    );
    assert_eq!(
        row(&no_status_report, &task.id, CAPABILITY_LIVE_VERIFICATION)
            .reason
            .as_deref(),
        Some("probe step failed")
    );

    let mut websocket = fragment.clone();
    websocket.transport = Transport::Websocket;
    let ws_task = route_task(&websocket, &route_payload(&websocket, None));
    let ws_base = route_fragment_pointer(&websocket);
    let ws_verified = verified_route(
        &websocket,
        &[
            (&ws_base, "static"),
            (&pointer(&ws_base, &["responses", "200"]), "static"),
        ],
    );
    let ws_report = derive_completeness(
        std::slice::from_ref(&ws_task),
        &[ws_verified],
        &[probe],
        Some(&meta(&["python-ha"])),
    );
    assert_eq!(
        row(&ws_report, &ws_task.id, CAPABILITY_LIVE_VERIFICATION).status,
        CompletenessStatus::NotApplicable
    );
}

#[test]
fn parameterized_route_is_covered_by_probe_variable_placeholders() {
    let fragment = route_fragment(Method::Get, "/api/runs/{id}");
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);
    let base = route_fragment_pointer(&fragment);
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["responses", "200"]), "static"),
        ],
    );

    // Probe plans address saved variables as `{{name}}`; the route uses
    // an OpenAPI `{name}` template. Both normalize to the same skeleton.
    let probe = ProbeRun {
        id: Some(1),
        base_url: "http://127.0.0.1:8080".to_owned(),
        started_at: "2026-01-01T00:00:00Z".to_owned(),
        finished_at: Some("2026-01-01T00:00:01Z".to_owned()),
        summary_json: Some(
            r#"{"steps":[{"method":"GET","path_template":"/api/runs/{{run_id}}","status":200,"status_matched":true}]}"#
                .to_owned(),
        ),
    };
    let report = derive_completeness(
        std::slice::from_ref(&task),
        std::slice::from_ref(&verified),
        std::slice::from_ref(&probe),
        None,
    );
    let live = row(&report, &task.id, CAPABILITY_LIVE_VERIFICATION);
    assert_eq!(live.status, CompletenessStatus::Known, "{live:?}");

    // Not when the step fitted several routes.
    let mut ambiguous = probe.clone();
    ambiguous.summary_json = Some(
        r#"{"ambiguous_steps":["one"],"steps":[{"name":"one","method":"GET","path_template":"/api/runs/{{run_id}}","status":200,"status_matched":true}]}"#
            .to_owned(),
    );
    let report = derive_completeness(
        std::slice::from_ref(&task),
        std::slice::from_ref(&verified),
        &[ambiguous],
        None,
    );
    let live = row(&report, &task.id, CAPABILITY_LIVE_VERIFICATION);
    assert_eq!(live.status, CompletenessStatus::Unknown, "{live:?}");

    // The raw colon spelling of the same route matches too.
    let colon = route_fragment(Method::Get, "/api/runs/:id");
    let colon_task = route_task(&colon, &route_payload(&colon, None));
    let colon_base = route_fragment_pointer(&colon);
    let colon_verified = verified_route(
        &colon,
        &[
            (&colon_base, "static"),
            (&pointer(&colon_base, &["responses", "200"]), "static"),
        ],
    );
    let report = derive_completeness(
        std::slice::from_ref(&colon_task),
        &[colon_verified],
        std::slice::from_ref(&probe),
        None,
    );
    assert_eq!(
        row(&report, &colon_task.id, CAPABILITY_LIVE_VERIFICATION).status,
        CompletenessStatus::Known
    );
    assert_eq!(path_skeleton("/api/runs/{{run_id}}"), "/api/runs/{}");
    assert_eq!(path_skeleton("/api/runs/:id"), "/api/runs/{}");
    assert_eq!(path_skeleton("/api/runs/{id:\\d+}"), "/api/runs/{}");
    assert_eq!(path_skeleton("/api/runs"), "/api/runs");
}

#[test]
fn pending_route_tasks_block_reachability() {
    let pending = Task::pending("route:GET /api/runs", TaskKind::Route, "GET /api/runs");
    let parked = schema_task("Maybe", TaskStatus::Pending, None, &[]);
    let report = derive_completeness(&[pending, parked], &[], &[], Some(&meta(&["rust-axum"])));
    let referenced = row(&report, "schema:Maybe", CAPABILITY_REFERENCED_BY_ROUTES);
    assert_eq!(referenced.status, CompletenessStatus::Unknown);
    assert_eq!(
        referenced.reason.as_deref(),
        Some("route tasks still pending")
    );
}

#[test]
fn done_route_without_a_readable_fragment_blocks_reachability() {
    let fragment = route_fragment(Method::Get, "/api/runs");
    let task = route_task(&fragment, &route_payload(&fragment, None));
    let parked = schema_task("Unused", TaskStatus::Pending, None, &[]);

    // Done route task, but nothing was stored for it: it might reference
    // the schema, so absence from the reference set proves nothing.
    let report = derive_completeness(
        &[task.clone(), parked.clone()],
        &[],
        &[],
        Some(&meta(&["rust-axum"])),
    );
    let referenced = row(&report, "schema:Unused", CAPABILITY_REFERENCED_BY_ROUTES);
    assert_eq!(referenced.status, CompletenessStatus::Unknown);
    assert_eq!(
        referenced.reason.as_deref(),
        Some("route task done without a readable fragment")
    );

    // With the route fragment readable (and not referencing it), the
    // schema is positively unreferenced.
    let base = route_fragment_pointer(&fragment);
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["responses", "200"]), "static"),
        ],
    );
    let report = derive_completeness(
        &[task, parked],
        &[verified],
        &[],
        Some(&meta(&["rust-axum"])),
    );
    let referenced = row(&report, "schema:Unused", CAPABILITY_REFERENCED_BY_ROUTES);
    assert_eq!(referenced.status, CompletenessStatus::Absent);
    assert_eq!(referenced.reason.as_deref(), Some("no route references it"));
}

#[test]
fn route_service_exclusion_does_not_block_schema_reachability() {
    // A served file/asset service is positively not an API operation.
    let service = exclusion_task(Method::Get, "/operator", "route_service");
    let service_row = {
        let report = derive_completeness(
            std::slice::from_ref(&service),
            &[],
            &[],
            Some(&meta(&["rust-axum"])),
        );
        row(&report, "exclude:GET /operator", CAPABILITY_OPERATION).clone()
    };
    assert_eq!(service_row.status, CompletenessStatus::NotApplicable);
    assert_eq!(
        service_row.reason.as_deref(),
        Some("non-API route (route_service)")
    );

    let parked = schema_task("Unused", TaskStatus::Pending, None, &[]);
    let with_service = derive_completeness(
        &[service, parked.clone()],
        &[],
        &[],
        Some(&meta(&["rust-axum"])),
    );
    assert_eq!(
        row(
            &with_service,
            "schema:Unused",
            CAPABILITY_REFERENCED_BY_ROUTES
        )
        .status,
        CompletenessStatus::Absent,
        "route_service exclusions are non-blocking"
    );

    let unresolved = exclusion_task(Method::Get, "/mounted", "mounted_router_unresolved");
    let with_unresolved =
        derive_completeness(&[unresolved, parked], &[], &[], Some(&meta(&["express"])));
    let referenced = row(
        &with_unresolved,
        "schema:Unused",
        CAPABILITY_REFERENCED_BY_ROUTES,
    );
    assert_eq!(referenced.status, CompletenessStatus::Unknown);
    assert_eq!(
        referenced.reason.as_deref(),
        Some("unresolved route exclusion")
    );
}

#[test]
fn exclusion_rows_deduplicate_against_route_tasks() {
    let fragment = route_fragment(Method::Get, "/api/runs");
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);
    let duplicate = exclusion_task(Method::Get, "/api/runs", "route_service");
    let report = derive_completeness(&[task, duplicate], &[], &[], Some(&meta(&["rust-axum"])));
    assert!(
        report
            .rows
            .iter()
            .all(|row| row.subject != "exclude:GET /api/runs"),
        "one row per route identity: {:?}",
        report.rows
    );
}
