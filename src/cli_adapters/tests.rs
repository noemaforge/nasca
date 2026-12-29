use std::fs;
use std::path::Path;

use serde_json::Value;
use tempfile::TempDir;

use super::*;
use crate::core::cli_contract::{CliCommandDoc, CliValueType};

fn write_file(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, contents).expect("write fixture file");
}

fn find_cmd<'a>(result: &'a CliDiscoveryResult, path: &[&str]) -> Option<&'a CliCommandDoc> {
    result
        .contract
        .commands
        .iter()
        .find(|cmd| cmd.path.len() == path.len() && cmd.path.iter().zip(path).all(|(a, b)| a == b))
}

fn assert_all_citations_valid(result: &CliDiscoveryResult) {
    result
        .contract
        .validate()
        .unwrap_or_else(|err| panic!("contract.validate() failed: {err}"));

    for cmd in &result.contract.commands {
        if let Some(cit) = &cmd.citation {
            assert_citation_invariants(cit);
        }
        for flag in &cmd.flags {
            if let Some(cit) = &flag.citation {
                assert_citation_invariants(cit);
            }
        }
        for pos in &cmd.positionals {
            if let Some(cit) = &pos.citation {
                assert_citation_invariants(cit);
            }
        }
        for ec in &cmd.exit_codes {
            if let Some(cit) = &ec.citation {
                assert_citation_invariants(cit);
            }
        }
    }
    for rec in &result.evidence {
        assert_citation_invariants(&rec.citation);
    }
}

fn assert_citation_invariants(cit: &Citation) {
    assert!(!cit.file.is_empty(), "citation file must not be empty");
    assert!(
        !cit.file.starts_with('/'),
        "citation file must be repo-relative, got {:?}",
        cit.file
    );
    assert!(
        !cit.file.contains('\\'),
        "citation file must use forward slashes, got {:?}",
        cit.file
    );
    assert!(
        !cit.snippet.is_empty(),
        "citation snippet must not be empty"
    );
    assert!(cit.start_line >= 1, "start_line must be >= 1");
    assert!(
        cit.end_line >= cit.start_line,
        "end_line must be >= start_line"
    );
    assert!(
        cit.end_line - cit.start_line <= MAX_SPAN_LINE_DIFF,
        "citation span exceeds 16 lines: {}:{}-{}",
        cit.file,
        cit.start_line,
        cit.end_line
    );
}

#[test]
fn registry_has_builtin_adapters_and_rejects_duplicates() {
    let mut registry = CliAdapterRegistry::with_builtin_adapters();
    assert_eq!(registry.adapter_ids(), vec!["rust-clap", "go-cli"]);
    let err = registry
        .register(Box::new(RustClapAdapter))
        .expect_err("duplicate id must fail");
    assert!(err.message().contains("rust-clap"));
}

#[test]
fn rust_clap_derive_fixture_discovers_hierarchy_flags_env_and_exits() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        tmp.path(),
        "Cargo.toml",
        r#"[package]
name = "demo-cli"
version = "0.1.0"

