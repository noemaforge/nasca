use super::*;

#[test]
fn brace_expansion_matches_home_assistant_include_example() {
    let pattern = GlobPattern::new(
        "homeassistant/components/{api,history,logbook,config,calendar,camera,intent,search}/**",
    );
    assert!(pattern.matches_path("homeassistant/components/api/__init__.py"));
    assert!(pattern.matches_path("homeassistant/components/history/util.py"));
    assert!(pattern.matches_path("homeassistant/components/camera/views.py"));
    assert!(pattern.matches_path("homeassistant/components/search/__init__.py"));
    assert!(!pattern.matches_path("homeassistant/components/light/__init__.py"));
    assert!(!pattern.matches_path("homeassistant/components/apis/__init__.py"));
    assert!(!pattern.matches_path("homeassistant/helpers/__init__.py"));
}

#[test]
fn nested_braces_expand() {
    let pattern = GlobPattern::new("a/{b,c/{d,e}}/f.py");
    assert!(pattern.matches_path("a/b/f.py"));
    assert!(pattern.matches_path("a/c/d/f.py"));
    assert!(pattern.matches_path("a/c/e/f.py"));
    assert!(!pattern.matches_path("a/c/f.py"));
    assert!(!pattern.matches_path("a/d/f.py"));
}

#[test]
fn single_alternative_braces_expand_like_plain_segment() {
    let pattern = GlobPattern::new("homeassistant/{api}/**");
    assert!(pattern.matches_path("homeassistant/api/view.py"));
    assert!(!pattern.matches_path("homeassistant/history/view.py"));
}

#[test]
fn double_star_matches_zero_or_more_segments() {
    let pattern = GlobPattern::new("src/**");
    assert!(pattern.matches_path("src/main.rs"));
    assert!(pattern.matches_path("src/a/b/c.rs"));
    // `**` also matches zero segments, so the directory itself matches.
    assert!(pattern.matches_path("src"));
    assert!(!pattern.matches_path("tests/main.rs"));

    let middle = GlobPattern::new("a/**/b");
    assert!(middle.matches_path("a/b"));
    assert!(middle.matches_path("a/x/b"));
    assert!(middle.matches_path("a/x/y/b"));
    assert!(!middle.matches_path("a/x/c"));

    let leading = GlobPattern::new("**/*.rs");
    assert!(leading.matches_path("main.rs"));
    assert!(leading.matches_path("src/adapters/mod.rs"));
    assert!(!leading.matches_path("src/adapters/mod.py"));
}

#[test]
fn single_star_stays_within_one_segment() {
    let pattern = GlobPattern::new("*.rs");
    assert!(pattern.matches_path("main.rs"));
    assert!(!pattern.matches_path("src/main.rs"));

    let nested = GlobPattern::new("src/*/mod.rs");
    assert!(nested.matches_path("src/adapters/mod.rs"));
    assert!(!nested.matches_path("src/a/b/mod.rs"));

    let suffix = GlobPattern::new("src/*.rs");
    assert!(suffix.matches_path("src/lib.rs"));
    assert!(!suffix.matches_path("src/adapters/mod.rs"));
}

#[test]
fn question_mark_matches_exactly_one_character() {
    let pattern = GlobPattern::new("src/?.rs");
    assert!(pattern.matches_path("src/a.rs"));
    assert!(!pattern.matches_path("src/ab.rs"));
    assert!(!pattern.matches_path("src/.rs"));

    let two = GlobPattern::new("src/??.rs");
    assert!(two.matches_path("src/ab.rs"));
    assert!(!two.matches_path("src/a.rs"));
}

#[test]
fn character_classes_match_and_negate() {
    let set = GlobPattern::new("src/[ma]ain.rs");
    assert!(set.matches_path("src/main.rs"));
    assert!(set.matches_path("src/aain.rs"));
    assert!(!set.matches_path("src/rain.rs"));

    let range = GlobPattern::new("src/[a-z]ain.rs");
    assert!(range.matches_path("src/main.rs"));
    assert!(!range.matches_path("src/9ain.rs"));

    let negated = GlobPattern::new("src/[!x]ain.rs");
    assert!(negated.matches_path("src/main.rs"));
    assert!(!negated.matches_path("src/xain.rs"));

    let caret_negated = GlobPattern::new("src/[^x]ain.rs");
    assert!(caret_negated.matches_path("src/main.rs"));
    assert!(!caret_negated.matches_path("src/xain.rs"));

    // Unterminated class is a literal `[`.
    let literal = GlobPattern::new("src/[ain.rs");
    assert!(literal.matches_path("src/[ain.rs"));
    assert!(!literal.matches_path("src/main.rs"));
}

#[test]
fn path_and_pattern_normalization() {
    let pattern = GlobPattern::new("./src/**");
    assert!(pattern.matches_path("src/main.rs"));
    assert!(pattern.matches_path("./src/main.rs"));
    assert!(pattern.matches_path("src\\adapters\\mod.rs"));

    let slashed = GlobPattern::new("/src/**/");
    assert!(slashed.matches_path("/src/lib.rs"));

    let trailing = GlobPattern::new("src/");
    assert!(trailing.matches_path("src"));
    assert!(!trailing.matches_path("src/lib.rs"));
}

#[test]
fn leading_dot_slash_with_root_is_normalized() {
    let pattern = GlobPattern::new("/./src/**");
    assert!(pattern.matches_path("src/a.rs"));
    assert!(pattern.matches_path("/./src/a.rs"));
    assert!(pattern.matches_path("./src/a.rs"));
    assert!(!pattern.matches_path("tests/a.rs"));

    let exact = GlobPattern::new("/./src/a.rs");
    assert!(exact.matches_path("src/a.rs"));
    assert!(exact.matches_path("/./src/a.rs"));
    assert!(exact.matches_path("./src/a.rs"));
    assert!(!exact.matches_path("src/b.rs"));

    let repeated = GlobPattern::new("././src/**");
    assert!(repeated.matches_path("src/a.rs"));

    let interior = GlobPattern::new("src/./**");
    assert!(interior.matches_path("src/a.rs"));
    assert!(GlobPattern::new("src/**").matches_path("src/./a.rs"));
}

#[test]
fn empty_pattern_or_path_fails_closed() {
    assert!(!GlobPattern::new("").matches_path("src/lib.rs"));
    assert!(!GlobPattern::new("**").matches_path(""));
    assert!(!GlobPattern::new("").matches_path(""));
    assert!(!GlobPattern::new("/").matches_path("/"));
}

#[test]
fn escaped_brace_is_literal() {
    let pattern = GlobPattern::new("a/\\{b,c\\}/d");
    assert!(pattern.matches_path("a/{b,c}/d"));
    assert!(!pattern.matches_path("a/b/d"));
}

#[test]
fn pathological_brace_expansion_fails_closed() {
    // 2^15 = 32768 alternatives exceeds the cap.
    let pattern = format!("{}/x.py", "{a,b}".repeat(15));
    assert!(!glob_pattern_matches(&pattern, "aaaaaaaaaaaaaaa/x.py"));
    // Below the cap still works.
    let small = format!("{}/x.py", "{a,b}".repeat(4));
    assert!(glob_pattern_matches(&small, "abab/x.py"));
}

#[test]
fn glob_pattern_conversions_and_accessors() {
    let from_str: GlobPattern = "src/**".into();
    let from_string: GlobPattern = String::from("src/**").into();
    assert_eq!(from_str, from_string);
    assert_eq!(from_str.as_str(), "src/**");
    assert_eq!(from_str.0, "src/**");
    assert!(from_str.matches_path("src/lib.rs"));
}
