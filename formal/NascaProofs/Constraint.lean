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

## What the lexer owes the model

* The span is stripped of comments. Equal texts have equal ids, and so have equal
  numbers: `1`, `1.0` and `1_0e-1` are one number. A sign belongs to its number.
* A `literal` is a whole string literal with its escapes resolved, or the text
  of a regular expression. One with parts filled in at run time is a `symbol`.
* `word` is the name of a member only in a language whose enums are written by
  member name. Elsewhere, as in TypeScript and Go, where such a member is a
  number, words are given only as labels, with ids that no value has. In Python
  a member counts only with `auto()`. In Rust a member also has the id of a value
  that one of serde's `rename_all` rules makes of it.
* `renamed` stands right before a member that an attribute or annotation gives a
  wire name, such as `#[serde(rename = "done")]` or `@JsonProperty("done")`.
* `assign` is the `=` or `:` between a name and its value; `opener` is `(`.
* The rules in a Go struct tag, as in `validate:"min=1,oneof=a b"`, are
  tokens like any others.
-/

namespace Nasca.Constraint

inductive Token where
  | literal (text : Nat)
  | number (value : Nat)
  | word (text : Nat)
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

/-- Whether a member called `text` stands for the value of that name.
`renamed` says that the token before was `Token.renamed`. -/
def member (text : Nat) : (renamed : Bool) → List Token → Bool
  | _, [] => false
  | _, .renamed :: rest => member text true rest
  | renamed, .word word :: rest =>
    (!renamed && word == text && !given rest) || member text false rest
  | _, _ :: rest => member text false rest

/-- Whether the span shows that `value` is allowed. -/
def valueAnchors (value : Value) (tokens : List Token) : Bool :=
  match value with
  | .number value => tokens.contains (.number value)
  | .text text => tokens.contains (.literal text) || member text false tokens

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
is the word that the last two tokens put on the next one. -/
def boundAnchors (meanings : Meanings) (keyword value : Nat) :
    (label : Option Nat) → List Token → Bool
  | _, [] => false
  | label, .number number :: rest =>
    (number == value && allows meanings keyword label) ||
      boundAnchors meanings keyword value none rest
  | _, .word word :: .assign :: rest => boundAnchors meanings keyword value (some word) rest
  | _, .word word :: .opener :: rest => boundAnchors meanings keyword value (some word) rest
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

