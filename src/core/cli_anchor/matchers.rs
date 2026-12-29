use std::collections::BTreeMap;

use crate::core::cli_contract::OutputChannel;
use crate::io::citation_reader::AnchorLanguage;

use super::CodeView;
use super::helpers::*;

pub(super) fn match_command(
    view: &CodeView,
    path: &[String],
    language: AnchorLanguage,
    str_bindings: &BTreeMap<String, String>,
    in_rust_subcommand_enum: bool,
) -> bool {
    let Some(leaf) = path.last() else {
        return false;
    };
    let full_joined = path.join(" ");

    for lit in &view.literals {
        let first_word = lit.value.split_whitespace().next().unwrap_or("");
        let exact_leaf = lit.value == *leaf;
        let full_match = path.len() > 1
            && (lit.value == full_joined || lit.value.starts_with(&format!("{full_joined} ")));
        let head_matches = exact_leaf || full_match || first_word == leaf.as_str();

        if !head_matches {
            continue;
        }
        // Check call / attribute / struct-field contexts.
        if let Some(callee) = immediate_callee(&view.code_only, lit.start) {
            let short_callee = callee.rsplit(['.', ':']).next().unwrap_or(callee);
            let is_cmd_call = matches!(
                short_callee,
                "command"
                    | "subcommand"
                    | "add_parser"
                    | "addCommand"
                    | "add_command"
                    | "Command"
                    | "cmd"
                    | "NewFlagSet"
                    | "group"
                    | "alias"
            ) || matches!(
                callee,
                "Command::new"
                    | "clap::Command::new"
                    | "clap::builder::Command::new"
                    | "App::new"
                    | "ClapCommand::new"
                    | "flag.NewFlagSet"
                    | "Command.init"
            );
            if is_cmd_call && (exact_leaf || full_match || first_word == leaf.as_str()) {
                return true;
            }
        }
        // Keyword / attribute context: `name = "<leaf>"`, `Use: "<leaf> ..."`, `alias = "<leaf>"`.
        if let Some(key) = preceding_key(&view.code_only, lit.start) {
            if key == "Use" && (exact_leaf || full_match || first_word == leaf.as_str()) {
                return true;
            }
            if matches!(key, "name" | "alias")
                && exact_leaf
                && (has_command_marker(&view.code_only)
                    || in_attr_named(
                        &view.code_only,
                        lit.start,
                        &["command", "clap", "structopt"],
                    ))
            {
                return true;
            }
        }
        // `aliases = ["<leaf>"]` inside command attribute.
        if exact_leaf
            && in_attr_named(
                &view.code_only,
                lit.start,
                &["command", "clap", "structopt"],
            )
            && preceding_list_key(&view.code_only, lit.start) == Some("aliases")
        {
            return true;
        }
        // Manual dispatch: `match cmd { "<leaf>" =>`, `case "<leaf>":`, `== "<leaf>"`.
        if exact_leaf && is_dispatch_comparison(&view.code_only, lit.start, lit.end) {
            return true;
        }
    }

    // Constant-bound command calls: `Command::new(CMD_NAME)`.
    if let Some(target_var) = find_bound_arg_call(
        &view.code_only,
        &[
            "Command::new",
            "clap::Command::new",
            "clap::builder::Command::new",
            "App::new",
            "ClapCommand::new",
            "add_parser",
            "command",
            "subcommand",
        ],
        str_bindings,
        |v| v == leaf || (path.len() > 1 && v == full_joined),
    ) {
        let _ = target_var;
        return true;
    }

    // Python `@...command()` / `@...group()` with `def <leaf_snake>(`.
    if language == AnchorLanguage::Python {
        let snake = leaf.replace('-', "_");
        if has_python_command_decorator(&view.code_only)
            && contains_def_name(&view.code_only, &snake)
        {
            return true;
        }
    }

    // Rust `Subcommand` enum variant: `enum ... { ListAll { ... } }`.
    if language == AnchorLanguage::Rust
        && (in_rust_subcommand_enum || has_rust_subcommand_context(&view.code_only))
    {
        let pascal = to_pascal_case(leaf);
        if contains_enum_variant(&view.code_only, &pascal) {
            return true;
        }
    }

    false
}

