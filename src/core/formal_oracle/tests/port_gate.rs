use super::*;
pub(super) fn parse_port_grade(value: &Value) -> PortGrade {
    match expect_str(value, "PortGrade") {
        "portDrift" => PortGrade::PortDrift,
        "portAdded" => PortGrade::PortAdded,
        "portMissing" => PortGrade::PortMissing,
        "evidenceMissing" => PortGrade::EvidenceMissing,
        "fingerprintSkew" => PortGrade::FingerprintSkew,
        "outOfScope" => PortGrade::OutOfScope,
        other => panic!("unknown PortGrade {other:?}"),
    }
}
pub(super) fn encode_port_grade(grade: PortGrade) -> Value {
    json!(match grade {
        PortGrade::PortDrift => "portDrift",
        PortGrade::PortAdded => "portAdded",
        PortGrade::PortMissing => "portMissing",
        PortGrade::EvidenceMissing => "evidenceMissing",
        PortGrade::FingerprintSkew => "fingerprintSkew",
        PortGrade::OutOfScope => "outOfScope",
    })
}
pub(super) fn parse_port_failure_class(value: &Value) -> PortFailureClass {
    match expect_str(value, "PortFailureClass") {
        "structuralDrift" => PortFailureClass::StructuralDrift,
        "missingEvidence" => PortFailureClass::MissingEvidence,
        "fingerprintSkew" => PortFailureClass::FingerprintSkew,
        other => panic!("unknown PortFailureClass {other:?}"),
    }
}
pub(super) fn encode_port_failure_class(failure: PortFailureClass) -> Value {
    json!(match failure {
        PortFailureClass::StructuralDrift => "structuralDrift",
        PortFailureClass::MissingEvidence => "missingEvidence",
        PortFailureClass::FingerprintSkew => "fingerprintSkew",
    })
}
pub(super) fn parse_token(value: &Value) -> Token {
    if let Some(object) = value.as_object() {
        return match object.get("word") {
            Some(method) => Token::Word(parse_opt_nat(method, "Token.word")),
            None => Token::Literal(
                expect_u64(get(object, "literal", "Token"), "Token.literal"),
                parse_opt_nat(get(object, "method", "Token"), "Token.method"),
            ),
        };
    }
    match expect_str(value, "Token") {
        "labelPath" => Token::Label(Label::Path),
        "labelMethod" => Token::Label(Label::Method),
        "labelOther" => Token::Label(Label::Other),
        "opener" => Token::Opener { brace: false },
        "openerBrace" => Token::Opener { brace: true },
        "closer" => Token::Closer,
        "comma" => Token::Comma,
        "join" => Token::Join,
        "scope" => Token::Scope,
        "decorator" => Token::Decorator,
        "block" => Token::Block,
        "arrow" => Token::Arrow,
        "httpMethods" => Token::HttpMethods,
        "keyword" => Token::Keyword,
        "symbol" => Token::Symbol,
        other => panic!("unknown token {other}"),
    }
}
pub(super) fn parse_export_token(value: &Value) -> ExportToken {
    if let Some(object) = value.as_object() {
        return ExportToken::Word(parse_opt_nat(
            get(object, "word", "ExportToken"),
            "ExportToken.word",
        ));
    }
    match expect_str(value, "ExportToken") {
        "exportKw" => ExportToken::ExportKw,
        "asyncKw" => ExportToken::AsyncKw,
        "functionKw" => ExportToken::FunctionKw,
        "varDecl" => ExportToken::VarDecl,
        "asKw" => ExportToken::AsKw,
        "opener" => ExportToken::Opener,
        "closer" => ExportToken::Closer,
        "braceOpen" => ExportToken::BraceOpen,
        "braceClose" => ExportToken::BraceClose,
        "assign" => ExportToken::Assign,
        "comma" => ExportToken::Comma,
        "colon" => ExportToken::Colon,
        "semi" => ExportToken::Semi,
        "dot" => ExportToken::Dot,
        "other" => ExportToken::Other,
        other => panic!("unknown export token {other}"),
    }
}
pub(super) fn parse_port_evidence(value: &Value) -> PortEvidence<u64> {
    let object = expect_object(value, "PortEvidence");
    let stale = get(object, "stale", "PortEvidence");
    PortEvidence {
        present: expect_bool(
            get(object, "present", "PortEvidence"),
            "PortEvidence.present",
        ),
        required: parse_u64_list(
            get(object, "required", "PortEvidence"),
            "PortEvidence.required",
        ),
        covered: parse_u64_list(
            get(object, "covered", "PortEvidence"),
            "PortEvidence.covered",
        ),
        stale: (!stale.is_null()).then(|| parse_u64_list(stale, "PortEvidence.stale")),
        malformed: parse_u64_list(
            get(object, "malformed", "PortEvidence"),
            "PortEvidence.malformed",
        ),
    }
}
pub(super) fn parse_port_flags(value: &Value) -> PortFlags {
    let object = expect_object(value, "PortFlags");
    let accept_value = get(object, "acceptSkew", "PortFlags");
    let accept_skew = if accept_value.is_null() {
        None
    } else {
        let pair = expect_object(accept_value, "VersionPair");
        let from = expect_u64(get(pair, "fromVersion", "VersionPair"), "VersionPair.from");
        let to = expect_u64(get(pair, "toVersion", "VersionPair"), "VersionPair.to");
        Some(FingerprintSkew {
            from: u32::try_from(from).expect("VersionPair.fromVersion fits u32"),
            to: u32::try_from(to).expect("VersionPair.toVersion fits u32"),
        })
    };
    PortFlags {
        allow_added: expect_bool(
            get(object, "allowAdded", "PortFlags"),
            "PortFlags.allowAdded",
        ),
        allow_missing: expect_bool(
            get(object, "allowMissing", "PortFlags"),
            "PortFlags.allowMissing",
        ),
        skip_evidence: expect_bool(
            get(object, "skipEvidence", "PortFlags"),
            "PortFlags.skipEvidence",
        ),
        accept_skew,
    }
}
pub(super) fn parse_delta_decision(value: &Value) -> DeltaDecision {
    let object = expect_object(value, "DeltaDecision");
    DeltaDecision {
        grade: parse_port_grade(get(object, "grade", "DeltaDecision")),
        allowed: expect_bool(
            get(object, "allowed", "DeltaDecision"),
            "DeltaDecision.allowed",
        ),
    }
}
pub(super) fn encode_delta_decision(decision: &DeltaDecision) -> Value {
    json!({
        "grade": encode_port_grade(decision.grade),
        "allowed": decision.allowed,
    })
}
pub(super) fn parse_gate_decision(value: &Value) -> GateDecision {
    let object = expect_object(value, "GateDecision");
    let failure_value = get(object, "failureClass", "GateDecision");
    let failure_class = if failure_value.is_null() {
        None
    } else {
        Some(parse_port_failure_class(failure_value))
    };
    let exit_code = expect_u64(
        get(object, "exitCode", "GateDecision"),
        "GateDecision.exitCode",
    );
    GateDecision {
        failure_class,
        exit_code: i32::try_from(exit_code).expect("GateDecision.exitCode fits i32"),
        passed: expect_bool(get(object, "passed", "GateDecision"), "GateDecision.passed"),
    }
}
pub(super) fn encode_gate_decision(decision: &GateDecision) -> Value {
    json!({
        "failureClass": decision.failure_class.map_or(Value::Null, encode_port_failure_class),
        "exitCode": decision.exit_code,
        "passed": decision.passed,
    })
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("PortGate", "classify_delta") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "classifyDelta input");
                (
                    parse_port_flags(get(object, "flags", "classifyDelta input")),
                    parse_delta_class(get(object, "deltaClass", "classifyDelta input")),
                )
            },
            |(flags, class)| classify_delta(flags, class),
            parse_delta_decision,
            encode_delta_decision,
        ),
        ("PortGate", "evidence_missing_fails") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "evidenceMissingFails input");
                (
                    expect_bool(
                        get(object, "evidenceMissing", "evidenceMissingFails input"),
                        "evidenceMissingFails.evidenceMissing",
                    ),
                    expect_bool(
                        get(object, "skipEvidence", "evidenceMissingFails input"),
                        "evidenceMissingFails.skipEvidence",
                    ),
                )
            },
            |(evidence_missing, skip_evidence)| {
                evidence_missing_fails(evidence_missing, skip_evidence)
            },
            |value| expect_bool(value, "evidenceMissingFails output"),
            |value| json!(value),
        ),
        ("PortGate", "skew_accepted") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "skewAccepted input");
                (
                    parse_port_flags(get(object, "flags", "skewAccepted input")),
                    expect_u64(
                        get(object, "fromVersion", "skewAccepted input"),
                        "skewAccepted.fromVersion",
                    ),
                    expect_u64(
                        get(object, "toVersion", "skewAccepted input"),
                        "skewAccepted.toVersion",
                    ),
                )
            },
            |(flags, from, to)| skew_accepted(flags, from, to),
            |value| expect_bool(value, "skewAccepted output"),
            |value| json!(value),
        ),
        ("PortGate", "skew_fails") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "skewFails input");
                (
                    parse_port_flags(get(object, "flags", "skewFails input")),
                    expect_u64(
                        get(object, "fromVersion", "skewFails input"),
                        "skewFails.fromVersion",
                    ),
                    expect_u64(
                        get(object, "toVersion", "skewFails input"),
                        "skewFails.toVersion",
                    ),
                )
            },
            |(flags, from, to)| skew_fails(flags, from, to),
            |value| expect_bool(value, "skewFails output"),
            |value| json!(value),
        ),
        ("PortGate", "deltas_allowed") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "deltasAllowed input");
                (
                    parse_port_flags(get(object, "flags", "deltasAllowed input")),
                    parse_model_delta_list(get(object, "deltas", "deltasAllowed input")),
                )
            },
            |(flags, deltas)| deltas_allowed(flags, &deltas),
            |value| expect_bool(value, "deltasAllowed output"),
            |value| json!(value),
        ),
        ("PortGate", "decide_gate") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "decideGate input");
                (
                    expect_bool(
                        get(object, "skewFailed", "decideGate input"),
                        "decideGate.skewFailed",
                    ),
                    expect_bool(
                        get(object, "evidenceFailed", "decideGate input"),
                        "decideGate.evidenceFailed",
                    ),
                    expect_bool(
                        get(object, "driftFailed", "decideGate input"),
                        "decideGate.driftFailed",
                    ),
                )
            },
            |(skew_failed, evidence_failed, drift_failed)| {
                decide_gate(skew_failed, evidence_failed, drift_failed)
            },
            parse_gate_decision,
            encode_gate_decision,
        ),
        ("PortGate", "gate_pass") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "gatePass input");
                (
                    parse_port_flags(get(object, "flags", "gatePass input")),
                    parse_model_fingerprint(get(object, "from", "gatePass input")),
                    parse_model_fingerprint(get(object, "to", "gatePass input")),
                    expect_bool(
                        get(object, "evidenceMissing", "gatePass input"),
                        "gatePass.evidenceMissing",
                    ),
                )
            },
            |(flags, from, to, evidence_missing)| gate_pass(flags, &from, &to, evidence_missing),
            |value| expect_bool(value, "gatePass output"),
            |value| json!(value),
        ),
        ("PortGate", "uncovered") => replay(
            model,
            rust_name,
            cases,
            parse_port_evidence,
            |evidence| uncovered(&evidence),
            |value| parse_u64_list(value, "uncovered output"),
            |value| json!(value),
        ),
        ("PortGate", "evidence_gap") => replay(
            model,
            rust_name,
            cases,
            parse_port_evidence,
            |evidence| evidence_gap(&evidence),
            |value| expect_bool(value, "evidenceGap output"),
            |value| json!(value),
        ),
        ("PortGate", "port_gate_pass") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "portGatePass input");
                (
                    parse_port_flags(get(object, "flags", "portGatePass input")),
                    parse_model_fingerprint(get(object, "from", "portGatePass input")),
                    parse_model_fingerprint(get(object, "to", "portGatePass input")),
                    expect_bool(
                        get(object, "originalPresent", "portGatePass input"),
                        "portGatePass.originalPresent",
                    ),
                    parse_port_evidence(get(object, "evidence", "portGatePass input")),
                )
            },
            |(flags, from, to, original_present, evidence)| {
                port_gate_pass(flags, &from, &to, original_present, &evidence)
            },
            |value| expect_bool(value, "portGatePass output"),
            |value| json!(value),
        ),
        _ => return None,
    };
    Some(count)
}
