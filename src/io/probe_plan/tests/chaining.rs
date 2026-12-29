use super::placeholders::path_parameter;
use super::*;
use crate::core::fragment::ParameterDraft;

#[test]
fn a_route_does_not_overlap_with_itself() {
    let id = ParameterDraft {
        schema_type: SchemaType::Integer,
        ..path_parameter("id")
    };
    let item = route(Method::Get, "/items/{id}", vec![id], None, BTreeMap::new());
    let known = |path: &str, excluded| KnownRoute {
        method: "GET".to_owned(),
        path: path.to_owned(),
        excluded,
    };
    let ready = |known_routes: Vec<KnownRoute>| {
        let options = NegativePlan {
            seed: 0,
            known_routes,
        };
        let routes = [item.clone()];
        let base_url = DEFAULT_PROBE_BASE_URL;
        generate_probe_plan_with_negatives(&routes, &BTreeMap::new(), base_url, Some(&options))
            .expect("plan")
            .ready_steps
    };
    let own = r"/items/:id(\d+)";
    assert_eq!(ready(vec![known(own, false)]), 1);
    assert_eq!(ready(vec![known(own, true), known(own, false)]), 1);
    assert_eq!(ready(vec![known(own, false), known("/items/:id", true)]), 0);
}
#[test]
fn headers_that_the_plan_sends_get_no_negative_step() {
    let header = |name: &str| ParameterDraft {
        name: name.to_owned(),
        location: ParameterLocation::Header,
        required: true,
        schema_type: SchemaType::String,
        format: None,
        description: None,
        pattern: None,
        constraints: crate::core::fragment::Constraints::default(),
        citation: citation(),
    };
    let mut secured = route(
        Method::Get,
        "/items",
        vec![header("x-api-key"), header("X-Trace")],
        None,
        BTreeMap::new(),
    );
    secured.security = Some(crate::core::fragment::SecurityDraft {
        scheme: "api_key".to_owned(),
        name: "key".to_owned(),
        header_name: Some("X-API-Key".to_owned()),
        citation: citation(),
        location: None,
        cookie_name: None,
    });
    let plan = generate_probe_plan_with_negatives(
        &[secured],
        &BTreeMap::new(),
        DEFAULT_PROBE_BASE_URL,
        Some(&NegativePlan::default()),
    )
    .expect("plan");
    let fields: BTreeSet<&str> = plan
        .probe_steps
        .iter()
        .filter_map(|step| Some(step.negative.as_ref()?.field.as_str()))
        .collect();
    assert_eq!(fields, BTreeSet::from(["X-Trace"]), "{}", plan.toml);
}
#[test]
fn overlapping_routes_are_recognised() {
    let known = |path: &str, excluded| super::KnownRoute {
        method: "GET".to_owned(),
        path: path.to_owned(),
        excluded,
    };
    for (route, takes) in [
        ("/items/{slug}", true),
        ("/items/:slug", true),
        ("/items/xabcd", true),
        ("/items/new", false),
        ("/items", false),
        ("/items/{a}/{b}", false),
        ("/*", true),
        ("/{*rest}", true),
        ("/items/{rest...}", true),
        ("/other/{*rest}", false),
        ("/{file:path}", true),
        ("/{$}", false),
        ("/{rest:.*}", true),
        ("/{rest:[^{}]+}", true),
        ("/{rest:[!-z]+}", true),
        ("/{rest:\\S+}", true),
        ("/{custom:thing}", true),
        ("/{rest:[\\w-/]+}", true),
        ("/{one:[^/]+}", false),
        ("/{one:[a-z0-9_-]+\\.x}", false),
        ("/{one:int}", false),
    ] {
        let route = known(route, false);
        assert_eq!(
            super::route_takes(&route, "/items/xabcd"),
            takes,
            "{route:?}"
        );
    }
    let nested = known("/users/me/{x}", false);
    assert!(super::route_takes(&nested, "/users/{{id}}/xabcd"));
    // A mounted router that could not be resolved.
    for (excluded, takes) in [(true, true), (false, false)] {
        let mount = known("/items/<mounted-router-unresolved>", excluded);
        assert_eq!(super::route_takes(&mount, "/items/a/b"), takes);
    }
}
#[test]
fn no_required_params_get_is_ready_with_save_hint() {
    let summary = schema(
        "RunSummary",
        BTreeMap::from([
            ("id".to_owned(), scalar("id")),
            ("seed".to_owned(), prop(SchemaType::Integer)),
        ]),
    );
    let routes = vec![
        route(
            Method::Get,
            "/api/runs",
            Vec::new(),
            None,
            BTreeMap::from([response_ref("RunSummary", "200")]),
        ),
        route(
            Method::Get,
            "/healthz",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(
                BTreeMap::from([("status".to_owned(), scalar("status"))]),
                "200",
            )]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &schema_map(&[summary])).expect("generate");
    assert!(
        generated
            .toml
            .contains("base_url = \"http://127.0.0.1:8080\"")
    );
    assert_eq!(generated.ready_steps, 2);
    assert_eq!(generated.commented_steps, 0);
    assert!(!generated.auth_configured);
    assert!(!generated.toml.contains("[auth]"));

    let plan = plan_from(&generated);
    assert_eq!(plan.steps().len(), 2);
    assert_eq!(plan.steps()[0].name, "get-api-runs");
    assert_eq!(plan.steps()[0].method, crate::io::probe_runner::Method::Get);
    assert_eq!(plan.steps()[0].path, "/api/runs");
    assert_eq!(plan.steps()[0].expect_status, vec![200]);
    assert_eq!(plan.steps()[0].save["run_id"].path, "$.id");
    assert_eq!(plan.steps()[1].name, "get-healthz");
}
#[test]
fn path_param_get_chains_from_list_endpoint_saving_id() {
    let items = PropertyDraft {
        constraints: crate::core::fragment::Constraints::default(),
        pattern: None,
        nullable: false,
        schema_type: SchemaType::Array,
        format: None,
        schema_ref: None,
        required: true,
        citation: citation(),
        description: None,
        properties: BTreeMap::new(),
        items: Some(Box::new(PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Object,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation(),
            description: None,
            properties: BTreeMap::from([("id".to_owned(), scalar("id"))]),
            items: None,
        })),
    };
    let list = schema("RunList", BTreeMap::from([("items".to_owned(), items)]));
    let routes = vec![
        route(
            Method::Get,
            "/api/runs/{id}/config",
            vec![ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "id".to_owned(),
                location: ParameterLocation::Path,
                required: true,
                schema_type: SchemaType::String,
                format: None,
                pattern: None,
                citation: citation(),
                description: None,
            }],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Get,
            "/api/runs",
            Vec::new(),
            None,
            BTreeMap::from([response_ref("RunList", "200")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &schema_map(&[list])).expect("generate");
    assert_eq!(generated.ready_steps, 2);
    assert_eq!(generated.commented_steps, 0);
    let plan = plan_from(&generated);
    assert_eq!(plan.steps()[0].path, "/api/runs");
    assert_eq!(plan.steps()[0].save["run_id"].path, "$.items[0].id");
    assert_eq!(plan.steps()[1].path, "/api/runs/{{run_id}}/config");
    assert_eq!(plan.steps()[1].expect_status, vec![200]);
}
#[test]
fn unchained_path_param_get_is_commented_with_todo() {
    let routes = vec![
        route(
            Method::Get,
            "/healthz",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Get,
            "/api/runs/{id}",
            vec![ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "id".to_owned(),
                location: ParameterLocation::Path,
                required: true,
                schema_type: SchemaType::String,
                format: None,
                pattern: None,
                citation: citation(),
                description: None,
            }],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    assert_eq!(generated.ready_steps, 1);
    assert_eq!(generated.commented_steps, 1);
    assert!(
        generated
            .toml
            .contains("# TODO: provide values for unresolved path parameter")
    );
    assert!(
        generated
            .toml
            .contains("# [[steps]]\n# name = \"get-api-runs-id\"")
    );
    assert!(generated.toml.contains("# path = \"/api/runs/{{run_id}}\""));
    let plan = plan_from(&generated);
    assert_eq!(plan.steps().len(), 1);
    assert_eq!(plan.steps()[0].path, "/healthz");
}
#[test]
fn required_query_parameter_keeps_get_commented() {
    let routes = vec![route(
        Method::Get,
        "/api/search",
        vec![ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "q".to_owned(),
            location: ParameterLocation::Query,
            required: true,
            schema_type: SchemaType::String,
            format: None,
            pattern: None,
            citation: citation(),
            description: None,
        }],
        None,
        BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
    )];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    assert_eq!(generated.ready_steps, 0);
    assert_eq!(generated.commented_steps, 1);
    assert!(generated.toml.contains("required parameters"));
    assert!(generated.toml.contains("q (query)"));
    assert!(generated.toml.contains("# [[steps]]"));
}
#[test]
fn mutating_steps_are_commented_with_body_and_documented_status() {
    let create = schema(
        "CreateRunRequest",
        BTreeMap::from([
            ("seed".to_owned(), prop(SchemaType::Integer)),
            ("dry_run".to_owned(), prop(SchemaType::Boolean)),
            ("name".to_owned(), scalar("name")),
            (
                "tags".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Array,
                    format: None,
                    schema_ref: None,
                    required: false,
                    citation: citation(),
                    description: None,
                    properties: BTreeMap::new(),
                    items: Some(Box::new(scalar("tag"))),
                },
            ),
            (
                "meta".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Object,
                    format: None,
                    schema_ref: None,
                    required: false,
                    citation: citation(),
                    description: None,
                    properties: BTreeMap::from([("note".to_owned(), scalar("note"))]),
                    items: None,
                },
            ),
        ]),
    );
    let routes = vec![
        route(
            Method::Get,
            "/healthz",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Post,
            "/api/runs",
            Vec::new(),
            Some(RequestBodyDraft {
                items: None,
                content_type: "application/json".to_owned(),
                required: false,
                schema_ref: Some("CreateRunRequest".to_owned()),
                properties: BTreeMap::new(),
                citation: citation(),
                description: None,
            }),
            BTreeMap::from([
                response_inline(BTreeMap::new(), "201"),
                response_inline(BTreeMap::new(), "400"),
                response_inline(BTreeMap::new(), "default"),
            ]),
        ),
        route(
            Method::Delete,
            "/api/runs",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "204")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &schema_map(&[create])).expect("generate");
    assert_eq!(generated.ready_steps, 1);
    assert_eq!(generated.commented_steps, 2);
    assert!(
        generated
            .toml
            .contains("# Inactive by default: POST changes server state.")
    );
    assert!(generated.toml.contains(
        "# json = { dry_run = false, meta = { note = \"\" }, name = \"\", seed = 0, tags = [] }"
    ));
    assert!(generated.toml.contains("# expect_status = [201]"));
    assert!(generated.toml.contains("# expect_status = [204]"));
    let plan = plan_from(&generated);
    assert_eq!(plan.steps().len(), 1);
    assert_eq!(plan.steps()[0].path, "/healthz");
}
#[test]
fn expect_status_maps_documented_2xx_and_range() {
    let routes = vec![
        route(
            Method::Get,
            "/a",
            Vec::new(),
            None,
            BTreeMap::from([
                response_inline(BTreeMap::new(), "201"),
                response_inline(BTreeMap::new(), "200"),
                response_inline(BTreeMap::new(), "404"),
                response_inline(BTreeMap::new(), "default"),
            ]),
        ),
        route(
            Method::Get,
            "/b",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "2XX")]),
        ),
        route(
            Method::Get,
            "/c",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "default")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    let plan = plan_from(&generated);
    assert_eq!(plan.steps()[0].expect_status, vec![200, 201]);
    assert_eq!(plan.steps()[1].expect_status, vec![200]);
    assert_eq!(plan.steps()[2].expect_status, vec![200]);
}
#[test]
fn expect_status_falls_back_to_200_for_error_only_routes() {
    let routes = vec![
        route(
            Method::Get,
            "/only-404",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "404")]),
        ),
        route(
            Method::Get,
            "/bad-request-default",
            Vec::new(),
            None,
            BTreeMap::from([
                response_inline(BTreeMap::new(), "400"),
                response_inline(BTreeMap::new(), "default"),
            ]),
        ),
        route(
            Method::Get,
            "/server-error",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "500")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    let plan = plan_from(&generated);
    assert_eq!(plan.steps().len(), 3);
    for step in plan.steps() {
        assert_eq!(
            step.expect_status,
            vec![200],
            "step {} must fall back to [200]",
            step.name
        );
    }
}