pub(super) fn match_flag(
    view: &CodeView,
    long: Option<&str>,
    short: Option<char>,
    language: AnchorLanguage,
    str_bindings: &BTreeMap<String, String>,
) -> bool {
    let long_ok = match long {
        None => true,
        Some(raw) => {
            let name = normalize_long_flag(raw);
            match_long_flag(view, name, language, str_bindings)
        }
    };
    let short_ok = match short {
        None => true,
        Some(ch) => match_short_flag(view, ch, language),
    };
    long_ok && short_ok
}

fn match_long_flag(
    view: &CodeView,
    name: &str,
    language: AnchorLanguage,
    str_bindings: &BTreeMap<String, String>,
) -> bool {
    let dashed = format!("--{name}");
    let single_dashed = format!("-{name}");
    let snake = name.replace('-', "_");

    for lit in &view.literals {
        let val = lit.value.as_str();
        // Exact `.long("foo")`, `.alias("foo")`, `.visible_alias("foo")`.
        if val == name {
            if let Some(callee) = immediate_callee(&view.code_only, lit.start) {
                let short_c = callee.rsplit(['.', ':']).next().unwrap_or(callee);
                if matches!(
                    short_c,
                    "long" | "alias" | "visible_alias" | "flag" | "demandOption"
                ) {
                    return true;
                }
                // Go `flag.*` / `pflag.*` / `cobra` flag registration.
                if is_go_flag_callee(callee) && is_first_call_arg(&view.code_only, lit.start) {
                    return true;
                }
                // Go `*Var` / `*VarP`: flag name is the 2nd argument (`&dst, "name", ...`).
                if is_go_flag_var_callee(callee)
                    && call_arg_index(&view.code_only, lit.start) == Some(1)
                {
                    return true;
                }
                // Go `Lookup("name")` / `GetString("name")` etc.
                if matches!(
                    short_c,
                    "Lookup"
                        | "GetBool"
                        | "GetString"
                        | "GetInt"
                        | "GetFloat64"
                        | "GetStringSlice"
                        | "GetDuration"
                ) {
                    return true;
                }
                // JS yargs `.option("foo", ...)` / `.boolean("foo")` / `.string("foo")` / `.number("foo")`.
                if language == AnchorLanguage::JavaScript
                    && matches!(
                        short_c,
                        "option" | "boolean" | "string" | "number" | "array" | "count"
                    )
                    && is_first_call_arg(&view.code_only, lit.start)
                {
                    return true;
                }
            }
            if let Some(key) = preceding_key(&view.code_only, lit.start) {
                if matches!(key, "long" | "alias" | "visible_alias")
                    && (in_attr_named(&view.code_only, lit.start, &["arg", "clap", "structopt"])
                        || has_flag_marker(&view.code_only))
                {
                    return true;
                }
                // JS yargs `{ alias: "foo" }` or Go/generic struct `long: "foo"`.
                if key == "alias" && language == AnchorLanguage::JavaScript {
                    return true;
                }
            }
            if in_attr_named(&view.code_only, lit.start, &["arg", "clap", "structopt"])
                && matches!(
                    preceding_list_key(&view.code_only, lit.start),
                    Some("aliases" | "visible_aliases")
                )
            {
                return true;
            }
        }

        // Flag spec strings in `add_argument`, `click.option`, `typer.Option`, commander `.option`.
        if let Some(callee) = enclosing_call_name(&view.code_only, lit.start) {
            let short_c = callee.rsplit(['.', ':']).next().unwrap_or(callee);
            if matches!(
                short_c,
                "add_argument" | "option" | "requiredOption" | "Option" | "add_flag" | "has_flag"
            ) && flag_spec_contains_long(val, name)
            {
                return true;
            }
        }

        // Direct comparison / match arm: `arg == "--foo"`, `"--foo" =>`, `case "--foo":`, `eql(arg, "--foo")`.
        let is_dashed = val == dashed
            || (language == AnchorLanguage::Go && val == single_dashed)
            || val.starts_with(&format!("{dashed}="));
        if is_dashed && is_dispatch_comparison(&view.code_only, lit.start, lit.end) {
            return true;
        }
    }

    // Constant-bound `.long(FLAG_NAME)`.
    if find_bound_arg_call(
        &view.code_only,
        &["long", "flag", "Lookup"],
        str_bindings,
        |v| v == name || v == dashed,
    )
    .is_some()
    {
        return true;
    }

    // Rust clap derive bare `#[arg(long)]` on matching field `pub <snake>: ...`.
    if language == AnchorLanguage::Rust
        && rust_field_has_bare_arg_attr(&view.code_only, &snake, "long")
    {
        return true;
    }

    false
}

