use super::*;
use serde_json::json;
use std::time::Duration;

#[test]
fn default_options_are_bounded() {
    let options = RunOptions::default();
    assert_eq!(options.timeout, Duration::from_secs(10));
    assert_eq!(options.max_response_size, 1024 * 1024);
    assert!(!options.check_unauthenticated);
}
#[test]
fn ordered_chaining_with_auth_and_summary_sanitization() {
    let server = TestServer::start(3, |request, _| {
        match (request.method.as_str(), request.target.as_str()) {
            ("POST", "/api/runs") => ServerResponse::json(201, json!({"id": "run-42"})),
            ("GET", "/api/runs/run-42/config") => {
                ServerResponse::json(200, json!({"config": {"value": "cfg-secret"}}))
            }
            ("DELETE", "/api/runs/run-42") => ServerResponse::empty(204),
            _ => ServerResponse::json(404, json!({"error": "unexpected"})),
        }
    });
    let plan = make_plan(
        &server.base_url,
        r#"
[auth]
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "create-run"
method = "POST"
path = "/api/runs"
json = { seed = 42 }
expect_status = [200, 201]
save = { run_id = "$.id" }

[[steps]]
name = "get-run-config"
method = "GET"
path = "/api/runs/{{run_id}}/config"
expect_status = [200]
save = { config_value = "$.config.value" }

[[steps]]
name = "delete-run"
method = "DELETE"
path = "/api/runs/{{run_id}}"
expect_status = [200, 204]
"#,
    );
    let env = env_of([("NASCA_PROBE_TOKEN", "tok-secret")]);
    let result = ProbeRunner::new(RunOptions::default())
        .run(&plan, &env)
        .expect("run succeeds");

    assert_eq!(result.steps.len(), 3);
    assert!(!result.has_errors(), "{:?}", result.first_error());
    assert!(result.all_statuses_matched());
    assert_eq!(result.steps[0].status, Some(201));
    assert_eq!(result.steps[1].status, Some(200));
    assert_eq!(result.steps[2].status, Some(204));
    assert_eq!(result.steps[0].saved_variables["run_id"], json!("run-42"));
    assert_eq!(
        result.steps[1].saved_variables["config_value"],
        json!("cfg-secret")
    );
    assert_eq!(result.steps[0].response_json, Some(json!({"id": "run-42"})));
    assert_eq!(result.steps[2].response_json, None);
    assert_eq!(
        result.steps[1].path_resolved.as_deref(),
        Some("/api/runs/run-42/config")
    );

    let requests = server.finish();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests
            .iter()
            .map(|request| format!("{} {}", request.method, request.target))
            .collect::<Vec<_>>(),
        vec![
            "POST /api/runs",
            "GET /api/runs/run-42/config",
            "DELETE /api/runs/run-42",
        ]
    );
    for request in &requests {
        assert_eq!(request.header("authorization"), Some("Bearer tok-secret"));
    }
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    let sent: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(sent, json!({"seed": 42}));
    assert!(requests[2].body.is_empty());

    let summary = result.summary();
    assert_eq!(summary.steps[0].saved_variables, vec!["run_id".to_string()]);
    assert_eq!(
        summary.steps[1].saved_variables,
        vec!["config_value".to_string()]
    );
    assert!(summary.steps[0].response_json_present);
    assert!(!summary.steps[2].response_json_present);
    let summary_json = result.summary_json().unwrap();
    for secret in ["tok-secret", "run-42", "cfg-secret", "seed"] {
        assert!(
            !summary_json.contains(secret),
            "summary leaked {secret}: {summary_json}"
        );
    }
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        serde_json::to_value(&summary).unwrap()
    );
    let debug = format!("{result:?}");
    for step in &result.steps {
        let step_debug = format!("{step:?}");
        for secret in ["tok-secret", "run-42", "cfg-secret", "seed"] {
            assert!(
                !step_debug.contains(secret),
                "step Debug leaked {secret}: {step_debug}"
            );
        }
    }
    for secret in ["tok-secret", "run-42", "cfg-secret", "seed"] {
        assert!(!debug.contains(secret), "Debug leaked {secret}: {debug}");
    }
    let roundtrip: ProbeRunSummary =
        serde_json::from_str(&serde_json::to_string(&summary).unwrap()).unwrap();
    assert_eq!(roundtrip, summary);
}
#[test]
fn auth_env_expansion_missing_env_invalid_value_and_header_override() {
    let plan_toml = r#"
[auth]
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "probe"
method = "GET"
path = "/secure"
"#;

    let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
    let plan = make_plan(&server.base_url, plan_toml);
    let err = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap_err();
    assert!(
        matches!(&err, ProbeRunError::MissingEnvVar { var } if var == "NASCA_PROBE_TOKEN"),
        "{err:?}"
    );
    assert!(!err.to_string().contains("Bearer"));
    let requests = server.finish();
    assert!(requests.is_empty(), "unexpected requests: {requests:?}");

    let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
    let plan = make_plan(&server.base_url, plan_toml);
    let err = run_plan(
        &plan,
        &RunOptions::default(),
        &env_of([("NASCA_PROBE_TOKEN", "supersecret\nvalue")]),
    )
    .unwrap_err();
    assert!(
        matches!(&err, ProbeRunError::InvalidAuthHeader { header, .. } if header == "Authorization"),
        "{err:?}"
    );
    assert!(!err.to_string().contains("supersecret"));
    assert!(!format!("{err:?}").contains("supersecret"));
    let requests = server.finish();
    assert!(requests.is_empty(), "unexpected requests: {requests:?}");

    let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
    let plan = make_plan(&server.base_url, plan_toml);
    let result = run_plan(
        &plan,
        &RunOptions::default(),
        &env_of([("NASCA_PROBE_TOKEN", "tok-abc")]),
    )
    .unwrap();
    assert!(!result.has_errors());
    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("authorization"), Some("Bearer tok-abc"));

    let override_plan = r#"
