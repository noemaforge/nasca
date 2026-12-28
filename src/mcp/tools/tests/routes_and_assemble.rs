use super::helpers::*;
use super::*;

#[test]
fn tools_assemble_strict_returns_stale_citations_and_default_drops() {
    let (_dir, repo) = axum_repo();
    run_init(&repo, &InitArgs::default()).expect("init");
    run_discover(&repo, &DiscoverArgs::default()).expect("discover");
    let batch = run_next(&repo, &NextArgs::default()).expect("next");
    let submitted = run_submit(
        &repo,
        &SubmitArgs {
            claim_id: batch.claim_id,
            fragment: minimal_schema_fragment(AXUM_SOURCE),
        },
    )
    .expect("submit");
    assert_eq!(submitted.kept, 1);

    let stale_source = AXUM_SOURCE.replace("pub struct RunSummary {", "pub struct Changed {");
    fs::write(repo.join("src/server.rs"), stale_source).expect("write changed source");

    let strict = run_assemble(
        &repo,
        &AssembleArgs {
            inline_evidence: false,
            strict: true,
            ..AssembleArgs::default()
        },
    )
    .expect_err("strict assemble must fail on stale citation");
    assert_eq!(strict.code, "stale_citations");
    assert!(!repo.join("openapi.yaml").exists());
    assert!(!repo.join("evidence.json").exists());

    let default = run_assemble(&repo, &AssembleArgs::default()).expect("default assemble");
    assert_eq!(default.stale.len(), 1);
    assert_eq!(default.stale[0].pointer, "/components/schemas/RunSummary");
    assert_eq!(default.stale[0].drop_reason, "snippetMismatch");
    assert_eq!(default.requeued_tasks, vec!["schema:RunSummary".to_owned()]);
    assert_eq!(
        default.requeue_task_ids,
        vec!["requeue:RunSummary".to_owned()]
    );
    assert!(default.openapi_path.is_file());
    assert!(default.evidence_path.is_file());
}

#[test]
fn tools_register_route_success_handler_citation_and_duplicate_error() {
    let (_dir, repo) = write_repo(&[("src/routes.rs", REGISTER_SOURCE)]);
    run_init(&repo, &InitArgs::default()).expect("init");

    let (notes_line, notes_snippet) = find_line(REGISTER_SOURCE, "\"/api/notes\"");
    let notes = run_register_route(
        &repo,
        &RegisterRouteArgs {
            method: "get".to_owned(),
            path: "/api/notes".to_owned(),
            file: "src/routes.rs".to_owned(),
            start_line: notes_line,
            end_line: notes_line,
            snippet: notes_snippet,
            handler_file: None,
            handler_start_line: None,
            handler_end_line: None,
            handler_snippet: None,
            transport: None,
        },
    )
    .expect("register route");
    assert_eq!(notes.task_id, "route:GET /api/notes");
    assert_eq!(notes.method.as_str(), "GET");
    assert_eq!(notes.transport.as_str(), "http");
    assert_eq!(notes.discovery_source.as_str(), "agent_registered");
    assert_eq!(notes.status.as_str(), "pending");

    let (tags_line, tags_snippet) = find_line(REGISTER_SOURCE, "\"/api/tags\"");
    let (handler_line, handler_snippet) = find_line(REGISTER_SOURCE, "pub struct Note {");
    let tags = run_register_route(
        &repo,
        &RegisterRouteArgs {
            method: "GET".to_owned(),
            path: "/api/tags".to_owned(),
            file: "src/routes.rs".to_owned(),
            start_line: tags_line,
            end_line: tags_line,
            snippet: tags_snippet,
            handler_file: Some("src/routes.rs".to_owned()),
            handler_start_line: Some(handler_line),
            handler_end_line: Some(handler_line),
            handler_snippet: Some(handler_snippet),
            transport: Some(TransportArg::Sse),
        },
    )
    .expect("register route with handler citation");
    assert_eq!(tags.transport.as_str(), "sse");
    assert!(tags.handler_citation.is_some());

    let duplicate = run_register_route(
        &repo,
        &RegisterRouteArgs {
            method: "GET".to_owned(),
            path: "/api/notes".to_owned(),
            file: "src/routes.rs".to_owned(),
            start_line: notes_line,
            end_line: notes_line,
            snippet: find_line(REGISTER_SOURCE, "\"/api/notes\"").1,
            handler_file: None,
            handler_start_line: None,
            handler_end_line: None,
            handler_snippet: None,
            transport: None,
        },
    )
    .expect_err("duplicate route");
    assert_eq!(duplicate.code, "register_route_error");
    assert!(
        duplicate.message.contains("already registered"),
        "{}",
        duplicate.message
    );

    let partial_handler = run_register_route(
        &repo,
        &RegisterRouteArgs {
            method: "GET".to_owned(),
            path: "/api/other".to_owned(),
            file: "src/routes.rs".to_owned(),
            start_line: notes_line,
            end_line: notes_line,
            snippet: REGISTER_SOURCE
                .lines()
                .nth(notes_line as usize - 1)
                .unwrap()
                .to_owned(),
            handler_file: Some("src/routes.rs".to_owned()),
            handler_start_line: None,
            handler_end_line: None,
            handler_snippet: None,
            transport: None,
        },
    )
    .expect_err("partial handler citation");
    assert_eq!(partial_handler.code, "invalid_arguments");
}