fn match_short_flag(view: &CodeView, ch: char, language: AnchorLanguage) -> bool {
    let ch_str = ch.to_string();
    let short_dashed = format!("-{ch}");

    for lit in &view.literals {
        let val = lit.value.as_str();
        // `.short('v')` or `.short_alias('v')` or `.short("v")`
        if val == ch_str {
            if let Some(callee) = immediate_callee(&view.code_only, lit.start) {
                let short_c = callee.rsplit(['.', ':']).next().unwrap_or(callee);
                if matches!(short_c, "short" | "short_alias") {
                    return true;
                }
                // Go pflag `*P("name", "s", ...)` (arg index 1) and `*VarP(&dst, "name", "s", ...)` (arg index 2).
                if is_go_flag_p_callee(callee)
                    && call_arg_index(&view.code_only, lit.start) == Some(1)
                {
                    return true;
                }
                if is_go_flag_var_p_callee(callee)
                    && call_arg_index(&view.code_only, lit.start) == Some(2)
                {
                    return true;
                }
                // Go stdlib single-char `flag.String("f", ...)` (arg index 0)
                // and `flag.StringVar(&dst, "f", ...)` (arg index 1).
                if is_go_flag_callee(callee)
                    && !is_go_flag_p_callee(callee)
                    && !is_go_flag_var_callee(callee)
                    && call_arg_index(&view.code_only, lit.start) == Some(0)
                {
                    return true;
                }
                if is_go_flag_var_callee(callee)
                    && !is_go_flag_var_p_callee(callee)
                    && call_arg_index(&view.code_only, lit.start) == Some(1)
                {
                    return true;
                }
                // JS yargs `.alias("v", "verbose")`
                if language == AnchorLanguage::JavaScript && short_c == "alias" {
                    return true;
                }
            }
            if let Some(key) = preceding_key(&view.code_only, lit.start) {
                if matches!(key, "short" | "short_alias")
                    && (in_attr_named(&view.code_only, lit.start, &["arg", "clap", "structopt"])
                        || has_flag_marker(&view.code_only))
                {
                    return true;
                }
                if key == "alias" && language == AnchorLanguage::JavaScript {
                    return true;
                }
            }
        }

        // Flag spec strings: `"-v"`, `"-v, --verbose"`, `"-v <val>"`
        if let Some(callee) = enclosing_call_name(&view.code_only, lit.start) {
            let short_c = callee.rsplit(['.', ':']).next().unwrap_or(callee);
            if matches!(
                short_c,
                "add_argument" | "option" | "requiredOption" | "Option" | "add_flag" | "has_flag"
            ) && flag_spec_contains_short(val, ch)
            {
                return true;
            }
        }

        // Direct comparison / match arm: `arg == "-v"`, `"-v" =>`.
        if val == short_dashed && is_dispatch_comparison(&view.code_only, lit.start, lit.end) {
            return true;
        }
    }

    // Rust clap derive bare `#[arg(short)]` on field starting with `ch`.
    language == AnchorLanguage::Rust
        && rust_any_field_starting_with_has_bare_arg(&view.code_only, ch, "short")
}