[auth]
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "override"
method = "GET"
path = "/secure"
headers = { "authorization" = "Custom step token" }
"#;
    let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
    let plan = make_plan(&server.base_url, override_plan);
    let result = run_plan(
        &plan,
        &RunOptions::default(),
        &env_of([("NASCA_PROBE_TOKEN", "ignored-token")]),
    )
    .unwrap();
    assert!(!result.has_errors());
    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header_values("authorization"),
        vec!["Custom step token"]
    );
}
#[test]
fn status_mismatch_is_recorded_and_saving_still_occurs() {
    let server = TestServer::start(2, |request, _| match request.target.as_str() {
        "/bad" => ServerResponse::json(500, json!({"id": "x1"})),
        "/next/x1" => ServerResponse::json(200, json!({"ok": true})),
        _ => ServerResponse::json(404, json!({})),
    });
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "first"
method = "GET"
path = "/bad"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "second"
method = "GET"
path = "/next/{{id}}"
expect_status = [200]
"#,
    );
    let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
    assert_eq!(result.steps.len(), 2);
    assert_eq!(result.steps[0].status, Some(500));
    assert!(!result.steps[0].status_matched);
    assert_eq!(result.steps[0].expected_status, vec![200]);
    assert_eq!(result.steps[0].saved_variables["id"], json!("x1"));
    assert!(result.steps[0].error.is_none());
    assert_eq!(result.steps[1].status, Some(200));
    assert!(result.steps[1].status_matched);
    assert_eq!(result.steps[1].path_resolved.as_deref(), Some("/next/x1"));
    assert!(!result.all_statuses_matched());
    assert!(!result.has_errors());
    let requests = server.finish();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.target.as_str())
            .collect::<Vec<_>>(),
        vec!["/bad", "/next/x1"]
    );
}
#[test]
fn save_path_invalid_json_and_unresolved_placeholder_errors() {
    let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"other": 1})));
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "one"
method = "GET"
path = "/one"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "two"
method = "GET"
path = "/two/{{id}}"
expect_status = [200]
"#,
    );
    let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
    assert_eq!(result.steps[0].status, Some(200));
    assert!(result.steps[0].status_matched);
    assert!(result.steps[0].saved_variables.is_empty());
    assert_eq!(result.steps[0].response_json, Some(json!({"other": 1})));
    assert!(matches!(
        result.steps[0].error,
        Some(ProbeRunError::SavePath { ref step, ref variable, ref path })
            if step == "one" && variable == "id" && path == "$.id"
    ));
    assert!(matches!(
        result.steps[1].error,
        Some(ProbeRunError::UnresolvedPlaceholder { ref step, ref variable })
            if step == "two" && variable == "id"
    ));
    assert_eq!(result.steps[1].status, None);
    assert_eq!(result.steps[1].path_resolved, None);
    assert!(result.has_errors());
    assert!(matches!(
        result.first_error(),
        Some(ProbeRunError::SavePath { .. })
    ));
    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target, "/one");

    let server = TestServer::start(1, |_, _| ServerResponse::text(200, "not json"));
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "bad-json"
method = "GET"
path = "/bad"
expect_status = [200]
save = { id = "$.id" }
"#,
    );
    let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
    assert_eq!(result.steps[0].status, Some(200));
    assert!(matches!(
        result.steps[0].error,
        Some(ProbeRunError::Json { ref step, .. }) if step == "bad-json"
    ));
    assert_eq!(result.steps[0].response_json, None);
    assert!(result.steps[0].saved_variables.is_empty());
    server.finish();

    let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "empty"
