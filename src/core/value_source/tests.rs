use super::*;
use crate::core::fragment::Constraint;
use crate::io::citation_reader::{
    AnchorLanguage, AnchorRules, AnchorTarget, anchor_language, constraint_source,
    strip_comments_in,
};
use Bound::{ExclusiveMinimum, MaxItems, MaxLength, Maximum, MinLength, Minimum};

fn anchors(file: &str, text: &str, names: &[&str], constraint: Constraint) -> bool {
    let target = AnchorTarget::Constraint {
        constraint,
        names: names.iter().map(|name| (*name).to_owned()).collect(),
    };
    let language = anchor_language(std::path::Path::new(file));
    let text = match language {
        AnchorLanguage::Rust | AnchorLanguage::Python => constraint_source(text, language),
        _ => strip_comments_in(text, language),
    };
    let kind = crate::core::evidence::ElementKind::RequestField;
    AnchorRules::empty().matches_in(kind, &target, &text, language)
}

fn text(file: &str, source: &str, value: &str) -> bool {
    let value = EnumValue::Text(value.to_owned());
    anchors(file, source, &["kind"], Constraint::Value(value))
}

fn bound(file: &str, source: &str, bound: Bound, value: &str) -> bool {
    let value = serde_json::from_str(value).expect("a number");
    anchors(file, source, &["limit"], Constraint::Bound(bound, value))
}

#[test]
fn numbers_have_one_spelling() {
    for same in [
        "1", "1.0", "10e-1", "0x1", "1_u32", "1L", "1.0f", "0.1E1", "+1",
    ] {
        assert_eq!(canonical_number(same).as_deref(), Some("1e0"), "{same}");
    }
    assert_eq!(canonical_number("-0.50").as_deref(), Some("-5e-1"));
    assert_eq!(canonical_number("0.00").as_deref(), Some("0"));
    for no in ["", "-", "x1", "10s", "1.2.3", "."] {
        assert_eq!(canonical_number(no), None, "{no}");
    }
}

#[test]
fn literals_show_their_text_and_nothing_else() {
    assert!(text("a.ts", "type Kind = 'fast' | \"slow\"", "slow"));
    assert!(text("a.py", "kind: Literal[\"a\", \"b\"] = \"a\"", "b"));
    assert!(text("a.py", "FAST = \"Extreme Speed\"", "Extreme Speed"));
    assert!(!text("a.py", "FAST = \"Extreme Speed\"", "FAST"));
    assert!(!text("a.py", "FAST = \"Extreme Speed\"", "Extreme"));
    assert!(!text("a.ts", "const k = `a${b}`", "a${b}"));
    assert!(!text("a.py", "k = f\"a{b}\"", "a{b}"));
    assert!(text("a.go", "const V1 Version = \"1.0\"", "1.0"));
    assert!(text("a.rb", "inclusion: { in: %w[red green] }", "green"));
    assert!(text("a.rb", "KINDS = [:fast, :slow]", "slow"));
    assert!(text("a.py", "K = \"caf\\u00e9\"", "café"));
}

#[test]
fn rust_variants_follow_serde() {
    let all = "#[serde(rename_all = \"snake_case\")]\npub enum Kind { InTransit, Done = 3 }";
    assert!(text("a.rs", all, "in_transit"));
    assert!(text("a.rs", all, "done"));
    assert!(!text("a.rs", all, "InTransit"));
    assert!(!text("a.rs", all, "Kind"));
    assert!(text("a.rs", "InTransit,", "inTransit"));
    assert!(text("a.rs", "InTransit,", "InTransit"));
    assert!(!text(
        "a.rs",
        "#[serde(rename = \"x\")]\nInTransit,",
        "InTransit"
    ));
    assert!(text("a.rs", "#[serde(rename = \"x\")]\nInTransit,", "x"));
    assert!(!text("a.rs", "#[serde(skip)]\nHidden,", "Hidden"));
    assert!(!text("a.rs", "Moved(u8),", "Moved"));
    // The rule of another crate says nothing.
    let sqlx = "#[sqlx(rename_all = \"lowercase\")]\nenum Kind { Fast }";
    assert!(text("a.rs", sqlx, "Fast"));
    // A field is no variant.
    assert!(!text("a.rs", "pub status: Status,", "Status"));
}

