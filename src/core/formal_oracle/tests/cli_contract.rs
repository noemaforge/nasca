use super::*;
use crate::core::cli_contract::{
    CliContract, CliDelta, CliDeltaTarget, CliFingerprint, CliPortEvidence, CommandSpec,
    CommandView, ConfigFormat, ConfigKeySpec, ConfigKeyView, ConfigSchemaSpec, ConfigSchemaView,
    ExitCodeSpec, ExitCodeView, FlagSpec, FlagView, OutputChannel, OutputSchemaSpec, OutputView,
    PositionalSpec, PositionalView, ValueSource, ValueType, model_active_flags_conflict,
    model_canonical_flag, model_canonical_value_type, model_cli_evidence_gap,
    model_cli_fingerprint, model_cli_port_gate_pass, model_cli_uncovered, model_config_format_rank,
    model_diff_cli_fingerprints, model_has_conflict, model_nat_list_lt, model_output_channel_rank,
    model_precedence_rank, model_resolve_effective_value, model_scope_cli_fingerprint,
    model_sort_unique_formats, model_sort_unique_nat,
};

fn parse_value_type(value: &Value) -> ValueType {
    if let Some(s) = value.as_str() {
        return match s {
            "bool" => ValueType::Bool,
            "string" => ValueType::String,
            "int" => ValueType::Int,
            "float" => ValueType::Float,
            "path" => ValueType::Path,
            other => panic!("unknown ValueType {other:?}"),
        };
    }
    let arr = expect_array(value, "ValueType");
    assert_eq!(arr.len(), 2, "enumVal ValueType must have 2 elements");
    assert_eq!(
        expect_str(&arr[0], "ValueType tag"),
        "enumVal",
        "unexpected ValueType tag"
    );
    ValueType::EnumVal(parse_u64_list(&arr[1], "ValueType.enumVal"))
}

fn encode_value_type(value_type: &ValueType) -> Value {
    match value_type {
        ValueType::Bool => json!("bool"),
        ValueType::String => json!("string"),
        ValueType::Int => json!("int"),
        ValueType::Float => json!("float"),
        ValueType::Path => json!("path"),
        ValueType::EnumVal(values) => json!(["enumVal", values]),
    }
}

fn parse_value_source(value: &Value) -> ValueSource {
    match expect_str(value, "ValueSource") {
        "flag" => ValueSource::Flag,
        "env" => ValueSource::Env,
        "config" => ValueSource::Config,
        "defaultVal" => ValueSource::DefaultVal,
        other => panic!("unknown ValueSource {other:?}"),
    }
}

fn encode_value_source(source: ValueSource) -> Value {
    json!(match source {
        ValueSource::Flag => "flag",
        ValueSource::Env => "env",
        ValueSource::Config => "config",
        ValueSource::DefaultVal => "defaultVal",
    })
}

fn parse_config_format(value: &Value) -> ConfigFormat {
    match expect_str(value, "ConfigFormat") {
        "json" => ConfigFormat::Json,
        "toml" => ConfigFormat::Toml,
        "yaml" => ConfigFormat::Yaml,
        other => panic!("unknown ConfigFormat {other:?}"),
    }
}

fn encode_config_format(format: ConfigFormat) -> Value {
    json!(match format {
        ConfigFormat::Json => "json",
        ConfigFormat::Toml => "toml",
        ConfigFormat::Yaml => "yaml",
    })
}

fn parse_output_channel(value: &Value) -> OutputChannel {
    match expect_str(value, "OutputChannel") {
        "stdout" => OutputChannel::Stdout,
        "stderr" => OutputChannel::Stderr,
        "jsonStdout" => OutputChannel::JsonStdout,
        other => panic!("unknown OutputChannel {other:?}"),
    }
}

fn encode_output_channel(channel: OutputChannel) -> Value {
    json!(match channel {
        OutputChannel::Stdout => "stdout",
        OutputChannel::Stderr => "stderr",
        OutputChannel::JsonStdout => "jsonStdout",
    })
}

fn parse_opt_nat_vec(value: &Value, what: &str) -> Option<Vec<u64>> {
    if value.is_null() {
        None
    } else {
        Some(parse_u64_list(value, what))
    }
}

