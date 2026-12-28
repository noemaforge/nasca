use super::*;

fn contents(family: Family, text: &str) -> Vec<&str> {
    string_spans(family, text)
        .iter()
        .map(|span| &text[span.content_start..span.content_end])
        .collect()
}

#[test]
fn spans_cover_strings_and_stop_at_the_line_end() {
    let text = "a(\"x\") 'y' \"open é\nlabel";
    assert_eq!(contents(Family::CLike, text), ["x", "y", "open é"]);
}

#[test]
fn primes_and_quoted_symbols_are_not_strings() {
    assert!(string_spans(Family::Haskell, "foldl' label xs'").is_empty());
    assert!(string_spans(Family::Lisp, "'label 'other").is_empty());
    assert_eq!(string_spans(Family::Erlang, "'label'").len(), 1);
    assert_eq!(string_spans(Family::CLike, "'\\u{1F600}' é").len(), 1);
    assert_eq!(contents(Family::Vlang, "`\"` x `\\``"), ["\"", "\\`"]);
    assert!(string_spans(Family::CLike, "`x`").is_empty());
}

#[test]
fn an_interpolated_string_is_one_span() {
    for (family, text) in [
        (Family::CNested, "\"é ${a ?: \"*/*\"}\" x"),
        (Family::Swift, "\"\\(a ?? \"*/*\")\" x"),
        (Family::Csharp, "\"{a ?? \"*/*\"}\" x"),
        (Family::Dart, "'${a ?? '*/*'}' x"),
    ] {
        let text = if family == Family::Csharp {
            format!("${text}")
        } else {
            text.to_owned()
        };
        let spans = string_spans(family, &text);
        assert_eq!(spans.len(), 1, "{text}");
        assert_eq!(&text[spans[0].content_end + 1..], " x");
    }
}

#[test]
fn files_are_known_by_the_start_of_their_name() {
    for (name, stem) in [
        ("Dockerfile.dev", "Dockerfile"),
        (".env.local", ".env"),
        ("Makefile", "Makefile"),
        ("a.b.c", "a"),
        ("", ""),
    ] {
        assert_eq!(name_stem(name), stem);
    }
}

/// The strings that each line still shows after the scan.
fn scanned_strings(family: Family, lines: &[&str]) -> Vec<Vec<String>> {
    scan_text(family, lines)
        .iter()
        .map(|line| {
            let strings = contents(family, line);
            strings.into_iter().map(str::to_owned).collect()
        })
        .collect()
}

// What these literals mean was settled by compiling probes with blood 0.0.23.

