/-!
# ParamKey: the key a handler reads, not the variable it is stored in

Models `src/core/param_key.rs` (issue #162). In
`let limit = query.strip_prefix("max=")` the service reads `max`. A parameter
called `limit` used to be anchored by the variable.

The Rust lexer turns the comment-stripped span into `Token`s and supplies the
`Form`s of the file's language: the spellings that read a parameter by key, as
in `r.URL.Query().Get("max")`, `req.query.max` or `params["max"]`. Equal texts
have equal ids; for headers Rust ignores case. The theorems hold for every
table of forms.

* A key that a form reads anchors the parameter.
* When a sure form reads a key and every sure lookup of that location is
  readable, only those keys do. A variable name is then no evidence.
* Otherwise the older identifier rule decides, as it does for a typed
  extractor or a key held in a constant.
-/

namespace Nasca.ParamKey

/-- Punctuation that the forms depend on. -/
inductive Punct where
  /-- `.`, `?.`, `::` or `->`. -/
  | scope
  | comma
  | openParen
  | closeParen
  | openBracket
  | closeBracket
  /-- Any other symbol, by id. -/
  | other (id : Nat)
  deriving DecidableEq, Repr

/-- One token of a comment-stripped span. -/
inductive Token where
  | word (text : Nat)
  /-- A string literal. `stem` is its text without a final `=`, if it has one. -/
  | literal (text : Nat) (stem : Option Nat)
  | punct (symbol : Punct)
  deriving DecidableEq, Repr

/-- Where the key stands after a form's opening tokens. -/
inductive Shape where
  /-- A whole string argument: `Get("max")`. -/
  | argument
  /-- A whole string argument that ends in `=`: `strip_prefix("max=")`. -/
  | stem
  /-- A member or an index of a record: `query.max`, `query["max"]`. -/
  | record
  deriving DecidableEq, Repr

/-- A spelling that reads a parameter by its key. -/
structure Form where
  /-- The tokens before the key. -/
  opening : List Token
  shape : Shape
  /-- Where the parameter is sent: query, path, header, ... -/
  location : Nat
  /-- Whether the spelling can only be a lookup in the request. One that is not
  sure, such as `x.Header.Get("k")` on any `x`, adds a key and excludes none. -/
  sure : Bool
  deriving DecidableEq, Repr

/-- What one lookup says about the keys that are read. -/
inductive Access where
  | key (text : Nat) (sure : Bool)
  /-- A sure lookup whose key is not written in place. -/
  | unread
  deriving DecidableEq, Repr

/-- Whether an argument ends here. -/
def argumentEnds : List Token → Bool
  | .punct .comma :: _ => true
  | .punct .closeParen :: _ => true
  | _ => false

/-- The key at the start of `rest`, when it is written in place. A member that
is called, as in `query.toString()`, is a method and not a key. -/
def readKey : Shape → List Token → Option Nat
  | .argument, .literal text _ :: rest => if argumentEnds rest then some text else none
  | .stem, .literal _ stem :: rest => if argumentEnds rest then stem else none
  | .record, .punct .scope :: .word _ :: .punct .openParen :: _ => none
  | .record, .punct .scope :: .word text :: _ => some text
  | .record, .punct .openBracket :: .literal text _ :: .punct .closeBracket :: _ => some text
  | _, _ => none

/-- The lookup that `form` finds at the start of `tokens`. -/
def accessAt (form : Form) (tokens : List Token) : Option Access :=
  if form.opening.isPrefixOf tokens then
    match readKey form.shape (tokens.drop form.opening.length) with
    | some text => some (.key text form.sure)
    | none => if form.sure then some .unread else none
  else none

/-- Every lookup in one location, in source order. -/
def accesses (forms : List Form) (location : Nat) : List Token → List Access
  | [] => []
  | token :: rest =>
    (forms.filter (·.location == location)).filterMap (accessAt · (token :: rest)) ++
      accesses forms location rest

/-- Whether some lookup reads `name`. -/
def reads (name : Nat) (found : List Access) : Bool :=
  found.any fun
    | .key text _ => text == name
    | .unread => false

/-- Whether the lookups give all the keys: one is sure, and none is unread. -/
def closed (found : List Access) : Bool :=
  found.any (fun | .key _ sure => sure | .unread => false) && !found.contains .unread

/-- Whether the span anchors a parameter called `name` in `location`.
`identifier` is the answer of the older rule. -/
def anchors (forms : List Form) (location name : Nat) (identifier : Bool)
    (tokens : List Token) : Bool :=
  let found := accesses forms location tokens
  reads name found || (identifier && !closed found)

/-! ## What is read -/

theorem reads_iff {name : Nat} {found : List Access} :
    reads name found = true ↔ ∃ sure, Access.key name sure ∈ found := by
  simp only [reads, List.any_eq_true]
  constructor
  · rintro ⟨access, hmem, h⟩
    cases access with
    | key text sure =>
      simp only [beq_iff_eq] at h
      subst h
      exact ⟨sure, hmem⟩
    | unread => simp at h
  · rintro ⟨sure, hmem⟩
    exact ⟨_, hmem, by simp⟩

theorem closed_iff {found : List Access} :
    closed found = true ↔
      (∃ text, Access.key text true ∈ found) ∧ Access.unread ∉ found := by
  simp only [closed, Bool.and_eq_true, List.any_eq_true, Bool.not_eq_true',
    List.contains_eq_mem, decide_eq_false_iff_not]
  constructor
  · rintro ⟨⟨access, hmem, h⟩, hunread⟩
    cases access with
    | key text sure =>
      simp only at h
      subst h
      exact ⟨⟨text, hmem⟩, hunread⟩
    | unread => simp at h
  · rintro ⟨⟨text, hmem⟩, hunread⟩
    exact ⟨⟨_, hmem, rfl⟩, hunread⟩

/-- A lookup is found exactly where a form of that location opens. -/
theorem mem_accesses {forms : List Form} {location : Nat} {tokens : List Token}
    {access : Access} :
    access ∈ accesses forms location tokens ↔
      ∃ form ∈ forms, form.location = location ∧
        ∃ before after, tokens = before ++ after ∧ after ≠ [] ∧
          accessAt form after = some access := by
  induction tokens with
  | nil =>
    simp only [accesses, List.not_mem_nil, false_iff]
    rintro ⟨_, _, _, before, after, h, hne, _⟩
    exact hne (List.append_eq_nil_iff.mp h.symm).2
  | cons token rest ih =>
    simp only [accesses, List.mem_append, List.mem_filterMap, List.mem_filter, beq_iff_eq, ih]
    constructor
    · rintro (⟨form, ⟨hform, hloc⟩, h⟩ | ⟨form, hform, hloc, before, after, heq, hne, h⟩)
      · exact ⟨form, hform, hloc, [], token :: rest, rfl, by simp, h⟩
      · exact ⟨form, hform, hloc, token :: before, after, by simp [heq], hne, h⟩
    · rintro ⟨form, hform, hloc, before, after, heq, hne, h⟩
      cases before with
      | nil =>
        simp only [List.nil_append] at heq
        exact .inl ⟨form, ⟨hform, hloc⟩, heq ▸ h⟩
      | cons first before =>
        simp only [List.cons_append, List.cons.injEq] at heq
        exact .inr ⟨form, hform, hloc, before, after, heq.2, hne, h⟩

/-- A token that spells `name`. -/
def Token.spells (name : Nat) : Token → Prop
  | .word text => text = name
  | .literal text stem => text = name ∨ stem = some name
  | .punct _ => False

theorem readKey_spelled {shape : Shape} {rest : List Token} {name : Nat}
    (h : readKey shape rest = some name) : ∃ token ∈ rest, token.spells name := by
  unfold readKey at h
  split at h
  · split at h
    · exact ⟨_, List.mem_cons_self, .inl (Option.some.inj h)⟩
    · cases h
  · split at h
    · exact ⟨_, List.mem_cons_self, .inr h⟩
    · cases h
  · cases h
  · exact ⟨_, List.mem_cons_of_mem _ List.mem_cons_self, Option.some.inj h⟩
  · exact ⟨_, List.mem_cons_of_mem _ List.mem_cons_self, .inl (Option.some.inj h)⟩
  · cases h

/-- A key comes from the cited code: some token there spells it. -/
theorem read_key_is_spelled {forms : List Form} {location name : Nat} {tokens : List Token}
    (h : reads name (accesses forms location tokens) = true) :
    ∃ token ∈ tokens, token.spells name := by
  obtain ⟨sure, hmem⟩ := reads_iff.mp h
  obtain ⟨form, _, _, before, after, heq, _, haccess⟩ := mem_accesses.mp hmem
  unfold accessAt at haccess
  split at haccess
  · split at haccess
    · rename_i text hread
      simp only [Option.some.injEq, Access.key.injEq] at haccess
      obtain ⟨token, htoken, hspells⟩ := readKey_spelled hread
      refine ⟨token, ?_, haccess.1 ▸ hspells⟩
      rw [heq]
      exact List.mem_append_right _ (List.mem_of_mem_drop htoken)
    · split at haccess <;> simp at haccess
  · cases haccess

/-! ## What anchors -/

/-- The key that the code reads always anchors, whatever the variable is
called. -/
theorem read_key_anchors {forms : List Form} {location name : Nat} {identifier : Bool}
    {tokens : List Token} (h : reads name (accesses forms location tokens) = true) :
    anchors forms location name identifier tokens = true := by
  simp [anchors, h]

/-- When the lookups give all the keys, a name anchors exactly when it is one of
them. The older rule has no say. -/
theorem closed_anchors_iff {forms : List Form} {location name : Nat} {identifier : Bool}
    {tokens : List Token} (h : closed (accesses forms location tokens) = true) :
    anchors forms location name identifier tokens = true ↔
      ∃ sure, Access.key name sure ∈ accesses forms location tokens := by
  simp [anchors, h, reads_iff]

/-- Issue #162: a sure lookup reads another key, every lookup is readable, and
none reads `name`. A variable called `name` does not anchor it. -/
theorem variable_name_refused {forms : List Form} {location name other : Nat}
    {identifier : Bool} {tokens : List Token}
    (hread : Access.key other true ∈ accesses forms location tokens)
    (hunread : Access.unread ∉ accesses forms location tokens)
    (hname : ∀ sure, Access.key name sure ∉ accesses forms location tokens) :
    anchors forms location name identifier tokens = false := by
  rw [Bool.eq_false_iff, ne_eq, closed_anchors_iff (closed_iff.mpr ⟨⟨other, hread⟩, hunread⟩)]
  rintro ⟨sure, h⟩
  exact hname sure h

/-- Without a lookup in this location the older rule decides alone. -/
theorem no_lookup_keeps_identifier_rule {forms : List Form} {location name : Nat}
    {identifier : Bool} {tokens : List Token} (h : accesses forms location tokens = []) :
    anchors forms location name identifier tokens = identifier := by
  simp [anchors, h, reads, closed]

/-- A lookup whose key is not written in place excludes nothing. -/
theorem unread_keeps_identifier_rule {forms : List Form} {location name : Nat}
    {tokens : List Token} (h : Access.unread ∈ accesses forms location tokens) :
    anchors forms location name true tokens = true := by
  have hopen : closed (accesses forms location tokens) = false := by
    rw [Bool.eq_false_iff, ne_eq, closed_iff]
    exact fun hclosed => hclosed.2 h
  simp [anchors, hopen]

/-- A name that neither rule finds is refused. -/
theorem anchor_needs_evidence {forms : List Form} {location name : Nat} {identifier : Bool}
    {tokens : List Token} (h : anchors forms location name identifier tokens = true) :
    identifier = true ∨ ∃ token ∈ tokens, token.spells name := by
  simp only [anchors, Bool.or_eq_true, Bool.and_eq_true] at h
  rcases h with h | h
  · exact .inr (read_key_is_spelled h)
  · exact .inl h.1

/-- Forms for another location change nothing: a query lookup says nothing about
a path parameter in the same handler. -/
theorem other_locations_do_not_count {forms : List Form} {location name : Nat}
    {identifier : Bool} {tokens : List Token} :
    anchors (forms.filter (·.location == location)) location name identifier tokens =
      anchors forms location name identifier tokens := by
  have h : ∀ tokens, accesses (forms.filter (·.location == location)) location tokens =
      accesses forms location tokens := by
    intro tokens
    induction tokens with
    | nil => rfl
    | cons token rest ih => simp [accesses, ih, List.filter_filter]
  simp [anchors, h]

end Nasca.ParamKey
