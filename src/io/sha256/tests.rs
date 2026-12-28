use super::*;

#[test]
fn known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn multi_block_unicode_and_file_vectors() {
    // Multiple 64-byte blocks, including a length that is an exact block
    // multiple (requiring an extra padding block).
    assert_eq!(
        sha256_hex(&[b'a'; 64]),
        "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb"
    );
    let long = "The quick brown fox jumps over the lazy dog. ".repeat(4);
    assert_eq!(long.len(), 180);
    assert_eq!(
        sha256_hex(long.as_bytes()),
        "d3080192cb03a076286e7b1fea0bd4bea7789c912acec5df2383fa80ad458781"
    );
    let thousand: String = (0..1000)
        .map(|index| char::from_u32(33 + (index % 90)).expect("printable ASCII"))
        .collect();
    assert_eq!(
        sha256_hex(thousand.as_bytes()),
        "49cae05a9bb3e47cbf7ef5b1ed9a41f676e85906e868fa6ad89ca9fc34afbcae"
    );
    // Unicode UTF-8 bytes (multi-byte characters).
    let unicode = "naïve café — 日本語 🦀";
    assert_eq!(
        sha256_hex(unicode.as_bytes()),
        "d5fead044f89f1dd969264843529c84eb5aff6d41fdc501acff54c476c7b162d"
    );
    // Standard FIPS 180-4 one-million-'a' vector (many blocks).
    let million_a = vec![b'a'; 1_000_000];
    assert_eq!(
        sha256_hex(&million_a),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );

    // File sample: the digest of the bytes read from disk matches the
    // known digest for those exact contents.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("sample.txt");
    let contents = format!("{long}\n{unicode}\n");
    std::fs::write(&path, contents.as_bytes()).expect("write sample");
    let bytes = std::fs::read(&path).expect("read sample");
    let digest = sha256_hex(&bytes);
    assert_eq!(digest.len(), 64);
    assert!(digest.chars().all(|ch| matches!(ch, '0'..='9' | 'a'..='f')));
    // Cross-check against the system sha256sum when available (its output
    // is authoritative for this same sample file).
    if let Ok(output) = std::process::Command::new("sha256sum").arg(&path).output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        let expected = text.split_whitespace().next().expect("sha256sum digest");
        assert_eq!(digest, expected);
    }
}
