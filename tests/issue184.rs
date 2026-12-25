//! Issue #184: files in languages without a dedicated lexer are read with
//! their own comment and quote rules, not as Python.

use nasca::io::citation_reader::{
    anchor_language, anchor_text_for_span, identifier_anchor_matches_in,
};
use std::path::Path;

/// Whether `label` anchors on 1-based `line` of `source`.
fn label_anchors(file: &str, source: &str, line: u32) -> bool {
    let path = Path::new(file);
    let text = anchor_text_for_span(path, source, line, line);
    identifier_anchor_matches_in(&text, "label", anchor_language(path))
}

#[test]
fn an_apostrophe_or_quote_in_a_comment_does_not_hide_later_code() {
    for (file, comment) in [
        ("Node.java", "//"),
        ("Node.kt", "//"),
        ("node.zig", "//"),
        ("node.gleam", "//"),
        ("node.blood", "//"),
        ("node.erl", "%"),
        ("node.ex", "#"),
        ("node.lua", "--"),
        ("Node.hs", "--"),
        ("node.clj", ";"),
        ("node.unknown", "//"),
    ] {
        for text in ["the node's shape", "a 5\" node"] {
            let source = format!("{comment} {text}\n  label = 1\n");
            assert!(label_anchors(file, &source, 2), "{file}: {source}");
        }
    }
}

#[test]
fn a_commented_out_field_is_not_evidence() {
    for (file, line) in [
        ("Node.java", "/* String label; */"),
        ("Node.java", "// String label;"),
        ("node.kt", "/* a /* b */ val label */"),
        ("node.erl", "% label"),
        ("node.lua", "-- label"),
        ("Node.hs", "{- label -}"),
        ("node.clj", "; label"),
        ("node.sql", "-- label"),
        ("page.html", "<!-- label -->"),
        ("node.unknown", "/* label */"),
    ] {
        assert!(!label_anchors(file, line, 1), "{file}: {line}");
    }
    // A block comment that opens above the cited line.
    assert!(!label_anchors("Node.java", "/*\nString label;\n*/\n", 2));
    assert!(label_anchors("Node.java", "/*\n*/\nString label;\n", 3));
}

#[test]
fn text_inside_strings_is_still_not_evidence() {
    assert!(!label_anchors("Node.java", "log(\"label\");", 1));
    // Cutting `//` inside a string must not turn the rest into code.
    assert!(!label_anchors("Node.java", "log(\"label // x\");", 1));
    assert!(!label_anchors(
        "Node.java",
        "s = \"\"\"\nlabel\n\"\"\";\n",
        2
    ));
    assert!(!label_anchors("node.ex", "@doc \"\"\"\nlabel\n\"\"\"\n", 2));
    // A quoted key is still evidence.
    assert!(label_anchors("node.json", "\"label\": 1", 1));
}

#[test]
fn a_route_glob_does_not_open_a_block_comment() {
    let source = "app.get(\"/api/*\", h);\nString label;\n";
    assert!(label_anchors("App.java", source, 2));
}

#[test]
fn python_rules_are_unchanged() {
    assert!(!label_anchors("a.py", "\"\"\"\nlabel\n\"\"\"\n", 2));
    assert!(label_anchors("a.py", "# the node's shape\nlabel: str\n", 2));
}