[dependencies]
clap = { version = "4", features = ["derive"] }
"#,
    );
    write_file(
        tmp.path(),
        "src/main.rs",
        r#"use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// Demo CLI tool.
#[derive(Debug, Parser)]
#[command(name = "demo", about = "Demo utility")]
pub struct Cli {
    /// Enable verbose output.
    #[arg(short, long, global = true, alias = "verb")]
    pub verbose: bool,

    /// Config path.
    #[arg(long = "config", env = "DEMO_CONFIG", global = true)]
    pub config: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Format {
    Json,
    Yaml,
    TextPlain,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Run a check.
    #[command(alias = "chk")]
    Check(CheckArgs),
    /// Manage items.
    Items(ItemsArgs),
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Output format.
    #[arg(long, value_enum, default_value = "json")]
    pub format: Format,

    /// Strict mode.
    #[arg(long, conflicts_with = "lenient")]
    pub strict: bool,

    /// Lenient mode.
    #[arg(long)]
    pub lenient: bool,

    /// Retry count.
    #[arg(long, default_value_t = 3)]
    pub retries: u32,

    /// Input target file.
    #[arg(value_name = "TARGET")]
    pub target: PathBuf,
}

#[derive(Debug, Args)]
pub struct ItemsArgs {
    #[command(subcommand)]
    pub command: ItemsCommand,
}

#[derive(Debug, Subcommand)]
pub enum ItemsCommand {
    /// List all items.
    List,
    /// Remove an item by ID.
    Delete {
        /// Item ID.
        id: String,
    },
}

fn main() {
    let _token = std::env::var("DEMO_TOKEN");
    let _unused = std::env::var_os("DEMO_OS_VAR");
    if false {
        std::process::exit(2);
    }
    let _ = std::process::ExitCode::from(0);
}
"#,
    );

    let adapter = RustClapAdapter;
    assert!(adapter.detect(tmp.path()));

    let result = adapter
        .discover(tmp.path(), &CliDiscoverOptions::new())
        .expect("discover succeeds");
    assert_all_citations_valid(&result);
    assert_eq!(result.adapters_used, vec!["rust-clap"]);
    assert_eq!(result.contract.name, "demo");
    assert_eq!(result.contract.about.as_deref(), Some("Demo utility"));

    // Root global flags + exit codes
    let root = find_cmd(&result, &[]).expect("root command");
    let verbose = root
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("verbose"))
        .expect("--verbose flag");
    assert_eq!(verbose.short.as_deref(), Some("v"));
    assert_eq!(verbose.aliases, vec!["verb"]);
    assert_eq!(verbose.value_type, CliValueType::Bool);
    assert!(!verbose.required);

    let config = root
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("config"))
        .expect("--config flag");
    assert_eq!(config.env_var.as_deref(), Some("DEMO_CONFIG"));
    assert_eq!(config.value_type, CliValueType::Path);

    let exit_codes: Vec<i32> = root.exit_codes.iter().map(|e| e.code).collect();
    assert!(exit_codes.contains(&0), "exit_codes={exit_codes:?}");
    assert!(exit_codes.contains(&2), "exit_codes={exit_codes:?}");

    // `check` subcommand
    let check = find_cmd(&result, &["check"]).expect("check command");
    assert_eq!(check.aliases, vec!["chk"]);
    let format = check
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("format"))
        .expect("--format flag");
    assert_eq!(
        format.value_type,
        CliValueType::Enum(vec![
            "json".to_owned(),
            "yaml".to_owned(),
            "text-plain".to_owned()
        ])
    );
    assert_eq!(format.default, Some(Value::String("json".to_owned())));
    let strict = check
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("strict"))
        .expect("--strict flag");
    assert_eq!(strict.conflicts, vec!["--lenient"]);
    let retries = check
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("retries"))
        .expect("--retries flag");
    assert_eq!(retries.value_type, CliValueType::Int);
    assert_eq!(retries.default, Some(Value::from(3)));
    assert_eq!(check.positionals.len(), 1);
    assert_eq!(check.positionals[0].name, "TARGET");
    assert!(check.positionals[0].required);

    // Nested subcommands under `items`
    assert!(find_cmd(&result, &["items"]).is_some());
    assert!(find_cmd(&result, &["items", "list"]).is_some());
    let delete = find_cmd(&result, &["items", "delete"]).expect("items delete");
    assert_eq!(delete.positionals.len(), 1);
    assert_eq!(delete.positionals[0].name, "ID");

    // Env var evidence includes both #[arg(env = ...)] and std::env::var(...)
    let env_subjects: Vec<&str> = result
        .evidence
        .iter()
        .filter(|r| r.kind == CliEvidenceKind::EnvVar)
        .map(|r| r.subject.as_str())
        .collect();
    assert!(env_subjects.contains(&"DEMO_CONFIG"));
    assert!(env_subjects.contains(&"DEMO_TOKEN"));
    assert!(env_subjects.contains(&"DEMO_OS_VAR"));
}

