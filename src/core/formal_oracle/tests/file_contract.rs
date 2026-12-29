use super::*;
use crate::core::file_contract::{
    ModelArtifactSpec, ModelArtifactStatus, ModelFileContractSpec, ModelFileDelta,
    ModelFileDeltaTarget, ModelFileFormatKind, ModelFilePortEvidence, ModelFileViolationKind,
    ModelNormalizePolicy, ModelSubtitleCue, model_compare_artifact_status,
    model_diff_file_fingerprints, model_file_evidence_gap, model_file_fingerprint,
    model_file_port_gate, model_file_uncovered,
};

fn parse_file_format_kind(value: &Value) -> ModelFileFormatKind {
    match expect_str(value, "ModelFileFormatKind") {
        "json" => ModelFileFormatKind::Json,
        "yaml" => ModelFileFormatKind::Yaml,
        "toml" => ModelFileFormatKind::Toml,
        "srt" => ModelFileFormatKind::Srt,
        "vtt" => ModelFileFormatKind::Vtt,
        "wireText" => ModelFileFormatKind::WireText,
        "rawBytes" => ModelFileFormatKind::RawBytes,
        other => panic!("unknown ModelFileFormatKind {other:?}"),
    }
}

fn encode_file_format_kind(kind: ModelFileFormatKind) -> Value {
    json!(match kind {
        ModelFileFormatKind::Json => "json",
        ModelFileFormatKind::Yaml => "yaml",
        ModelFileFormatKind::Toml => "toml",
        ModelFileFormatKind::Srt => "srt",
        ModelFileFormatKind::Vtt => "vtt",
        ModelFileFormatKind::WireText => "wireText",
        ModelFileFormatKind::RawBytes => "rawBytes",
    })
}

fn parse_normalize_policy(value: &Value) -> ModelNormalizePolicy {
    let obj = expect_object(value, "ModelNormalizePolicy");
    ModelNormalizePolicy {
        sort_keys: expect_bool(get(obj, "sortKeys", "ModelNormalizePolicy"), "sortKeys"),
        normalize_newlines: expect_bool(
            get(obj, "normalizeNewlines", "ModelNormalizePolicy"),
            "normalizeNewlines",
        ),
        trim_trailing_whitespace: expect_bool(
            get(obj, "trimTrailingWhitespace", "ModelNormalizePolicy"),
            "trimTrailingWhitespace",
        ),
        strip_bom: expect_bool(get(obj, "stripBom", "ModelNormalizePolicy"), "stripBom"),
        ignore_path_ids: parse_u64_list(
            get(obj, "ignorePathIds", "ModelNormalizePolicy"),
            "ignorePathIds",
        ),
        timestamp_tolerance_ms: expect_u64(
            get(obj, "timestampToleranceMs", "ModelNormalizePolicy"),
            "timestampToleranceMs",
        ),
    }
}

fn encode_normalize_policy(policy: &ModelNormalizePolicy) -> Value {
    json!({
        "sortKeys": policy.sort_keys,
        "normalizeNewlines": policy.normalize_newlines,
        "trimTrailingWhitespace": policy.trim_trailing_whitespace,
        "stripBom": policy.strip_bom,
        "ignorePathIds": policy.ignore_path_ids,
        "timestampToleranceMs": policy.timestamp_tolerance_ms,
    })
}

fn parse_artifact_spec(value: &Value) -> ModelArtifactSpec {
    let obj = expect_object(value, "ModelArtifactSpec");
    ModelArtifactSpec {
        id: expect_u64(get(obj, "id", "ModelArtifactSpec"), "id"),
        format: parse_file_format_kind(get(obj, "format", "ModelArtifactSpec")),
        policy: parse_normalize_policy(get(obj, "policy", "ModelArtifactSpec")),
        has_schema: expect_bool(get(obj, "hasSchema", "ModelArtifactSpec"), "hasSchema"),
        has_golden: expect_bool(get(obj, "hasGolden", "ModelArtifactSpec"), "hasGolden"),
        required_fields: parse_u64_list(
            get(obj, "requiredFields", "ModelArtifactSpec"),
            "requiredFields",
        ),
    }
}

fn encode_artifact_spec(art: &ModelArtifactSpec) -> Value {
    json!({
        "id": art.id,
        "format": encode_file_format_kind(art.format),
        "policy": encode_normalize_policy(&art.policy),
        "hasSchema": art.has_schema,
        "hasGolden": art.has_golden,
        "requiredFields": art.required_fields,
    })
}

fn parse_file_contract_spec(value: &Value) -> ModelFileContractSpec {
    let obj = expect_object(value, "ModelFileContractSpec");
    ModelFileContractSpec {
        version: expect_u64(get(obj, "version", "ModelFileContractSpec"), "version"),
        artifacts: parse_vec(
            get(obj, "artifacts", "ModelFileContractSpec"),
            "artifacts",
            parse_artifact_spec,
        ),
    }
}

