use std::fs;

use super::*;
use crate::core::discovery::{GateStatus, merge_discovered};
use crate::core::evidence::Evidence;
use tempfile::tempdir;

const SERVER_RS: &str = "\
use axum::routing::{get, post};

pub fn router() -> Router {
    Router::new()
        .route(\"/api/runs\", get(get_runs).post(post_run))
        .route(\"/api/runs/{id}\", get(get_run))
}

async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary> {
    todo!()
}

// Filler lines so a citation can exceed the anti-gaming span cap while its
// line range stays inside the file.
// filler 3
// filler 4
// filler 5
// filler 6
// filler 7
// filler 8
// filler 9
// filler 10
// filler 11
// filler 12
";

fn citation(file: &str, line: u32, snippet: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: line,
        end_line: line,
        snippet: snippet.to_owned(),
    }
}

fn operation_citation() -> Citation {
    citation(
        "sim/src/server.rs",
        5,
        "        .route(\"/api/runs\", get(get_runs).post(post_run))",
    )
}

fn handler_citation() -> Citation {
    citation(
        "sim/src/server.rs",
        9,
        "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary> {",
    )
}

fn setup() -> (tempfile::TempDir, CitationReader) {
    let dir = tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("sim/src")).expect("mkdir");
    fs::write(dir.path().join("sim/src/server.rs"), SERVER_RS).expect("write server");
    let reader = CitationReader::new(dir.path()).expect("reader");
    (dir, reader)
}

fn static_route(method: Method, path: &str) -> DiscoveredRoute {
    merge_discovered(&[Candidate {
        key: route_key(method, path),
        source: DiscoverySource::AdapterStatic,
        transport: Transport::Http,
    }])[0]
}

#[test]
fn accepts_valid_cited_route() {
    let (_dir, reader) = setup();
    let request =
        RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
            .expect("parse request");
    let result = register_route(&reader, &request, &[], &AnchorRules::empty())
        .expect("valid citation accepted");

    assert_eq!(result.candidate.key, route_key(Method::Post, "/api/runs"));
    assert_eq!(result.candidate.source, DiscoverySource::AgentRegistered);
    assert_eq!(result.candidate.transport, Transport::Http);
    assert_eq!(result.route.key, result.candidate.key);
    assert_eq!(result.route.source, DiscoverySource::AgentRegistered);
    assert_eq!(result.route.transport, Transport::Http);
    assert_eq!(result.route.evidence, Evidence::Cited);
    assert_eq!(result.route.gate, GateStatus::Pending);
    assert_eq!(result.task_id(), "route:POST /api/runs");
    assert_eq!(result.path, "/api/runs");
    assert_eq!(result.operation_citation, operation_citation());
    assert_eq!(result.handler_citation, None);
}

#[test]
fn method_parse_is_case_insensitive_and_canonicalizes_uppercase() {
    let request =
        RegisterRouteRequest::parse("post", "/api/runs", Transport::Http, operation_citation())
            .expect("lowercase method accepted");
    assert_eq!(request.method, Method::Post);
    assert_eq!(request.method.as_str(), "POST");
    assert_eq!(request.task_id(), "route:POST /api/runs");
}

#[test]
fn rejects_invalid_method_and_path() {
    assert!(matches!(
        RegisterRouteRequest::parse("FETCH", "/api/runs", Transport::Http, operation_citation()),
        Err(RegisterRouteError::InvalidMethod { ref value }) if value == "FETCH"
    ));
    assert!(matches!(
        RegisterRouteRequest::parse("", "/api/runs", Transport::Http, operation_citation()),
        Err(RegisterRouteError::InvalidMethod { .. })
    ));

    for bad_path in ["api/runs", "", "/api runs", "/api/runs\n", " /api/runs"] {
        assert!(
            matches!(
                RegisterRouteRequest::parse("GET", bad_path, Transport::Http, operation_citation()),
                Err(RegisterRouteError::InvalidPath { .. })
            ),
            "path {bad_path:?} should be rejected"
        );
    }

    // A raw request built without `parse` is still validated at register time.
    let raw = RegisterRouteRequest::new(
        Method::Get,
        "api/runs",
        Transport::Http,
        operation_citation(),
    );
    assert!(matches!(
        validate_and_check_duplicates(&raw, &[]),
        Err(RegisterRouteError::InvalidPath { .. })
    ));
}

