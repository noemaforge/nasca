//! Shared normalization of framework path-template spellings into OpenAPI
//! path templates.
//!
//! Every adapter discovers routes in its framework's own spelling: axum 0.7
//! and Express write `:id`, axum 0.8 and aiohttp/Home Assistant write `{id}`,
//! aiohttp adds regex constraints (`{id:\d+}`), and all of them have
//! catch-all/wildcard forms. Only some of those can be expressed faithfully as
//! an OpenAPI path template (`/users/{id}`); the rest (wildcards, optional
//! Express segments) are reported instead of being invented into a path.
//!
//! [`normalize_path_template`] returns the normalized template, the parameter
//! names it declares, any regex/converter constraints it recorded, and the
//! forms OpenAPI cannot express with a stable reason each: wildcards
//! (`*rest`, `{*rest}`, Go 1.22 `{path...}`), Express optional/modifier forms,
//! and Go 1.22's `{$}` end-of-path marker (reported as an invalid parameter
//! because OpenAPI has no equivalent). It is pure string
//! processing (no I/O), so it lives in the core and is shared by the adapters
//! (`crate::adapters::path_template`), the citation reader, and App.

use std::collections::BTreeMap;
use std::fmt;

/// Stable reason: a catch-all/wildcard segment (`*`, `*rest`, `{*rest}`).
pub const REASON_WILDCARD: &str = "wildcard";
/// Stable reason: an optional Express parameter (`:id?`).
pub const REASON_OPTIONAL_PARAMETER: &str = "optional_parameter";
/// Stable reason: a repeat/modifier form (`:id+`, `:id*`).
pub const REASON_MODIFIER: &str = "modifier";
/// Stable reason: a parameter spelling with no usable name or an
/// unterminated form.
pub const REASON_INVALID_PARAMETER: &str = "invalid_parameter";

/// What kind of constraint a path parameter carried in the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstraintKind {
    /// A regular expression (`{id:\d+}`, `:id(\d+)`): may become
    /// `schema.pattern` when it is plausible ECMA-262.
    Regex,
    /// A framework converter name (`<int:id>`, `{id:int}`): metadata only, never a regex
    /// pattern.
    Converter,
}

/// One path form OpenAPI cannot express faithfully, with a stable reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathTemplateIssue {
    /// The raw spelling that could not be expressed (for example `*rest` or
    /// `:id?`).
    pub form: String,
    /// Stable machine-readable reason ([`REASON_WILDCARD`],
    /// [`REASON_OPTIONAL_PARAMETER`], [`REASON_MODIFIER`], or
    /// [`REASON_INVALID_PARAMETER`]).
    pub reason: &'static str,
}

impl fmt::Display for PathTemplateIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.form, self.reason)
    }
}

/// Normalized OpenAPI path template plus the metadata derived while
/// normalizing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PathTemplate {
    /// The normalized template. When a form is unsupported its raw spelling is
    /// kept verbatim (the caller excludes or flags the route instead of
    /// pretending it normalized).
    pub path: String,
    /// Parameter names in first-appearance order (deduplicated).
    pub parameters: Vec<String>,
    /// Regex/converter constraints recorded per parameter name, for example
    /// `id -> \d+` for aiohttp `{id:\d+}` or Express `:id(\d+)`.
    pub constraints: BTreeMap<String, String>,
    /// What kind each recorded constraint is (regex vs converter name).
    /// Absent entries mean the constraint came from a source form with no
    /// recorded kind (treated as a converter by consumers that need a regex).
    pub constraint_kinds: BTreeMap<String, ConstraintKind>,
    /// Forms OpenAPI cannot express faithfully.
    pub unsupported: Vec<PathTemplateIssue>,
}

impl PathTemplate {
    /// Whether every form in the path normalized to an OpenAPI-expressible
    /// template.
    #[must_use]
    pub fn is_expressible(&self) -> bool {
        self.unsupported.is_empty()
    }

    /// The recorded constraint for `name`, when the source constrained it.
    #[must_use]
    pub fn constraint(&self, name: &str) -> Option<&str> {
        self.constraints.get(name).map(String::as_str)
    }

    /// What kind the recorded constraint for `name` is, when known.
    #[must_use]
    pub fn constraint_kind(&self, name: &str) -> Option<ConstraintKind> {
        self.constraint_kinds.get(name).copied()
    }

    /// Whether `name` is declared by this template.
    #[must_use]
    pub fn declares(&self, name: &str) -> bool {
        self.parameters.iter().any(|parameter| parameter == name)
    }
}

