use super::helpers::*;
use super::*;

/// Which routes the steps of a plan confirm when every answer is a 200. A step
/// before them saves `id` and is always skipped.
fn probed(stored: &[&str], steps: &str) -> (Vec<String>, ProbeAppResult) {
    let dir = tempdir().expect("tempdir");
    let server = TestServer::start(|_| (200, r#"{"id":"x"}"#.to_owned()));
    let mut app = App::init(dir.path()).expect("init");
    for path in stored {
        let route = route_fragment_at(Method::Get, path, None, &[("id", SchemaType::String, true)]);
        let kept = route_kept_records(&route, &["id"]);
        let draft = DraftFragment::Route(Box::new(route));
        seed_row(
            &mut app,
            verified_row(&format!("route:GET {path}"), &draft, kept),
        );
    }
    write_plan(
        dir.path(),
        "nasca.probe.toml",
        &format!(
            "version = 2\nbase_url = \"{}\"\n\
             [[steps]]\nname = \"seed\"\nmethod = \"GET\"\npath = \"/seed\"\nsave = {{ id = \"$.id\" }}\n{steps}",
            server.base_url
        ),
    );
    let result = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect("probe");
    let rows = app
        .store()
        .expect("store")
        .list_verified_fragments()
        .expect("rows");
    let confirmed = rows
        .into_iter()
        .filter(|row| row.evidence_json.contains("observed:"))
        .map(|row| row.task_id)
        .collect();
    // What `nasca explain` says must agree.
    let runs = app.store().expect("store").list_probe_runs().expect("runs");
    for path in stored {
        let identity = [("GET".to_owned(), (*path).to_owned())];
        for run in crate::explain::matching_probe_runs(&runs, &identity) {
            let named = |name| run.steps.contains(name);
            assert!(!result.ambiguous_steps.iter().any(named), "{path}");
        }
    }
    (confirmed, result)
}

#[test]
fn a_step_confirms_a_route_with_a_constraint() {
    let step = "[[steps]]\nname = \"one\"\nmethod = \"GET\"\npath = \"/x/{{id}}\"\n";
    let (confirmed, result) = probed(&["/x/{id:[0-9]+}", "/x/me"], step);
    assert_eq!(confirmed, ["route:GET /x/{id:[0-9]+}"]);
    assert_eq!((result.skipped, result.ambiguous_steps.len()), (1, 0));
}

#[test]
fn a_trailing_slash_counts_only_between_routes() {
    let step =
        |path: &str| format!("[[steps]]\nname = \"one\"\nmethod = \"GET\"\npath = \"{path}\"\n");
    let both = ["/x/{id}", "/x/{id}/"];
    for (stored, path, expected) in [
        (&both[..], "/x/{{id}}", "route:GET /x/{id}"),
        (&both[..], "/x/{{id}}?a=/", "route:GET /x/{id}"),
        (&both[..], "/x/{{id}}/", "route:GET /x/{id}/"),
        (&both[..1], "/x/{{id}}/", "route:GET /x/{id}"),
        (&both[1..], "/x/{{id}}", "route:GET /x/{id}/"),
    ] {
        let (confirmed, result) = probed(stored, &step(path));
        assert_eq!(confirmed, [expected], "{path}");
        assert!(result.ambiguous_steps.is_empty(), "{path}");
    }
}

#[test]
fn a_step_that_fits_two_routes_confirms_neither() {
    let stored = ["/x/{slug}", "/x/{id:[0-9]+}"];
    let step = "[[steps]]\nname = \"one\"\nmethod = \"GET\"\npath = \"/x/{{id}}\"\n";
    let (confirmed, result) = probed(&stored, step);
    assert!(confirmed.is_empty(), "{confirmed:?}");
    assert_eq!(result.skipped, 2);
    assert_eq!(result.ambiguous_steps, ["one"]);

    // The route of another step, which names it, is not taken instead.
    let named = format!(
        "{step}[[steps]]\nname = \"two\"\nmethod = \"GET\"\npath = \"/x/bad\"\nexpect_status = [422]\n\
         negative = {{ operation = \"/x/{{slug}}\", in = \"path\", field = \"slug\", rule = \"type\" }}\n"
    );
    let (confirmed, result) = probed(&stored, &named);
    assert!(confirmed.is_empty(), "{confirmed:?}");
    assert_eq!(result.ambiguous_steps, ["one"]);
    assert_eq!(result.skipped, 2);
    assert_eq!(result.requeues_enqueued, 1);
}

#[test]
fn probe_matches_each_step_to_its_own_route_and_skips_unmatched() {
    let dir = tempdir().expect("tempdir");
    let server = TestServer::start(|index| match index {
        0 => (200, r#"{"id":"run-ok"}"#.to_owned()),
        1 => (500, r#"{"error":"boom"}"#.to_owned()),
        _ => (200, r#"{"id":"ignored"}"#.to_owned()),
    });
    write_plan(
        dir.path(),
        "nasca.probe.toml",
        &format!(
            "base_url = \"{}\"\n\
             [[steps]]\nname = \"get-run\"\nmethod = \"GET\"\npath = \"/api/runs\"\n\
             [[steps]]\nname = \"get-thing\"\nmethod = \"GET\"\npath = \"/api/things\"\n\
             [[steps]]\nname = \"get-missing\"\nmethod = \"GET\"\npath = \"/api/missing\"\n",
            server.base_url
        ),
    );
    let mut app = App::init(dir.path()).expect("init");

    let route_a = route_fragment(None, &[("id", SchemaType::String, true)]);
    let route_a_draft = DraftFragment::Route(Box::new(route_a.clone()));
    seed_row(
        &mut app,
        verified_row(
            "route:GET /api/runs",
            &route_a_draft,
            route_kept_records(&route_a, &["id"]),
        ),
    );
    let route_b = route_fragment_at(Method::Get, "/api/things", None, &[]);
    let route_b_draft = DraftFragment::Route(Box::new(route_b.clone()));
    seed_row(
        &mut app,
        verified_row(
            "route:GET /api/things",
            &route_b_draft,
            route_kept_records(&route_b, &[]),
        ),
    );

    let result = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect("probe");
    assert_eq!(result.steps.len(), 3);
    assert_eq!(result.confirmed, 2);
    assert_eq!(result.mismatched, 1);
    assert_eq!(result.skipped, 1);
    assert_eq!(result.updates_applied, 2);
    assert_eq!(result.updates_skipped, 0);
    assert_eq!(result.requeues_enqueued, 1);

    let base_a = route_pointer("GET", "/api/runs");
    let status_a = append_token(&append_token(&base_a, "responses"), "200");
    let id_a = append_token(&append_token(&status_a, "properties"), "id");
    let row_a = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/runs")
        .expect("row")
        .expect("exists");
    let evidence_a: FragmentEvidence =
        serde_json::from_str(&row_a.evidence_json).expect("evidence a");
    assert_eq!(
        evidence_a
            .kept
            .iter()
            .find(|record| record.pointer == status_a)
            .expect("status a")
            .evidence,
        "observed:1"
    );
    assert_eq!(
        evidence_a
            .kept
            .iter()
            .find(|record| record.pointer == id_a)
            .expect("id a")
            .evidence,
        "observed:1"
    );

    let row_b = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/things")
        .expect("row")
        .expect("exists");
    let evidence_b: FragmentEvidence =
        serde_json::from_str(&row_b.evidence_json).expect("evidence b");
    assert!(
        evidence_b
            .kept
            .iter()
            .all(|record| record.evidence == "cited"),
        "route B must not be upgraded by route A's matching step"
    );

    let task = app
        .store()
        .expect("store")
        .get_task("requeue:GET /api/things")
        .expect("get task")
        .expect("route B requeue exists");
    assert_eq!(task.status, TaskStatus::Pending);
    let payload = match TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
        .expect("parse payload")
    {
        TaskPayload::Requeue(payload) => payload,
        other => panic!("expected requeue payload, got {other:?}"),
    };
    assert_eq!(
        payload.canonical_task_id.as_deref(),
        Some("route:GET /api/things")
    );

    let requests = server.finish();
    assert_eq!(
        requests,
        vec![
            "GET /api/runs HTTP/1.1",
            "GET /api/things HTTP/1.1",
            "GET /api/missing HTTP/1.1",
        ]
    );
}

#[test]
fn probe_reconciles_against_evidence_committed_during_http_run() {
    let dir = tempdir().expect("tempdir");
    let repo_path = dir.path().to_path_buf();
    let server = TestServer::start(move |_| {
        let mut store = Store::open_workspace(&repo_path).expect("open second store connection");
        let mut row = store
            .get_verified_fragment("route:GET /api/runs")
            .expect("get fragment")
            .expect("fragment exists");
        let mut evidence: FragmentEvidence =
            serde_json::from_str(&row.evidence_json).expect("evidence");
        let status = append_token(
            &append_token(&route_pointer("GET", "/api/runs"), "responses"),
            "200",
        );
        for record in &mut evidence.kept {
            if record.pointer == status {
                record.evidence = "observed:1".to_owned();
            }
        }
        row.evidence_json = serde_json::to_string(&evidence).expect("serialize evidence");
        store
            .upsert_verified_fragment(&row)
            .expect("commit concurrent evidence bump");
        (200, r#"{"id":"run-ok"}"#.to_owned())
    });
    write_plan(
        dir.path(),
        "nasca.probe.toml",
        &single_step_plan(&server.base_url),
    );
    let mut app = App::init(dir.path()).expect("init");
    let route = route_fragment(None, &[("id", SchemaType::String, true)]);
    let route_draft = DraftFragment::Route(Box::new(route.clone()));
    seed_row(
        &mut app,
        verified_row(
            "route:GET /api/runs",
            &route_draft,
            route_kept_records(&route, &["id"]),
        ),
    );

    let result = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect("probe");
    assert_eq!(result.confirmed, 2);
    assert_eq!(result.mismatched, 0);
    assert_eq!(result.updates_applied, 2);

    let base = route_pointer("GET", "/api/runs");
    let status_pointer = append_token(&append_token(&base, "responses"), "200");
    let id_pointer = append_token(&append_token(&status_pointer, "properties"), "id");
    let row = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/runs")
        .expect("row")
        .expect("exists");
    let evidence: FragmentEvidence = serde_json::from_str(&row.evidence_json).expect("evidence");
    assert_eq!(
        evidence
            .kept
            .iter()
            .find(|record| record.pointer == status_pointer)
            .expect("status")
            .evidence,
        "observed:2",
        "stale pre-HTTP snapshot must not overwrite the concurrent observed:1 bump"
    );
    assert_eq!(
        evidence
            .kept
            .iter()
            .find(|record| record.pointer == id_pointer)
            .expect("id")
            .evidence,
        "observed:1"
    );
    let _ = server.finish();
}

#[test]
fn probe_rerun_reopens_done_requeue_task_with_new_payload() {
    let dir = tempdir().expect("tempdir");
    let server = TestServer::start(|index| match index {
        0 => (200, r#"{"alpha":"wrong"}"#.to_owned()),
        _ => (200, r#"{"alpha":true}"#.to_owned()),
    });
    write_plan(
        dir.path(),
        "nasca.probe.toml",
        &single_step_plan(&server.base_url),
    );
    let mut app = App::init(dir.path()).expect("init");
    let route = route_fragment(None, &[("alpha", SchemaType::Integer, true)]);
    let route_draft = DraftFragment::Route(Box::new(route.clone()));
    seed_row(
        &mut app,
        verified_row(
            "route:GET /api/runs",
            &route_draft,
            route_kept_records(&route, &["alpha"]),
        ),
    );

    let first = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect("first probe");
    assert_eq!(first.requeues_enqueued, 1);
    let task = app
        .store()
        .expect("store")
        .get_task("requeue:GET /api/runs")
        .expect("get task")
        .expect("requeue exists");
    assert_eq!(task.status, TaskStatus::Pending);
    let first_payload = match TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
        .expect("parse payload")
    {
        TaskPayload::Requeue(payload) => payload,
        other => panic!("expected requeue payload, got {other:?}"),
    };
    assert_eq!(first_payload.observed.as_deref(), Some("string"));

    let batch = app
        .store_mut()
        .expect("store")
        .claim_batch_at(Some(TaskKind::Requeue), 1, 300, 1_000)
        .expect("claim requeue");
    assert_eq!(batch.tasks.len(), 1);
    assert_eq!(batch.tasks[0].id, "requeue:GET /api/runs");
    assert!(
        app.store_mut()
            .expect("store")
            .mark_done_for_claim("requeue:GET /api/runs", &batch.claim_id)
            .expect("mark done")
    );
    let done = app
        .store()
        .expect("store")
        .get_task("requeue:GET /api/runs")
        .expect("get task")
        .expect("requeue exists");
    assert_eq!(done.status, TaskStatus::Done);

    let second = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect("second probe");
    assert_eq!(second.requeues_enqueued, 1);
    let reopened = app
        .store()
        .expect("store")
        .get_task("requeue:GET /api/runs")
        .expect("get task")
        .expect("requeue exists");
    assert_eq!(reopened.status, TaskStatus::Pending);
    assert_eq!(reopened.claim_id, None);
    assert_eq!(reopened.claimed_at, None);
    let second_payload =
        match TaskPayload::from_json(reopened.payload_json.as_deref().expect("payload"))
            .expect("parse payload")
        {
            TaskPayload::Requeue(payload) => payload,
            other => panic!("expected requeue payload, got {other:?}"),
        };
    assert_eq!(second_payload.reason, "typeMismatch");
    assert_eq!(second_payload.observed.as_deref(), Some("bool"));
    let _ = server.finish();
}

#[test]
fn probe_rejects_malformed_stored_fragment_before_http() {
    let dir = tempdir().expect("tempdir");
    let server = TestServer::start(|_| (200, r#"{"id":"run-ok"}"#.to_owned()));
    write_plan(
        dir.path(),
        "nasca.probe.toml",
        &single_step_plan(&server.base_url),
    );
    let mut app = App::init(dir.path()).expect("init");
    let route = route_fragment(None, &[]);
    let route_draft = DraftFragment::Route(Box::new(route.clone()));
    let mut row = verified_row(
        "route:GET /api/runs",
        &route_draft,
        route_kept_records(&route, &[]),
    );
    row.fragment_json = "{not valid json".to_owned();
    seed_row(&mut app, row);

    let err = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect_err("malformed stored fragment must fail");
    match err {
        AppError::InvalidStoredFragment { task_id, .. } => {
            assert_eq!(task_id, "route:GET /api/runs");
        }
        other => panic!("expected InvalidStoredFragment, got {other:?}"),
    }
    assert!(
        server.finish().is_empty(),
        "malformed stored fragment must fail before any HTTP request"
    );
    assert!(
        app.store()
            .expect("store")
            .list_probe_runs()
            .expect("runs")
            .is_empty(),
        "malformed stored fragment must not persist a probe run"
    );
}

#[test]
fn probe_fixture_remaps_parameter_evidence_and_unmaps_writes() {
    let dir = tempdir().expect("tempdir");
    let mut app = App::init(dir.path()).expect("init");
    let mut route = route_fragment(None, &[]);
    route.parameters = vec![
        ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "dropped".to_owned(),
            location: ParameterLocation::Query,
            required: false,
            schema_type: SchemaType::Integer,
            format: None,
            pattern: None,
            citation: citation(),
            description: None,
        },
        ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "kept".to_owned(),
            location: ParameterLocation::Query,
            required: false,
            schema_type: SchemaType::Integer,
            format: None,
            pattern: None,
            citation: citation(),
            description: Some("Kept parameter.".to_owned()),
        },
    ];
    let base = route_pointer("GET", "/api/runs");
    let old_p1 = append_token(&append_token(&base, "parameters"), "1");
    let old_p1_desc = append_token(&old_p1, "description");
    let mut records = route_kept_records(&route, &[]);
    records.push(kept(
        old_p1.clone(),
        ElementKind::Param,
        Evidence::Observed(1),
    ));
    records.push(kept(
        old_p1_desc.clone(),
        ElementKind::Description,
        Evidence::Inferred,
    ));
    let route_draft = DraftFragment::Route(Box::new(route.clone()));
    let row = verified_row("route:GET /api/runs", &route_draft, records);

    let fixture = build_probe_fixture(std::slice::from_ref(&row)).expect("fixture");
    assert_eq!(fixture.routes.len(), 1);
    assert_eq!(fixture.routes[0].1.parameters.len(), 1);
    assert_eq!(fixture.routes[0].1.parameters[0].name, "kept");
    let new_p0 = append_token(&append_token(&base, "parameters"), "0");
    let new_p0_desc = append_token(&new_p0, "description");
    assert_eq!(fixture.existing.get(&new_p0), Some(&Evidence::Observed(1)));
    assert_eq!(
        fixture.existing.get(&new_p0_desc),
        Some(&Evidence::Inferred)
    );
    assert!(!fixture.existing.contains_key(&old_p1));
    assert!(!fixture.existing.contains_key(&old_p1_desc));

    seed_row(&mut app, row);
    let updates = vec![EvidenceUpdate {
        task_id: "route:GET /api/runs".to_owned(),
        pointer: new_p0.clone(),
        element_kind: "param".to_owned(),
        evidence: "observed:2".to_owned(),
        citation: Some(citation()),
    }];
    let (applied, skipped) = app
        .store_mut()
        .expect("store")
        .with_transaction(|tx| apply_probe_updates_tx(tx, &updates, "2026-01-01T00:00:00Z"))
        .expect("apply updates");
    assert_eq!((applied, skipped), (1, 0));
    let stored = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/runs")
        .expect("row")
        .expect("exists");
    let evidence: FragmentEvidence = serde_json::from_str(&stored.evidence_json).expect("evidence");
    assert_eq!(
        evidence
            .kept
            .iter()
            .find(|record| record.pointer == old_p1)
            .expect("original parameter 1 record")
            .evidence,
        "observed:2"
    );
    assert!(
        evidence.kept.iter().all(|record| record.pointer != new_p0),
        "compacted pointer must be unmapped back to the stored index"
    );
}