fn encode_opt_nat_vec(value: &Option<Vec<u64>>) -> Value {
    value.as_ref().map_or(Value::Null, |v| json!(v))
}

fn parse_flag_spec(value: &Value) -> FlagSpec {
    let obj = expect_object(value, "FlagSpec");
    FlagSpec {
        id: expect_u64(get(obj, "id", "FlagSpec"), "FlagSpec.id"),
        short_name: parse_opt_nat(get(obj, "shortName", "FlagSpec"), "FlagSpec.shortName"),
        long_name: parse_opt_nat(get(obj, "longName", "FlagSpec"), "FlagSpec.longName"),
        aliases: parse_u64_list(get(obj, "aliases", "FlagSpec"), "FlagSpec.aliases"),
        value_type: parse_value_type(get(obj, "valueType", "FlagSpec")),
        default_val: parse_opt_nat(get(obj, "defaultVal", "FlagSpec"), "FlagSpec.defaultVal"),
        repeatable: expect_bool(get(obj, "repeatable", "FlagSpec"), "FlagSpec.repeatable"),
        required: expect_bool(get(obj, "required", "FlagSpec"), "FlagSpec.required"),
        conflicts: parse_u64_list(get(obj, "conflicts", "FlagSpec"), "FlagSpec.conflicts"),
        env_var: parse_opt_nat(get(obj, "envVar", "FlagSpec"), "FlagSpec.envVar"),
        config_key: parse_opt_nat_vec(get(obj, "configKey", "FlagSpec"), "FlagSpec.configKey"),
        help_prose: expect_u64(get(obj, "helpProse", "FlagSpec"), "FlagSpec.helpProse"),
    }
}

fn parse_positional_spec(value: &Value) -> PositionalSpec {
    let obj = expect_object(value, "PositionalSpec");
    PositionalSpec {
        index: expect_u64(get(obj, "index", "PositionalSpec"), "PositionalSpec.index"),
        name: expect_u64(get(obj, "name", "PositionalSpec"), "PositionalSpec.name"),
        value_type: parse_value_type(get(obj, "valueType", "PositionalSpec")),
        required: expect_bool(
            get(obj, "required", "PositionalSpec"),
            "PositionalSpec.required",
        ),
        variadic: expect_bool(
            get(obj, "variadic", "PositionalSpec"),
            "PositionalSpec.variadic",
        ),
        default_val: parse_opt_nat(
            get(obj, "defaultVal", "PositionalSpec"),
            "PositionalSpec.defaultVal",
        ),
        help_prose: expect_u64(
            get(obj, "helpProse", "PositionalSpec"),
            "PositionalSpec.helpProse",
        ),
    }
}

fn parse_exit_code_spec(value: &Value) -> ExitCodeSpec {
    let obj = expect_object(value, "ExitCodeSpec");
    ExitCodeSpec {
        code: expect_u64(get(obj, "code", "ExitCodeSpec"), "ExitCodeSpec.code"),
        category: expect_u64(
            get(obj, "category", "ExitCodeSpec"),
            "ExitCodeSpec.category",
        ),
        meaning_prose: expect_u64(
            get(obj, "meaningProse", "ExitCodeSpec"),
            "ExitCodeSpec.meaningProse",
        ),
    }
}

fn parse_output_schema_spec(value: &Value) -> OutputSchemaSpec {
    let obj = expect_object(value, "OutputSchemaSpec");
    OutputSchemaSpec {
        channel: parse_output_channel(get(obj, "channel", "OutputSchemaSpec")),
        schema_id: expect_u64(
            get(obj, "schemaId", "OutputSchemaSpec"),
            "OutputSchemaSpec.schemaId",
        ),
        description_prose: expect_u64(
            get(obj, "descriptionProse", "OutputSchemaSpec"),
            "OutputSchemaSpec.descriptionProse",
        ),
    }
}

fn parse_config_key_spec(value: &Value) -> ConfigKeySpec {
    let obj = expect_object(value, "ConfigKeySpec");
    ConfigKeySpec {
        key_path: parse_u64_list(
            get(obj, "keyPath", "ConfigKeySpec"),
            "ConfigKeySpec.keyPath",
        ),
        value_type: parse_value_type(get(obj, "valueType", "ConfigKeySpec")),
        required: expect_bool(
            get(obj, "required", "ConfigKeySpec"),
            "ConfigKeySpec.required",
        ),
        default_val: parse_opt_nat(
            get(obj, "defaultVal", "ConfigKeySpec"),
            "ConfigKeySpec.defaultVal",
        ),
        description_prose: expect_u64(
            get(obj, "descriptionProse", "ConfigKeySpec"),
            "ConfigKeySpec.descriptionProse",
        ),
    }
}