#[test]
fn members_of_other_languages() {
    let strings = "class Kind(StrEnum):\n    FAST = auto()";
    assert!(text("a.py", strings, "fast"));
    assert!(!text("a.py", strings, "FAST"));
    assert!(!text(
        "a.py",
        "class Kind(Enum):\n    FAST = auto()",
        "fast"
    ));
    assert!(!text("a.py", "FAST = auto()", "fast"));
    assert!(text("A.java", "enum Kind { FAST, SLOW; int x; }", "SLOW"));
    assert!(!text("A.java", "enum Kind { FAST, SLOW; int x; }", "x"));
    let json_value = "enum Kind { FAST(\"f\"); @JsonValue String v; }";
    assert!(text("A.java", json_value, "f"));
    assert!(!text("A.java", json_value, "FAST"));
    assert!(!text("A.kt", "@SerialName(\"f\") FAST,", "FAST"));
    assert!(text(
        "A.kt",
        "enum class Kind(val v: Int) { FAST(1), SLOW(2) }",
        "SLOW"
    ));
    assert!(text("a.cs", "enum Kind { Active = 1, Gone = 2 }", "Active"));
    assert!(!text(
        "a.cs",
        "[EnumMember(Value = \"gone\")] Gone,",
        "Gone"
    ));
    let swift = "enum Kind: String, Codable { case active, done = \"finished\" }";
    assert!(text("a.swift", swift, "active"));
    assert!(text("a.swift", swift, "finished"));
    assert!(!text("a.swift", swift, "done"));
    assert!(!text("a.swift", "enum Kind: Int { case active }", "active"));
    assert!(!text("a.ts", "enum Kind { Fast, Slow }", "Fast"));
}

#[test]
fn labels_say_what_a_number_is() {
    let query = "limit: Annotated[int, Query(ge=1, le=100)] = 10";
    assert!(bound("a.py", query, Minimum, "1"));
    assert!(bound("a.py", query, Maximum, "100"));
    assert!(!bound("a.py", query, Maximum, "1"));
    assert!(!bound("a.py", query, Maximum, "10"));
    assert!(!bound("a.py", "limit: int = Query(10, gt=0)", Minimum, "0"));
    assert!(bound(
        "a.py",
        "limit: int = Query(10, gt=0)",
        ExclusiveMinimum,
        "0"
    ));
    assert!(!bound(
        "a.py",
        "limit: int = Query(10, gt=0)",
        Maximum,
        "10"
    ));
    assert!(bound("a.py", "x: int = Field(ge=-5)", Minimum, "-5"));
    assert!(bound(
        "a.py",
        "price = Field(ge=Decimal(\"0.01\"))",
        Minimum,
        "0.01"
    ));
    assert!(bound(
        "a.ts",
        "limit: z.number().min(1).max(100).default(20)",
        Maximum,
        "100"
    ));
    assert!(!bound(
        "a.ts",
        "limit: z.number().min(1).default(20)",
        Maximum,
        "20"
    ));
    assert!(bound(
        "a.ts",
        "if (limit < 1 || 100 < limit) fail()",
        Maximum,
        "100"
    ));
    assert!(bound(
        "a.rs",
        "if !(1..=100).contains(&limit) {",
        Maximum,
        "100"
    ));
    assert!(bound(
        "a.rs",
        "#[validate(range(min = 1, max = 100))]",
        Maximum,
        "100"
    ));
    assert!(bound(
        "A.java",
        "@Max(value = 100) int limit",
        Maximum,
        "100"
    ));
    assert!(bound(
        "A.java",
        "@DecimalMin(\"0.01\") BigDecimal x",
        Minimum,
        "0.01"
    ));
    assert!(bound(
        "A.java",
        "@Size(min = 2, max = 9) String s",
        MaxLength,
        "9"
    ));
    assert!(!bound(
        "A.java",
        "@Size(min = 2, max = 9) String s",
        MinLength,
        "9"
    ));
    assert!(bound(
        "a.cs",
        "[Range(1, 100)] public int Limit",
        Maximum,
        "100"
    ));
    assert!(!bound(
        "a.cs",
        "[Range(1, 100)] public int Limit",
        Maximum,
        "1"
    ));
    assert!(bound("a.json", "{\"maximum\": 100}", Maximum, "100"));
    assert!(!bound("a.json", "{\"default\": 100}", Maximum, "100"));
    assert!(!bound("a.php", "['default' => 100]", Maximum, "100"));
    assert!(bound("a.py", "MAX_PAGE = 100", Maximum, "100"));
}

