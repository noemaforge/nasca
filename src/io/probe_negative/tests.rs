use super::reads_as_ecma;

#[test]
fn patterns_with_another_meaning_here_are_skipped() {
    for same in [
        r"^[a-z0-9_-]+$",
        r"^[^\]\[]+$",
        r"\d{2}--&&",
        r"^(?:[0-9]+)$",
    ] {
        assert!(reads_as_ecma(same), "{same}");
    }
    for other in ["^[a-z&&~]+$", "[a--b]", "[[a-z]", "[]a]", "[^]]"] {
        assert!(!reads_as_ecma(other), "{other}");
    }
}
