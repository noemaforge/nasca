use super::*;

fn names(template: &PathTemplate) -> Vec<&str> {
    template.parameters.iter().map(String::as_str).collect()
}

#[test]
fn axum_colon_placeholders_normalize() {
    let template = normalize_path_template("/users/:id");
    assert_eq!(template.path, "/users/{id}");
    assert_eq!(names(&template), ["id"]);
    assert!(template.is_expressible());
    assert!(template.constraints.is_empty());

    let nested = normalize_path_template("/api/runs/:run_id/replay/:id");
    assert_eq!(nested.path, "/api/runs/{run_id}/replay/{id}");
    assert_eq!(names(&nested), ["run_id", "id"]);
}

#[test]
fn axum_brace_placeholders_stay() {
    let template = normalize_path_template("/v2/users/{id}");
    assert_eq!(template.path, "/v2/users/{id}");
    assert_eq!(names(&template), ["id"]);
    assert!(template.is_expressible());
}

#[test]
fn axum_wildcards_are_reported() {
    for raw in ["/files/*rest", "/files/{*rest}", "/files/*"] {
        let template = normalize_path_template(raw);
        assert!(!template.is_expressible(), "{raw}");
        assert_eq!(
            template.unsupported[0].reason, REASON_WILDCARD,
            "{raw}: {:?}",
            template.unsupported
        );
    }
}

#[test]
fn express_regex_parameter_normalizes_and_records_constraint() {
    let template = normalize_path_template(r"/users/:id(\d+)");
    assert_eq!(template.path, "/users/{id}");
    assert_eq!(names(&template), ["id"]);
    assert_eq!(template.constraint("id"), Some(r"\d+"));
    assert!(template.is_expressible());
}

#[test]
fn express_optional_parameter_is_reported() {
    let template = normalize_path_template("/users/:id?");
    assert!(!template.is_expressible());
    assert_eq!(template.unsupported[0].reason, REASON_OPTIONAL_PARAMETER);
    assert_eq!(template.unsupported[0].form, ":id?");
    assert_eq!(template.path, "/users/:id?");
    assert!(template.parameters.is_empty());
}

#[test]
fn express_wildcards_are_reported() {
    for raw in ["/files/*", "/files/*name"] {
        let template = normalize_path_template(raw);
        assert!(!template.is_expressible(), "{raw}");
        assert_eq!(template.unsupported[0].reason, REASON_WILDCARD);
    }
}

#[test]
fn aiohttp_regex_constraint_normalizes() {
    let template = normalize_path_template(r"/api/raw/{id:\d+}");
    assert_eq!(template.path, "/api/raw/{id}");
    assert_eq!(names(&template), ["id"]);
    assert_eq!(template.constraint("id"), Some(r"\d+"));

    // Nested quantifier braces are balanced, not mistaken for the end.
    let nested = normalize_path_template(r"/api/{code:[A-Z]{2}\d{3}}");
    assert_eq!(nested.path, "/api/{code}");
    assert_eq!(nested.constraint("code"), Some(r"[A-Z]{2}\d{3}"));
    assert!(nested.is_expressible());
}

#[test]
fn aiohttp_plain_braces_stay() {
    let template = normalize_path_template("/api/history/{entity_id}");
    assert_eq!(template.path, "/api/history/{entity_id}");
    assert_eq!(names(&template), ["entity_id"]);
}

#[test]
fn repeated_parameters_are_deduplicated() {
    let template = normalize_path_template("/a/{id}/b/:id");
    assert_eq!(template.path, "/a/{id}/b/{id}");
    assert_eq!(names(&template), ["id"]);
}

#[test]
fn mixed_segment_and_literal_text_is_preserved() {
    let template = normalize_path_template("/files/:name.:ext");
    assert_eq!(template.path, "/files/{name}.{ext}");
    assert_eq!(names(&template), ["name", "ext"]);

    let flask = normalize_path_template("/item/<int:item_id>");
    assert_eq!(flask.path, "/item/{item_id}");
    assert_eq!(flask.constraint("item_id"), Some("int"));
}

#[test]
fn trailing_slash_and_root_are_preserved() {
    assert_eq!(normalize_path_template("/").path, "/");
    assert_eq!(normalize_path_template("/api/runs/").path, "/api/runs/");
    let template = normalize_path_template("/api/runs/:id/");
    assert_eq!(template.path, "/api/runs/{id}/");
    assert_eq!(names(&template), ["id"]);
}

#[test]
fn unterminated_brace_is_reported() {
    let template = normalize_path_template("/api/{id");
    assert!(!template.is_expressible());
    assert_eq!(template.unsupported[0].reason, REASON_INVALID_PARAMETER);
}

