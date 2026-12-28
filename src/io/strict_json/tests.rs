use super::*;

#[test]
fn canonical_form_is_sorted_compact_and_escaped() {
    let value =
        parse(b"{ \"b\": [1, -2, 1.5, null, true],\n \"a\": {\"z\": \"\\u00e9\\n\", \"y\": {}} }")
            .expect("parse");
    assert_eq!(
        canonical(&value),
        "{\"a\":{\"y\":{},\"z\":\"\u{e9}\\n\"},\"b\":[1,-2,1.5,null,true]}"
    );
}

#[test]
fn repeated_keys_and_trailing_text_are_refused() {
    for text in [
        "{\"a\":1,\"a\":1}",
        "[{\"b\":{\"a\":1,\"\\u0061\":2}}]",
        "{} {}",
        "{",
    ] {
        assert!(parse(text.as_bytes()).is_err(), "{text}");
    }
}
