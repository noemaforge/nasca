use std::fs;
use std::path::PathBuf;

use super::*;
use crate::core::evidence::{ElementKind, Evidence};
use crate::io::citation_reader::{AnchorTarget, CitationReader, ElementRequest};
use tempfile::tempdir;

fn citation(file: &str, line: u32, snippet: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: line,
        end_line: line,
        snippet: snippet.to_owned(),
    }
}

fn route(method: Method, path: &str) -> AdapterRoute {
    AdapterRoute::new(
        method,
        path,
        Transport::Http,
        citation("src/lib.rs", 1, "decl"),
        citation("src/lib.rs", 2, "handler"),
    )
}

/// Local adapter detecting on a marker file and returning fixed payloads.
struct TestAdapter {
    id: &'static str,
    marker: &'static str,
    routes: Vec<AdapterRoute>,
    schemas: Vec<AdapterSchema>,
    exclusions: Vec<AdapterExclusion>,
    title: Option<String>,
    version: Option<String>,
    statuses: &'static [(u16, &'static [&'static str])],
    markers: &'static [&'static str],
}

impl TestAdapter {
    fn detecting(id: &'static str, marker: &'static str) -> Self {
        Self {
            id,
            marker,
            routes: Vec::new(),
            schemas: Vec::new(),
            exclusions: Vec::new(),
            title: None,
            version: None,
            statuses: &[],
            markers: &[],
        }
    }
}

impl FrameworkAdapter for TestAdapter {
    fn id(&self) -> &'static str {
        self.id
    }

    fn detect(&self, repo: &Path) -> bool {
        repo.join(self.marker).is_file()
    }

    fn discover(
        &self,
        _repo: &Path,
        _includes: &[GlobPattern],
    ) -> Result<AdapterDiscovery, AdapterError> {
        Ok(AdapterDiscovery {
            routes: self.routes.clone(),
            schemas: self.schemas.clone(),
            exclusions: self.exclusions.clone(),
            title: self.title.clone(),
            version: self.version.clone(),
        })
    }

    fn status_symbols(&self, code: u16) -> &'static [&'static str] {
        self.statuses
            .iter()
            .find(|(candidate, _)| *candidate == code)
            .map_or(&[], |(_, symbols)| *symbols)
    }

    fn implicit_ok_markers(&self) -> &'static [&'static str] {
        self.markers
    }
}

fn repo_with_markers(markers: &[&str]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().expect("tempdir");
    for marker in markers {
        fs::write(dir.path().join(marker), "").expect("write marker");
    }
    let path = dir.path().to_path_buf();
    (dir, path)
}

#[test]
fn trait_is_object_safe_and_builtin_adapters_implement_it() {
    fn takes_object_safe(_adapter: &dyn FrameworkAdapter) {}

    let adapters: [Box<dyn FrameworkAdapter>; 7] = [
        Box::new(RustAxumAdapter),
        Box::new(PythonHaAdapter),
        Box::new(AiohttpAdapter),
        Box::new(ExpressAdapter),
        Box::new(FastApiAdapter),
        Box::new(GoAdapter),
        Box::new(BloodAdapter),
    ];
    let ids: Vec<&'static str> = adapters.iter().map(|adapter| adapter.id()).collect();
    assert_eq!(
        ids,
        [
            "rust-axum",
            "python-ha",
            "python-aiohttp",
            "express",
            "fastapi",
            "go",
            "blood"
        ]
    );
    for adapter in &adapters {
        takes_object_safe(adapter.as_ref());
        // Trait methods are callable through the trait object.
        let _ = adapter.status_symbols(200);
        let _ = adapter.implicit_ok_markers();
    }
}

#[test]
fn registry_registers_builtins_in_deterministic_order() {
    let registry = AdapterRegistry::with_builtin_adapters();
    assert_eq!(
        registry.adapter_ids(),
        [
            "rust-axum",
            "python-ha",
            "python-aiohttp",
            "express",
            "fastapi",
            "go",
            "blood"
        ]
    );
    assert_eq!(registry.iter().count(), 7);
}