#[test]
fn defaults_and_clamps_are_no_bounds() {
    for (file, source) in [
        ("a.py", "limit: int = 10"),
        ("a.py", "limit = int(args.get(\"limit\", 10))"),
        ("a.py", "limit = args.get(\"limit\") or 10"),
        ("a.py", "def f(size: int = Query(10, alias=\"limit\")):"),
        ("a.ts", "const limit = Number(req.query.limit) || 10"),
        ("a.ts", "limit: number = 10"),
        ("a.ts", "limit?: number = 10"),
        ("a.ts", "Math.min(limit, 10)"),
        ("a.rs", "q.limit.unwrap_or(10)"),
        ("a.rs", "q.limit.min(10)"),
        ("a.rs", "q.limit.clamp(1, 10)"),
        ("a.go", "limit := 10"),
        ("a.kt", "limit?.toInt() ?: 10"),
        ("a.cs", "[FromQuery(Name = \"limit\")] int size = 10"),
        ("a.java", "@RequestParam(\"limit\") int size = 10"),
    ] {
        assert!(!bound(file, source, Maximum, "10"), "{file}: {source}");
    }
}

#[test]
fn an_element_called_max_keeps_its_bound() {
    let max = |source: &str, value: &str| {
        let value = serde_json::from_str(value).expect("a number");
        anchors("a.py", source, &["max"], Constraint::Bound(Maximum, value))
    };
    assert!(max("max: int = Field(max=100)", "100"));
    assert!(!max("max: int = 100", "100"));
    assert!(!max("def f(max=100):", "100"));
}

#[test]
fn go_struct_tags_are_read() {
    let field = "Limit int `json:\"limit,default=20\" validate:\"min=1,max=100,oneof=5 10\"`";
    assert!(bound("a.go", field, Maximum, "100"));
    assert!(!bound("a.go", field, Maximum, "20"));
    assert!(!bound("a.go", field, Maximum, "1"));
    let five = Constraint::Value(EnumValue::Number(5.into()));
    assert!(anchors("a.go", field, &["limit"], five));
    let kind = "Kind string `validate:\"oneof=red 'light blue' 1\"`";
    assert!(text("a.go", kind, "red"));
    assert!(text("a.go", kind, "light blue"));
    assert!(text("a.go", kind, "1"));
    assert!(!text("a.go", kind, "light"));
    assert!(bound(
        "a.go",
        "Tags []string `binding:\"max=5\"`",
        MaxItems,
        "5"
    ));
}

#[test]
fn a_pattern_is_a_whole_literal() {
    let pattern = |file: &str, source: &str| {
        let pattern = Constraint::Pattern("^\\d+/x$".to_owned());
        anchors(file, source, &["id"], pattern)
    };
    assert!(pattern("a.py", "id: str = Field(pattern=r\"^\\d+/x$\")"));
    assert!(pattern("a.rs", "Regex::new(r\"^\\d+/x$\")"));
    assert!(pattern("a.rs", "Regex::new(r#\"^\\d+/x$\"#)"));
    assert!(pattern("a.ts", "z.string().regex(/^\\d+\\/x$/)"));
    assert!(pattern("a.ts", "new RegExp(\"^\\\\d+/x$\")"));
    assert!(pattern("a.go", "regexp.MustCompile(`^\\d+/x$`)"));
    assert!(!pattern("a.py", "Field(pattern=r\"^\\d+/xy$\")"));
}

