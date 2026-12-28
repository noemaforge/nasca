use super::*;
use std::fs;
use tempfile::tempdir;

const BLUEPRINT_PLAN: &str = r#"
base_url = "http://127.0.0.1:8080"
# Refuses non-localhost unless `--allow-remote` and `--confirm-remote` are passed.

[auth]
# Optional header expansion from environment variables only (never hardcoded secrets)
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

[[steps]]
name = "delete-run"
method = "DELETE"
path = "/api/runs/{{run_id}}"
expect_status = [200, 204]
"#;

fn minimal_plan_with_steps(steps: &str) -> String {
    format!("base_url = \"http://127.0.0.1:8080\"\n{steps}")
}

fn single_step(body: &str) -> String {
    minimal_plan_with_steps(&format!(
        "[[steps]]\nname = \"only\"\nmethod = \"GET\"\npath = \"/ok\"\n{body}\n"
    ))
}

fn assert_invalid_step(input: &str, needle: &str) {
    match ProbePlan::from_toml_str(input) {
        Err(ProbeError::InvalidStep { message, .. }) => {
            assert!(
                message.contains(needle),
                "expected InvalidStep message containing {needle:?}, got {message:?}"
            );
        }
        other => panic!("expected InvalidStep({needle:?}), got {other:?}"),
    }
}

#[test]
fn parses_full_blueprint_example_exactly() {
    let plan = ProbePlan::from_toml_str(BLUEPRINT_PLAN).expect("blueprint plan parses");
    assert_eq!(plan.base_url(), "http://127.0.0.1:8080");
    assert_eq!(
        plan.auth(),
        Some(&AuthConfig {
            header: "Authorization".to_string(),
            value: "Bearer ${NASCA_PROBE_TOKEN}".to_string(),
        })
    );
    assert_eq!(
        plan.auth().unwrap().env_var_names().unwrap(),
        vec!["NASCA_PROBE_TOKEN".to_string()]
    );
    assert_eq!(plan.steps().len(), 3);

    let create = &plan.steps()[0];
    assert_eq!(create.name, "create-run");
    assert_eq!(create.method, Method::Post);
    assert_eq!(create.path, "/api/runs");
    assert!(create.headers.is_empty());
    assert_eq!(create.body, None);
    assert_eq!(create.json, Some(serde_json::json!({ "seed": 42 })));
    assert_eq!(create.expect_status, vec![200, 201]);
    let save = create.save.get("run_id").expect("run_id save");
    assert_eq!(save.path, "$.id");
    assert_eq!(save.segments, vec![JsonPathSegment::Field("id".into())]);

    let get = &plan.steps()[1];
    assert_eq!(get.name, "get-run-config");
    assert_eq!(get.method, Method::Get);
    assert_eq!(get.path, "/api/runs/{{run_id}}/config");
    assert_eq!(get.expect_status, vec![200]);
    assert!(get.save.is_empty());
    assert_eq!(get.json, None);

    let delete = &plan.steps()[2];
    assert_eq!(delete.name, "delete-run");
    assert_eq!(delete.method, Method::Delete);
    assert_eq!(delete.path, "/api/runs/{{run_id}}");
    assert_eq!(delete.expect_status, vec![200, 204]);

    assert_eq!(
        plan.base_url_url().unwrap().as_str(),
        "http://127.0.0.1:8080/"
    );
}

#[test]
fn auth_env_templates_accept_valid_forms() {
    assert_eq!(
        parse_env_template("${VAR}").unwrap(),
        vec![EnvTemplateSegment::Var("VAR".into())]
    );
    assert_eq!(
        parse_env_template("Bearer ${NASCA_PROBE_TOKEN}").unwrap(),
        vec![
            EnvTemplateSegment::Literal("Bearer ".into()),
            EnvTemplateSegment::Var("NASCA_PROBE_TOKEN".into()),
        ]
    );
    assert_eq!(
        parse_env_template("Basic ${A}-${B_2}").unwrap(),
        vec![
            EnvTemplateSegment::Literal("Basic ".into()),
            EnvTemplateSegment::Var("A".into()),
            EnvTemplateSegment::Literal("-".into()),
            EnvTemplateSegment::Var("B_2".into()),
        ]
    );
    let config = AuthConfig {
        header: "X-Api-Key".into(),
        value: "prefix-${KEY}-suffix".into(),
    };
    assert_eq!(config.env_var_names().unwrap(), vec!["KEY".to_string()]);
}