fn encode_file_contract_spec(spec: &ModelFileContractSpec) -> Value {
    json!({
        "version": spec.version,
        "artifacts": spec.artifacts.iter().map(encode_artifact_spec).collect::<Vec<_>>(),
    })
}

fn parse_file_delta_target(value: &Value) -> ModelFileDeltaTarget {
    let arr = expect_array(value, "ModelFileDeltaTarget");
    assert!(
        arr.len() == 2 || arr.len() == 3,
        "ModelFileDeltaTarget array must have 2 or 3 elements"
    );
    match expect_str(&arr[0], "ModelFileDeltaTarget tag") {
        "artifact" => {
            assert_eq!(arr.len(), 2);
            ModelFileDeltaTarget::Artifact(expect_u64(&arr[1], "artifact id"))
        }
        "format" => {
            assert_eq!(arr.len(), 2);
            ModelFileDeltaTarget::Format(expect_u64(&arr[1], "artifact id"))
        }
        "normalizePolicy" => {
            assert_eq!(arr.len(), 2);
            ModelFileDeltaTarget::NormalizePolicy(expect_u64(&arr[1], "artifact id"))
        }
        "schema" => {
            assert_eq!(arr.len(), 2);
            ModelFileDeltaTarget::Schema(expect_u64(&arr[1], "artifact id"))
        }
        "golden" => {
            assert_eq!(arr.len(), 2);
            ModelFileDeltaTarget::Golden(expect_u64(&arr[1], "artifact id"))
        }
        "requiredField" => {
            assert_eq!(arr.len(), 3);
            ModelFileDeltaTarget::RequiredField(
                expect_u64(&arr[1], "artifact id"),
                expect_u64(&arr[2], "field id"),
            )
        }
        other => panic!("unknown ModelFileDeltaTarget tag {other:?}"),
    }
}

fn encode_file_delta_target(target: &ModelFileDeltaTarget) -> Value {
    match target {
        ModelFileDeltaTarget::Artifact(id) => json!(["artifact", id]),
        ModelFileDeltaTarget::Format(id) => json!(["format", id]),
        ModelFileDeltaTarget::NormalizePolicy(id) => json!(["normalizePolicy", id]),
        ModelFileDeltaTarget::Schema(id) => json!(["schema", id]),
        ModelFileDeltaTarget::Golden(id) => json!(["golden", id]),
        ModelFileDeltaTarget::RequiredField(aid, fid) => json!(["requiredField", aid, fid]),
    }
}

fn parse_file_delta(value: &Value) -> ModelFileDelta {
    let obj = expect_object(value, "ModelFileDelta");
    ModelFileDelta {
        delta_class: parse_delta_class(get(obj, "deltaClass", "ModelFileDelta")),
        target: parse_file_delta_target(get(obj, "target", "ModelFileDelta")),
    }
}

fn encode_file_delta(delta: &ModelFileDelta) -> Value {
    let class = match delta.delta_class {
        FingerprintDeltaClass::Added => "added",
        FingerprintDeltaClass::Missing => "missing",
        FingerprintDeltaClass::Changed => "changed",
    };
    json!({
        "deltaClass": class,
        "target": encode_file_delta_target(&delta.target),
    })
}

fn parse_file_violation_kind(value: &Value) -> ModelFileViolationKind {
    match expect_str(value, "ModelFileViolationKind") {
        "missingFile" => ModelFileViolationKind::MissingFile,
        "extraFile" => ModelFileViolationKind::ExtraFile,
        "parseError" => ModelFileViolationKind::ParseError,
        "schemaViolation" => ModelFileViolationKind::SchemaViolation,
        "contentDrift" => ModelFileViolationKind::ContentDrift,
        "cueCountMismatch" => ModelFileViolationKind::CueCountMismatch,
        "cueTimestampDrift" => ModelFileViolationKind::CueTimestampDrift,
        "cueTextDrift" => ModelFileViolationKind::CueTextDrift,
        other => panic!("unknown ModelFileViolationKind {other:?}"),
    }
}

fn encode_file_violation_kind(v: &ModelFileViolationKind) -> Value {
    json!(match v {
        ModelFileViolationKind::MissingFile => "missingFile",
        ModelFileViolationKind::ExtraFile => "extraFile",
        ModelFileViolationKind::ParseError => "parseError",
        ModelFileViolationKind::SchemaViolation => "schemaViolation",
        ModelFileViolationKind::ContentDrift => "contentDrift",
        ModelFileViolationKind::CueCountMismatch => "cueCountMismatch",
        ModelFileViolationKind::CueTimestampDrift => "cueTimestampDrift",
        ModelFileViolationKind::CueTextDrift => "cueTextDrift",
    })
}