#[test]
fn rust_clap_builder_fixture_and_ignores_process_command() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        tmp.path(),
        "Cargo.toml",
        r#"[package]
name = "builder-cli"
version = "0.1.0"

[dependencies]
clap = "4"
"#,
    );
    write_file(
        tmp.path(),
        "src/main.rs",
        r#"use clap::{Arg, ArgAction, Command};

fn build_cli() -> Command {
    let status = Command::new("status")
        .alias("st")
        .about("Show status")
        .arg(
            Arg::new("short")
                .short('s')
                .long("short")
                .action(ArgAction::SetTrue),
        );

    Command::new("mytool")
        .about("Builder demo")
        .arg(
            Arg::new("endpoint")
                .long("endpoint")
                .env("MYTOOL_ENDPOINT")
                .default_value("http://localhost:8080")
                .conflicts_with("offline"),
        )
        .arg(
            Arg::new("offline")
                .long("offline")
                .action(ArgAction::SetTrue),
        )
        .arg(Arg::new("token").long("token").required(true))
        .subcommand(status)
        .subcommand(
            Command::new("deploy")
                .arg(Arg::new("env").value_name("ENV").required(true)),
        )
}

fn spawn_git() {
    let _ = std::process::Command::new("git")
        .arg("status")
        .output();
}
"#,
    );

    let result = discover_cli(tmp.path(), &CliDiscoverOptions::new()).expect("discover_cli");
    assert_all_citations_valid(&result);
    assert_eq!(result.adapters_used, vec!["rust-clap"]);
    assert_eq!(result.contract.name, "mytool");

    let root = find_cmd(&result, &[]).expect("root");
    let endpoint = root
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("endpoint"))
        .expect("--endpoint");
    assert_eq!(endpoint.env_var.as_deref(), Some("MYTOOL_ENDPOINT"));
    assert_eq!(
        endpoint.default,
        Some(Value::String("http://localhost:8080".to_owned()))
    );
    assert_eq!(endpoint.conflicts, vec!["--offline"]);
    let token = root
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("token"))
        .expect("--token");
    assert!(token.required);

    let status = find_cmd(&result, &["status"]).expect("status");
    assert_eq!(status.aliases, vec!["st"]);
    assert!(
        status
            .flags
            .iter()
            .any(|f| f.long.as_deref() == Some("short"))
    );

    let deploy = find_cmd(&result, &["deploy"]).expect("deploy");
    assert_eq!(deploy.positionals.len(), 1);
    assert_eq!(deploy.positionals[0].name, "ENV");

    // std::process::Command::new("git") must never be discovered
    assert!(find_cmd(&result, &["git"]).is_none());
}

#[test]
fn dogfood_rust_clap_on_nasca_repository() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let adapter = RustClapAdapter;
    assert!(adapter.detect(repo_root), "must detect Nasca repository");

    let result = adapter
        .discover(repo_root, &CliDiscoverOptions::new())
        .expect("dogfood discovery must succeed");
    assert_all_citations_valid(&result);
    assert_eq!(result.contract.name, "nasca");

    // Root global flags
    let root = find_cmd(&result, &[]).expect("root command");
    assert!(
        root.flags.iter().any(|f| f.long.as_deref() == Some("repo")),
        "missing global --repo flag"
    );
    assert!(
        root.flags.iter().any(|f| f.long.as_deref() == Some("json")),
        "missing global --json flag"
    );

    // Core top-level commands
    for expected in [
        "init", "discover", "changes", "verify", "port", "mcp", "serve",
    ] {
        assert!(
            find_cmd(&result, &[expected]).is_some(),
            "missing top-level command `{expected}`; got {:?}",
            result
                .contract
                .commands
                .iter()
                .map(|c| c.path.join(" "))
                .collect::<Vec<_>>()
        );
    }

    // Nested `port` subcommands
    for sub in ["brief", "check-plan", "compare-probes"] {
        assert!(
            find_cmd(&result, &["port", sub]).is_some(),
            "missing nested command `port {sub}`"
        );
    }

    // `std::process::Command::new("git")` must not pollute commands
    assert!(find_cmd(&result, &["git"]).is_none());
    // Default excludes test files
    assert!(
        result
            .evidence
            .iter()
            .all(|r| !is_test_path(&r.citation.file)),
        "dogfood discovery leaked test-file evidence"
    );
}

