//! Integration tests for CLI citation anchoring, anti-spoofing, repo
//! confinement, 16-line span caps, same-file constant resolution, and the
//! citation-gated `register_command` fallback (issue #218).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use nasca::app::cli_register::{
    ConfigCitation, EnvCitation, RegisterCommandError, RegisterCommandInput, register_command,
};
use nasca::core::cli_anchor::{CliAnchorTarget, cli_anchor_matches};
use nasca::core::cli_contract::{
    CliCommandDoc, CliExitCodeDoc, CliFlagDoc, CliOutputChannel, CliOutputDoc, CliPositionalDoc,
    CliValueType, OutputChannel,
};
use nasca::core::discovery::DiscoverySource;
use nasca::core::fragment::Citation;
use nasca::core::lexical::Family;
use nasca::io::citation_reader::{
    AnchorLanguage, CitationFailure, MAX_SPAN_LINE_DIFF, verify_cli_citation,
};

struct TempRepo {
    dir: PathBuf,
}

impl TempRepo {
    fn new(name: &str) -> Self {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scratch/tmp/cli_anchors_tests");
        let unique = format!(
            "{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = base.join(unique);
        fs::create_dir_all(&dir).expect("create temp repo");
        Self { dir }
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&path, content).expect("write fixture file");
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn cite(file: &str, start_line: u32, end_line: u32, content: &str) -> Citation {
    let lines: Vec<&str> = content.split('\n').collect();
    let snippet = lines[(start_line - 1) as usize..end_line as usize].join("\n");
    Citation {
        file: file.to_owned(),
        start_line,
        end_line,
        snippet,
    }
}

// ---------------------------------------------------------------------------
// Anti-spoofing: comments and prose strings NEVER match
// ---------------------------------------------------------------------------

#[test]
fn comments_and_doc_comments_never_match_any_anchor() {
    let rust_src = r#"
// Command::new("deploy")
/// #[arg(long = "verbose", short = 'v', env = "API_KEY")]
//! std::process::exit(42);
/*
 * std::env::var("SECRET_KEY")
 * println!("{}", serde_json::to_string(&BuildReport {}));
 * viper.GetString("server.port")
 */
#[doc = "Command::new(\"ghost\") --verbose exit(9)"]
#[allow(dead_code)]
fn noop() {}
"#;
    let targets = [
        CliAnchorTarget::command(["deploy"]),
        CliAnchorTarget::command(["ghost"]),
        CliAnchorTarget::flag(Some("verbose"), None),
        CliAnchorTarget::flag(None::<&str>, Some('v')),
        CliAnchorTarget::positional("input"),
        CliAnchorTarget::env_binding("API_KEY"),
        CliAnchorTarget::env_binding("SECRET_KEY"),
        CliAnchorTarget::config_key(["server", "port"]),
        CliAnchorTarget::exit_code(42),
        CliAnchorTarget::exit_code(9),
        CliAnchorTarget::output_schema(OutputChannel::JsonStdout, "BuildReport"),
    ];
    for target in &targets {
        assert!(
            !cli_anchor_matches(rust_src, target, AnchorLanguage::Rust),
            "comment/doc falsely matched {target:?}"
        );
    }

    let py_src = r#"
# click.command("sync")
"""
@click.option("--force", "-f", envvar="TOKEN")
sys.exit(7)
os.getenv("MY_VAR")
"""
def noop():
    pass
"#;
    assert!(!cli_anchor_matches(
        py_src,
        &CliAnchorTarget::command(["sync"]),
        AnchorLanguage::Python
    ));
    assert!(!cli_anchor_matches(
        py_src,
        &CliAnchorTarget::flag(Some("force"), Some('f')),
        AnchorLanguage::Python
    ));
    assert!(!cli_anchor_matches(
        py_src,
        &CliAnchorTarget::env_binding("TOKEN"),
        AnchorLanguage::Python
    ));
    assert!(!cli_anchor_matches(
        py_src,
        &CliAnchorTarget::exit_code(7),
        AnchorLanguage::Python
    ));
}

#[test]
fn prose_strings_never_spoof_cli_anchors() {
    let rust_prose = r#"
fn help() {
    println!("pass --verbose to enable");
    eprintln!("exit(42) is bad");
    let msg = "run deploy to push changes";
    let env_hint = "set MY_VAR before running";
    let cfg_hint = "configure server.port in config.toml";
    let _ = (msg, env_hint, cfg_hint);
}
"#;
    assert!(!cli_anchor_matches(
        rust_prose,
        &CliAnchorTarget::flag(Some("verbose"), None),
        AnchorLanguage::Rust
    ));
    assert!(!cli_anchor_matches(
        rust_prose,
        &CliAnchorTarget::exit_code(42),
        AnchorLanguage::Rust
    ));
    assert!(!cli_anchor_matches(
        rust_prose,
        &CliAnchorTarget::command(["deploy"]),
        AnchorLanguage::Rust
    ));
    assert!(!cli_anchor_matches(
        rust_prose,
        &CliAnchorTarget::env_binding("MY_VAR"),
        AnchorLanguage::Rust
    ));
    assert!(!cli_anchor_matches(
        rust_prose,
        &CliAnchorTarget::config_key(["server", "port"]),
        AnchorLanguage::Rust
    ));

    // Help/about text inside clap attribute must not spoof another flag.
    let clap_help = r#"#[arg(long = "real", help = "pass --other to enable")]"#;
    assert!(cli_anchor_matches(
        clap_help,
        &CliAnchorTarget::flag(Some("real"), None),
        AnchorLanguage::Rust
    ));
    assert!(!cli_anchor_matches(
        clap_help,
        &CliAnchorTarget::flag(Some("other"), None),
        AnchorLanguage::Rust
    ));
}

#[test]
fn sibling_field_bare_arg_attr_does_not_spoof() {
    let src = r#"
#[derive(Parser)]
struct Args {
    #[arg(long)]
    color: bool,
    verbose: bool,
}
"#;
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("color"), None),
        AnchorLanguage::Rust
    ));
    assert!(!cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("verbose"), None),
        AnchorLanguage::Rust
    ));
}