pub(super) fn match_positional(
    view: &CodeView,
    name: &str,
    language: AnchorLanguage,
    str_bindings: &BTreeMap<String, String>,
) -> bool {
    let lower = name.to_ascii_lowercase();
    let snake = lower.replace('-', "_");

    for lit in &view.literals {
        let val = lit.value.as_str();
        // `Arg::new("input")`, `value_name("INPUT")`, `add_argument("input")`, `click.argument("input")`,
        // `commander.argument("<input>")`, `yargs.positional("input", ...)`.
        if let Some(callee) = immediate_callee(&view.code_only, lit.start) {
            let short_c = callee.rsplit(['.', ':']).next().unwrap_or(callee);
            if (matches!(
                callee,
                "Arg::new" | "clap::Arg::new" | "clap::builder::Arg::new"
            ) || matches!(
                short_c,
                "value_name" | "positional" | "argument" | "add_argument" | "id"
            )) && !val.starts_with('-')
                && positional_token_matches(val, name)
            {
                return true;
            }
        }
        // `Use: "cmd <name>"` (Go cobra) or `.command("cmd <name>")` (commander).
        if let Some(key) = preceding_key(&view.code_only, lit.start) {
            if key == "Use" && usage_has_positional(val, name) {
                return true;
            }
            if matches!(key, "value_name" | "id")
                && in_attr_named(&view.code_only, lit.start, &["arg", "clap", "structopt"])
                && positional_token_matches(val, name)
            {
                return true;
            }
        }
        if let Some(callee) = immediate_callee(&view.code_only, lit.start) {
            let short_c = callee.rsplit(['.', ':']).next().unwrap_or(callee);
            if short_c == "command" && usage_has_positional(val, name) {
                return true;
            }
        }
    }

    if find_bound_arg_call(
        &view.code_only,
        &[
            "Arg::new",
            "clap::Arg::new",
            "clap::builder::Arg::new",
            "value_name",
            "argument",
            "positional",
            "add_argument",
        ],
        str_bindings,
        |v| !v.starts_with('-') && positional_token_matches(v, name),
    )
    .is_some()
    {
        return true;
    }

    // Rust clap derive positional field (no `long`/`short` on field).
    if language == AnchorLanguage::Rust
        && (view.code_only.contains("Parser")
            || view.code_only.contains("Args")
            || view.code_only.contains("#[arg")
            || view.code_only.contains("struct "))
        && has_rust_field_named(&view.code_only, &snake)
        && !field_has_flag_attr(&view.code_only, &snake)
    {
        return true;
    }

    // Python typer.Argument parameter `<snake>: ... = typer.Argument(...)`.
    if language == AnchorLanguage::Python
        && view.code_only.contains("Argument")
        && contains_bounded_ident(&view.code_only, &snake)
    {
        return true;
    }

    false
}