#[test]
fn auth_env_templates_reject_hardcoded_and_malformed_values() {
    for (value, needle) in [
        ("", "empty"),
        ("hardcoded-secret", "hardcoded"),
        ("Bearer literal-token", "hardcoded"),
        ("Bearer ${UNCLOSED", "unclosed"),
        ("Bearer ${}", "invalid"),
        ("Bearer ${1BAD}", "invalid"),
        ("Bearer ${BAD-NAME}", "invalid"),
        ("Bearer ${VAR} $LITERAL", "literal `$`"),
        ("Bearer $VAR", "literal `$`"),
        ("Bearer ${VAR}\n", "control"),
    ] {
        match parse_env_template(value) {
            Err(ProbeError::InvalidAuth { message }) => {
                assert!(
                    message.contains(needle),
                    "value {value:?}: expected {needle:?} in {message:?}"
                );
                assert!(
                    !message.contains("hardcoded-secret") && !message.contains("literal-token"),
                    "error must not echo auth value: {message:?}"
                );
            }
            other => panic!("value {value:?}: expected InvalidAuth, got {other:?}"),
        }
    }
}

#[test]
fn auth_table_requires_both_header_and_value() {
    for auth in [
        "[auth]\nheader = \"Authorization\"\n",
        "[auth]\nvalue = \"Bearer ${TOKEN}\"\n",
        "[auth]\n",
    ] {
        let input = format!(
            "base_url = \"http://127.0.0.1:8080\"\n{auth}[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n"
        );
        match ProbePlan::from_toml_str(&input) {
            Err(ProbeError::InvalidAuth { message }) => {
                assert!(message.contains("both"), "unexpected message: {message}");
            }
            other => panic!("expected InvalidAuth, got {other:?}"),
        }
    }
}

#[test]
fn auth_table_rejects_bad_header_name_and_hardcoded_value() {
    let bad_header = r#"
base_url = "http://127.0.0.1:8080"
[auth]
header = "Bad Header"
value = "Bearer ${TOKEN}"
[[steps]]
name = "a"
method = "GET"
path = "/"
"#;
    match ProbePlan::from_toml_str(bad_header) {
        Err(ProbeError::InvalidAuth { message }) => {
            assert!(message.contains("header name"), "{message}");
        }
        other => panic!("expected InvalidAuth, got {other:?}"),
    }

    let hardcoded = r#"
base_url = "http://127.0.0.1:8080"
[auth]
header = "Authorization"
value = "supersecret-value"
[[steps]]
name = "a"
method = "GET"
path = "/"
"#;
    match ProbePlan::from_toml_str(hardcoded) {
        Err(ProbeError::InvalidAuth { message }) => {
            assert!(message.contains("hardcoded"), "{message}");
            assert!(!message.contains("supersecret-value"), "{message}");
        }
        other => panic!("expected InvalidAuth, got {other:?}"),
    }
}

#[test]
fn parses_plan_without_auth() {
    let plan = ProbePlan::from_toml_str(&single_step("")).unwrap();
    assert_eq!(plan.auth(), None);
    assert_eq!(plan.steps().len(), 1);
    assert_eq!(plan.steps()[0].expect_status, vec![200]);
}

#[test]
fn localhost_base_url_variants_are_accepted() {
    for url in [
        "http://127.0.0.1:8080",
        "http://127.0.0.1",
        "https://localhost",
        "http://localhost:8080",
        "http://LOCALHOST:8080",
        "http://[::1]:8080",
        "https://[::1]",
        "http://127.0.0.1:8080/",
    ] {
        let parsed = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY)
            .unwrap_or_else(|err| panic!("{url}: {err}"));
        assert!(is_localhost_url(&parsed), "{url}");
    }
}