#[test]
fn strings_and_attributes_are_read_in_full() {
    assert!(text("a.py", "RED = \"#ff0000\"  # not \"blue\"", "#ff0000"));
    assert!(!text("a.py", "RED = \"#ff0000\"  # not \"blue\"", "blue"));
    assert!(text("a.py", "B = 'http://b'", "http://b"));
    assert!(!text("a.py", "\"\"\"fast\"\"\"", "fast"));
    assert!(text("a.rs", "const A: &str = \"a//b\"; // \"c\"", "a//b"));
    assert!(!text("a.rs", "const A: &str = \"a//b\"; // \"c\"", "c"));
    assert!(!text("a.rs", "#[doc = \"fast\"]\nstruct A;", "fast"));
    let inline = "pub enum Kind { #[serde(rename = \"f\")] Fast, SlowOne }";
    assert!(text("a.rs", inline, "f"));
    assert!(!text("a.rs", inline, "Fast"));
    assert!(text("a.rs", "r#Type,", "Type"));
    assert!(bound(
        "a.rs",
        "#[garde(range(min = 1, max = 100))]",
        Minimum,
        "1"
    ));
    assert!(bound(
        "a.rs",
        "#[validate(length(max = 9))]",
        MaxLength,
        "9"
    ));
}

#[test]
fn words_near_a_number_exclude_it() {
    for (file, source, bound_of, value) in [
        ("a.py", "x: float = Field(ge=.5)", Minimum, "5"),
        (
            "a.cs",
            "[StringLength(100, MinimumLength = 6)]",
            MaxLength,
            "6",
        ),
        ("a.cs", "RuleFor(x => x.A).MaximumLength(9)", MinLength, "9"),
        (
            "a.cs",
            "public int Limit { get; set; } = 20;",
            Maximum,
            "20",
        ),
        ("a.py", "limit: int = Query(examples=[50])", Maximum, "50"),
        ("a.py", "DEFAULT_LIMIT = 10", Maximum, "10"),
        ("a.py", "limit = Int(load_default=20)", Maximum, "20"),
        ("a.py", "x: int = Field(le=1024 * 1024)", Maximum, "1024"),
        ("a.py", "raise HTTPException(400)", Maximum, "400"),
        ("a.ts", "const limit = parseInt(x, 10)", Maximum, "10"),
        ("a.ts", "z.number().catch(20)", Maximum, "20"),
        ("a.rs", "(1..100).contains(&limit)", Maximum, "100"),
        ("a.kt", "limit in 1 until 100", Maximum, "100"),
        (
            "A.java",
            "@DecimalMin(value = \"0.0\", inclusive = false)",
            Minimum,
            "0",
        ),
        ("A.java", "@DecimalMin(\"0.0\")", ExclusiveMinimum, "0"),
        (
            "a.go",
            "Tags []string `validate:\"max=5,dive,max=10\"`",
            MaxItems,
            "10",
        ),
    ] {
        assert!(!bound(file, source, bound_of, value), "{file}: {source}");
    }
    for (file, source, bound_of, value) in [
        ("a.py", "x: float = Field(ge=.5)", Minimum, "0.5"),
        (
            "a.cs",
            "[StringLength(100, MinimumLength = 6)]",
            MinLength,
            "6",
        ),
        (
            "a.cs",
            "[StringLength(100, MinimumLength = 6)]",
            MaxLength,
            "100",
        ),
        (
            "a.rs",
            "(1..100).contains(&limit)",
            Bound::ExclusiveMaximum,
            "100",
        ),
        (
            "A.java",
            "@DecimalMin(value = \"0.0\", inclusive = false)",
            ExclusiveMinimum,
            "0",
        ),
        (
            "a.go",
            "Tags []string `validate:\"max=5,dive,max=10\"`",
            MaxItems,
            "5",
        ),
        (
            "a.go",
            "Name string `validate:\"lte=100\"`",
            MaxLength,
            "100",
        ),
        (
            "a.go",
            "N int `description:\"Größe\" validate:\"max=7\"`",
            Maximum,
            "7",
        ),
        (
            "a.go",
            "N int `jsonschema:\"minimum=1,maximum=100\"`",
            Minimum,
            "1",
        ),
        (
            "a.rb",
            "length: { minimum: 2, maximum: 50 }",
            MaxLength,
            "50",
        ),
        (
            "a.php",
            "'limit' => 'integer|min:1|max:100'",
            Maximum,
            "100",
        ),
    ] {
        assert!(bound(file, source, bound_of, value), "{file}: {source}");
    }
}