pub(super) fn match_env_binding(
    view: &CodeView,
    env_var: &str,
    language: AnchorLanguage,
    str_bindings: &BTreeMap<String, String>,
) -> bool {
    // JS/TS dot access: `process.env.FOO`, `Bun.env.FOO`.
    if language == AnchorLanguage::JavaScript {
        let dot_access = format!("process.env.{env_var}");
        let bun_access = format!("Bun.env.{env_var}");
        if contains_bounded_path(&view.code_only, &dot_access)
            || contains_bounded_path(&view.code_only, &bun_access)
        {
            return true;
        }
    }

    for lit in &view.literals {
        if lit.value != env_var {
            continue;
        }
        // Call contexts: `env::var("FOO")`, `os.Getenv("FOO")`, `os.getenv("FOO")`, etc.
        if let Some(callee) = enclosing_call_name(&view.code_only, lit.start) {
            let short_c = callee.rsplit(['.', ':']).next().unwrap_or(callee);
            if matches!(
                callee,
                "env::var"
                    | "std::env::var"
                    | "env::var_os"
                    | "std::env::var_os"
                    | "env!"
                    | "option_env!"
                    | "os.Getenv"
                    | "os.LookupEnv"
                    | "syscall.Getenv"
                    | "os.getenv"
                    | "os.environ.get"
                    | "environ.get"
                    | "Deno.env.get"
                    | "viper.BindEnv"
                    | "std.process.getEnvVarOwned"
            ) || matches!(
                short_c,
                "env"
                    | "getenv"
                    | "Getenv"
                    | "LookupEnv"
                    | "getEnv"
                    | "get_env"
                    | "env_var"
                    | "read_env"
                    | "lookup_env"
                    | "getEnvVarOwned"
                    | "var_os"
                    | "option_env"
                    | "BindEnv"
            ) {
                return true;
            }
            if short_c == "get" && (callee.contains("env") || callee.contains("environ")) {
                return true;
            }
        }
        // Bracket indexing: `os.environ["FOO"]`, `process.env["FOO"]`, `Bun.env["FOO"]`.
        if is_bracket_index_of(
            &view.code_only,
            lit.start,
            &["os.environ", "environ", "process.env", "Bun.env", "env"],
        ) {
            return true;
        }
        // Attribute / keyword: `#[arg(env = "FOO")]`, `.option(..., envvar="FOO")`.
        if let Some(key) = preceding_key(&view.code_only, lit.start)
            && matches!(key, "env" | "envvar")
        {
            return true;
        }
    }

    // Constant-bound env calls: `std::env::var(ENV_KEY)`.
    find_bound_arg_call(
        &view.code_only,
        &[
            "env::var",
            "std::env::var",
            "env::var_os",
            "std::env::var_os",
            "os.Getenv",
            "os.LookupEnv",
            "os.getenv",
            "os.environ.get",
            "environ.get",
            "Deno.env.get",
            "getEnv",
            "get_env",
            "getenv",
            "env",
            "viper.BindEnv",
        ],
        str_bindings,
        |v| v == env_var,
    )
    .is_some()
        || find_bound_bracket_index(
            &view.code_only,
            &["os.environ", "environ", "process.env", "Bun.env", "env"],
            str_bindings,
            env_var,
        )
        || find_bound_keyword_arg(&view.code_only, &["env", "envvar"], str_bindings, env_var)
}

pub(super) fn match_config_key(
    view: &CodeView,
    key_path: &[String],
    language: AnchorLanguage,
    str_bindings: &BTreeMap<String, String>,
) -> bool {
    let Some(leaf) = key_path.last() else {
        return false;
    };
    let dotted = key_path.join(".");

    // Multi-segment member access: `cfg.server.port` or `server.port`.
    if key_path.len() >= 2 && contains_bounded_path(&view.code_only, &dotted) {
        return true;
    }

    // Chained bracket indexing: `["server"]["port"]`.
    if key_path.len() >= 2 && has_chained_key_literals(&view.literals, &view.code_only, key_path) {
        return true;
    }

    for lit in &view.literals {
        let val = lit.value.as_str();
        // Dotted lookup in config call: `viper.GetString("server.port")`, `config.get("server.port")`.
        if (val == dotted || (key_path.len() == 1 && val == leaf.as_str()))
            && (is_config_lookup_call(&view.code_only, lit.start)
                || is_bracket_index_of(
                    &view.code_only,
                    lit.start,
                    &["config", "cfg", "settings", "conf", "data", "opts"],
                ))
        {
            return true;
        }
        // Quoted key in JSON/YAML/TOML/dict literal: `"port":`.
        if val == leaf.as_str() && is_quoted_object_key(&view.code_only, lit.end) {
            return true;
        }
        // Rust `#[serde(rename = "<leaf>")]` or `#[config(name = "<leaf>")]`.
        if language == AnchorLanguage::Rust
            && val == leaf.as_str()
            && in_attr_named(&view.code_only, lit.start, &["serde", "config"])
            && matches!(
                preceding_key(&view.code_only, lit.start),
                Some("rename" | "name")
            )
        {
            return true;
        }
        // Go struct tag: `` `json:"port"` `` / `` `toml:"port"` `` / `` `yaml:"port"` `` / `` `mapstructure:"port"` ``.
        if language == AnchorLanguage::Go && lit.quote == b'`' && go_struct_tag_has_key(val, leaf) {
            return true;
        }
        // `config_key = "server.port"` or `key = "server.port"`.
        if (val == dotted || val == leaf.as_str())
            && matches!(
                preceding_key(&view.code_only, lit.start),
                Some("config_key" | "key")
            )
        {
            return true;
        }
    }

    // Constant-bound config call.
    if find_bound_arg_call(
        &view.code_only,
        &[
            "viper.Get",
            "viper.GetString",
            "viper.GetInt",
            "viper.GetBool",
            "viper.SetDefault",
            "viper.BindPFlag",
            "config.get",
            "cfg.get",
            "settings.get",
            "get_config",
            "getConfig",
        ],
        str_bindings,
        |v| v == dotted || (key_path.len() == 1 && v == leaf.as_str()),
    )
    .is_some()
    {
        return true;
    }

    // Single-segment config field access: `config.port`, `cfg.port`, `settings.port`.
    if key_path.len() == 1 {
        for prefix in ["config", "cfg", "settings", "conf"] {
            if contains_bounded_path(&view.code_only, &format!("{prefix}.{leaf}")) {
                return true;
            }
        }
    }

    false
}