method = "GET"
path = "/empty"
expect_status = [200]
save = { id = "$.id" }
"#,
    );
    let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
    assert!(matches!(
        result.steps[0].error,
        Some(ProbeRunError::Json { ref step, .. }) if step == "empty"
    ));
    server.finish();
}
#[test]
fn path_placeholder_encoding_dot_segments_backslash_and_origin_change() {
    let server = TestServer::start(2, |request, _| match request.target.as_str() {
        "/seed" => ServerResponse::json(200, json!({"id": "../evil/x?y#z%2F"})),
        "/api/..%2Fevil%2Fx%3Fy%23z%252F/config" => ServerResponse::json(200, json!({"ok": true})),
        _ => ServerResponse::json(404, json!({"error": "wrong path"})),
    });
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "use"
method = "GET"
path = "/api/{{id}}/config"
expect_status = [200]
"#,
    );
    let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
    assert!(!result.has_errors(), "{:?}", result.first_error());
    assert!(result.steps[1].status_matched);
    assert_eq!(
        result.steps[1].path_resolved.as_deref(),
        Some("/api/..%2Fevil%2Fx%3Fy%23z%252F/config")
    );
    let requests = server.finish();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.target.as_str())
            .collect::<Vec<_>>(),
        vec!["/seed", "/api/..%2Fevil%2Fx%3Fy%23z%252F/config"]
    );

    for (value, reason_fragment) in [
        (".", "path segment"),
        ("..", "path segment"),
        ("a\\b", "\\"),
    ] {
        let server = TestServer::start(1, move |_, _| {
            ServerResponse::json(200, json!({"id": value}))
        });
        let plan = make_plan(
            &server.base_url,
            r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { id = "$.id" }

[[steps]]
name = "use"
method = "GET"
path = "/api/{{id}}"
expect_status = [200]
"#,
        );
        let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
        assert!(result.steps[0].error.is_none());
        match &result.steps[1].error {
            Some(ProbeRunError::UnsafePathValue {
                step,
                variable,
                reason,
            }) => {
                assert_eq!(step, "use");
                assert_eq!(variable, "id");
                assert!(reason.contains(reason_fragment), "{reason}");
            }
            other => panic!("expected UnsafePathValue, got {other:?}"),
        }
        assert_eq!(result.steps[1].status, None);
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
    }

    let server = TestServer::start(1, |_, _| ServerResponse::empty(200));
    let plan = ProbePlan::new(
        server.base_url.clone(),
        None,
        vec![Step {
            name: "escape".into(),
            method: Method::Get,
            path: "//evil.example/x".into(),
            headers: BTreeMap::new(),
            body: None,
            json: None,
            expect_status: vec![200],
            save: BTreeMap::new(),
            negative: None,
        }],
        BaseUrlPolicy::LOCAL_ONLY,
    )
    .expect("local plan constructs");
    let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
    match &result.steps[0].error {
        Some(ProbeRunError::OriginChanged {
            step,
            base_origin,
            resolved_origin,
        }) => {
            assert_eq!(step, "escape");
            assert!(base_origin.contains("127.0.0.1"), "{base_origin}");
            assert!(
                resolved_origin.contains("evil.example"),
                "{resolved_origin}"
            );
        }
        other => panic!("expected OriginChanged, got {other:?}"),
    }
    assert_eq!(result.steps[0].status, None);
    let requests = server.finish();
    assert!(requests.is_empty(), "unexpected requests: {requests:?}");
}
#[test]
fn raw_and_json_body_substitution_nested_json_and_header_control_rejection() {
    let server = TestServer::start(4, |request, _| match request.target.as_str() {
        "/seed" => ServerResponse::json(
            200,
            json!({
                "id": "abc",
                "n": 7,
                "weird": "a\"b\nc",
                "bad": "line1\nline2",
                "obj": {"k": "v"}
            }),
        ),
        "/raw" => ServerResponse::json(200, json!({"ok": true})),
        "/json" => ServerResponse::json(200, json!({"ok": true})),
        "/get-body" => ServerResponse::json(200, json!({"ok": true})),
        _ => ServerResponse::json(404, json!({})),
    });
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { id = "$.id", n = "$.n", weird = "$.weird", obj = "$.obj" }

[[steps]]
name = "raw"
method = "POST"
path = "/raw"
headers = { "X-Token" = "id-{{id}}", "Content-Type" = "text/plain" }
body = "token={{id}}&n={{n}}&obj={{obj}}"
expect_status = [200]

[[steps]]
name = "json"
method = "POST"
path = "/json"
json = { nested = [1, "{{id}}", { "k" = "pre-{{n}}" }], weird = "{{weird}}", obj = "{{obj}}" }
expect_status = [200]

[[steps]]
name = "get-body"
method = "GET"
path = "/get-body"
body = "hello-get"
expect_status = [200]
"#,
    );
    let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
    assert!(!result.has_errors(), "{:?}", result.first_error());
    let requests = server.finish();
    assert_eq!(requests.len(), 4);

    assert_eq!(requests[1].header("x-token"), Some("id-abc"));
    assert_eq!(requests[1].header("content-type"), Some("text/plain"));
    assert_eq!(
        String::from_utf8(requests[1].body.clone()).unwrap(),
        "token=abc&n=7&obj={\"k\":\"v\"}"
    );

    assert_eq!(requests[2].header("content-type"), Some("application/json"));
    let sent_json: serde_json::Value = serde_json::from_slice(&requests[2].body).unwrap();
    assert_eq!(
        sent_json,
        json!({
            "nested": [1, "abc", {"k": "pre-7"}],
            "weird": "a\"b\nc",
            "obj": "{\"k\":\"v\"}"
        })
    );

    assert_eq!(
        String::from_utf8(requests[3].body.clone()).unwrap(),
        "hello-get"
    );

    let server = TestServer::start(1, |_, _| {
        ServerResponse::json(200, json!({"bad": "line1\nline2"}))
    });
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "seed"
method = "GET"
path = "/seed"
expect_status = [200]
save = { bad = "$.bad" }