#[test]
fn registry_rejects_duplicate_adapter_ids() {
    let mut registry = AdapterRegistry::new();
    registry
        .register(Box::new(TestAdapter::detecting("test-a", "a.marker")))
        .expect("first registration");
    let err = registry
        .register(Box::new(TestAdapter::detecting("test-a", "other.marker")))
        .expect_err("duplicate id rejected");
    assert!(err.to_string().contains("test-a"));
    assert_eq!(registry.adapter_ids(), ["test-a"]);
}

#[test]
fn registry_detects_and_runs_only_detected_adapters_in_order() {
    let mut registry = AdapterRegistry::new();
    registry
        .register(Box::new(TestAdapter::detecting("test-a", "a.marker")))
        .expect("register a");
    registry
        .register(Box::new(TestAdapter::detecting("test-b", "b.marker")))
        .expect("register b");

    let (_dir, repo) = repo_with_markers(&["b.marker"]);
    assert_eq!(registry.detect_all(&repo), ["test-b"]);
    let result = registry.discover(&repo, &[]).expect("discover");
    assert_eq!(result.adapters_used, ["test-b"]);

    let (_dir, repo) = repo_with_markers(&["a.marker", "b.marker"]);
    assert_eq!(registry.detect_all(&repo), ["test-a", "test-b"]);
    let result = registry.discover(&repo, &[]).expect("discover");
    assert_eq!(result.adapters_used, ["test-a", "test-b"]);

    let (_dir, repo) = repo_with_markers(&["c.marker"]);
    assert!(registry.detect_all(&repo).is_empty());
    let result = registry
        .discover(&repo, &[])
        .expect("discover with no detection");
    assert!(result.adapters_used.is_empty());
    assert!(result.routes.is_empty());
    assert!(result.schemas.is_empty());
}

#[test]
fn registry_keeps_first_adapter_metadata_seed_per_field() {
    let mut registry = AdapterRegistry::new();
    let mut first = TestAdapter::detecting("test-a", "a.marker");
    first.title = Some("First API".to_owned());
    let mut second = TestAdapter::detecting("test-b", "b.marker");
    second.title = Some("Second API".to_owned());
    second.version = Some("2.0.0".to_owned());
    registry.register(Box::new(first)).expect("register a");
    registry.register(Box::new(second)).expect("register b");
    let (_dir, repo) = repo_with_markers(&["a.marker", "b.marker"]);
    let result = registry.discover(&repo, &[]).expect("discover");
    // Fields merge independently, first adapter in registration order wins.
    assert_eq!(result.title.as_deref(), Some("First API"));
    assert_eq!(result.version.as_deref(), Some("2.0.0"));
}

#[test]
fn registry_merges_duplicate_routes_without_double_count() {
    let first = TestAdapter {
        routes: vec![
            route(Method::Post, "/api/runs/{id}"),
            route(Method::Get, "/health"),
        ],
        ..TestAdapter::detecting("test-a", "a.marker")
    };
    // Same canonical route with a different placeholder spelling and a
    // higher transport rank, plus a same-transport duplicate claim.
    let mut duplicate = route(Method::Post, "/api/runs/:id");
    duplicate.transport = Transport::Sse;
    let second = TestAdapter {
        routes: vec![duplicate, route(Method::Post, "/api/runs/{id}")],
        ..TestAdapter::detecting("test-b", "b.marker")
    };

    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(first)).expect("register a");
    registry.register(Box::new(second)).expect("register b");
    let (_dir, repo) = repo_with_markers(&["a.marker", "b.marker"]);

    let result = registry.discover(&repo, &[]).expect("discover");
    assert_eq!(result.adapters_used, ["test-a", "test-b"]);

    // One canonical route per (Method, Path): no double count, canonical
    // order (GET before POST).
    assert_eq!(result.routes.len(), 2);
    assert_eq!(result.routes[0].merged.key.method, Method::Get);
    assert_eq!(result.routes[0].claim.path, "/health");
    assert_eq!(result.routes[1].merged.key.method, Method::Post);

    // The transport tie-break picks `Http` over `Sse`, and the winning
    // claim comes from the first adapter in registration order.
    let post = &result.routes[1];
    assert_eq!(post.merged.transport, Transport::Http);
    assert_eq!(post.merged.source, DiscoverySource::AdapterStatic);
    assert_eq!(post.merged.evidence, Evidence::Static);
    assert_eq!(post.claim.path, "/api/runs/{id}");
    assert_eq!(
        post.claim.operation_citation,
        citation("src/lib.rs", 1, "decl")
    );

    // The merged candidates reproduce the core merge for downstream use.
    assert_eq!(
        result.candidates(),
        merge_discovered(&result.candidates())
            .into_iter()
            .map(|merged| Candidate {
                key: merged.key,
                source: merged.source,
                transport: merged.transport,
            })
            .collect::<Vec<_>>()
    );
    assert_eq!(
        result.merged_routes(),
        result.routes.iter().map(|r| r.merged).collect::<Vec<_>>()
    );
}

