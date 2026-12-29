use super::*;
pub(super) const FAMILIES: [(&str, Family); 33] = [
    ("cLike", Family::CLike),
    ("cpp", Family::Cpp),
    ("csharp", Family::Csharp),
    ("dlang", Family::Dlang),
    ("vlang", Family::Vlang),
    ("cNested", Family::CNested),
    ("swift", Family::Swift),
    ("cQuoted", Family::CQuoted),
    ("groovy", Family::Groovy),
    ("dart", Family::Dart),
    ("zig", Family::Zig),
    ("gleam", Family::Gleam),
    ("blood", Family::Blood),
    ("php", Family::Php),
    ("hash", Family::Hash),
    ("toml", Family::Toml),
    ("powershell", Family::Powershell),
    ("cmake", Family::Cmake),
    ("elixir", Family::Elixir),
    ("r", Family::R),
    ("perl", Family::Perl),
    ("markdown", Family::Markdown),
    ("ruby", Family::Ruby),
    ("erlang", Family::Erlang),
    ("haskell", Family::Haskell),
    ("lua", Family::Lua),
    ("sql", Family::Sql),
    ("lisp", Family::Lisp),
    ("elisp", Family::Elisp),
    ("ocaml", Family::Ocaml),
    ("fsharp", Family::Fsharp),
    ("markup", Family::Markup),
    ("fallback", Family::Fallback),
];
pub(super) fn parse_family(value: &Value) -> Family {
    let name = value.as_str().expect("family must be a string");
    FAMILIES
        .iter()
        .find(|(known, _)| *known == name)
        .unwrap_or_else(|| panic!("unknown family {name}"))
        .1
}
pub(super) fn family_name(family: Family) -> &'static str {
    FAMILIES
        .iter()
        .find(|(_, known)| *known == family)
        .expect("every family is listed")
        .0
}
pub(super) fn parse_lines(value: &Value) -> Vec<String> {
    parse_vec(value, "lines", |line| {
        line.as_str().expect("line must be a string").to_owned()
    })
}
pub(super) fn parse_parameters(value: &Value) -> Vec<(u64, u64)> {
    parse_vec(value, "parameters", |value| {
        let object = expect_object(value, "Parameter");
        let field = |name| expect_u64(get(object, name, "Parameter"), name);
        (field("key"), field("value"))
    })
}
pub(super) fn parse_segments(value: &Value) -> Vec<Segment<u64>> {
    parse_vec(value, "ProbeReplay path", |segment| {
        if segment.is_null() {
            Segment::Hole
        } else {
            Segment::Literal(expect_u64(segment, "ProbeReplay segment"))
        }
    })
}
pub(super) fn parse_key_token(value: &Value) -> param_key::Token {
    let context = "ParamKey token";
    if let Some(name) = value.as_str() {
        return match name {
            "scope" => param_key::Token::Scope,
            "closer" => param_key::Token::Closer,
            "comma" => param_key::Token::Comma,
            "stop" => param_key::Token::Stop,
            "symbol" => param_key::Token::Symbol,
            other => panic!("unknown ParamKey token {other}"),
        };
    }
    let object = expect_object(value, context);
    if let Some(text) = object.get("word") {
        param_key::Token::Word(expect_u64(text, context))
    } else if let Some(text) = object.get("literal") {
        param_key::Token::Literal {
            text: expect_u64(text, context),
            stem: parse_nullable_u64(get(object, "stem", context), context),
        }
    } else if let Some(names) = object.get("binder") {
        param_key::Token::Binder(parse_u64s(names))
    } else {
        param_key::Token::Opener(expect_u64(get(object, "opener", context), context))
    }
}
pub(super) fn parse_constraint_token(value: &Value) -> constraint::Token {
    use constraint::Token;
    let context = "Constraint token";
    match value.as_str() {
        Some("renamed") => Token::Renamed,
        Some("assign") => Token::Assign,
        Some("opener") => Token::Opener,
        Some("symbol") => Token::Symbol,
        Some(other) => panic!("unknown Constraint token {other}"),
        None => {
            let (kind, id) = expect_object(value, context).iter().next().expect(context);
            match kind.as_str() {
                "literal" => Token::Literal(expect_u64(id, context)),
                "number" => Token::Number(expect_u64(id, context)),
                "label" => Token::Label(expect_u64(id, context)),
                "member" => Token::Member(parse_vec(id, context, |id| expect_u64(id, context))),
                other => panic!("unknown Constraint token {other}"),
            }
        }
    }
}
pub(super) fn parse_key_shape(value: &Value) -> Shape {
    match value.as_str() {
        Some("argument") => Shape::Argument,
        Some("stem") => Shape::Stem,
        Some("record") => Shape::Record,
        _ => {
            if let Some(labelled_with) = value.get("labelledWith") {
                Shape::LabelledWith(
                    expect_u64(&labelled_with["label"], "ParamKey labelledWith.label"),
                    expect_u64(
                        &labelled_with["companion"],
                        "ParamKey labelledWith.companion",
                    ),
                )
            } else {
                Shape::Labelled(expect_u64(&value["labelled"], "ParamKey shape"))
            }
        }
    }
}
pub(super) fn parse_key_binding_rhs(value: &Value) -> param_key::BindingRhs {
    let context = "ParamKey binding rhs";
    let object = expect_object(value, context);
    if let Some(val) = object.get("lit") {
        param_key::BindingRhs::Lit(expect_u64(val, context))
    } else {
        param_key::BindingRhs::Alias(expect_u64(get(object, "alias", context), context))
    }
}
pub(super) fn parse_key_bindings(value: &Value) -> param_key::Bindings {
    parse_vec(value, "ParamKey bindings", |entry| {
        let context = "ParamKey binding";
        let object = expect_object(entry, context);
        (
            expect_u64(get(object, "key", context), context),
            parse_key_binding_rhs(get(object, "rhs", context)),
        )
    })
}
pub(super) fn parse_key_form(value: &Value) -> param_key::Form {
    let context = "ParamKey form";
    let object = expect_object(value, context);
    param_key::Form {
        opening: parse_vec(get(object, "opening", context), context, |pattern| {
            if pattern.as_str() == Some("anyWord") {
                Pattern::AnyWord
            } else {
                Pattern::Token(parse_key_token(pattern))
            }
        }),
        shape: parse_key_shape(get(object, "shape", context)),
        location: expect_u64(get(object, "location", context), context),
        annotates: expect_bool(get(object, "annotates", context), context),
    }
}
/// The form table that every `accesses` and `anchors` case uses.
pub(super) fn key_forms() -> &'static [param_key::Form] {
    static FORMS: std::sync::OnceLock<Vec<param_key::Form>> = std::sync::OnceLock::new();
    FORMS.get_or_init(|| {
        let vectors: Value = serde_json::from_str(PARAM_KEY_JSON).expect("ParamKey JSON");
        let accesses = expect_array(&vectors["functions"], "ParamKey functions")
            .iter()
            .find(|function| function["rust"] == "accesses")
            .expect("accesses");
        parse_vec(
            &accesses["cases"][0]["input"]["forms"],
            "ParamKey forms",
            parse_key_form,
        )
    })
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("Lexical", "family_of") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "familyOf input");
                ["stem", "extension"]
                    .map(|key| parse_opt_string(get(object, key, "familyOf input")))
            },
            |[stem, extension]| family_of(stem.as_deref(), extension.as_deref()),
            parse_family,
            |family| json!(family_name(*family)),
        ),
        ("Lexical", "scan_text") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "scanText input");
                (
                    parse_family(get(object, "family", "scanText input")),
                    parse_lines(get(object, "lines", "scanText input")),
                )
            },
            |(family, lines)| {
                scan_text(
                    family,
                    &lines.iter().map(String::as_str).collect::<Vec<_>>(),
                )
            },
            parse_lines,
            |lines| json!(lines),
        ),
        ("RouteAnchor", "anchor_matches") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "anchorMatches input");
                (
                    expect_bool(
                        get(object, "labelledOnly", "anchorMatches input"),
                        "anchorMatches.labelledOnly",
                    ),
                    expect_u64(
                        get(object, "method", "anchorMatches input"),
                        "anchorMatches.method",
                    ),
                    expect_u64(
                        get(object, "path", "anchorMatches input"),
                        "anchorMatches.path",
                    ),
                    parse_vec(
                        get(object, "tokens", "anchorMatches input"),
                        "anchorMatches.tokens",
                        parse_token,
                    ),
                )
            },
            |(labelled_only, method, path, tokens)| {
                anchor_matches(labelled_only, method, path, &tokens)
            },
            |value| expect_bool(value, "anchorMatches output"),
            |value| json!(value),
        ),
        ("RouteAnchor", "segment_anchor_matches") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "segmentAnchorMatches input");
                (
                    expect_u64(
                        get(object, "method", "segmentAnchorMatches input"),
                        "segmentAnchorMatches.method",
                    ),
                    parse_vec(
                        get(object, "segments", "segmentAnchorMatches input"),
                        "segmentAnchorMatches.segments",
                        |s| parse_opt_nat(s, "segmentAnchorMatches.segment"),
                    ),
                    parse_vec(
                        get(object, "tokens", "segmentAnchorMatches input"),
                        "segmentAnchorMatches.tokens",
                        parse_token,
                    ),
                )
            },
            |(method, segments, tokens)| segment_anchor_matches(method, &segments, &tokens),
            |value| expect_bool(value, "segmentAnchorMatches output"),
            |value| json!(value),
        ),
        ("RouteAnchor", "nextjs_export_matches") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "nextjsExportMatches input");
                (
                    expect_u64(
                        get(object, "method", "nextjsExportMatches input"),
                        "nextjsExportMatches.method",
                    ),
                    parse_vec(
                        get(object, "tokens", "nextjsExportMatches input"),
                        "nextjsExportMatches.tokens",
                        super::port_gate::parse_export_token,
                    ),
                )
            },
            |(method, tokens)| nextjs_export_matches(method, &tokens),
            |value| expect_bool(value, "nextjsExportMatches output"),
            |value| json!(value),
        ),
        ("RouteAnchor", "django_inline_matches") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "djangoInlineMatches input");
                (
                    expect_u64(
                        get(object, "method", "djangoInlineMatches input"),
                        "djangoInlineMatches.method",
                    ),
                    expect_u64(
                        get(object, "path", "djangoInlineMatches input"),
                        "djangoInlineMatches.path",
                    ),
                    parse_vec(
                        get(object, "tokens", "djangoInlineMatches input"),
                        "djangoInlineMatches.tokens",
                        parse_token,
                    ),
                )
            },
            |(method, path, tokens)| django_inline_matches(method, path, &tokens),
            |value| expect_bool(value, "djangoInlineMatches output"),
            |value| json!(value),
        ),
        ("ParamKey", "read_key") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "readKey input";
                let object = expect_object(value, context);
                (
                    parse_key_shape(get(object, "shape", context)),
                    parse_vec(get(object, "rest", context), context, parse_key_token),
                )
            },
            |(shape, rest)| param_key::read_key(shape, &rest),
            |value| parse_nullable_u64(value, "readKey output"),
            |value| json!(value),
        ),
        ("ParamKey", "accesses") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "accesses input";
                let object = expect_object(value, context);
                (
                    parse_vec(get(object, "forms", context), context, parse_key_form),
                    expect_u64(get(object, "location", context), context),
                    parse_vec(get(object, "tokens", context), context, parse_key_token),
                )
            },
            |(forms, location, tokens)| {
                param_key::accesses(&forms, location, &tokens)
                    .iter()
                    .map(|access| json!({"key": access.key, "bound": access.bound}))
                    .collect::<Value>()
            },
            Value::clone,
            Value::clone,
        ),
        ("ParamKey", "anchors") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "anchors input";
                let object = expect_object(value, context);
                (
                    expect_u64(get(object, "name", context), context),
                    expect_bool(get(object, "identifier", context), context),
                    parse_vec(get(object, "tokens", context), context, parse_key_token),
                )
            },
            |(name, identifier, tokens)| {
                [0, 1, 2]
                    .map(|location| {
                        param_key::anchors(key_forms(), location, name, identifier, &tokens)
                    })
                    .into_iter()
                    .collect::<Value>()
            },
            Value::clone,
            Value::clone,
        ),
        ("ParamKey", "resolve") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "resolve input";
                let object = expect_object(value, context);
                (
                    parse_key_bindings(get(object, "bindings", context)),
                    expect_u64(get(object, "ident", context), context),
                )
            },
            |(bindings, ident)| param_key::resolve(&bindings, ident),
            |value| parse_nullable_u64(value, "resolve output"),
            |value| json!(value),
        ),
        ("ParamKey", "read_key_with") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "readKeyWith input";
                let object = expect_object(value, context);
                (
                    parse_key_bindings(get(object, "bindings", context)),
                    parse_key_shape(get(object, "shape", context)),
                    parse_vec(get(object, "rest", context), context, parse_key_token),
                )
            },
            |(bindings, shape, rest)| param_key::read_key_with(&bindings, shape, &rest),
            |value| parse_nullable_u64(value, "readKeyWith output"),
            |value| json!(value),
        ),
        ("ParamKey", "key_anchors") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "keyAnchors input";
                let object = expect_object(value, context);
                (
                    expect_u64(get(object, "name", context), context),
                    expect_bool(get(object, "other", context), context),
                    parse_vec(get(object, "tokens", context), context, parse_key_token),
                )
            },
            |(name, other, tokens)| {
                [0, 1, 2]
                    .map(|location| {
                        param_key::key_anchors(key_forms(), location, name, other, &tokens)
                    })
                    .into_iter()
                    .collect::<Value>()
            },
            Value::clone,
            Value::clone,
        ),
        ("ParamKey", "key_anchors_with") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "keyAnchorsWith input";
                let object = expect_object(value, context);
                (
                    parse_key_bindings(get(object, "bindings", context)),
                    expect_u64(get(object, "name", context), context),
                    expect_bool(get(object, "other", context), context),
                    parse_vec(get(object, "tokens", context), context, parse_key_token),
                )
            },
            |(bindings, name, other, tokens)| {
                [0, 1, 2, 3]
                    .map(|location| {
                        param_key::key_anchors_with(
                            &bindings,
                            key_forms(),
                            location,
                            name,
                            other,
                            &tokens,
                        )
                    })
                    .into_iter()
                    .collect::<Value>()
            },
            Value::clone,
            Value::clone,
        ),

        // Constraint
        ("Constraint", "value_anchors" | "bound_anchors") => replay(
            model,
            rust_name,
            cases,
            |value| parse_vec(value, "Constraint span", parse_constraint_token),
            |tokens| {
                if rust_name == "value_anchors" {
                    use constraint::Value::{Number, Text};
                    [Text(1), Text(2), Number(1)]
                        .iter()
                        .map(|value| constraint::value_anchors(*value, &tokens))
                        .collect::<Value>()
                } else {
                    let meanings = |label| -> Option<&'static [u64]> {
                        match label {
                            1 => Some(&[0, 1]),
                            2 => Some(&[1]),
                            3 => Some(&[]),
                            _ => None,
                        }
                    };
                    [0, 1]
                        .iter()
                        .map(|keyword| constraint::bound_anchors(meanings, *keyword, 1, &tokens))
                        .collect::<Value>()
                }
            },
            Value::clone,
            Value::clone,
        ),
        ("Constraint", "kept_values" | "kept_bounds") => replay(
            model,
            rust_name,
            cases,
            |value| {
                parse_vec(value, "Constraint claims", |claim| {
                    (
                        expect_u64(&claim[0], "Constraint value"),
                        expect_bool(&claim[1], "Constraint verified"),
                    )
                })
            },
            |claims| {
                if rust_name == "kept_values" {
                    json!(constraint::kept_values(&claims))
                } else {
                    json!(constraint::kept_bounds(&claims))
                }
            },
            Value::clone,
            Value::clone,
        ),
        ("Constraint", "written") => replay(
            model,
            rust_name,
            cases,
            |value| {
                (
                    expect_bool(&value["nullable"], "Constraint nullable"),
                    parse_u64s(&value["values"]),
                )
            },
            |(nullable, values)| {
                let values: Vec<u64> = values.into_iter().collect();
                json!(constraint::written(nullable, &values))
            },
            Value::clone,
            Value::clone,
        ),

        // SchemaInline
        ("SchemaInline", "align" | "replaced") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let context = "align input";
                let object = expect_object(value, context);
                (
                    parse_inline_fields(get(object, "from", context)),
                    parse_inline_fields(get(object, "to", context)),
                    expect_u64(get(object, "fuel", context), context),
                    parse_vec(get(object, "schemas", context), context, parse_inline),
                )
            },
            |(from, to, fuel, schemas)| {
                let fuel = usize::try_from(fuel).expect("fuel");
                let answer = |a, b| {
                    let (aligned, replaced) = schema_inline::align(&from, &to, fuel, a, b);
                    if rust_name == "align" {
                        aligned.map_or(Value::Null, |(a, b)| {
                            json!([inline_json(&a), inline_json(&b)])
                        })
                    } else {
                        replaced.into_iter().map(|name| json!(name)).collect()
                    }
                };
                schemas
                    .iter()
                    .map(|a| schemas.iter().map(|b| answer(a, b)).collect::<Value>())
                    .collect::<Value>()
            },
            Value::clone,
            Value::clone,
        ),
        _ => return None,
    };
    Some(count)
}