/// Normalize one framework path spelling.
///
/// Supported forms:
///
/// | Spelling | Adapter | Normalized |
/// | --- | --- | --- |
/// | `:id` | axum 0.7, Express | `{id}` |
/// | `{id}` | axum 0.8, aiohttp/HA | `{id}` |
/// | `{id:\d+}` | aiohttp/HA | `{id}` with constraint `\d+` |
/// | `:id(\d+)` | Express | `{id}` with constraint `\d+` |
/// | `<id>` / `<int:id>` | Flask-style fallback | `{id}` (+ converter) |
///
/// Reported instead of normalized (kept verbatim in [`PathTemplate::path`]):
/// `*`, `*rest`, `{*rest}` and Go 1.22 `{path...}` ([`REASON_WILDCARD`]),
/// `:id?` and a modifier after a regex group ([`REASON_OPTIONAL_PARAMETER`]),
/// `:id+`/`:id*` ([`REASON_MODIFIER`]), and Go 1.22 `{$}` (an end-of-path
/// marker with no OpenAPI spelling, [`REASON_INVALID_PARAMETER`]).
///
/// # Constraint kinds
///
/// `{id:\d+}` and `:id(\d+)` record a [`ConstraintKind::Regex`];
/// `<int:id>` and `{id:int}` record a [`ConstraintKind::Converter`]. Consumers that turn a
/// constraint into a JSON Schema `pattern` must only use regex constraints
/// (and should check [`is_plausible_regex`] first).
///
/// # Known limits
///
/// The regex scanners understand escapes, nested groups, nested braces, and
/// character classes (including a leading `]` literal), but this is not a full
/// ECMA-262 parser: a Python-only construct such as `(?P<name>...)` is
/// rejected by [`is_plausible_regex`], while subtler non-JavaScript regex may
/// pass it. Parameter names scan Unicode letters/digits (`:café`), but only
/// `:name` after a non-word character is treated as a parameter, so a literal
/// colon after a letter or digit (`/time/12:30`) stays literal, and so does one
/// directly after a parameter in braces (`/v1/{name}:cancel`).
#[must_use]
pub fn normalize_path_template(raw: &str) -> PathTemplate {
    let mut template = PathTemplate {
        path: String::with_capacity(raw.len()),
        ..PathTemplate::default()
    };
    let mut i = 0usize;
    let mut after_parameter = None;
    while i < raw.len() {
        let rest = &raw[i..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        match ch {
            '{' => {
                if let Some((end, name, constraint)) = parse_braced(raw, i) {
                    let form = &raw[i..=end];
                    if name == "$" {
                        template.unsupported.push(PathTemplateIssue {
                            form: form.to_owned(),
                            reason: REASON_INVALID_PARAMETER,
                        });
                        template.path.push_str(form);
                    } else if name.starts_with('*') || name.ends_with("...") {
                        template.unsupported.push(PathTemplateIssue {
                            form: form.to_owned(),
                            reason: REASON_WILDCARD,
                        });
                        template.path.push_str(form);
                    } else if !is_parameter_name(&name) {
                        template.unsupported.push(PathTemplateIssue {
                            form: form.to_owned(),
                            reason: REASON_INVALID_PARAMETER,
                        });
                        template.path.push_str(form);
                    } else {
                        template.path.push('{');
                        template.path.push_str(&name);
                        template.path.push('}');
                        template.push_parameter(&name);
                        if let Some(constraint) = constraint
                            && !constraint.is_empty()
                        {
                            let kind = if is_converter_name(&constraint) {
                                ConstraintKind::Converter
                            } else {
                                ConstraintKind::Regex
                            };
                            template
                                .constraint_kinds
                                .entry(name.clone())
                                .or_insert(kind);
                            template.constraints.entry(name).or_insert(constraint);
                        }
                    }
                    i = end + 1;
                    after_parameter = Some(i);
                } else {
                    template.unsupported.push(PathTemplateIssue {
                        form: rest.to_owned(),
                        reason: REASON_INVALID_PARAMETER,
                    });
                    template.path.push_str(rest);
                    break;
                }
            }
            // Directly after a parameter it is literal, as in `/v1/{name}:cancel`.
            ':' if after_parameter != Some(i) && colon_starts_parameter(raw, i) => {
                let name_start = i + 1;
                let end = scan_parameter_name(raw, name_start);
                if end == name_start {
                    template.path.push(':');
                    i += 1;
                    continue;
                }
                let name = &raw[name_start..end];
                let mut constraint = None;
                let mut issue = None;
                let mut token_end = end;
                match raw.as_bytes().get(end) {
                    Some(b'?') => {
                        issue = Some(REASON_OPTIONAL_PARAMETER);
                        token_end = end + 1;
                    }
                    Some(b'+' | b'*') => {
                        issue = Some(REASON_MODIFIER);
                        token_end = end + 1;
                    }
                    Some(b'(') => match matching_paren(raw, end) {
                        Some(close) => {
                            constraint = Some(raw[end + 1..close].to_owned());
                            token_end = close + 1;
                            // A modifier after the regex group (`:id(\d+)?`,
                            // `:id(\d+)+`) is still unexpressible.
                            match raw.as_bytes().get(token_end) {
                                Some(b'?') => {
                                    issue = Some(REASON_OPTIONAL_PARAMETER);
                                    token_end += 1;
                                }
                                Some(b'+' | b'*') => {
                                    issue = Some(REASON_MODIFIER);
                                    token_end += 1;
                                }
                                _ => {}
                            }
                        }
                        None => {
                            issue = Some(REASON_INVALID_PARAMETER);
                            token_end = raw.len();
                        }
                    },
                    _ => {}
                }
                let form = &raw[i..token_end];
                if let Some(reason) = issue {
                    template.unsupported.push(PathTemplateIssue {
                        form: form.to_owned(),
                        reason,
                    });
                    template.path.push_str(form);
                } else {
                    template.path.push('{');
                    template.path.push_str(name);
                    template.path.push('}');
                    template.push_parameter(name);
                    if let Some(constraint) = constraint
                        && !constraint.is_empty()
                    {
                        template
                            .constraint_kinds
                            .entry(name.to_owned())
                            .or_insert(ConstraintKind::Regex);
                        template
                            .constraints
                            .entry(name.to_owned())
                            .or_insert(constraint);
                    }
                }
                i = token_end;
            }
            '*' => {
                let end = scan_parameter_name(raw, i + 1);
                let form = &raw[i..end];
                template.unsupported.push(PathTemplateIssue {
                    form: form.to_owned(),
                    reason: REASON_WILDCARD,
                });
                template.path.push_str(form);
                i = end;
            }
            '<' => match raw[i..].find('>').map(|offset| i + offset) {
                Some(close) => {
                    let inner = &raw[i + 1..close];
                    let (converter, name) = match inner.split_once(':') {
                        Some((converter, name)) => (Some(converter), name),
                        None => (None, inner),
                    };
                    let form = &raw[i..=close];
                    if is_parameter_name(name) {
                        template.path.push('{');
                        template.path.push_str(name);
                        template.path.push('}');
                        template.push_parameter(name);
                        if let Some(converter) = converter
                            && !converter.is_empty()
                        {
                            template
                                .constraint_kinds
                                .entry(name.to_owned())
                                .or_insert(ConstraintKind::Converter);
                            template
                                .constraints
                                .entry(name.to_owned())
                                .or_insert(converter.to_owned());
                        }
                    } else {
                        template.unsupported.push(PathTemplateIssue {
                            form: form.to_owned(),
                            reason: REASON_INVALID_PARAMETER,
                        });
                        template.path.push_str(form);
                    }
                    i = close + 1;
                    after_parameter = Some(i);
                }
                None => {
                    template.unsupported.push(PathTemplateIssue {
                        form: raw[i..].to_owned(),
                        reason: REASON_INVALID_PARAMETER,
                    });
                    template.path.push_str(&raw[i..]);
                    break;
                }
            },
            other => {
                template.path.push(other);
                i += other.len_utf8();
            }
        }
    }
    template
}

/// Whether the constraint of `{name:constraint}` is a converter name, as in
/// Starlette's `{file:path}` and `{id:int}`. As a regular expression a bare
/// word would accept only itself, so nobody writes one.
fn is_converter_name(constraint: &str) -> bool {
    constraint.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
        && constraint
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

impl PathTemplate {
    fn push_parameter(&mut self, name: &str) {
        if !self.declares(name) {
            self.parameters.push(name.to_owned());
        }
    }
}

/// Whether the `:` at `index` starts a framework path parameter rather than a
/// literal colon (`/time/12:30`). A parameter needs a non-word character (or
/// the path/segment start) before it; Express mixed segments such as
/// `/file-:name.json` still qualify, while `12:30` and `a:b` stay literal.
fn colon_starts_parameter(raw: &str, index: usize) -> bool {
    match raw[..index].chars().next_back() {
        None => true,
        Some(previous) => !previous.is_ascii_alphanumeric(),
    }
}

/// Parse a `{...}` parameter starting at `start` (the `{` byte), returning the
/// closing-brace offset, the name (before the first top-level `:`), and the
/// optional constraint (after it). Nested braces in a regex constraint
/// (`{id:\d{2}}`) and backslash escapes are balanced, and braces inside a
/// regex character class (`{id:[^}]+}`) do not close the parameter.
fn parse_braced(raw: &str, start: usize) -> Option<(usize, String, Option<String>)> {
    let bytes = raw.as_bytes();
    let mut depth = 0usize;
    let mut in_class = false;
    let mut class_chars = 0usize;
    let mut name_end: Option<usize> = None;
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
                if in_class {
                    class_chars += 1;
                }
                continue;
            }
            b'[' if name_end.is_some() && !in_class => {
                in_class = true;
                class_chars = 0;
            }
            b']' if in_class => {
                // A `]` directly after `[` or `[^` is a literal member of the
                // class (`[]]`, `[^]]`), not the closing bracket.
                if class_chars == 0 {
                    class_chars += 1;
                } else {
                    in_class = false;
                }
            }
            b'^' if in_class && class_chars == 0 => {}
            _ if in_class => class_chars += 1,
            b':' if name_end.is_none() && depth == 0 => name_end = Some(i),
            b'{' => depth += 1,
            b'}' => {
                if depth == 0 {
                    let end = name_end.unwrap_or(i);
                    let name = raw[start + 1..end].to_owned();
                    let constraint = name_end.map(|colon| raw[colon + 1..i].to_owned());
                    return Some((i, name, constraint));
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Offset of the `)` matching the `(` at `open`, honoring escapes, nested
/// parentheses, and regex character classes (Express regex parameters can nest
/// groups and contain `)` inside `[...]`).
fn matching_paren(raw: &str, open: usize) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut depth = 0usize;
    let mut in_class = false;
    let mut class_chars = 0usize;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 2;
                if in_class {
                    class_chars += 1;
                }
                continue;
            }
            b'[' if !in_class => {
                in_class = true;
                class_chars = 0;
            }
            b']' if in_class => {
                if class_chars == 0 {
                    class_chars += 1;
                } else {
                    in_class = false;
                }
            }
            b'^' if in_class && class_chars == 0 => {}
            _ if in_class => class_chars += 1,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Whether `name` can be used verbatim as an OpenAPI path-parameter name: it
/// is non-empty and contains no template syntax, slash, whitespace, or control
/// character.
fn is_parameter_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|ch| {
            !matches!(ch, '{' | '}' | ':' | '*' | '?' | '/')
                && !ch.is_whitespace()
                && !ch.is_control()
        })
}

/// End offset of a `:name` / `*name` parameter identifier starting at `start`.
/// Framework parameter names are identifier-like and may contain Unicode
/// letters/digits (`:café` scans as one name).
fn scan_parameter_name(raw: &str, start: usize) -> usize {
    let mut end = start;
    for (offset, ch) in raw[start..].char_indices() {
        if ch.is_alphanumeric() || ch == '_' {
            end = start + offset + ch.len_utf8();
        } else {
            break;
        }
    }
    end
}

/// Cheap structural check that a recorded constraint can be used as an
/// ECMA-262 `pattern`: non-empty, balanced unescaped parentheses and character
/// classes, no trailing escape, and no Python-only named-group syntax.
///
/// This is deliberately not a full ECMA-262 parser (no JS regex engine is a
/// dependency); it rejects obviously invalid or non-JavaScript patterns while
/// allowing the rest. Callers that auto-fill `schema.pattern` should still
/// treat the source regex as untrusted metadata.
#[must_use]
pub fn is_plausible_regex(pattern: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    if pattern.contains("(?P<") || pattern.contains("(?P=") {
        return false;
    }
    let bytes = pattern.as_bytes();
    let mut parens = 0usize;
    let mut in_class = false;
    let mut class_chars = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() {
                    return false;
                }
                i += 2;
                if in_class {
                    class_chars += 1;
                }
                continue;
            }
            b'[' if !in_class => {
                in_class = true;
                class_chars = 0;
            }
            b']' if in_class => {
                if class_chars == 0 {
                    class_chars += 1;
                } else {
                    in_class = false;
                }
            }
            b'^' if in_class && class_chars == 0 => {}
            _ if in_class => class_chars += 1,
            b'(' => parens += 1,
            b')' => {
                if parens == 0 {
                    return false;
                }
                parens -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    !in_class && parens == 0
}

#[cfg(test)]
mod tests {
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
}

#[cfg(test)]
mod go_wildcard_tests {
    use super::*;

    #[test]
    fn go_122_wildcards_are_reported() {
        for raw in ["/files/{path...}", "/files/{path...}/x"] {
            let template = normalize_path_template(raw);
            assert!(!template.is_expressible(), "{raw}");
            assert!(
                template
                    .unsupported
                    .iter()
                    .any(|issue| issue.reason == REASON_WILDCARD),
                "{raw}: {:?}",
                template.unsupported
            );
            assert_eq!(template.path, raw);
        }
        // A plain braced parameter still normalizes.
        let template = normalize_path_template("/users/{id}");
        assert!(template.is_expressible());
        assert_eq!(template.path, "/users/{id}");
        assert_eq!(template.parameters, ["id"]);
    }

    #[test]
    fn go_end_of_path_marker_is_reported() {
        let template = normalize_path_template("/files/{$}");
        assert!(!template.is_expressible());
        assert!(
            template
                .unsupported
                .iter()
                .any(|issue| issue.reason == REASON_INVALID_PARAMETER)
        );
        assert!(template.parameters.is_empty());
    }
}