#[test]
fn registry_transport_rank_beats_registration_order_for_claim_attachment() {
    // First adapter claims the route as SSE; second claims the same
    // canonical route as HTTP. The core transport tie-break picks HTTP,
    // so the attached claim must come from the second adapter even though
    // registration order would prefer the first.
    let mut slow = route(Method::Post, "/api/runs/{id}");
    slow.transport = Transport::Sse;
    let first = TestAdapter {
        routes: vec![slow],
        ..TestAdapter::detecting("test-a", "a.marker")
    };
    let fast = route(Method::Post, "/api/runs/:id");
    let second = TestAdapter {
        routes: vec![fast],
        ..TestAdapter::detecting("test-b", "b.marker")
    };

    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(first)).expect("register a");
    registry.register(Box::new(second)).expect("register b");
    let (_dir, repo) = repo_with_markers(&["a.marker", "b.marker"]);

    let result = registry.discover(&repo, &[]).expect("discover");
    assert_eq!(result.routes.len(), 1);
    let merged = &result.routes[0];
    assert_eq!(merged.merged.transport, Transport::Http);
    assert_eq!(merged.claim.transport, Transport::Http);
    assert_eq!(merged.claim.path, "/api/runs/:id");
}

#[test]
fn registry_dedups_schemas_and_exclusions_first_adapter_wins() {
    let first = TestAdapter {
        schemas: vec![AdapterSchema::new(
            "RunSummary",
            SourceKind::DeterministicStatic,
            citation("src/a.rs", 1, "pub struct RunSummary {"),
        )],
        exclusions: vec![AdapterExclusion::new(
            Method::Get,
            "/internal/{id}",
            "non-api",
        )],
        ..TestAdapter::detecting("test-a", "a.marker")
    };
    let second = TestAdapter {
        schemas: vec![
            AdapterSchema::new(
                "RunSummary",
                SourceKind::DeterministicStatic,
                citation("src/b.rs", 1, "pub struct RunSummary {"),
            ),
            AdapterSchema::new(
                "CreateRunRequest",
                SourceKind::DeterministicStatic,
                citation("src/b.rs", 5, "pub struct CreateRunRequest {"),
            ),
        ],
        exclusions: vec![
            // Canonical placeholder equivalent of `/internal/{id}`:
            // deduped by route key.
            AdapterExclusion::new(Method::Get, "/internal/:id", "duplicate"),
            AdapterExclusion::new(Method::Get, "/other", "non-api"),
        ],
        ..TestAdapter::detecting("test-b", "b.marker")
    };

    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(first)).expect("register a");
    registry.register(Box::new(second)).expect("register b");
    let (_dir, repo) = repo_with_markers(&["a.marker", "b.marker"]);

    let result = registry.discover(&repo, &[]).expect("discover");
    let schema_names: Vec<&str> = result
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    assert_eq!(schema_names, ["RunSummary", "CreateRunRequest"]);
    assert_eq!(result.schemas[0].declaration_span.file, "src/a.rs");
    assert_eq!(
        result.schemas[0].discovery_source,
        DiscoverySource::AdapterStatic
    );

    let excluded: Vec<(&Method, &str)> = result
        .exclusions
        .iter()
        .map(|exclusion| (&exclusion.method, exclusion.path.as_str()))
        .collect();
    assert_eq!(
        excluded,
        [(&Method::Get, "/internal/{id}"), (&Method::Get, "/other"),]
    );
}

