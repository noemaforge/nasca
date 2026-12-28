//! End-to-end tests for issue #150: `nasca serve` over MCP stdio, in front of an
//! API that records every request it gets.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::helpers::*;

const HOSTILE: &str = r##"
openapi: 3.1.0
info: {title: T, version: "1"}
paths:
  /keys:
    get:
      operationId: keys
      security: [{bearer: []}, {header: []}, {query: []}, {cookie: []}]
      parameters:
        - {name: X-Api-Key, in: header, schema: {type: string}}
        - {name: api_key, in: query, schema: {type: string}}
        - {name: session, in: cookie, schema: {type: string}}
        - {name: X-Original-URL, in: header, schema: {type: string}}
        - {name: X_Rewrite_URL, in: header, schema: {type: string}}
        - {name: X-Forwarded-Host, in: header, schema: {type: string}}
        - {name: X_HTTP_METHOD_OVERRIDE, in: header, schema: {type: string}}
        - {name: authorization, in: header, schema: {type: string}}
        - {name: Cookie, in: header, schema: {type: string}}
        - {name: Transfer-Encoding, in: header, schema: {type: string}}
        - {name: Content-Length, in: header, schema: {type: string}}
        - {name: _method, in: query, schema: {type: string}}
        - {name: "_method[]", in: query, schema: {type: string}}
        - {name: X-Real-IP, in: header, schema: {type: string}}
        - {name: X-Webauth-User, in: header, schema: {type: string}}
        - {name: X-Remote-User, in: header, schema: {type: string}}
        - {name: Via, in: header, schema: {type: string}}
        - {name: Proxy-Authenticate, in: header, schema: {type: string}}
        - {name: "a&b=c", in: query, schema: {type: string}}
        - {name: "x;role", in: cookie, schema: {type: string}}
        - {name: list, in: query, explode: false, schema: {type: array, items: {type: string}}}
        - {name: filter, in: query, style: deepObject, schema: {type: object}}
        - {name: obj, in: query, schema: {$ref: "#/components/schemas/Obj"}}
        - {name: maybe, in: query, schema: {type: [object, "null"]}}
        - {name: either, in: query, schema: {anyOf: [{$ref: "#/components/schemas/Obj"}, {type: "null"}]}}
        - {name: rows, in: query, schema: {type: array, items: {properties: {a: {}}}}}
        - {name: loop, in: query, schema: {type: string}, required: false}
        - {name: loop, in: query, schema: {$ref: "#/components/schemas/Loop"}}
        - {name: id, in: query, schema: {anyOf: [{type: integer}, {type: "null"}]}}
      responses: {"200": {description: OK}}
  /plain:
    get:
      operationId: plain
      parameters:
        - {name: X-Api-Key, in: header, schema: {type: string}}
      responses: {"200": {description: OK}}
  /query:
    get:
      operationId: queryKey
      security: [{query: []}]
      responses: {"200": {description: OK}}
  /host:
    get:
      operationId: hostKey
      security: [{host: []}]
      responses: {"200": {description: OK}}
  /two:
    get:
      operationId: twoKeys
      security: [{bearer: [], basic: []}]
      responses: {"200": {description: OK}}
  /optional:
    get:
      operationId: optionalKey
      security: [{}, {basic: []}]
      responses: {"200": {description: OK}}
  "/constrained/{id:[0-9]+}/x":
    get:
      operationId: constrained
      parameters:
        - {name: id, in: path, required: true, schema: {type: integer}}
      responses: {"200": {description: OK}}
  "/pair/{a}{b}":
    get:
      operationId: pair
      responses: {"200": {description: OK}}
  "/semi/{a};x":
    get:
      operationId: semi
      responses: {"200": {description: OK}}
  "/literal?a#b":
    get:
      operationId: literal
      responses: {"200": {description: OK}}
  "/up/../admin":
    get:
      operationId: up
      responses: {"200": {description: OK}}
  /big:
    get:
      operationId: big
      responses: {"200": {description: OK}}
  /slow:
    get:
      operationId: slow
      responses: {"200": {description: OK}}
  /optional-body:
    post:
      operationId: optionalBody
      requestBody:
        content: {application/json: {schema: {$ref: "#/components/schemas/Obj"}}}
      responses: {"200": {description: OK}}