#[test]
fn remote_hosts_are_refused_by_default_and_need_both_flags() {
    let remote_input = "base_url = \"https://api.example.com:8443\"\n[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n";

    match ProbePlan::from_toml_str(remote_input) {
        Err(ProbeError::RemoteNotAllowed { host }) => assert_eq!(host, "api.example.com"),
        other => panic!("expected RemoteNotAllowed, got {other:?}"),
    }

    match validate_base_url("https://api.example.com", BaseUrlPolicy::new(false, true)) {
        Err(ProbeError::RemoteNotAllowed { host }) => assert_eq!(host, "api.example.com"),
        other => panic!("expected RemoteNotAllowed, got {other:?}"),
    }
    match validate_base_url("https://api.example.com", BaseUrlPolicy::new(true, false)) {
        Err(ProbeError::RemoteConfirmationRequired { host }) => {
            assert_eq!(host, "api.example.com");
        }
        other => panic!("expected RemoteConfirmationRequired, got {other:?}"),
    }

    let allowed =
        ProbePlan::from_toml_str_with_policy(remote_input, BaseUrlPolicy::new(true, true))
            .expect("remote plan allowed with both flags");
    assert_eq!(allowed.base_url(), "https://api.example.com:8443");

    for url in [
        "http://127.0.0.2:8080",
        "http://0.0.0.0:8080",
        "http://localhost.evil.example",
        "http://[::2]:8080",
        "http://example.com",
    ] {
        let err = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY).unwrap_err();
        assert!(
            matches!(err, ProbeError::RemoteNotAllowed { .. }),
            "{url}: unexpected {err:?}"
        );
    }
    for url in [
        "http://127.0.0.1.example",
        "http://localhost:8080@evil.example",
    ] {
        let err = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY).unwrap_err();
        assert!(
            matches!(
                err,
                ProbeError::RemoteNotAllowed { .. } | ProbeError::InvalidBaseUrl { .. }
            ),
            "{url}: unexpected {err:?}"
        );
    }
}

#[test]
fn invalid_base_urls_are_rejected() {
    for url in [
        "",
        " ",
        " 127.0.0.1:8080",
        "http://127.0.0.1:8080 ",
        "127.0.0.1:8080",
        "http://",
        "ftp://127.0.0.1:8080",
        "ws://localhost:8080",
        "http://user:pass@127.0.0.1:8080",
        "http://user@localhost:8080",
        "http://localhost:8080?x=1",
        "http://localhost:8080/#frag",
        "http://[::1",
        "http://127.0.0.1:65535/base",
        "http://localhost:8080/api/v1",
        "https://localhost/base/",
    ] {
        match validate_base_url(url, BaseUrlPolicy::new(true, true)) {
            Err(ProbeError::InvalidBaseUrl { .. }) => {}
            other => panic!("{url:?}: expected InvalidBaseUrl, got {other:?}"),
        }
    }

    // A non-root path component is rejected with a clear reason rather
    // than being silently discarded by `base_url.join(step.path)`.
    let err =
        validate_base_url("http://127.0.0.1:65535/base", BaseUrlPolicy::LOCAL_ONLY).unwrap_err();
    match err {
        ProbeError::InvalidBaseUrl { reason } => {
            assert!(reason.contains("path"), "{reason}");
            assert!(reason.contains("/base"), "{reason}");
        }
        other => panic!("expected InvalidBaseUrl, got {other:?}"),
    }

    // Error messages must not leak credentials embedded in a URL.
    let err = validate_base_url(
        "http://user:topsecret@localhost:8080",
        BaseUrlPolicy::LOCAL_ONLY,
    )
    .unwrap_err();
    assert!(!err.to_string().contains("topsecret"), "{err}");
}

#[test]
fn step_names_must_be_nonempty_trimmed_and_unique() {
    assert_invalid_step(
        &single_step("").replace("name = \"only\"", "name = \"\""),
        "must not be empty",
    );
    assert_invalid_step(
        &single_step("").replace("name = \"only\"", "name = \"  \""),
        "must not be empty",
    );
    assert_invalid_step(
        &single_step("").replace("name = \"only\"", "name = \" only \""),
        "leading or trailing",
    );
    let dup = minimal_plan_with_steps(
        r#"
[[steps]]
name = "same"
method = "GET"
path = "/a"
[[steps]]
name = "same"
method = "GET"
path = "/b"
"#,
    );
    assert_invalid_step(&dup, "duplicate");
}

#[test]
fn methods_are_validated_and_canonicalized() {
    assert_eq!(Method::parse("get"), Some(Method::Get));
    assert_eq!(Method::parse("Post"), Some(Method::Post));
    assert_eq!(Method::parse("PATCH"), Some(Method::Patch));
    assert_eq!(Method::parse("fetch"), None);
    assert_eq!(Method::parse(" GET"), None);
    assert_eq!(Method::parse(""), None);
    for method in [
        Method::Get,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
        Method::Head,
        Method::Options,
        Method::Trace,
        Method::Connect,
    ] {
        assert_eq!(Method::parse(method.as_str()), Some(method));
        assert_eq!(method.to_string(), method.as_str());
    }

    let input = single_step("").replace("method = \"GET\"", "method = \"post\"");
    let plan = ProbePlan::from_toml_str(&input).unwrap();
    assert_eq!(plan.steps()[0].method, Method::Post);
    assert_eq!(plan.steps()[0].method.as_str(), "POST");

    assert_invalid_step(
        &single_step("").replace("method = \"GET\"", "method = \"BREW\""),
        "invalid HTTP method",
    );
}

