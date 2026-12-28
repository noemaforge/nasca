use super::*;
use serde_json::Value;
use std::collections::BTreeMap;

#[test]
fn golden_full_spec_with_typed_and_inline_routes() {
    let schemas = vec![schema_fragment(), request_schema_fragment()];
    let routes = vec![typed_route(), inline_route(), sse_route()];
    let evidence = vec![
        PointerEvidence::new("/paths/POST ~1api~1runs", Evidence::Observed(3)),
        PointerEvidence::new("/components/schemas/RunSummary", Evidence::Static),
    ];
    let input = fixture_input(&schemas, &routes, &evidence);
    let output = emit(&input).expect("emit spec");

    let expected_yaml = r##"openapi: "3.1.0"
info:
  title: "Simulation API"
  version: "1.2.3"
paths:
  "/api/runs":
    post:
      summary: "Create a new simulation run."
      description: "Starts a simulation run and returns its summary."
      requestBody:
        content:
          "application/json":
            schema:
              $ref: "#/components/schemas/CreateRunRequest"
      responses:
        "201":
          description: "Run created."
          content:
            "application/json":
              schema:
                $ref: "#/components/schemas/RunSummary"
        "401":
          description: "Unauthorized"
      security:
        - operatorPasscode: []
  "/api/runs/{id}":
    get:
      parameters:
        - name: "id"
          in: "path"
          required: true
          description: "Run identifier."
          schema:
            type: "string"
      responses:
        "200":
          description: "OK"
          headers:
            X-Request-Id:
              description: "Correlation id."
              required: false
              schema:
                type: "string"
          content:
            "application/json":
              schema:
                type: "object"
                required:
                  - "ok"
                properties:
                  ok:
                    type: "boolean"
  "/api/runs/{id}/replay/stream":
    get:
      parameters:
        - name: "id"
          in: "path"
          required: true
          schema:
            type: "string"
      responses:
        "200":
          description: "Event stream."
          content:
            "text/event-stream": {}
      x-transport: "sse"
components:
  schemas:
    CreateRunRequest:
      type: "object"
      required:
        - "seed"
      properties:
        seed:
          type: "integer"
    RunSummary:
      type: "object"
      description: "Summary metadata for a simulation run."
      required:
        - "id"
        - "seed"
      properties:
        id:
          type: "string"
        seed:
          type: "integer"
        tags:
          type: "array"
          items:
            type: "string"
  securitySchemes:
    operatorPasscode:
      type: "http"
      scheme: "bearer"
"##;
    assert_eq!(output.yaml, expected_yaml);

    let expected_json = r#"{
  "openapi": "3.1.0",
  "format_version": "1.2",
  "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
  "elements": {
    "/components/schemas/CreateRunRequest": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/protocol.rs",
        "start_line": 10,
        "end_line": 12
      }
    },
    "/components/schemas/CreateRunRequest/properties/seed": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/protocol.rs",
        "start_line": 12,
        "end_line": 12
      }
    },
    "/components/schemas/RunSummary": {
      "evidence": "static",
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 120,
        "end_line": 123
      }
    },
    "/components/schemas/RunSummary/description": {
      "evidence": "inferred"
    },
    "/components/schemas/RunSummary/properties/id": {
      "evidence": "static",
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 121,
        "end_line": 121
      }
    },
    "/components/schemas/RunSummary/properties/seed": {
      "evidence": "static",
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 122,
        "end_line": 122
      }
    },
    "/components/schemas/RunSummary/properties/tags": {
      "evidence": "static",
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 123,
        "end_line": 123
      }
    },
    "/components/schemas/RunSummary/properties/tags/items": {
      "evidence": "static",
      "citation": {
        "file": "sim/src/domain.rs",
        "start_line": 123,
        "end_line": 123
      }
    },
    "/components/securitySchemes/operatorPasscode": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 485,
        "end_line": 487
      }
    },
    "/paths/GET ~1api~1runs~1{id}": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 335,
        "end_line": 335
      }
    },
    "/paths/GET ~1api~1runs~1{id}/parameters/0": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 521,
        "end_line": 521
      }
    },
    "/paths/GET ~1api~1runs~1{id}/parameters/0/description": {
      "evidence": "inferred"
    },
    "/paths/GET ~1api~1runs~1{id}/responses/200": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 482,
        "end_line": 482
      }
    },
    "/paths/GET ~1api~1runs~1{id}/responses/200/headers/X-Request-Id": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 483,
        "end_line": 483
      }
    },
    "/paths/GET ~1api~1runs~1{id}/responses/200/headers/X-Request-Id/description": {
      "evidence": "inferred"
    },
    "/paths/GET ~1api~1runs~1{id}/responses/200/properties/ok": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 482,
        "end_line": 482
      }
    },
    "/paths/GET ~1api~1runs~1{id}~1replay~1stream": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 336,
        "end_line": 336
      }
    },
    "/paths/GET ~1api~1runs~1{id}~1replay~1stream/parameters/0": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 556,
        "end_line": 556
      }
    },
    "/paths/GET ~1api~1runs~1{id}~1replay~1stream/responses/200": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 560,
        "end_line": 560
      }
    },
    "/paths/GET ~1api~1runs~1{id}~1replay~1stream/responses/200/description": {
      "evidence": "inferred"
    },
    "/paths/POST ~1api~1runs": {
      "evidence": "observed:3",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 334,
        "end_line": 334
      }
    },
    "/paths/POST ~1api~1runs/description": {
      "evidence": "inferred"
    },
    "/paths/POST ~1api~1runs/requestBody": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 482,
        "end_line": 482
      }
    },
    "/paths/POST ~1api~1runs/responses/201": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 505,
        "end_line": 505
      }
    },
    "/paths/POST ~1api~1runs/responses/201/description": {
      "evidence": "inferred"
    },
    "/paths/POST ~1api~1runs/responses/401": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 486,
        "end_line": 486
      }
    },
    "/paths/POST ~1api~1runs/security": {
      "evidence": "cited",
      "citation": {
        "file": "sim/src/server.rs",
        "start_line": 485,
        "end_line": 487
      }
    },
    "/paths/POST ~1api~1runs/summary": {
      "evidence": "inferred"
    }
  }
}
"#;
    assert_eq!(output.evidence_json, expected_json);

    // The golden sidecar is also the schema's own regression fixture:
    // a shape change here must be reflected in evidence-v1.schema.json.
    let expected_value: Value = serde_json::from_str(expected_json).expect("golden sidecar");
    let schema: Value =
        serde_json::from_str(include_str!("../../../../schemas/evidence-v1.schema.json"))
            .expect("evidence schema parses");
    let validator = jsonschema::validator_for(&schema).expect("compile evidence schema");
    let schema_errors: Vec<String> = validator
        .iter_errors(&expected_value)
        .map(|error| error.to_string())
        .collect();
    assert!(
        schema_errors.is_empty(),
        "golden evidence.json violates evidence-v1.schema.json: {schema_errors:#?}"
    );
}
#[test]
fn sidecar_provenance_is_optional_and_preserves_default_shape() {
    let schemas = vec![schema_fragment()];
    let without = emit(&EmitInput::new(&schemas, &[], &[])).expect("emit without provenance");
    let without_json: Value = serde_json::from_str(&without.evidence_json).expect("parse sidecar");
    assert_eq!(without_json["openapi"], "3.1.0");
    assert!(
        without_json.get("provenance").is_none(),
        "provenance must be omitted when not supplied: {without_json}"
    );
    assert!(without_json["elements"].is_object());

    let provenance = EvidenceProvenance {
        commit: "abc123".to_owned(),
        nasca_version: "0.1.0".to_owned(),
        generated_at: "2026-12-17T04:00:21Z".to_owned(),
    };
    let with = emit(&EmitInput::new(&schemas, &[], &[]).with_provenance(provenance.clone()))
        .expect("emit with provenance");
    let with_json: Value = serde_json::from_str(&with.evidence_json).expect("parse sidecar");
    assert_eq!(with_json["openapi"], "3.1.0");
    assert_eq!(with_json["provenance"]["commit"], "abc123");
    assert_eq!(with_json["provenance"]["nasca_version"], "0.1.0");
    assert_eq!(
        with_json["provenance"]["generated_at"],
        "2026-12-17T04:00:21Z"
    );
    assert_eq!(with_json["elements"], without_json["elements"]);
    assert_eq!(with.yaml, without.yaml);

    // Empty workspace sidecar keeps provenance and an empty elements map.
    let empty = emit(&EmitInput::new(&[], &[], &[]).with_provenance(provenance))
        .expect("emit empty with provenance");
    let empty_json: Value = serde_json::from_str(&empty.evidence_json).expect("parse sidecar");
    assert_eq!(empty_json["provenance"]["commit"], "abc123");
    assert!(
        empty_json["elements"]
            .as_object()
            .expect("elements object")
            .is_empty()
    );
}
#[test]
fn sidecar_carries_format_version_and_schema_url() {
    let schemas = vec![schema_fragment()];
    let output = emit(&EmitInput::new(&schemas, &[], &[])).expect("emit sidecar");
    let json: Value = serde_json::from_str(&output.evidence_json).expect("parse sidecar");
    assert_eq!(json["format_version"], EVIDENCE_FORMAT_VERSION);
    assert_eq!(json["format_version"], "1.2");
    assert_eq!(json["$schema"], EVIDENCE_SCHEMA_URL);
    assert_eq!(json["openapi"], "3.1.0");
}
#[test]
fn runtime_sanity_rejects_invalid_sidecar_entries() {
    let entry = |evidence: Evidence, citation: Option<Citation>| RecordedEntry {
        evidence,
        citation,
        depends_on: Vec::new(),
    };
    let render = |pointer: &str, entry: RecordedEntry| {
        render_evidence_json(&BTreeMap::from([(pointer.to_owned(), entry)]), &[], None)
    };

    // A well-formed entry renders.
    assert!(
        render(
            "/components/schemas/Run",
            entry(
                Evidence::Observed(2),
                Some(citation("src/server.rs", 5, 6, "pub struct Run {"))
            )
        )
        .is_ok()
    );

    let bad_pointer = render("components/schemas/Run", entry(Evidence::Cited, None))
        .expect_err("pointer without a leading slash is rejected");
    assert!(matches!(
        bad_pointer,
        EmitError::InvalidSidecarEntry { ref pointer, .. } if pointer == "components/schemas/Run"
    ));

    assert!(matches!(
        render("/paths/GET ~1x", entry(Evidence::Observed(0), None)),
        Err(EmitError::InvalidSidecarEntry { .. })
    ));
    assert!(matches!(
        render(
            "/paths/GET ~1x",
            entry(Evidence::Cited, Some(citation("", 1, 1, "line")))
        ),
        Err(EmitError::InvalidSidecarEntry { .. })
    ));
    assert!(matches!(
        render(
            "/paths/GET ~1x",
            entry(
                Evidence::Cited,
                Some(citation("src/server.rs", 0, 1, "line"))
            )
        ),
        Err(EmitError::InvalidSidecarEntry { .. })
    ));
    assert!(matches!(
        render(
            "/paths/GET ~1x",
            entry(
                Evidence::Cited,
                Some(citation("src/server.rs", 9, 4, "line"))
            )
        ),
        Err(EmitError::InvalidSidecarEntry { .. })
    ));

    // Dependency entries are sanity-checked too.
    let with_dependency = |dependency: Dependency| RecordedEntry {
        evidence: Evidence::Cited,
        citation: None,
        depends_on: vec![dependency],
    };
    let valid_dependency = Dependency {
        file: "src/ids.rs".to_owned(),
        start_line: Some(1),
        end_line: Some(3),
        kind: crate::core::dependency::DependencyKind::TypeDefinition,
        name: Some("RunId".to_owned()),
        snippet: None,
    };
    assert!(render("/paths/GET ~1x", with_dependency(valid_dependency.clone())).is_ok());
    let mut empty_file = valid_dependency.clone();
    empty_file.file = String::new();
    assert!(matches!(
        render("/paths/GET ~1x", with_dependency(empty_file)),
        Err(EmitError::InvalidSidecarEntry { .. })
    ));
    let mut inverted = valid_dependency;
    inverted.end_line = Some(0);
    assert!(matches!(
        render("/paths/GET ~1x", with_dependency(inverted)),
        Err(EmitError::InvalidSidecarEntry { .. })
    ));
}
#[test]
fn nullable_types_use_2020_12_type_arrays_not_nullable_keyword() {
    let schemas = vec![schema_fragment()];
    let input = EmitInput::new(&schemas, &[], &[])
        .with_nullable_pointers(["/components/schemas/RunSummary/properties/id"]);
    let output = emit(&input).expect("emit nullable spec");
    assert!(
        output
            .yaml
            .contains("        id:\n          type: [\"string\", \"null\"]\n"),
        "{}",
        output.yaml
    );
    assert!(!output.yaml.contains("nullable"));
    assert_eq!(
        json_schema_type_array(SchemaType::String, true),
        vec!["string", "null"]
    );
    assert_eq!(json_schema_type_array(SchemaType::Null, true), vec!["null"]);
    assert_eq!(
        json_schema_type_array(SchemaType::Integer, false),
        vec!["integer"]
    );
}
