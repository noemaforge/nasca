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
        ("node.v", "s := 'SELECT\nlabel\nFROM t'\n", 2),
        ("node.ex", "s = 'SELECT\nlabel\nFROM t'\n", 2),
        ("node.sql", "SELECT \"the\nlabel\n\"\n", 2),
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
        ("node.v", "s := 'a \"\n${m['b']} // c'\nlabel := 1\n", 3),
        ("node.ex", "s = 'a \"\nb'\nlabel = 1\n", 3),
        ("node.sql", "SELECT \"it's\nb\",\nlabel FROM t\n", 3),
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

/// Asserts, for each `(file, source)`, that the last line (`label`) is code.
fn assert_last_line_is_code(cases: &[(&str, &str)]) {
    for (file, source) in cases {
        let source = format!("{source}\nlabel = 1\n*/ \"\"\" ''' \"\n");
        let line = u32::try_from(source.lines().count()).expect("short source") - 1;
        assert!(label_anchors(file, &source, line), "{file}: {source}");
    }
}

/// Asserts, for each `(file, source)`, that no line with `label` is evidence
/// and that a line after the source is.
fn assert_text_is_hidden_and_ends(cases: &[(&str, &str)]) {
    for (file, source) in cases {
        for (at, _) in source
            .lines()
            .enumerate()
            .filter(|(_, l)| l.contains("label"))
        {
            let line = u32::try_from(at + 1).expect("short source");
            assert!(
                !label_anchors(file, source, line),
                "{file}:{line}: {source}"
            );
        }
        let after = format!("{source}\nlabel = 1\n");
        let last = u32::try_from(after.lines().count()).expect("short source");
        assert!(label_anchors(file, &after, last), "{file}: {after}");
    }
}

