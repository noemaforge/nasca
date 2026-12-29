//! Unit tests for `crate::core::file_contract` (issue #223).

use serde_json::json;

use super::*;
use crate::core::fragment::Citation;

fn sample_citation(file: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "ok".to_owned(),
    }
}

fn sample_doc(artifacts: Vec<FileArtifactDoc>) -> FileContractDoc {
    FileContractDoc {
        version: FILE_CONTRACT_VERSION.to_owned(),
        name: "keel-files".to_owned(),
        artifacts,
    }
}

#[test]
fn json_yaml_toml_key_order_invariance_and_pointer_redaction() {
    let policy = NormalizePolicy {
        sort_keys: true,
        ignore_pointers: vec![
            "/generated_at".to_owned(),
            "/meta/a~1b".to_owned(),
            "/meta/t~0k".to_owned(),
            "/meta/esc~01".to_owned(),
            "/items/1".to_owned(),
        ],
        ..NormalizePolicy::default()
    };

    let json_a = br#"{
        "z": 1,
        "generated_at": "2026-01-01T00:00:00Z",
        "meta": { "b": 2, "a": 1, "a/b": "drop1", "t~k": "drop2", "esc~1": "drop3" },
        "items": ["keep0", "drop-idx-1", "keep2"]
    }"#;
    let json_b = br#"{
        "items": ["keep0", "different-idx-1", "keep2"],
        "meta": { "a": 1, "b": 2, "a/b": "other1", "t~k": "other2", "esc~1": "other3" },
        "generated_at": "2027-02-02T00:00:00Z",
        "z": 1
    }"#;

    let norm_a = normalize_artifact(FileFormatKind::Json, json_a, &policy).unwrap();
    let norm_b = normalize_artifact(FileFormatKind::Json, json_b, &policy).unwrap();
    assert_eq!(norm_a.sha256(), norm_b.sha256());
    assert!(diff_normalized_artifacts(&norm_a, &norm_b, &policy).is_empty());

    // YAML equivalent matches canonical JSON.
    let yaml = br#"
z: 1
meta:
  a: 1
  b: 2
  a/b: yaml-ignored
  t~k: yaml-ignored
  esc~1: yaml-ignored
items:
  - keep0
  - yaml-drop
  - keep2
generated_at: "now"
"#;
    let norm_yaml = normalize_artifact(FileFormatKind::Yaml, yaml, &policy).unwrap();
    assert_eq!(norm_a.sha256(), norm_yaml.sha256());

    // TOML equivalent matches canonical JSON.
    let toml_bytes = br#"
z = 1
generated_at = "later"
items = ["keep0", "toml-drop", "keep2"]

[meta]
b = 2
a = 1
"a/b" = "toml-drop"
"t~k" = "toml-drop"
"esc~1" = "toml-drop"
"#;
    let norm_toml = normalize_artifact(FileFormatKind::Toml, toml_bytes, &policy).unwrap();
    assert_eq!(norm_a.sha256(), norm_toml.sha256());

    // Concrete JSON diff reports exact RFC 6901 pointer paths including ~0/~1 escaping.
    let changed = br#"{
        "z": 2,
        "meta": { "a": 1, "b": 2, "keep/slash": "bad" },
        "items": ["keep0", "keep2"]
    }"#;
    let simple = NormalizePolicy::default();
    let base = normalize_artifact(
        FileFormatKind::Json,
        br#"{"z":1,"meta":{"a":1,"b":2,"keep/slash":"good"},"items":["keep0","keep2"]}"#,
        &simple,
    )
    .unwrap();
    let drifted = normalize_artifact(FileFormatKind::Json, changed, &simple).unwrap();
    let diffs = diff_normalized_artifacts(&base, &drifted, &simple);
    let locs: Vec<&str> = diffs.iter().map(|d| d.location.as_str()).collect();
    assert!(locs.contains(&"/z"));
    assert!(locs.contains(&"/meta/keep~1slash"));
}

#[test]
fn invalid_json_pointer_escape_and_non_finite_yaml_fail_cleanly() {
    let mut val = json!({"a": 1});
    assert!(remove_json_pointer(&mut val, "/bad~2escape").is_err());
    assert!(remove_json_pointer(&mut val, "no-leading-slash").is_err());
    assert!(
        normalize_artifact(
            FileFormatKind::Yaml,
            b"value: .nan\n",
            &NormalizePolicy::default()
        )
        .is_err()
    );
}