#[test]
fn flag_with_both_long_and_short_requires_both() {
    let src = r#"#[arg(long = "verbose")]"#;
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("verbose"), None),
        AnchorLanguage::Rust
    ));
    assert!(!cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("verbose"), Some('v')),
        AnchorLanguage::Rust
    ));
}

#[test]
fn exit_code_exact_numeric_match() {
    let src = "std::process::exit(420);";
    assert!(!cli_anchor_matches(
        src,
        &CliAnchorTarget::exit_code(42),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::exit_code(420),
        AnchorLanguage::Rust
    ));
}

// ---------------------------------------------------------------------------
// Multi-language anchor matching
// ---------------------------------------------------------------------------

#[test]
fn rust_clap_env_exit_and_output_anchors() {
    let src = r#"
use clap::{Parser, Subcommand, Command, Arg};
use std::process::ExitCode;

#[derive(Subcommand)]
enum Commands {
    #[command(name = "sync")]
    Sync {
        #[arg(long, short = 'f', env = "SYNC_FORCE")]
        force: bool,
        target: String,
    },
    ListAll {},
}

fn builder() -> Command {
    Command::new("build")
        .arg(Arg::new("json").long("json").short('j'))
        .arg(Arg::new("input"))
}

fn run(report: &BuildReport) -> ExitCode {
    let _ = std::env::var("API_TOKEN");
    let _ = serde_json::to_writer(std::io::stdout(), report);
    ExitCode::FAILURE
}
"#;
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::command(["sync"]),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::command(["list-all"]),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::command(["build"]),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("force"), Some('f')),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("json"), Some('j')),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::positional("target"),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::positional("input"),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::env_binding("SYNC_FORCE"),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::env_binding("API_TOKEN"),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::exit_code(1),
        AnchorLanguage::Rust
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::output_schema(OutputChannel::JsonStdout, "BuildReport"),
        AnchorLanguage::Rust
    ));
    assert!(!cli_anchor_matches(
        src,
        &CliAnchorTarget::output_schema(OutputChannel::Stderr, "BuildReport"),
        AnchorLanguage::Rust
    ));
}

