use super::*;

use crate::mcp::tools::TOOL_NAMES;

#[test]
fn server_info_and_tool_list_match_blueprint() {
    let server = NascaServer::new("/tmp/example");
    assert_eq!(server.repo_root(), Path::new("/tmp/example"));

    let info = server.get_info();
    assert_eq!(info.server_info.name, "nasca");
    assert_eq!(info.server_info.version, env!("CARGO_PKG_VERSION"));
    assert!(info.capabilities.tools.is_some());
    assert!(info.capabilities.prompts.is_some());

    let mut advertised: Vec<String> = server
        .tool_router
        .list_all()
        .into_iter()
        .map(|tool| tool.name.into_owned())
        .collect();
    advertised.sort();
    let mut expected: Vec<String> = TOOL_NAMES.iter().map(|name| (*name).to_owned()).collect();
    expected.sort();
    assert_eq!(advertised, expected);
}

#[test]
fn spec_repo_prompt_advertises_descriptor_with_optional_arguments() {
    let prompt = spec_repo_prompt();
    assert_eq!(prompt.name, PROMPT_SPEC_REPO);
    assert_eq!(prompt.name, "nasca_spec_repo");
    assert!(
        prompt
            .description
            .as_deref()
            .is_some_and(|description| !description.is_empty())
    );
    let arguments = prompt.arguments.expect("prompt arguments");
    let names: Vec<&str> = arguments
        .iter()
        .map(|argument| argument.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![PROMPT_ARG_INCLUDE, PROMPT_ARG_MAX_TASKS, PROMPT_ARG_BUDGET]
    );
    assert!(
        arguments
            .iter()
            .all(|argument| argument.required == Some(false))
    );
}

#[test]
fn spec_repo_prompt_renders_workflow_and_reflects_arguments() {
    let default_text =
        render_spec_repo_prompt(&parse_spec_repo_arguments(&JsonObject::new()).unwrap());
    for token in [
        "nasca_init",
        "nasca_discover",
        "nasca_refresh",
        "nasca_next",
        "DraftFragment",
        "nasca_submit",
        "nasca_renew",
        "nasca_register_route",
        "nasca_assemble",
        "nasca_report",
        "nasca_explain",
        "nasca_find_operation",
        "nasca_impact",
        "nasca_unknowns",
        "nasca_changes",
        "nasca_evidence",
        "nasca_find_schema",
        "nasca_usages",
        "nasca_citations",
        "citation",
        "16 lines",
        "verbatim",
        "Comments (// and #) are stripped",
        "implicit-OK",
        "Non-200 statuses",
        "inferred",
        "parent element",
        "source_kind",
        "workspace_not_initialized",
        "OpenAPI YAML",
        // Drop-retry semantics: a drop-heavy submission stays claimed.
        "task_status",
        "SAME claim_id",
        // Downstream vimanam CLI guidance (external, not nasca tools).
        "output-mode skill",
        "vimanam diff",
        "vimanam history",
        "not nasca MCP tools",
    ] {
        assert!(
            default_text.contains(token),
            "prompt text missing {token:?}:\n{default_text}"
        );
    }
    assert!(default_text.contains("(none supplied)"));

    let mut arguments = JsonObject::new();
    arguments.insert(
        PROMPT_ARG_INCLUDE.to_owned(),
        serde_json::json!("src/api/**, src/routes/**"),
    );
    arguments.insert(PROMPT_ARG_MAX_TASKS.to_owned(), serde_json::json!("3"));
    let parsed = parse_spec_repo_arguments(&arguments).expect("valid prompt arguments");
    assert_eq!(parsed.include, vec!["src/api/**", "src/routes/**"]);
    assert_eq!(parsed.max_tasks, Some(3));
    let text = render_spec_repo_prompt(&parsed);
    assert!(
        text.contains("{\"include\":[\"src/api/**\",\"src/routes/**\"]}"),
        "include argument not reflected: {text}"
    );
    assert!(
        text.contains("max_tasks: 3"),
        "max_tasks not reflected: {text}"
    );
    assert!(text.contains("src/api/**"), "include globs missing: {text}");
}

#[test]
fn spec_repo_prompt_rejects_invalid_arguments_with_invalid_params() {
    use rmcp::model::ErrorCode;

    let mut non_string = JsonObject::new();
    non_string.insert(PROMPT_ARG_INCLUDE.to_owned(), serde_json::json!(["src/**"]));
    let err = parse_spec_repo_arguments(&non_string).expect_err("non-string include");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);

    let mut empty_include = JsonObject::new();
    empty_include.insert(PROMPT_ARG_INCLUDE.to_owned(), serde_json::json!(" , "));
    let err = parse_spec_repo_arguments(&empty_include).expect_err("empty include");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);

    let mut zero_tasks = JsonObject::new();
    zero_tasks.insert(PROMPT_ARG_MAX_TASKS.to_owned(), serde_json::json!("0"));
    let err = parse_spec_repo_arguments(&zero_tasks).expect_err("zero max_tasks");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);

    let mut unknown = JsonObject::new();
    unknown.insert("scope".to_owned(), serde_json::json!("src"));
    let err = parse_spec_repo_arguments(&unknown).expect_err("unknown argument");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
}