[[steps]]
name = "hdr"
method = "GET"
path = "/hdr"
headers = { "X-Bad" = "{{bad}}" }
expect_status = [200]
"#,
    );
    let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
    assert!(result.steps[0].error.is_none());
    match &result.steps[1].error {
        Some(ProbeRunError::InvalidHeaderValue {
            step,
            header,
            reason,
        }) => {
            assert_eq!(step, "hdr");
            assert_eq!(header, "X-Bad");
            assert!(reason.contains("control"), "{reason}");
        }
        other => panic!("expected InvalidHeaderValue, got {other:?}"),
    }
    assert_eq!(result.steps[1].status, None);
    let err = result.steps[1].error.clone().unwrap();
    assert!(!err.to_string().contains("line1"));
    assert!(!format!("{err:?}").contains("line2"));
    let requests = server.finish();
    assert_eq!(requests.len(), 1);
}
#[test]
fn redirect_not_followed_response_limit_timeout_and_non_json() {
    let server = TestServer::start(1, |_, _| {
        ServerResponse::empty(302).with_header("Location", "http://evil.example/other")
    });
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "redir"
method = "GET"
path = "/redir"
expect_status = [302]
"#,
    );
    let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
    assert_eq!(result.steps[0].status, Some(302));
    assert!(result.steps[0].status_matched);
    assert!(result.steps[0].error.is_none());
    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target, "/redir");

    let server = TestServer::start(1, |_, _| {
        ServerResponse::json(200, json!({"payload": "0123456789abcdef0123456789abcdef"}))
    });
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "big"
method = "GET"
path = "/big"
expect_status = [200]
"#,
    );
    let options = RunOptions {
        max_response_size: 16,
        ..RunOptions::default()
    };
    let result = run_plan(&plan, &options, &no_env()).unwrap();
    assert_eq!(result.steps[0].status, Some(200));
    assert!(result.steps[0].status_matched);
    assert!(matches!(
        result.steps[0].error,
        Some(ProbeRunError::ResponseTooLarge { ref step, limit: 16 }) if step == "big"
    ));
    assert_eq!(result.steps[0].response_json, None);
    server.finish();

    let server = TestServer::start(1, |_, _| {
        ServerResponse::json(200, json!({"ok": true})).delayed(Duration::from_millis(400))
    });
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "slow"
method = "GET"
path = "/slow"
expect_status = [200]
"#,
    );
    let options = RunOptions {
        timeout: Duration::from_millis(100),
        ..RunOptions::default()
    };
    let result = run_plan(&plan, &options, &no_env()).unwrap();
    assert_eq!(result.steps[0].status, None);
    assert!(!result.steps[0].status_matched);
    assert!(matches!(
        result.steps[0].error,
        Some(ProbeRunError::Timeout { ref step }) if step == "slow"
    ));
    server.finish();

    let server = TestServer::start(1, |_, _| {
        ServerResponse::bytes(200, "application/octet-stream", vec![0xff, 0xfe, 0x00])
    });
    let plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "binary"