#[test]
fn go_flag_cobra_env_config_and_exit_anchors() {
    let src = r#"
package main

type Config struct {
    Port int `mapstructure:"port" yaml:"port"`
}

func cmd() {
    c := &cobra.Command{Use: "deploy [target]"}
    c.Flags().StringP("config", "c", "", "config path")
    flag.Bool("dry-run", false, "dry run")
    var out string
    flag.StringVar(&out, "output", "", "out")
    token := os.Getenv("DEPLOY_TOKEN")
    _ = viper.GetInt("server.port")
    _ = json.NewEncoder(os.Stdout).Encode(DeployResult{})
    if token == "" {
        os.Exit(2)
    }
}
"#;
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::command(["deploy"]),
        AnchorLanguage::Go
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::positional("target"),
        AnchorLanguage::Go
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("config"), Some('c')),
        AnchorLanguage::Go
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("dry-run"), None),
        AnchorLanguage::Go
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("output"), None),
        AnchorLanguage::Go
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::env_binding("DEPLOY_TOKEN"),
        AnchorLanguage::Go
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::config_key(["server", "port"]),
        AnchorLanguage::Go
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::config_key(["port"]),
        AnchorLanguage::Go
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::output_schema(OutputChannel::JsonStdout, "DeployResult"),
        AnchorLanguage::Go
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::exit_code(2),
        AnchorLanguage::Go
    ));
}

#[test]
fn python_argparse_click_typer_anchors() {
    let src = r#"
@cli.command("lint")
@click.option("-w", "--watch", is_flag=True, envvar="LINT_WATCH")
@click.argument("path")
def lint_cmd(watch, path):
    token = os.environ["CI_TOKEN"]
    val = os.getenv("EXTRA_OPT")
    click.echo(ErrorReport(), err=True)
    if not token:
        sys.exit(3)

def setup(sub):
    p = sub.add_parser("check")
    p.add_argument("--strict", action="store_true")
    p.add_argument("files")
"#;
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::command(["lint"]),
        AnchorLanguage::Python
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::command(["check"]),
        AnchorLanguage::Python
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("watch"), Some('w')),
        AnchorLanguage::Python
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("strict"), None),
        AnchorLanguage::Python
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::positional("path"),
        AnchorLanguage::Python
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::positional("files"),
        AnchorLanguage::Python
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::env_binding("LINT_WATCH"),
        AnchorLanguage::Python
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::env_binding("CI_TOKEN"),
        AnchorLanguage::Python
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::env_binding("EXTRA_OPT"),
        AnchorLanguage::Python
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::output_schema(OutputChannel::Stderr, "ErrorReport"),
        AnchorLanguage::Python
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::exit_code(3),
        AnchorLanguage::Python
    ));
}

#[test]
fn js_commander_yargs_env_exit_anchors() {
    let src = r#"
program
  .command("bundle <entry>")
  .option("-o, --out-dir <dir>", "output directory")
  .argument("<target>")
  .action((entry, opts) => {
    const key = process.env.BUILD_KEY;
    const alt = process.env["ALT_KEY"];
    console.log(JSON.stringify(BundleManifest));
    if (!key && !alt) process.exit(5);
  });
"#;
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::command(["bundle"]),
        AnchorLanguage::JavaScript
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::positional("entry"),
        AnchorLanguage::JavaScript
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::positional("target"),
        AnchorLanguage::JavaScript
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::flag(Some("out-dir"), Some('o')),
        AnchorLanguage::JavaScript
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::env_binding("BUILD_KEY"),
        AnchorLanguage::JavaScript
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::env_binding("ALT_KEY"),
        AnchorLanguage::JavaScript
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::output_schema(OutputChannel::JsonStdout, "BundleManifest"),
        AnchorLanguage::JavaScript
    ));
    assert!(cli_anchor_matches(
        src,
        &CliAnchorTarget::exit_code(5),
        AnchorLanguage::JavaScript
    ));
}

