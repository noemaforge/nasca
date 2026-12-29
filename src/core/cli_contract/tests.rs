use super::*;
use crate::core::fragment::Citation;
use serde_json::json;

fn sample_citation() -> Citation {
    Citation {
        file: "src/main.rs".to_owned(),
        start_line: 1,
        end_line: 3,
        snippet: "fn main() {}".to_owned(),
    }
}

fn sample_doc() -> CliContractDoc {
    CliContractDoc {
        cli_contract_version: CLI_CONTRACT_VERSION.to_owned(),
        name: "demo".to_owned(),
        about: Some("Original about text".to_owned()),
        commands: vec![
            CliCommandDoc {
                path: vec!["config".to_owned(), "set".to_owned()],
                aliases: vec!["write".to_owned(), "put".to_owned(), "write".to_owned()],
                flags: vec![
                    CliFlagDoc {
                        short: Some("g".to_owned()),
                        long: Some("global".to_owned()),
                        aliases: vec!["user".to_owned(), "all".to_owned()],
                        value_type: CliValueType::Bool,
                        default: Some(json!(false)),
                        repeatable: false,
                        required: false,
                        conflicts: vec!["local".to_owned()],
                        env_var: Some("DEMO_GLOBAL".to_owned()),
                        config_key: Some(vec!["scope".to_owned(), "global".to_owned()]),
                        help: Some("Apply globally".to_owned()),
                        citation: Some(sample_citation()),
                    },
                    CliFlagDoc {
                        short: Some("f".to_owned()),
                        long: Some("format".to_owned()),
                        aliases: Vec::new(),
                        value_type: CliValueType::Enum(vec![
                            "yaml".to_owned(),
                            "json".to_owned(),
                            "yaml".to_owned(),
                        ]),
                        default: Some(json!("json")),
                        repeatable: false,
                        required: false,
                        conflicts: Vec::new(),
                        env_var: None,
                        config_key: None,
                        help: Some("Output format".to_owned()),
                        citation: Some(sample_citation()),
                    },
                ],
                positionals: vec![
                    CliPositionalDoc {
                        index: 1,
                        name: "value".to_owned(),
                        value_type: CliValueType::String,
                        required: true,
                        variadic: false,
                        default: None,
                        help: Some("Config value".to_owned()),
                        citation: None,
                    },
                    CliPositionalDoc {
                        index: 0,
                        name: "key".to_owned(),
                        value_type: CliValueType::String,
                        required: true,
                        variadic: false,
                        default: None,
                        help: Some("Config key".to_owned()),
                        citation: None,
                    },
                ],
                exit_codes: vec![
                    CliExitCodeDoc {
                        code: 2,
                        category: Some("usage".to_owned()),
                        meaning: Some("Bad args".to_owned()),
                        citation: None,
                    },
                    CliExitCodeDoc {
                        code: 0,
                        category: Some("ok".to_owned()),
                        meaning: Some("Success".to_owned()),
                        citation: None,
                    },
                ],
                outputs: vec![
                    CliOutputDoc {
                        channel: CliOutputChannel::JsonStdout,
                        schema_id: Some("ConfigSetResult".to_owned()),
                        description: Some("JSON result".to_owned()),
                        citation: None,
                    },
                    CliOutputDoc {
                        channel: CliOutputChannel::Stdout,
                        schema_id: Some("plain".to_owned()),
                        description: Some("First text".to_owned()),
                        citation: None,
                    },
                    CliOutputDoc {
                        channel: CliOutputChannel::Stdout,
                        schema_id: Some("plain".to_owned()),
                        description: Some("Duplicate text".to_owned()),
                        citation: None,
                    },
                ],
                help: Some("Set a key".to_owned()),
                citation: Some(sample_citation()),
            },
            CliCommandDoc {
                path: vec!["run".to_owned()],
                aliases: Vec::new(),
                flags: vec![CliFlagDoc {
                    short: None,
                    long: Some("meta".to_owned()),
                    aliases: Vec::new(),
                    value_type: CliValueType::String,
                    default: Some(json!({"b": 1, "a": 2})),
                    repeatable: true,
                    required: false,
                    conflicts: Vec::new(),
                    env_var: None,
                    config_key: None,
                    help: Some("Metadata".to_owned()),
                    citation: None,
                }],
                positionals: Vec::new(),
                exit_codes: vec![CliExitCodeDoc {
                    code: 0,
                    category: Some("ok".to_owned()),
                    meaning: Some("OK".to_owned()),
                    citation: None,
                }],
                outputs: vec![CliOutputDoc {
                    channel: CliOutputChannel::Stderr,
                    schema_id: None,
                    description: Some("Diagnostics".to_owned()),
                    citation: None,
                }],
                help: Some("Run task".to_owned()),
                citation: None,
            },
        ],
        config: CliConfigSchemaDoc {
            formats: vec![
                CliConfigFormat::Yaml,
                CliConfigFormat::Json,
                CliConfigFormat::Yaml,
            ],
            keys: vec![
                CliConfigKeyDoc {
                    key_path: vec!["server".to_owned(), "port".to_owned()],
                    value_type: CliValueType::Int,
                    required: false,
                    default: Some(json!(8080)),
                    description: Some("Listen port".to_owned()),
                    citation: Some(sample_citation()),
                },
                CliConfigKeyDoc {
                    key_path: vec!["color".to_owned()],
                    value_type: CliValueType::Bool,
                    required: false,
                    default: Some(json!(true)),
                    description: Some("Enable ANSI color".to_owned()),
                    citation: None,
                },
            ],
        },
    }
}