#[test]
fn paths_must_be_absolute_and_not_scheme_relative() {
    for bad in ["api/runs", "", " /a", "//evil.example/a", "/a b"] {
        let input = single_step("").replace("path = \"/ok\"", &format!("path = {bad:?}"));
        assert_invalid_step(&input, "path");
    }
    let plan = ProbePlan::from_toml_str(&single_step("")).unwrap();
    assert_eq!(plan.steps()[0].path, "/ok");
}

#[test]
fn expect_status_range_nonempty_and_default() {
    for bad in ["[]", "[99]", "[600]", "[-1]", "[200, 0]", "[100, 601]"] {
        let input = single_step(&format!("expect_status = {bad}"));
        assert_invalid_step(&input, "expect_status");
    }
    let plan = ProbePlan::from_toml_str(&single_step("expect_status = [100, 200, 599]")).unwrap();
    assert_eq!(plan.steps()[0].expect_status, vec![100, 200, 599]);
    let default = ProbePlan::from_toml_str(&single_step("")).unwrap();
    assert_eq!(default.steps()[0].expect_status, vec![200]);
}

#[test]
fn save_paths_and_variable_names_are_validated() {
    let plan = ProbePlan::from_toml_str(&single_step(
        "save = { item = \"$.data.items[0].id\", first = \"$.items[12][0]\" }",
    ))
    .unwrap();
    assert_eq!(
        plan.steps()[0].save["item"].segments,
        vec![
            JsonPathSegment::Field("data".into()),
            JsonPathSegment::Field("items".into()),
            JsonPathSegment::Index(0),
            JsonPathSegment::Field("id".into()),
        ]
    );
    assert_eq!(
        plan.steps()[0].save["first"].segments,
        vec![
            JsonPathSegment::Field("items".into()),
            JsonPathSegment::Index(12),
            JsonPathSegment::Index(0),
        ]
    );

    for bad_path in [
        "id", "$", "$.", "$..id", "$.a..b", "$.a.", "$.a[", "$.a[]", "$.a[x]", "$.a[-1]", "$.a[0",
        "$.a]", "$.a b", "$[0]",
    ] {
        let input = single_step(&format!("save = {{ value = {bad_path:?} }}"));
        assert_invalid_step(&input, "save JSON path");
    }

    for bad_var in ["1bad", "bad-name", "a.b"] {
        let input = single_step(&format!("save = {{ {bad_var:?} = \"$.id\" }}"));
        assert_invalid_step(&input, "save variable");
    }
}

