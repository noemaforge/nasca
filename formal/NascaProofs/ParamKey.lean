/-!
# ParamKey: the key a handler reads, not the variable it is stored in

Models `src/core/param_key.rs` (issue #162). In
`let limit = query.strip_prefix("max=")` the service reads `max`, but a
parameter called `limit` used to be anchored by the variable.

The Rust lexer turns the comment-stripped span into `Token`s and supplies the
`Form`s of the file's language: the spellings that read a parameter by key, as
in `r.URL.Query().Get("max")`, `req.query.max` or `@RequestParam("max")`. Equal
texts have equal ids; for headers Rust ignores case. The theorems hold for
every table of forms.

* A key that a form reads anchors the parameter.
* A name that the code binds to the result of such a lookup does not, unless
  some lookup reads that name too.
* Any other name is left to the older identifier rule. A typed extractor, a key
  held in a constant or a helper that the table does not know excludes nothing.
-/

namespace Nasca.ParamKey

/-- One token of a comment-stripped span. -/
inductive Token where
  | word (text : Nat)
  /-- A string literal or symbol. `stem` is its text without a final `=`, if it
  has one. -/
  | literal (text : Nat) (stem : Option Nat)
  /-- `.`, `?.`, `::` or `->`. -/
  | scope
  /-- What gives a name to what follows it: `=`, `:=`, or the `:` of a label or
  a type annotation. -/
  | binder
  /-- `(`, `[` or `{`, by id. -/
  | opener (id : Nat)
  /-- `)`, `]` or `}`. -/
  | closer
  | comma
  /-- The end of a statement. -/
  | stop
  /-- Any other symbol. -/
  | symbol
  deriving DecidableEq, Repr

/-- One token of a form's opening. -/
inductive Pattern where
  | token (token : Token)
  /-- Any one word, such as the name given to the request. -/
  | anyWord
  deriving DecidableEq, Repr

/-- Where the key stands after a form's opening. -/
inductive Shape where
  /-- The whole next argument: `Get("max")`. -/
  | argument
  /-- The next argument, whose text ends in `=`: `strip_prefix("max=")`. -/
  | stem
  /-- A labelled argument of the group just opened: `Query(5, alias="max")`. -/
  | labelled (label : Nat)
  /-- A member or an index of a record: `query.max`, `query["max"]`. -/
  | record
  deriving DecidableEq, Repr

/-- A spelling that reads a parameter by its key. -/
structure Form where
  opening : List Pattern
  shape : Shape
  /-- Where the parameter is sent: query, path, header, ... -/
  location : Nat
  /-- Whether the form annotates the variable declared after it, as in
  `@RequestParam("max") int limit`. -/
  annotates : Bool
  deriving DecidableEq, Repr

/-- A lookup: the key it reads, and the names bound to its result. -/
structure Access where
  key : Nat
  bound : List Nat
  deriving DecidableEq, Repr

/-- The tokens after `opening`, when it starts here. -/
def afterOpening : List Pattern → List Token → Option (List Token)
  | [], rest => some rest
  | .token expected :: more, token :: rest =>
    if expected = token then afterOpening more rest else none
  | .anyWord :: more, .word _ :: rest => afterOpening more rest
  | _ :: _, _ => none

/-- Whether an argument ends here. -/
def argumentEnds : List Token → Bool
  | .comma :: _ => true
  | .closer :: _ => true
  | _ => false

/-- The literal argument labelled `label` in the group that `tokens` is in.
`start` says that an argument starts here, and `depth` counts nested groups. -/
def labelledKey (label : Nat) : (start : Bool) → (depth : Nat) → List Token → Option Nat
  | _, _, [] => none
  | _, 0, .closer :: _ => none
  | _, depth + 1, .closer :: rest => labelledKey label false depth rest
  | _, depth, .opener _ :: rest => labelledKey label false (depth + 1) rest
  | _, 0, .comma :: rest => labelledKey label true 0 rest
  | true, 0, .word name :: .binder :: .literal text stem :: rest =>
    if name = label && argumentEnds rest then some text
    else labelledKey label false 0 (.binder :: .literal text stem :: rest)
  | _, depth, _ :: rest => labelledKey label false depth rest

/-- The key after a form's opening, when it is written there as a whole literal
or member. A member that is called, as in `query.toString()`, is a method. -/
def readKey : Shape → List Token → Option Nat
  | .argument, .literal text _ :: rest => if argumentEnds rest then some text else none
  | .stem, .literal _ stem :: rest => if argumentEnds rest then stem else none
  | .labelled label, rest => labelledKey label true 0 rest
  | .record, .scope :: .word _ :: .opener 0 :: _ => none
  | .record, .scope :: .word text :: _ => some text
  | .record, .opener 1 :: .literal text _ :: .closer :: _ => some text
  | _, _ => none

/-- The words up to the end of the declaration, outside nested groups. -/
def declared : (depth : Nat) → List Token → List Nat
  | _, [] => []
  | depth, .opener _ :: rest => declared (depth + 1) rest
  | 0, .closer :: _ => []
  | depth + 1, .closer :: rest => declared depth rest
  | 0, .comma :: _ => []
  | 0, .stop :: _ => []
  | 0, .word text :: rest => text :: declared 0 rest
  | depth, _ :: rest => declared depth rest

/-- The tokens after the closer of the current group. -/
def afterGroup : (depth : Nat) → List Token → List Token
  | _, [] => []
  | depth, .opener _ :: rest => afterGroup (depth + 1) rest
  | 0, .closer :: rest => rest
  | depth + 1, .closer :: rest => afterGroup depth rest
  | depth, _ :: rest => afterGroup depth rest

/-- The names bound to what is being read, one list for each open group,
innermost first. -/
abbrev Scopes := List (List Nat)

/-- The scopes after `token`. A comma or the end of a statement ends the
bindings of its own group only: in `let limit = q.map(|v| { log(v); v.max })`
the whole block is bound to `limit`. -/
def step (scopes : Scopes) (token : Token) (rest : List Token) : Scopes :=
  match token, scopes, rest with
  | .opener _, _, _ => [] :: scopes
  | .closer, _ :: outer, _ => outer
  | .comma, _ :: outer, _ => [] :: outer
  | .stop, _ :: outer, _ => [] :: outer
  | .word text, own :: outer, .binder :: _ => (text :: own) :: outer
  | .word text, [], .binder :: _ => [[text]]
  | _, _, _ => scopes

/-- The lookup that `form` finds at the start of `tokens`. -/
def accessAt (form : Form) (scopes : Scopes) (tokens : List Token) : Option Access :=
  match afterOpening form.opening tokens with
  | none => none
  | some rest =>
    match readKey form.shape rest with
    | none => none
    | some key =>
      some ⟨key, if form.annotates then declared 0 (afterGroup 0 rest) else scopes.flatten⟩

/-- Every lookup in one location, in source order. -/
def accesses (forms : List Form) (location : Nat) : Scopes → List Token → List Access
  | _, [] => []
  | scopes, token :: rest =>
    (forms.filter (·.location == location)).filterMap (accessAt · scopes (token :: rest)) ++
      accesses forms location (step scopes token rest) rest

/-- Whether some lookup reads `name`. -/
def reads (name : Nat) (found : List Access) : Bool :=
  found.any (·.key == name)

/-- Whether `name` holds what a lookup read. -/
def holds (name : Nat) (found : List Access) : Bool :=
  found.any (·.bound.contains name)

/-- Whether the span anchors a parameter called `name` in `location`.
`identifier` is the answer of the older rule. -/
def anchors (forms : List Form) (location name : Nat) (identifier : Bool)
    (tokens : List Token) : Bool :=
  let found := accesses forms location [] tokens
  reads name found || (identifier && !holds name found)

/-! ## What is read -/

theorem reads_iff {name : Nat} {found : List Access} :
    reads name found = true ↔ ∃ access ∈ found, access.key = name := by
  simp [reads]

theorem holds_iff {name : Nat} {found : List Access} :
    holds name found = true ↔ ∃ access ∈ found, name ∈ access.bound := by
  simp [holds]

/-- A lookup is found only where a form of its location opens. -/
theorem access_has_form {forms : List Form} {location : Nat} {tokens : List Token}
    {access : Access} : ∀ {scopes : Scopes}, access ∈ accesses forms location scopes tokens →
      ∃ form ∈ forms, form.location = location ∧
        ∃ scopes' before after, tokens = before ++ after ∧
          accessAt form scopes' after = some access := by
  induction tokens with
  | nil => simp [accesses]
  | cons token rest ih =>
    intro scopes h
    simp only [accesses, List.mem_append, List.mem_filterMap, List.mem_filter, beq_iff_eq] at h
    rcases h with ⟨form, ⟨hform, hloc⟩, h⟩ | h
    · exact ⟨form, hform, hloc, scopes, [], token :: rest, rfl, h⟩
    · obtain ⟨form, hform, hloc, scopes', before, after, heq, h⟩ := ih h
      exact ⟨form, hform, hloc, scopes', token :: before, after, by simp [heq], h⟩

/-- A token that spells `name`. -/
def Token.spells (name : Nat) : Token → Prop
  | .word text => text = name
  | .literal text stem => text = name ∨ stem = some name
  | _ => False

theorem afterOpening_mem {opening : List Pattern} : ∀ {tokens rest : List Token},
    afterOpening opening tokens = some rest → ∀ token ∈ rest, token ∈ tokens := by
  induction opening with
  | nil => intro tokens rest h; simp only [afterOpening, Option.some.injEq] at h; simp [h]
  | cons pattern more ih =>
    intro tokens rest h token htoken
    cases tokens with
    | nil => cases pattern <;> simp [afterOpening] at h
    | cons first tokens =>
      cases pattern with
      | token expected =>
        simp only [afterOpening] at h
        split at h
        · exact List.mem_cons_of_mem _ (ih h token htoken)
        · cases h
      | anyWord =>
        cases first <;> simp only [afterOpening, reduceCtorEq] at h
        exact List.mem_cons_of_mem _ (ih h token htoken)

theorem labelledKey_spelled {label name : Nat} : ∀ {start : Bool} {depth : Nat}
    {tokens : List Token}, labelledKey label start depth tokens = some name →
      ∃ token ∈ tokens, token.spells name := by
  intro start depth tokens
  fun_induction labelledKey label start depth tokens with
  | case1 => simp
  | case2 => simp
  | case6 _ text stem rest =>
    intro hname
    exact ⟨.literal text stem, by simp, .inl (Option.some.inj hname)⟩
  | _ =>
    rename_i ih
    intro h
    obtain ⟨token, htoken, hspells⟩ := ih h
    exact ⟨token, List.mem_cons_of_mem _ htoken, hspells⟩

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
  · exact labelledKey_spelled h
  · cases h
  · exact ⟨_, List.mem_cons_of_mem _ List.mem_cons_self, Option.some.inj h⟩
  · exact ⟨_, List.mem_cons_of_mem _ List.mem_cons_self, .inl (Option.some.inj h)⟩
  · cases h

/-- A key comes from the cited code: some token there spells it. -/
theorem read_key_is_spelled {forms : List Form} {location name : Nat} {scopes : Scopes}
    {tokens : List Token} (h : reads name (accesses forms location scopes tokens) = true) :
    ∃ token ∈ tokens, token.spells name := by
  obtain ⟨access, hmem, hkey⟩ := reads_iff.mp h
  obtain ⟨form, _, _, scopes', before, after, heq, haccess⟩ := access_has_form hmem
  unfold accessAt at haccess
  split at haccess
  · cases haccess
  · rename_i rest hrest
    split at haccess
    · cases haccess
    · rename_i key hread
      obtain ⟨token, htoken, hspells⟩ := readKey_spelled hread
      have hname : key = name := by
        have := Option.some.inj haccess
        rw [← this] at hkey
        exact hkey
      refine ⟨token, ?_, hname ▸ hspells⟩
      rw [heq]
      exact List.mem_append_right _ (afterOpening_mem hrest token htoken)

/-! ## What anchors -/

/-- The whole rule. -/
theorem anchors_iff {forms : List Form} {location name : Nat} {identifier : Bool}
    {tokens : List Token} :
    anchors forms location name identifier tokens = true ↔
      (∃ access ∈ accesses forms location [] tokens, access.key = name) ∨
        (identifier = true ∧
          ∀ access ∈ accesses forms location [] tokens, name ∉ access.bound) := by
  simp only [anchors, Bool.or_eq_true, Bool.and_eq_true, Bool.not_eq_true', reads_iff]
  rw [Bool.eq_false_iff, ne_eq, holds_iff]
  simp

/-- The key that the code reads always anchors, whatever the variable is
called. -/
theorem read_key_anchors {forms : List Form} {location name : Nat} {identifier : Bool}
    {tokens : List Token} {access : Access}
    (hmem : access ∈ accesses forms location [] tokens) (hkey : access.key = name) :
    anchors forms location name identifier tokens = true :=
  anchors_iff.mpr (.inl ⟨access, hmem, hkey⟩)

/-- Issue #162: a name that holds the value of a lookup, when no lookup reads
that name, is refused. -/
theorem variable_name_refused {forms : List Form} {location name : Nat} {identifier : Bool}
    {tokens : List Token} {access : Access}
    (hmem : access ∈ accesses forms location [] tokens) (hbound : name ∈ access.bound)
    (hread : ∀ access ∈ accesses forms location [] tokens, access.key ≠ name) :
    anchors forms location name identifier tokens = false := by
  rw [Bool.eq_false_iff, ne_eq, anchors_iff]
  rintro (⟨other, hother, hkey⟩ | ⟨_, h⟩)
  · exact hread other hother hkey
  · exact h access hmem hbound

/-- Nothing else is newly refused: when the older rule accepts a name and this
one does not, the span binds that name to a lookup of another key. -/
theorem newly_refused_holds_another_key {forms : List Form} {location name : Nat}
    {tokens : List Token} (h : anchors forms location name true tokens = false) :
    ∃ access ∈ accesses forms location [] tokens,
      name ∈ access.bound ∧ access.key ≠ name := by
  rw [Bool.eq_false_iff, ne_eq, anchors_iff, not_or] at h
  obtain ⟨hread, hholds⟩ := h
  simp only [true_and, Classical.not_forall, Classical.not_not] at hholds
  obtain ⟨access, hmem, hbound⟩ := hholds
  exact ⟨access, hmem, hbound, fun hkey => hread ⟨access, hmem, hkey⟩⟩

/-- Without a lookup in this location the older rule decides alone. -/
theorem no_lookup_keeps_identifier_rule {forms : List Form} {location name : Nat}
    {identifier : Bool} {tokens : List Token}
    (h : accesses forms location [] tokens = []) :
    anchors forms location name identifier tokens = identifier := by
  simp [anchors, h, reads, holds]

/-- A name that neither rule finds is refused. -/
theorem anchor_needs_evidence {forms : List Form} {location name : Nat} {identifier : Bool}
    {tokens : List Token} (h : anchors forms location name identifier tokens = true) :
    identifier = true ∨ ∃ token ∈ tokens, token.spells name := by
  rcases anchors_iff.mp h with h | h
  · exact .inr (read_key_is_spelled (reads_iff.mpr h))
  · exact .inl h.1

/-- Forms for another location change nothing: a query lookup says nothing about
a path parameter in the same handler. -/
theorem other_locations_do_not_count {forms : List Form} {location name : Nat}
    {identifier : Bool} {tokens : List Token} :
    anchors (forms.filter (·.location == location)) location name identifier tokens =
      anchors forms location name identifier tokens := by
  have h : ∀ tokens scopes, accesses (forms.filter (·.location == location)) location scopes
      tokens = accesses forms location scopes tokens := by
    intro tokens
    induction tokens with
    | nil => simp [accesses]
    | cons token rest ih => simp [accesses, ih, List.filter_filter]
  simp [anchors, h]

end Nasca.ParamKey
