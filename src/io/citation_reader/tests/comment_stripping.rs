use super::*;

#[test]
fn is_rust_path_checks_extension() {
    assert!(is_rust_path(Path::new("src/main.rs")));
    assert!(!is_rust_path(Path::new("view.py")));
    assert!(!is_rust_path(Path::new("Makefile")));
    assert!(!is_rust_path(Path::new("src/main.RS")));
}
#[test]
fn slash_comments_stripped() {
    assert_eq!(strip_rs("let x = 1; // trailing"), "let x = 1;");
    assert_eq!(strip_rs("// whole line"), "");
    assert_eq!(strip_rs("/// doc comment"), "");
    assert_eq!(strip_rs("//! inner doc"), "");
    // A single slash (division) is not a comment marker.
    assert_eq!(strip_rs("let y = a / b;"), "let y = a / b;");
}
#[test]
fn hash_comments_stripped() {
    assert_eq!(strip_py("count = 1  # python comment"), "count = 1");
    assert_eq!(strip_py("# whole line"), "");
    assert_eq!(strip_py("#!/usr/bin/env python3"), "");
}
#[test]
fn serde_attributes_preserved() {
    assert_eq!(
        strip_rs("#[serde(rename = \"runSummary\")]"),
        "#[serde(rename = \"runSummary\")]"
    );
    assert_eq!(strip_rs("#[serde(default)]"), "#[serde(default)]");
    // Indented line-leading attribute, with a later comment cut.
    assert_eq!(
        strip_rs("    #[serde(rename = \"runSummary\")] // comment"),
        "    #[serde(rename = \"runSummary\")]"
    );
    // Inner serde attribute form.
    assert_eq!(
        strip_rs("#![serde(rename = \"runSummary\")]"),
        "#![serde(rename = \"runSummary\")]"
    );
    // A `]` inside an attribute string does not close the attribute.
    assert_eq!(
        strip_rs("#[serde(rename = \"a]b\")]"),
        "#[serde(rename = \"a]b\")]"
    );
    // Markers inside an attribute string are string content.
    assert_eq!(
        strip_rs("#[serde(rename = \"a//b\")]"),
        "#[serde(rename = \"a//b\")]"
    );
    // Code after the attribute is kept, later comments are cut.
    assert_eq!(
        strip_rs("#[serde(rename = \"x\")] struct X; // c"),
        "#[serde(rename = \"x\")] struct X;"
    );
}
#[test]
fn non_serde_and_marker_attributes_fail_closed() {
    // Non-serde attributes are stripped like comments (including doc
    // attributes, so doc text cannot pass as an anchor).
    assert_eq!(strip_rs("#[derive(Serialize)]"), "");
    assert_eq!(strip_rs("#![allow(dead_code)] // note"), "");
    assert_eq!(strip_rs("#[doc = \"secret_field\"]"), "");
    assert_eq!(strip_rs("#[derive(Debug)] struct X; // c"), "");

    // Reviewer leak list: markers inside attributes must strip the line.
    assert_eq!(strip_rs("#[allow( // secret_field )]"), "");
    assert_eq!(strip_rs("#[allow(/* // secret_field */)]"), "");
    assert_eq!(strip_rs("#[allow(/* # secret_field */)]"), "");
    assert_eq!(strip_rs("#[foo( # secret_field )]"), "");
    assert_eq!(strip_rs("    #[allow( // secret_field )]"), "");

    // Same disqualification for a `serde` attribute: any marker outside
    // a string drops the line at its leading `#`.
    assert_eq!(strip_rs("#[serde( // secret_field )]"), "");
    assert_eq!(strip_rs("    #[serde( // secret_field )]"), "");
    assert_eq!(
        strip_rs("#[serde(rename = \"x\" /* // secret_field */)]"),
        ""
    );
    assert_eq!(
        strip_rs("#[serde(rename = \"x\" /* # secret_field */)]"),
        ""
    );
    assert_eq!(strip_rs("#[serde(rename = \"x\" # secret_field)]"), "");

    // Unbalanced (multi-line) attributes are stripped at the leading `#`.
    assert_eq!(strip_rs("#[serde("), "");
    assert_eq!(strip_rs("#[derive("), "");
    // Non-line-leading attributes are stripped at their `#`.
    assert_eq!(strip_rs("let x = 1; #[allow(dead_code)]"), "let x = 1;");
    // Mid-line `#[...]` cannot hide comment text.
    assert_eq!(strip_rs("x = 1  #[secret_field]"), "x = 1");
    assert_eq!(strip_rs("x = 1  #![secret_field]"), "x = 1");
}
#[test]
fn python_never_preserves_rust_attributes() {
    assert_eq!(strip_py("#[secret_field]"), "");
    assert_eq!(strip_py("#![secret_field]"), "");
    assert_eq!(strip_py("x = 1  #[secret_field]"), "x = 1");
    assert_eq!(strip_py("x = 1  #![secret_field]"), "x = 1");
    // Even a line-leading `#[serde(...)]`-looking comment is a comment.
    assert_eq!(strip_py("#[serde(rename = \"secret_field\")]"), "");
}
#[test]
fn string_literals_truncated_fail_closed() {
    // Markers inside string literals truncate the line (over-strip).
    assert_eq!(
        strip_rs("let url = \"https://example.com\"; // note"),
        "let url = \"https:"
    );
    assert_eq!(strip_rs("s = \"a # b\""), "s = \"a");
    // A single slash is not a marker, so the real comment is cut.
    assert_eq!(strip_rs("x = 'a / b' // trimmed to quote"), "x = 'a / b'");
    assert_eq!(
        strip_rs("let s = \"a \\\" b\"; // real comment"),
        "let s = \"a \\\" b\";"
    );
}
#[test]
fn raw_strings_truncated_fail_closed() {
    assert_eq!(strip_rs("let raw = r#\"{\"k\": 1}\"#;"), "let raw = r");
    assert_eq!(strip_rs("br#\"k\"#;"), "br");
    assert_eq!(strip_rs("let r = r##\"a\"##; // c"), "let r = r");
    assert_eq!(strip_rs("let s = r#\"start"), "let s = r");
}
#[test]
fn line_count_preserved() {
    let stripped = strip_rs("code\n// comment\nmore code\n");
    assert_eq!(stripped, "code\n\nmore code");
    assert_eq!(stripped.lines().count(), 3);
    assert_eq!(strip_rs(""), "");
}
#[test]
fn char_literal_quote_does_not_hide_comment() {
    assert_eq!(strip_rs("let q = '\"'; // secret_field"), "let q = '\"';");
}
#[test]
fn python_single_quoted_quote_does_not_hide_hash_comment() {
    assert_eq!(strip_py("quote = '\"'  # secret_field"), "quote = '\"'");
}
#[test]
fn char_literal_containing_hash_over_strips() {
    // `#` inside `'#'` is still a marker, so the line is truncated before
    // it (fail closed, documented over-strip).
    assert_eq!(strip_rs("x = '#' # field"), "x = '");
}
#[test]
fn single_quoted_literals_truncated_fail_closed() {
    // No marker inside these literals: the real comment is cut.
    assert_eq!(strip_rs("let nl = '\\n'; // c"), "let nl = '\\n';");
    assert_eq!(strip_rs("let q = '\\''; // c"), "let q = '\\'';");
    // URL `//` and `#` inside Python strings truncate (over-strip).
    assert_eq!(strip_py("url = 'https://x'  # note"), "url = 'https:");
    assert_eq!(
        strip_py("row = {'field_name': 1}  # note"),
        "row = {'field_name': 1}"
    );
}
#[test]
fn rust_lifetimes_not_mistaken_for_strings() {
    assert_eq!(
        strip_rs("let r: &'static str = f(); // secret_field"),
        "let r: &'static str = f();"
    );
    assert_eq!(
        strip_rs("fn scope<'a, 'b>(x: &'a str) { // secret_field"),
        "fn scope<'a, 'b>(x: &'a str) {"
    );
    assert_eq!(
        strip_rs("fn two<'a>(x: &'a str, y: &'a str) -> &'a str { // secret"),
        "fn two<'a>(x: &'a str, y: &'a str) -> &'a str {"
    );
}
#[test]
fn unterminated_quotes_fail_closed() {
    assert_eq!(strip_rs("let s = \"oops // secret_field"), "let s = \"oops");
    assert_eq!(strip_py("s = 'start of // secret_field"), "s = 'start of");
}
#[test]
fn python_comment_with_hash_quote_stripped() {
    assert_eq!(strip_py("x = 1  #\"secret_field\""), "x = 1");
    assert_eq!(strip_py("x = 1  #'secret_field'"), "x = 1");
    assert_eq!(strip_py("x = 1  #'x' secret_field"), "x = 1");
    assert_eq!(strip_py("x = 1  # it's a comment"), "x = 1");
}
#[test]
fn python_floor_division_over_strips_documented() {
    assert_eq!(strip_py("total = n // 2  # note"), "total = n");
    assert_eq!(strip_py("s = 'a // b'  # note"), "s = 'a");
}
#[test]
fn single_quote_pseudo_pairs_across_comments_fail_closed() {
    assert_eq!(
        strip_rs("let r: &'a str = f(); // don't expose secret_field"),
        "let r: &'a str = f();"
    );
    assert_eq!(
        strip_rs("let c = 'x'; // don't expose secret_field"),
        "let c = 'x';"
    );
    assert_eq!(
        strip_py("row = {'field_name': 1}  # don't expose secret_field"),
        "row = {'field_name': 1}"
    );
    assert_eq!(
        strip_rs("let r: &'a str = f(); # don't expose secret_field"),
        "let r: &'a str = f();"
    );
}
#[test]
fn latest_leak_regressions_fail_closed() {
    // Raw string ending in a backslash.
    assert_eq!(
        strip_rs("let path = r#\"C:\\\"#; // windows \"secret_field"),
        "let path = r"
    );
    // Ordinary string ending in a backslash.
    assert_eq!(
        strip_rs("let p = r\"C:\\\"; // windows \"secret_field"),
        "let p = r\"C:\\\";"
    );
    // Raw-string quote straddle.
    assert_eq!(
        strip_rs("let s = r#\"a\\\"#; // \"secret_field\""),
        "let s = r"
    );
    // Even-quote straddles across `//` and `#`.
    assert_eq!(strip_rs("x = \"oops // \"secret_field"), "x = \"oops");
    assert_eq!(strip_rs("x = \"a # \"secret_field"), "x = \"a");
    // `://` allowance with labels/apostrophe.
    assert_eq!(
        strip_rs("fn f() { 'a:// don't secret_field"),
        "fn f() { 'a:"
    );
    // `#[` / `#![` mid-line in Rust and line-leading in Python.
    assert_eq!(strip_rs("x = 1  #[secret_field]"), "x = 1");
    assert_eq!(strip_rs("x = 1  #![secret_field]"), "x = 1");
    assert_eq!(strip_py("#[secret_field]"), "");
}