#[test]
fn zig_blood_and_generic_fallback_anchors() {
    let zig_src = r#"
pub fn main() !void {
    if (std.mem.eql(u8, arg, "--json")) {}
    const token = try std.process.getEnvVarOwned(alloc, "ZIG_TOKEN");
    std.process.exit(4);
}
"#;
    let zig_lang = AnchorLanguage::Other(Family::Zig);
    assert!(cli_anchor_matches(
        zig_src,
        &CliAnchorTarget::flag(Some("json"), None),
        zig_lang
    ));
    assert!(cli_anchor_matches(
        zig_src,
        &CliAnchorTarget::env_binding("ZIG_TOKEN"),
        zig_lang
    ));
    assert!(cli_anchor_matches(
        zig_src,
        &CliAnchorTarget::exit_code(4),
        zig_lang
    ));

    let blood_src = r#"
// command("ghost")
fn main() {
    let c = command("inspect");
    let e = get_env("BLOOD_KEY");
    exit(6);
}
"#;
    let blood_lang = AnchorLanguage::Other(Family::Blood);
    assert!(!cli_anchor_matches(
        blood_src,
        &CliAnchorTarget::command(["ghost"]),
        blood_lang
    ));
    assert!(cli_anchor_matches(
        blood_src,
        &CliAnchorTarget::command(["inspect"]),
        blood_lang
    ));
    assert!(cli_anchor_matches(
        blood_src,
        &CliAnchorTarget::env_binding("BLOOD_KEY"),
        blood_lang
    ));
    assert!(cli_anchor_matches(
        blood_src,
        &CliAnchorTarget::exit_code(6),
        blood_lang
    ));
}

// ---------------------------------------------------------------------------
// verify_cli_citation: same-file constants, block comment masking, confinement, cap
// ---------------------------------------------------------------------------

#[test]
fn verify_cli_citation_resolves_same_file_constants_and_ignores_commented_constants() {
    let repo = TempRepo::new("const-binding");
    let content = [
        "const ENV_KEY: &str = \"API_TOKEN\";",
        "// const FAKE_ENV: &str = \"GHOST_ENV\";",
        "const EXIT_BAD: i32 = 12;",
        "",
        "fn spacer1() {}",
        "fn spacer2() {}",
        "fn spacer3() {}",
        "fn spacer4() {}",
        "fn spacer5() {}",
        "fn spacer6() {}",
        "fn spacer7() {}",
        "fn spacer8() {}",
        "fn spacer9() {}",
        "fn spacer10() {}",
        "fn spacer11() {}",
        "fn spacer12() {}",
        "fn spacer13() {}",
        "fn spacer14() {}",
        "fn spacer15() {}",
        "fn spacer16() {}",
        "fn spacer17() {}",
        "fn run() {",
        "    let _ = std::env::var(ENV_KEY);",
        "    let _ = std::env::var(FAKE_ENV);",
        "    std::process::exit(EXIT_BAD);",
        "}",
    ]
    .join("\n");
    repo.write("src/main.rs", &content);

    let span = cite("src/main.rs", 22, 26, &content);
    let ok_env = verify_cli_citation(
        repo.path(),
        &span,
        &CliAnchorTarget::env_binding("API_TOKEN"),
    )
    .expect("verify ok");
    assert!(ok_env.passed());

    let bad_env = verify_cli_citation(
        repo.path(),
        &span,
        &CliAnchorTarget::env_binding("GHOST_ENV"),
    )
    .expect("verify ok");
    assert!(!bad_env.passed());
    assert_eq!(bad_env.failure, Some(CitationFailure::AnchorMismatch));

    let ok_exit = verify_cli_citation(repo.path(), &span, &CliAnchorTarget::exit_code(12))
        .expect("verify ok");
    assert!(ok_exit.passed());
}

#[test]
fn verify_cli_citation_masks_block_comment_opened_above_span() {
    let repo = TempRepo::new("block-comment");
    let content = [
        "/* opened above",
        "fn commented() {",
        "    std::process::exit(99);",
        "}",
        "*/",
    ]
    .join("\n");
    repo.write("src/lib.rs", &content);

    let span = cite("src/lib.rs", 2, 4, &content);
    let check = verify_cli_citation(repo.path(), &span, &CliAnchorTarget::exit_code(99))
        .expect("verify ok");
    assert!(!check.passed());
    assert_eq!(check.failure, Some(CitationFailure::AnchorMismatch));
}