#[test]
fn go_flag_and_flagset_fixture() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        tmp.path(),
        "go.mod",
        "module example.com/flagdemo\n\ngo 1.22\n",
    );
    write_file(
        tmp.path(),
        "main.go",
        r#"package main

import (
	"flag"
	"os"
	"time"
)

func main() {
	host := flag.String("host", "127.0.0.1", "listen host")
	port := flag.Int("port", 8080, "listen port")
	debug := flag.Bool("debug", false, "enable debug")
	rate := flag.Float64("rate", 1.5, "sample rate")
	timeout := flag.Duration("timeout", 5*time.Second, "request timeout")
	var custom customValue
	flag.Var(&custom, "custom", "custom value")

	sub := flag.NewFlagSet("migrate", flag.ExitOnError)
	var dryRun bool
	sub.BoolVar(&dryRun, "dry-run", true, "simulate migration")
	sub.String("dsn", "", "database DSN")

	_ = host
	_ = port
	_ = debug
	_ = rate
	_ = timeout
	_ = os.Getenv("FLAGDEMO_DSN")
	if _, ok := os.LookupEnv("FLAGDEMO_MODE"); !ok {
		os.Exit(1)
	}
}
"#,
    );

    let adapter = GoCliAdapter;
    assert!(adapter.detect(tmp.path()));

    let result = adapter
        .discover(tmp.path(), &CliDiscoverOptions::new())
        .expect("go flag discover");
    assert_all_citations_valid(&result);
    assert_eq!(result.contract.name, "flagdemo");

    let root = find_cmd(&result, &[]).expect("root");
    assert_eq!(root.flags.len(), 6, "root flags={:?}", root.flags);
    let port = root
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("port"))
        .expect("--port");
    assert_eq!(port.value_type, CliValueType::Int);
    assert_eq!(port.default, Some(Value::from(8080)));
    let rate = root
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("rate"))
        .expect("--rate");
    assert_eq!(rate.value_type, CliValueType::Float);
    assert!(
        root.flags
            .iter()
            .any(|f| f.long.as_deref() == Some("custom"))
    );
    assert!(
        root.flags
            .iter()
            .any(|f| f.long.as_deref() == Some("timeout"))
    );
    assert!(root.exit_codes.iter().any(|e| e.code == 1));

    let migrate = find_cmd(&result, &["migrate"]).expect("migrate flagset");
    assert!(
        migrate
            .flags
            .iter()
            .any(|f| f.long.as_deref() == Some("dry-run"))
    );
    assert!(
        migrate
            .flags
            .iter()
            .any(|f| f.long.as_deref() == Some("dsn"))
    );

    let env_vars: Vec<&str> = result
        .evidence
        .iter()
        .filter(|r| r.kind == CliEvidenceKind::EnvVar)
        .map(|r| r.subject.as_str())
        .collect();
    assert!(env_vars.contains(&"FLAGDEMO_DSN"));
    assert!(env_vars.contains(&"FLAGDEMO_MODE"));
}

