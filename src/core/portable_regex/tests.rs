use super::is_portable_pattern;

#[test]
fn patterns_that_compile_everywhere_are_kept() {
    for pattern in [
        "",
        "^[a-z]+$",
        r"^\(?\d{3}\)?-\d{4}$",
        "[(?]",
        r"^[\w.-]+@(?:[\w-]+\.)+[a-z]{2,4}$",
        r"[a\-z\]\b]",
        "[a-z-9]",
        "[-a]",
        "[^-]",
        r"^(?=a)(?!b)(?<=c)(?<!d)x*?y{2}z{2,}?$",
        r"\bfoo\B|bar",
        r"\x41\u0041[\x41-\x5a]\0",
        r"^\p{L}\P{Lu}$",
        "(a|b)+",
        "é",
    ] {
        assert!(is_portable_pattern(pattern), "{pattern}");
    }
}

#[test]
fn patterns_that_may_not_compile_are_refused() {
    for pattern in [
        r"^\d{3}\-\d{4}$",
        r"[\w-\.]",
        r"[a-\d]",
        "[z-a]",
        r"^\pL+$",
        r"^\p{Greek}$",
        r"\x{41}",
        r"\x4",
        r"\u12",
        r"\ud800",
        "[[:alpha:]]",
        "[]a]",
        "[^]a]",
        "[a",
        "a++",
        "a**",
        "a{2}{3}",
        "{a}",
        "a{",
        "a{,2}",
        "a{3,2}",
        "a{99999999999}",
        "a}",
        "a]",
        r"\1",
        r"\01",
        r"\k<a>",
        r"\cA",
        r"^a\Z",
        r"\A",
        r"\_",
        "(?P<a>x)",
        "(?<a>x)",
        "(?i)a",
        "(?>a)",
        "(?=a)*",
        "(a",
        "a)",
        "*a",
        "^*",
        r"\b+",
        "(*a)",
        "|+",
        "a\\",
    ] {
        assert!(!is_portable_pattern(pattern), "{pattern}");
    }
}
