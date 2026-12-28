use super::*;

#[test]
fn method_names_are_whole_words_or_known_affixes() {
    for word in ["get", "GET", "Get", "GetMapping", "MapGet", "HttpGet"] {
        assert_eq!(method_of_word(word), method_id("GET"), "{word}");
    }
    for word in [
        "getNodes",
        "gEt",
        "Getter",
        "MapGetter",
        "forget",
        "mapget",
        "Map",
    ] {
        assert_eq!(method_of_word(word), None, "{word}");
    }
}

#[test]
fn labels_are_not_operators() {
    let kinds = |text: &str| tokenize(text, &[], "/", &["method"], false);
    assert_eq!(kinds("method = "), [Token::Label(Label::Method)]);
    assert_eq!(kinds("path:"), [Token::Label(Label::Path)]);
    assert_eq!(
        kinds("Route::get"),
        [Token::Word(None), Token::Scope, Token::Word(Some(0))]
    );
    assert_eq!(kinds("é => x").len(), 3);
    assert_eq!(kinds("[:get]")[1], Token::Word(Some(0)));
    assert_eq!(kinds("a->get")[1], Token::Scope);
    assert_eq!(kinds("a -> get").len(), 4);
}