#[test]
fn repeat_modifiers_are_reported() {
    for raw in ["/items/:id+", "/items/:id*"] {
        let template = normalize_path_template(raw);
        assert!(!template.is_expressible(), "{raw}");
        assert_eq!(template.unsupported[0].reason, REASON_MODIFIER, "{raw}");
        assert!(template.parameters.is_empty(), "{raw}");
    }
}

#[test]
fn regex_character_classes_do_not_terminate_parameters() {
    let braced = normalize_path_template(r"/api/{id:[^}]+}");
    assert_eq!(braced.path, "/api/{id}");
    assert_eq!(braced.constraint("id"), Some(r"[^}]+"));
    assert!(braced.is_expressible());

    let express = normalize_path_template(r"/api/:id([)])");
    assert_eq!(express.path, "/api/{id}");
    assert_eq!(express.constraint("id"), Some(r"[)]"));
    assert!(express.is_expressible());
}

#[test]
fn unterminated_angle_form_is_reported() {
    let template = normalize_path_template("/item/<int:id");
    assert!(!template.is_expressible());
    assert_eq!(template.unsupported[0].reason, REASON_INVALID_PARAMETER);
    assert_eq!(template.path, "/item/<int:id");
}

#[test]
fn literal_colons_after_word_characters_stay_literal() {
    let time = normalize_path_template("/time/12:30");
    assert_eq!(time.path, "/time/12:30");
    assert!(time.parameters.is_empty());
    assert!(time.is_expressible());

    let word = normalize_path_template("/a:b");
    assert_eq!(word.path, "/a:b");
    assert!(word.parameters.is_empty());

    // A custom method after a parameter is not a second parameter.
    for raw in [
        "/v1/{name}:cancel",
        "/v1/{name:[a-z]+}:cancel",
        "/v1/<name>:cancel",
    ] {
        let method = normalize_path_template(raw);
        assert_eq!(method.path, "/v1/{name}:cancel", "{raw}");
        assert_eq!(names(&method), ["name"], "{raw}");
    }

    let range = normalize_path_template("/range/:from->:to");
    assert_eq!(range.path, "/range/{from}->{to}");

    // Express mixed segments still normalize when the colon follows a
    // separator rather than a word character.
    let mixed = normalize_path_template("/file-:name.json");
    assert_eq!(mixed.path, "/file-{name}.json");
    assert_eq!(names(&mixed), ["name"]);
}

#[test]
fn modifiers_after_regex_groups_are_reported() {
    for raw in [
        r"/items/:id(\d+)?",
        r"/items/:id(\d+)+",
        r"/items/:id(\d+)*",
    ] {
        let template = normalize_path_template(raw);
        assert!(!template.is_expressible(), "{raw}");
        assert!(template.parameters.is_empty(), "{raw}");
        assert!(
            matches!(
                template.unsupported[0].reason,
                REASON_OPTIONAL_PARAMETER | REASON_MODIFIER
            ),
            "{raw}: {:?}",
            template.unsupported
        );
    }
}

#[test]
fn constraints_record_regex_versus_converter_kind() {
    let regex = normalize_path_template(r"/api/{id:\d+}");
    assert_eq!(regex.constraint_kind("id"), Some(ConstraintKind::Regex));

    let express = normalize_path_template(r"/api/:id(\d+)");
    assert_eq!(express.constraint_kind("id"), Some(ConstraintKind::Regex));

    let converter = normalize_path_template("/item/<int:id>");
    assert_eq!(converter.constraint("id"), Some("int"));
    assert_eq!(
        converter.constraint_kind("id"),
        Some(ConstraintKind::Converter)
    );
}

#[test]
fn leading_bracket_inside_character_class_is_literal() {
    let template = normalize_path_template(r"/api/{id:[]}]+}");
    assert_eq!(template.path, "/api/{id}");
    assert_eq!(template.constraint("id"), Some("[]}]+"));
    assert!(template.is_expressible());

    let express = normalize_path_template(r"/api/:id([]])");
    assert_eq!(express.path, "/api/{id}");
    assert_eq!(express.constraint("id"), Some("[]]"));
}

#[test]
fn unicode_parameter_names_scan_as_one_identifier() {
    let template = normalize_path_template("/users/:café");
    assert_eq!(template.path, "/users/{café}");
    assert_eq!(names(&template), ["café"]);
}

#[test]
fn plausible_regex_rejects_obvious_non_ecma_forms() {
    for valid in [r"\d+", r"[^}]+", r"[)]", r"^[A-Z]{2}\d{3}$", r"a(b|c)*"] {
        assert!(is_plausible_regex(valid), "{valid}");
    }
    for invalid in [
        "",
        ")",
        "(unclosed",
        "[unclosed",
        r"trailing\",
        "(?P<x>\\d+)",
    ] {
        assert!(!is_plausible_regex(invalid), "{invalid}");
    }
}