#[test]
fn a_quote_inside_an_interpolation_does_not_end_the_string() {
    assert_last_line_is_code(&[
        ("Node.kt", r#"val url = "${base ?: "x"}/*""#),
        ("Node.kt", r#"val accept = "${types["a"]}/*, */*""#),
        ("Node.kt", r#"val s = "${if (a) "${b ?: "}"}" else "{"}/*""#),
        ("Node.swift", r#"let url = "\(base ?? "x")/*""#),
        ("Node.swift", r##"let url = #"a"b/*"#"##),
        (
            "Node.scala",
            r#"val url = s"${conf.getOrElse("x", "y")}/*""#,
        ),
        ("Node.cs", r#"var url = $"{map["x"]}/*";"#),
        ("Node.cs", r#"var url = $"{{{map["x"]}/*";"#),
        ("node.dart", r"final url = '${base ?? 'x'}/*';"),
        ("Node.groovy", r#"def url = "${base ?: "x"}/*""#),
        ("build.gradle", r#"include "${dir ?: "x"}/*""#),
        (
            "node.ex",
            r#""Hi #{if user, do: user.name, else: "who are you?"}""#,
        ),
        ("node.rb", r##"x = "#{map["a"]} <<EOF""##),
    ]);
}

#[test]
fn a_glob_in_a_file_with_hash_comments_opens_no_comment() {
    for file in [
        "Makefile",
        "GNUmakefile",
        "rules.mk",
        "Dockerfile",
        "Dockerfile.dev",
        "api.dockerfile",
        ".env",
        ".env.local",
        "Caddyfile",
        "nginx.conf",
        "deploy.ps1",
        "CMakeLists.txt",
        "build.cmake",
        "justfile",
        ".gitignore",
        "node.unknown",
    ] {
        assert_last_line_is_code(&[
            (file, "cp dist/* out/"),
            (file, "RUN rm -rf /var/lib/apt/lists/*"),
            (file, "reverse_proxy /api/* localhost"),
        ]);
        assert!(!label_anchors(file, "# label", 1), "{file}");
    }
    assert_text_is_hidden_and_ends(&[
        ("node.unknown", "/* a\nlabel */"),
        ("node.unknown", "  /*\n label\n */"),
        ("deploy.ps1", "<# a\nlabel #>"),
        ("CMakeLists.txt", "#[[ a\nlabel ]]"),
        ("CMakeLists.txt", "set(x [=[ a\nlabel ]] ]=])"),
    ]);
}

#[test]
fn a_shift_or_a_quoted_marker_that_nothing_closes_is_not_a_heredoc() {
    assert_last_line_is_code(&[
        ("node.rb", "MASK = (1<<BITS)"),
        ("node.rb", "out<<\"Header\""),
        ("node.rb", "list <<ITEM"),
        ("node.pl", "my $mask = (1<<BITS);"),
        ("node.pl", "s/<<WHITES>>/$whites/;"),
        ("Node.php", "<?php $x = 1 <<<TAG;"),
    ]);
}

#[test]
fn a_heredoc_tag_may_be_lower_case_or_any_quoted_text() {
    assert_text_is_hidden_and_ends(&[
        ("node.rb", "x = <<~'END SQL'\n  label\n  END SQL"),
        ("node.rb", "x = <<\"END-OF-TEXT\"\nlabel\nEND-OF-TEXT"),
        ("node.rb", "x = <<eos\nlabel\neos"),
        ("node.rb", "x = <<-'sql'\nlabel\n  sql"),
        ("node.pl", "$x = <<'EOF!HEAD';\nlabel\nEOF!HEAD"),
        ("node.pl", "$x = <<\"eof\";\nlabel\neof"),
        ("node.pl", "print << \"EOF\";\nlabel\nEOF"),
    ]);
}

#[test]
fn a_character_that_is_a_quote_opens_no_string() {
    assert_last_line_is_code(&[
        ("node.ex", "c = ?\""),
        ("node.ex", "c = ?\\\""),
        ("node.v", "c := `\"`"),
        ("node.v", "c := `'`"),
        ("node.el", "(setq c ?\\\")"),
        ("node.ml", "let c = '\"'"),
        ("Node.java", "char c = '\"';"),
        ("node.clj", "(def c \\\")"),
        ("node.erl", "C = $\","),
    ]);
}

#[test]
fn a_backslash_may_end_a_sql_string() {
    assert_last_line_is_code(&[
        (
            "node.sql",
            r"SELECT a WHERE a LIKE '%\%' ESCAPE '\' AND kind = 'x'",
        ),
        ("node.sql", r"INSERT INTO t VALUES ('C:\temp\')"),
        ("node.sql", r"INSERT INTO t VALUES ('C:\temp\', 'x')"),
        ("node.sql", r"SELECT 'it\'s'"),
        ("node.sql", "SELECT 'it''s'"),
    ]);
}

#[test]
fn an_opener_that_nothing_closes_hides_nothing() {
    for (file, opener) in [
        ("Node.java", "x = a /* b"),
        ("Node.java", "x = \"\"\""),
        ("Node.hs", "x = {- b"),
        ("node.lua", "x = [[ b"),
        ("node.lua", "--[==[ b ]=]"),
        ("page.html", "<!-- b"),
        ("node.clj", "(def x \"b"),
        ("node.kt", "/* a /* b */ x"),
        ("node.cpp", "x = R\"(b"),
        ("node.d", "x = `b"),
        ("Node.cs", "x = @\"b"),
    ] {
        let source = format!("{opener}\nlabel = 1\n");
        assert!(label_anchors(file, &source, 2), "{file}: {source}");
    }
}

/// Ordinary code of each language with the constructs that have been misread,
/// followed by a comment and a text that hold the field, and then the field.
#[test]
fn realistic_files_keep_code_and_hide_comments_and_text() {
    for (file, code, hidden) in [
        (
            "Node.java",
            "@Path(\"/api/*\")\nclass Node { char q = '\"', a = '\\''; int m = 1 << 3;\n  Pattern p = Pattern.compile(\"/\\\\*\\\"\"); // it's",
            "/* the\n String label; */\nString s = \"\"\"\n  label \\\"\"\" label\n  \"\"\";",
        ),
        (
            "node.cpp",
            "char q = '\"'; auto g = \"src/*\"; int n = 1'000'000; std::cout << \"a\" << BITS;",
            "/* int label; */\nauto s = R\"x(\n label )\" label\n)x\";",
        ),
        (
            "Node.cs",
            "char q = '\"'; var g = $\"{m[\"a\"]}/*\"; var p = @\"C:\\dir\\\";",
            "/* label\n label */\nvar s = @\"a\nlabel \"\"b\"\"\nlabel\";\nvar r = \"\"\"\"\nlabel \"\"\" label\n\"\"\"\";",
        ),
        (
            "Node.kt",
            "val q = '\"'; val g = \"${m[\"a\"] ?: \"/*\"}/*\"; val m = 1 shl 3 // it's",
            "/* a /* b */\n label */\nval s = \"\"\"\nC:\\label\\ ${a ?: \"\"\"b\"\"\"}\nlabel \"\"\"",
        ),
        (
            "Node.swift",
            "let g = \"\\(m[\"a\"] ?? \"/*\")/*\"; let r = #\"a\"b/*\"# // it's",
            "/* a /* b */\n label */\nlet s = \"\"\"\nlabel\n\"\"\"\nlet t = #\"\"\"\nlabel \"\"\"\n\"\"\"#",
        ),
        (
            "Node.scala",
            "val q = '\"'; val s = 'sym; val g = s\"${m.get(\"a\")}/*\"",
            "/* a /* b */\n label */\nval s = \"\"\"\nlabel\n\"\"\"",
        ),
        (
            "node.dart",
            "final g = '${m['a']}/*'; final r = RegExp(r'^\\w+/\\*$'); // it's",
            "/* a /* b */\n label */\nfinal s = '''\nlabel\n''';",
        ),
        (
            "Node.php",
            "$q = '\"'; $g = \"{$m[\"a\"]}/*\"; $n = 1 << BITS; # it's",
            "/* label\n label */\n$s = <<<EOT\nlabel's\nEOT;\n$t = 'a\nlabel';",
        ),
        (
            "node.rb",
            "g = \"#{m[\"a\"]}/*\"; n = 1 <<BITS; r = %r{/\\*}; c = ?a # it's",
            "=begin\nlabel\n=end\ns = <<~sql\n  label\nsql",
        ),
        (
            "node.pl",
            "my $n = 1 <<BITS; $g = \"$m{a}/*\"; s/<<TAG>>/x/; # it's",
            "\n=pod\n\nlabel\n\n=cut\n\n$s = << \"EOF\";\nlabel\nEOF",
        ),
        (
            "node.ex",
            "q = ?\"; g = \"#{m[\"a\"]}/*\"; r = ~r/\"[^\"]*/ # it's",
            "# label\n@doc \"\"\"\nlabel\n\"\"\"\ns = \"a\nlabel\"",
        ),
        (
            "node.erl",
            "Q = $\", G = \"/api/*\", A = 'it\\'s', % it's",
            "% label\nS = \"a\nlabel\",",
        ),
        (
            "Node.hs",
            "q = '\"'; g = \"/api/*\"; f' x' = x' -- it's",
            "{- a {- b -}\n label -}",
        ),
        (
            "node.lua",
            "g = \"/api/*\"; x = t[k[1]] -- it's",
            "--[==[ ]]\nlabel ]==]\ns = [[\nlabel\n]]",
        ),
        (
            "node.sql",
            "SELECT 'C:\\', a LIKE '\\%' ESCAPE '\\' -- it's",
            "/* a /* b */\n label */\nSELECT 'a\nlabel it''s';",
        ),
        (
            "node.clj",
            "(def q \\\") (def s 'a) (def r #\"/\\*\") ; it's",
            "#| a #| b |#\n label |#\n(def s \"a\nlabel\")",
        ),
        (
            "node.ml",
            "let q = '\"' let f x' = x' let g = \"/api/*\" type 'a t = 'a list",
            "(* a (* b *) \"*)\"\n label *)\nlet s = {id|\nlabel |} label\n|id}",
        ),
        (
            "node.fs",
            "let q = '\"' in let m = (*) in let g = \"/api/*\" // it's",
            "(* a (* b *)\n label *)\nlet s = \"\"\"\nlabel\n\"\"\"",
        ),
        (
            "node.v",
            "q := `\"`; g := '${m['a']}/*' // it's",
            "/* a /* b */\n label */\ns := \"a\nlabel\"",
        ),
        (
            "node.blood",
            "let q = '\"'; let g = \"${m.get(\"a\")}/*\"; // it's",
            "// label\nlet s = \"\"\"\nlabel\n\"\"\"",
        ),
        (
            "node.gleam",
            "let g = \"/api/*\" // it's",
            "// label\nlet s = \"a\nlabel\"",
        ),
        ("node.yaml", "path: /api/*\nname: it's 5\" wide", "# label"),
        (
            "node.toml",
            "path = '/api/*' # it's",
            "# label\ns = \"\"\"\nlabel\n\"\"\"",
        ),
        (
            "page.md",
            "it's 5\" wide, src/*, `\"\"\"`",
            "<!-- a\nlabel -->",
        ),
    ] {
        assert_last_line_is_code(&[(file, code)]);
        let source = format!("{code}\n{hidden}");
        assert_text_is_hidden_and_ends(&[(file, &source)]);
    }
}