#[test]
fn captions_srt_and_vtt_bom_crlf_multiline_and_tolerance() {
    let policy = NormalizePolicy {
        strip_bom: true,
        normalize_newlines: true,
        trim_trailing_whitespace: true,
        timestamp_tolerance_ms: 50,
        ..NormalizePolicy::default()
    };

    // SRT with UTF-8 BOM, CRLF, trailing whitespace, multiline text, and emoji UTF-8.
    let mut srt_a = vec![0xEF, 0xBB, 0xBF];
    srt_a.extend_from_slice(
        "1\r\n00:00:01,000 --> 00:00:03,500\r\nHello world   \r\nSecond line \u{1F3AC}\r\n\r\n00:00:05,000 --> 00:00:07,000\r\nCue without ID\r\n"
            .as_bytes(),
    );
    let srt_b =
        "1\n00:00:01,040 --> 00:00:03,460\nHello world\nSecond line \u{1F3AC}\n\n2\n00:00:05,000 --> 00:00:07,000\nCue without ID\n"
            .as_bytes();

    let norm_a = normalize_artifact(FileFormatKind::Srt, &srt_a, &policy).unwrap();
    let norm_b = normalize_artifact(FileFormatKind::Srt, srt_b, &policy).unwrap();
    assert!(diff_normalized_artifacts(&norm_a, &norm_b, &policy).is_empty());

    // Beyond tolerance triggers CueTimestampDrift.
    let tight = NormalizePolicy {
        timestamp_tolerance_ms: 10,
        ..policy.clone()
    };
    let diffs = diff_normalized_artifacts(&norm_a, &norm_b, &tight);
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].kind, FileViolationKind::CueTimestampDrift);
    assert_eq!(diffs[0].location, "cue:0");

    // VTT with header metadata, NOTE block, MM:SS.mmm short form, and cue settings.
    let vtt_a = b"\xEF\xBB\xBFWEBVTT - Demo\r\nKind: captions\r\n\r\nNOTE ignore me\r\n\r\nintro\r\n00:01.000 --> 00:02.500 align:start\r\nLine one\r\n\r\n01:01:02.000 --> 01:01:04.000\r\nLine two\r\n";
    let cues = parse_captions(FileFormatKind::Vtt, vtt_a, &policy).unwrap();
    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].start_ms, 1_000);
    assert_eq!(cues[0].end_ms, 2_500);
    assert_eq!(cues[1].start_ms, 3_662_000);
    assert_eq!(cues[1].end_ms, 3_664_000);

    // Text drift + count mismatch.
    let vtt_b = b"WEBVTT\n\n00:01.000 --> 00:02.500\nDifferent\n";
    let cues_b = parse_captions(FileFormatKind::Vtt, vtt_b, &policy).unwrap();
    let cdiffs = diff_captions(&cues, &cues_b, 0);
    assert_eq!(cdiffs.len(), 2);
    assert_eq!(cdiffs[0].kind, CaptionDiffKind::CueTextDrift);
    assert_eq!(cdiffs[1].kind, CaptionDiffKind::CueCountMismatch);

    // BOM rejection when strip_bom = false.
    let keep_bom = NormalizePolicy {
        strip_bom: false,
        ..policy
    };
    assert!(parse_captions(FileFormatKind::Vtt, vtt_a, &keep_bom).is_err());

    // Malformed timestamps & headers & UTF-8 & overflow never panic.
    let default_p = NormalizePolicy::default();
    assert!(
        parse_captions(
            FileFormatKind::Vtt,
            b"NOTVTT\n\n00:01.000 --> 00:02.000\nhi",
            &default_p
        )
        .is_err()
    );
    assert!(
        parse_captions(
            FileFormatKind::Vtt,
            b"WEBVTT\n00:01.000 --> 00:02.000\nhi",
            &default_p
        )
        .is_err()
    );
    assert!(
        parse_captions(
            FileFormatKind::Srt,
            b"1\n00:61:00,000 --> 00:62:00,000\nhi",
            &default_p
        )
        .is_err()
    );
    assert!(
        parse_captions(
            FileFormatKind::Srt,
            b"1\n00:00:05,000 --> 00:00:02,000\nhi",
            &default_p
        )
        .is_err()
    );
    assert!(
        parse_captions(
            FileFormatKind::Srt,
            b"1\n00:00:01.000 --> 00:00:02.000\nhi",
            &default_p
        )
        .is_err()
    );
    assert!(
        parse_captions(
            FileFormatKind::Srt,
            b"1\n99999999999999999999:00:00,000 --> 99999999999999999999:00:01,000\nhi",
            &default_p
        )
        .is_err()
    );
    assert!(parse_captions(FileFormatKind::Srt, &[0xFF, 0xFE, 0xFD], &default_p).is_err());
}