#[test]
fn tools_register_route_rejects_non_positive_line_values() {
    let (_dir, repo) = write_repo(&[("src/routes.rs", REGISTER_SOURCE)]);
    run_init(&repo, &InitArgs::default()).expect("init");
    let (notes_line, notes_snippet) = find_line(REGISTER_SOURCE, "\"/api/notes\"");

    let zero_operation_line = run_register_route(
        &repo,
        &RegisterRouteArgs {
            method: "GET".to_owned(),
            path: "/api/notes".to_owned(),
            file: "src/routes.rs".to_owned(),
            start_line: 0,
            end_line: notes_line,
            snippet: notes_snippet.clone(),
            handler_file: None,
            handler_start_line: None,
            handler_end_line: None,
            handler_snippet: None,
            transport: None,
        },
    )
    .expect_err("zero operation start_line");
    assert_eq!(zero_operation_line.code, "invalid_arguments");

    let zero_handler_line = run_register_route(
        &repo,
        &RegisterRouteArgs {
            method: "GET".to_owned(),
            path: "/api/notes".to_owned(),
            file: "src/routes.rs".to_owned(),
            start_line: notes_line,
            end_line: notes_line,
            snippet: notes_snippet,
            handler_file: Some("src/routes.rs".to_owned()),
            handler_start_line: Some(0),
            handler_end_line: Some(notes_line),
            handler_snippet: Some(REGISTER_SOURCE.lines().next().unwrap().to_owned()),
            transport: None,
        },
    )
    .expect_err("zero handler start_line");
    assert_eq!(zero_handler_line.code, "invalid_arguments");
}

#[test]
fn tools_assemble_out_confinement_metadata_force_and_server_shapes() {
    let (_dir, repo) = axum_repo();
    run_init(&repo, &InitArgs::default()).expect("init");

    // MCP out must stay inside the configured repository root.
    for out in ["../escape", "/abs/escape", ""] {
        let err = run_assemble(
            &repo,
            &AssembleArgs {
                out: Some(out.to_owned()),
                ..AssembleArgs::default()
            },
        )
        .expect_err("out outside the root must be rejected");
        assert_eq!(err.code, "invalid_arguments", "{out}: {}", err.message);
    }

    let assembled = run_assemble(
        &repo,
        &AssembleArgs {
            out: Some("nested/out".to_owned()),
            title: Some("Widgets API".to_owned()),
            api_version: Some("2.3.4".to_owned()),
            server: vec![
                "https://api.example.com".to_owned(),
                "http://localhost:8080".to_owned(),
            ],
            ..AssembleArgs::default()
        },
    )
    .expect("assemble into nested out dir");
    let canonical_repo = fs::canonicalize(&repo).expect("canonicalize");
    assert_eq!(
        assembled.openapi_path,
        canonical_repo.join("nested/out/openapi.yaml")
    );
    assert_eq!(
        assembled.evidence_path,
        canonical_repo.join("nested/out/evidence.json")
    );
    assert_eq!(assembled.title, "Widgets API");
    assert_eq!(assembled.api_version, "2.3.4");
    assert_eq!(
        assembled.servers,
        vec![
            "https://api.example.com".to_owned(),
            "http://localhost:8080".to_owned()
        ]
    );
    assert!(assembled.yaml.contains("title: \"Widgets API\""));
    assert!(assembled.yaml.contains("version: \"2.3.4\""));
    assert!(assembled.yaml.contains("https://api.example.com"));
    assert!(repo.join("nested/out/openapi.yaml").is_file());
    assert!(repo.join("nested/out/evidence.json").is_file());

    // A foreign file in another output dir is refused unless force is set.
    let foreign_dir = repo.join("foreign");
    fs::create_dir_all(&foreign_dir).expect("create foreign dir");
    fs::write(foreign_dir.join("openapi.yaml"), "hand-written\n").expect("foreign openapi");
    let err = run_assemble(
        &repo,
        &AssembleArgs {
            out: Some("foreign".to_owned()),
            ..AssembleArgs::default()
        },
    )
    .expect_err("foreign output must be refused");
    assert_eq!(err.code, "foreign_output", "{}", err.message);
    assert!(err.message.contains("--force"), "{}", err.message);
    assert_eq!(
        fs::read_to_string(foreign_dir.join("openapi.yaml")).expect("unchanged"),
        "hand-written\n"
    );
    let forced = run_assemble(
        &repo,
        &AssembleArgs {
            out: Some("foreign".to_owned()),
            force: true,
            ..AssembleArgs::default()
        },
    )
    .expect("force overwrites foreign output");
    assert!(forced.yaml.contains("openapi: \"3.1.0\""));
    assert_ne!(
        fs::read_to_string(foreign_dir.join("openapi.yaml")).expect("overwritten"),
        "hand-written\n"
    );

    // `server` accepts either a single string or an array of strings.
    let one: AssembleArgs = serde_json::from_value(json!({"server": "https://one.example.com"}))
        .expect("single server string");
    assert_eq!(one.server, vec!["https://one.example.com".to_owned()]);
    let many: AssembleArgs = serde_json::from_value(
        json!({"server": ["https://one.example.com", "https://two.example.com"]}),
    )
    .expect("server array");
    assert_eq!(
        many.server,
        vec![
            "https://one.example.com".to_owned(),
            "https://two.example.com".to_owned()
        ]
    );
}
