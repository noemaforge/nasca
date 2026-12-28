use super::*;

fn walk(yaml: &str) -> SpecWalk {
    let spec: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).expect("yaml");
    walk_spec(&spec)
}

#[test]
fn pointer_and_grade_grammar_mirror_the_published_schema() {
    for valid in [
        "/paths",
        "/paths/GET ~1api~1runs",
        "/components/schemas/Run",
        "/components/schemas/Run/properties/weird~1name~0x",
        "/components/securitySchemes/bearer",
        "/x-static-fallback/responses/200",
    ] {
        assert!(valid_evidence_pointer(valid), "{valid}");
    }
    for invalid in [
        "/openapi",
        "/paths/",
        "/paths//x",
        "/paths/a~2b",
        "/components/parameters/x",
    ] {
        assert!(!valid_evidence_pointer(invalid), "{invalid}");
    }

    assert_eq!(parse_grade("inferred"), Some(Evidence::Inferred));
    assert_eq!(parse_grade("static"), Some(Evidence::Static));
    assert_eq!(parse_grade("observed:3"), Some(Evidence::Observed(3)));
    for invalid in ["observed:0", "observed:01", "observed:", "bogus", ""] {
        assert_eq!(parse_grade(invalid), None, "{invalid}");
    }
}

#[test]
fn walk_covers_operations_schemas_and_optional_response_descriptions() {
    let walk = walk(
        r##"
openapi: "3.1.0"
paths:
  "/api/runs":
    post:
      summary: Create a run.
      parameters:
        - name: limit
          in: query
          description: Page size.
      requestBody:
        description: Run parameters.
        content:
          application/json:
            schema:
              type: object
              properties:
                seed:
                  type: integer
                  description: Seed value.
      responses:
        "201":
          description: Created.
          headers:
            X-Rate:
              schema:
                type: array
                items:
                  type: string
          content:
            application/json:
              schema:
                type: object
                properties:
                  id:
                    type: string
      security:
        - bearer: []
components:
  schemas:
    Run:
      description: A run.
      properties:
        tags:
          type: array
          items:
            type: string
  securitySchemes:
    bearer:
      type: http
      scheme: bearer
x-static-fallback:
  method: GET
  path: "/*"
  responses:
    "200":
      description: OK
"##,
    );
    for required in [
        "/paths/POST ~1api~1runs",
        "/paths/POST ~1api~1runs/summary",
        "/paths/POST ~1api~1runs/parameters/0",
        "/paths/POST ~1api~1runs/parameters/0/description",
        "/paths/POST ~1api~1runs/requestBody",
        "/paths/POST ~1api~1runs/requestBody/description",
        "/paths/POST ~1api~1runs/requestBody/properties/seed",
        "/paths/POST ~1api~1runs/requestBody/properties/seed/description",
        "/paths/POST ~1api~1runs/responses/201",
        "/paths/POST ~1api~1runs/responses/201/headers/X-Rate",
        "/paths/POST ~1api~1runs/responses/201/headers/X-Rate/items",
        "/paths/POST ~1api~1runs/responses/201/properties/id",
        "/paths/POST ~1api~1runs/security",
        "/components/schemas/Run",
        "/components/schemas/Run/description",
        "/components/schemas/Run/properties/tags",
        "/components/schemas/Run/properties/tags/items",
        "/components/securitySchemes/bearer",
        "/x-static-fallback",
        "/x-static-fallback/responses/200",
    ] {
        assert!(walk.required.contains_key(required), "missing {required}");
    }
    // The response description always exists in YAML (drafted text or
    // reason phrase), so an evidence entry for it is allowed but not
    // required.
    assert!(
        walk.allowed
            .contains_key("/paths/POST ~1api~1runs/responses/201/description")
    );
    assert!(
        !walk
            .required
            .contains_key("/paths/POST ~1api~1runs/responses/201/description")
    );
}