#[test]
fn doc_serde_roundtrip_and_validation() {
    let doc = sample_doc();
    doc.validate().expect("sample doc is valid");
    let json = serde_json::to_string_pretty(&doc).expect("serialize");
    let decoded: CliContractDoc = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded, doc);

    let mut bad = CliContractDoc::new("demo");
    bad.cli_contract_version = "2.0".to_owned();
    assert!(bad.validate().is_err());

    let empty = CliContractDoc::new("   ");
    assert!(empty.validate().is_err());
}

#[test]
fn fingerprint_is_prose_insensitive_and_permutation_invariant() {
    let a = sample_doc();
    let mut b = sample_doc();

    // Rewrite every prose field and citation.
    b.about = Some("Completely rewritten about text".to_owned());
    for cmd in &mut b.commands {
        cmd.help = Some("Different help".to_owned());
        cmd.citation = None;
        for flag in &mut cmd.flags {
            flag.help = Some("Different flag help".to_owned());
            flag.citation = None;
        }
        for pos in &mut cmd.positionals {
            pos.help = Some("Different pos help".to_owned());
            pos.citation = None;
        }
        for ec in &mut cmd.exit_codes {
            ec.meaning = Some("Different meaning".to_owned());
            ec.citation = None;
        }
        for out in &mut cmd.outputs {
            out.description = Some("Different output desc".to_owned());
            out.citation = None;
        }
    }
    for key in &mut b.config.keys {
        key.description = Some("Different key desc".to_owned());
        key.citation = None;
    }

    // Permute every collection and JSON object key ordering inside default.
    b.commands.reverse();
    for cmd in &mut b.commands {
        cmd.aliases.reverse();
        cmd.flags.reverse();
        cmd.positionals.reverse();
        cmd.exit_codes.reverse();
        cmd.outputs.reverse();
        for flag in &mut cmd.flags {
            flag.aliases.reverse();
            flag.conflicts.reverse();
            if let CliValueType::Enum(values) = &mut flag.value_type {
                values.reverse();
            }
            if flag.long.as_deref() == Some("meta") {
                flag.default = Some(json!({"a": 2, "b": 1}));
            }
        }
    }
    b.config.formats.reverse();
    b.config.keys.reverse();

    let fp_a = cli_contract_fingerprint(&a);
    let fp_b = cli_contract_fingerprint(&b);
    assert_eq!(fp_a, fp_b);
    assert_eq!(cli_fingerprint_sha256(&fp_a), cli_fingerprint_sha256(&fp_b));
    assert!(diff_cli_contract_fingerprints(&fp_a, &fp_b).is_empty());
    assert_eq!(cli_fingerprint_sha256(&fp_a).len(), 64);
}

#[test]
fn fingerprint_detects_structural_changes_and_sha256_changes() {
    let base = sample_doc();
    let base_fp = cli_contract_fingerprint(&base);
    let base_hash = cli_fingerprint_sha256(&base_fp);

    let mut renamed = sample_doc();
    renamed.name = "other".to_owned();
    let renamed_fp = cli_contract_fingerprint(&renamed);
    assert_ne!(cli_fingerprint_sha256(&renamed_fp), base_hash);
    assert_eq!(
        diff_cli_contract_fingerprints(&base_fp, &renamed_fp),
        vec![CliFingerprintDelta {
            class: FingerprintDeltaClass::Changed,
            target: CliFingerprintTarget::ContractName("other".to_owned()),
        }]
    );

    let mut added_cmd = sample_doc();
    added_cmd.commands.push(CliCommandDoc {
        path: vec!["status".to_owned()],
        aliases: Vec::new(),
        flags: Vec::new(),
        positionals: Vec::new(),
        exit_codes: Vec::new(),
        outputs: Vec::new(),
        help: None,
        citation: None,
    });
    let added_fp = cli_contract_fingerprint(&added_cmd);
    assert_eq!(
        diff_cli_contract_fingerprints(&base_fp, &added_fp),
        vec![CliFingerprintDelta {
            class: FingerprintDeltaClass::Added,
            target: CliFingerprintTarget::Command(vec!["status".to_owned()]),
        }]
    );

    let mut fmt_changed = sample_doc();
    fmt_changed.config.formats.push(CliConfigFormat::Toml);
    let fmt_fp = cli_contract_fingerprint(&fmt_changed);
    assert_eq!(
        diff_cli_contract_fingerprints(&base_fp, &fmt_fp),
        vec![CliFingerprintDelta {
            class: FingerprintDeltaClass::Changed,
            target: CliFingerprintTarget::ConfigFormats,
        }]
    );

    let mut key_changed = sample_doc();
    key_changed.config.keys[0].default = Some(json!(9090));
    let key_fp = cli_contract_fingerprint(&key_changed);
    assert_eq!(
        diff_cli_contract_fingerprints(&base_fp, &key_fp),
        vec![CliFingerprintDelta {
            class: FingerprintDeltaClass::Changed,
            target: CliFingerprintTarget::ConfigKey(vec!["server".to_owned(), "port".to_owned()]),
        }]
    );
}