#[test]
fn registry_rejects_invalid_adapter_emitted_paths() {
    let (_dir, repo) = repo_with_markers(&["r.marker"]);

    let bad_route = TestAdapter {
        routes: vec![route(Method::Get, "")],
        ..TestAdapter::detecting("test-a", "r.marker")
    };
    let mut registry = AdapterRegistry::new();
    registry
        .register(Box::new(bad_route))
        .expect("register bad route adapter");
    let err = registry
        .discover(&repo, &[])
        .expect_err("empty adapter route path rejected");
    assert!(err.to_string().contains("test-a"));
    assert!(err.to_string().contains("invalid route path"));

    let bad_relative = TestAdapter {
        routes: vec![route(Method::Get, "relative/path")],
        ..TestAdapter::detecting("bad-relative", "r.marker")
    };
    let mut registry = AdapterRegistry::new();
    registry
        .register(Box::new(bad_relative))
        .expect("register relative route adapter");
    assert!(
        registry.discover(&repo, &[]).is_err(),
        "relative adapter route path rejected"
    );

    let bad_exclusion = TestAdapter {
        exclusions: vec![AdapterExclusion::new(Method::Get, "", "non-api")],
        ..TestAdapter::detecting("bad-exclusion", "r.marker")
    };
    let mut registry = AdapterRegistry::new();
    registry
        .register(Box::new(bad_exclusion))
        .expect("register bad exclusion adapter");
    let err = registry
        .discover(&repo, &[])
        .expect_err("empty exclusion path rejected");
    assert!(err.to_string().contains("bad-exclusion"));
    assert!(err.to_string().contains("invalid exclusion path"));
}

#[test]
fn canonical_route_path_normalizes_placeholders_and_slashes() {
    assert_eq!(canonical_route_path("/api/runs"), "/api/runs");
    assert_eq!(canonical_route_path("/api/runs/"), "/api/runs");
    assert_eq!(canonical_route_path("//api//runs"), "/api/runs");
    assert_eq!(canonical_route_path("/"), "/");
    assert_eq!(canonical_route_path("///"), "/");
    assert_eq!(canonical_route_path("/api/runs/{id}"), "/api/runs/{}");
    assert_eq!(canonical_route_path("/api/runs/{run_id}"), "/api/runs/{}");
    assert_eq!(canonical_route_path("/api/runs/:id"), "/api/runs/{}");
    assert_eq!(canonical_route_path("/api/runs/:run_id"), "/api/runs/{}");
    assert_eq!(canonical_route_path("/api/runs/<id>"), "/api/runs/{}");
    assert_eq!(canonical_route_path("/api/runs/{id}/"), "/api/runs/{}");
    // `{}` itself is already canonical; non-placeholder segments stay.
    assert_eq!(canonical_route_path("/{}"), "/{}");
    assert_eq!(canonical_route_path("/api/v1/runs"), "/api/v1/runs");
    assert_eq!(canonical_route_path("/api/{a}/{b}"), "/api/{}/{}");
    // An empty `<>` is not a placeholder spelling and stays literal.
    assert_eq!(canonical_route_path("/x/<>"), "/x/<>");
    // Only simple-identifier placeholder names collapse; catch-all and
    // constrained spellings stay literal and distinct.
    assert_eq!(canonical_route_path("/files/{*rest}"), "/files/{*rest}");
    assert_eq!(
        canonical_route_path("/items/{id:[0-9]+}"),
        "/items/{id:[0-9]+}"
    );
    assert_eq!(canonical_route_path("/items/<int:id>"), "/items/<int:id>");
    assert_eq!(canonical_route_path("/items/{1id}"), "/items/{1id}");
    assert_eq!(canonical_route_path("/items/:id(\\d+)"), "/items/:id(\\d+)");
}

