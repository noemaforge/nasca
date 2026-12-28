use super::*;

#[test]
fn git_messages_are_bounded_with_ellipsis() {
    let short = "short".to_owned();
    assert_eq!(bound_git_message(short.clone()), short);
    let long = "x".repeat(2000);
    let bounded = bound_git_message(long);
    assert_eq!(bounded.chars().count(), 513);
    assert!(bounded.ends_with('…'));
}

#[test]
fn blob_lookup_clone_shares_backing_storage() {
    let lookup = BlobLookup::Blob(Arc::from(vec![1u8, 2, 3]));
    let cloned = lookup.clone();
    let (BlobLookup::Blob(left), BlobLookup::Blob(right)) = (lookup, cloned) else {
        panic!("expected blob variants");
    };
    assert!(Arc::ptr_eq(&left, &right));
}

#[test]
fn symbol_validation_requires_a_letter_or_underscore() {
    assert!(is_valid_symbol("foo"));
    assert!(is_valid_symbol("foo_2"));
    assert!(is_valid_symbol("_private"));
    assert!(is_valid_symbol("_"));
    assert!(is_valid_symbol("café2"));
    assert!(!is_valid_symbol("123"));
    assert!(!is_valid_symbol(""));
    assert!(!is_valid_symbol("two words"));
    assert!(!is_valid_symbol("a-b"));
}

#[test]
fn ls_tree_parser_reads_optional_size_column() {
    let plain = parse_ls_tree(b"100644 blob abc123\tpath/a.rs\0");
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].size, None);
    let sized = parse_ls_tree(b"100644 blob abc123     17\tpath/a.rs\0");
    assert_eq!(sized.len(), 1);
    assert_eq!(sized[0].size, Some(17));
    let gitlink = parse_ls_tree(b"160000 commit abc123 -\tsub\0");
    assert_eq!(gitlink.len(), 1);
    assert_eq!(gitlink[0].size, None);
}

#[test]
fn batch_reader_preserves_exact_blob_bytes() {
    let mut response = io::Cursor::new(b"abc blob 5\na\0\xffb\n\nempty blob 0\n\n".to_vec());
    let content = read_batch_blob(&mut response, "abc", 5)
        .expect("valid batch response")
        .expect("blob within limit");
    assert_eq!(content, b"a\0\xffb\n");
    let empty = read_batch_blob(&mut response, "empty", 5)
        .expect("valid empty batch response")
        .expect("empty blob within limit");
    assert!(empty.is_empty());
}

#[test]
fn batch_reader_drains_oversize_blob_without_losing_alignment() {
    let mut response = io::Cursor::new(b"abc blob 5\n12345\ndef blob 1\nx\n".to_vec());
    assert_eq!(
        read_batch_blob(&mut response, "abc", 4).expect("oversize response"),
        None
    );
    assert_eq!(
        read_batch_blob(&mut response, "def", 4).expect("next response"),
        Some(b"x".to_vec())
    );
}

#[test]
fn relocation_limit_zero_is_clamped_for_library_callers() {
    let options = VerifyCitationsOptions::new("claims.json", None).with_relocation_limit(0);
    assert_eq!(options.relocation_limit, 1);
    let explicit = VerifyCitationsOptions::new("claims.json", None).with_relocation_limit(7);
    assert_eq!(explicit.relocation_limit, 7);
}

#[test]
fn rename_status_parser_accepts_git_statuses_and_empty_output() {
    assert!(parse_rename_status(b"").expect("empty output").is_empty());
    let parsed = parse_rename_status(
        b"R100\0old.rs\0new.rs\0C100\0copy_src.rs\0copy_dst.rs\0A\0added.rs\0D\0deleted.rs\0M\0modified.rs\0T\0type.rs\0",
    )
    .expect("valid status records");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed.get("old.rs").map(String::as_str), Some("new.rs"));
    assert!(!parsed.contains_key("copy_src.rs"));
    let bare = parse_rename_status(b"R\0old.rs\0new.rs\0").expect("bare R score");
    assert_eq!(bare.get("old.rs").map(String::as_str), Some("new.rs"));
}

#[test]
fn rename_status_parser_rejects_truncated_and_unknown_records() {
    let cases: &[(&[u8], &str)] = &[
        (b"R100\0old.rs\0", "truncated R"),
        (b"R100\0old.rs\0new.rs\0C100\0a.rs\0", "truncated C"),
        (b"R100\0old.rs", "missing NUL"),
        (b"R100\0old.rs\0new.rs", "missing NUL terminator"),
        (b"X\0path.rs\0", "unknown status"),
        (b"Rbad\0old.rs\0new.rs\0", "unexpected status"),
        (b"M100\0path.rs\0", "unexpected status"),
        (b"M\0\0", "truncated M"),
        (b"R100\0old.rs\0\0new.rs\0", "truncated R"),
        (b"\0", "empty status"),
    ];
    for (input, expected) in cases {
        let error = parse_rename_status(input)
            .expect_err("malformed rename status must fail")
            .to_string();
        assert!(
            error.contains(expected),
            "expected {expected:?} in error {error:?} for input {input:?}"
        );
    }
}

#[test]
fn batch_reader_rejects_missing_truncated_and_malformed_responses() {
    let cases: Vec<(&[u8], &str)> = vec![
        (b"abc missing\n", "missing"),
        (b"abc blob 4\nab", "truncated"),
        (b"abc blob 1\nx!", "terminator"),
        (b"def blob 1\nx\n", "does not match"),
        (b"abc tree 1\nx\n", "unexpected type"),
        (b"abc blob nope\n", "invalid blob size"),
        (b"\xff\n", "not UTF-8"),
    ];
    for (response, expected) in cases {
        let mut response = io::Cursor::new(response);
        let error = read_batch_blob(&mut response, "abc", 16)
            .expect_err("malformed response must fail")
            .to_string();
        assert!(
            error.contains(expected),
            "expected {expected:?} in error {error:?}"
        );
    }

    let mut long_header = io::Cursor::new(vec![b'a'; MAX_BATCH_HEADER_BYTES + 1]);
    let error = read_batch_blob(&mut long_header, "abc", 16)
        .expect_err("unterminated long header must fail")
        .to_string();
    assert!(error.contains("too long"), "{error}");
}