#[test]
fn concrete_port_gate_exit_codes_and_scope() {
    let base = sample_doc();
    let mut added = sample_doc();
    added.commands.push(CliCommandDoc {
        path: vec!["extra".to_owned()],
        aliases: Vec::new(),
        flags: Vec::new(),
        positionals: Vec::new(),
        exit_codes: Vec::new(),
        outputs: Vec::new(),
        help: None,
        citation: None,
    });
    let ev_ok = CliDocPortEvidence {
        required: vec!["run".to_owned()],
        covered: vec!["run".to_owned()],
        stale: Vec::new(),
    };
    let ev_stale = CliDocPortEvidence {
        required: vec!["run".to_owned()],
        covered: vec!["run".to_owned()],
        stale: vec!["run".to_owned()],
    };

    // Pass (0)
    let pass = cli_doc_port_gate_from_docs(PortFlags::default(), None, &base, &base, Some(&ev_ok));
    assert_eq!(
        pass,
        GateDecision {
            failure_class: None,
            exit_code: 0,
            passed: true,
        }
    );

    // Scoped pass ignores out-of-scope added command
    let scope = vec![vec!["run".to_owned()]];
    let scoped = cli_doc_port_gate_from_docs(
        PortFlags::default(),
        Some(&scope),
        &base,
        &added,
        Some(&ev_ok),
    );
    assert_eq!(scoped.exit_code, 0);
    assert!(scoped.passed);

    // Drift (3)
    let drift =
        cli_doc_port_gate_from_docs(PortFlags::default(), None, &base, &added, Some(&ev_ok));
    assert_eq!(drift.failure_class, Some(PortFailureClass::StructuralDrift));
    assert_eq!(drift.exit_code, PORT_EXIT_DRIFT);

    // --allow-added passes added command
    let allow_added = PortFlags {
        allow_added: true,
        ..PortFlags::default()
    };
    assert!(cli_doc_port_gate_from_docs(allow_added, None, &base, &added, Some(&ev_ok)).passed);

    // Missing/stale evidence (4) takes precedence over drift (3)
    let ev_fail =
        cli_doc_port_gate_from_docs(PortFlags::default(), None, &base, &added, Some(&ev_stale));
    assert_eq!(
        ev_fail.failure_class,
        Some(PortFailureClass::MissingEvidence)
    );
    assert_eq!(ev_fail.exit_code, PORT_EXIT_EVIDENCE_MISSING);
    assert_eq!(
        cli_doc_port_gate_from_docs(PortFlags::default(), None, &base, &added, None).exit_code,
        4
    );

    // Skew (5) takes precedence over evidence (4) and drift (3)
    let from_fp = cli_contract_fingerprint(&base);
    let mut to_fp = cli_contract_fingerprint(&added);
    to_fp.version = 2;
    let skew = cli_doc_port_gate(PortFlags::default(), None, &from_fp, &to_fp, None);
    assert_eq!(skew.failure_class, Some(PortFailureClass::FingerprintSkew));
    assert_eq!(skew.exit_code, PORT_EXIT_SKEW);
}

#[test]
fn alias_only_flag_canonical_id_is_permutation_invariant() {
    let make_doc = |aliases: Vec<&str>| CliContractDoc {
        cli_contract_version: CLI_CONTRACT_VERSION.to_owned(),
        name: "alias-demo".to_owned(),
        about: None,
        commands: vec![CliCommandDoc {
            path: vec!["run".to_owned()],
            aliases: Vec::new(),
            flags: vec![CliFlagDoc {
                short: None,
                long: None,
                aliases: aliases.into_iter().map(str::to_owned).collect(),
                value_type: CliValueType::Bool,
                default: None,
                repeatable: false,
                required: false,
                conflicts: Vec::new(),
                env_var: None,
                config_key: None,
                help: None,
                citation: None,
            }],
            positionals: Vec::new(),
            exit_codes: Vec::new(),
            outputs: Vec::new(),
            help: None,
            citation: None,
        }],
        config: CliConfigSchemaDoc::default(),
    };

    let doc_a = make_doc(vec!["z", "a", "m"]);
    let doc_b = make_doc(vec!["a", "m", "z"]);
    let fp_a = cli_contract_fingerprint(&doc_a);
    let fp_b = cli_contract_fingerprint(&doc_b);

    assert_eq!(fp_a.commands[0].flags[0].id, "a");
    assert_eq!(fp_a, fp_b);
    assert_eq!(cli_fingerprint_sha256(&fp_a), cli_fingerprint_sha256(&fp_b));
    assert!(diff_cli_contract_fingerprints(&fp_a, &fp_b).is_empty());
}
