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
response header, anchored by a call or record literal that sets it (issues #193
and #210), and an API key, anchored by a call that reads the header it is sent
in (issues #192 and #211). That call shows that the code handles the header. It
does not show that the route refuses a request without it.

* `Shape.labelledWith label companion` (issue #210) models named-field record
  literals such as Blood's `Header { name: "Retry-After", value: "..." }`: both
  the key field and a non-empty companion value field must appear at depth 0, in
  either order.
* `keyAnchorsWith` (issue #211) resolves a single identifier
  (`DEFAULT_PASSCODE_HEADER`) or scoped member chain (`g.passcodeHeader`,
  `keel.gate.DEFAULT_PASSCODE_HEADER`) in a key slot through a pure table of
  constant/default-field `Bindings`. Unbound identifiers, conflicting
  (ambiguous) bindings, and alias cycles all fail closed (`none`). With empty
  bindings `[]`, `keyAnchorsWith` is identical to `keyAnchors`.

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
  /-- A labelled key field in a record literal that also carries a non-empty
  depth-0 `companion` field, in either order (issue #210):
  `Header { name: "Retry-After", value: "..." }` or
  `Header { value: "1", name: "Retry-After" }`. -/
  | labelledWith (label : Nat) (companion : Nat)
  /-- A member or an index of a record: `query.max`, `query["max"]`. -/
  | record
  deriving DecidableEq, Repr

/-- Right-hand side of a constant or default-field binding (issue #211). -/
inductive BindingRhs where
  /-- Bound directly to a key string literal id. -/
  | lit (val : Nat)
  /-- Bound to another constant or field identifier id. -/
  | alias (target : Nat)
  deriving DecidableEq, Repr

/-- Table of constant and default-field bindings: `(identifier, rhs)`.
Identical duplicate entries agree; two distinct RHS entries for the same
identifier are ambiguous and fail closed. -/
abbrev Bindings := List (Nat × BindingRhs)

/-- The unique binding of `ident`, or `none` when absent or conflicting. -/
def lookupUnique (bindings : Bindings) (ident : Nat) : Option BindingRhs :=
  match bindings.filterMap fun (k, rhs) => if k == ident then some rhs else none with
  | [] => none
  | first :: rest => if rest.all (· == first) then some first else none

/-- Follow unambiguous bindings from `ident` for at most `fuel` steps. -/
def resolveFuel (bindings : Bindings) : (fuel : Nat) → (ident : Nat) → Option Nat
  | 0, _ => none
  | fuel + 1, ident =>
    match lookupUnique bindings ident with
    | none => none
    | some (.lit val) => some val
    | some (.alias target) => resolveFuel bindings fuel target

/-- Resolve `ident` through `bindings` with fuel bounded by `bindings.length`.
Unbound identifiers, conflicting bindings, and alias cycles all fail closed
(`none`). -/
def resolve (bindings : Bindings) (ident : Nat) : Option Nat :=
  resolveFuel bindings bindings.length ident

/-- `ResolvesTo bindings ident val` holds when `ident` reaches `.lit val`
through a finite chain of unambiguous bindings in `bindings`. -/
inductive ResolvesTo (bindings : Bindings) : Nat → Nat → Prop where
  | lit {ident val : Nat} :
      lookupUnique bindings ident = some (.lit val) →
      ResolvesTo bindings ident val
  | alias {ident target val : Nat} :
      lookupUnique bindings ident = some (.alias target) →
      ResolvesTo bindings target val →
      ResolvesTo bindings ident val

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

/-- Read a single identifier (`x`) or scoped member chain (`a.b.c`) at the
start of `tokens`, returning its final identifier and the remaining tokens. -/
def scopedIdent : List Token → Option (Nat × List Token)
  | .word text :: rest => some (go text rest)
  | _ => none
where
  go (last : Nat) : List Token → Nat × List Token
    | .scope :: .word next :: rest => go next rest
    | rest => (last, rest)

/-- Whether a non-empty value expression starts here (not empty, comma, closer,
statement stop, or stray binder). -/
def hasFieldValue : List Token → Bool
  | [] => false
  | .comma :: _ => false
  | .closer :: _ => false
  | .stop :: _ => false
  | .binder _ :: _ => false
  | _ :: _ => true

/-- Whether the current group has a depth-0 field labelled `companion` whose
value expression is non-empty. `start` says that a field starts here, and
`depth` counts nested groups. -/
def hasCompanion (companion : Nat) : (start : Bool) → (depth : Nat) → List Token → Bool
  | _, _, [] => false
  | _, 0, .closer :: _ => false
  | _, depth + 1, .closer :: rest => hasCompanion companion false depth rest
  | _, depth, .opener _ :: rest => hasCompanion companion false (depth + 1) rest
  | _, 0, .comma :: rest => hasCompanion companion true 0 rest
  | true, 0, .word name :: .binder names :: rest =>
    (name == companion && hasFieldValue rest) ||
      hasCompanion companion false 0 (.binder names :: rest)
  | _, depth, _ :: rest => hasCompanion companion false depth rest

/-- The key argument labelled `label` in the group that `tokens` is in,
resolving single identifiers and scoped member chains through `bindings`.
`start` says that an argument starts here, and `depth` counts nested groups. -/
def labelledKeyWith (bindings : Bindings) (label : Nat) :
    (start : Bool) → (depth : Nat) → List Token → Option Nat
  | _, _, [] => none
  | _, 0, .closer :: _ => none
  | _, depth + 1, .closer :: rest => labelledKeyWith bindings label false depth rest
  | _, depth, .opener _ :: rest => labelledKeyWith bindings label false (depth + 1) rest
  | _, 0, .comma :: rest => labelledKeyWith bindings label true 0 rest
  | true, 0, .word name :: .binder names :: rest =>
    if name == label then
      match rest with
      | .literal text _ :: after =>
        if argumentEnds after then some text
        else labelledKeyWith bindings label false 0 (.binder names :: rest)
      | _ =>
        match scopedIdent rest with
        | some (ident, after) =>
          if argumentEnds after then
            match resolve bindings ident with
            | some text => some text
            | none => labelledKeyWith bindings label false 0 (.binder names :: rest)
          else labelledKeyWith bindings label false 0 (.binder names :: rest)
        | none => labelledKeyWith bindings label false 0 (.binder names :: rest)
    else labelledKeyWith bindings label false 0 (.binder names :: rest)
  | _, depth, _ :: rest => labelledKeyWith bindings label false depth rest

/-- The literal argument labelled `label` in the group that `tokens` is in.
`start` says that an argument starts here, and `depth` counts nested groups. -/
def labelledKey (label : Nat) (start : Bool) (depth : Nat) (tokens : List Token) : Option Nat :=
  labelledKeyWith [] label start depth tokens

/-- The key after a form's opening, written either as a whole literal/member or
as a single identifier / scoped member chain resolving through `bindings`. A
member that is called, as in `query.toString()`, is a method. -/
def readKeyWith (bindings : Bindings) : Shape → List Token → Option Nat
  | .argument, .literal text _ :: rest => if argumentEnds rest then some text else none
  | .argument, rest =>
    match scopedIdent rest with
    | some (ident, after) => if argumentEnds after then resolve bindings ident else none
    | none => none
  | .stem, .literal _ stem :: rest => if argumentEnds rest then stem else none
  | .labelled label, rest => labelledKeyWith bindings label true 0 rest
  | .labelledWith label companion, rest =>
    if label != companion && hasCompanion companion true 0 rest then
      labelledKeyWith bindings label true 0 rest
    else none
  | .record, .scope :: .word _ :: .opener 0 :: _ => none
  | .record, .scope :: .word text :: _ => some text
  | .record, .opener 1 :: .literal text _ :: .closer :: _ => some text
  | .record, .opener 1 :: rest =>
    match scopedIdent rest with
    | some (ident, .closer :: _) => resolve bindings ident
    | _ => none
  | _, _ => none

/-- The key after a form's opening, when it is written there as a whole literal
or member. A member that is called, as in `query.toString()`, is a method. -/
def readKey (shape : Shape) (rest : List Token) : Option Nat :=
  readKeyWith [] shape rest

/-- Whether `tokens` is a single depth-0 field expression: balanced openers and
closers, with no comma or unmatched closer at depth 0. -/
def balancedField : (depth : Nat) → List Token → Bool
  | 0, [] => true
  | _ + 1, [] => false
  | 0, .comma :: _ => false
  | 0, .closer :: _ => false
  | depth, .opener _ :: rest => balancedField (depth + 1) rest
  | depth + 1, .closer :: rest => balancedField depth rest
  | depth, _ :: rest => balancedField depth rest

/-- Whether `tokens` has balanced openers and closers starting at `depth` and
ending at depth `0` (commas allowed at every depth). -/
def balancedGroup : (depth : Nat) → List Token → Bool
  | 0, [] => true
  | _ + 1, [] => false
  | depth, .opener _ :: rest => balancedGroup (depth + 1) rest
  | 0, .closer :: _ => false
  | depth + 1, .closer :: rest => balancedGroup depth rest
  | depth, _ :: rest => balancedGroup depth rest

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

/-- The lookup that `form` finds at the start of `tokens`, resolving bound
constant/field keys through `bindings`. -/
def accessAtWith (bindings : Bindings) (form : Form) (scopes : Scopes)
    (tokens : List Token) : Option Access :=
  match afterOpening form.opening tokens with
  | none => none
  | some rest =>
    match readKeyWith bindings form.shape rest with
    | none => none
    | some key =>
      some ⟨key, if form.annotates then declared 0 (afterGroup 0 rest) else scopes.flatten⟩

/-- The lookup that `form` finds at the start of `tokens`. -/
def accessAt (form : Form) (scopes : Scopes) (tokens : List Token) : Option Access :=
  accessAtWith [] form scopes tokens

/-- Every lookup in one location, in source order, resolving bound keys through
`bindings`. -/
def accessesWith (bindings : Bindings) (forms : List Form) (location : Nat) :
    Scopes → List Token → List Access
  | _, [] => []
  | scopes, token :: rest =>
    (forms.filter (·.location == location)).filterMap (accessAtWith bindings · scopes (token :: rest)) ++
      accessesWith bindings forms location (step scopes token rest) rest

/-- Every lookup in one location, in source order. -/
def accesses (forms : List Form) (location : Nat) (scopes : Scopes)
    (tokens : List Token) : List Access :=
  accessesWith [] forms location scopes tokens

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

/-! ## Constant and default-field binding resolution (issue #211) -/

theorem lookupUnique_empty_none (ident : Nat) : lookupUnique [] ident = none := rfl

theorem lookupUnique_some_mem {bindings : Bindings} {ident : Nat} {rhs : BindingRhs}
    (h : lookupUnique bindings ident = some rhs) : (ident, rhs) ∈ bindings := by
  unfold lookupUnique at h
  split at h
  · cases h
  · rename_i first rest hf
    split at h
    · cases h
      have hmem : rhs ∈ bindings.filterMap (fun (k, r) => if k == ident then some r else none) := by
        rw [hf]; exact List.mem_cons_self
      rw [List.mem_filterMap] at hmem
      obtain ⟨⟨k, r⟩, hkb, hopt⟩ := hmem
      by_cases hk : k = ident
      · subst hk
        simp only [beq_self_eq_true, ite_true, Option.some.injEq] at hopt
        subst hopt
        exact hkb
      · have hne : (k == ident) = false := beq_false_of_ne hk
        simp [hne] at hopt
    · cases h

theorem lookupUnique_some_unique {bindings : Bindings} {ident : Nat} {rhs rhs' : BindingRhs}
    (h : lookupUnique bindings ident = some rhs) (hmem : (ident, rhs') ∈ bindings) :
    rhs' = rhs := by
  unfold lookupUnique at h
  have hin : rhs' ∈ bindings.filterMap (fun (k, r) => if k == ident then some r else none) := by
    rw [List.mem_filterMap]
    exact ⟨(ident, rhs'), hmem, by simp⟩
  split at h
  · rename_i hf
    rw [hf] at hin; cases hin
  · rename_i first rest hf
    rw [hf] at hin
    split at h
    · rename_i hall
      cases h
      rcases List.mem_cons.mp hin with rfl | hrest
      · rfl
      · simp only [List.all_eq_true, beq_iff_eq] at hall
        exact hall rhs' hrest
    · cases h

/-- Conflicting bindings for the same identifier fail closed (`none`). -/
theorem lookupUnique_ambiguous_none {bindings : Bindings} {ident : Nat}
    {rhs1 rhs2 : BindingRhs} (h1 : (ident, rhs1) ∈ bindings) (h2 : (ident, rhs2) ∈ bindings)
    (hne : rhs1 ≠ rhs2) : lookupUnique bindings ident = none := by
  cases h : lookupUnique bindings ident with
  | none => rfl
  | some rhs =>
    have e1 := lookupUnique_some_unique h h1
    have e2 := lookupUnique_some_unique h h2
    exact absurd (e1.trans e2.symm) hne

/-- An identifier with no entry in `bindings` looks up to `none`. -/
theorem lookupUnique_unbound_none {bindings : Bindings} {ident : Nat}
    (h : ∀ rhs, (ident, rhs) ∉ bindings) : lookupUnique bindings ident = none := by
  cases hl : lookupUnique bindings ident with
  | none => rfl
  | some rhs => exact absurd (lookupUnique_some_mem hl) (h rhs)

/-- Empty bindings never resolve a word. -/
theorem resolve_empty_none (ident : Nat) : resolve [] ident = none := rfl

/-- An identifier with no entry in `bindings` never resolves. -/
theorem resolve_unbound_none {bindings : Bindings} {ident : Nat}
    (h : ∀ rhs, (ident, rhs) ∉ bindings) : resolve bindings ident = none := by
  unfold resolve
  cases bindings.length with
  | zero => rfl
  | succ n => simp [resolveFuel, lookupUnique_unbound_none h]

/-- Conflicting bindings for the same identifier return `none`. -/
theorem resolve_ambiguous_none {bindings : Bindings} {ident : Nat}
    {rhs1 rhs2 : BindingRhs} (h1 : (ident, rhs1) ∈ bindings) (h2 : (ident, rhs2) ∈ bindings)
    (hne : rhs1 ≠ rhs2) : resolve bindings ident = none := by
  unfold resolve
  cases bindings.length with
  | zero => rfl
  | succ n => simp [resolveFuel, lookupUnique_ambiguous_none h1 h2 hne]

/-- Any set of identifiers closed under `alias` steps (self-loops, n-cycles,
and lassos entering a cycle) never resolves at any fuel budget. -/
theorem resolveFuel_cycle_none {bindings : Bindings} {closed : Nat → Prop}
    (hclosed : ∀ k, closed k → ∃ next, closed next ∧ lookupUnique bindings k = some (.alias next)) :
    ∀ fuel k, closed k → resolveFuel bindings fuel k = none := by
  intro fuel
  induction fuel with
  | zero => intro _ _; rfl
  | succ fuel ih =>
    intro k hk
    obtain ⟨next, hnext, hlook⟩ := hclosed k hk
    simp [resolveFuel, hlook, ih next hnext]

/-- Cycles (and chains entering a cycle) fail closed (`none`). -/
theorem resolve_cycle_none {bindings : Bindings} {closed : Nat → Prop}
    (hclosed : ∀ k, closed k → ∃ next, closed next ∧ lookupUnique bindings k = some (.alias next))
    {ident : Nat} (hmem : closed ident) : resolve bindings ident = none :=
  resolveFuel_cycle_none hclosed bindings.length ident hmem

theorem resolveFuel_sound {bindings : Bindings} :
    ∀ {fuel ident val : Nat}, resolveFuel bindings fuel ident = some val →
      ResolvesTo bindings ident val := by
  intro fuel
  induction fuel with
  | zero => intro _ _ h; simp [resolveFuel] at h
  | succ fuel ih =>
    intro ident val h
    unfold resolveFuel at h
    cases hl : lookupUnique bindings ident with
    | none => simp [hl] at h
    | some rhs =>
      rw [hl] at h
      cases rhs with
      | lit v =>
        cases h
        exact .lit hl
      | alias target =>
        exact .alias hl (ih h)

/-- If `resolve` returns `some val`, then `val` comes from an unambiguous chain
of bindings in `bindings` ending at `.lit val`. -/
theorem resolve_sound {bindings : Bindings} {ident val : Nat}
    (h : resolve bindings ident = some val) : ResolvesTo bindings ident val :=
  resolveFuel_sound h

/-- Every resolved value originates from an explicit `.lit val` entry in
`bindings`. -/
theorem resolvesTo_mem_lit {bindings : Bindings} {ident val : Nat}
    (h : ResolvesTo bindings ident val) : ∃ k, (k, .lit val) ∈ bindings := by
  induction h with
  | lit hl => exact ⟨_, lookupUnique_some_mem hl⟩
  | alias _ _ ih => exact ih

/-- Resolution through `bindings` is deterministic (unambiguous). -/
theorem resolvesTo_unique {bindings : Bindings} {ident v1 v2 : Nat}
    (h1 : ResolvesTo bindings ident v1) (h2 : ResolvesTo bindings ident v2) : v1 = v2 := by
  induction h1 with
  | lit hl1 =>
    cases h2 with
    | lit hl2 => rw [hl1] at hl2; cases hl2; rfl
    | alias hl2 _ => rw [hl1] at hl2; cases hl2
  | alias hl1 _ ih =>
    cases h2 with
    | lit hl2 => rw [hl1] at hl2; cases hl2
    | alias hl2 hrest2 =>
      rw [hl1] at hl2
      cases hl2
      exact ih hrest2

theorem resolvesTo_empty_false {ident val : Nat} : ¬ ResolvesTo [] ident val := by
  intro h
  cases h with
  | lit hl => simp [lookupUnique_empty_none] at hl
  | alias hl _ => simp [lookupUnique_empty_none] at hl

theorem resolvesTo_ambiguous_false {bindings : Bindings} {ident val : Nat}
    {rhs1 rhs2 : BindingRhs} (h1 : (ident, rhs1) ∈ bindings) (h2 : (ident, rhs2) ∈ bindings)
    (hne : rhs1 ≠ rhs2) : ¬ ResolvesTo bindings ident val := by
  intro h
  have hnone := lookupUnique_ambiguous_none h1 h2 hne
  cases h with
  | lit hl => rw [hnone] at hl; cases hl
  | alias hl _ => rw [hnone] at hl; cases hl

/-! ## What is read -/

theorem reads_iff {name : Nat} {found : List Access} :
    reads name found = true ↔ ∃ access ∈ found, access.key = name := by
  simp [reads]

theorem holds_iff {name : Nat} {found : List Access} :
    holds name found = true ↔ ∃ access ∈ found, name ∈ access.bound := by
  simp [holds]

/-- A lookup is found only where a form of its location opens. -/
theorem accessWith_has_form {bindings : Bindings} {forms : List Form} {location : Nat}
    {tokens : List Token} {access : Access} :
    ∀ {scopes : Scopes}, access ∈ accessesWith bindings forms location scopes tokens →
      ∃ form ∈ forms, form.location = location ∧
        ∃ scopes' before after, tokens = before ++ after ∧
          accessAtWith bindings form scopes' after = some access := by
  induction tokens with
  | nil => simp [accessesWith]
  | cons token rest ih =>
    intro scopes h
    simp only [accessesWith, List.mem_append, List.mem_filterMap, List.mem_filter, beq_iff_eq] at h
    rcases h with ⟨form, ⟨hform, hloc⟩, h⟩ | h
    · exact ⟨form, hform, hloc, scopes, [], token :: rest, rfl, h⟩
    · obtain ⟨form, hform, hloc, scopes', before, after, heq, h⟩ := ih h
      exact ⟨form, hform, hloc, scopes', token :: before, after, by simp [heq], h⟩

/-- A lookup is found only where a form of its location opens. -/
theorem access_has_form {forms : List Form} {location : Nat} {tokens : List Token}
    {access : Access} {scopes : Scopes} (h : access ∈ accesses forms location scopes tokens) :
    ∃ form ∈ forms, form.location = location ∧
      ∃ scopes' before after, tokens = before ++ after ∧
        accessAt form scopes' after = some access :=
  accessWith_has_form h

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

theorem scopedIdent_go_mem : ∀ {last : Nat} {tokens : List Token} {ident : Nat}
    {rest : List Token}, scopedIdent.go last tokens = (ident, rest) →
      ident = last ∨ Token.word ident ∈ tokens := by
  intro last tokens
  fun_induction scopedIdent.go last tokens with
  | case1 last next rest ih =>
    intro ident tail h
    rcases ih h with rfl | hmem
    · exact .inr (List.mem_cons_of_mem _ List.mem_cons_self)
    · exact .inr (List.mem_cons_of_mem _ (List.mem_cons_of_mem _ hmem))
  | case2 last rest =>
    intro ident tail h
    cases h
    exact .inl rfl

theorem scopedIdent_mem {tokens : List Token} {ident : Nat} {rest : List Token}
    (h : scopedIdent tokens = some (ident, rest)) : Token.word ident ∈ tokens := by
  cases tokens with
  | nil => simp [scopedIdent] at h
  | cons first tail =>
    cases first <;> simp only [scopedIdent, reduceCtorEq] at h
    · rename_i text
      have hgo := Option.some.inj h
      rcases scopedIdent_go_mem hgo with rfl | hmem
      · exact List.mem_cons_self
      · exact List.mem_cons_of_mem _ hmem

private theorem labelledKeyWith_word_binder (bindings : Bindings) (label wordName : Nat)
    (names : List Nat) (tail : List Token) :
    labelledKeyWith bindings label true 0 (.word wordName :: .binder names :: tail) =
      if wordName == label then
        match tail with
        | .literal text _ :: after =>
          if argumentEnds after then some text
          else labelledKeyWith bindings label false 0 (.binder names :: tail)
        | _ =>
          match scopedIdent tail with
          | some (ident, after) =>
            if argumentEnds after then
              match resolve bindings ident with
              | some text => some text
              | none => labelledKeyWith bindings label false 0 (.binder names :: tail)
            else labelledKeyWith bindings label false 0 (.binder names :: tail)
          | none => labelledKeyWith bindings label false 0 (.binder names :: tail)
      else labelledKeyWith bindings label false 0 (.binder names :: tail) := rfl

theorem labelledKeyWith_sound {bindings : Bindings} {label name : Nat} :
    ∀ {start : Bool} {depth : Nat} {tokens : List Token},
      labelledKeyWith bindings label start depth tokens = some name →
        (∃ stem, Token.literal name stem ∈ tokens) ∨
          ∃ ident, Token.word ident ∈ tokens ∧ ResolvesTo bindings ident name := by
  intro start depth tokens
  induction tokens generalizing start depth with
  | nil => intro h; simp [labelledKeyWith] at h
  | cons token rest ih =>
    intro h
    have lift : (∃ stem, Token.literal name stem ∈ rest) ∨
        (∃ ident, Token.word ident ∈ rest ∧ ResolvesTo bindings ident name) →
        (∃ stem, Token.literal name stem ∈ token :: rest) ∨
        (∃ ident, Token.word ident ∈ token :: rest ∧ ResolvesTo bindings ident name) := by
      rintro (⟨stem, hm⟩ | ⟨ident, hm, hr⟩)
      · exact .inl ⟨stem, List.mem_cons_of_mem _ hm⟩
      · exact .inr ⟨ident, List.mem_cons_of_mem _ hm, hr⟩
    cases token with
    | closer =>
      cases depth with
      | zero => simp [labelledKeyWith] at h
      | succ d => exact lift (ih h)
    | opener id => exact lift (ih h)
    | comma =>
      cases depth with
      | zero => exact lift (ih h)
      | succ d => exact lift (ih h)
    | word wordName =>
      cases start with
      | false => simp only [labelledKeyWith] at h; exact lift (ih h)
      | true =>
        cases depth with
        | succ d => simp only [labelledKeyWith] at h; exact lift (ih h)
        | zero =>
          cases rest with
          | nil => simp [labelledKeyWith] at h
          | cons next tail =>
            cases next with
            | binder names =>
              rw [labelledKeyWith_word_binder] at h
              split at h
              · cases tail with
                | nil =>
                  simp only [scopedIdent] at h
                  exact lift (ih h)
                | cons third more =>
                  cases third with
                  | literal text stem =>
                    simp only at h
                    split at h
                    · cases h
                      exact .inl ⟨stem, List.mem_cons_of_mem _ (List.mem_cons_of_mem _ List.mem_cons_self)⟩
                    · exact lift (ih h)
                  | _ =>
                    cases hs : scopedIdent (_ :: more) with
                    | none =>
                      rw [hs] at h
                      exact lift (ih h)
                    | some pair =>
                      obtain ⟨ident, after⟩ := pair
                      rw [hs] at h
                      simp only at h
                      split at h
                      · cases hr : resolve bindings ident with
                        | none =>
                          rw [hr] at h
                          exact lift (ih h)
                        | some val =>
                          rw [hr] at h
                          cases h
                          exact .inr ⟨ident, List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (scopedIdent_mem hs)), resolve_sound hr⟩
                      · exact lift (ih h)
              · exact lift (ih h)
            | _ =>
              change labelledKeyWith bindings label false 0 (_ :: tail) = some name at h
              exact lift (ih h)
    | _ => exact lift (ih h)

theorem labelledKey_spelled {label name : Nat} {start : Bool} {depth : Nat}
    {tokens : List Token} (h : labelledKey label start depth tokens = some name) :
    ∃ token ∈ tokens, token.spells name := by
  rcases labelledKeyWith_sound h with ⟨stem, hmem⟩ | ⟨_, _, hres⟩
  · exact ⟨.literal name stem, hmem, .inl rfl⟩
  · exact absurd hres resolvesTo_empty_false

/-- If `readKeyWith` returns `some name`, then `rest` either directly spells
`name` or holds a word (a single identifier or the leaf of a scoped member
chain) that unambiguously resolves to `name` in `bindings`. -/
theorem readKeyWith_sound {bindings : Bindings} {shape : Shape} {rest : List Token} {name : Nat}
    (h : readKeyWith bindings shape rest = some name) :
    (∃ token ∈ rest, token.spells name) ∨
      ∃ ident, Token.word ident ∈ rest ∧ ResolvesTo bindings ident name := by
  cases shape with
  | argument =>
    cases rest with
    | nil => simp [readKeyWith, scopedIdent] at h
    | cons first tail =>
      cases first with
      | literal text stem =>
        simp only [readKeyWith] at h
        split at h
        · cases h
          exact .inl ⟨.literal name stem, List.mem_cons_self, .inl rfl⟩
        · cases h
      | word wtext =>
        simp only [readKeyWith] at h
        cases hs : scopedIdent (.word wtext :: tail) with
        | none => simp [hs] at h
        | some pair =>
          obtain ⟨ident, after⟩ := pair
          rw [hs] at h
          simp only at h
          split at h
          · exact .inr ⟨ident, scopedIdent_mem hs, resolve_sound h⟩
          · cases h
      | _ => simp [readKeyWith, scopedIdent] at h
  | stem =>
    cases rest with
    | cons first tail =>
      cases first with
      | literal text stem =>
        simp only [readKeyWith] at h
        split at h
        · exact .inl ⟨.literal text stem, List.mem_cons_self, .inr h⟩
        · cases h
      | _ => simp [readKeyWith] at h
    | nil => simp [readKeyWith] at h
  | labelled label =>
    rcases labelledKeyWith_sound h with ⟨stem, hmem⟩ | hres
    · exact .inl ⟨.literal name stem, hmem, .inl rfl⟩
    · exact .inr hres
  | labelledWith label companion =>
    simp only [readKeyWith] at h
    split at h
    · rcases labelledKeyWith_sound h with ⟨stem, hmem⟩ | hres
      · exact .inl ⟨.literal name stem, hmem, .inl rfl⟩
      · exact .inr hres
    · cases h
  | record =>
    cases rest with
    | nil => simp [readKeyWith] at h
    | cons first tail =>
      cases first with
      | scope =>
        cases tail with
        | nil => simp [readKeyWith] at h
        | cons second more =>
          cases second with
          | word text =>
            cases more with
            | nil =>
              simp only [readKeyWith] at h
              cases h
              exact .inl ⟨.word name, List.mem_cons_of_mem _ List.mem_cons_self, rfl⟩
            | cons third rest' =>
              cases third with
              | opener id =>
                cases id with
                | zero => simp [readKeyWith] at h
                | succ k =>
                  simp only [readKeyWith] at h
                  cases h
                  exact .inl ⟨.word name, List.mem_cons_of_mem _ List.mem_cons_self, rfl⟩
              | _ =>
                simp only [readKeyWith] at h
                cases h
                exact .inl ⟨.word name, List.mem_cons_of_mem _ List.mem_cons_self, rfl⟩
          | _ => simp [readKeyWith] at h
      | opener id =>
        cases id with
        | zero => simp [readKeyWith] at h
        | succ k =>
          cases k with
          | zero =>
            cases tail with
            | nil => simp [readKeyWith, scopedIdent] at h
            | cons second more =>
              cases second with
              | literal text stem =>
                cases more with
                | cons third rest' =>
                  cases third with
                  | closer =>
                    simp only [readKeyWith] at h
                    cases h
                    exact .inl ⟨.literal name stem, List.mem_cons_of_mem _ List.mem_cons_self, .inl rfl⟩
                  | _ => simp [readKeyWith, scopedIdent] at h
                | nil => simp [readKeyWith, scopedIdent] at h
              | word wtext =>
                simp only [readKeyWith] at h
                cases hs : scopedIdent (.word wtext :: more) with
                | none => simp [hs] at h
                | some pair =>
                  obtain ⟨ident, after⟩ := pair
                  rw [hs] at h
                  cases after with
                  | nil => simp at h
                  | cons tok rest' =>
                    cases tok <;> simp at h
                    exact .inr ⟨ident, List.mem_cons_of_mem _ (scopedIdent_mem hs), resolve_sound h⟩
              | _ => simp [readKeyWith, scopedIdent] at h
          | succ _ => simp [readKeyWith] at h
      | _ => simp [readKeyWith] at h

theorem readKey_spelled {shape : Shape} {rest : List Token} {name : Nat}
    (h : readKey shape rest = some name) : ∃ token ∈ rest, token.spells name := by
  rcases readKeyWith_sound h with hspell | ⟨_, _, hres⟩
  · exact hspell
  · exact absurd hres resolvesTo_empty_false

/-- A key comes from the cited code: some token there spells it. -/
theorem read_key_is_spelled {forms : List Form} {location name : Nat} {scopes : Scopes}
    {tokens : List Token} (h : reads name (accesses forms location scopes tokens) = true) :
    ∃ token ∈ tokens, token.spells name := by
  obtain ⟨access, hmem, hkey⟩ := reads_iff.mp h
  obtain ⟨form, _, _, scopes', before, after, heq, haccess⟩ := access_has_form hmem
  unfold accessAt accessAtWith at haccess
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

/-- An identifier in an `argument` slot resolves strictly through `bindings`
(never self-resolves when unbound). -/
theorem readKeyWith_argument_word_eq {bindings : Bindings} {ident : Nat} {rest : List Token}
    (hends : argumentEnds rest = true) :
    readKeyWith bindings .argument (.word ident :: rest) = resolve bindings ident := by
  cases rest with
  | nil => simp [argumentEnds] at hends
  | cons tok tail =>
    cases tok <;> simp [argumentEnds] at hends
    · simp [readKeyWith, scopedIdent, scopedIdent.go, argumentEnds]
    · simp [readKeyWith, scopedIdent, scopedIdent.go, argumentEnds]

/-! ## Named-field record literals with companion value (issue #210) -/

theorem hasFieldValue_append {xs ys : List Token} (h : hasFieldValue xs = true) :
    hasFieldValue (xs ++ ys) = true := by
  cases xs with
  | nil => simp [hasFieldValue] at h
  | cons first tail =>
    cases first <;> simp [hasFieldValue] at h ⊢

theorem balancedField_skip_labelledKeyWith {bindings : Bindings} {label : Nat} :
    ∀ {depth : Nat} {xs rest : List Token}, balancedField depth xs = true →
      labelledKeyWith bindings label false depth (xs ++ rest) =
        labelledKeyWith bindings label false 0 rest := by
  intro depth xs
  induction xs generalizing depth with
  | nil =>
    intro rest h
    cases depth with
    | zero => rfl
    | succ d => simp [balancedField] at h
  | cons token tail ih =>
    intro rest h
    cases token with
    | opener id =>
      simp only [balancedField] at h
      simp only [List.cons_append, labelledKeyWith]
      exact ih h
    | closer =>
      cases depth with
      | zero => simp [balancedField] at h
      | succ d =>
        simp only [balancedField] at h
        simp only [List.cons_append, labelledKeyWith]
        exact ih h
    | comma =>
      cases depth with
      | zero => simp [balancedField] at h
      | succ d =>
        simp only [balancedField] at h
        simp only [List.cons_append, labelledKeyWith]
        exact ih h
    | _ =>
      cases depth with
      | zero =>
        simp only [balancedField] at h
        simp only [List.cons_append, labelledKeyWith]
        exact ih h
      | succ d =>
        simp only [balancedField] at h
        simp only [List.cons_append, labelledKeyWith]
        exact ih h

theorem balancedField_skip_hasCompanion {companion : Nat} :
    ∀ {depth : Nat} {xs rest : List Token}, balancedField depth xs = true →
      hasCompanion companion false depth (xs ++ rest) =
        hasCompanion companion false 0 rest := by
  intro depth xs
  induction xs generalizing depth with
  | nil =>
    intro rest h
    cases depth with
    | zero => rfl
    | succ d => simp [balancedField] at h
  | cons token tail ih =>
    intro rest h
    cases token with
    | opener id =>
      simp only [balancedField] at h
      simp only [List.cons_append, hasCompanion]
      exact ih h
    | closer =>
      cases depth with
      | zero => simp [balancedField] at h
      | succ d =>
        simp only [balancedField] at h
        simp only [List.cons_append, hasCompanion]
        exact ih h
    | comma =>
      cases depth with
      | zero => simp [balancedField] at h
      | succ d =>
        simp only [balancedField] at h
        simp only [List.cons_append, hasCompanion]
        exact ih h
    | _ =>
      cases depth with
      | zero =>
        simp only [balancedField] at h
        simp only [List.cons_append, hasCompanion]
        exact ih h
      | succ d =>
        simp only [balancedField] at h
        simp only [List.cons_append, hasCompanion]
        exact ih h

theorem balancedGroup_skip_labelledKeyWith_aux {bindings : Bindings} {label : Nat} :
    ∀ {d offset : Nat} {xs rest : List Token}, balancedGroup d xs = true →
      labelledKeyWith bindings label false (offset + d + 1) (xs ++ .closer :: rest) =
        labelledKeyWith bindings label false offset rest := by
  intro d offset xs
  induction xs generalizing d with
  | nil =>
    intro rest h
    cases d with
    | zero => simp [labelledKeyWith]
    | succ _ => simp [balancedGroup] at h
  | cons token tail ih =>
    intro rest h
    cases token with
    | opener id =>
      simp only [balancedGroup] at h
      simp only [List.cons_append, labelledKeyWith]
      have heq : offset + d + 1 + 1 = offset + (d + 1) + 1 := by omega
      rw [heq]
      exact ih h
    | closer =>
      cases d with
      | zero => simp [balancedGroup] at h
      | succ d' =>
        simp only [balancedGroup] at h
        have heq : offset + (d' + 1) + 1 = (offset + d' + 1) + 1 := by omega
        rw [heq]
        simp only [List.cons_append, labelledKeyWith]
        exact ih h
    | _ =>
      simp only [balancedGroup] at h
      simp only [List.cons_append, labelledKeyWith]
      exact ih h

theorem balancedGroup_skip_labelledKeyWith {bindings : Bindings} {label depth : Nat}
    {inner rest : List Token} (h : balancedGroup 0 inner = true) :
    labelledKeyWith bindings label false (depth + 1) (inner ++ .closer :: rest) =
      labelledKeyWith bindings label false depth rest := by
  simpa using balancedGroup_skip_labelledKeyWith_aux (bindings := bindings) (label := label)
    (d := 0) (offset := depth) (xs := inner) (rest := rest) h

theorem balancedGroup_skip_hasCompanion_aux {companion : Nat} :
    ∀ {d offset : Nat} {xs rest : List Token}, balancedGroup d xs = true →
      hasCompanion companion false (offset + d + 1) (xs ++ .closer :: rest) =
        hasCompanion companion false offset rest := by
  intro d offset xs
  induction xs generalizing d with
  | nil =>
    intro rest h
    cases d with
    | zero => simp [hasCompanion]
    | succ _ => simp [balancedGroup] at h
  | cons token tail ih =>
    intro rest h
    cases token with
    | opener id =>
      simp only [balancedGroup] at h
      simp only [List.cons_append, hasCompanion]
      have heq : offset + d + 1 + 1 = offset + (d + 1) + 1 := by omega
      rw [heq]
      exact ih h
    | closer =>
      cases d with
      | zero => simp [balancedGroup] at h
      | succ d' =>
        simp only [balancedGroup] at h
        have heq : offset + (d' + 1) + 1 = (offset + d' + 1) + 1 := by omega
        rw [heq]
        simp only [List.cons_append, hasCompanion]
        exact ih h
    | _ =>
      simp only [balancedGroup] at h
      simp only [List.cons_append, hasCompanion]
      exact ih h

theorem balancedGroup_skip_hasCompanion {companion depth : Nat} {inner rest : List Token}
    (h : balancedGroup 0 inner = true) :
    hasCompanion companion false (depth + 1) (inner ++ .closer :: rest) =
      hasCompanion companion false depth rest := by
  simpa using balancedGroup_skip_hasCompanion_aux (companion := companion)
    (d := 0) (offset := depth) (xs := inner) (rest := rest) h

/-- Soundness of `Shape.labelledWith`: matching requires distinct `label` and
`companion`, a non-empty depth-0 companion field, and a matching key field. -/
theorem labelledWith_requires_companion {bindings : Bindings} {label companion name : Nat}
    {rest : List Token} (h : readKeyWith bindings (.labelledWith label companion) rest = some name) :
    label ≠ companion ∧ hasCompanion companion true 0 rest = true ∧
      labelledKeyWith bindings label true 0 rest = some name := by
  simp only [readKeyWith] at h
  split at h
  · rename_i hcond
    simp only [Bool.and_eq_true, bne_iff_ne] at hcond
    exact ⟨hcond.1, hcond.2, h⟩
  · cases h

/-- Without constant bindings, `Shape.labelledWith` only matches an explicit
string literal spelling `name` in `rest`. -/
theorem labelledWith_literal_spelled {label companion name : Nat} {rest : List Token}
    (h : readKey (.labelledWith label companion) rest = some name) :
    ∃ stem, Token.literal name stem ∈ rest := by
  obtain ⟨_, _, hkey⟩ := labelledWith_requires_companion h
  rcases labelledKeyWith_sound hkey with hlit | ⟨_, _, hres⟩
  · exact hlit
  · exact absurd hres resolvesTo_empty_false

/-- Completeness (key-first order): `Header { name: "Retry-After", value: <val> }`. -/
theorem labelledWith_key_first {bindings : Bindings} {label companion key : Nat}
    {kb vb : List Nat} {stem : Option Nat} {val tail : List Token}
    (hne : label ≠ companion) (hval : hasFieldValue val = true) :
    readKeyWith bindings (.labelledWith label companion)
      ([.word label, .binder kb, .literal key stem, .comma, .word companion, .binder vb] ++
        val ++ .closer :: tail) = some key := by
  have hcomp : hasCompanion companion true 0
      ([.word label, .binder kb, .literal key stem, .comma, .word companion, .binder vb] ++
        val ++ .closer :: tail) = true := by
    simp [hasCompanion, hasFieldValue_append hval]
  have hkey : labelledKeyWith bindings label true 0
      ([.word label, .binder kb, .literal key stem, .comma, .word companion, .binder vb] ++
        val ++ .closer :: tail) = some key := by
    simp [labelledKeyWith, argumentEnds]
  rw [readKeyWith, bne_iff_ne.mpr hne, hcomp]
  exact hkey

/-- Completeness (companion-first order): `Header { value: <val>, name: "Retry-After" }`. -/
theorem labelledWith_companion_first {bindings : Bindings} {label companion key : Nat}
    {kb vb : List Nat} {stem : Option Nat} {val tail : List Token}
    (hne : label ≠ companion) (hbal : balancedField 0 val = true)
    (hval : hasFieldValue val = true) :
    readKeyWith bindings (.labelledWith label companion)
      ([.word companion, .binder vb] ++ val ++
        [.comma, .word label, .binder kb, .literal key stem, .closer] ++ tail) = some key := by
  have hcomp : hasCompanion companion true 0
      ([.word companion, .binder vb] ++ val ++
        [.comma, .word label, .binder kb, .literal key stem, .closer] ++ tail) = true := by
    simp only [List.append_assoc, List.cons_append, List.nil_append, hasCompanion,
      beq_self_eq_true, Bool.true_and, hasFieldValue_append hval, Bool.true_or]
  have hkey : labelledKeyWith bindings label true 0
      ([.word companion, .binder vb] ++ val ++
        [.comma, .word label, .binder kb, .literal key stem, .closer] ++ tail) = some key := by
    have hne' : (companion == label) = false := beq_false_of_ne hne.symm
    simp only [List.append_assoc, List.cons_append, List.nil_append]
    unfold labelledKeyWith
    simp only [hne', Bool.false_eq_true, ite_false]
    unfold labelledKeyWith
    rw [balancedField_skip_labelledKeyWith hbal]
    simp [labelledKeyWith, argumentEnds]
  rw [readKeyWith, bne_iff_ne.mpr hne, hcomp]
  exact hkey

/-- Order-independence: `Header { name: "X", value: <val> }` and
`Header { value: <val>, name: "X" }` both yield `some key`. -/
theorem labelledWith_order_independent {bindings : Bindings} {label companion key : Nat}
    {kb vb : List Nat} {stem : Option Nat} {val tail : List Token}
    (hne : label ≠ companion) (hbal : balancedField 0 val = true)
    (hval : hasFieldValue val = true) :
    readKeyWith bindings (.labelledWith label companion)
      ([.word label, .binder kb, .literal key stem, .comma, .word companion, .binder vb] ++
        val ++ .closer :: tail) =
    readKeyWith bindings (.labelledWith label companion)
      ([.word companion, .binder vb] ++ val ++
        [.comma, .word label, .binder kb, .literal key stem, .closer] ++ tail) := by
  rw [labelledWith_key_first hne hval, labelledWith_companion_first hne hbal hval]

/-- Missing companion value (`Header { name: "Retry-After" }`) is rejected. -/
theorem labelledWith_missing_companion_none {bindings : Bindings} {label companion key : Nat}
    {kb : List Nat} {stem : Option Nat} {tail : List Token} :
    readKeyWith bindings (.labelledWith label companion)
      ([.word label, .binder kb, .literal key stem, .closer] ++ tail) = none := by
  by_cases hne : label = companion
  · subst hne; simp [readKeyWith]
  · simp [readKeyWith, hasCompanion, hne]

/-- Empty companion value (`Header { name: "Retry-After", value: }`) is rejected. -/
theorem labelledWith_empty_companion_none {bindings : Bindings} {label companion key : Nat}
    {kb vb : List Nat} {stem : Option Nat} {tail : List Token} :
    readKeyWith bindings (.labelledWith label companion)
      ([.word label, .binder kb, .literal key stem, .comma, .word companion, .binder vb, .closer] ++
        tail) = none := by
  by_cases hne : label = companion
  · subst hne; simp [readKeyWith]
  · simp [readKeyWith, hasCompanion, hasFieldValue, hne]

/-- Non-literal key without a binding (`Header { name: hdr, value: <val> }`) is rejected. -/
theorem labelledWith_unbound_ident_none {bindings : Bindings} {label companion ident : Nat}
    {kb vb : List Nat} {val tail : List Token}
    (hne : label ≠ companion) (hbal : balancedField 0 val = true)
    (hunbound : resolve bindings ident = none) :
    readKeyWith bindings (.labelledWith label companion)
      ([.word label, .binder kb, .word ident, .comma, .word companion, .binder vb] ++
        val ++ .closer :: tail) = none := by
  have hne' : (companion == label) = false := beq_false_of_ne hne.symm
  have hkey : labelledKeyWith bindings label true 0
      ([.word label, .binder kb, .word ident, .comma, .word companion, .binder vb] ++
        val ++ .closer :: tail) = none := by
    simp only [List.cons_append, List.nil_append]
    unfold labelledKeyWith
    simp only [beq_self_eq_true, ite_true, scopedIdent, scopedIdent.go, argumentEnds, hunbound]
    unfold labelledKeyWith
    unfold labelledKeyWith
    unfold labelledKeyWith
    unfold labelledKeyWith
    simp only [hne', Bool.false_eq_true, ite_false]
    unfold labelledKeyWith
    rw [balancedField_skip_labelledKeyWith hbal]
    simp [labelledKeyWith]
  rw [readKeyWith]
  split
  · exact hkey
  · rfl

/-- Labels inside a nested group (`Header { outer: { name: "X", value: "1" } }`)
never escape depth 0. -/
theorem labelledWith_nested_none {bindings : Bindings} {label companion outer id : Nat}
    {ob : List Nat} {inner tail : List Token} (hbal : balancedGroup 0 inner = true) :
    readKeyWith bindings (.labelledWith label companion)
      ([.word outer, .binder ob, .opener id] ++ inner ++ .closer :: .closer :: tail) = none := by
  have hkey : labelledKeyWith bindings label true 0
      ([.word outer, .binder ob, .opener id] ++ inner ++ .closer :: .closer :: tail) = none := by
    simp only [List.cons_append, List.nil_append]
    by_cases heq : outer = label
    · subst heq
      unfold labelledKeyWith
      simp only [beq_self_eq_true, ite_true, scopedIdent]
      unfold labelledKeyWith
      unfold labelledKeyWith
      rw [balancedGroup_skip_labelledKeyWith hbal]
      simp [labelledKeyWith]
    · have hne : (outer == label) = false := beq_false_of_ne heq
      unfold labelledKeyWith
      simp only [hne, Bool.false_eq_true, ite_false]
      unfold labelledKeyWith
      unfold labelledKeyWith
      rw [balancedGroup_skip_labelledKeyWith hbal]
      simp [labelledKeyWith]
  rw [readKeyWith]
  split
  · exact hkey
  · rfl

/-- A companion field buried inside a nested group
(`Header { name: "X", outer: { value: "1" } }`) does not satisfy depth 0. -/
theorem labelledWith_nested_companion_none {bindings : Bindings}
    {label companion key outer id : Nat} {kb ob : List Nat} {stem : Option Nat}
    {inner tail : List Token} (hne : label ≠ companion) (houter : outer ≠ companion)
    (hbal : balancedGroup 0 inner = true) :
    readKeyWith bindings (.labelledWith label companion)
      ([.word label, .binder kb, .literal key stem, .comma, .word outer, .binder ob, .opener id] ++
        inner ++ .closer :: .closer :: tail) = none := by
  have hne1 : (label == companion) = false := beq_false_of_ne hne
  have hne2 : (outer == companion) = false := beq_false_of_ne houter
  have hcomp : hasCompanion companion true 0
      ([.word label, .binder kb, .literal key stem, .comma, .word outer, .binder ob, .opener id] ++
        inner ++ .closer :: .closer :: tail) = false := by
    simp only [List.cons_append, List.nil_append]
    unfold hasCompanion
    simp only [hne1, Bool.false_and, Bool.false_or]
    unfold hasCompanion
    unfold hasCompanion
    unfold hasCompanion
    unfold hasCompanion
    simp only [hne2, Bool.false_and, Bool.false_or]
    unfold hasCompanion
    unfold hasCompanion
    rw [balancedGroup_skip_hasCompanion hbal]
    simp [hasCompanion]
  rw [readKeyWith, hcomp]
  simp

/-- The scopes after `before`, when `after` follows it. -/
def walk (scopes : Scopes) : (before after : List Token) → Scopes
  | [], _ => scopes
  | token :: before, after => walk (step scopes token (before ++ after)) before after

theorem accessesWith_suffix {bindings : Bindings} {forms : List Form} {location : Nat}
    {after : List Token} {access : Access} : ∀ {before : List Token} {scopes : Scopes},
      access ∈ accessesWith bindings forms location (walk scopes before after) after →
        access ∈ accessesWith bindings forms location scopes (before ++ after) := by
  intro before
  induction before with
  | nil => exact id
  | cons token before ih =>
    intro scopes h
    simp only [List.cons_append, accessesWith, List.mem_append]
    exact .inr (ih h)

theorem accesses_suffix {forms : List Form} {location : Nat} {after : List Token}
    {access : Access} {before : List Token} {scopes : Scopes}
    (h : access ∈ accesses forms location (walk scopes before after) after) :
    access ∈ accesses forms location scopes (before ++ after) :=
  accessesWith_suffix h

/-- No lookup is missed: wherever a form of the location opens and its key can be
read (directly or via `bindings`), the lookup is found with the names in scope. -/
theorem every_lookupWith_is_found {bindings : Bindings} {forms : List Form} {form : Form}
    {location key : Nat} {scopes : Scopes} {before after rest : List Token}
    (hform : form ∈ forms) (hloc : form.location = location) (hne : after ≠ [])
    (hopen : afterOpening form.opening after = some rest)
    (hread : readKeyWith bindings form.shape rest = some key) :
    ⟨key, if form.annotates then declared 0 (afterGroup 0 rest)
        else (walk scopes before after).flatten⟩ ∈
      accessesWith bindings forms location scopes (before ++ after) := by
  apply accessesWith_suffix
  cases after with
  | nil => exact absurd rfl hne
  | cons token after =>
    simp only [accessesWith, List.mem_append, List.mem_filterMap, List.mem_filter, beq_iff_eq]
    exact .inl ⟨form, ⟨hform, hloc⟩, by simp [accessAtWith, hopen, hread]⟩

/-- No lookup is missed: wherever a form of the location opens and its key can be
read, the lookup is found, with the names in scope there. -/
theorem every_lookup_is_found {forms : List Form} {form : Form} {location key : Nat}
    {scopes : Scopes} {before after rest : List Token} (hform : form ∈ forms)
    (hloc : form.location = location) (hne : after ≠ [])
    (hopen : afterOpening form.opening after = some rest)
    (hread : readKey form.shape rest = some key) :
    ⟨key, if form.annotates then declared 0 (afterGroup 0 rest)
        else (walk scopes before after).flatten⟩ ∈
      accesses forms location scopes (before ++ after) :=
  every_lookupWith_is_found hform hloc hne hopen hread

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

theorem accessesWith_filter_location {bindings : Bindings} {forms : List Form} {location : Nat} :
    ∀ {tokens : List Token} {scopes : Scopes},
      accessesWith bindings (forms.filter (·.location == location)) location scopes tokens =
        accessesWith bindings forms location scopes tokens := by
  intro tokens
  induction tokens with
  | nil => simp [accessesWith]
  | cons token rest ih => simp [accessesWith, ih, List.filter_filter]

/-- Forms for another location change nothing: a query lookup says nothing about
a path parameter in the same handler. -/
theorem other_locations_do_not_count {forms : List Form} {location name : Nat}
    {identifier : Bool} {tokens : List Token} :
    anchors (forms.filter (·.location == location)) location name identifier tokens =
      anchors forms location name identifier tokens := by
  simp [anchors, accesses, accessesWith_filter_location]

/-! ## Evidence that names a key

A header that a response sets (issues #193 and #210) and a header that holds an
API key (issues #192 and #211) are anchored by a call or record literal that
names that header directly or through an unambiguous constant/default-field
binding. The older rule for the element, given as `other`, still counts. -/

/-- Whether the span is evidence for `name`, resolving constant/field keys
through `bindings`: the older rule says so, or a form in `location` names it
directly or via an unambiguous binding. -/
def keyAnchorsWith (bindings : Bindings) (forms : List Form) (location name : Nat)
    (other : Bool) (tokens : List Token) : Bool :=
  other || reads name (accessesWith bindings forms location [] tokens)

/-- Whether the span is evidence for `name`: the older rule says so, or a call in
`location` names it. -/
def keyAnchors (forms : List Form) (location name : Nat) (other : Bool)
    (tokens : List Token) : Bool :=
  keyAnchorsWith [] forms location name other tokens

theorem keyAnchorsWith_empty_eq {forms : List Form} {location name : Nat} {other : Bool}
    {tokens : List Token} :
    keyAnchorsWith [] forms location name other tokens =
      keyAnchors forms location name other tokens := rfl

theorem keyAnchorsWith_iff {bindings : Bindings} {forms : List Form} {location name : Nat}
    {other : Bool} {tokens : List Token} :
    keyAnchorsWith bindings forms location name other tokens = true ↔
      other = true ∨ ∃ access ∈ accessesWith bindings forms location [] tokens, access.key = name := by
  simp [keyAnchorsWith, reads_iff]

theorem keyAnchors_iff {forms : List Form} {location name : Nat} {other : Bool}
    {tokens : List Token} :
    keyAnchors forms location name other tokens = true ↔
      other = true ∨ ∃ access ∈ accesses forms location [] tokens, access.key = name :=
  keyAnchorsWith_iff

/-- Nothing that the older rule accepts is refused. -/
theorem keyAnchorsWith_only_adds {bindings : Bindings} {forms : List Form} {location name : Nat}
    {tokens : List Token} :
    keyAnchorsWith bindings forms location name true tokens = true := by
  simp [keyAnchorsWith]

/-- Nothing that the older rule accepts is refused. -/
theorem key_rule_only_adds {forms : List Form} {location name : Nat} {tokens : List Token} :
    keyAnchors forms location name true tokens = true :=
  keyAnchorsWith_only_adds

/-- A recognised form whose key slot reads `name` (directly or through a bound
constant/field identifier) anchors `name`. -/
theorem keyAnchorsWith_const_anchors {bindings : Bindings} {forms : List Form} {form : Form}
    {location name : Nat} {other : Bool} {before after rest : List Token}
    (hform : form ∈ forms) (hloc : form.location = location) (hne : after ≠ [])
    (hopen : afterOpening form.opening after = some rest)
    (hkey : readKeyWith bindings form.shape rest = some name) :
    keyAnchorsWith bindings forms location name other (before ++ after) = true := by
  rw [keyAnchorsWith_iff]
  right
  exact ⟨_, every_lookupWith_is_found (scopes := []) (before := before) hform hloc hne hopen hkey,
    rfl⟩

/-- An `argument`-shaped form whose slot holds an identifier or scoped member
chain ending in `ident` that resolves to `name` anchors `name`. -/
theorem keyAnchorsWith_scoped_const_anchors {bindings : Bindings} {forms : List Form}
    {form : Form} {location ident name : Nat} {other : Bool}
    {before after rest suffix : List Token} (hform : form ∈ forms)
    (hloc : form.location = location) (hshape : form.shape = .argument)
    (hne : after ≠ []) (hopen : afterOpening form.opening after = some rest)
    (hscoped : scopedIdent rest = some (ident, suffix))
    (hends : argumentEnds suffix = true)
    (hres : resolve bindings ident = some name) :
    keyAnchorsWith bindings forms location name other (before ++ after) = true := by
  apply keyAnchorsWith_const_anchors hform hloc hne hopen
  rw [hshape]
  cases rest with
  | nil => simp [scopedIdent] at hscoped
  | cons first tail =>
    cases first <;> simp only [scopedIdent, reduceCtorEq] at hscoped
    · have hgo := Option.some.inj hscoped
      simp only [readKeyWith, scopedIdent]
      rw [hgo]
      simp [hends, hres]

/-- A recognised call anchors the name that it has in the key's place. -/
theorem named_key_anchors {forms : List Form} {form : Form} {location name : Nat}
    {other : Bool} {before after rest : List Token} (hform : form ∈ forms)
    (hloc : form.location = location) (hne : after ≠ [])
    (hopen : afterOpening form.opening after = some rest)
    (hkey : readKey form.shape rest = some name) :
    keyAnchors forms location name other (before ++ after) = true :=
  keyAnchorsWith_const_anchors hform hloc hne hopen hkey

/-- Without `other = true`, `keyAnchorsWith` returns `true` only when a
recognised form of `location` opens and either directly spells `name` or holds
an identifier / scoped member leaf that unambiguously resolves to `name` in
`bindings`. -/
theorem keyAnchorsWith_evidence_sound {bindings : Bindings} {forms : List Form}
    {location name : Nat} {tokens : List Token}
    (h : keyAnchorsWith bindings forms location name false tokens = true) :
    ∃ form ∈ forms, form.location = location ∧
      ∃ before after rest, tokens = before ++ after ∧
        afterOpening form.opening after = some rest ∧
        readKeyWith bindings form.shape rest = some name ∧
        ((∃ token ∈ rest, token.spells name) ∨
          ∃ ident, Token.word ident ∈ rest ∧ ResolvesTo bindings ident name) := by
  rcases keyAnchorsWith_iff.mp h with h | ⟨access, hmem, hname⟩
  · cases h
  · obtain ⟨form, hform, hloc, scopes', before, after, htokens, hat⟩ := accessWith_has_form hmem
    simp only [accessAtWith] at hat
    split at hat
    · cases hat
    · rename_i rest hopen
      split at hat
      · cases hat
      · rename_i key hkey
        cases hat
        have hread : readKeyWith bindings form.shape rest = some name := by
          rw [← hname]
          exact hkey
        exact ⟨form, hform, hloc, before, after, rest, htokens, hopen, hread,
          readKeyWith_sound hread⟩

/-- Without the older rule, the evidence is a recognised call for that location
whose key is the name: another key, another location or a mere mention of the
name does not count. -/
theorem key_evidence_is_a_call {forms : List Form} {location name : Nat} {tokens : List Token}
    (h : keyAnchors forms location name false tokens = true) :
    (∃ form ∈ forms, form.location = location ∧
      ∃ before after rest, tokens = before ++ after ∧
        afterOpening form.opening after = some rest ∧ readKey form.shape rest = some name) := by
  obtain ⟨form, hform, hloc, before, after, rest, htokens, hopen, hread, _⟩ :=
    keyAnchorsWith_evidence_sound h
  exact ⟨form, hform, hloc, before, after, rest, htokens, hopen, hread⟩

/-- Forms for another location never count for `keyAnchorsWith`: e.g. a
response-header form such as Blood's `Header { name: "X", value: "Y" }` cannot
leak into request/API-key header anchoring. -/
theorem keyAnchorsWith_other_locations_do_not_count {bindings : Bindings} {forms : List Form}
    {location name : Nat} {other : Bool} {tokens : List Token} :
    keyAnchorsWith bindings (forms.filter (·.location == location)) location name other tokens =
      keyAnchorsWith bindings forms location name other tokens := by
  simp [keyAnchorsWith, accessesWith_filter_location]

end Nasca.ParamKey
