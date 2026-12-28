use tempfile::tempdir;

use super::*;
use crate::core::citation::{SourceKind, VerifyResult, verify_element};

#[test]
fn citations_of_one_file_share_its_scan() {
    let dir = tempdir().expect("tempdir");
    let source = "/* it's */\nString label;\nString s = \"\"\"\nlabel\n\"\"\";\n// label\n";
    fs::write(dir.path().join("Node.java"), source).expect("source");
    let reader = CitationReader::new(dir.path()).expect("reader");
    let check = |line: u32| {
        let citation = Citation {
            file: "Node.java".into(),
            start_line: line,
            end_line: line,
            snippet: source.lines().nth(line as usize - 1).expect("line").into(),
        };
        let accepts = |text: &str, language: AnchorLanguage| {
            identifier_anchor_matches_in(text, "label", language)
        };
        reader
            .check(&citation, Some(&accepts), true)
            .facts
            .anchor_matches
    };
    assert!(check(2));
    let cached = reader.load_source("Node.java").expect("cached");
    let scan = cached.scanned.get().expect("scanned").as_ptr();
    assert!(!check(1) && !check(4) && !check(6));
    assert_eq!(cached.scanned.get().expect("scanned").as_ptr(), scan);
    for start in 1..=6 {
        for end in start..=6 {
            assert_eq!(
                cached.anchor_text(start, end),
                anchor_text_for_span(Path::new("Node.java"), source, start, end)
            );
        }
    }
}
#[test]
fn new_canonicalizes_repo_root() {
    let (dir, reader) = repo_with_file("main.rs", SAMPLE);
    let expected = fs::canonicalize(dir.path()).expect("canonicalize repo root");
    assert_eq!(reader.repo_root(), expected.as_path());
}
#[test]
fn new_rejects_missing_repo_root() {
    let dir = tempdir().expect("tempdir");
    let missing = dir.path().join("nope");
    assert!(matches!(
        CitationReader::new(&missing),
        Err(CitationError::RepoRootInvalid { .. })
    ));
}
#[test]
fn new_rejects_non_directory_repo_root() {
    let (dir, _reader) = repo_with_file("main.rs", SAMPLE);
    assert!(matches!(
        CitationReader::new(dir.path().join("main.rs")),
        Err(CitationError::RepoRootNotDirectory { .. })
    ));
}
#[test]
fn absolute_path_rejected() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let check = reader.verify_facts(&cite("/etc/passwd", 1, 1, "root:x:0:0"));
    assert!(!check.facts.file_exists);
    assert_eq!(
        check.failure,
        Some(CitationFailure::AbsolutePath {
            cited: "/etc/passwd".to_owned()
        })
    );
    assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
}
#[test]
fn parent_traversal_rejected() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    for cited in ["../secret.rs", "src/../main.rs", "a/b/../../c.rs"] {
        let check = reader.verify_facts(&cite(cited, 1, 1, "fn handler() {"));
        assert!(!check.facts.file_exists, "cited = {cited}");
        assert_eq!(
            check.failure,
            Some(CitationFailure::ParentTraversal {
                cited: cited.to_owned()
            }),
            "cited = {cited}"
        );
    }
}
#[test]
fn missing_file_is_file_missing() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let check = reader.verify_facts(&cite("gone.rs", 1, 1, "anything"));
    assert!(!check.facts.file_exists);
    assert_eq!(
        check.failure,
        Some(CitationFailure::FileMissing {
            cited: "gone.rs".to_owned()
        })
    );
    assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
}
#[test]
fn directory_is_not_a_regular_file() {
    let (_dir, reader) = repo_with_file("sub/nested.rs", SAMPLE);
    let check = reader.verify_facts(&cite("sub", 1, 1, "anything"));
    assert!(!check.facts.file_exists);
    assert!(matches!(
        check.failure,
        Some(CitationFailure::NotARegularFile { .. })
    ));
}
#[test]
fn empty_file_string_is_not_a_regular_file() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    // The empty path joins to the repo root directory itself.
    let check = reader.verify_facts(&cite("", 1, 1, "anything"));
    assert!(!check.facts.file_exists);
    assert!(matches!(
        check.failure,
        Some(CitationFailure::NotARegularFile { .. })
    ));
    assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
}
#[test]
fn dot_prefixed_relative_path_accepted() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let check = reader.verify_facts(&cite("./main.rs", 1, 1, "fn handler() {"));
    assert_eq!(check.facts, all_true());
    assert_eq!(check.failure, None);
}
#[test]
#[cfg(unix)]
fn escaping_symlink_rejected() {
    let parent = tempdir().expect("tempdir");
    let repo = parent.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    fs::write(parent.path().join("secret.rs"), "secret\n").expect("write secret");
    std::os::unix::fs::symlink("../secret.rs", repo.join("alias.rs")).expect("symlink");
    let reader = CitationReader::new(&repo).expect("new reader");

    let check = reader.verify_facts(&cite("alias.rs", 1, 1, "secret"));
    assert!(!check.facts.file_exists);
    assert_eq!(
        check.failure,
        Some(CitationFailure::EscapingSymlink {
            cited: "alias.rs".to_owned(),
            resolved: fs::canonicalize(parent.path().join("secret.rs")).expect("canonical")
        })
    );
    assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
}
#[test]
#[cfg(unix)]
fn in_repo_symlink_accepted() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    std::os::unix::fs::symlink("main.rs", _dir.path().join("alias.rs")).expect("symlink");

    let snippet = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
    let check = reader.verify_facts(&cite("alias.rs", 1, 4, snippet));
    assert_eq!(check.facts, all_true());
    assert_eq!(check.failure, None);
}
#[test]
#[cfg(unix)]
fn in_repo_symlinked_directory_accepted() {
    let (_dir, reader) = repo_with_file("real/nested.rs", SAMPLE);
    std::os::unix::fs::symlink("real", _dir.path().join("link")).expect("symlink");

    let check = reader.verify_facts(&cite("link/nested.rs", 1, 1, "fn handler() {"));
    assert_eq!(check.facts, all_true());
    assert_eq!(check.failure, None);
}
#[test]
#[cfg(unix)]
fn dangling_symlink_is_file_missing() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    std::os::unix::fs::symlink("gone.rs", _dir.path().join("dangling.rs")).expect("symlink");

    let check = reader.verify_facts(&cite("dangling.rs", 1, 1, "anything"));
    assert!(!check.facts.file_exists);
    assert_eq!(
        check.failure,
        Some(CitationFailure::FileMissing {
            cited: "dangling.rs".to_owned()
        })
    );
}
#[test]
#[cfg(unix)]
fn multi_hop_in_repo_symlink_chain_accepted() {
    let (_dir, reader) = repo_with_file("real.rs", SAMPLE);
    let root = _dir.path();
    std::os::unix::fs::symlink("real.rs", root.join("hop2.rs")).expect("symlink hop2");
    std::os::unix::fs::symlink("hop2.rs", root.join("hop1.rs")).expect("symlink hop1");

    let check = reader.verify_facts(&cite("hop1.rs", 1, 1, "fn handler() {"));
    assert_eq!(check.facts, all_true());
    assert_eq!(check.failure, None);
}
#[test]
#[cfg(unix)]
fn multi_hop_escaping_symlink_chain_rejected() {
    let parent = tempdir().expect("tempdir");
    let repo = parent.path().join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    fs::write(parent.path().join("secret.rs"), "secret\n").expect("write secret");
    std::os::unix::fs::symlink("../secret.rs", repo.join("hop2.rs")).expect("symlink hop2");
    std::os::unix::fs::symlink("hop2.rs", repo.join("hop1.rs")).expect("symlink hop1");
    let reader = CitationReader::new(&repo).expect("new reader");

    let check = reader.verify_facts(&cite("hop1.rs", 1, 1, "secret"));
    assert!(!check.facts.file_exists);
    assert!(matches!(
        check.failure,
        Some(CitationFailure::EscapingSymlink { .. })
    ));
    assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
}
#[test]
#[cfg(unix)]
fn symlink_loop_is_file_missing() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let root = _dir.path();
    std::os::unix::fs::symlink("loop_b.rs", root.join("loop_a.rs")).expect("symlink a");
    std::os::unix::fs::symlink("loop_a.rs", root.join("loop_b.rs")).expect("symlink b");

    let check = reader.verify_facts(&cite("loop_a.rs", 1, 1, "anything"));
    assert!(!check.facts.file_exists);
    assert_eq!(
        check.failure,
        Some(CitationFailure::FileMissing {
            cited: "loop_a.rs".to_owned()
        })
    );
    assert_eq!(check.drop_reason(), Some(DropReason::FileMissing));
}
#[test]
#[cfg(unix)]
fn unreadable_file_fails_closed_and_agrees_with_core() {
    use std::os::unix::fs::PermissionsExt;

    let (_dir, reader) = repo_with_file("locked.rs", SAMPLE);
    let path = _dir.path().join("locked.rs");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("chmod 000");
    // Root ignores permission bits; skip the assertion in that case.
    if fs::read(&path).is_ok() {
        return;
    }

    let check = reader.verify_facts(&cite("locked.rs", 1, 1, "fn handler() {"));
    assert!(!check.facts.file_exists);
    assert!(matches!(
        check.failure,
        Some(CitationFailure::UnreadableFile {
            kind: ErrorKind::PermissionDenied,
            ..
        })
    ));
    let reason = check.drop_reason();
    assert_eq!(reason, Some(DropReason::FileMissing));
    assert_eq!(
        verify_element(SourceKind::LlmDraft, check.facts),
        VerifyResult::Dropped(DropReason::FileMissing)
    );
    // Failure detail and core gate agree (debug_assert in drop_reason).
    assert_eq!(
        check.failure.as_ref().map(CitationFailure::drop_reason),
        reason
    );
}
#[test]
fn valid_citation_passes_rules_1_to_4() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let snippet = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
    let check = reader.verify_facts(&cite("main.rs", 1, 4, snippet));
    assert_eq!(check.facts, all_true());
    assert_eq!(check.failure, None);
    assert!(check.passed());
    assert_eq!(check.drop_reason(), None);
}
#[test]
fn start_line_zero_rejected() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let check = reader.verify_facts(&cite("main.rs", 0, 1, "fn handler() {"));
    assert!(check.facts.file_exists);
    assert!(!check.facts.range_valid);
    assert_eq!(
        check.failure,
        Some(CitationFailure::RangeInvalid {
            start_line: 0,
            end_line: 1,
            total_lines: 4,
        })
    );
}
#[test]
fn start_after_end_rejected() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let check = reader.verify_facts(&cite("main.rs", 3, 2, "anything"));
    assert!(!check.facts.range_valid);
    assert!(matches!(
        check.failure,
        Some(CitationFailure::RangeInvalid { total_lines: 4, .. })
    ));
}
#[test]
fn end_beyond_total_lines_rejected() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let check = reader.verify_facts(&cite("main.rs", 1, 5, "anything"));
    assert!(!check.facts.range_valid);
    assert!(matches!(
        check.failure,
        Some(CitationFailure::RangeInvalid {
            end_line: 5,
            total_lines: 4,
            ..
        })
    ));
    assert_eq!(check.drop_reason(), Some(DropReason::RangeInvalid));
}
#[test]
fn empty_file_has_no_citable_lines() {
    let (_dir, reader) = repo_with_file("empty.rs", "");
    let check = reader.verify_facts(&cite("empty.rs", 1, 1, ""));
    assert!(check.facts.file_exists);
    assert!(!check.facts.range_valid);
    assert!(matches!(
        check.failure,
        Some(CitationFailure::RangeInvalid { total_lines: 0, .. })
    ));
}
#[test]
fn extreme_line_numbers_rejected_without_overflow() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    for (start, end) in [
        (u32::MAX, u32::MAX),
        (1, 0),
        (0, 0),
        (0, u32::MAX),
        (u32::MAX, 0),
    ] {
        let check = reader.verify_facts(&cite("main.rs", start, end, "anything"));
        assert!(!check.facts.range_valid, "range {start}..={end}");
        assert!(
            matches!(check.failure, Some(CitationFailure::RangeInvalid { .. })),
            "range {start}..={end}"
        );
        assert_eq!(
            check.drop_reason(),
            Some(DropReason::RangeInvalid),
            "range {start}..={end}"
        );
    }
}
#[test]
fn span_diff_of_15_is_allowed() {
    let twenty_lines: String = (1..=20u32).map(|i| format!("L{i:02}\n")).collect();
    let (_dir, reader) = repo_with_file("big.rs", &twenty_lines);

    // Lines 5..=20: end - start = 15, exactly at the cap.
    let snippet: String = (5..=20u32)
        .map(|i| format!("L{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let check = reader.verify_facts(&cite("big.rs", 5, 20, &snippet));
    assert_eq!(check.facts, all_true());
    assert_eq!(check.failure, None);

    // Lines 1..=16: also a diff of 15.
    let snippet: String = (1..=16u32)
        .map(|i| format!("L{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let check = reader.verify_facts(&cite("big.rs", 1, 16, &snippet));
    assert_eq!(check.facts, all_true());
}
#[test]
fn span_diff_of_16_is_rejected() {
    let twenty_lines: String = (1..=20u32).map(|i| format!("L{i:02}\n")).collect();
    let (_dir, reader) = repo_with_file("big.rs", &twenty_lines);

    let snippet: String = (1..=17u32)
        .map(|i| format!("L{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let check = reader.verify_facts(&cite("big.rs", 1, 17, &snippet));
    assert!(check.facts.file_exists);
    assert!(check.facts.range_valid);
    assert!(!check.facts.span_within_cap);
    assert_eq!(
        check.failure,
        Some(CitationFailure::SpanTooWide {
            start_line: 1,
            end_line: 17,
            diff: 16,
        })
    );
    assert_eq!(check.drop_reason(), Some(DropReason::SpanTooWide));
}
#[test]
fn span_cap_constant_matches_blueprint() {
    assert_eq!(MAX_SPAN_LINE_DIFF, 15);
}
#[test]
fn trailing_whitespace_normalized() {
    let content = "fn a() {\n    let x = 1;   \n}\n";
    let (_dir, reader) = repo_with_file("main.rs", content);
    // Snippet omits the trailing spaces on line 2.
    let check = reader.verify_facts(&cite("main.rs", 1, 3, "fn a() {\n    let x = 1;\n}"));
    assert!(check.facts.snippet_matches);
    assert_eq!(check.failure, None);

    // Extra trailing whitespace in the snippet is also normalized away.
    let check = reader.verify_facts(&cite("main.rs", 1, 3, "fn a() {\t\n    let x = 1;  \n}\t"));
    assert!(check.facts.snippet_matches);
}
#[test]
fn crlf_file_matches_lf_snippet() {
    let content = "fn a() {\r\n    let x = 1;\r\n}\r\n";
    let (_dir, reader) = repo_with_file("main.rs", content);
    let check = reader.verify_facts(&cite("main.rs", 1, 3, "fn a() {\n    let x = 1;\n}"));
    assert_eq!(check.facts, all_true());
}
#[test]
fn snippet_final_newline_is_optional() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let with = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}\n";
    let without = "fn handler() {\n    let mode = \"fast\";\n    Json(mode)\n}";
    for snippet in [with, without] {
        let check = reader.verify_facts(&cite("main.rs", 1, 4, snippet));
        assert!(check.facts.snippet_matches, "snippet = {snippet:?}");
    }
}
#[test]
fn trailing_blank_line_in_snippet_is_strict() {
    let (_dir, reader) = repo_with_file("main.rs", "one\n\ntwo\n");
    // "one\n\n" cites lines 1..=2 (line 2 is blank) and must match.
    let check = reader.verify_facts(&cite("main.rs", 1, 2, "one\n\n"));
    assert!(check.facts.snippet_matches);

    // "one\n" cites only line 1 and must NOT match a two-line span.
    let check = reader.verify_facts(&cite("main.rs", 1, 2, "one\n"));
    assert!(!check.facts.snippet_matches);
    assert!(matches!(
        check.failure,
        Some(CitationFailure::SnippetMismatch {
            start_line: 1,
            end_line: 2,
        })
    ));
}
#[test]
fn snippet_mismatch_reported() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let check = reader.verify_facts(&cite("main.rs", 1, 4, "fn handler() {\n    Json(mode)\n}"));
    assert!(check.facts.file_exists);
    assert!(check.facts.range_valid);
    assert!(check.facts.span_within_cap);
    assert!(!check.facts.snippet_matches);
    assert_eq!(check.drop_reason(), Some(DropReason::SnippetMismatch));
}
#[test]
fn empty_snippet_never_matches() {
    let (_dir, reader) = repo_with_file("main.rs", SAMPLE);
    let check = reader.verify_facts(&cite("main.rs", 1, 1, ""));
    assert!(!check.facts.snippet_matches);
    assert!(matches!(
        check.failure,
        Some(CitationFailure::SnippetMismatch { .. })
    ));
}
#[test]
fn non_utf8_file_valid_span_still_matches() {
    let dir = tempdir().expect("tempdir");
    fs::write(dir.path().join("blob.rs"), b"let a = 1;\n\xFF\xFE\xFD\n").expect("write bytes");
    let reader = CitationReader::new(dir.path()).expect("new reader");

    // Reading is byte-oriented, so a UTF-8 span in a non-UTF-8 file works.
    let check = reader.verify_facts(&cite("blob.rs", 1, 1, "let a = 1;"));
    assert_eq!(check.facts, all_true());
    assert_eq!(check.failure, None);

    // A span containing invalid UTF-8 can never match a UTF-8 snippet,
    // and must fail cleanly rather than panic.
    let check = reader.verify_facts(&cite("blob.rs", 2, 2, "\u{FFFD}\u{FFFD}\u{FFFD}"));
    assert!(check.facts.file_exists);
    assert!(check.facts.range_valid);
    assert!(!check.facts.snippet_matches);
    assert!(matches!(
        check.failure,
        Some(CitationFailure::SnippetMismatch {
            start_line: 2,
            end_line: 2,
        })
    ));
}