theorem member_sound {text : Nat} : ∀ {tokens : List Token} {renamed : Bool},
    member text renamed tokens = true →
      ∃ before after, tokens = before ++ .word text :: after ∧ given after = false := by
  intro tokens
  induction tokens with
  | nil => intro renamed h; simp [member] at h
  | cons token rest ih =>
    intro renamed h
    have later : ∀ {renamed : Bool}, member text renamed rest = true →
        ∃ before after, token :: rest = before ++ .word text :: after ∧ given after = false := by
      intro renamed h
      obtain ⟨before, after, heq, hgiven⟩ := ih h
      exact ⟨token :: before, after, by simp [heq], hgiven⟩
    cases token with
    | word word =>
      simp only [member, Bool.or_eq_true, Bool.and_eq_true, Bool.not_eq_true', beq_iff_eq] at h
      rcases h with ⟨⟨_, rfl⟩, hgiven⟩ | h
      · exact ⟨[], rest, rfl, hgiven⟩
      · exact later h
    | _ => simp only [member] at h; exact later h

/-- A text is anchored only by a literal that spells it, or by a member of that
name that the code gives no other value. -/
theorem text_anchor_sound {text : Nat} {tokens : List Token}
    (h : valueAnchors (.text text) tokens = true) :
    .literal text ∈ tokens ∨
      ∃ before after, tokens = before ++ .word text :: after ∧ given after = false := by
  simp only [valueAnchors, Bool.or_eq_true, List.contains_iff_mem] at h
  exact h.imp id member_sound

theorem number_anchor_iff {value : Nat} {tokens : List Token} :
    valueAnchors (.number value) tokens = true ↔ .number value ∈ tokens := by
  simp [valueAnchors]

/-- The literal of a member anchors, whatever the member is called. -/
theorem literal_anchors {text : Nat} {tokens : List Token} (h : .literal text ∈ tokens) :
    valueAnchors (.text text) tokens = true := by
  simp [valueAnchors, h]

/-- `fast = "Extreme Speed"` does not show the value `fast`. -/
theorem given_member_does_not_anchor {name text : Nat} (h : text ≠ name) :
    valueAnchors (.text name) [.word name, .assign, .literal text] = false := by
  simp [valueAnchors, member, given, Ne.symm h]

/-- Nor does `#[serde(rename = "finished")] Done` show `Done`. -/
theorem renamed_member_does_not_anchor {name text : Nat} (h : text ≠ name) :
    valueAnchors (.text name) [.literal text, .renamed, .word name] = false := by
  simp [valueAnchors, member, Ne.symm h]

/-- A member that stands alone, as in `enum Speed { FAST, SLOW }`, does. -/
theorem plain_member_anchors {name : Nat} {rest : List Token} (h : given rest = false) :
    valueAnchors (.text name) (.word name :: rest) = true := by
  simp [valueAnchors, member, h]

/-! ## Bounds: what the anchor shows -/

/-- The tokens that put a label on the next one. -/
def Marks (mark : Token) : Prop := mark = .assign ∨ mark = .opener

/-- `value` is written where it can be the bound: the word that labels it, if
there is one, can mean `keyword`. `label` is on the first token. -/
def Shown (meanings : Meanings) (keyword value : Nat) (label : Option Nat)
    (tokens : List Token) : Prop :=
  ∃ before after, tokens = before ++ .number value :: after ∧
    (before = [] → allows meanings keyword label = true) ∧
    ∀ start word mark, Marks mark → before = start ++ [.word word, mark] →
      allows meanings keyword (some word) = true

theorem shown_after_label {meanings : Meanings} {keyword value word : Nat} {label : Option Nat}
    {mark : Token} {rest : List Token} (hmark : Marks mark)
    (h : Shown meanings keyword value (some word) rest) :
    Shown meanings keyword value label (.word word :: mark :: rest) := by
  obtain ⟨before, after, rfl, first, last⟩ := h
  refine ⟨.word word :: mark :: before, after, rfl, by simp, ?_⟩
  intro start word' mark' hmark' heq
  match start, before with
  | [], [] =>
    simp only [List.nil_append, List.cons.injEq, Token.word.injEq] at heq
    exact heq.1 ▸ first rfl
  | [], _ :: _ => simp at heq
  | [_], [] => simp at heq
  | [_], [_] =>
    simp only [List.cons_append, List.nil_append, List.cons.injEq] at heq
    rcases hmark with rfl | rfl <;> simp at heq
  | [_], _ :: _ :: _ => simp at heq
  | _ :: _ :: start, before =>
    simp only [List.cons_append, List.cons.injEq] at heq
    exact last start word' mark' hmark' heq.2.2

theorem shown_after_other {meanings : Meanings} {keyword value : Nat} {label : Option Nat}
    {token : Token} {rest : List Token}
    (other : ∀ word mark more, Marks mark → token = .word word → rest ≠ mark :: more)
    (h : Shown meanings keyword value none rest) :
    Shown meanings keyword value label (token :: rest) := by
  obtain ⟨before, after, rfl, _, last⟩ := h
  refine ⟨token :: before, after, rfl, by simp, ?_⟩
  intro start word mark hmark heq
  match start with
  | [] =>
    simp only [List.nil_append, List.cons.injEq] at heq
    obtain ⟨rfl, rfl⟩ := heq
    exact absurd rfl (other word mark _ hmark rfl)
  | _ :: start =>
    simp only [List.cons_append, List.cons.injEq] at heq
    exact last start word mark hmark heq.2

/-- A bound is anchored only by its own number, and only where the word that
labels the number can mean that bound. -/
theorem bound_anchor_sound {meanings : Meanings} {keyword value : Nat}
    (label : Option Nat) (tokens : List Token)
    (h : boundAnchors meanings keyword value label tokens = true) :
    Shown meanings keyword value label tokens := by
  fun_induction boundAnchors meanings keyword value label tokens with
  | case1 => cases h
  | case2 label number rest ih =>
    simp only [Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq] at h
    rcases h with ⟨rfl, hallows⟩ | h
    · exact ⟨[], rest, rfl, fun _ => hallows, by simp⟩
    · exact shown_after_other (by simp) (ih h)
  | case3 _ word rest ih => exact shown_after_label (.inl rfl) (ih h)
  | case4 _ word rest ih => exact shown_after_label (.inr rfl) (ih h)
  | case5 _ token rest _ assign opener ih =>
    refine shown_after_other ?_ (ih h)
    rintro word mark more (rfl | rfl) rfl rfl
    · exact assign word more rfl rfl
    · exact opener word more rfl rfl

/-- `gt=0` shows no `minimum`, and `default=10` no bound. -/
theorem other_label_does_not_anchor {meanings : Meanings} {keyword value label : Nat}
    {keywords : List Nat} (known : meanings.lookup label = some keywords)
    (other : keyword ∉ keywords) (start : Option Nat) :
    boundAnchors meanings keyword value start [.word label, .assign, .number value] = false ∧
      boundAnchors meanings keyword value start [.word label, .opener, .number value] = false := by
  simp [boundAnchors, allows, known, other]

/-- `ge=1` shows a `minimum`, whatever comes after it. -/
theorem own_label_anchors {meanings : Meanings} {keyword value label : Nat}
    {keywords : List Nat} (known : meanings.lookup label = some keywords)
    (own : keyword ∈ keywords) (start : Option Nat) (rest : List Token) :
    boundAnchors meanings keyword value start (.word label :: .assign :: .number value :: rest)
      = true := by
  simp [boundAnchors, allows, known, own]

/-- A label that the table does not have excludes nothing. -/
theorem unknown_label_anchors {meanings : Meanings} {keyword value label : Nat}
    (unknown : meanings.lookup label = none) (start : Option Nat) (rest : List Token) :
    boundAnchors meanings keyword value start (.word label :: .opener :: .number value :: rest)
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

/-- Only what was verified is kept. -/
theorem kept_verified {α : Type} {values bounds : List (α × Bool)} {item : α}
    (h : item ∈ keptValues values ∨ item ∈ keptBounds bounds) :
    (item, true) ∈ values ∨ (item, true) ∈ bounds := by
  rcases h with h | h
  · left
    unfold keptValues at h
    split at h
    · rename_i all
      obtain ⟨⟨kept, verified⟩, hmem, rfl⟩ := List.mem_map.mp h
      have : verified = true := List.all_eq_true.mp all _ hmem
      simpa [this] using hmem
    · cases h
  · right
    obtain ⟨⟨kept, verified⟩, hmem, rfl⟩ := List.mem_map.mp h
    obtain ⟨hmem, hverified⟩ := List.mem_filter.mp hmem
    simp only at hverified
    simpa [hverified] using hmem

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