#[test]
fn go_cobra_and_pflag_fixture() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        tmp.path(),
        "go.mod",
        "module example.com/cobradraft\n\nrequire github.com/spf13/cobra v1.8.0\n",
    );
    write_file(
        tmp.path(),
        "cmd/root.go",
        r#"package cmd

import (
	"os"
	"github.com/spf13/cobra"
)

var rootCmd = &cobra.Command{
	Use:   "cobradraft",
	Short: "Root demo command",
}

func init() {
	rootCmd.PersistentFlags().BoolP("verbose", "v", false, "verbose logging")
	rootCmd.AddCommand(serveCmd)
	_ = os.Getenv("COBRA_TOKEN")
}
"#,
    );
    write_file(
        tmp.path(),
        "cmd/serve.go",
        r#"package cmd

import (
	"os"
	"github.com/spf13/cobra"
)

var serveCmd = &cobra.Command{
	Use:     "serve <addr>",
	Aliases: []string{"srv", "s"},
	Short:   "Start server",
}

func init() {
	flags := serveCmd.Flags()
	flags.StringP("config", "c", "", "config file")
	flags.Bool("json", false, "json output")
	flags.Bool("yaml", false, "yaml output")
	serveCmd.MarkFlagRequired("config")
	serveCmd.MarkFlagsMutuallyExclusive("json", "yaml")
	serveCmd.AddCommand(startCmd)
	if false {
		os.Exit(3)
	}
}

var startCmd = &cobra.Command{
	Use:   "start",
	Short: "Start child",
}
"#,
    );

    let result = discover_cli(tmp.path(), &CliDiscoverOptions::new()).expect("cobra discover");
    assert_all_citations_valid(&result);
    assert_eq!(result.adapters_used, vec!["go-cli"]);
    assert_eq!(result.contract.name, "cobradraft");

    let root = find_cmd(&result, &[]).expect("root");
    let verbose = root
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("verbose"))
        .expect("--verbose");
    assert_eq!(verbose.short.as_deref(), Some("v"));
    assert_eq!(verbose.value_type, CliValueType::Bool);
    assert!(root.exit_codes.iter().any(|e| e.code == 3));

    let serve = find_cmd(&result, &["serve"]).expect("serve");
    assert_eq!(serve.aliases, vec!["s", "srv"]);
    assert_eq!(serve.positionals.len(), 1);
    assert_eq!(serve.positionals[0].name, "addr");
    assert!(serve.positionals[0].required);

    let config = serve
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("config"))
        .expect("--config");
    assert_eq!(config.short.as_deref(), Some("c"));
    assert!(config.required);

    let json = serve
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("json"))
        .expect("--json");
    assert_eq!(json.conflicts, vec!["--yaml"]);
    let yaml = serve
        .flags
        .iter()
        .find(|f| f.long.as_deref() == Some("yaml"))
        .expect("--yaml");
    assert_eq!(yaml.conflicts, vec!["--json"]);

    assert!(find_cmd(&result, &["serve", "start"]).is_some());
}

#[test]
fn excludes_test_files_and_cfg_test_by_default() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        tmp.path(),
        "Cargo.toml",
        "[package]\nname = \"excl\"\n\n[dependencies]\nclap = \"4\"\n",
    );
    write_file(
        tmp.path(),
        "src/main.rs",
        r#"use clap::Parser;
#[derive(Parser)]
struct Cli {
    #[arg(long)]
    real_flag: bool,
}

#[cfg(test)]
mod tests {
    #[test]
    fn exit_in_test() {
        let _ = std::env::var("TEST_ONLY_ENV");
        std::process::exit(99);
    }
}
"#,
    );
    write_file(
        tmp.path(),
        "tests/cli_test.rs",
        r#"fn helper() {
    let _ = std::env::var("TEST_FILE_ENV");
    std::process::exit(88);
}
"#,
    );
    write_file(
        tmp.path(),
        "src/extra_test.rs",
        r#"fn extra() {
    let _ = std::env::var("SUFFIX_TEST_ENV");
}
"#,
    );

    let default_res = RustClapAdapter
        .discover(tmp.path(), &CliDiscoverOptions::new())
        .expect("default discover");
    assert_all_citations_valid(&default_res);
    let default_envs: Vec<&str> = default_res
        .evidence
        .iter()
        .filter(|r| r.kind == CliEvidenceKind::EnvVar)
        .map(|r| r.subject.as_str())
        .collect();
    assert!(
        default_envs.is_empty(),
        "leaked test envs: {default_envs:?}"
    );
    let root = find_cmd(&default_res, &[]).expect("root");
    assert!(root.exit_codes.is_empty());
    assert!(
        default_res
            .exclusions
            .iter()
            .any(|e| e.reason == REASON_TEST_CODE)
    );

    let with_tests = RustClapAdapter
        .discover(
            tmp.path(),
            &CliDiscoverOptions::new().with_include_tests(true),
        )
        .expect("include_tests discover");
    assert_all_citations_valid(&with_tests);
    let all_envs: Vec<&str> = with_tests
        .evidence
        .iter()
        .filter(|r| r.kind == CliEvidenceKind::EnvVar)
        .map(|r| r.subject.as_str())
        .collect();
    assert!(all_envs.contains(&"TEST_ONLY_ENV"));
    assert!(all_envs.contains(&"TEST_FILE_ENV"));
    assert!(all_envs.contains(&"SUFFIX_TEST_ENV"));
}

