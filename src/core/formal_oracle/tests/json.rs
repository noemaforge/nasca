use super::*;
pub(super) fn expect_object<'a>(
    value: &'a Value,
    what: &str,
) -> &'a serde_json::Map<String, Value> {
    value
        .as_object()
        .unwrap_or_else(|| panic!("expected {what} to be a JSON object, got {value}"))
}
pub(super) fn get<'a>(
    object: &'a serde_json::Map<String, Value>,
    key: &str,
    what: &str,
) -> &'a Value {
    object
        .get(key)
        .unwrap_or_else(|| panic!("missing field {key:?} in {what}: {object:?}"))
}
pub(super) fn expect_array<'a>(value: &'a Value, what: &str) -> &'a Vec<Value> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("expected {what} to be a JSON array, got {value}"))
}
pub(super) fn expect_str<'a>(value: &'a Value, what: &str) -> &'a str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("expected {what} to be a JSON string, got {value}"))
}
pub(super) fn expect_bool(value: &Value, what: &str) -> bool {
    value
        .as_bool()
        .unwrap_or_else(|| panic!("expected {what} to be a JSON bool, got {value}"))
}
pub(super) fn expect_u64(value: &Value, what: &str) -> u64 {
    value
        .as_u64()
        .unwrap_or_else(|| panic!("expected {what} to be an unsigned integer, got {value}"))
}
pub(super) fn parse_opt_u64(value: &Value, what: &str) -> Option<u64> {
    if value.is_null() {
        None
    } else {
        Some(expect_u64(value, what))
    }
}
pub(super) fn parse_vec<T>(
    value: &Value,
    what: &str,
    mut parse: impl FnMut(&Value) -> T,
) -> Vec<T> {
    expect_array(value, what).iter().map(&mut parse).collect()
}
pub(super) fn parse_strings(value: &Value) -> Vec<String> {
    parse_vec(value, "Security strings", |text| {
        expect_str(text, "Security string").to_owned()
    })
}
pub(super) fn parse_u64s(value: &Value) -> Vec<u64> {
    parse_vec(value, "Bundle pointers", |item| {
        expect_u64(item, "Bundle pointer")
    })
}
pub(super) fn parse_usize(value: &Value, what: &str) -> usize {
    usize::try_from(expect_u64(value, what)).expect("number fits")
}
pub(super) fn parse_nullable_u64(value: &Value, context: &str) -> Option<u64> {
    (!value.is_null()).then(|| expect_u64(value, context))
}
pub(super) fn parse_opt_string(value: &Value) -> Option<String> {
    (!value.is_null()).then(|| expect_str(value, "Option String").to_owned())
}
pub(super) fn parse_opt_nat(value: &Value, what: &str) -> Option<u64> {
    if value.is_null() {
        None
    } else {
        Some(expect_u64(value, what))
    }
}
pub(super) fn parse_opt_nat_list(value: &Value, what: &str) -> Vec<Option<u64>> {
    parse_vec(value, what, |item| parse_opt_nat(item, what))
}
pub(super) fn parse_u64_list(value: &Value, what: &str) -> Vec<u64> {
    parse_vec(value, what, |item| expect_u64(item, what))
}
pub(super) fn encode_opt_nat(value: Option<u64>) -> Value {
    value.map_or(Value::Null, |item| json!(item))
}
pub(super) fn encode_opt_nat_list(values: &[Option<u64>]) -> Value {
    json!(
        values
            .iter()
            .copied()
            .map(encode_opt_nat)
            .collect::<Vec<_>>()
    )
}
pub(super) fn encode_opt_pointer(pointer: Option<Pointer>) -> Value {
    pointer.map_or(Value::Null, |value| json!(value))
}