#[test]
fn route_path_identity_groups_canonical_forms() {
    let same = [
        "/api/runs/{id}",
        "/api/runs/{run_id}",
        "/api/runs/:id",
        "/api/runs/:runId",
        "/api/runs/<id>",
        "/api/runs/{id}/",
    ];
    let identities: Vec<u64> = same.iter().map(|path| route_path_identity(path)).collect();
    assert!(
        identities.iter().all(|id| *id == identities[0]),
        "canonical forms must share one identity: {identities:?}"
    );
    assert_ne!(route_path_identity("/api/runs"), identities[0]);
    assert_ne!(route_path_identity("/api/runs/{id}/config"), identities[0]);
    // `/` and `///` are both the root.
    assert_eq!(route_path_identity("/"), route_path_identity("///"));

    // Catch-all / constrained placeholders stay distinct from `{id}` and
    // from each other.
    assert_ne!(
        route_path_identity("/files/{*rest}"),
        route_path_identity("/files/{id}")
    );
    assert_ne!(
        route_path_identity("/items/{id:[0-9]+}"),
        route_path_identity("/items/{id}")
    );
    assert_ne!(
        route_path_identity("/items/{id:[0-9]+}"),
        route_path_identity("/items/{id:[a-z]+}")
    );
    assert_ne!(
        route_path_identity("/items/<int:id>"),
        route_path_identity("/items/{id}")
    );
}

#[test]
fn route_key_and_adapter_route_helpers_agree() {
    let claim = route(Method::Post, "/api/runs/{id}");
    assert_eq!(claim.route_key(), route_key(Method::Post, "/api/runs/{id}"));
    assert_eq!(claim.route_key(), route_key(Method::Post, "/api/runs/:id"));
    let candidate = claim.candidate();
    assert_eq!(candidate.key, claim.route_key());
    assert_eq!(candidate.source, DiscoverySource::AdapterStatic);
    assert_eq!(candidate.transport, Transport::Http);
    assert_eq!(claim.task_id(), "route:POST /api/runs/{id}");

    let schema = AdapterSchema::new(
        "RunSummary",
        SourceKind::DeterministicStatic,
        citation("src/a.rs", 1, "pub struct RunSummary {"),
    )
    .with_property_span("id", citation("src/a.rs", 2, "    pub id: String,"));
    assert_eq!(schema.task_id(), "schema:RunSummary");
    assert_eq!(schema.property_spans["id"].snippet, "    pub id: String,");
    assert_eq!(schema.discovery_source, DiscoverySource::AdapterStatic);
    let overridden = schema
        .clone()
        .with_discovery_source(DiscoverySource::AgentRegistered);
    assert_eq!(
        overridden.discovery_source,
        DiscoverySource::AgentRegistered
    );
    assert_eq!(schema.discovery_source, DiscoverySource::AdapterStatic);
}

#[test]
fn adapter_discovery_helpers() {
    let discovery = AdapterDiscovery {
        routes: vec![route(Method::Get, "/health")],
        schemas: vec![],
        exclusions: vec![],
        ..AdapterDiscovery::empty()
    };
    assert_eq!(discovery.candidates().len(), 1);
    assert_eq!(
        discovery.candidates()[0].key,
        route_key(Method::Get, "/health")
    );
    assert_eq!(AdapterDiscovery::empty(), AdapterDiscovery::default());
}

#[test]
fn validate_route_path_matches_app_rules() {
    assert!(validate_route_path("/api/runs").is_ok());
    assert!(validate_route_path("/").is_ok());
    assert!(validate_route_path("/api/runs/{id}").is_ok());
    for bad in ["", "api/runs", "/api runs", "/api/runs\n"] {
        assert!(validate_route_path(bad).is_err(), "{bad:?} must be invalid");
    }
}

#[test]
fn adapter_anchor_rules_expose_status_symbols_and_markers() {
    let adapter = TestAdapter {
        statuses: &[(404, &["StatusCode::NOT_FOUND", "HTTPStatus.NOT_FOUND"])],
        markers: &["Json(", "IntoResponse"],
        ..TestAdapter::detecting("test-rules", "r.marker")
    };
    let bound = AdapterAnchorRules::new(&adapter);
    assert_eq!(
        bound.status_symbols(404),
        ["StatusCode::NOT_FOUND", "HTTPStatus.NOT_FOUND"]
    );
    assert!(bound.status_symbols(200).is_empty());
    assert_eq!(bound.implicit_ok_markers(), ["Json(", "IntoResponse"]);

    let rules = bound.rules();
    assert_eq!(
        rules.status_symbols(404),
        ["StatusCode::NOT_FOUND", "HTTPStatus.NOT_FOUND"]
    );
    assert!(rules.status_symbols(500).is_empty());
    assert_eq!(rules.implicit_ok_markers(), ["Json(", "IntoResponse"]);
}

