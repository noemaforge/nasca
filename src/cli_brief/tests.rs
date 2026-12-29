use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

use super::{
    CLI_BRIEF_VERSION, CLI_ENV_PRECEDENCE, CliBriefManifest, CliBriefOptions, CliExcerptStatus,
    generate, run,
};
use crate::core::cli_contract::{
    CliCommandDoc, CliConfigFormat, CliConfigKeyDoc, CliContractDoc, CliExitCodeDoc, CliFlagDoc,
    CliOutputChannel, CliOutputDoc, CliPositionalDoc, CliValueType, PortFlags,
    cli_doc_port_gate_from_docs,
};
use crate::core::fragment::Citation;

fn scratch_dir(label: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scratch")
        .join("cli-brief-tests")
        .join(format!("{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch test dir");
    dir
}

fn sample_contract() -> CliContractDoc {
    let mut doc = CliContractDoc::new("demo-cli");
    doc.about = Some("Demo CLI description".to_owned());
    doc.config.formats = vec![CliConfigFormat::Toml, CliConfigFormat::Json];
    doc.config.keys = vec![
        CliConfigKeyDoc {
            key_path: vec!["server".to_owned(), "host".to_owned()],
            value_type: CliValueType::String,
            required: false,
            default: Some(json!("127.0.0.1")),
            description: Some("Bind host".to_owned()),
            citation: Some(Citation {
                file: "src/config.rs".to_owned(),
                start_line: 1,
                end_line: 2,
                snippet: "host: String".to_owned(),
            }),
        },
        CliConfigKeyDoc {
            key_path: vec!["logging".to_owned(), "level".to_owned()],
            value_type: CliValueType::Enum(vec!["warn".to_owned(), "info".to_owned()]),
            required: false,
            default: Some(json!("info")),
            description: Some("Log level".to_owned()),
            citation: None,
        },
    ];
    doc.commands = vec![
        CliCommandDoc {
            path: vec!["serve".to_owned()],
            aliases: vec!["s".to_owned()],
            help: Some("Run the server".to_owned()),
            flags: vec![
                CliFlagDoc {
                    short: Some("H".to_owned()),
                    long: Some("host".to_owned()),
                    aliases: vec!["--bind".to_owned()],
                    value_type: CliValueType::String,
                    default: Some(json!("127.0.0.1")),
                    repeatable: false,
                    required: false,
                    conflicts: vec!["--socket".to_owned()],
                    env_var: Some("DEMO_HOST".to_owned()),
                    config_key: Some(vec!["server".to_owned(), "host".to_owned()]),
                    help: Some("Host to bind".to_owned()),
                    citation: Some(Citation {
                        file: "src/cli.rs".to_owned(),
                        start_line: 2,
                        end_line: 3,
                        snippet: "host: String".to_owned(),
                    }),
                },
                CliFlagDoc {
                    short: None,
                    long: Some("socket".to_owned()),
                    aliases: Vec::new(),
                    value_type: CliValueType::Path,
                    default: None,
                    repeatable: false,
                    required: false,
                    conflicts: vec!["--host".to_owned()],
                    env_var: None,
                    config_key: None,
                    help: Some("Unix socket path".to_owned()),
                    citation: None,
                },
            ],
            positionals: vec![CliPositionalDoc {
                index: 0,
                name: "dir".to_owned(),
                value_type: CliValueType::Path,
                required: true,
                variadic: false,
                default: None,
                help: Some("Root directory".to_owned()),
                citation: None,
            }],
            exit_codes: vec![
                CliExitCodeDoc {
                    code: 2,
                    category: Some("usage".to_owned()),
                    meaning: Some("Invalid flag".to_owned()),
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
                    schema_id: Some("ServeStatus".to_owned()),
                    description: Some("JSON status".to_owned()),
                    citation: None,
                },
                CliOutputDoc {
                    channel: CliOutputChannel::Stderr,
                    schema_id: None,
                    description: Some("Diagnostics".to_owned()),
                    citation: None,
                },
            ],
            citation: Some(Citation {
                file: "src/cli.rs".to_owned(),
                start_line: 1,
                end_line: 1,
                snippet: "Serve".to_owned(),
            }),
        },
        CliCommandDoc {
            path: vec!["db".to_owned(), "migrate".to_owned()],
            aliases: Vec::new(),
            help: Some("Run migrations".to_owned()),
            flags: vec![CliFlagDoc {
                short: Some("n".to_owned()),
                long: Some("dry-run".to_owned()),
                aliases: Vec::new(),
                value_type: CliValueType::Bool,
                default: Some(json!(false)),
                repeatable: false,
                required: false,
                conflicts: Vec::new(),
                env_var: None,
                config_key: None,
                help: Some("Preview only".to_owned()),
                citation: None,
            }],
            positionals: Vec::new(),
            exit_codes: vec![CliExitCodeDoc {
                code: 0,
                category: Some("ok".to_owned()),
                meaning: Some("Applied".to_owned()),
                citation: None,
            }],
            outputs: Vec::new(),
            citation: None,
        },
    ];
    doc
}

#[test]
fn generation_is_byte_identical_across_runs() {
    let doc = sample_contract();
    let first = generate(&doc, None, &[]).expect("first generate");
    let second = generate(&doc, None, &[]).expect("second generate");
    assert_eq!(first.files(), second.files());
    assert_eq!(first.manifest.brief_version, CLI_BRIEF_VERSION);
    assert_eq!(
        first.manifest.command_paths,
        vec![
            vec!["db".to_owned(), "migrate".to_owned()],
            vec!["serve".to_owned()]
        ]
    );
}

#[test]
fn acceptance_checklist_is_invariant_to_prose_and_permutations() {
    let original = sample_contract();
    let mut edited = original.clone();
    edited.about = Some("Completely rewritten CLI overview".to_owned());
    edited.commands.reverse();
    for cmd in &mut edited.commands {
        cmd.help = Some("Different help text".to_owned());
        cmd.flags.reverse();
        for flag in &mut cmd.flags {
            flag.help = Some("Reworded flag description".to_owned());
            flag.conflicts.reverse();
            flag.aliases.reverse();
        }
        cmd.exit_codes.reverse();
        for ec in &mut cmd.exit_codes {
            ec.meaning = Some("Reworded exit meaning".to_owned());
        }
        cmd.outputs.reverse();
        for out in &mut cmd.outputs {
            out.description = Some("Reworded output docs".to_owned());
        }
    }
    edited.config.keys.reverse();
    for key in &mut edited.config.keys {
        key.description = Some("Reworded config docs".to_owned());
        if let CliValueType::Enum(values) = &mut key.value_type {
            values.reverse();
        }
    }
    edited.config.formats.reverse();

    let bundle_a = generate(&original, None, &[]).expect("bundle a");
    let bundle_b = generate(&edited, None, &[]).expect("bundle b");

    assert_eq!(
        bundle_a.manifest.fingerprint_sha256,
        bundle_b.manifest.fingerprint_sha256
    );
    for (a, b) in bundle_a.briefs.iter().zip(&bundle_b.briefs) {
        assert_eq!(a.command_path, b.command_path);
        assert_eq!(a.acceptance_checklist, b.acceptance_checklist);
    }
}

#[test]
fn config_keys_slice_to_referenced_or_global_and_env_precedence_is_fixed() {
    let doc = sample_contract();
    let bundle = generate(&doc, None, &[]).expect("bundle");

    let serve = bundle
        .briefs
        .iter()
        .find(|b| b.command_path == vec!["serve".to_owned()])
        .expect("serve brief");
    assert_eq!(serve.config_keys.len(), 1);
    assert_eq!(
        serve.config_keys[0].key_path,
        vec!["server".to_owned(), "host".to_owned()]
    );
    assert_eq!(serve.env_bindings.len(), 1);
    assert_eq!(serve.env_bindings[0].env_var, "DEMO_HOST");
    assert_eq!(
        serve.env_bindings[0].precedence,
        CLI_ENV_PRECEDENCE
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    );
    assert!(serve.probe_plan_template.contains("[[step]]"));
    assert!(
        serve
            .probe_plan_template
            .contains("stdout_mode = \"canonical_json\"")
    );
    assert!(
        serve
            .probe_plan_template
            .contains("command_path = [\"serve\"]")
    );

    let migrate = bundle
        .briefs
        .iter()
        .find(|b| b.command_path == vec!["db".to_owned(), "migrate".to_owned()])
        .expect("migrate brief");
    assert_eq!(migrate.config_keys.len(), 2);
}

#[test]
fn subset_manifest_scopes_cli_port_gate() {
    let dir = scratch_dir("scope");
    let contract_path = dir.join("cli-contract.json");
    let out_dir = dir.join("briefs");
    let from_doc = sample_contract();
    fs::write(
        &contract_path,
        serde_json::to_string_pretty(&from_doc).expect("serialize contract"),
    )
    .expect("write contract");

    let result = run(&CliBriefOptions {
        contract: contract_path,
        source: None,
        commands: vec!["db.migrate".to_owned()],
        out: out_dir.clone(),
    })
    .expect("run cli brief");
    assert_eq!(
        result.manifest.command_paths,
        vec![vec!["db".to_owned(), "migrate".to_owned()]]
    );

    let loaded = CliBriefManifest::read(&out_dir).expect("read manifest");
    assert_eq!(loaded, result.manifest);

    // Drift outside scope (`serve`) passes when scoped to `db migrate`.
    let mut drifted_outside = from_doc.clone();
    drifted_outside.commands[0].flags[0].required = true;
    let flags = PortFlags {
        skip_evidence: true,
        ..PortFlags::default()
    };
    let decision = cli_doc_port_gate_from_docs(
        flags,
        Some(&loaded.command_paths),
        &from_doc,
        &drifted_outside,
        None,
    );
    assert_eq!(decision.exit_code, 0);

    // Drift inside scope (`db migrate`) fails with exit code 3.
    let mut drifted_inside = from_doc.clone();
    drifted_inside.commands[1].flags[0].required = true;
    let decision = cli_doc_port_gate_from_docs(
        flags,
        Some(&loaded.command_paths),
        &from_doc,
        &drifted_inside,
        None,
    );
    assert_eq!(decision.exit_code, 3);

    // Unknown selector fails closed.
    let err = generate(&from_doc, None, &["nope.cmd".to_owned()]).expect_err("unknown selector");
    assert_eq!(err.code(), "invalid_selector");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn source_excerpts_load_safely_and_degrade_on_missing_or_escape() {
    let dir = scratch_dir("excerpts");
    let repo = dir.join("repo");
    fs::create_dir_all(repo.join("src")).expect("create src");
    fs::write(
        repo.join("src/cli.rs"),
        "enum Cmd { Serve }\n#[arg(long)]\nhost: String,\n",
    )
    .expect("write cli.rs");
    fs::write(
        repo.join("src/config.rs"),
        "pub struct Cfg {\n    host: String,\n}\n",
    )
    .expect("write config.rs");

    let mut doc = sample_contract();
    doc.commands[0].flags[1].citation = Some(Citation {
        file: "../outside.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "secret".to_owned(),
    });

    // Without source repo, every excerpt degrades cleanly.
    let no_src = generate(&doc, None, &[]).expect("without source");
    let serve_no_src = no_src
        .briefs
        .iter()
        .find(|b| b.command_path == vec!["serve".to_owned()])
        .expect("serve brief");
    assert!(
        serve_no_src
            .source_excerpts
            .iter()
            .all(|e| e.status == CliExcerptStatus::Unavailable && e.lines.is_none())
    );

    // With source repo, repo-confined citations load and traversal degrades.
    let with_src = generate(&doc, Some(&repo), &[]).expect("with source");
    let serve = with_src
        .briefs
        .iter()
        .find(|b| b.command_path == vec!["serve".to_owned()])
        .expect("serve brief");
    let host = serve
        .source_excerpts
        .iter()
        .find(|e| e.element == "flag:--host")
        .expect("host excerpt");
    assert_eq!(host.status, CliExcerptStatus::Loaded);
    assert_eq!(
        host.lines.as_deref(),
        Some(&["#[arg(long)]".to_owned(), "host: String,".to_owned()][..])
    );
    let socket = serve
        .source_excerpts
        .iter()
        .find(|e| e.element == "flag:--socket")
        .expect("socket excerpt");
    assert_eq!(socket.status, CliExcerptStatus::Unavailable);
    assert!(socket.reason.as_deref().is_some_and(|r| r.contains("..")));

    let files = with_src.files();
    let expected_keys: BTreeSet<&str> = [
        "README.md",
        "commands/db-migrate.json",
        "commands/db-migrate.md",
        "commands/serve.json",
        "commands/serve.md",
        "manifest.json",
        "probe-plan-template.toml",
    ]
    .into_iter()
    .collect();
    assert_eq!(
        files.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        expected_keys
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn manifest_validation_rejects_unsorted_or_unsafe_entries() {
    let doc = sample_contract();
    let bundle = generate(&doc, None, &[]).expect("bundle");
    let dummy_path = Path::new("manifest.json");
    bundle.manifest.validate(dummy_path).expect("valid");

    let mut unsorted = bundle.manifest.clone();
    unsorted.command_paths.reverse();
    unsorted.briefs.reverse();
    assert!(unsorted.validate(dummy_path).is_err());

    let mut unsafe_path = bundle.manifest.clone();
    unsafe_path.briefs[0].json_path = "../escape.json".to_owned();
    assert!(unsafe_path.validate(dummy_path).is_err());
}
