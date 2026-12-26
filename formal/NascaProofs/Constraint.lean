/-!
# Constraint: the allowed values and bounds of a schema

Models `src/core/constraint.rs` (issues #159 and #164). A draft can say which
values a field allows (`enum`) and which bounds they keep (`minimum`,
`maxLength`, ...), and each value and each bound has a citation of its own.

* A value is anchored by a literal that spells it, or by an enum member of that
  name, unless the code gives the member another value: `fast = "Extreme Speed"`
  shows `Extreme Speed` and not `fast`.
* A bound is anchored by its number, unless the word that labels the number is
  known to mean something else: `gt=0` is no `minimum`, and `default=10` is no
  bound at all. A label that is not known excludes nothing.
* An `enum` is kept as a whole or not at all. Without one of its values the
  contract would refuse what the service accepts. A bound is kept by itself.
  So what is dropped only ever widens the contract.
* A field that may be `null` lists `null` in its `enum`, because JSON Schema
  applies `enum` to `null` as well.

* A draft that never lists a value cannot be caught here: `fast` alone is
  verified in full where the code also allows `slow`. Where an adapter reads the
  members of an enum, Rust compares the draft with them. A draft that lists a
  value twice is refused before it gets here.

## What the lexer owes the model

* The span is stripped of comments. Equal texts have equal ids, and so have equal
  numbers: `1`, `1.0` and `10e-1` are one number. A sign belongs to its number.
* A `literal` is a whole string literal with its escapes resolved, or the text
  of a regular expression. One with parts filled in at run time is a `symbol`,
  and so is an expression with a flag that changes what it matches. Python
  literals that follow each other are one literal.
* In Rust and Python, a string that contains `#` or `//` is kept whole, and so are
  the attributes that describe values (`serde`, `validate`, `garde`, `schemars`,
  `schema` and `param`), also inside a `cfg_attr`. Other attributes are left out.
* A number in a calculation, as in `1024 * 1024`, is a `symbol`.
* `==`, `<=`, `>=`, `=>` and their kind, and everything else without a token of
  its own, are `symbol`.

Members:

* A `member` is the declaration of an enum member and nothing else: not the name
  of the enum, a keyword or a type. It carries the texts that the code can send
  for it, and it is a `symbol` where the code sends no text that follows from the
  name.
* Rust: the text that serde's `rename_all` in the span makes of the name; the
  same rule of another crate says nothing. A span without a rule may be a variant
  whose enum has one elsewhere, so there the member carries the name and what
  each of serde's rules makes of it. A variant with a payload or with
  `#[serde(skip)]` is a `symbol`.
* Python: only with `auto()`, and then the name in lower case for a `StrEnum`.
  Any other enum numbers its members, so a member whose class is not in the span
  is a `symbol`.
* Java, Kotlin and C#: the name. This is lenient where the span does not show
  what decides otherwise: C# sends the number unless a converter is set, and a
  Java enum may have a `@JsonValue` outside the span.
* Swift: the name, unless the span shows an enum of something else than strings.
  In `case done = "finished"` the value follows the member.
* TypeScript, Go, PHP and other languages: a `symbol`.
* `renamed` stands right before a member with a wire name of its own, as with
  `#[serde(rename = "done")]` or `@JsonProperty("done")`, and before every member
  of an enum with a `@JsonValue` in the span, its constructor included.
* `assign` after a member gives it a value that is sent. The `=` before the
  discriminant of a Rust or C# enum is a `symbol`: `Active = 1` is sent as
  `"Active"`.

Labels:

* A `label` is the name that is given a number, as in `max=5`, or the callee
  that takes it, as in `.max(5)`. `assign` is the `=` or `:` between a name and
  its value; `opener` is `(`.
* A key in quotes with its value, as in `"maximum": 100`, and the `=>` between a
  key and its value in PHP and Ruby, are a `label` and an `assign` as well.
* A type between a name and its value is kept, since it can hold bounds, and the
  name is repeated after it: `limit: Annotated[int, Ge(1)] = 10` has the tokens of
  `limit: Annotated[int, Ge(1)], limit = 10`.
* A `value =` directly inside an annotation is left out: `@Max(value = 100)` is
  `@Max(100)`. The two positional arguments of C#'s `[Range(1, 100)]` are labelled
  as if they were `Minimum = 1` and `Maximum = 100`.
* `@DecimalMin` with `inclusive = false` has the label `gt`, and otherwise
  `minimum`; `@DecimalMax` has `lt` or `maximum`. The end of a range that leaves
  it out, as in Rust's `1..100`, has the label `lt`.
* After `dive` in a Go struct tag, the rules are those of the items and not of
  the list.
* A string that is only a number is a `number` where it is the argument of a
  label that the table gives at least one bound, as in `@DecimalMin("0.01")` and
  `gt=Decimal("0")`, where the label is `gt`: a call that only wraps a number,
  such as `Decimal` or Rust's `Some`, is left out. Any other string is a `literal`:
  `rename = "1"` is a text.
* The rules in a Go struct tag, as in `validate:"min=1,oneof=a b"`, are tokens
  like any others, except that the arguments of `oneof` are each a `number` when
  the span shows a numeric field and a `literal` otherwise. The list in
  `enums:"a,b"` is read in the same way.
* A label that means no bound stands for a default or a clamp: `default`; calls
  that take the default first, such as `Field`, `Query`, `Body` and `unwrap_or`;
  the second argument of a lookup of the element, as in `args.get("limit", 10)`;
  a number that is the whole operand after `||`, `??` or Python's `or`, not one
  that is compared, as in `x < 1 || 100 < x`; the variable that is declared
  for the element, or a variable of the element's own name, where it is given a
  value; and a `min` or `max` that computes, as in `limit.min(100)` or
  `Math.min(100, limit)`. An element called `max` still has the bound of a callee
  or an argument `max`. So do examples, and calls whose number bounds nothing,
  such as `parseInt(x, 10)` or `HTTPException(400)`; every number of a list
  behind such a label has it too, as in `examples=[50]`. A list or an object that
  describes the element itself, as in `limit: { max: [100, "too big"] }`, does not;
  its first number has the label in front of it, here `max`. Ruby's
  `[limit, 100].min` is a clamp.
-/

namespace Nasca.Constraint

inductive Token where
  | literal (text : Nat)
  | number (value : Nat)
  | member (texts : List Nat)
  | label (text : Nat)
  | renamed
  | assign
  | opener
  | symbol
  deriving Repr, DecidableEq

/-- An allowed value. -/
inductive Value where
  | text (id : Nat)
  | number (value : Nat)
  deriving Repr, DecidableEq

/-! ## Values -/

/-- Whether the code after a member gives it a value of its own. -/
def given : List Token → Bool
  | .assign :: .literal _ :: _ => true
  | .assign :: .number _ :: _ => true
  | _ => false

/-- Whether a member that is sent as `text` stands for that value. `renamed`
says that the token before was `Token.renamed`. -/
def stands (text : Nat) : (renamed : Bool) → List Token → Bool
  | _, [] => false
  | _, .renamed :: rest => stands text true rest
  | renamed, .member texts :: rest =>
    (!renamed && texts.contains text && !given rest) || stands text false rest
  | _, _ :: rest => stands text false rest

/-- Whether the span shows that `value` is allowed. -/
def valueAnchors (value : Value) (tokens : List Token) : Bool :=
  match value with
  | .number value => tokens.contains (.number value)
  | .text text => tokens.contains (.literal text) || stands text false tokens

/-! ## Bounds -/

/-- The bounds that a label can mean. A label that is not in the table can mean
any of them. -/
abbrev Meanings := List (Nat × List Nat)

def allows (meanings : Meanings) (keyword : Nat) : Option Nat → Bool
  | none => true
  | some label =>
    match meanings.lookup label with
    | none => true
    | some keywords => keywords.contains keyword

/-- Whether the span shows `value` where it can be the bound `keyword`. `label`
is the one that the last two tokens put on the next one. -/
def boundAnchors (meanings : Meanings) (keyword value : Nat) :
    (label : Option Nat) → List Token → Bool
  | _, [] => false
  | label, .number number :: rest =>
    (number == value && allows meanings keyword label) ||
      boundAnchors meanings keyword value none rest
  | _, .label label :: .assign :: rest => boundAnchors meanings keyword value (some label) rest
  | _, .label label :: .opener :: rest => boundAnchors meanings keyword value (some label) rest
  | _, _ :: rest => boundAnchors meanings keyword value none rest

/-! ## What is kept -/

/-- The allowed values that stay, given whether each was verified. -/
def keptValues {α : Type} (values : List (α × Bool)) : List α :=
  if values.all (·.2) then values.map (·.1) else []

/-- The bounds that stay. -/
def keptBounds {α : Type} (bounds : List (α × Bool)) : List α :=
  (bounds.filter (·.2)).map (·.1)

/-- The `enum` that is written; `none` is `null`. An empty one is left out. -/
def written {α : Type} (nullable : Bool) (values : List α) : List (Option α) :=
  if values.isEmpty then [] else values.map some ++ if nullable then [none] else []

/-! ## Values: what the anchor shows -/

/-- A member that is sent as `text`, where neither an attribute before it nor a
value after it says otherwise. `renamed` is about the token before `tokens`. -/
def Stands (text : Nat) (renamed : Bool) (tokens : List Token) : Prop :=
  ∃ before texts after, tokens = before ++ .member texts :: after ∧ text ∈ texts ∧
    given after = false ∧ (before = [] → renamed = false) ∧
    ∀ start, before ≠ start ++ [.renamed]

theorem stands_later {text : Nat} {renamed : Bool} {token : Token} {rest : List Token}
    (h : Stands text (token == .renamed) rest) : Stands text renamed (token :: rest) := by
  obtain ⟨before, texts, after, rfl, hmem, hgiven, first, last⟩ := h
  refine ⟨token :: before, texts, after, rfl, hmem, hgiven, by simp, ?_⟩
  intro start heq
  match start with
  | [] =>
    simp only [List.nil_append, List.cons.injEq] at heq
    simpa [heq.1] using first heq.2
  | _ :: start =>
    simp only [List.cons_append, List.cons.injEq] at heq
    exact last start heq.2

theorem stands_earlier {text : Nat} {renamed : Bool} {token : Token} {rest : List Token}
    (h : Stands text renamed (token :: rest)) :
    (∃ texts, token = .member texts ∧ text ∈ texts ∧ given rest = false ∧ renamed = false) ∨
      Stands text (token == .renamed) rest := by
  obtain ⟨before, texts, after, heq, hmem, hgiven, first, last⟩ := h
  match before with
  | [] =>
    simp only [List.nil_append, List.cons.injEq] at heq
    exact .inl ⟨texts, heq.1, hmem, heq.2 ▸ hgiven, first rfl⟩
  | _ :: before =>
    simp only [List.cons_append, List.cons.injEq] at heq
    obtain ⟨rfl, rfl⟩ := heq
    refine .inr ⟨before, texts, after, rfl, hmem, hgiven, ?_, ?_⟩
    · rintro rfl
      simpa using last []
    · intro start h
      exact last (token :: start) (by simp [h])

theorem stands_iff {text : Nat} : ∀ {tokens : List Token} {renamed : Bool},
    stands text renamed tokens = true ↔ Stands text renamed tokens := by
  intro tokens
  induction tokens with
  | nil => intro renamed; simp [stands, Stands]
  | cons token rest ih =>
    intro renamed
    constructor
    · intro h
      cases token with
      | member texts =>
        simp only [stands, Bool.or_eq_true, Bool.and_eq_true, Bool.not_eq_true',
          List.contains_iff_mem] at h
        rcases h with ⟨⟨hrenamed, hmem⟩, hgiven⟩ | h
        · exact ⟨[], texts, rest, rfl, hmem, hgiven, fun _ => hrenamed, by simp⟩
        · exact stands_later (ih.mp h)
      | _ => simp only [stands] at h; exact stands_later (ih.mp h)
    · intro h
      rcases stands_earlier h with ⟨texts, rfl, hmem, hgiven, rfl⟩ | h
      · simp [stands, hmem, hgiven]
      · replace h := ih.mpr h
        clear ih
        cases token <;> simp only [stands, Bool.or_eq_true] <;> first | exact h | exact .inr h

/-- A text is shown by a literal that spells it, or by a member that is sent as
that text and that the code gives no other value or name, and by nothing else. -/
theorem text_anchors_iff {text : Nat} {tokens : List Token} :
    valueAnchors (.text text) tokens = true ↔
      .literal text ∈ tokens ∨ Stands text false tokens := by
  simp [valueAnchors, stands_iff]

theorem number_anchors_iff {value : Nat} {tokens : List Token} :
    valueAnchors (.number value) tokens = true ↔ .number value ∈ tokens := by
  simp [valueAnchors]

/-- `fast = "Extreme Speed"` does not show the value `fast`. -/
theorem given_member_does_not_anchor {name text : Nat} (h : text ≠ name) :
    valueAnchors (.text name) [.member [name], .assign, .literal text] = false := by
  simp [valueAnchors, stands, given, Ne.symm h]

/-- Nor does `#[serde(rename = "finished")] Done` show `Done`. -/
theorem renamed_member_does_not_anchor {name text : Nat} (h : text ≠ name) :
    valueAnchors (.text name) [.literal text, .renamed, .member [name]] = false := by
  simp [valueAnchors, stands, Ne.symm h]

/-- `Active = 1` in Rust and C# still shows `Active`. -/
theorem discriminant_keeps_the_name (name number : Nat) :
    valueAnchors (.text name) [.member [name], .symbol, .number number] = true := by
  simp [valueAnchors, stands, given]

/-! ## Bounds: what the anchor shows -/

/-- The tokens that put a label on the next one. -/
def Marks (mark : Token) : Prop := mark = .assign ∨ mark = .opener

/-- `value` is written where it can be the bound: its label, if there is one, can
mean `keyword`. `label` is the one on the first token. -/
def Shown (meanings : Meanings) (keyword value : Nat) (label : Option Nat)
    (tokens : List Token) : Prop :=
  ∃ before after, tokens = before ++ .number value :: after ∧
    (before = [] → allows meanings keyword label = true) ∧
    ∀ start name mark, Marks mark → before = start ++ [.label name, mark] →
      allows meanings keyword (some name) = true

theorem shown_label_iff {meanings : Meanings} {keyword value name : Nat} {label : Option Nat}
    {mark : Token} {rest : List Token} (hmark : Marks mark) :
    Shown meanings keyword value label (.label name :: mark :: rest) ↔
      Shown meanings keyword value (some name) rest := by
  constructor
  · rintro ⟨before, after, heq, first, last⟩
    match before with
    | [] => simp at heq
    | [_] =>
      simp only [List.cons_append, List.nil_append, List.cons.injEq] at heq
      rcases hmark with rfl | rfl <;> simp at heq
    | _ :: _ :: before =>
      simp only [List.cons_append, List.cons.injEq] at heq
      obtain ⟨rfl, rfl, rfl⟩ := heq
      refine ⟨before, after, rfl, ?_, ?_⟩
      · rintro rfl
        exact last [] name mark hmark rfl
      · intro start name' mark' hmark' h
        exact last (.label name :: mark :: start) name' mark' hmark' (by simp [h])
  · rintro ⟨before, after, rfl, first, last⟩
    refine ⟨.label name :: mark :: before, after, rfl, by simp, ?_⟩
    intro start name' mark' hmark' heq
    match start, before with
    | [], [] =>
      simp only [List.nil_append, List.cons.injEq, Token.label.injEq] at heq
      exact heq.1 ▸ first rfl
    | [], _ :: _ => simp at heq
    | [_], [] => simp at heq
    | [_], [_] =>
      simp only [List.cons_append, List.nil_append, List.cons.injEq] at heq
      rcases hmark with rfl | rfl <;> simp at heq
    | [_], _ :: _ :: _ => simp at heq
    | _ :: _ :: start, before =>
      simp only [List.cons_append, List.cons.injEq] at heq
      exact last start name' mark' hmark' heq.2.2

theorem shown_other_iff {meanings : Meanings} {keyword value : Nat} {label : Option Nat}
    {token : Token} {rest : List Token}
    (other : ∀ name mark more, Marks mark → token = .label name → rest ≠ mark :: more) :
    Shown meanings keyword value label (token :: rest) ↔
      (token = .number value ∧ allows meanings keyword label = true) ∨
        Shown meanings keyword value none rest := by
  constructor
  · rintro ⟨before, after, heq, first, last⟩
    match before with
    | [] =>
      simp only [List.nil_append, List.cons.injEq] at heq
      exact .inl ⟨heq.1, first rfl⟩
    | _ :: before =>
      simp only [List.cons_append, List.cons.injEq] at heq
      obtain ⟨rfl, rfl⟩ := heq
      refine .inr ⟨before, after, rfl, fun _ => rfl, ?_⟩
      intro start name mark hmark h
      exact last (token :: start) name mark hmark (by simp [h])
  · rintro (⟨rfl, hallows⟩ | ⟨before, after, rfl, _, last⟩)
    · exact ⟨[], rest, rfl, fun _ => hallows, by simp⟩
    · refine ⟨token :: before, after, rfl, by simp, ?_⟩
      intro start name mark hmark heq
      match start with
      | [] =>
        simp only [List.nil_append, List.cons.injEq] at heq
        obtain ⟨rfl, rfl⟩ := heq
        exact absurd rfl (other name mark _ hmark rfl)
      | _ :: start =>
        simp only [List.cons_append, List.cons.injEq] at heq
        exact last start name mark hmark heq.2

/-- A bound is shown by its own number where the label of the number can mean
that bound, and by nothing else. -/
theorem bound_anchors_iff {meanings : Meanings} {keyword value : Nat}
    (label : Option Nat) (tokens : List Token) :
    boundAnchors meanings keyword value label tokens = true ↔
      Shown meanings keyword value label tokens := by
  fun_induction boundAnchors meanings keyword value label tokens with
  | case1 => simp [Shown]
  | case2 label number rest ih => rw [shown_other_iff (by simp)]; simp [ih]
  | case3 _ name rest ih => rw [shown_label_iff (.inl rfl), ih]
  | case4 _ name rest ih => rw [shown_label_iff (.inr rfl), ih]
  | case5 _ token rest number assign opener ih =>
    rw [shown_other_iff ?_, ih]
    · constructor
      · exact .inr
      · rintro (⟨h, _⟩ | h)
        · exact absurd h (number value)
        · exact h
    · rintro name mark more (rfl | rfl) rfl rfl
      · exact assign name more rfl rfl
      · exact opener name more rfl rfl

/-- `gt=0` shows no `minimum`, and `default=10` no bound. -/
theorem other_label_does_not_anchor {meanings : Meanings} {keyword value label : Nat}
    {keywords : List Nat} (known : meanings.lookup label = some keywords)
    (other : keyword ∉ keywords) (start : Option Nat) :
    boundAnchors meanings keyword value start [.label label, .assign, .number value] = false ∧
      boundAnchors meanings keyword value start [.label label, .opener, .number value] = false := by
  simp [boundAnchors, allows, known, other]

/-- `ge=1` shows a `minimum`, whatever comes after it. -/
theorem own_label_anchors {meanings : Meanings} {keyword value label : Nat}
    {keywords : List Nat} (known : meanings.lookup label = some keywords)
    (own : keyword ∈ keywords) (start : Option Nat) (rest : List Token) :
    boundAnchors meanings keyword value start (.label label :: .assign :: .number value :: rest)
      = true := by
  simp [boundAnchors, allows, known, own]

/-- A label that the table does not have excludes nothing. -/
theorem unknown_label_anchors {meanings : Meanings} {keyword value label : Nat}
    (unknown : meanings.lookup label = none) (start : Option Nat) (rest : List Token) :
    boundAnchors meanings keyword value start (.label label :: .opener :: .number value :: rest)
      = true := by
  simp [boundAnchors, allows, unknown]

/-! ## What is kept -/

theorem keptValues_all {α : Type} {values : List (α × Bool)}
    (h : ∀ value ∈ values, value.2 = true) : keptValues values = values.map (·.1) := by
  have : values.all (·.2) = true := by simpa using h
  simp [keptValues, this]

/-- One value that was not verified takes the whole `enum` with it. -/
theorem keptValues_none {α : Type} {values : List (α × Bool)} {value : α}
    (h : (value, false) ∈ values) : keptValues values = [] := by
  have : values.all (·.2) = false := by
    rw [List.all_eq_false]; exact ⟨_, h, by simp⟩
  simp [keptValues, this]

/-- An `enum` has only verified values. -/
theorem keptValues_verified {α : Type} {values : List (α × Bool)} {value : α}
    (h : value ∈ keptValues values) : (value, true) ∈ values := by
  unfold keptValues at h
  split at h
  · rename_i all
    obtain ⟨⟨kept, verified⟩, hmem, rfl⟩ := List.mem_map.mp h
    have : verified = true := List.all_eq_true.mp all _ hmem
    simpa [this] using hmem
  · cases h

/-- A bound stays exactly when it was verified. -/
theorem keptBounds_iff {α : Type} {bounds : List (α × Bool)} {bound : α} :
    bound ∈ keptBounds bounds ↔ (bound, true) ∈ bounds := by
  simp [keptBounds]

/-! ## What the contract accepts -/

/-- Whether a schema with this `enum` and these bounds accepts `value`; `none`
is `null`. A bound says nothing about `null`. -/
def accepts {α β : Type} [BEq α] (holds : β → α → Bool) (values : List (Option α))
    (bounds : List β) (value : Option α) : Bool :=
  (values.isEmpty || values.contains value) &&
    match value with
    | none => true
    | some value => bounds.all (holds · value)

/-- What the draft allows, the contract allows: dropping claims only widens it. -/
theorem dropping_widens {α β : Type} [BEq α] [LawfulBEq α] (holds : β → α → Bool)
    (nullable : Bool) (values : List (α × Bool)) (bounds : List (β × Bool)) (value : Option α)
    (h : accepts holds (written nullable (values.map (·.1))) (bounds.map (·.1)) value = true) :
    accepts holds (written nullable (keptValues values)) (keptBounds bounds) value = true := by
  simp only [accepts, Bool.and_eq_true] at h ⊢
  refine ⟨?_, ?_⟩
  · unfold keptValues
    split
    · exact h.1
    · simp [written]
  · cases value with
    | none => rfl
    | some value =>
      have all := List.all_eq_true.mp h.2
      apply List.all_eq_true.mpr
      intro bound hbound
      obtain ⟨pair, hpair, rfl⟩ := List.mem_map.mp hbound
      exact all _ (List.mem_map.mpr ⟨pair, (List.mem_filter.mp hpair).1, rfl⟩)

/-- Keeping the other values instead would refuse a value that the draft allows. -/
theorem shortened_enum_refuses :
    accepts (α := Nat) (β := Nat) (fun _ _ => true) (written false [1, 2]) [] (some 2) = true ∧
      accepts (α := Nat) (β := Nat) (fun _ _ => true) (written false [1]) [] (some 2) = false := by
  decide

/-- An `enum` accepts `null` exactly when the field may be `null`. -/
theorem null_iff_nullable {α β : Type} [BEq α] [LawfulBEq α] (holds : β → α → Bool)
    {nullable : Bool} {values : List α} (some_value : values ≠ []) (bounds : List β) :
    accepts holds (written nullable values) bounds none = nullable := by
  cases values with
  | nil => exact absurd rfl some_value
  | cons first rest => cases nullable <;> simp [accepts, written]

/-- And it accepts a value exactly when the value is listed. -/
theorem value_iff_listed {α β : Type} [BEq α] [LawfulBEq α] (holds : β → α → Bool)
    {nullable : Bool} {values : List α} (some_value : values ≠ []) (value : α) :
    accepts holds (written nullable values) [] (some value) = true ↔ value ∈ values := by
  cases values with
  | nil => exact absurd rfl some_value
  | cons first rest => cases nullable <;> simp [accepts, written]

end Nasca.Constraint