#[test]
fn placeholders_must_reference_earlier_saves() {
    let ok = minimal_plan_with_steps(
        r#"
[[steps]]
name = "create"
method = "POST"
path = "/runs"
expect_status = [201]
save = { run_id = "$.id" }
[[steps]]
name = "fetch"
method = "POST"
path = "/runs/{{run_id}}"
headers = { "X-Run" = "{{run_id}}" }
body = "id={{run_id}}"
"#,
    );
    let plan = ProbePlan::from_toml_str(&ok).unwrap();
    assert_eq!(plan.steps()[1].headers["X-Run"], "{{run_id}}");
    assert_eq!(plan.steps()[1].body.as_deref(), Some("id={{run_id}}"));

    // Unknown in the first step.
    assert_invalid_step(
        &minimal_plan_with_steps("[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/{{missing}}\"\n"),
        "not-yet-saved",
    );

    // Forward reference to a later step's save.
    let forward = minimal_plan_with_steps(
        r#"
[[steps]]
name = "first"
method = "GET"
path = "/{{later}}"
[[steps]]
name = "second"
method = "GET"
path = "/x"
save = { later = "$.id" }
"#,
    );
    assert_invalid_step(&forward, "not-yet-saved");

    // A step cannot reference a variable it saves itself.
    let same_step = minimal_plan_with_steps(
        r#"
[[steps]]
name = "first"
method = "GET"
path = "/{{mine}}"
save = { mine = "$.id" }
"#,
    );
    assert_invalid_step(&same_step, "not-yet-saved");

    for bad in ["/{{}}", "/{{1bad}}", "/{{unclosed"] {
        let input = single_step("").replace("path = \"/ok\"", &format!("path = {bad:?}"));
        assert_invalid_step(&input, "placeholder");
    }
    let bad_space = single_step("body = \"{{ bad }}\"");
    assert_invalid_step(&bad_space, "placeholder");

    // Placeholders in JSON string values and nested JSON are validated too.
    let bad_json = minimal_plan_with_steps(
        r#"
[[steps]]
name = "first"
method = "POST"
path = "/x"
json = { nested = { value = "{{later}}" } }
"#,
    );
    assert_invalid_step(&bad_json, "json body");

    let ok_json = minimal_plan_with_steps(
        r#"
[[steps]]
name = "first"
method = "POST"
path = "/x"
save = { id = "$.id" }
[[steps]]
name = "second"
method = "POST"
path = "/y"
json = { nested = [1, "{{id}}", { "k" = "pre-{{id}}" }] }
"#,
    );
    let plan = ProbePlan::from_toml_str(&ok_json).unwrap();
    assert_eq!(
        plan.steps()[1].json,
        Some(serde_json::json!({ "nested": [1, "{{id}}", { "k": "pre-{{id}}" }] }))
    );
}

#[test]
fn headers_and_body_options_are_parsed_and_validated() {
    let with_headers =
        single_step(r#"headers = { "X-Trace" = "abc", "Content-Type" = "application/json" }"#);
    let plan = ProbePlan::from_toml_str(&with_headers).unwrap();
    assert_eq!(plan.steps()[0].headers["X-Trace"], "abc");
    assert_eq!(plan.steps()[0].headers["Content-Type"], "application/json");

    let raw_body = single_step("body = \"\"\"line one\nline two\"\"\"");
    let plan = ProbePlan::from_toml_str(&raw_body).unwrap();
    assert_eq!(plan.steps()[0].body.as_deref(), Some("line one\nline two"));
    assert_eq!(plan.steps()[0].json, None);

    let both = single_step("body = \"raw\"\njson = { a = 1 }");
    assert_invalid_step(&both, "both `json` and `body`");

    for bad_header in ["\"Bad Header\" = \"x\"", "\"X-Ok\" = \"bad\\nvalue\""] {
        let input = single_step(&format!("headers = {{ {bad_header} }}"));
        assert_invalid_step(&input, "header");
    }

    // Inline table, array, booleans, floats and nested values survive.
    let rich_json = single_step(
        "json = { n = 42, f = 1.5, ok = true, items = [1, 2], nested = { a = \"b\" } }",
    );
    let plan = ProbePlan::from_toml_str(&rich_json).unwrap();
    assert_eq!(
        plan.steps()[0].json,
        Some(serde_json::json!({
            "n": 42,
            "f": 1.5,
            "ok": true,
            "items": [1, 2],
            "nested": { "a": "b" }
        }))
    );
}

#[test]
fn null_is_rejected_as_toml_value_and_missing_fields_are_parse_errors() {
    let null_json = single_step("json = { a = null }");
    assert!(matches!(
        ProbePlan::from_toml_str(&null_json),
        Err(ProbeError::Parse(_))
    ));

    assert!(matches!(
        ProbePlan::from_toml_str("[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n"),
        Err(ProbeError::Parse(_))
    ));
    assert!(matches!(
        ProbePlan::from_toml_str("base_url = \"http://localhost:1\"\n"),
        Err(ProbeError::InvalidPlan { .. })
    ));
}

#[test]
fn unknown_fields_are_rejected() {
    let unknown_top = format!(
        "base_url = \"http://127.0.0.1:8080\"\nwhat = 1\n{}",
        "[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n"
    );
    assert!(matches!(
        ProbePlan::from_toml_str(&unknown_top),
        Err(ProbeError::Parse(_))
    ));

    let unknown_step = single_step("bogus = 1");
    assert!(matches!(
        ProbePlan::from_toml_str(&unknown_step),
        Err(ProbeError::Parse(_))
    ));

    let unknown_auth = r#"
base_url = "http://127.0.0.1:8080"
[auth]
header = "Authorization"
value = "Bearer ${TOKEN}"
extra = "no"
[[steps]]
name = "a"
method = "GET"
path = "/"
"#;
    assert!(matches!(
        ProbePlan::from_toml_str(unknown_auth),
        Err(ProbeError::Parse(_))
    ));
}

#[test]
fn from_path_reads_plan_and_reports_missing_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("nasca.probe.toml");
    fs::write(&path, BLUEPRINT_PLAN).unwrap();
    let plan = ProbePlan::from_path(&path).unwrap();
    assert_eq!(plan.steps().len(), 3);

    let missing = dir.path().join("does-not-exist.toml");
    match ProbePlan::from_path(&missing) {
        Err(ProbeError::Io { path: reported, .. }) => assert_eq!(reported, missing),
        other => panic!("expected Io, got {other:?}"),
    }

    let remote_path = dir.path().join("remote.toml");
    fs::write(
        &remote_path,
        "base_url = \"https://api.example.com\"\n[[steps]]\nname=\"a\"\nmethod=\"GET\"\npath=\"/\"\n",
    )
    .unwrap();
    assert!(matches!(
        ProbePlan::from_path(&remote_path),
        Err(ProbeError::RemoteNotAllowed { .. })
    ));
    let plan =
        ProbePlan::from_path_with_policy(&remote_path, BaseUrlPolicy::new(true, true)).unwrap();
    assert_eq!(plan.base_url(), "https://api.example.com");
}