#[test]
fn values_that_are_not_sent_or_not_allowed() {
    let json_value = "enum class Kind(@JsonValue val v: String) { FAST(\"fast\") }";
    assert!(!text("A.kt", json_value, "FAST"));
    assert!(text("A.kt", json_value, "fast"));
    assert!(!text("a.go", "K string `validate:\"ne=red\"`", "red"));
    assert!(!text("a.go", "K string `default:\"c\"`", "c"));
    assert!(!text("a.py", "K = 'a' 'b'", "a"));
    assert!(text("a.py", "K = 'a' 'b'", "ab"));
    assert!(text("a.py", "class K:\n    A = 'a'\n    'about a'", "a"));
    let own = "class K(StrEnum):\n    def _generate_next_value_(n, *a): return n\n    A = auto()";
    assert!(!text("a.py", own, "a"));
    for (file, source) in [
        ("a.rs", "    Fast,\n    Slow,\n}"),
        ("A.java", "    Fast,\n    Slow;\n}"),
        ("a.swift", "case `Slow`"),
        ("a.php", "'kind' => 'in:Fast,Slow'"),
    ] {
        assert!(text(file, source, "Slow"), "{file}: {source}");
    }
}

#[test]
fn flags_change_a_pattern() {
    let pattern = |file: &str, source: &str, pattern: &str| {
        anchors(
            file,
            source,
            &["id"],
            Constraint::Pattern(pattern.to_owned()),
        )
    };
    assert!(!pattern("a.ts", "z.string().regex(/^a$/i)", "^a$"));
    assert!(pattern("a.ts", "z.string().regex(/^a$/u)", "^a$"));
    assert!(!pattern("a.ts", "new RegExp(\"^a$\", \"i\")", "^a$"));
    assert!(!pattern("a.py", "re.compile(r\"^a$\", re.I)", "^a$"));
    assert!(pattern("a.py", "re.match(r\"^a$\", s)", "^a$"));
    assert!(pattern("a.py", "Field(pattern=r\"^#//\\d$\")", "^#//\\d$"));
    assert!(pattern("a.ts", "z.string().regex(/^a\\/b$/)", "^a\\/b$"));
    assert!(pattern("a.php", "'regex' => '/^a$/'", "^a$"));
    assert!(!pattern("a.php", "'regex' => '/^a$/i'", "^a$"));
}