#[test]
fn rejects_invalid_citations() {
    let (_dir, reader) = setup();

    // Snippet mismatch.
    let bad_snippet = RegisterRouteRequest::new(
        Method::Post,
        "/api/runs",
        Transport::Http,
        citation(
            "sim/src/server.rs",
            5,
            ".route(\"/api/runs\", get(get_runs))",
        ),
    );
    match register_route(&reader, &bad_snippet, &[], &AnchorRules::empty()) {
        Err(RegisterRouteError::CitationFailed {
            which: CitedElement::Operation,
            drop_reason: DropReason::SnippetMismatch,
            failure: Some(CitationFailure::SnippetMismatch { .. }),
        }) => {}
        other => panic!("expected snippet mismatch, got {other:?}"),
    }

    // Anchor mismatch: a handler line does not anchor the route declaration.
    let wrong_anchor = RegisterRouteRequest::new(
        Method::Post,
        "/api/runs",
        Transport::Http,
        handler_citation(),
    );
    assert!(matches!(
        register_route(&reader, &wrong_anchor, &[], &AnchorRules::empty()),
        Err(RegisterRouteError::CitationFailed {
            which: CitedElement::Operation,
            drop_reason: DropReason::AnchorMismatch,
            ..
        })
    ));

    // Absolute citation path is rejected by repo confinement (rule 1).
    let absolute = RegisterRouteRequest::new(
        Method::Post,
        "/api/runs",
        Transport::Http,
        citation("/etc/passwd", 1, "root:x:0:0:root:/root:/bin/bash"),
    );
    assert!(matches!(
        register_route(&reader, &absolute, &[], &AnchorRules::empty()),
        Err(RegisterRouteError::CitationFailed {
            which: CitedElement::Operation,
            drop_reason: DropReason::FileMissing,
            failure: Some(CitationFailure::AbsolutePath { .. }),
        })
    ));

    // Missing file.
    let missing = RegisterRouteRequest::new(
        Method::Post,
        "/api/runs",
        Transport::Http,
        citation(
            "sim/src/missing.rs",
            1,
            ".route(\"/api/runs\", get(get_runs))",
        ),
    );
    assert!(matches!(
        register_route(&reader, &missing, &[], &AnchorRules::empty()),
        Err(RegisterRouteError::CitationFailed {
            drop_reason: DropReason::FileMissing,
            ..
        })
    ));

    // Span cap violation (rule 2): 16-line range on a 24-line file.
    let wide = RegisterRouteRequest::new(
        Method::Post,
        "/api/runs",
        Transport::Http,
        Citation {
            file: "sim/src/server.rs".to_owned(),
            start_line: 2,
            end_line: 18,
            snippet: "x".to_owned(),
        },
    );
    assert!(matches!(
        register_route(&reader, &wide, &[], &AnchorRules::empty()),
        Err(RegisterRouteError::CitationFailed {
            drop_reason: DropReason::SpanTooWide,
            ..
        })
    ));
}

#[test]
fn verifies_optional_handler_citation() {
    let (_dir, reader) = setup();
    let request =
        RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
            .expect("parse")
            .with_handler_citation(handler_citation());
    let result = register_route(&reader, &request, &[], &AnchorRules::empty())
        .expect("handler citation accepted");
    assert_eq!(result.handler_citation, Some(handler_citation()));

    let bad_handler = request.clone().with_handler_citation(citation(
        "sim/src/server.rs",
        9,
        "async fn post_run()",
    ));
    assert!(matches!(
        register_route(&reader, &bad_handler, &[], &AnchorRules::empty()),
        Err(RegisterRouteError::CitationFailed {
            which: CitedElement::Handler,
            drop_reason: DropReason::SnippetMismatch,
            ..
        })
    ));
}