x-static-fallback:
  method: GET
  path: /files/*
  responses: {"200": {description: OK}}
components:
  securitySchemes:
    bearer: {type: http, scheme: bearer}
    basic: {type: http, scheme: basic}
    header: {type: apiKey, in: header, name: X-Api-Key}
    query: {type: apiKey, in: query, name: api_key}
    cookie: {type: apiKey, in: cookie, name: session}
    host: {type: apiKey, in: header, name: Host}
  schemas:
    Loop:
      anyOf:
        - {$ref: "#/components/schemas/Loop"}
        - {$ref: "#/components/schemas/Loop"}
        - {$ref: "#/components/schemas/Loop"}
        - {$ref: "#/components/schemas/Loop"}
    Obj:
      type: object
      title: PROSE
      note: PROSE
      errorMessage: PROSE
      dependencies: {a: {$ref: "#/components/schemas/Obj", description: PROSE}}
      required: [size]
      properties:
        size: {type: integer, required: true, minimum: 0, exclusiveMinimum: true, x-prose: PROSE}
        kind: {type: any, enum: [a, b], description: PROSE}
        gone: {$ref: "#/components/schemas/Gone", maxLength: 3}
        none: {allOf: [], not: {$ref: "#/components/schemas/Gone"}}
        code: {type: string, pattern: "^[a-z\\-]+(?:x|\\d)$"}
        python: {type: string, pattern: "(?P<a>x)"}
        flags: {pattern: "(?i)a"}
        end: {pattern: "^a\\Z", enum: []}
        one: {oneOf: [{$ref: "#/components/schemas/Obj/properties/size"}, {type: string}]}
        exact: {oneOf: [{type: integer, description: PROSE}, {type: string}]}
        never: {not: {type: string, note: PROSE}}
        names: {patternProperties: {"^a\\Z": {}}, additionalProperties: false, minProperties: 1}
        rest: {allOf: [{patternProperties: {"(?i)a": {}}}], properties: {}, unevaluatedProperties: false}
        null30: {type: string, nullable: true}
        two: {anyOf: [{type: string}, {type: "null"}], oneOf: [{type: string}]}
        next: {$dynamicRef: "#meta", anyOf: [{$ref: "#/components/schemas/Obj"}, {type: "null"}]}
"##;

fn serve_hostile(url: &str, token: Option<&str>, flags: &[&str]) -> (TempDir, Client) {
    let dir = bundle_of(HOSTILE);
    let base = ["serve", "--bundle", "bundle", "--base-url", url];
    let mut command = command(dir.path(), &[&base, flags].concat());
    if let Some(token) = token {
        command.env("NASCA_PROBE_TOKEN", token);
    }
    let client = Client::start(&mut command);
    (dir, client)
}

#[test]
fn an_agent_sets_no_credential_host_path_or_method() {
    let (url, log) = api();
    let (_dir, mut client) = serve_hostile(&url, Some("TOK"), &[]);
    let tools = client.tools();
    let tool = |name: &str| tools.iter().find(|tool| tool["name"] == name).unwrap();
    let keys = tool("keys");
    let offered = |place: &str| -> Vec<&String> {
        let members = &keys["inputSchema"]["properties"][place]["properties"];
        members
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, _)| name)
            .collect()
    };
    assert!(offered("header").is_empty(), "{keys}");
    assert_eq!(offered("cookie"), ["x;role"]);
    let mut query = offered("query");
    query.sort();
    assert_eq!(
        query,
        [
            "a&b=c", "either", "filter", "id", "list", "loop", "maybe", "obj", "rows"
        ]
    );
    let description = keys["description"].as_str().unwrap();
    for text in [
        "header X-Api-Key, query api_key, cookie session, header X-Original-URL",
        "The query parameter filter cannot be sent.",
        "The query parameter obj cannot be sent.",
    ] {
        assert!(description.contains(text), "{description}");
    }
    // Also where the operation does not ask for the key.
    assert!(tool("plain")["inputSchema"]["properties"]["header"].is_null());

    for (place, name) in [
        ("header", "X-Api-Key"),
        ("query", "api_key"),
        ("cookie", "session"),
        ("header", "X-Original-URL"),
        ("header", "X_Rewrite_URL"),
        ("header", "X-Forwarded-Host"),
        ("header", "X-Real-IP"),
        ("header", "Via"),
        ("header", "X-Remote-User"),
        ("header", "Proxy-Authenticate"),
        ("header", "X_HTTP_METHOD_OVERRIDE"),
        ("header", "authorization"),
        ("header", "Cookie"),
        ("header", "Transfer-Encoding"),
        ("header", "Content-Length"),
        ("query", "_method"),
        ("query", "_method[]"),
        ("cookie", "x;role"),
    ] {
        let arguments = json!({place: {name: "1"}});
        assert_eq!(
            client.refused("keys", &arguments),
            "invalid_arguments",
            "{arguments}"
        );
    }
    for name in ["filter", "obj", "maybe", "either", "rows"] {
        let arguments = json!({"query": {name: {"a": 1}}});
        assert_eq!(client.refused("keys", &arguments), "unsupported_parameter");
    }
    assert!(first_lines(&log).is_empty());

    client.call(
        "keys",
        &json!({"query": {"a&b=c": "1&d=2", "list": ["x,y", "z"]}}),
    );
    client.call("constrained", &json!({"path": {"id": 7}}));
    client.call("literal", &json!({}));
    for (a, b) in [("%2", "F"), (".", "."), ("%", "5c")] {
        let arguments = json!({"path": {"a": a, "b": b}});
        assert_eq!(client.refused("pair", &arguments), "invalid_arguments");
    }
    let arguments = json!({"path": {"a": ".."}});
    assert_eq!(client.refused("semi", &arguments), "invalid_arguments");
    assert_eq!(client.refused("up", &json!({})), "unsupported_path");
    assert_eq!(
        first_lines(&log),
        [
            "GET /keys?a%26b%3Dc=1%26d%3D2&list=x%2Cy,z HTTP/1.1",
            "GET /constrained/7/x HTTP/1.1",
            "GET /literal%3Fa%23b HTTP/1.1",
        ]
    );
}

#[test]
fn the_token_is_sent_as_the_contract_says_or_not_at_all() {
    let (url, log) = api();
    let sent = || {
        let mut log = log.lock().unwrap();
        let heads: Vec<String> = log.drain(..).map(|(head, _)| head.to_lowercase()).collect();
        heads
    };
    let (_dir, mut client) = serve_hostile(&url, Some("TOK"), &[]);
    for tool in ["queryKey", "hostKey", "twoKeys"] {
        assert_eq!(client.refused(tool, &json!({})), "unsupported_credential");
    }
    assert!(sent().is_empty());
    client.call("optionalKey", &json!({}));
    client.call("plain", &json!({}));
    let heads = sent();
    assert!(
        heads[0].contains("authorization: basic tok\r\n"),
        "{heads:?}"
    );
    assert!(!heads[1].contains("tok"), "{heads:?}");

    let (_dir, mut client) = serve_hostile(&url, None, &[]);
    client.call("optionalKey", &json!({}));
    assert!(!sent()[0].contains("authorization"));
    assert_eq!(client.refused("keys", &json!({})), "missing_credential");
    assert!(sent().is_empty());

    let dir = conformance_bundle(None);
    let output = command(dir.path(), &["--json", "serve", "--bundle", "bundle"])
        .env("NASCA_PROBE_TOKEN", "a\r\nX-Evil: 1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(
        text.contains("invalid_token") && !text.contains("Evil"),
        "{text}"
    );
}

#[test]
fn schemas_are_valid_complete_and_without_prose() {
    let (url, log) = api();
    let (_dir, mut client) = serve_hostile(&url, None, &["--allow-mutations"]);
    let tools = client.tools();
    let text = json!(tools).to_string();
    for word in ["PROSE", "Gone", "components", "dynamicRef", "dependencies"] {
        assert!(!text.contains(word), "{word}");
    }
    let tool = tools
        .iter()
        .find(|tool| tool["name"] == "optionalBody")
        .unwrap();
    assert_eq!(
        tool["inputSchema"]["$defs"]["Obj"],
        json!({
            "type": "object",
            "required": ["size"],
            "properties": {
                "size": {"type": "integer", "minimum": 0},
                "kind": {"enum": ["a", "b"]},
                "gone": {"maxLength": 3},
                "none": {},
                "code": {"type": "string", "pattern": "^[a-z\\-]+(?:x|\\d)$"},
                "python": {"type": "string"},
                "flags": {},
                "end": {},
                "one": {"anyOf": [{}, {"type": "string"}]},
                "exact": {"anyOf": [{"type": "integer"}, {"type": "string"}]},
                "never": {},
                "names": {"minProperties": 1},
                "rest": {"allOf": [{}], "properties": {}},
                "null30": {"type": ["string", "null"]},
                "two": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                "next": {"anyOf": [{"$ref": "#/$defs/Obj"}, {"type": "null"}]},
            },
        })
    );
    // Null is no body where none is needed.
    client.call("optionalBody", &json!({"body": null}));
    client.call("optionalBody", &json!({"body": {"size": 1}}));
    let log = log.lock().unwrap();
    let bodies: Vec<&str> = log.iter().map(|(_, body)| body.as_str()).collect();
    assert_eq!(bodies, ["", r#"{"size":1}"#]);
}

#[test]
fn answers_have_limits_and_failures_are_marked() {
    let (url, _log) = api();
    let (_dir, mut client) = serve_hostile(&url, None, &["--timeout-secs", "1"]);
    assert_eq!(client.refused("big", &json!({})), "response_too_large");
    let (value, _) = client.call("nasca_api", &json!({"text": "/files"}));
    let withheld = value["operations"][0]["withheld"].as_str().unwrap();
    assert!(withheld.contains("not one request"), "{value}");
    let (value, failed) = client.call("slow", &json!({}));
    assert!(failed);
    assert_eq!(value["error"]["code"], "request_failed");
    let message = value["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("GET /slow") && !message.contains("probe"),
        "{message}"
    );
    let (value, failed) = client.call("plain", &json!({}));
    assert!(failed);
    assert_eq!(
        (&value["status"], &value["body"]["detail"]),
        (&json!(404), &json!("no"))
    );
}

#[test]
fn a_bundle_is_exactly_what_its_manifest_lists() {
    let serve = ["serve", "--bundle", "bundle"];
    let refused = |change: &dyn Fn(&Path)| {
        let dir = conformance_bundle(None);
        change(&dir.path().join("bundle"));
        code(dir.path(), &serve)
    };
    assert_eq!(
        refused(&|bundle| fs::write(bundle.join("extra.txt"), "x").unwrap()),
        "untrusted_bundle"
    );
    assert_eq!(
        refused(&|bundle| fs::remove_file(bundle.join("README.md")).unwrap()),
        "untrusted_bundle"
    );
    assert_eq!(
        refused(&|bundle| {
            let path = bundle.join("manifest.json");
            let text = fs::read_to_string(&path).unwrap();
            let changed = text.replacen(
                r#""format_version": "1.0""#,
                r#""format_version": "9.0""#,
                1,
            );
            assert_ne!(text, changed);
            fs::write(path, changed).unwrap();
        }),
        "untrusted_bundle"
    );
    #[cfg(unix)]
    {
        // The same contents behind a link are not a file of the bundle.
        let code = refused(&|bundle| {
            let path = bundle.join("openapi.yaml");
            let moved = bundle.parent().unwrap().join("moved.yaml");
            fs::rename(&path, &moved).unwrap();
            std::os::unix::fs::symlink(&moved, &path).unwrap();
        });
        assert_ne!(code, "mcp_error");
        // Keys that cannot be read are not the same as no keys.
        let dir = conformance_bundle(None);
        std::os::unix::fs::symlink("nowhere", dir.path().join("nasca-keys.toml")).unwrap();
        assert_ne!(self::code(dir.path(), &serve), "mcp_error");
    }
}

#[test]
fn a_workspace_is_served_while_its_citations_hold() {
    let demo = nasca(Path::new("."), &["demo", "--keep", "--json"]);
    assert!(demo.status.success(), "{demo:?}");
    let report: Value = serde_json::from_slice(&demo.stdout).unwrap();
    let workspace = PathBuf::from(report["workspace"].as_str().unwrap());
    let repo = workspace.join("repo");
    let (url, _log) = api();
    let mut client = Client::start(&mut command(&repo, &["serve", "--base-url", &url]));
    let (value, _) = client.call("nasca_api", &json!({}));
    assert_eq!(value["contract"]["from"], "workspace");
    assert!(value["offered"].as_u64().unwrap() > 0, "{value}");
    let source = value["operations"][0]["source"].as_str().unwrap();
    let file = repo.join(source.split(':').next().unwrap());
    drop(client);
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("\n{}", text.to_uppercase())).unwrap();
    assert_ne!(code(&repo, &["serve"]), "mcp_error");
    fs::remove_dir_all(workspace).unwrap();
}