method = "GET"
path = "/bin"
expect_status = [200]
"#,
    );
    let result = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap();
    assert_eq!(result.steps[0].status, Some(200));
    assert!(result.steps[0].status_matched);
    assert!(result.steps[0].error.is_none());
    assert_eq!(result.steps[0].response_json, None);
    assert_eq!(
        result.steps[0].response_content_type.as_deref(),
        Some("application/octet-stream")
    );
    server.finish();
}
#[test]
fn optional_unauthenticated_probe_records_status_without_failing_step() {
    let server = TestServer::start(2, |request, _| {
        if request.header("authorization") == Some("Bearer tok") {
            ServerResponse::json(200, json!({"ok": true}))
        } else {
            ServerResponse::json(401, json!({"error": "unauthorized"}))
        }
    });
    let plan_toml = r#"
[auth]
header = "Authorization"
value = "Bearer ${TOKEN}"

[[steps]]
name = "secure"
method = "GET"
path = "/secure"
expect_status = [200]
"#;
    let plan = make_plan(&server.base_url, plan_toml);
    let options = RunOptions {
        check_unauthenticated: true,
        ..RunOptions::default()
    };
    let result = run_plan(&plan, &options, &env_of([("TOKEN", "tok")])).unwrap();
    assert_eq!(result.steps[0].status, Some(200));
    assert!(result.steps[0].status_matched);
    assert_eq!(result.steps[0].unauthenticated_status, Some(401));
    assert!(result.steps[0].error.is_none());
    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].target, "/secure");
    assert_eq!(requests[0].header("authorization"), None);
    assert_eq!(requests[1].target, "/secure");
    assert_eq!(requests[1].header("authorization"), Some("Bearer tok"));

    let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"ok": true})));
    let plan = make_plan(&server.base_url, plan_toml);
    let result = run_plan(&plan, &RunOptions::default(), &env_of([("TOKEN", "tok")])).unwrap();
    assert_eq!(result.steps[0].unauthenticated_status, None);
    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("authorization"), Some("Bearer tok"));

    let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"ok": true})));
    let no_auth_plan = make_plan(
        &server.base_url,
        r#"
[[steps]]
name = "open"
method = "GET"
path = "/open"
expect_status = [200]
"#,
    );
    let options = RunOptions {
        check_unauthenticated: true,
        ..RunOptions::default()
    };
    let result = run_plan(&no_auth_plan, &options, &no_env()).unwrap();
    assert_eq!(result.steps[0].unauthenticated_status, None);
    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("authorization"), None);
}
#[test]
fn unauthenticated_probe_failures_are_ignored() {
    let server = TestServer::start(2, |request, _| {
        if request.header("authorization").is_some() {
            ServerResponse::json(200, json!({"ok": true}))
        } else {
            // Close the connection without a response so the
            // unauthenticated probe fails at the transport layer.
            ServerResponse::abort()
        }
    });
    let plan = make_plan(
        &server.base_url,
        r#"
[auth]
header = "Authorization"
value = "Bearer ${TOKEN}"

[[steps]]
name = "secure"
method = "GET"
path = "/secure"
expect_status = [200]
"#,
    );
    let options = RunOptions {
        check_unauthenticated: true,
        ..RunOptions::default()
    };
    let result = run_plan(&plan, &options, &env_of([("TOKEN", "tok")])).unwrap();
    assert_eq!(result.steps[0].status, Some(200));
    assert!(result.steps[0].status_matched);
    assert_eq!(result.steps[0].unauthenticated_status, None);
    assert!(result.steps[0].error.is_none());
    let requests = server.finish();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].header("authorization"), None);
    assert_eq!(requests[1].header("authorization"), Some("Bearer tok"));
}
#[test]
fn auth_template_expands_multiple_env_segments() {
    let server = TestServer::start(1, |_, _| ServerResponse::json(200, json!({"ok": true})));
    let plan = make_plan(
        &server.base_url,
        r#"
[auth]
header = "X-Api-Key"
value = "${A}-${B}"

[[steps]]
name = "secure"
method = "GET"
path = "/secure"
expect_status = [200]
"#,
    );
    let result = run_plan(
        &plan,
        &RunOptions::default(),
        &env_of([("A", "left"), ("B", "right")]),
    )
    .unwrap();
    assert!(!result.has_errors(), "{:?}", result.first_error());
    let requests = server.finish();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header("x-api-key"), Some("left-right"));
}
#[test]
fn every_request_asks_the_fence_whatever_was_checked_before() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let local = format!("http://{}/", listener.local_addr().unwrap());
    let open = Grant {
        allow_remote: true,
        confirm_remote: true,
        mutations: true,
    };
    for (caller, url, method, grant) in [
        // Nothing listens at .invalid, so a request that was sent has another error.
        (
            Caller::Step,
            "http://api.invalid/",
            Method::Get,
            Grant::default(),
        ),
        (
            Caller::Tool,
            "http://api.invalid/",
            Method::Get,
            Grant {
                confirm_remote: false,
                ..open
            },
        ),
        (Caller::Tool, &local, Method::Delete, Grant::default()),
        (
            Caller::Negative,
            &local,
            Method::Post,
            Grant {
                mutations: false,
                ..open
            },
        ),
    ] {
        let url = Url::parse(url).unwrap();
        let request = PreparedRequest {
            caller,
            grant,
            method,
            url: url.clone(),
            headers: Vec::new(),
            body: None,
        };
        let agent = http_agent(&url, Duration::from_secs(1), "test");
        let err = send_request(&agent, &request, "x").unwrap_err();
        assert!(matches!(err, ProbeRunError::InvalidRequest { .. }), "{err}");
    }
    assert!(listener.accept().is_err(), "a request was sent");
}
#[test]
fn manually_built_remote_plan_without_remote_policy_is_refused() {
    let step = Step {
        name: "remote".into(),
        method: Method::Get,
        path: "/".into(),
        headers: BTreeMap::new(),
        body: None,
        json: None,
        expect_status: vec![200],
        save: BTreeMap::new(),
        negative: None,
    };

    // The public constructor itself enforces the policy boundary.
    let err = ProbePlan::new(
        "https://api.example.com",
        None,
        vec![step.clone()],
        BaseUrlPolicy::LOCAL_ONLY,
    )
    .unwrap_err();
    assert!(
        matches!(&err, ProbeError::RemoteNotAllowed { host } if host == "api.example.com"),
        "{err:?}"
    );

    // Even a plan built inside the crate with a remote URL and a local
    // policy is refused again by `run_plan` before any request.
    let plan = ProbePlan {
        base_url: "https://api.example.com".to_string(),
        auth: None,
        steps: vec![step],
        policy: BaseUrlPolicy::LOCAL_ONLY,
        seed: None,
        allow_negative_mutations: false,
    };
    let err = run_plan(&plan, &RunOptions::default(), &no_env()).unwrap_err();
    match err {
        ProbeRunError::InvalidBaseUrl { reason } => {
            assert!(reason.contains("api.example.com"), "{reason}");
            assert!(reason.contains("--allow-remote"), "{reason}");
        }
        other => panic!("expected InvalidBaseUrl, got {other:?}"),
    }

    let allowed = ProbePlan::new(
        "https://api.example.com",
        None,
        vec![Step {
            name: "remote".into(),
            method: Method::Get,
            path: "/".into(),
            headers: BTreeMap::new(),
            body: None,
            json: None,
            expect_status: vec![200],
            save: BTreeMap::new(),
            negative: None,
        }],
        BaseUrlPolicy::new(true, true),
    )
    .expect("remote policy allows remote base_url");
    assert_eq!(allowed.base_url(), "https://api.example.com");
    assert_eq!(allowed.policy(), BaseUrlPolicy::new(true, true));
}
