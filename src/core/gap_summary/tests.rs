use super::*;

#[test]
fn only_whole_tokens_are_rebased() {
    assert_eq!(rebase("/a/b", "/x", "/a/b/c").as_deref(), Some("/x/c"));
    assert_eq!(rebase("/a/b", "/x", "/a/b").as_deref(), Some("/x"));
    assert_eq!(rebase("/a/b", "/x", "/a/bc"), None);
    assert_eq!(rebase("/a/b", "/x", "/a"), None);
    // The base `/a/` ends in an empty token.
    assert_eq!(rebase("/a/", "/x", "/a/b"), None);
    assert_eq!(rebase("/a/", "/x", "/a//b").as_deref(), Some("/x/b"));
}
