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

#[test]
fn block_comments_that_open_at_a_line_start_or_carry_a_level_are_comments() {
    for (file, source, line) in [
        ("node.rb", "=begin\nlabel\n=end\n", 2),
        ("node.rb", "=begin\n=ending\nlabel\n=end\n", 3),
        ("node.rb", "x = 1\n__END__\nlabel\n", 3),
        ("node.pl", "=pod\n\nlabel\n\n=cut\n", 3),
        ("node.pm", "=head1 NAME\n\nlabel\n", 3),
        ("node.pl", "=for later\nlabel\n=cut\n", 2),
        ("node.pl", "__DATA__\nlabel\n", 2),
        ("node.lua", "--[==[\nlabel ]] label\n]==]\n", 2),
        ("node.lua", "s = [==[\nlabel ]]\nlabel ]==]\n", 3),
        ("node.lua", "s = [[\nlabel\n]]\n", 2),
        ("node.d", "/+ a /+ b +/ int label; +/", 1),
        ("node.d", "/+\nint label;\n+/\n", 2),
        ("node.dart", "/* a /* b */ int label; */", 1),
        ("node.v", "/* a /* b */ label int */", 1),
        ("node.sql", "/* a /* b */ label int */", 1),
        ("node.sql", "# label int", 1),
        ("node.clj", "#_ label", 1),
        ("page.md", "<!--\nlabel\n-->\n", 2),
        ("page.mdx", "{/* label */}", 1),
    ] {
        assert!(!label_anchors(file, source, line), "{file}: {source}");
    }
}

#[test]
fn text_that_resembles_a_comment_opener_does_not_hide_code() {
    for (file, source, line) in [
        ("node.rb", "@result=begin\n  label\nend\n", 2),
        ("node.rb", "x=beginning\nlabel = 1\n", 2),
        ("node.rb", "=begin\n=end done\nlabel = 1\n", 3),
        ("node.pl", "$x\n  =pod();\nmy $label;\n", 3),
        ("node.pl", "=pod\n=cut\nmy $label;\n", 3),
        ("node.lua", "--[==[ ]] ]==] label = 1", 1),
        ("node.lua", "t[k[1]] = label", 1),
        ("node.d", "/* /+ */ int label;", 1),
        ("node.fs", "let f = fold (*)\nlet label = 1\n", 2),
        ("Node.php", "#[Column] public string $label;", 1),
        ("Node.php", "<?php\n#[Column]\npublic string $label;\n", 3),
    ] {
        assert!(label_anchors(file, source, line), "{file}: {source}");
    }
    assert!(!label_anchors("Node.php", "# public string $label;", 1));
}

#[test]
fn text_in_a_string_that_spans_lines_is_not_evidence() {
    for (file, source, line) in [
        (
            "node.clj",
            "(defn node \"Returns the\n  label\n  of a node\" [x] x)\n",
            2,
        ),
        ("node.gleam", "let s = \"the\nlabel\n\"\n", 2),
        ("Node.php", "$s = \"the\nlabel\n\";\n", 2),
        ("Node.php", "$s = 'the\nlabel\n';\n", 2),
        ("Node.php", "$s = <<<EOT\nlabel\nEOT;\n", 2),
        ("node.ml", "let s = \"the\nlabel\n\"\n", 2),
        ("node.ml", "let s = {|the\nlabel\n|}\n", 2),
        ("node.fs", "let s = \"the\nlabel\n\"\n", 2),
        ("node.ex", "s = \"the\nlabel\n\"\n", 2),
        ("node.erl", "S = \"the\nlabel\n\".\n", 2),
        ("node.r", "s <- 'the\nlabel\n'\n", 2),
        ("node.d", "auto s = `the\nlabel\n`;\n", 2),
        ("node.v", "s := \"the\nlabel\n\"\n", 2),
        ("node.sql", "SELECT 'the\nlabel, it''s\nlabel'\n", 3),
        ("Node.cs", "var s = @\"C:\\\nlabel \"\"x\"\"\nlabel\";\n", 3),
        ("Node.cs", "var s = $@\"the\nlabel\n\";\n", 2),
        ("node.blood", "let s = \"\"\"\nlabel\n\"\"\"\n", 2),
        ("node.zig", "const s =\n    \\\\label\n;\n", 2),
        ("node.rb", "s = <<~SQL\n  label\nSQL\n", 2),
        ("node.pl", "$s = <<\"SQL\";\nlabel\nSQL\n", 2),
        // A comment marker inside the string does not end it.
        ("node.clj", "(def s \"see ; https://x\nlabel\n\")\n", 2),
        ("node.gleam", "let s = \"see https://x\nlabel\"\n", 2),
    ] {
        assert!(!label_anchors(file, source, line), "{file}: {source}");
    }
}

#[test]
fn code_after_a_string_that_spans_lines_is_evidence() {
    for (file, source, line) in [
        (
            "node.clj",
            "(def s \"a\nsee ; https://x\")\n(def label 1)\n",
            3,
        ),
        ("node.clj", "(def q \\\")\n(def label 1)\n", 2),
        ("node.gleam", "let s = \"a\n// b\" <> label\n", 2),
        ("Node.php", "$s = 'a\n# b';\n$label = 1;\n", 3),
        ("Node.php", "$s = <<<EOT\nit's\n  EOT;\n$label = 1;\n", 4),
        (
            "Node.php",
            "<p>it's</p>\n<?php $label = 1; ?>\n<p>it's</p>\n",
            2,
        ),
        ("node.ex", "c = ?\"\nlabel = 1\n", 2),
        ("node.erl", "C = $\",\nlabel = 1.\n", 2),
        ("Node.cs", "var s = @\"C:\\\";\nvar label = 1;\n", 2),
        ("Node.cs", "f(@\"C:\\\", label);", 1),
        ("node.sql", "SELECT 'C:\\',\nlabel FROM t\n", 2),
        ("node.rb", "a << b\nlabel = 1\n", 2),
        ("node.rb", "class << self\n  label\nend\n", 2),
    ] {
        assert!(label_anchors(file, source, line), "{file}: {source}");
    }
}

#[test]
fn a_quote_that_never_closes_hides_nothing_where_strings_end_with_their_line() {
    for file in [
        "Node.java",
        "Node.kt",
        "node.dart",
        "node.zig",
        "node.blood",
        "node.rb",
        "node.pl",
        "node.lua",
        "Node.hs",
        "node.yaml",
        "page.html",
    ] {
        for quote in ['"', '\''] {
            let source = format!("x {quote} y\nlabel = 1\n");
            assert!(label_anchors(file, &source, 2), "{file}: {source}");
        }
    }
    // An apostrophe that is not a string never opens one.
    assert!(label_anchors("node.ml", "type 'a t\nlet label = 1\n", 2));
    assert!(label_anchors("node.clj", "(f 'x)\n(def label 1)\n", 2));
    assert!(label_anchors("node.gleam", "x ' y\nlabel\n", 2));
}