#[test]
fn errors_display_clearly() {
    let err = ProbeError::RemoteNotAllowed {
        host: "evil.example".into(),
    };
    let message = err.to_string();
    assert!(message.contains("evil.example"), "{message}");
    assert!(message.contains("--allow-remote"), "{message}");

    let err = ProbeError::InvalidStep {
        index: 2,
        name: Some("create".into()),
        message: "bad".into(),
    };
    assert_eq!(err.to_string(), "invalid probe step[2] (`create`): bad");
}
#[test]
fn backslash_paths_and_stray_braces_are_rejected() {
    for path in ["/\\\\evil.example", "/api/\\\\x"] {
        let toml = format!(
            "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"GET\"\npath = \"{path}\"\n"
        );
        let err = ProbePlan::from_toml_str(&toml).expect_err(path);
        assert!(matches!(err, ProbeError::InvalidStep { .. }), "{err:?}");
    }
    for path in ["/x}}", "/{{a}}}}"] {
        let toml = format!(
            "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"GET\"\npath = \"{path}\"\nsave = {{ a = \"$.id\" }}\n"
        );
        let err = ProbePlan::from_toml_str(&toml).expect_err(path);
        assert!(matches!(err, ProbeError::InvalidStep { .. }), "{err:?}");
    }
    let key_toml = "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"POST\"\npath = \"/x\"\njson = { \"{{later}}\" = 1 }\n";
    let err = ProbePlan::from_toml_str(key_toml).expect_err("json key braces");
    assert!(matches!(err, ProbeError::InvalidStep { .. }), "{err:?}");
}

#[test]
fn base_url_and_localhost_normalization_edges() {
    for bad in [
        "http://local\nhost:8080",
        "http://localhost:8080/a b",
        "http://localhost\t:8080",
    ] {
        assert!(
            matches!(
                validate_base_url(bad, BaseUrlPolicy::LOCAL_ONLY),
                Err(ProbeError::InvalidBaseUrl { .. })
            ),
            "{bad}"
        );
    }
    for url in [
        "http://127.1:8080",
        "http://2130706433:8080",
        "http://0x7f.0.0.1:8080",
        "http://0177.0.0.1:8080",
    ] {
        let parsed = validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY)
            .unwrap_or_else(|err| panic!("{url}: {err}"));
        assert!(is_localhost_url(&parsed), "{url}");
    }
    for url in [
        "http://127.0.0.1.nip.io",
        "http://localhost.",
        "http://[::ffff:127.0.0.1]:8080",
        "http://localhost\\@evil.example",
    ] {
        assert!(
            validate_base_url(url, BaseUrlPolicy::LOCAL_ONLY).is_err(),
            "{url} must be refused"
        );
    }
    let duplicate_save = "base_url = \"http://127.0.0.1:8080\"\n[[steps]]\nname = \"a\"\nmethod = \"GET\"\npath = \"/x\"\nsave = { a = \"$.id\", a = \"$.id2\" }\n";
    assert!(ProbePlan::from_toml_str(duplicate_save).is_err());
}