#[test]
fn rejects_comment_and_string_spoofing_in_rust_and_go() {
    let rust_tmp = TempDir::new().expect("tempdir");
    write_file(
        rust_tmp.path(),
        "src/lib.rs",
        r##"// use clap::Parser;
/*
#[derive(Parser)]
struct FakeCli { #[arg(long)] fake: bool }
std::env::var("FAKE_COMMENT_ENV");
std::process::exit(77);
*/
pub fn prose() -> &'static str {
    let _ = "std::env::var(\"FAKE_STRING_ENV\")";
    let _ = r#"std::process::exit(66)"#;
    "clap::Parser"
}
"##,
    );
    assert!(!RustClapAdapter.detect(rust_tmp.path()));
    let rust_res = RustClapAdapter
        .discover(rust_tmp.path(), &CliDiscoverOptions::new())
        .expect("rust spoof discover");
    assert!(rust_res.contract.commands.is_empty());
    assert!(rust_res.evidence.is_empty());

    let go_tmp = TempDir::new().expect("tempdir");
    write_file(
        go_tmp.path(),
        "main.go",
        r#"package main

// import "github.com/spf13/cobra"
/*
var fakeCmd = &cobra.Command{Use: "fake"}
os.Getenv("FAKE_COMMENT_ENV")
os.Exit(77)
*/
func prose() string {
	_ = `os.Exit(66) flag.String("spoof", "", "nope")`
	return "github.com/spf13/cobra"
}
"#,
    );
    assert!(!GoCliAdapter.detect(go_tmp.path()));
    let go_res = GoCliAdapter
        .discover(go_tmp.path(), &CliDiscoverOptions::new())
        .expect("go spoof discover");
    assert!(go_res.contract.commands.is_empty());
    assert!(go_res.evidence.is_empty());

    // Go testdata and *_test.go exclusion
    write_file(
        go_tmp.path(),
        "testdata/sample_test.go",
        r#"package main
import "os"
func f() { _ = os.Getenv("TESTDATA_ENV"); os.Exit(55) }
"#,
    );
    let go_default = GoCliAdapter
        .discover(go_tmp.path(), &CliDiscoverOptions::new())
        .expect("go default discover");
    assert!(go_default.evidence.is_empty());
    assert!(
        go_default
            .exclusions
            .iter()
            .any(|e| e.reason == REASON_TEST_CODE)
    );

    let go_with_tests = GoCliAdapter
        .discover(
            go_tmp.path(),
            &CliDiscoverOptions::new().with_include_tests(true),
        )
        .expect("go include_tests discover");
    assert!(
        go_with_tests
            .evidence
            .iter()
            .any(|r| r.kind == CliEvidenceKind::EnvVar && r.subject == "TESTDATA_ENV")
    );
}