#[test]
fn wire_text_redactions_and_raw_bytes() {
    let policy = NormalizePolicy {
        redact_patterns: vec![
            r"run-[0-9]+".to_owned(),
            r"\d{4}-\d{2}-\d{2}T\S+".to_owned(),
        ],
        ..NormalizePolicy::default()
    };
    let a = b"plan run-123 at 2026-01-01T00:00:00Z  \r\nstep encode ok\r\n";
    let b = b"plan run-999 at 2027-09-09T12:34:56Z\nstep encode ok\n";
    let na = normalize_artifact(FileFormatKind::WireText, a, &policy).unwrap();
    let nb = normalize_artifact(FileFormatKind::WireText, b, &policy).unwrap();
    assert!(diff_normalized_artifacts(&na, &nb, &policy).is_empty());

    let c = b"plan run-999 at 2027-09-09T12:34:56Z\nstep mux ok\n";
    let nc = normalize_artifact(FileFormatKind::WireText, c, &policy).unwrap();
    let diffs = diff_normalized_artifacts(&na, &nc, &policy);
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].location, "line:2");

    // Invalid regex fails cleanly instead of panicking.
    let bad = NormalizePolicy {
        redact_patterns: vec!["[unclosed".to_owned()],
        ..NormalizePolicy::default()
    };
    assert!(normalize_artifact(FileFormatKind::WireText, b"hi", &bad).is_err());

    // RawBytes exact comparison.
    let r1 = normalize_artifact(FileFormatKind::RawBytes, &[1, 2, 3], &policy).unwrap();
    let r2 = normalize_artifact(FileFormatKind::RawBytes, &[1, 2, 4], &policy).unwrap();
    assert_eq!(diff_normalized_artifacts(&r1, &r1, &policy).len(), 0);
    let rdiff = diff_normalized_artifacts(&r1, &r2, &policy);
    assert_eq!(rdiff.len(), 1);
    assert_eq!(rdiff[0].location, "bytes");
    assert!(rdiff[0].detail.contains("sha256:"));
}