#[test]
fn registry_anchor_rules_union_status_symbols_and_concatenate_markers() {
    let first = TestAdapter {
        statuses: &[
            (200, &["StatusCode::OK"]),
            (404, &["StatusCode::NOT_FOUND"]),
        ],
        markers: &["Json(", "IntoResponse"],
        ..TestAdapter::detecting("test-a", "a.marker")
    };
    let second = TestAdapter {
        statuses: &[
            (404, &["StatusCode::NOT_FOUND", "HTTPStatus.NOT_FOUND"]),
            (418, &["HTTPStatus.IM_A_TEAPOT"]),
        ],
        markers: &["IntoResponse", "self.json("],
        ..TestAdapter::detecting("test-b", "b.marker")
    };
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(first)).expect("register a");
    registry.register(Box::new(second)).expect("register b");

    let combined = registry.anchor_rules();
    assert_eq!(combined.status_symbols(200), ["StatusCode::OK"]);
    assert_eq!(
        combined.status_symbols(404),
        ["StatusCode::NOT_FOUND", "HTTPStatus.NOT_FOUND"]
    );
    assert_eq!(combined.status_symbols(418), ["HTTPStatus.IM_A_TEAPOT"]);
    assert!(combined.status_symbols(500).is_empty());
    assert_eq!(
        combined.implicit_ok_markers(),
        ["Json(", "IntoResponse", "self.json("]
    );
    assert!(!combined.is_empty());

    let rules = combined.rules();
    assert_eq!(
        rules.status_symbols(404),
        ["StatusCode::NOT_FOUND", "HTTPStatus.NOT_FOUND"]
    );
    assert_eq!(
        rules.implicit_ok_markers(),
        ["Json(", "IntoResponse", "self.json("]
    );
}

#[test]
fn registry_anchor_rules_empty_policy_for_unsupported_frameworks() {
    let empty = AdapterRegistry::new().anchor_rules();
    assert!(empty.is_empty());
    assert!(empty.status_symbols(200).is_empty());
    assert!(empty.implicit_ok_markers().is_empty());
    assert!(empty.rules().status_symbols(404).is_empty());

    // The built-in registry unions rust-axum, python-ha, python-aiohttp,
    // express, fastapi, go, and blood tables in registration order.
    let builtins = AdapterRegistry::with_builtin_adapters().anchor_rules();
    assert_eq!(
        builtins.status_symbols(404),
        [
            "StatusCode::NOT_FOUND",
            "HTTPStatus.NOT_FOUND",
            "status.HTTP_404_NOT_FOUND",
            "http.StatusNotFound"
        ]
    );
    assert_eq!(
        builtins.status_symbols(200),
        [
            "StatusCode::OK",
            "HTTPStatus.OK",
            "status.HTTP_200_OK",
            "http.StatusOK"
        ]
    );
    assert_eq!(
        builtins.implicit_ok_markers(),
        [
            "Json(",
            "map(Json)",
            "IntoResponse",
            "(StatusCode::OK",
            "self.json(",
            "self.json_message(",
            "web.Response(",
            "web.json_response(",
            "res.json(",
            "res.send(",
            "res.status(200)",
            "res.end(",
            "res.sendStatus(200)",
            "JSONResponse(",
            "ORJSONResponse(",
            "PlainTextResponse(",
            "Response(",
            "return {",
            "return [",
            "return ",
            "w.Write(",
            "json.NewEncoder(",
            "json.Marshal(",
            "io.WriteString(w,",
            "fmt.Fprint(w,",
            "render.Render(",
            "render.JSON(",
            "render.Respond(",
            "render.RenderList(",
            "pprof.Handler(",
            "pprof.Index",
            "pprof.Profile",
            "pprof.Symbol",
            "pprof.Cmdline",
            "pprof.Trace",
            "expvar.Handler("
        ]
    );
}

