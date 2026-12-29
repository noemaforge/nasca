use super::*;
use crate::core::fragment::ParameterDraft;

#[test]
fn all_commented_plan_still_validates_invalid_auth_header() {
    let mut post = route(
        Method::Post,
        "/api/runs",
        Vec::new(),
        None,
        BTreeMap::from([response_inline(BTreeMap::new(), "201")]),
    );
    post.security = Some(SecurityDraft {
        scheme: "api_key".to_owned(),
        name: "gateKey".to_owned(),
        header_name: Some("Bad Header".to_owned()),
        citation: citation(),
        location: None,
        cookie_name: None,
    });
    let err = generate_probe_plan(&[post], &BTreeMap::new()).expect_err("invalid header");
    assert!(
        err.to_string().contains("invalid auth header name"),
        "{err}"
    );

    // A valid all-commented plan (ready_steps == 0) still succeeds.
    let mut valid = route(
        Method::Post,
        "/api/runs",
        Vec::new(),
        None,
        BTreeMap::from([response_inline(BTreeMap::new(), "201")]),
    );
    valid.security = Some(SecurityDraft {
        scheme: "api_key".to_owned(),
        name: "gateKey".to_owned(),
        header_name: Some("X-Gate-Key".to_owned()),
        citation: citation(),
        location: None,
        cookie_name: None,
    });
    let generated = generate_probe_plan(&[valid], &BTreeMap::new()).expect("valid skeleton");
    assert_eq!(generated.ready_steps, 0);
    assert_eq!(generated.commented_steps, 1);
    assert!(generated.auth_configured);
}
#[test]
fn auth_block_maps_bearer_api_key_and_none() {
    let base_route = || {
        route(
            Method::Get,
            "/api/runs",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        )
    };
    let schemas = BTreeMap::new();

    let mut bearer = base_route();
    bearer.security = Some(SecurityDraft {
        scheme: "bearer".to_owned(),
        name: "operatorPasscode".to_owned(),
        header_name: None,
        citation: citation(),
        location: None,
        cookie_name: None,
    });
    let generated = generate_probe_plan(&[bearer], &schemas).expect("bearer");
    assert!(generated.auth_configured);
    assert!(
        generated.toml.contains(
            "[auth]\nheader = \"Authorization\"\nvalue = \"Bearer ${NASCA_PROBE_TOKEN}\""
        )
    );

    let mut api_key = base_route();
    api_key.security = Some(SecurityDraft {
        scheme: "api_key".to_owned(),
        name: "operatorPasscode".to_owned(),
        header_name: Some("X-API-Key".to_owned()),
        citation: citation(),
        location: None,
        cookie_name: None,
    });
    let generated = generate_probe_plan(&[api_key], &schemas).expect("api key");
    assert!(
        generated
            .toml
            .contains("[auth]\nheader = \"X-API-Key\"\nvalue = \"${NASCA_PROBE_TOKEN}\"")
    );

    let mut named = base_route();
    named.security = Some(SecurityDraft {
        scheme: "api_key".to_owned(),
        name: "X-Scheme-Key".to_owned(),
        header_name: None,
        citation: citation(),
        location: None,
        cookie_name: None,
    });
    let generated = generate_probe_plan(&[named], &schemas).expect("named api key");
    assert!(generated.toml.contains("header = \"X-Scheme-Key\""));

    let generated = generate_probe_plan(&[base_route()], &schemas).expect("no auth");
    assert!(!generated.auth_configured);
    assert!(!generated.toml.contains("[auth]"));
}
#[test]
fn generation_is_deterministic_deduped_and_orders_providers_first() {
    let routes = vec![
        route(
            Method::Get,
            "/api/aa/{id}",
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
            "/api/aa/{id}",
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
            "/api/aa",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(
                BTreeMap::from([("id".to_owned(), scalar("id"))]),
                "200",
            )]),
        ),
    ];
    let first = generate_probe_plan(&routes, &BTreeMap::new()).expect("first");
    let second = generate_probe_plan(&routes, &BTreeMap::new()).expect("second");
    assert_eq!(first.toml, second.toml);
    assert_eq!(first.steps, 2);
    assert_eq!(first.ready_steps, 2);
    assert_eq!(first.commented_steps, 0);
    let plan = plan_from(&first);
    assert_eq!(plan.steps()[0].path, "/api/aa");
    assert_eq!(plan.steps()[0].save["aa_id"].path, "$.id");
    assert_eq!(plan.steps()[1].path, "/api/aa/{{aa_id}}");
}
#[test]
fn missing_schema_ref_and_empty_routes_are_errors() {
    let routes = vec![route(
        Method::Get,
        "/api/runs",
        Vec::new(),
        None,
        BTreeMap::from([response_ref("Missing", "200")]),
    )];
    let err = generate_probe_plan(&routes, &BTreeMap::new()).expect_err("missing schema");
    assert!(err.to_string().contains("unknown schema"), "{err}");

    let err = generate_probe_plan(&[], &BTreeMap::new()).expect_err("no routes");
    assert!(err.to_string().contains("no route operations"), "{err}");
}
#[test]
fn kindread_like_fixture_generates_every_safe_get_step() {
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
            properties: BTreeMap::from([
                ("id".to_owned(), scalar("id")),
                ("status".to_owned(), scalar("status")),
            ]),
            items: None,
        })),
    };
    let run_list = schema("RunList", BTreeMap::from([("items".to_owned(), items)]));
    let path_parameter = || {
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
        }]
    };
    let routes = vec![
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
        route(
            Method::Get,
            "/api/runs",
            Vec::new(),
            None,
            BTreeMap::from([response_ref("RunList", "200")]),
        ),
        route(
            Method::Get,
            "/api/runs/{id}/config",
            path_parameter(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Get,
            "/api/runs/{id}/metrics",
            path_parameter(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Post,
            "/api/runs",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "201")]),
        ),
        route(
            Method::Delete,
            "/api/runs/{id}",
            path_parameter(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &schema_map(&[run_list])).expect("generate");
    assert_eq!(generated.ready_steps, 4);
    assert_eq!(generated.commented_steps, 2);
    let plan = plan_from(&generated);
    let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "/api/runs",
            "/api/runs/{{run_id}}/config",
            "/api/runs/{{run_id}}/metrics",
            "/healthz",
        ]
    );
    assert_eq!(plan.steps()[0].save["run_id"].path, "$.items[0].id");

    // State-changing POST and DELETE steps are emitted commented out with
    // the chain variable available for the DELETE path.
    assert!(
        generated
            .toml
            .contains("# Inactive by default: POST changes server state.")
    );
    assert!(
        generated
            .toml
            .contains("# Inactive by default: DELETE changes server state.")
    );
    assert!(generated.toml.contains("# path = \"/api/runs/{{run_id}}\""));
    assert!(generated.toml.contains("# expect_status = [201]"));
}
#[test]
fn custom_base_url_is_still_localhost_only() {
    let routes = vec![route(
        Method::Get,
        "/healthz",
        Vec::new(),
        None,
        BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
    )];
    let generated =
        generate_probe_plan_with_base_url(&routes, &BTreeMap::new(), "http://127.0.0.1:9999")
            .expect("localhost override");
    assert!(
        generated
            .toml
            .contains("base_url = \"http://127.0.0.1:9999\"")
    );

    let err =
        generate_probe_plan_with_base_url(&routes, &BTreeMap::new(), "http://example.com:8080")
            .expect_err("remote refused");
    assert!(err.to_string().contains("remote probe host"), "{err}");
}