#[test]
fn schema_subset_validator_covers_all_keywords() {
    let schema = json!({
        "type": "object",
        "required": ["id", "version", "tags", "status", "choice", "exact"],
        "additionalProperties": false,
        "properties": {
            "id": { "type": "string", "minLength": 2, "maxLength": 10, "pattern": "^[a-z0-9-]+$" },
            "version": { "type": "integer", "minimum": 1, "maximum": 5 },
            "note": { "type": ["string", "null"] },
            "tags": { "type": "array", "items": { "type": "string", "minLength": 1 } },
            "status": { "enum": ["ready", "pending"] },
            "choice": { "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 10 }] },
            "exact": { "const": "v1" },
            "extra_ok": { "anyOf": [{ "type": "boolean" }, { "type": "number", "maximum": 3.5 }] }
        }
    });

    let valid = json!({
        "id": "clip-1",
        "version": 2,
        "note": null,
        "tags": ["a", "b"],
        "status": "ready",
        "choice": 12,
        "exact": "v1",
        "extra_ok": 2.5
    });
    assert!(validate_json_schema(&schema, &valid).is_empty());

    let invalid = json!({
        "id": "A",
        "version": 9,
        "tags": [""],
        "status": "bad",
        "choice": 3,
        "exact": "v2",
        "unexpected": true
    });
    let errs = validate_json_schema(&schema, &invalid);
    let keywords: Vec<&str> = errs.iter().map(|e| e.keyword.as_str()).collect();
    assert!(keywords.contains(&"minLength"));
    assert!(keywords.contains(&"pattern"));
    assert!(keywords.contains(&"maximum"));
    assert!(keywords.contains(&"enum"));
    assert!(keywords.contains(&"oneOf"));
    assert!(keywords.contains(&"const"));
    assert!(keywords.contains(&"additionalProperties"));
    assert!(errs.iter().any(|e| e.pointer == "/tags/0"));
}

#[test]
fn fingerprint_invariance_port_gate_precedence_and_briefs() {
    let art_a = FileArtifactDoc {
        id: "manifest".to_owned(),
        path_pattern: "mediastore/manifest.json".to_owned(),
        format: FileFormatKind::Json,
        normalize: NormalizePolicy {
            ignore_pointers: vec!["/b".to_owned(), "/a".to_owned()],
            redact_patterns: vec!["z".to_owned(), "a".to_owned()],
            ..NormalizePolicy::default()
        },
        schema: Some(json!({ "properties": { "b": {}, "a": {} }, "type": "object" })),
        golden_path: Some("testdata/manifest.json".to_owned()),
        required_fields: vec!["z".to_owned(), "a".to_owned()],
        cli_command: Some("keel store".to_owned()),
        citations: vec![sample_citation("src/store.go")],
    };
    let art_b = FileArtifactDoc {
        id: "captions".to_owned(),
        path_pattern: "out/track.vtt".to_owned(),
        format: FileFormatKind::Vtt,
        normalize: NormalizePolicy::default(),
        schema: None,
        golden_path: Some("testdata/track.vtt".to_owned()),
        required_fields: Vec::new(),
        cli_command: None,
        citations: Vec::new(),
    };

    let doc1 = sample_doc(vec![art_a.clone(), art_b.clone()]);
    let doc1_reordered = sample_doc(vec![
        art_b,
        FileArtifactDoc {
            normalize: NormalizePolicy {
                ignore_pointers: vec!["/a".to_owned(), "/b".to_owned(), "/a".to_owned()],
                redact_patterns: vec!["a".to_owned(), "z".to_owned()],
                ..NormalizePolicy::default()
            },
            schema: Some(json!({ "type": "object", "properties": { "a": {}, "b": {} } })),
            required_fields: vec!["a".to_owned(), "z".to_owned()],
            citations: vec![sample_citation("other/file.go")],
            ..art_a.clone()
        },
    ]);
    assert!(doc1.validate().is_ok());

    let fp1 = file_contract_fingerprint(&doc1);
    let fp2 = file_contract_fingerprint(&doc1_reordered);
    assert_eq!(fp1, fp2);
    assert_eq!(file_fingerprint_sha256(&fp1), file_fingerprint_sha256(&fp2));
    assert!(diff_file_fingerprints(&fp1, &fp2).is_empty());

    // Schema body change triggers Changed delta even though has_schema is still true.
    let doc_schema_changed = sample_doc(vec![FileArtifactDoc {
        schema: Some(json!({ "type": "object", "required": ["id"] })),
        ..art_a
    }]);
    let fp_changed = file_contract_fingerprint(&doc_schema_changed);
    let deltas = diff_file_fingerprints(&fp1, &fp_changed);
    assert!(
        deltas
            .iter()
            .any(|d| d.class == FingerprintDeltaClass::Changed
                && matches!(&d.target, FileDeltaTarget::Schema { id } if id == "manifest"))
    );

    // Port-gate precedence: skew (5) > missing evidence (4) > drift (3) > pass (0).
    let mut fp_skew = fp2.clone();
    fp_skew.version = 2;
    let ev_ok = FileDocPortEvidence {
        required: vec!["manifest".to_owned(), "captions".to_owned()],
        covered: vec!["manifest".to_owned(), "captions".to_owned()],
        stale: Vec::new(),
    };
    let flags = PortFlags::default();
    assert_eq!(
        file_port_gate(
            flags,
            &fp1,
            &fp_skew,
            None,
            &[FileViolationKind::ContentDrift]
        )
        .exit_code,
        PORT_EXIT_SKEW
    );
    assert_eq!(
        file_port_gate(
            flags,
            &fp1,
            &fp_changed,
            None,
            &[FileViolationKind::ContentDrift]
        )
        .exit_code,
        PORT_EXIT_EVIDENCE_MISSING
    );
    assert_eq!(
        file_port_gate(flags, &fp1, &fp_changed, Some(&ev_ok), &[]).exit_code,
        PORT_EXIT_DRIFT
    );
    assert_eq!(
        file_port_gate(flags, &fp1, &fp2, Some(&ev_ok), &[]).exit_code,
        0
    );

    // Deterministic brief markdown & JSON.
    let bundle = build_file_brief_bundle(&doc1, |a| {
        a.golden_path.as_ref().map(|p| format!("sample from {p}"))
    });
    assert_eq!(bundle.artifacts[0].id, "captions");
    assert_eq!(bundle.artifacts[1].id, "manifest");
    let md = render_file_brief_markdown(&bundle);
    assert!(md.contains("# File-Format Port Brief: keel-files"));
    assert!(md.contains("## `manifest`"));
    assert!(md.contains("sample from testdata/manifest.json"));
}

#[test]
fn multi_index_array_ignore_pointers_and_large_integer_const() {
    let policy = NormalizePolicy {
        ignore_pointers: vec!["/items/0".to_owned(), "/items/1".to_owned()],
        ..NormalizePolicy::default()
    };
    let a = normalize_artifact(
        FileFormatKind::Json,
        br#"{"items":["x","y","keep"]}"#,
        &policy,
    )
    .unwrap();
    let b = normalize_artifact(
        FileFormatKind::Json,
        br#"{"items":["1","2","keep"]}"#,
        &policy,
    )
    .unwrap();
    assert_eq!(a.sha256(), b.sha256());
    assert_eq!(a.as_json().unwrap(), &json!({"items": ["keep"]}));

    // > 2^53 integer equality must not collide via f64 rounding.
    let schema = json!({ "const": 9007199254740992u64 });
    assert!(validate_json_schema(&schema, &json!(9007199254740992u64)).is_empty());
    assert!(!validate_json_schema(&schema, &json!(9007199254740993u64)).is_empty());
}