#[test]
fn brackets_below_the_element_keep_their_bounds() {
    for (file, source, bound_of, value) in [
        (
            "a.ts",
            "limit: { type: Number, min: [1, 'small'], max: [100, 'big'] }",
            Minimum,
            "1",
        ),
        (
            "a.ts",
            "limit: { type: Number, min: [1, 'small'], max: [100, 'big'] }",
            Maximum,
            "100",
        ),
        (
            "a.ts",
            "limit: { validate: { len: [2, 10] } }",
            MaxLength,
            "10",
        ),
        (
            "a.ts",
            "limit: { validate: { len: { args: [2, 10] } } }",
            MaxLength,
            "10",
        ),
        (
            "a.ts",
            "limit: { validate: (v) => v >= 1 && v <= 100 }",
            Maximum,
            "100",
        ),
        (
            "a.py",
            "'limit': {'validator': lambda v: v <= 100}",
            Maximum,
            "100",
        ),
        (
            "a.rb",
            "limit: { inclusion: { in: 1..100 } }",
            Maximum,
            "100",
        ),
        (
            "a.php",
            "'limit' => ['type' => 'integer', 'range' => [1, 100]]",
            Maximum,
            "100",
        ),
        (
            "a.py",
            "if not -90 <= limit <= 90: raise ValueError",
            Minimum,
            "-90",
        ),
        ("a.py", "assert -90 <= limit <= 90", Minimum, "-90"),
        ("a.kt", "limit in -90.0..90.0", Minimum, "-90"),
        ("a.kt", "limit !in -90..90", Minimum, "-90"),
    ] {
        assert!(bound(file, source, bound_of, value), "{file}: {source}");
    }
    for (file, source, value) in [
        ("a.py", "limit: int = Query(examples=[50])", "50"),
        (
            "a.py",
            "limit: int = Query(openapi_examples={'a': {'value': 7}})",
            "7",
        ),
        ("a.py", "limit = [50]", "50"),
        ("a.py", "limit = DecimalField(max_digits=5)", "5"),
        ("a.py", "if offset -90 <= limit: pass", "-90"),
    ] {
        assert!(!bound(file, source, Maximum, value), "{file}: {source}");
        assert!(!bound(file, source, Minimum, value), "{file}: {source}");
    }
}

#[test]
fn a_flag_counts_anywhere_in_the_call() {
    let pattern = |file: &str, source: &str| {
        let id = Constraint::Pattern("^a$".to_owned());
        anchors(file, source, &["id"], id)
    };
    for (file, source) in [
        ("a.py", "re.compile(\n    r\"^a$\",\n    re.IGNORECASE,\n)"),
        ("a.py", "    r\"^a$\",\n    re.IGNORECASE,\n)"),
        ("a.py", "re.compile(\n    r\"^a$\",\n    flags=re.I,\n)"),
        ("a.py", "re.match(r\"^a$\", str(x), re.IGNORECASE)"),
        ("a.ts", "new RegExp(\n  \"^a$\",\n  \"i\",\n)"),
        ("a.kt", "Regex(\n  \"^a$\",\n  RegexOption.IGNORE_CASE,\n)"),
        (
            "A.java",
            "Pattern.compile(\n  \"^a$\",\n  Pattern.CASE_INSENSITIVE)",
        ),
        (
            "a.rs",
            "RegexBuilder::new(\"^a$\")\n    .size_limit(9)\n    .case_insensitive(true)",
        ),
        ("a.php", "'id' => 'required|regex:/^a$/i|max:3'"),
    ] {
        assert!(!pattern(file, source), "{file}: {source}");
    }
    for (file, source) in [
        (
            "a.py",
            "re.compile(\n    r\"^a$\",\n)\nre.compile(\"b\", re.I)",
        ),
        ("a.py", "Field(pattern=r\"\"\"^a$\"\"\")"),
        ("a.ts", "z.string().regex(/^a$/, 'mix')"),
        ("a.ts", "new RegExp(\"^a$\", \"u\")"),
        ("a.rs", "RegexBuilder::new(\"^a$\").case_insensitive(false)"),
        ("a.php", "'id' => 'required|regex:/^a$/|max:3'"),
    ] {
        assert!(pattern(file, source), "{file}: {source}");
    }
}

#[test]
fn conditional_attributes_count() {
    let source = "#[cfg_attr(feature = \"x\", derive(Debug), serde(rename = \"f\"))]\nFast,";
    assert!(text("a.rs", source, "f"));
    assert!(!text("a.rs", source, "x"));
    assert!(!text("a.rs", source, "Fast"));
    let wrapped = "#[cfg_attr(\n    feature = \"x\",\n    serde(rename = \"f\")\n)]\nFast,";
    assert!(text("a.rs", wrapped, "f"));
    assert!(!text("a.rs", wrapped, "Fast"));
    assert!(!text(
        "a.rs",
        "#[cfg_attr(feature = \"x\", doc = \"f\")]\nFast,",
        "f"
    ));
    assert!(text(
        "A.kt",
        "import a.b.JsonValue\nenum class K { FAST }",
        "FAST"
    ));
}