fn parse_config_schema_spec(value: &Value) -> ConfigSchemaSpec {
    let obj = expect_object(value, "ConfigSchemaSpec");
    ConfigSchemaSpec {
        formats: parse_vec(
            get(obj, "formats", "ConfigSchemaSpec"),
            "ConfigSchemaSpec.formats",
            parse_config_format,
        ),
        keys: parse_vec(
            get(obj, "keys", "ConfigSchemaSpec"),
            "ConfigSchemaSpec.keys",
            parse_config_key_spec,
        ),
    }
}

fn parse_command_spec(value: &Value) -> CommandSpec {
    let obj = expect_object(value, "CommandSpec");
    CommandSpec {
        path: parse_u64_list(get(obj, "path", "CommandSpec"), "CommandSpec.path"),
        aliases: parse_u64_list(get(obj, "aliases", "CommandSpec"), "CommandSpec.aliases"),
        flags: parse_vec(
            get(obj, "flags", "CommandSpec"),
            "CommandSpec.flags",
            parse_flag_spec,
        ),
        positionals: parse_vec(
            get(obj, "positionals", "CommandSpec"),
            "CommandSpec.positionals",
            parse_positional_spec,
        ),
        exit_codes: parse_vec(
            get(obj, "exitCodes", "CommandSpec"),
            "CommandSpec.exitCodes",
            parse_exit_code_spec,
        ),
        outputs: parse_vec(
            get(obj, "outputs", "CommandSpec"),
            "CommandSpec.outputs",
            parse_output_schema_spec,
        ),
        help_prose: expect_u64(
            get(obj, "helpProse", "CommandSpec"),
            "CommandSpec.helpProse",
        ),
    }
}

fn parse_cli_contract(value: &Value) -> CliContract {
    let obj = expect_object(value, "CliContract");
    CliContract {
        name: expect_u64(get(obj, "name", "CliContract"), "CliContract.name"),
        commands: parse_vec(
            get(obj, "commands", "CliContract"),
            "CliContract.commands",
            parse_command_spec,
        ),
        config: parse_config_schema_spec(get(obj, "config", "CliContract")),
        about_prose: expect_u64(
            get(obj, "aboutProse", "CliContract"),
            "CliContract.aboutProse",
        ),
    }
}

fn parse_flag_view(value: &Value) -> FlagView {
    let obj = expect_object(value, "FlagView");
    FlagView {
        id: expect_u64(get(obj, "id", "FlagView"), "FlagView.id"),
        short_name: parse_opt_nat(get(obj, "shortName", "FlagView"), "FlagView.shortName"),
        long_name: parse_opt_nat(get(obj, "longName", "FlagView"), "FlagView.longName"),
        aliases: parse_u64_list(get(obj, "aliases", "FlagView"), "FlagView.aliases"),
        value_type: parse_value_type(get(obj, "valueType", "FlagView")),
        default_val: parse_opt_nat(get(obj, "defaultVal", "FlagView"), "FlagView.defaultVal"),
        repeatable: expect_bool(get(obj, "repeatable", "FlagView"), "FlagView.repeatable"),
        required: expect_bool(get(obj, "required", "FlagView"), "FlagView.required"),
        conflicts: parse_u64_list(get(obj, "conflicts", "FlagView"), "FlagView.conflicts"),
        env_var: parse_opt_nat(get(obj, "envVar", "FlagView"), "FlagView.envVar"),
        config_key: parse_opt_nat_vec(get(obj, "configKey", "FlagView"), "FlagView.configKey"),
    }
}

fn encode_flag_view(v: &FlagView) -> Value {
    json!({
        "id": v.id,
        "shortName": encode_opt_nat(v.short_name),
        "longName": encode_opt_nat(v.long_name),
        "aliases": v.aliases,
        "valueType": encode_value_type(&v.value_type),
        "defaultVal": encode_opt_nat(v.default_val),
        "repeatable": v.repeatable,
        "required": v.required,
        "conflicts": v.conflicts,
        "envVar": encode_opt_nat(v.env_var),
        "configKey": encode_opt_nat_vec(&v.config_key),
    })
}