#[test]
fn verify_cli_citation_enforces_span_cap_and_confinement() {
    let repo = TempRepo::new("cap-confine");
    let lines: Vec<String> = (1..=25)
        .map(|i| {
            if i == 10 {
                "    std::process::exit(2);".to_owned()
            } else {
                format!("    let _x{i} = {i};")
            }
        })
        .collect();
    let content = lines.join("\n");
    repo.write("src/main.rs", &content);

    // 16 lines (diff == 15) passes.
    let ok_span = cite("src/main.rs", 1, 1 + MAX_SPAN_LINE_DIFF, &content);
    let ok = verify_cli_citation(repo.path(), &ok_span, &CliAnchorTarget::exit_code(2))
        .expect("verify ok");
    assert!(ok.passed());

    // 17 lines (diff == 16) fails closed with SpanTooWide.
    let wide_span = cite("src/main.rs", 1, 2 + MAX_SPAN_LINE_DIFF, &content);
    let wide = verify_cli_citation(repo.path(), &wide_span, &CliAnchorTarget::exit_code(2))
        .expect("verify ok");
    assert!(!wide.passed());
    assert!(matches!(
        wide.failure,
        Some(CitationFailure::SpanTooWide { .. })
    ));

    // Parent traversal rejected.
    let traversal = Citation {
        file: "../outside.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "std::process::exit(2);".to_owned(),
    };
    let trav = verify_cli_citation(repo.path(), &traversal, &CliAnchorTarget::exit_code(2))
        .expect("verify ok");
    assert!(!trav.passed());
    assert!(matches!(
        trav.failure,
        Some(CitationFailure::ParentTraversal { .. })
    ));

    // Absolute path rejected.
    let abs = Citation {
        file: "/etc/passwd".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "root".to_owned(),
    };
    let abs_check =
        verify_cli_citation(repo.path(), &abs, &CliAnchorTarget::exit_code(2)).expect("verify ok");
    assert!(!abs_check.passed());
    assert!(matches!(
        abs_check.failure,
        Some(CitationFailure::AbsolutePath { .. })
    ));

    // Symlink escaping repo_root rejected.
    #[cfg(unix)]
    {
        let outside = TempRepo::new("outside");
        outside.write("secret.rs", "std::process::exit(2);");
        let link = repo.path().join("escape.rs");
        std::os::unix::fs::symlink(outside.path().join("secret.rs"), &link).expect("symlink");
        let esc = Citation {
            file: "escape.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "std::process::exit(2);".to_owned(),
        };
        let esc_check = verify_cli_citation(repo.path(), &esc, &CliAnchorTarget::exit_code(2))
            .expect("verify ok");
        assert!(!esc_check.passed());
        assert!(matches!(
            esc_check.failure,
            Some(CitationFailure::EscapingSymlink { .. })
        ));
    }
}

// ---------------------------------------------------------------------------
// register_command fallback
// ---------------------------------------------------------------------------