#[test]
fn a_backslash_in_a_blood_raw_string_is_text() {
    for (line, strings) in [
        (r#"a(r"C:\", "m")"#, vec![r"C:\", "m"]),
        (r#"a(r"\", r"\\", "m")"#, vec![r"\", r"\\", "m"]),
        (r#"a(r"", "m")"#, vec!["", "m"]),
        (r#"a(r"${", "}")"#, vec!["${", "}"]),
        (r#"a(r"$x ${y}", "m")"#, vec!["$x ${y}", "m"]),
        // An ordinary string has escapes, and so has a byte string.
        (r#"a("C:\", "m")"#, vec![r#"C:\", "#, ")"]),
        (r#"a("say \"r\"", "m")"#, vec![r#"say \"r\""#, "m"]),
        (r#"a(b"\"", "m")"#, vec![r#"\""#, "m"]),
    ] {
        assert_eq!(scan_text(Family::Blood, &[line, "label"]), [line, "label"]);
        assert_eq!(contents(Family::Blood, line), strings, "{line}");
    }
}

#[test]
fn a_byte_string_has_no_expressions() {
    for (line, strings) in [
        (r#"a(b"${", "}")"#, vec!["${", "}"]),
        (r#"a(b"\"${\"}", "m")"#, vec![r#"\"${\"}"#, "m"]),
        // An ordinary string has them.
        (r#"a("${b("}")}", "m")"#, vec![r#"${b("}")}"#, "m"]),
    ] {
        assert_eq!(contents(Family::Blood, line), strings, "{line}");
    }
}

/// `tr"..."` calls `tr.begin`: it is not a raw string.
#[test]
fn a_name_that_ends_in_the_prefix_is_not_a_prefix() {
    for (line, strings) in [
        (r#"a(tr"a\"b", "m")"#, vec![r#"a\"b"#, "m"]),
        (r#"a(_r"a\"b", "m")"#, vec![r#"a\"b"#, "m"]),
        (r#"a(br"a\"b", "m")"#, vec![r#"a\"b"#, "m"]),
        (r#"a(rb"${c("}")}", "m")"#, vec![r#"${c("}")}"#, "m"]),
        (
            r#"a("${tr"\"" + b("}")}", "m")"#,
            vec![r#"${tr"\"" + b("}")}"#, "m"],
        ),
    ] {
        assert_eq!(contents(Family::Blood, line), strings, "{line}");
    }
}

#[test]
fn a_literal_without_escapes_may_stand_in_an_expression() {
    for (line, strings) in [
        (r#"a("${b(r"\")}", "m")"#, vec![r#"${b(r"\")}"#, "m"]),
        (r#"a("${b(r"}")}", "m")"#, vec![r#"${b(r"}")}"#, "m"]),
        (r#"a("${b(r"${")}", "m")"#, vec![r#"${b(r"${")}"#, "m"]),
        (r#"a("${b(b"${")}", "m")"#, vec![r#"${b(b"${")}"#, "m"]),
        (
            r##"a("${b(r#"\"#)}", "m")"##,
            vec![r##"${b(r#"\"#)}"##, "m"],
        ),
        (
            r###"a("${b(r##"}"#\"##)}", "m")"###,
            vec![r###"${b(r##"}"#\"##)}"###, "m"],
        ),
    ] {
        assert_eq!(contents(Family::Blood, line), strings, "{line}");
    }
    // Nothing closes the raw string, so the string is read without expressions.
    let line = r##"a("${b(r#"x"y")}", "m")"##;
    assert_eq!(contents(Family::Blood, line)[0], "${b(r#");
    let text = ["s = \"\"\"", "  ${b(r\"\\\")} \"", "  \"\"\"", "label"];
    let scanned = scan_text(Family::Blood, &text);
    assert_eq!(scanned[1].trim(), "");
    assert_eq!(scanned[3], "label");
}

#[test]
fn a_blood_raw_string_may_span_lines() {
    let text = [
        r#"a(r"one"#,
        r"label // ${",
        r#"two\", "m") // "x"#,
        r#"label "n""#,
    ];
    let scanned = scan_text(Family::Blood, &text);
    assert_eq!(scanned[0].trim_end(), "a(");
    assert_eq!(scanned[1].trim(), "");
    assert_eq!(scanned[2].trim(), r#", "m")"#);
    assert_eq!(
        scanned_strings(Family::Blood, &text),
        [vec![], vec![], vec!["m"], vec!["n"]]
    );
    // Not valid: nothing closes it, so it is code.
    let text = [r#"a(r"one"#, "label"];
    assert_eq!(scan_text(Family::Blood, &text), text);
}

#[test]
fn a_comment_marker_in_a_blood_raw_string_cuts_its_line_only() {
    // As in any string that is kept, what follows the marker is blank.
    let text = [r#"a(r"x//\", "m")"#, r#"label "n""#];
    let scanned = scan_text(Family::Blood, &text);
    assert_eq!(scanned[0].trim_end(), r#"a(r"x"#);
    assert_eq!(scanned[1], text[1]);
    // After the string it is a comment, whatever the string ends with.
    let text = [r#"a(r"C:\") // "label"#, r#"label "n""#];
    let scanned = scan_text(Family::Blood, &text);
    assert_eq!(scanned[0].trim_end(), r#"a(r"C:\")"#);
    assert_eq!(scanned[1], text[1]);
}

#[test]
fn any_blood_string_may_span_lines() {
    for (text, expected) in [
        // The last line ends in a separate `r` or `b`.
        (
            &["u = \"usage", "  -r\"", "log(\"n\")"][..],
            &["u =", "", "log(\"n\")"][..],
        ),
        (
            &["u = \"a", "h(X) b\"", "c(\"n\")"],
            &["u =", "", "c(\"n\")"],
        ),
        // Escapes, dollars and expressions.
        (
            &["u = \"a", "\\\" $${\" + \"n\""],
            &["u =", "        + \"n\""],
        ),
        (&["u = b\"${", "\\\"\" + \"n\""], &["u =", "    + \"n\""]),
        (
            &["u = \"a ${f(\"b", "}\")} c", "d\" + \"n\""],
            &["u =", "", "   + \"n\""],
        ),
        (
            &["u = \"a ${f(r#\"b", "h(\"X\")\"#)} c\" + \"n\""],
            &["u =", "              + \"n\""],
        ),
        (
            &["u = \"\"\"", "a \"q\" ${f(\"}\")}", "\"\"\" + \"n\""],
            &["u =", "", "    + \"n\""],
        ),
        // One line, so they are kept.
        (&["\"$${\" + \"n\" + \"}\""], &["\"$${\" + \"n\" + \"}\""]),
        (&["r#\"\"\"# + \"n\""], &["       + \"n\""]),
        // Not closed, so it is code.
        (&["u = \"a", "b"], &["u = \"a", "b"]),
    ] {
        let scanned = scan_text(Family::Blood, text);
        let scanned: Vec<_> = scanned.iter().map(|line| line.trim_end()).collect();
        assert_eq!(scanned, expected, "{text:?}");
    }
    assert_eq!(
        contents(Family::Blood, "\"$${\" + \"n\" + \"}\""),
        ["$${", "n", "}"]
    );
    // The brackets in an expression are its own.
    let line = r#"f("${g({}, "a")}", "n")"#;
    assert_eq!(contents(Family::Blood, line), [r#"${g({}, "a")}"#, "n"]);
}

/// What a [`Literals`] remembers must hold for the place that asks. Neither
/// text has a literal to blank, as the Lean model says too.
#[test]
fn remembered_ends_do_not_change_the_answer() {
    for text in [
        // The search for `"#` fails behind the place that asks for `"`.
        r##""${"${r"""(}#"""#r""##,
        // A `"` and a `"""` are met, and one of them closes.
        r##"*/"${r#" }\"""$r"()"##,
    ] {
        assert_eq!(scan_text(Family::Blood, &[text]), [text]);
    }
}

/// Nested and unclosed forms must give an answer, in time.
#[test]
fn broken_blood_strings_are_read_in_time() {
    for piece in [
        "\"${r#\"a ",
        "\"${r\"",
        "\"${b\"",
        "r#\"\\",
        "b\"\\\"",
        "${r\"\\\"",
        "\"${",
        "\"\"\"${",
        "\"${'\"'",
        "\"\"\"\"${\\",
        "r##\"r#\"",
        "b\"\"\"#${\"",
    ] {
        let line = piece.repeat(500);
        let start = std::time::Instant::now();
        let scanned = scan_text(Family::Blood, &[&line, &line]);
        for text in [&scanned[0], &line] {
            std::hint::black_box(string_spans(Family::Blood, text));
        }
        assert!(start.elapsed().as_secs() < 5, "{piece:?}");
    }
}

#[test]
fn the_prefixes_mean_nothing_in_other_families() {
    for family in [
        Family::Swift,
        Family::CLike,
        Family::Cpp,
        Family::Csharp,
        Family::Dart,
        Family::Groovy,
        Family::Gleam,
        Family::Hash,
        Family::R,
        Family::Fallback,
    ] {
        for prefix in ["r", "b"] {
            let line = format!(r#"a({prefix}"C:\", "m")"#);
            assert_eq!(contents(family, &line), [r#"C:\", "#, ")"], "{family:?}");
            assert_eq!(scan_text(family, &[&line]), [line], "{family:?}");
        }
    }
    let line = r#"a(b"${", "}", "m")"#;
    assert_eq!(contents(Family::CNested, line), [r#"${", "}"#, "m"]);
}