fn parse_positional_view(value: &Value) -> PositionalView {
    let obj = expect_object(value, "PositionalView");
    PositionalView {
        index: expect_u64(get(obj, "index", "PositionalView"), "PositionalView.index"),
        name: expect_u64(get(obj, "name", "PositionalView"), "PositionalView.name"),
        value_type: parse_value_type(get(obj, "valueType", "PositionalView")),
        required: expect_bool(
            get(obj, "required", "PositionalView"),
            "PositionalView.required",
        ),
        variadic: expect_bool(
            get(obj, "variadic", "PositionalView"),
            "PositionalView.variadic",
        ),
        default_val: parse_opt_nat(
            get(obj, "defaultVal", "PositionalView"),
            "PositionalView.defaultVal",
        ),
    }
}

fn encode_positional_view(v: &PositionalView) -> Value {
    json!({
        "index": v.index,
        "name": v.name,
        "valueType": encode_value_type(&v.value_type),
        "required": v.required,
        "variadic": v.variadic,
        "defaultVal": encode_opt_nat(v.default_val),
    })
}

fn parse_exit_code_view(value: &Value) -> ExitCodeView {
    let obj = expect_object(value, "ExitCodeView");
    ExitCodeView {
        code: expect_u64(get(obj, "code", "ExitCodeView"), "ExitCodeView.code"),
        category: expect_u64(
            get(obj, "category", "ExitCodeView"),
            "ExitCodeView.category",
        ),
    }
}

fn encode_exit_code_view(v: &ExitCodeView) -> Value {
    json!({ "code": v.code, "category": v.category })
}

fn parse_output_view(value: &Value) -> OutputView {
    let obj = expect_object(value, "OutputView");
    OutputView {
        channel: parse_output_channel(get(obj, "channel", "OutputView")),
        schema_id: expect_u64(get(obj, "schemaId", "OutputView"), "OutputView.schemaId"),
    }
}

fn encode_output_view(v: &OutputView) -> Value {
    json!({
        "channel": encode_output_channel(v.channel),
        "schemaId": v.schema_id,
    })
}

fn parse_config_key_view(value: &Value) -> ConfigKeyView {
    let obj = expect_object(value, "ConfigKeyView");
    ConfigKeyView {
        key_path: parse_u64_list(
            get(obj, "keyPath", "ConfigKeyView"),
            "ConfigKeyView.keyPath",
        ),
        value_type: parse_value_type(get(obj, "valueType", "ConfigKeyView")),
        required: expect_bool(
            get(obj, "required", "ConfigKeyView"),
            "ConfigKeyView.required",
        ),
        default_val: parse_opt_nat(
            get(obj, "defaultVal", "ConfigKeyView"),
            "ConfigKeyView.defaultVal",
        ),
    }
}

fn encode_config_key_view(v: &ConfigKeyView) -> Value {
    json!({
        "keyPath": v.key_path,
        "valueType": encode_value_type(&v.value_type),
        "required": v.required,
        "defaultVal": encode_opt_nat(v.default_val),
    })
}

fn parse_config_schema_view(value: &Value) -> ConfigSchemaView {
    let obj = expect_object(value, "ConfigSchemaView");
    ConfigSchemaView {
        formats: parse_vec(
            get(obj, "formats", "ConfigSchemaView"),
            "ConfigSchemaView.formats",
            parse_config_format,
        ),
        keys: parse_vec(
            get(obj, "keys", "ConfigSchemaView"),
            "ConfigSchemaView.keys",
            parse_config_key_view,
        ),
    }
}

fn encode_config_schema_view(v: &ConfigSchemaView) -> Value {
    json!({
        "formats": v.formats.iter().copied().map(encode_config_format).collect::<Vec<_>>(),
        "keys": v.keys.iter().map(encode_config_key_view).collect::<Vec<_>>(),
    })
}