#[test]
fn register_command_verifies_all_elements_and_refuses_overrides() {
    let repo = TempRepo::new("register-cmd");
    let src = [
        "fn build_cli() {",
        "    let cmd = Command::new(\"deploy\")",
        "        .arg(Arg::new(\"dry-run\").long(\"dry-run\").short('n'))",
        "        .arg(Arg::new(\"env\"));",
        "    let _ = std::env::var(\"DEPLOY_KEY\");",
        "    let _ = viper.GetString(\"deploy.region\");",
        "    let _ = serde_json::to_writer(std::io::stdout(), &DeployReport {});",
        "    std::process::exit(2);",
        "}",
    ]
    .join("\n");
    repo.write("src/cli.rs", &src);

    let cmd_doc = CliCommandDoc {
        path: vec!["deploy".to_owned()],
        aliases: vec![],
        flags: vec![CliFlagDoc {
            short: Some("n".to_owned()),
            long: Some("dry-run".to_owned()),
            aliases: vec![],
            value_type: CliValueType::Bool,
            default: None,
            repeatable: false,
            required: false,
            conflicts: vec![],
            env_var: Some("DEPLOY_KEY".to_owned()),
            config_key: Some(vec!["deploy".to_owned(), "region".to_owned()]),
            help: None,
            citation: Some(cite("src/cli.rs", 3, 3, &src)),
        }],
        positionals: vec![CliPositionalDoc {
            index: 0,
            name: "env".to_owned(),
            value_type: CliValueType::String,
            required: true,
            variadic: false,
            default: None,
            help: None,
            citation: Some(cite("src/cli.rs", 4, 4, &src)),
        }],
        exit_codes: vec![CliExitCodeDoc {
            code: 2,
            category: Some("error".to_owned()),
            meaning: None,
            citation: Some(cite("src/cli.rs", 8, 8, &src)),
        }],
        outputs: vec![CliOutputDoc {
            channel: CliOutputChannel::JsonStdout,
            schema_id: Some("DeployReport".to_owned()),
            description: None,
            citation: Some(cite("src/cli.rs", 7, 7, &src)),
        }],
        help: None,
        citation: Some(cite("src/cli.rs", 2, 2, &src)),
    };

    let input = RegisterCommandInput::new(cmd_doc.clone())
        .with_env_citations(vec![EnvCitation {
            env_var: "DEPLOY_KEY".to_owned(),
            citation: cite("src/cli.rs", 5, 5, &src),
        }])
        .with_config_citations(vec![ConfigCitation {
            key_path: vec!["deploy".to_owned(), "region".to_owned()],
            citation: cite("src/cli.rs", 6, 6, &src),
        }]);

    let empty_static = BTreeSet::new();
    let registered = register_command(repo.path(), &input, &empty_static).expect("register ok");
    assert_eq!(
        registered.discovery_source,
        DiscoverySource::AgentRegistered
    );
    // 1 cmd + 1 flag + 1 env + 1 config + 1 positional + 1 exit + 1 output = 7
    assert_eq!(registered.verified_citations, 7);

    // Refuses to override a deterministically discovered command.
    let mut static_paths = BTreeSet::new();
    static_paths.insert(vec!["deploy".to_owned()]);
    let err = register_command(repo.path(), &input, &static_paths).expect_err("override denied");
    assert!(matches!(
        err,
        RegisterCommandError::OverridesDeterministicCommand { .. }
    ));

    // Fails closed if a child citation is missing.
    let mut missing = cmd_doc.clone();
    missing.exit_codes[0].citation = None;
    let missing_input = RegisterCommandInput::new(missing)
        .with_env_citations(vec![EnvCitation {
            env_var: "DEPLOY_KEY".to_owned(),
            citation: cite("src/cli.rs", 5, 5, &src),
        }])
        .with_config_citations(vec![ConfigCitation {
            key_path: vec!["deploy".to_owned(), "region".to_owned()],
            citation: cite("src/cli.rs", 6, 6, &src),
        }]);
    let err = register_command(repo.path(), &missing_input, &empty_static)
        .expect_err("missing citation rejected");
    assert!(matches!(err, RegisterCommandError::MissingCitation { .. }));

    // Fails closed if output lacks schema_id.
    let mut no_schema = cmd_doc.clone();
    no_schema.outputs[0].schema_id = None;
    let no_schema_input = RegisterCommandInput::new(no_schema)
        .with_env_citations(vec![EnvCitation {
            env_var: "DEPLOY_KEY".to_owned(),
            citation: cite("src/cli.rs", 5, 5, &src),
        }])
        .with_config_citations(vec![ConfigCitation {
            key_path: vec!["deploy".to_owned(), "region".to_owned()],
            citation: cite("src/cli.rs", 6, 6, &src),
        }]);
    let err = register_command(repo.path(), &no_schema_input, &empty_static)
        .expect_err("missing output schema_id rejected");
    assert!(matches!(
        err,
        RegisterCommandError::MissingOutputSchemaId { index: 0 }
    ));

    // Rejects empty command path.
    let mut empty_path = cmd_doc;
    empty_path.path = vec![];
    let err = register_command(
        repo.path(),
        &RegisterCommandInput::new(empty_path),
        &empty_static,
    )
    .expect_err("empty command path rejected");
    assert!(matches!(
        err,
        RegisterCommandError::InvalidCommandPath { .. }
    ));
}
