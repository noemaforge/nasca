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
  some lookup reads that name too, or the name is itself passed as a string, as
  in `limit = queryInt(r, "limit", 0)` before a fallback to an older key.
* Any other name is left to the older identifier rule. A typed extractor, a key
  held in a constant or a helper that the table does not know excludes nothing.

A handler that computes a value from its own name and an older key inside a
call, as in `limit = int(limit or q.max)`, and a name given to a whole
expression that only contains a lookup, as in `const search = (req) => {...}`,
are bound like any other. A copy, as in `a = q.max; limit = a`, is not.

`keyAnchors` uses the same table for two elements that no variable names: a
response header, anchored by a call that sets it (issue #193), and an API key,
anchored by a call that reads the header it is sent in (issue #192). That call
shows that the code handles the header. It does not show that the route refuses a
request without it.

## What the lexer and the table owe the model

Openers and forms:

* `opener 0` is `(`, `opener 1` is `[` and `opener 2` is `{`; `readKey` depends
  on the first two. Openers and closers balance.
* The brackets of an attribute (`[FromQuery("max")]`, `#[MapQueryParameter]`)
  and the commas directly inside them are `symbol`, so that `declared` reads
  past them.
* The angle brackets of a type and what is between them are left out.
* A form on a variable, such as `q.Get("max")`, is in the table only for a
  variable that the span binds to exactly the request's record, as in
  `q := r.URL.Query()`. On any receiver it would match every map and cache.

Names:

* The name stays a `word` before its `binder`, and `binder` carries it:
  `limit = ` is `word limit, binder [limit]`. A binder without a name before it,
  as after `"limit"`, `x[i]` or `)`, carries none.
* In `limit: T = f()` both binders carry `limit`. Otherwise each binder carries
  the name just before it, as in `limit = page = f()`.
* `limit, err := f()` binds both names, but only in Go's `:=` and in an
  assignment that is a whole statement, never among arguments, parameters or
  the entries of an object. `Some(limit) = f()` binds the inner name.
* Python's `:=` is a binder. `||=`, `&&=`, `??=`, `+=` and their kind keep the
  old value, so they are `symbol`, as are comparisons, arrows and the `:` of a
  conditional.
* Destructuring of exactly a record is written out before anything else:
  `{ max: limit, page = 1, ...rest } = req.query` becomes
  `limit = req.query.max; page = req.query.page`. Defaults and the rest are
  dropped, and so are a cast and an empty default after the record. Any other
  destructuring, and a nested pattern, is left as it is; so
  is `const { query } = req`, which gives `query` no form.

Statements:

* `stop` marks `;`, and in Go, JavaScript, TypeScript, Python, Ruby, Kotlin and
  Swift a line end that ends a statement: not when the innermost open group is
  `(` or `[`, nor where the line continues. The lines of Go's `var ( ... )` are
  statements all the same.
* `stop` also follows the body of a C# or Java member, and stands before the block of
  Rust's `let ... else`.
* `stop` also stands for the `:` of a block or a case, and before the `{` that
  opens the body of an `if`, `while`, `for` or `switch` whose head has a binder:
  the names of its head are not bound to its body. A closure's body has none before it.

Ids:

* They are made for one location. Header names that differ in case are equal
  only when the element itself is a header: a header parameter, a response
  header, or the header of an API key.
* A header that a response sets, and a header that holds an API key, are
  locations of their own. The calls that set a response header are no evidence
  for a request's header, nor the other way round. An API key has only those
  lookups whose receiver is the request: `resp.Header.Get("X-Key")` reads what
  another service answered, and so does `resp.request.headers["X-Key"]`. An
  assignment to such a key, or its deletion, is no lookup. A call that sets a
  header has a value after the name; without one it reads the header. What does
  not count is made a `symbol`, which takes evidence away and adds none.
* `identifier` is the older rule on the original text. Its other spellings of a
  name (`pageSize` for `page_size`) are never given to `anchors`.
* PHP's `$` is left out of variables, but `$_GET` stays a word of its own.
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
  /-- What gives `names` to what follows it: `=`, `:=`, or the `:` of a label or
  a type annotation. The names were `word`s before it. -/
  | binder (names : List Nat)
  /-- `(` is 0, `[` is 1 and `{` is 2. -/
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
  | true, 0, .word name :: .binder names :: .literal text stem :: rest =>
    if name = label && argumentEnds rest then some text
    else labelledKey label false 0 (.binder names :: .literal text stem :: rest)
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

/-- The words of the declaration, outside nested groups, up to its type or
default. -/
def declared : (depth : Nat) → List Token → List Nat
  | _, [] => []
  | depth, .opener _ :: rest => declared (depth + 1) rest
  | 0, .closer :: _ => []
  | depth + 1, .closer :: rest => declared depth rest
  | 0, .comma :: _ => []
  | 0, .stop :: _ => []
  | 0, .binder _ :: _ => []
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
the whole block is bound to `limit`. A name whose own value comes first, as in
`limit = limit or q.max`, keeps that value, so it is not bound. The last binder
of a name decides, so a type between them changes nothing. -/
def step (scopes : Scopes) (token : Token) (rest : List Token) : Scopes :=
  match token, scopes, rest with
  | .opener _, _, _ => [] :: scopes
  | .closer, _ :: outer, _ => outer
  | .comma, _ :: outer, _ => [] :: outer
  | .stop, _ :: outer, _ => [] :: outer
  | .binder names, own :: outer, next => (fresh names next ++ own.filter (!names.contains ·)) :: outer
  | .binder names, [], next => [fresh names next]
  | _, _, _ => scopes
where
  /-- The names whose own value does not come next. -/
  fresh (names : List Nat) (next : List Token) : List Nat :=
    names.filter fun name => next.head? != some (.word name)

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

/-- Whether `name` is a whole string argument or index somewhere in the span.
`started` says that an argument starts here. The location is not known, so a
header read as `limit` also keeps a query parameter of that name. -/
def passed (name : Nat) : (started : Bool) → List Token → Bool
  | _, [] => false
  | started, .literal text _ :: rest =>
    (started && text == name && argumentEnds rest) || passed name false rest
  | _, .opener _ :: rest => passed name true rest
  | _, .comma :: rest => passed name true rest
  | _, _ :: rest => passed name false rest

/-- Whether the span anchors a parameter called `name` in `location`.
`identifier` is the answer of the older rule. -/
def anchors (forms : List Form) (location name : Nat) (identifier : Bool)
    (tokens : List Token) : Bool :=
  let found := accesses forms location [] tokens
  reads name found || (identifier && (!holds name found || passed name false tokens))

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
  | case6 _ _ text stem rest =>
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

/-- The scopes after `before`, when `after` follows it. -/
def walk (scopes : Scopes) : (before after : List Token) → Scopes
  | [], _ => scopes
  | token :: before, after => walk (step scopes token (before ++ after)) before after

theorem accesses_suffix {forms : List Form} {location : Nat} {after : List Token}
    {access : Access} : ∀ {before : List Token} {scopes : Scopes},
      access ∈ accesses forms location (walk scopes before after) after →
        access ∈ accesses forms location scopes (before ++ after) := by
  intro before
  induction before with
  | nil => exact id
  | cons token before ih =>
    intro scopes h
    simp only [List.cons_append, accesses, List.mem_append]
    exact .inr (ih h)

/-- No lookup is missed: wherever a form of the location opens and its key can be
read, the lookup is found, with the names in scope there. -/
theorem every_lookup_is_found {forms : List Form} {form : Form} {location key : Nat}
    {scopes : Scopes} {before after rest : List Token} (hform : form ∈ forms)
    (hloc : form.location = location) (hne : after ≠ [])
    (hopen : afterOpening form.opening after = some rest)
    (hread : readKey form.shape rest = some key) :
    ⟨key, if form.annotates then declared 0 (afterGroup 0 rest)
        else (walk scopes before after).flatten⟩ ∈
      accesses forms location scopes (before ++ after) := by
  apply accesses_suffix
  cases after with
  | nil => exact absurd rfl hne
  | cons token after =>
    simp only [accesses, List.mem_append, List.mem_filterMap, List.mem_filter, beq_iff_eq]
    exact .inl ⟨form, ⟨hform, hloc⟩, by simp [accessAt, hopen, hread]⟩

theorem walk_append {after : List Token} : ∀ {first second : List Token} {scopes : Scopes},
    walk scopes (first ++ second) after =
      walk (walk scopes first (second ++ after)) second after := by
  intro first
  induction first with
  | nil => intro second scopes; rfl
  | cons token first ih => intro second scopes; simp [walk, ih]

/-- A name given directly to a lookup is bound to it. -/
theorem given_name_is_bound {forms : List Form} {form : Form} {location key name : Nat}
    {scopes : Scopes} {before after rest : List Token} {names : List Nat}
    (hform : form ∈ forms) (hloc : form.location = location)
    (hbefore : form.annotates = false) (hne : after ≠ [])
    (hopen : afterOpening form.opening after = some rest)
    (hread : readKey form.shape rest = some key)
    (hname : name ∈ names) (hfresh : after.head? ≠ some (.word name)) :
    ∃ access ∈ accesses forms location scopes (before ++ .binder names :: after),
      access.key = key ∧ name ∈ access.bound := by
  have h := every_lookup_is_found (scopes := scopes) (before := before ++ [.binder names])
    hform hloc hne hopen hread
  simp only [hbefore, List.append_assoc, List.singleton_append] at h
  refine ⟨_, h, rfl, ?_⟩
  have hmem : name ∈ step.fresh names after := by
    simp [step.fresh, hname, hfresh]
  simp only [Bool.false_eq_true, ite_false, walk_append, walk, List.nil_append]
  cases walk scopes before ([.binder names] ++ after) with
  | nil => simp [step, hmem]
  | cons own outer => simp [step, hmem]

/-! ## What anchors -/

/-- The whole rule. -/
theorem anchors_iff {forms : List Form} {location name : Nat} {identifier : Bool}
    {tokens : List Token} :
    anchors forms location name identifier tokens = true ↔
      (∃ access ∈ accesses forms location [] tokens, access.key = name) ∨
        (identifier = true ∧
          ((∀ access ∈ accesses forms location [] tokens, name ∉ access.bound) ∨
            passed name false tokens = true)) := by
  simp only [anchors, Bool.or_eq_true, Bool.and_eq_true, Bool.not_eq_true', reads_iff]
  rw [Bool.eq_false_iff, ne_eq, holds_iff]
  simp

/-- The key that the code reads always anchors, whatever the variable is
called. -/
theorem read_key_anchors {forms : List Form} {form : Form} {location name : Nat}
    {identifier : Bool} {before after rest : List Token} (hform : form ∈ forms)
    (hloc : form.location = location) (hne : after ≠ [])
    (hopen : afterOpening form.opening after = some rest)
    (hread : readKey form.shape rest = some name) :
    anchors forms location name identifier (before ++ after) = true :=
  anchors_iff.mpr (.inl ⟨_, every_lookup_is_found hform hloc hne hopen hread, rfl⟩)

/-- Exactly what is newly refused: a name that the older rule accepts is refused
when the span binds it to a lookup, no lookup reads it, and it is not passed as
a string. -/
theorem newly_refused_iff {forms : List Form} {location name : Nat} {tokens : List Token} :
    anchors forms location name true tokens = false ↔
      (∃ access ∈ accesses forms location [] tokens, name ∈ access.bound) ∧
        (∀ access ∈ accesses forms location [] tokens, access.key ≠ name) ∧
          passed name false tokens = false := by
  rw [Bool.eq_false_iff, ne_eq, anchors_iff]
  simp only [true_and, not_or, not_exists, not_and, Classical.not_forall, Classical.not_not,
    Bool.not_eq_true]
  constructor
  · rintro ⟨hread, ⟨access, hmem, hbound⟩, hpassed⟩
    exact ⟨⟨access, hmem, hbound⟩, hread, hpassed⟩
  · rintro ⟨⟨access, hmem, hbound⟩, hread, hpassed⟩
    exact ⟨hread, ⟨access, hmem, hbound⟩, hpassed⟩

/-- Issue #162: `name` is given directly to a lookup of another key. Unless the span also
reads it or passes it as a string, it does not anchor. -/
theorem variable_name_refused {forms : List Form} {form : Form} {location key name : Nat}
    {identifier : Bool} {before after rest : List Token} {names : List Nat}
    (hform : form ∈ forms) (hloc : form.location = location)
    (hbefore : form.annotates = false) (hne : after ≠ [])
    (hopen : afterOpening form.opening after = some rest)
    (hkey : readKey form.shape rest = some key)
    (hname : name ∈ names) (hfresh : after.head? ≠ some (.word name))
    (hread : ∀ access ∈ accesses forms location [] (before ++ .binder names :: after),
      access.key ≠ name)
    (hpassed : passed name false (before ++ .binder names :: after) = false) :
    anchors forms location name identifier (before ++ .binder names :: after) = false := by
  cases identifier with
  | true =>
    obtain ⟨access, hmem, _, hbound⟩ := given_name_is_bound (scopes := []) (before := before)
      hform hloc hbefore hne hopen hkey hname hfresh
    exact newly_refused_iff.mpr ⟨⟨access, hmem, hbound⟩, hread, hpassed⟩
  | false =>
    rw [Bool.eq_false_iff, ne_eq, anchors_iff]
    rintro (⟨access, hmem, h⟩ | ⟨h, _⟩)
    · exact hread access hmem h
    · cases h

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

/-! ## Evidence that names a key

A header that a response sets (issue #193) and a header that holds an API key
(issue #192) are anchored by a call that names exactly that header. The older
rule for the element, given as `other`, still counts. -/

/-- Whether the span is evidence for `name`: the older rule says so, or a call in
`location` names it. -/
def keyAnchors (forms : List Form) (location name : Nat) (other : Bool)
    (tokens : List Token) : Bool :=
  other || reads name (accesses forms location [] tokens)

theorem keyAnchors_iff {forms : List Form} {location name : Nat} {other : Bool}
    {tokens : List Token} :
    keyAnchors forms location name other tokens = true ↔
      other = true ∨ ∃ access ∈ accesses forms location [] tokens, access.key = name := by
  simp [keyAnchors, reads_iff]

/-- Nothing that the older rule accepts is refused. -/
theorem key_rule_only_adds {forms : List Form} {location name : Nat} {tokens : List Token} :
    keyAnchors forms location name true tokens = true := by
  simp [keyAnchors]

/-- A recognised call anchors the name that it has in the key's place. -/
theorem named_key_anchors {forms : List Form} {form : Form} {location name : Nat}
    {other : Bool} {before after rest : List Token} (hform : form ∈ forms)
    (hloc : form.location = location) (hne : after ≠ [])
    (hopen : afterOpening form.opening after = some rest)
    (hkey : readKey form.shape rest = some name) :
    keyAnchors forms location name other (before ++ after) = true := by
  rw [keyAnchors_iff]
  right
  exact ⟨_, every_lookup_is_found (scopes := []) (before := before) hform hloc hne hopen hkey,
    rfl⟩

/-- Without the older rule, the evidence is a recognised call for that location
whose key is the name: another key, another location or a mere mention of the
name does not count. -/
theorem key_evidence_is_a_call {forms : List Form} {location name : Nat} {tokens : List Token}
    (h : keyAnchors forms location name false tokens = true) :
    (∃ form ∈ forms, form.location = location ∧
      ∃ before after rest, tokens = before ++ after ∧
        afterOpening form.opening after = some rest ∧ readKey form.shape rest = some name) := by
  rcases keyAnchors_iff.mp h with h | ⟨access, hmem, hname⟩
  · cases h
  · obtain ⟨form, hform, hloc, scopes', before, after, htokens, hat⟩ := access_has_form hmem
    simp only [accessAt] at hat
    split at hat
    · cases hat
    · rename_i rest hopen
      split at hat
      · cases hat
      · rename_i key hkey
        cases hat
        exact ⟨form, hform, hloc, before, after, rest, htokens, hopen, by rw [hkey, ← hname]⟩

end Nasca.ParamKey