#[test]
fn registry_anchor_rules_feed_the_citation_gate() {
    let dir = tempdir().expect("tempdir");
    fs::write(
        dir.path().join("server.py"),
        "def get(self):\n    return self.json({'ok': True})\n",
    )
    .expect("write server");
    let reader = CitationReader::new(dir.path()).expect("reader");

    // A status-200 citation anchored only by an adapter's implicit-OK
    // marker (`self.json(`) passes with the combined rules and fails
    // closed with the empty policy.
    let element = ElementRequest::new(
        "route:GET /api/health",
        ElementKind::StatusCode,
        "/responses/200",
        SourceKind::LlmDraft,
        crate::io::citation_reader::Citation {
            file: "server.py".to_owned(),
            start_line: 2,
            end_line: 2,
            snippet: "    return self.json({'ok': True})".to_owned(),
        },
        AnchorTarget::status_code(200),
    );

    let mut registry = AdapterRegistry::new();
    // Register a minimal local adapter to exercise custom-adapter
    // registration and the combined-rules path independently of the
    // built-in adapter tables.
    struct MarkerAdapter;
    impl FrameworkAdapter for MarkerAdapter {
        fn id(&self) -> &'static str {
            "marker"
        }
        fn detect(&self, _repo: &Path) -> bool {
            true
        }
        fn discover(
            &self,
            _repo: &Path,
            _includes: &[GlobPattern],
        ) -> Result<AdapterDiscovery, AdapterError> {
            Ok(AdapterDiscovery::empty())
        }
        fn status_symbols(&self, _code: u16) -> &'static [&'static str] {
            &[]
        }
        fn implicit_ok_markers(&self) -> &'static [&'static str] {
            &["self.json("]
        }
    }
    registry
        .register(Box::new(MarkerAdapter))
        .expect("register marker adapter");

    let combined = registry.anchor_rules();
    let kept = reader.verify_element_citation(&element, &combined.rules());
    assert!(kept.is_kept(), "combined marker must anchor 200: {kept:?}");

    let dropped =
        reader.verify_element_citation(&element, &AdapterRegistry::new().anchor_rules().rules());
    assert!(dropped.drop_record().is_some());
}

#[test]
fn adapter_anchor_rules_feed_the_citation_gate() {
    let dir = tempdir().expect("tempdir");
    fs::write(
        dir.path().join("server.rs"),
        "fn not_found() -> Response {\n    StatusCode::NOT_FOUND\n}\n",
    )
    .expect("write server");
    let reader = CitationReader::new(dir.path()).expect("reader");

    let adapter = TestAdapter {
        statuses: &[(404, &["StatusCode::NOT_FOUND"])],
        markers: &[],
        ..TestAdapter::detecting("test-rules", "r.marker")
    };
    let bound = AdapterAnchorRules::new(&adapter);

    let element = ElementRequest::new(
        "route:GET /missing",
        ElementKind::StatusCode,
        "/responses/404",
        SourceKind::LlmDraft,
        crate::io::citation_reader::Citation {
            file: "server.rs".to_owned(),
            start_line: 2,
            end_line: 2,
            snippet: "    StatusCode::NOT_FOUND".to_owned(),
        },
        AnchorTarget::status_code(404),
    );

    let kept = reader.verify_element_citation(&element, &bound.rules());
    assert!(kept.is_kept(), "adapter symbol must anchor 404: {kept:?}");

    // Without the adapter table the same citation fails closed.
    let dropped =
        reader.verify_element_citation(&element, &crate::io::citation_reader::AnchorRules::empty());
    assert!(dropped.drop_record().is_some());
}

#[test]
fn registry_discovery_errors_name_the_adapter() {
    struct FailingAdapter;
    impl FrameworkAdapter for FailingAdapter {
        fn id(&self) -> &'static str {
            "failing"
        }
        fn detect(&self, _repo: &Path) -> bool {
            true
        }
        fn discover(
            &self,
            _repo: &Path,
            _includes: &[GlobPattern],
        ) -> Result<AdapterDiscovery, AdapterError> {
            Err(AdapterError::new("scanner exploded"))
        }
        fn status_symbols(&self, _code: u16) -> &'static [&'static str] {
            &[]
        }
        fn implicit_ok_markers(&self) -> &'static [&'static str] {
            &[]
        }
    }

    let mut registry = AdapterRegistry::new();
    registry
        .register(Box::new(FailingAdapter))
        .expect("register");
    let (_dir, repo) = repo_with_markers(&[]);
    let err = registry.discover(&repo, &[]).expect_err("discover fails");
    assert!(err.to_string().contains("failing"));
    assert!(err.to_string().contains("scanner exploded"));
    assert_eq!(err.message(), err.to_string());
}