fn parse_subtitle_cue(value: &Value) -> ModelSubtitleCue {
    let obj = expect_object(value, "ModelSubtitleCue");
    ModelSubtitleCue {
        start_ms: expect_u64(get(obj, "startMs", "ModelSubtitleCue"), "startMs"),
        end_ms: expect_u64(get(obj, "endMs", "ModelSubtitleCue"), "endMs"),
        text_hash: expect_u64(get(obj, "textHash", "ModelSubtitleCue"), "textHash"),
    }
}

fn parse_artifact_status(value: &Value) -> ModelArtifactStatus {
    let obj = expect_object(value, "ModelArtifactStatus");
    let cues_val = get(obj, "cues", "ModelArtifactStatus");
    let cues = if cues_val.is_null() {
        None
    } else {
        Some(parse_vec(cues_val, "cues", parse_subtitle_cue))
    };
    ModelArtifactStatus {
        present: expect_bool(get(obj, "present", "ModelArtifactStatus"), "present"),
        parse_ok: expect_bool(get(obj, "parseOk", "ModelArtifactStatus"), "parseOk"),
        schema_ok: expect_bool(get(obj, "schemaOk", "ModelArtifactStatus"), "schemaOk"),
        content_hash: expect_u64(
            get(obj, "contentHash", "ModelArtifactStatus"),
            "contentHash",
        ),
        cues,
    }
}

fn parse_file_port_evidence(value: &Value) -> ModelFilePortEvidence {
    let obj = expect_object(value, "ModelFilePortEvidence");
    ModelFilePortEvidence {
        required: parse_u64_list(
            get(obj, "required", "ModelFilePortEvidence"),
            "ModelFilePortEvidence.required",
        ),
        covered: parse_u64_list(
            get(obj, "covered", "ModelFilePortEvidence"),
            "ModelFilePortEvidence.covered",
        ),
        stale: parse_u64_list(
            get(obj, "stale", "ModelFilePortEvidence"),
            "ModelFilePortEvidence.stale",
        ),
    }
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("FileContract", "model_file_fingerprint") => replay(
            model,
            rust_name,
            cases,
            parse_file_contract_spec,
            |spec| model_file_fingerprint(&spec),
            parse_file_contract_spec,
            encode_file_contract_spec,
        ),
        ("FileContract", "model_diff_file_fingerprints") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "modelDiffFileFingerprints input");
                (
                    parse_file_contract_spec(get(obj, "from", "modelDiffFileFingerprints")),
                    parse_file_contract_spec(get(obj, "to", "modelDiffFileFingerprints")),
                )
            },
            |(from, to)| model_diff_file_fingerprints(&from, &to),
            |v| parse_vec(v, "ModelFileDelta list", parse_file_delta),
            |deltas| json!(deltas.iter().map(encode_file_delta).collect::<Vec<_>>()),
        ),
        ("FileContract", "model_compare_artifact_status") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "modelCompareArtifactStatus input");
                (
                    parse_normalize_policy(get(obj, "policy", "modelCompareArtifactStatus")),
                    parse_artifact_status(get(obj, "orig", "modelCompareArtifactStatus")),
                    parse_artifact_status(get(obj, "port", "modelCompareArtifactStatus")),
                )
            },
            |(policy, orig, port)| model_compare_artifact_status(&policy, &orig, &port),
            |v| parse_vec(v, "ModelFileViolationKind list", parse_file_violation_kind),
            |vs| {
                json!(
                    vs.iter()
                        .map(encode_file_violation_kind)
                        .collect::<Vec<_>>()
                )
            },
        ),
        ("FileContract", "model_file_uncovered") => replay(
            model,
            rust_name,
            cases,
            parse_file_port_evidence,
            |ev| model_file_uncovered(&ev),
            |v| parse_u64_list(v, "fileUncovered output"),
            |v| json!(v),
        ),
        ("FileContract", "model_file_evidence_gap") => replay(
            model,
            rust_name,
            cases,
            |v| (!v.is_null()).then(|| parse_file_port_evidence(v)),
            |ev| model_file_evidence_gap(ev.as_ref()),
            |v| expect_bool(v, "fileEvidenceGap output"),
            |v| json!(v),
        ),
        ("FileContract", "model_file_port_gate") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "modelFilePortGate input");
                let ev_val = get(obj, "evidence", "modelFilePortGate");
                (
                    port_gate::parse_port_flags(get(obj, "flags", "modelFilePortGate")),
                    parse_file_contract_spec(get(obj, "from", "modelFilePortGate")),
                    parse_file_contract_spec(get(obj, "to", "modelFilePortGate")),
                    (!ev_val.is_null()).then(|| parse_file_port_evidence(ev_val)),
                    parse_vec(
                        get(obj, "violations", "modelFilePortGate"),
                        "violations",
                        parse_file_violation_kind,
                    ),
                )
            },
            |(flags, from, to, ev, violations)| {
                model_file_port_gate(flags, &from, &to, ev.as_ref(), &violations)
            },
            port_gate::parse_gate_decision,
            port_gate::encode_gate_decision,
        ),
        _ => return None,
    };
    Some(count)
}
