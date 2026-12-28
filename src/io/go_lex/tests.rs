use super::*;

#[test]
fn comments_are_blanked_but_strings_survive_in_no_comments() {
    let source =
        "r.Get(\"/x\") // r.Get(\"/commented\")\n/* block\n r.Get(\"/hidden\") */ r.Post(\"/y\")\n";
    let lexed = lex_go(source);
    assert!(lexed.no_comments.contains("r.Get(\"/x\")"));
    assert!(!lexed.no_comments.contains("/commented"));
    assert!(!lexed.no_comments.contains("/hidden"));
    assert!(lexed.no_comments.contains("r.Post(\"/y\")"));
    assert_eq!(lexed.no_comments.len(), source.len());
    assert_eq!(lexed.masked.len(), source.len());
    assert!(!lexed.masked.contains("\"/x\""));
    assert!(lexed.masked.contains("r.Get("));
}

#[test]
fn raw_strings_span_lines_and_hide_comment_markers() {
    let source = "var q = `\n// not a comment\nr.Get(\"/fake\")\n`\nr.Get(\"/real\")\n";
    let lexed = lex_go(source);
    assert!(lexed.no_comments.contains("// not a comment"));
    assert!(lexed.no_comments.contains("r.Get(\"/real\")"));
    let raw = lexed
        .strings
        .iter()
        .find(|span| span.quote == b'`')
        .expect("raw string span");
    assert_eq!(
        raw.content(source),
        "\n// not a comment\nr.Get(\"/fake\")\n"
    );
    assert_eq!(raw.end, 9 + source[9..].find('`').expect("closing") + 1);
}

#[test]
fn interpreted_strings_honor_escapes_and_runes_are_spans() {
    let source = "p := \"a \\\" // b\"\nc := '\\''\nq := \"/after\"\n";
    let lexed = lex_go(source);
    assert!(lexed.no_comments.contains("// b"));
    assert!(lexed.no_comments.contains("q := \"/after\""));
    let contents: Vec<&str> = lexed
        .strings
        .iter()
        .map(|span| span.content(source))
        .collect();
    assert_eq!(contents, ["a \\\" // b", "\\'", "/after"]);
}

#[test]
fn unterminated_literals_fail_closed() {
    let source = "x := \"unterminated // y\nr.Get(\"/real\")";
    let lexed = lex_go(source);
    // The unterminated interpreted string cannot cross the newline, so
    // the comment marker on that line is not treated as a string byte.
    assert!(lexed.no_comments.contains("r.Get(\"/real\")"));
    let raw = "x := `unterminated\nr.Get(\"/fake\")";
    let lexed = lex_go(raw);
    assert!(!lexed.masked.contains("/fake"));
}

#[test]
fn string_literal_at_reads_static_values() {
    let source = "f(\"GET /x\", `raw /y`, 'z')";
    let open = source.find('"').expect("quote");
    assert_eq!(
        go_string_literal_at(source, open),
        Some(("GET /x", open + "\"GET /x\"".len()))
    );
    let raw = source.find('`').expect("backtick");
    assert_eq!(
        go_string_literal_at(source, raw),
        Some(("raw /y", raw + "`raw /y`".len()))
    );
    let rune = source.find('\'').expect("rune");
    assert_eq!(go_string_literal_at(source, rune), None);
}