#[test]
fn skill_wrapper_delegates_to_mcp_prompt_and_tools() {
    let skill = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/skills/nasca/SKILL.md"
    ));
    assert!(
        skill.starts_with("---\n"),
        "SKILL.md lacks YAML frontmatter"
    );
    let frontmatter_end = skill[4..]
        .find("\n---")
        .map(|index| index + 4)
        .expect("frontmatter closing delimiter");
    let frontmatter = &skill[..frontmatter_end];
    assert!(
        frontmatter.lines().any(|line| line.trim() == "name: nasca"),
        "frontmatter missing name: nasca: {frontmatter}"
    );
    assert!(
        frontmatter
            .lines()
            .any(|line| line.trim_start().starts_with("description:")),
        "frontmatter missing description: {frontmatter}"
    );
    for token in [
        "nasca_spec_repo",
        "nasca_init",
        "nasca_discover",
        "nasca_refresh",
        "nasca_next",
        "DraftFragment",
        "nasca_submit",
        "nasca_renew",
        "nasca_register_route",
        "nasca_assemble",
        "nasca_report",
        "nasca mcp --repo",
        "nasca_find_operation",
        "nasca_impact",
        "nasca_unknowns",
        "nasca_changes",
        "nasca_evidence",
        "nasca_find_schema",
        "nasca_usages",
        "nasca_citations",
        "docs/cli-and-mcp.mdx",
        "output-mode skill",
        "vimanam diff",
        "vimanam history",
    ] {
        assert!(skill.contains(token), "SKILL.md missing {token:?}");
    }
}

#[test]
fn parse_args_rejects_malformed_arguments_as_structured_tool_error() {
    let mut args = JsonObject::new();
    args.insert("batch".to_owned(), serde_json::Value::from("many"));
    let err = parse_args::<NextArgs>("nasca_next", args).expect_err("bad batch type");
    assert_eq!(err.code, "invalid_arguments");
    assert!(
        err.message.contains("invalid arguments for nasca_next"),
        "{}",
        err.message
    );
    let payload = err.to_json();
    assert_eq!(payload["error"]["code"], "invalid_arguments");
}

#[test]
fn tool_error_converts_to_tool_level_error_result() {
    let err = ToolError::new("workspace_not_initialized", "call nasca_init first");
    let response = err
        .into_call_tool_result()
        .expect("tool errors are not protocol errors");
    let CallToolResponse::Complete(result) = response else {
        panic!("expected complete tool response");
    };
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        result.structured_content.as_ref().expect("structured")["error"]["code"],
        "workspace_not_initialized"
    );
}
#[test]
fn spec_repo_prompt_include_keeps_brace_commas_and_rejects_bad_values() {
    let mut args = JsonObject::new();
    args.insert(
        PROMPT_ARG_INCLUDE.to_owned(),
        serde_json::json!("homeassistant/components/{api,history}/** src/**"),
    );
    let parsed = parse_spec_repo_arguments(&args).expect("brace glob");
    assert_eq!(
        parsed.include,
        vec![
            "homeassistant/components/{api,history}/**".to_owned(),
            "src/**".to_owned()
        ]
    );

    for bad in ["-1", "abc", "18446744073709551616", "0"] {
        let mut args = JsonObject::new();
        args.insert(PROMPT_ARG_MAX_TASKS.to_owned(), serde_json::json!(bad));
        let err = parse_spec_repo_arguments(&args).expect_err(bad);
        assert_eq!(
            err.code,
            rmcp::model::ErrorCode::INVALID_PARAMS,
            "max_tasks {bad}"
        );
    }
}
#[test]
fn discover_tool_schema_exposes_include_tests_argument() {
    let server = NascaServer::new("/tmp/example");
    let discover = server
        .tool_router
        .list_all()
        .into_iter()
        .find(|tool| tool.name == TOOL_DISCOVER)
        .expect("nasca_discover descriptor");
    let properties = discover
        .input_schema
        .get("properties")
        .and_then(|value| value.as_object())
        .expect("input schema properties");
    assert!(properties.contains_key("include"));
    let include_tests = properties
        .get("include_tests")
        .expect("include_tests property");
    assert_eq!(
        include_tests.get("type").and_then(|value| value.as_str()),
        Some("boolean")
    );
    let schemas = properties.get("schemas").expect("schemas property");
    let schema_text = serde_json::to_string(schemas).expect("serialize schemas schema");
    assert!(
        schema_text.contains("reachable") && schema_text.contains("all"),
        "{schema_text}"
    );
    let schema_defs = discover
        .input_schema
        .get("$defs")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let defs_text = serde_json::to_string(&schema_defs).expect("serialize defs");
    assert!(
        defs_text.contains("reachable") && defs_text.contains("all"),
        "{defs_text}"
    );
}

#[test]
fn discover_tool_parse_args_accepts_schemas_and_rejects_invalid_value() {
    let mut all_args = JsonObject::new();
    all_args.insert("schemas".to_owned(), serde_json::Value::from("all"));
    let parsed = parse_args::<DiscoverArgs>(TOOL_DISCOVER, all_args).expect("schemas all parses");
    assert_eq!(parsed.schemas, crate::mcp::tools::DiscoverSchemas::All);

    let default_args = JsonObject::new();
    let parsed = parse_args::<DiscoverArgs>(TOOL_DISCOVER, default_args)
        .expect("default discover args parse");
    assert_eq!(
        parsed.schemas,
        crate::mcp::tools::DiscoverSchemas::Reachable
    );

    let mut invalid = JsonObject::new();
    invalid.insert("schemas".to_owned(), serde_json::Value::from("everything"));
    let err = parse_args::<DiscoverArgs>(TOOL_DISCOVER, invalid)
        .expect_err("invalid schemas value is rejected");
    assert_eq!(err.code, "invalid_arguments");
}