#[test]
fn refuses_to_override_deterministic_route() {
    let (_dir, reader) = setup();
    let existing = vec![static_route(Method::Post, "/api/runs")];
    let request =
        RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
            .expect("parse");

    assert!(matches!(
        register_route(&reader, &request, &existing, &AnchorRules::empty()),
        Err(RegisterRouteError::OverridesDeterministicRoute {
            method: Method::Post,
            ref path,
            existing_transport: Transport::Http,
        }) if path == "/api/runs"
    ));

    // Same canonical path with a differently named placeholder is the same
    // route identity and is refused as well. The duplicate check runs
    // before citation verification, so the override error is returned even
    // though the citation does not match the repo path text.
    let existing_placeholder = vec![static_route(Method::Get, "/api/runs/{id}")];
    let request_placeholder = RegisterRouteRequest::new(
        Method::Get,
        "/api/runs/{run_id}",
        Transport::Http,
        citation(
            "sim/src/server.rs",
            6,
            "        .route(\"/api/runs/{id}\", get(get_run))",
        ),
    );
    assert!(matches!(
        register_route(
            &reader,
            &request_placeholder,
            &existing_placeholder,
            &AnchorRules::empty()
        ),
        Err(RegisterRouteError::OverridesDeterministicRoute { .. })
    ));

    // Trailing slash is the same canonical route.
    let trailing = RegisterRouteRequest::new(
        Method::Post,
        "/api/runs/",
        Transport::Http,
        operation_citation(),
    );
    assert!(matches!(
        register_route(&reader, &trailing, &existing, &AnchorRules::empty()),
        Err(RegisterRouteError::OverridesDeterministicRoute { .. })
    ));
}

#[test]
fn allows_agent_registered_when_no_deterministic_route_exists() {
    let (_dir, reader) = setup();
    // A deterministic route exists for a *different* method/key.
    let existing = vec![static_route(Method::Get, "/api/runs")];
    let request =
        RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
            .expect("parse");
    let result = register_route(&reader, &request, &existing, &AnchorRules::empty())
        .expect("agent route allowed");
    assert_eq!(result.route.source, DiscoverySource::AgentRegistered);

    // Re-registering the same agent route is a structured duplicate error.
    let mut with_agent = existing;
    with_agent.push(result.route);
    assert!(matches!(
        register_route(&reader, &request, &with_agent, &AnchorRules::empty()),
        Err(RegisterRouteError::DuplicateAgentRegisteredRoute { .. })
    ));
}

#[test]
fn accepts_pre_verified_results_and_rejects_dropped_ones() {
    let (_dir, reader) = setup();
    let request =
        RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
            .expect("parse");
    let verification = verify_route_citations(&reader, &request, &AnchorRules::empty());
    assert!(verification.operation_kept());
    assert_eq!(verification.task_id(), "route:POST /api/runs");
    assert_eq!(verification.operation_citation(), &operation_citation());
    assert_eq!(verification.handler_citation(), None);
    assert!(verification.handler().is_none());
    assert!(verification.handler_passed());
    let result =
        register_verified_route(&request, &[], &verification).expect("pre-verified route accepted");
    assert_eq!(result.route.source, DiscoverySource::AgentRegistered);

    let bad = RegisterRouteRequest::new(
        Method::Post,
        "/api/runs",
        Transport::Http,
        citation("sim/src/server.rs", 5, "not the snippet"),
    );
    let dropped = verify_route_citations(&reader, &bad, &AnchorRules::empty());
    assert!(!dropped.operation_kept());
    assert!(matches!(
        register_verified_route(&bad, &[], &dropped),
        Err(RegisterRouteError::CitationFailed {
            which: CitedElement::Operation,
            drop_reason: DropReason::SnippetMismatch,
            ..
        })
    ));
}