fn parse_command_view(value: &Value) -> CommandView {
    let obj = expect_object(value, "CommandView");
    CommandView {
        path: parse_u64_list(get(obj, "path", "CommandView"), "CommandView.path"),
        aliases: parse_u64_list(get(obj, "aliases", "CommandView"), "CommandView.aliases"),
        flags: parse_vec(
            get(obj, "flags", "CommandView"),
            "CommandView.flags",
            parse_flag_view,
        ),
        positionals: parse_vec(
            get(obj, "positionals", "CommandView"),
            "CommandView.positionals",
            parse_positional_view,
        ),
        exit_codes: parse_vec(
            get(obj, "exitCodes", "CommandView"),
            "CommandView.exitCodes",
            parse_exit_code_view,
        ),
        outputs: parse_vec(
            get(obj, "outputs", "CommandView"),
            "CommandView.outputs",
            parse_output_view,
        ),
    }
}

fn encode_command_view(v: &CommandView) -> Value {
    json!({
        "path": v.path,
        "aliases": v.aliases,
        "flags": v.flags.iter().map(encode_flag_view).collect::<Vec<_>>(),
        "positionals": v.positionals.iter().map(encode_positional_view).collect::<Vec<_>>(),
        "exitCodes": v.exit_codes.iter().map(encode_exit_code_view).collect::<Vec<_>>(),
        "outputs": v.outputs.iter().map(encode_output_view).collect::<Vec<_>>(),
    })
}

fn parse_cli_fingerprint(value: &Value) -> CliFingerprint {
    let obj = expect_object(value, "CliFingerprint");
    CliFingerprint {
        version: expect_u64(
            get(obj, "version", "CliFingerprint"),
            "CliFingerprint.version",
        ),
        name: expect_u64(get(obj, "name", "CliFingerprint"), "CliFingerprint.name"),
        commands: parse_vec(
            get(obj, "commands", "CliFingerprint"),
            "CliFingerprint.commands",
            parse_command_view,
        ),
        config: parse_config_schema_view(get(obj, "config", "CliFingerprint")),
    }
}

fn encode_cli_fingerprint(fp: &CliFingerprint) -> Value {
    json!({
        "version": fp.version,
        "name": fp.name,
        "commands": fp.commands.iter().map(encode_command_view).collect::<Vec<_>>(),
        "config": encode_config_schema_view(&fp.config),
    })
}

fn parse_cli_delta_target(value: &Value) -> CliDeltaTarget {
    if let Some(s) = value.as_str() {
        return match s {
            "configFormats" => CliDeltaTarget::ConfigFormats,
            other => panic!("unknown CliDeltaTarget {other:?}"),
        };
    }
    let arr = expect_array(value, "CliDeltaTarget");
    assert_eq!(arr.len(), 2, "CliDeltaTarget array must have 2 elements");
    match expect_str(&arr[0], "CliDeltaTarget tag") {
        "contractName" => CliDeltaTarget::ContractName(expect_u64(&arr[1], "contractName")),
        "command" => CliDeltaTarget::Command(parse_u64_list(&arr[1], "command")),
        "configKey" => CliDeltaTarget::ConfigKey(parse_u64_list(&arr[1], "configKey")),
        other => panic!("unknown CliDeltaTarget tag {other:?}"),
    }
}

fn encode_cli_delta_target(target: &CliDeltaTarget) -> Value {
    match target {
        CliDeltaTarget::ContractName(n) => json!(["contractName", n]),
        CliDeltaTarget::Command(path) => json!(["command", path]),
        CliDeltaTarget::ConfigFormats => json!("configFormats"),
        CliDeltaTarget::ConfigKey(path) => json!(["configKey", path]),
    }
}

fn parse_cli_delta(value: &Value) -> CliDelta {
    let obj = expect_object(value, "CliDelta");
    CliDelta {
        delta_class: parse_delta_class(get(obj, "deltaClass", "CliDelta")),
        target: parse_cli_delta_target(get(obj, "target", "CliDelta")),
    }
}

fn encode_cli_delta(delta: &CliDelta) -> Value {
    let class = match delta.delta_class {
        FingerprintDeltaClass::Added => "added",
        FingerprintDeltaClass::Missing => "missing",
        FingerprintDeltaClass::Changed => "changed",
    };
    json!({
        "deltaClass": class,
        "target": encode_cli_delta_target(&delta.target),
    })
}