#[test]
fn evidence_validation_rejects_span_cap_and_pointer_violations() {
    let value = serde_json::json!({
        "openapi": "3.1.0",
        "format_version": "1.0",
        "$schema": EVIDENCE_SCHEMA_URL,
        "elements": {
            "/paths/GET ~1ok": {
                "evidence": "cited",
                "citation": {"file": "src/lib.rs", "start_line": 5, "end_line": 30}
            },
            "/not-a-pointer": {"evidence": "cited"},
            "/paths/GET ~1bad": {"evidence": "observed:0"}
        }
    });
    let parsed = validate_evidence(&value);
    assert!(!parsed.fatal);
    assert!(parsed.elements.is_empty());
    let errors = parsed.all_errors();
    assert!(
        errors.iter().any(|error| error.contains("cap")),
        "{:?}",
        errors
    );
    assert!(
        errors.iter().any(|error| error.contains("not a canonical")),
        "{:?}",
        errors
    );
    assert!(
        errors.iter().any(|error| error.contains("observed:0")),
        "{:?}",
        errors
    );
}

#[test]
fn serde_rename_spellings_cover_common_conventions() {
    let spellings = serde_rename_spellings("build_shelter");
    for expected in [
        "BuildShelter",
        "buildShelter",
        "BUILD_SHELTER",
        "build-shelter",
    ] {
        assert!(spellings.contains(&expected.to_owned()), "{spellings:?}");
    }
    assert!(!spellings.contains(&"build_shelter".to_owned()));
    assert_eq!(
        serde_rename_spellings("everyone"),
        vec!["EVERYONE".to_owned(), "Everyone".to_owned()]
    );
    // camelCase wire names retry the declared snake_case spelling.
    let spellings = serde_rename_spellings("runId");
    for expected in ["run_id", "run-id", "RunId", "RUN_ID"] {
        assert!(spellings.contains(&expected.to_owned()), "{spellings:?}");
    }
    // Acronym runs split before the final lowercase letter.
    let spellings = serde_rename_spellings("httpServer");
    for expected in ["http_server", "HttpServer", "HTTP_SERVER", "http-server"] {
        assert!(spellings.contains(&expected.to_owned()), "{spellings:?}");
    }
    assert!(serde_rename_spellings("characterIDs").contains(&"CharacterIDs".to_owned()));
}

#[test]
fn orphan_pointer_classification_still_anchors_by_kind() {
    let operation = element_from_pointer("/paths/GET ~1ghost").expect("operation");
    assert_eq!(operation.label, "operation");
    assert_eq!(
        operation.target,
        Some(AnchorTarget::operation("GET", "/ghost"))
    );

    let property = element_from_pointer("/components/schemas/Run/properties/tags/items")
        .expect("schema property");
    assert_eq!(property.label, "schemaProperty");
    assert_eq!(property.target, Some(AnchorTarget::identifier("tags")));

    let response = element_from_pointer("/paths/GET ~1x/responses/404").expect("response");
    assert_eq!(response.label, "response");
    assert_eq!(response.target, Some(AnchorTarget::status_code(404)));

    let fallback_response =
        element_from_pointer("/x-static-fallback/responses/200").expect("fallback response");
    assert_eq!(fallback_response.label, "response");
    assert_eq!(
        fallback_response.target,
        Some(AnchorTarget::status_code(200))
    );

    let description =
        element_from_pointer("/components/schemas/Run/description").expect("description");
    assert_eq!(description.label, "description");
    assert_eq!(description.target, None);
}

#[test]
fn citation_file_must_be_relative_without_traversal() {
    for file in [
        "/etc/passwd",
        "../secret.rs",
        "src/../../x.rs",
        "./src/lib.rs",
    ] {
        let value = serde_json::json!({
            "file": file,
            "start_line": 1,
            "end_line": 1
        });
        let errors = validate_citation("/paths/~1x/get", &value)
            .expect_err("non-relative citation file is rejected");
        assert!(
            errors
                .iter()
                .any(|error| error.contains("relative path without parent traversal")),
            "{file}: {errors:?}"
        );
    }
    let value = serde_json::json!({
        "file": "src/lib.rs",
        "start_line": 1,
        "end_line": 1
    });
    assert!(validate_citation("/paths/~1x/get", &value).is_ok());
}