pub(super) fn match_exit_code(
    view: &CodeView,
    code: i32,
    language: AnchorLanguage,
    int_bindings: &BTreeMap<String, i64>,
) -> bool {
    let text = &view.code_only;

    // Rust named constants.
    if language == AnchorLanguage::Rust {
        if code == 0 && contains_bounded_path(text, "ExitCode::SUCCESS") {
            return true;
        }
        if code == 1 && contains_bounded_path(text, "ExitCode::FAILURE") {
            return true;
        }
    }

    // Call forms: `exit(42)`, `process::exit(42)`, `os.Exit(42)`, `sys.exit(42)`,
    // `process.exit(42)`, `ExitCode::from(42)`, `typer.Exit(42)`, `ctx.exit(42)`,
    // `raise SystemExit(42)`, `Deno.exit(42)`, `std.process.exit(42)`.
    let exit_callees = [
        "std::process::exit",
        "process::exit",
        "std.process.exit",
        "process.exit",
        "os.Exit",
        "syscall.Exit",
        "sys.exit",
        "os._exit",
        "SystemExit",
        "typer.Exit",
        "ctx.exit",
        "Deno.exit",
        "ExitCode::from",
        "exit",
        "Exit",
    ];
    for callee in exit_callees {
        if call_has_int_arg(text, callee, i64::from(code), int_bindings) {
            return true;
        }
    }

    // Assignment forms: `process.exitCode = 42`, `exit_code = 42`, `exitCode = 42`.
    for lhs in ["process.exitCode", "exit_code", "exitCode"] {
        if assign_has_int_value(text, lhs, i64::from(code), int_bindings) {
            return true;
        }
    }

    false
}

pub(super) fn match_output_schema(
    view: &CodeView,
    channel: OutputChannel,
    schema_id: &str,
    _language: AnchorLanguage,
) -> bool {
    let text = &view.code_only;
    if !contains_bounded_ident(text, schema_id) {
        return false;
    }
    let has_stdout = [
        "stdout",
        "Stdout",
        "println!",
        "print!",
        "fmt.Print",
        "fmt.Printf",
        "fmt.Println",
        "console.log",
        "click.echo",
        "typer.echo",
        "print(",
        "JsonStdout",
    ]
    .iter()
    .any(|tok| contains_channel_token(text, tok));

    let has_stderr = [
        "stderr",
        "Stderr",
        "eprintln!",
        "eprint!",
        "console.error",
        "console.warn",
    ]
    .iter()
    .any(|tok| contains_channel_token(text, tok))
        || (text.contains("echo") && text.contains("err") && text.contains("True"));

    let has_json = [
        "json",
        "JSON",
        "serde_json",
        "NewEncoder",
        "Marshal",
        "dumps",
        "stringify",
        "jsonify",
        "to_string",
        "to_writer",
        "JsonStdout",
    ]
    .iter()
    .any(|tok| contains_channel_token(text, tok));

    match channel {
        OutputChannel::Stdout => has_stdout,
        OutputChannel::Stderr => has_stderr,
        OutputChannel::JsonStdout => has_stdout && has_json,
    }
}

// ---------------------------------------------------------------------------