fn parse_cli_port_evidence(value: &Value) -> CliPortEvidence {
    let obj = expect_object(value, "CliPortEvidence");
    CliPortEvidence {
        required: parse_u64_list(
            get(obj, "required", "CliPortEvidence"),
            "CliPortEvidence.required",
        ),
        covered: parse_u64_list(
            get(obj, "covered", "CliPortEvidence"),
            "CliPortEvidence.covered",
        ),
        stale: parse_u64_list(
            get(obj, "stale", "CliPortEvidence"),
            "CliPortEvidence.stale",
        ),
    }
}

fn parse_opt_scope(value: &Value) -> Option<Vec<Vec<u64>>> {
    if value.is_null() {
        None
    } else {
        Some(parse_vec(value, "scope", |p| {
            parse_u64_list(p, "scope path")
        }))
    }
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("CliContract", "model_precedence_rank") => replay(
            model,
            rust_name,
            cases,
            parse_value_source,
            model_precedence_rank,
            |v| expect_u64(v, "precedenceRank output"),
            |v| json!(v),
        ),
        ("CliContract", "model_resolve_effective_value") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "resolveEffectiveValue input");
                (
                    parse_opt_nat(get(obj, "flagVal", "resolveEffectiveValue"), "flagVal"),
                    parse_opt_nat(get(obj, "envVal", "resolveEffectiveValue"), "envVal"),
                    parse_opt_nat(get(obj, "configVal", "resolveEffectiveValue"), "configVal"),
                    parse_opt_nat(
                        get(obj, "defaultVal", "resolveEffectiveValue"),
                        "defaultVal",
                    ),
                )
            },
            |(f, e, c, d)| model_resolve_effective_value(f, e, c, d),
            |v| {
                if v.is_null() {
                    None
                } else {
                    let arr = expect_array(v, "resolveEffectiveValue output");
                    assert_eq!(arr.len(), 2);
                    Some((
                        parse_value_source(&arr[0]),
                        expect_u64(&arr[1], "resolveEffectiveValue value"),
                    ))
                }
            },
            |out| match out {
                None => Value::Null,
                Some((src, val)) => json!([encode_value_source(*src), val]),
            },
        ),
        ("CliContract", "model_config_format_rank") => replay(
            model,
            rust_name,
            cases,
            parse_config_format,
            model_config_format_rank,
            |v| expect_u64(v, "configFormatRank output"),
            |v| json!(v),
        ),
        ("CliContract", "model_output_channel_rank") => replay(
            model,
            rust_name,
            cases,
            parse_output_channel,
            model_output_channel_rank,
            |v| expect_u64(v, "outputChannelRank output"),
            |v| json!(v),
        ),
        ("CliContract", "model_has_conflict") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "hasConflict input");
                (
                    parse_vec(get(obj, "flags", "hasConflict"), "flags", parse_flag_spec),
                    expect_u64(get(obj, "a", "hasConflict"), "a"),
                    expect_u64(get(obj, "b", "hasConflict"), "b"),
                )
            },
            |(flags, a, b)| model_has_conflict(&flags, a, b),
            |v| expect_bool(v, "hasConflict output"),
            |v| json!(v),
        ),
        ("CliContract", "model_active_flags_conflict") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "activeFlagsConflict input");
                (
                    parse_vec(
                        get(obj, "flags", "activeFlagsConflict"),
                        "flags",
                        parse_flag_spec,
                    ),
                    parse_u64_list(get(obj, "active", "activeFlagsConflict"), "active"),
                )
            },
            |(flags, active)| model_active_flags_conflict(&flags, &active),
            |v| expect_bool(v, "activeFlagsConflict output"),
            |v| json!(v),
        ),
        ("CliContract", "model_sort_unique_nat") => replay(
            model,
            rust_name,
            cases,
            |v| parse_u64_list(v, "sortUniqueNat input"),
            |xs| model_sort_unique_nat(&xs),
            |v| parse_u64_list(v, "sortUniqueNat output"),
            |v| json!(v),
        ),
        ("CliContract", "model_sort_unique_formats") => replay(
            model,
            rust_name,
            cases,
            |v| parse_vec(v, "sortUniqueFormats input", parse_config_format),
            |xs| model_sort_unique_formats(&xs),
            |v| parse_vec(v, "sortUniqueFormats output", parse_config_format),
            |xs| {
                json!(
                    xs.iter()
                        .copied()
                        .map(encode_config_format)
                        .collect::<Vec<_>>()
                )
            },
        ),
        ("CliContract", "model_nat_list_lt") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "natListLt input");
                (
                    parse_u64_list(get(obj, "a", "natListLt"), "a"),
                    parse_u64_list(get(obj, "b", "natListLt"), "b"),
                )
            },
            |(a, b)| model_nat_list_lt(&a, &b),
            |v| expect_bool(v, "natListLt output"),
            |v| json!(v),
        ),
        ("CliFingerprint", "model_canonical_value_type") => replay(
            model,
            rust_name,
            cases,
            parse_value_type,
            |vt| model_canonical_value_type(&vt),
            parse_value_type,
            encode_value_type,
        ),
        ("CliFingerprint", "model_canonical_flag") => replay(
            model,
            rust_name,
            cases,
            parse_flag_spec,
            |flag| model_canonical_flag(&flag),
            parse_flag_view,
            encode_flag_view,
        ),
        ("CliFingerprint", "model_cli_fingerprint") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "cliFingerprint input");
                (
                    expect_u64(get(obj, "version", "cliFingerprint"), "version"),
                    parse_cli_contract(get(obj, "contract", "cliFingerprint")),
                )
            },
            |(version, contract)| model_cli_fingerprint(version, &contract),
            parse_cli_fingerprint,
            encode_cli_fingerprint,
        ),
        ("CliFingerprint", "model_diff_cli_fingerprints") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "diffCliFingerprints input");
                (
                    parse_cli_fingerprint(get(obj, "from", "diffCliFingerprints")),
                    parse_cli_fingerprint(get(obj, "to", "diffCliFingerprints")),
                )
            },
            |(from, to)| model_diff_cli_fingerprints(&from, &to),
            |v| parse_vec(v, "CliDelta list", parse_cli_delta),
            |deltas| json!(deltas.iter().map(encode_cli_delta).collect::<Vec<_>>()),
        ),
        ("CliPortGate", "model_scope_cli_fingerprint") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "scopeCliFingerprint input");
                (
                    parse_opt_scope(get(obj, "scope", "scopeCliFingerprint")),
                    parse_cli_fingerprint(get(obj, "fp", "scopeCliFingerprint")),
                )
            },
            |(scope, fp)| model_scope_cli_fingerprint(scope.as_deref(), &fp),
            parse_cli_fingerprint,
            encode_cli_fingerprint,
        ),
        ("CliPortGate", "model_cli_uncovered") => replay(
            model,
            rust_name,
            cases,
            parse_cli_port_evidence,
            |ev| model_cli_uncovered(&ev),
            |v| parse_u64_list(v, "cliUncovered output"),
            |v| json!(v),
        ),
        ("CliPortGate", "model_cli_evidence_gap") => replay(
            model,
            rust_name,
            cases,
            |v| (!v.is_null()).then(|| parse_cli_port_evidence(v)),
            |ev| model_cli_evidence_gap(ev.as_ref()),
            |v| expect_bool(v, "cliEvidenceGap output"),
            |v| json!(v),
        ),
        ("CliPortGate", "model_cli_port_gate_pass") => replay(
            model,
            rust_name,
            cases,
            |v| {
                let obj = expect_object(v, "cliPortGatePass input");
                let ev_val = get(obj, "evidence", "cliPortGatePass");
                (
                    port_gate::parse_port_flags(get(obj, "flags", "cliPortGatePass")),
                    parse_opt_scope(get(obj, "scope", "cliPortGatePass")),
                    parse_cli_fingerprint(get(obj, "from", "cliPortGatePass")),
                    parse_cli_fingerprint(get(obj, "to", "cliPortGatePass")),
                    (!ev_val.is_null()).then(|| parse_cli_port_evidence(ev_val)),
                )
            },
            |(flags, scope, from, to, ev)| {
                model_cli_port_gate_pass(flags, scope.as_deref(), &from, &to, ev.as_ref())
            },
            port_gate::parse_gate_decision,
            port_gate::encode_gate_decision,
        ),
        _ => return None,
    };
    Some(count)
}