#[test]
fn lists_that_clamp_or_default_are_no_bounds() {
    for (file, source, value) in [
        ("a.rb", "limit = [params[:limit].to_i, 100].min", "100"),
        (
            "a.rb",
            "limit = [[params[:limit].to_i, 1].max, 100].min",
            "100",
        ),
        (
            "a.rb",
            "limit = [[params[:limit].to_i, 1].max, 100].min",
            "1",
        ),
        (
            "a.rb",
            "def limit\n  [params[:limit].to_i, 100].min\nend",
            "100",
        ),
        ("a.py", "limit = min([limit, 100])", "100"),
        ("a.py", "limit: list[int] = [10, 20]", "20"),
        ("a.ts", "limit: number[] = [10, 20]", "20"),
        ("a.ts", "limit: { type: Number, default: () => 20 }", "20"),
    ] {
        assert!(!bound(file, source, Maximum, value), "{file}: {source}");
        assert!(!bound(file, source, Minimum, value), "{file}: {source}");
    }
    let source = "limit: { min: [1, 'too small'], max: [100, 'too big'] }";
    assert!(bound("a.ts", source, Minimum, "1"));
    assert!(!bound("a.ts", source, Maximum, "1"));
    assert!(bound("a.ts", source, Maximum, "100"));
    assert!(!bound("a.ts", source, Minimum, "100"));
    let source = "limit: { minlength: [2, 'short'], maxlength: [10, 'long'] }";
    assert!(bound("a.ts", source, MinLength, "2"));
    assert!(!bound("a.ts", source, MaxLength, "2"));
    assert!(!bound("a.ts", source, MinLength, "10"));
    assert!(bound("a.ts", "limit: { len: [2, 10] }", MinLength, "2"));
    assert!(bound("a.ts", "limit: { len: [2, 10] }", MaxLength, "10"));
}

#[test]
fn rules_around_a_pattern_are_read() {
    let pattern = |file: &str, source: &str| {
        let id = Constraint::Pattern("^a$".to_owned());
        anchors(file, source, &["id"], id)
    };
    for (file, source) in [
        ("a.php", "'id' => 'not_regex:/^a$/'"),
        ("a.php", "'id' => ['not_regex:/^a$/']"),
        ("a.ts", "validator.matches(id, \"^a$\", \"i\")"),
        ("a.py", "re.compile(flags=re.I, pattern=r\"^a$\")"),
        ("a.kt", "\"^a$\"\n  .toRegex(RegexOption.IGNORE_CASE)"),
    ] {
        assert!(!pattern(file, source), "{file}: {source}");
    }
    for (file, source) in [
        ("a.php", "'id' => 'regex:/^a$/|mimetypes:image/png'"),
        ("a.php", "'id' => ['required', 'regex:/^a$/']"),
        ("a.ts", "{ pattern: \"^a$\",\n  multiline: true }"),
        ("a.ts", "pattern: \"^a$\",\n  multiline: true"),
        ("a.ts", "match: [/^a$/, \"mix\"]"),
        ("a.kt", "\"^a$\".toRegex()"),
    ] {
        assert!(pattern(file, source), "{file}: {source}");
    }
}

#[test]
fn comments_inside_attributes_do_not_reach_further() {
    let source = "#[cfg_attr(x, serde(rename = \"f\"), // serde(rename = \"z\")\n)]\nFast,";
    assert!(text("a.rs", source, "f"));
    assert!(!text("a.rs", source, "z"));
    let source = "#[cfg_attr(x, serde( // )\n rename = \"f\"))]\nFast,\n#[doc = \"late\"]\nSlow,";
    assert!(text("a.rs", source, "f"));
    assert!(text("a.rs", source, "Slow"));
    assert!(!text("a.rs", source, "late"));
    let named =
        "enum class K(@com.fasterxml.jackson.annotation.JsonValue val v: String) { FAST(\"f\") }";
    assert!(!text("A.kt", named, "FAST"));
}
