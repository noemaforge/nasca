use super::*;
use crate::core::fragment::ParameterDraft;

pub(super) fn path_parameter(name: &str) -> ParameterDraft {
    ParameterDraft {
        constraints: crate::core::fragment::Constraints::default(),
        name: name.to_owned(),
        location: ParameterLocation::Path,
        required: true,
        schema_type: SchemaType::String,
        format: None,
        pattern: None,
        citation: citation(),
        description: None,
    }
}
fn provider(path: &str) -> RouteFragment {
    route(
        Method::Get,
        path,
        Vec::new(),
        None,
        BTreeMap::from([response_inline(
            BTreeMap::from([("id".to_owned(), scalar("id"))]),
            "200",
        )]),
    )
}
#[test]
fn hyphen_and_dot_placeholders_match_declared_parameters_with_or_without_drafts() {
    let routes = vec![
        provider("/api/users"),
        provider("/api/files"),
        route(
            Method::Get,
            "/api/users/{user-id}",
            vec![path_parameter("user-id")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Get,
            "/api/files/{file.name}",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    assert_eq!(generated.ready_steps, 4);
    assert_eq!(generated.commented_steps, 0);
    let plan = plan_from(&generated);
    let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
    assert!(paths.contains(&"/api/users/{{user_id}}"), "{paths:?}");
    assert!(paths.contains(&"/api/files/{{file_name}}"), "{paths:?}");
    let users = plan
        .steps()
        .iter()
        .find(|step| step.path == "/api/users")
        .expect("users provider step");
    assert_eq!(users.save["user_id"].path, "$.id");
    let files = plan
        .steps()
        .iter()
        .find(|step| step.path == "/api/files")
        .expect("files provider step");
    assert_eq!(files.save["file_id"].path, "$.id");
}
#[test]
fn placeholder_variable_collisions_within_route_get_unique_names() {
    let routes = vec![route(
        Method::Get,
        "/api/things/{a-b}/{a_b}",
        vec![path_parameter("a-b"), path_parameter("a_b")],
        None,
        BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
    )];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    assert_eq!(generated.ready_steps, 0);
    assert_eq!(generated.commented_steps, 1);
    assert!(
        generated
            .toml
            .contains("# path = \"/api/things/{{a_b}}/{{a_b_2}}\""),
        "{}",
        generated.toml
    );
    assert!(
        generated.toml.contains("{{a_b}}, {{a_b_2}}"),
        "{}",
        generated.toml
    );
}
#[test]
fn chain_collision_between_resource_id_and_user_id_placeholder() {
    let mut provider_route = provider("/api/users");
    provider_route.responses = BTreeMap::from([(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties: BTreeMap::from([
                ("id".to_owned(), scalar("id")),
                ("user_id".to_owned(), scalar("user_id")),
            ]),
            headers: BTreeMap::new(),
            citation: citation(),
            description: None,
            sse: None,
        },
    )]);
    let routes = vec![
        provider_route,
        route(
            Method::Get,
            "/api/users/{id}",
            vec![path_parameter("id")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Get,
            "/api/users/{user_id}",
            vec![path_parameter("user_id")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    assert_eq!(generated.ready_steps, 3);
    let plan = plan_from(&generated);
    let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
    assert!(paths.contains(&"/api/users/{{user_id}}"), "{paths:?}");
    assert!(paths.contains(&"/api/users/{{user_id_2}}"), "{paths:?}");
    let provider_step = plan
        .steps()
        .iter()
        .find(|step| step.path == "/api/users")
        .expect("provider step");
    assert_eq!(provider_step.save["user_id"].path, "$.id");
    assert_eq!(provider_step.save["user_id_2"].path, "$.user_id");
}
#[test]
fn parallel_routes_sharing_multi_id_provider_keep_distinct_saves() {
    let mut provider_route = provider("/api/widgets");
    provider_route.responses = BTreeMap::from([(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties: BTreeMap::from([
                ("id".to_owned(), scalar("id")),
                ("widget_id".to_owned(), scalar("widget_id")),
            ]),
            headers: BTreeMap::new(),
            citation: citation(),
            description: None,
            sse: None,
        },
    )]);
    let routes = vec![
        provider_route,
        route(
            Method::Get,
            "/api/widgets/{id}/parts",
            vec![path_parameter("id")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Get,
            "/api/widgets/{widget-id}/owner",
            vec![path_parameter("widget-id")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    assert_eq!(generated.ready_steps, 3);
    let plan = plan_from(&generated);
    let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
    assert!(
        paths.contains(&"/api/widgets/{{widget_id}}/parts"),
        "{paths:?}"
    );
    assert!(
        paths.contains(&"/api/widgets/{{widget_id_2}}/owner"),
        "{paths:?}"
    );
    let provider_step = plan
        .steps()
        .iter()
        .find(|step| step.path == "/api/widgets")
        .expect("provider step");
    assert_eq!(provider_step.save["widget_id"].path, "$.id");
    assert_eq!(provider_step.save["widget_id_2"].path, "$.widget_id");
}
#[test]
fn chosen_id_candidate_prefers_raw_or_sanitized_field_matches() {
    let mut users_provider = provider("/api/users");
    users_provider.responses = BTreeMap::from([(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties: BTreeMap::from([
                ("id".to_owned(), scalar("id")),
                ("user_id".to_owned(), scalar("user_id")),
            ]),
            headers: BTreeMap::new(),
            citation: citation(),
            description: None,
            sse: None,
        },
    )]);
    let mut accounts_provider = provider("/api/accounts");
    accounts_provider.responses = BTreeMap::from([(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties: BTreeMap::from([
                ("id".to_owned(), scalar("id")),
                ("account_id".to_owned(), scalar("account_id")),
            ]),
            headers: BTreeMap::new(),
            citation: citation(),
            description: None,
            sse: None,
        },
    )]);
    let routes = vec![
        users_provider,
        accounts_provider,
        route(
            Method::Get,
            "/api/users/{user-id}",
            vec![path_parameter("user-id")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Get,
            "/api/accounts/{account.id}",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    assert_eq!(generated.ready_steps, 4);
    let plan = plan_from(&generated);
    let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
    assert!(paths.contains(&"/api/users/{{user_id}}"), "{paths:?}");
    assert!(paths.contains(&"/api/accounts/{{account_id}}"), "{paths:?}");
    let users = plan
        .steps()
        .iter()
        .find(|step| step.path == "/api/users")
        .expect("users provider");
    assert_eq!(users.save["user_id"].path, "$.user_id");
    let accounts = plan
        .steps()
        .iter()
        .find(|step| step.path == "/api/accounts")
        .expect("accounts provider");
    assert_eq!(accounts.save["account_id"].path, "$.account_id");
}
#[test]
fn constrained_and_angle_and_colon_placeholders_extract_parameter_names() {
    let routes = vec![
        provider("/api/runs"),
        route(
            Method::Get,
            "/api/runs/{id:[0-9]+}",
            vec![path_parameter("id")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Get,
            "/api/runs/<int:id>/detail",
            vec![path_parameter("id")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Get,
            "/api/runs/:user-id/extra",
            vec![path_parameter("user-id")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    assert_eq!(generated.ready_steps, 4);
    assert_eq!(generated.commented_steps, 0);
    let plan = plan_from(&generated);
    let paths: Vec<&str> = plan.steps().iter().map(|step| step.path.as_str()).collect();
    assert!(paths.contains(&"/api/runs/{{run_id}}"), "{paths:?}");
    assert!(paths.contains(&"/api/runs/{{run_id}}/detail"), "{paths:?}");
    assert!(paths.contains(&"/api/runs/{{user_id}}/extra"), "{paths:?}");
    assert!(!generated.toml.contains("path = \"/api/runs/{id:[0-9]+}\""));
}
#[test]
fn catch_all_placeholders_force_steps_commented_with_unsupported_todo() {
    let routes = vec![
        provider("/api/files"),
        route(
            Method::Get,
            "/api/files/{*rest}",
            vec![path_parameter("rest")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
        route(
            Method::Get,
            "/api/files/<*tail>",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    assert_eq!(generated.ready_steps, 1);
    assert_eq!(generated.commented_steps, 2);
    assert_eq!(
        generated
            .toml
            .matches("TODO: unsupported path placeholder")
            .count(),
        2,
        "{}",
        generated.toml
    );
    assert!(generated.toml.contains("# path = \"/api/files/{{rest}}\""));
    assert!(generated.toml.contains("# path = \"/api/files/{{tail}}\""));
    assert!(!generated.toml.contains("path = \"/api/files/{*rest}\""));
    let plan = plan_from(&generated);
    assert_eq!(plan.steps().len(), 1);
    assert_eq!(plan.steps()[0].path, "/api/files");
}
#[test]
fn save_hints_come_only_from_success_responses() {
    let routes = vec![
        route(
            Method::Get,
            "/api/widgets",
            Vec::new(),
            None,
            BTreeMap::from([
                response_inline(BTreeMap::from([("id".to_owned(), scalar("id"))]), "default"),
                response_inline(BTreeMap::from([("id".to_owned(), scalar("id"))]), "404"),
            ]),
        ),
        route(
            Method::Get,
            "/api/broken",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(
                BTreeMap::from([("id".to_owned(), scalar("id"))]),
                "500",
            )]),
        ),
        route(
            Method::Get,
            "/api/okay",
            Vec::new(),
            None,
            BTreeMap::from([response_inline(
                BTreeMap::from([("id".to_owned(), scalar("id"))]),
                "2XX",
            )]),
        ),
        route(
            Method::Get,
            "/api/widgets/{id}",
            vec![path_parameter("id")],
            None,
            BTreeMap::from([response_inline(BTreeMap::new(), "200")]),
        ),
    ];
    let generated = generate_probe_plan(&routes, &BTreeMap::new()).expect("generate");
    assert_eq!(generated.ready_steps, 3);
    assert_eq!(generated.commented_steps, 1);
    assert!(
        generated
            .toml
            .contains("# TODO: provide values for unresolved path parameter"),
        "{}",
        generated.toml
    );
    let plan = plan_from(&generated);
    let widgets = plan
        .steps()
        .iter()
        .find(|step| step.path == "/api/widgets")
        .expect("widgets step");
    assert!(widgets.save.is_empty(), "{:?}", widgets.save);
    let broken = plan
        .steps()
        .iter()
        .find(|step| step.path == "/api/broken")
        .expect("broken step");
    assert!(broken.save.is_empty(), "{:?}", broken.save);
    let okay = plan
        .steps()
        .iter()
        .find(|step| step.path == "/api/okay")
        .expect("okay step");
    assert_eq!(okay.save["okay_id"].path, "$.id");
}