#[test]
fn rejects_verification_bound_to_a_different_request() {
    let (_dir, reader) = setup();
    let request =
        RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
            .expect("parse");
    let verification = verify_route_citations(&reader, &request, &AnchorRules::empty());

    // Different path: task id mismatch.
    let other_path = RegisterRouteRequest::new(
        Method::Post,
        "/api/other",
        Transport::Http,
        operation_citation(),
    );
    assert!(matches!(
        register_verified_route(&other_path, &[], &verification),
        Err(RegisterRouteError::VerificationMismatch {
            field: "task_id",
            ..
        })
    ));

    // Different method: task id mismatch.
    let other_method = RegisterRouteRequest::new(
        Method::Get,
        "/api/runs",
        Transport::Http,
        operation_citation(),
    );
    assert!(matches!(
        register_verified_route(&other_method, &[], &verification),
        Err(RegisterRouteError::VerificationMismatch {
            field: "task_id",
            ..
        })
    ));

    // Same method and path, different operation citation.
    let other_citation = RegisterRouteRequest::new(
        Method::Post,
        "/api/runs",
        Transport::Http,
        citation(
            "sim/src/server.rs",
            5,
            "        .route(\"/api/runs\", get(get_runs))",
        ),
    );
    assert!(matches!(
        register_verified_route(&other_citation, &[], &verification),
        Err(RegisterRouteError::VerificationMismatch {
            field: "operation_citation",
            ..
        })
    ));

    // Verification produced without a handler citation cannot register a
    // request that carries one.
    let with_handler = request.clone().with_handler_citation(handler_citation());
    assert!(matches!(
        register_verified_route(&with_handler, &[], &verification),
        Err(RegisterRouteError::VerificationMismatch {
            field: "handler_citation",
            ..
        })
    ));

    // The matching request still registers.
    assert!(register_verified_route(&request, &[], &verification).is_ok());
}

#[test]
fn core_merge_gives_deterministic_adapter_precedence_over_fallback() {
    let (_dir, reader) = setup();
    let request =
        RegisterRouteRequest::parse("POST", "/api/runs", Transport::Http, operation_citation())
            .expect("parse");
    let fallback =
        register_route(&reader, &request, &[], &AnchorRules::empty()).expect("register fallback");

    let static_claim = Candidate {
        key: route_key(Method::Post, "/api/runs"),
        source: DiscoverySource::AdapterStatic,
        transport: Transport::Http,
    };
    for claims in [
        vec![fallback.candidate, static_claim],
        vec![static_claim, fallback.candidate],
    ] {
        let merged = merge_discovered(&claims);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].source, DiscoverySource::AdapterStatic);
        assert_eq!(merged[0].evidence, Evidence::Static);
        assert_eq!(merged[0].gate, GateStatus::Pending);
    }

    // Distinct keys from the fallback and an adapter both survive merge.
    let other = Candidate {
        key: route_key(Method::Get, "/health"),
        source: DiscoverySource::AdapterStatic,
        transport: Transport::Http,
    };
    let merged = merge_discovered(&[fallback.candidate, other]);
    assert_eq!(merged.len(), 2);
}

#[test]
fn error_display_is_human_readable() {
    let err = RegisterRouteError::InvalidMethod {
        value: "FETCH".to_owned(),
    };
    assert!(err.to_string().contains("FETCH"));

    let override_err = RegisterRouteError::OverridesDeterministicRoute {
        method: Method::Post,
        path: "/api/runs".to_owned(),
        existing_transport: Transport::Http,
    };
    let text = override_err.to_string();
    assert!(text.contains("POST /api/runs"));
    assert!(text.contains("register-route"));

    let citation_err = RegisterRouteError::CitationFailed {
        which: CitedElement::Operation,
        drop_reason: DropReason::AnchorMismatch,
        failure: Some(CitationFailure::AnchorMismatch),
    };
    assert!(
        citation_err
            .to_string()
            .contains("operation citation failed")
    );

    let mismatch_err = RegisterRouteError::VerificationMismatch {
        field: "task_id",
        expected: "route:POST /api/runs".to_owned(),
        actual: "route:GET /api/runs".to_owned(),
    };
    let text = mismatch_err.to_string();
    assert!(text.contains("task_id"));
    assert!(text.contains("route:POST /api/runs"));
}
