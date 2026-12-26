/-
# Probe verdict reconciliation

Models `src/core/probe.rs`: the finite primitive-type tags (`PrimType`),
what a live response showed for one field (`ObservedPresence`), the verdicts
a probe can return (`ProbeVerdict`), and the pure reconciliation decision
(`verdictOf`, `reconcile`) that turns an observation into evidence, citation
and requeue effects.

The definitions are executable and decidable so `OracleExport` can enumerate
them directly. `reconcile` is the single decision function the Rust mirror
follows rule for rule.

## Abstractions

* `PrimType` keeps the seven JSON primitive tags; `int` and `number` are
  distinct tags (no numeric coercion or subtype acceptance is modelled).
* `Observation.expected = none` means the field is undocumented in the
  drafted schema. `Observation.statusOk` is the result of checking the HTTP
  status against the step's expected statuses; the real status code and the
  sanitized response JSON carried by a requeue task are not modelled.
* `ProbeState.citation` is an opaque token for the original `file:line`
  citation (`none` when uncited); `reconcile` never rewrites it, and the
  confirmed-evidence theorem states that preservation. The oracle and the
  Rust mirror must use the same token abstraction (for example, a stable
  integer id per cited `file:line`); Lean proves identity preservation, not
  token allocation.
* Evidence is the shared `Evidence` type from `NascaProofs.Evidence`.
  Confirmation moves any grade to `observed` (incrementing an existing
  `observed` count) and mismatch leaves the grade unchanged. `confirm` uses
  the shared `applyProbe true` transition from `Evidence.lean`, and the Rust
  mirror (T2.6) must share the same transition.
* An absent undocumented field (`expected = none`, `observed = missing`) is
  `confirmed`: absence is consistent with the drafted schema. Like every
  confirmed verdict it records a successful live check by moving evidence to
  `observed` (incrementing an existing count); it does not claim a field value
  was observed.

## Boundary

Not modelled, so not guaranteed here: HTTP execution, variable capture, JSON
parsing, `$ref` traversal across shared schemas, response sanitization, the
contents of the emitted requeue task, and non-JSON routes verified on status
and `Content-Type` only. Those belong to `src/io/probe_runner.rs` and the
store; Lean proves only the finite verdict/evidence/requeue decision. For the
route of a step (`selectRoute`), which stored routes have the step's method and
path is an argument: comparing the two spellings of a path is not modelled.

## Negative steps (issue #149)

A negative step sends input that breaks one rule of the contract and expects a
4xx answer. `negativeVerdict` judges the answer, `reconcileNegative` gives its
effect, and `fuzz` derives the inputs from what the contract says about a
field, a seed and the number of the field.

* `Sent.text` is a JSON string in a body and the raw text elsewhere. Lengths
  count code points, as JSON Schema does.
* `mayRead` is wider than any one server: it holds for each text that some
  common parser reads as the type. Values for a wrong type avoid all of them.
* Whether a text matches a pattern is an argument (`accepts`): regular
  expressions are not modelled.
* That a server reads the changed field at all, and that the rest of the
  request is valid, is not modelled. A 400 for another reason looks the same,
  and so does a 404 for a path value that the server looked up without checking
  it. A redirect is `unexpected`, although it can lead to a login page.
* Integers stay within `intLimit`, so a server that reads numbers as doubles
  sees them on the same side of the bound (`doubles_keep_order`).
-/

import NascaProofs.Evidence

namespace Nasca.Probe

/-- The seven JSON primitive type tags tracked by the probe model. -/
inductive PrimType
  | null
  | bool
  | int
  | number
  | string
  | array
  | object
  deriving DecidableEq, Repr

/-- What a live response showed for one field: absent, or present with a
primitive type tag. -/
inductive ObservedPresence
  | missing
  | present (ty : PrimType)
  deriving DecidableEq, Repr

/-- The verdict of reconciling one observation against the drafted schema. -/
inductive ProbeVerdict
  | confirmed
  | typeMismatch
  | missingRequired
  | undocumentedField
  | unexpectedStatus
  deriving DecidableEq, Repr

/-- One field observation against the drafted schema. -/
structure Observation where
  /-- Whether the HTTP status matched the step's expected statuses. -/
  statusOk : Bool
  /-- The documented field type; `none` means the field is undocumented. -/
  expected : Option PrimType
  /-- Whether the drafted schema requires the field. -/
  required : Bool
  /-- What the live response showed for the field. -/
  observed : ObservedPresence
  deriving DecidableEq, Repr

/-- The evidence and citation state of the element being reconciled.
`citation` is an opaque token for the original `file:line` citation. -/
structure ProbeState where
  evidence : Evidence
  citation : Option Nat
  deriving DecidableEq, Repr

/-- The result of reconciling one observation. -/
structure ProbeOutcome where
  verdict : ProbeVerdict
  /-- Whether a requeue task must be enqueued for the agent. -/
  requeue : Bool
  evidence : Evidence
  citation : Option Nat
  deriving DecidableEq, Repr

/-- Verdict classification, in the blueprint's order: an unexpected status
dominates; then an undocumented field present in the response; then required
presence; then primitive type equality. -/
def verdictOf (o : Observation) : ProbeVerdict :=
  if !o.statusOk then
    .unexpectedStatus
  else
    match o.expected, o.observed with
    | none, .missing => .confirmed
    | none, .present _ => .undocumentedField
    | some _, .missing => if o.required then .missingRequired else .confirmed
    | some e, .present t => if e = t then .confirmed else .typeMismatch

/-- Only a confirmed verdict terminates without a requeue task. -/
def emitsTask : ProbeVerdict → Bool
  | .confirmed => false
  | .typeMismatch => true
  | .missingRequired => true
  | .undocumentedField => true
  | .unexpectedStatus => true

/-- Live confirmation strengthens evidence to `observed`: an existing
`observed n` count increments, any other grade becomes `observed 1`. Shares
`Evidence.applyProbe true` with the Rust mirror (T2.6). -/
def confirm : Evidence → Evidence := applyProbe true

/-- Apply a verdict's evidence effect. Mismatches leave the evidence state
unchanged; every verdict leaves the citation untouched. -/
def applyVerdict (v : ProbeVerdict) (s : ProbeState) : ProbeState :=
  match v with
  | .confirmed => { s with evidence := applyProbe true s.evidence }
  | _ => s

/-- Reconcile one observation against the element's evidence state. -/
def reconcile (o : Observation) (s : ProbeState) : ProbeOutcome :=
  let v := verdictOf o
  let s' := applyVerdict v s
  { verdict := v
    requeue := emitsTask v
    evidence := s'.evidence
    citation := s'.citation }

/-- Every non-confirmed verdict emits a requeue task. -/
theorem mismatch_emits_task (o : Observation) (s : ProbeState)
    (h : (reconcile o s).verdict ≠ .confirmed) :
    (reconcile o s).requeue = true := by
  simp only [reconcile] at h ⊢
  cases hv : verdictOf o with
  | confirmed => exact absurd hv h
  | typeMismatch => rfl
  | missingRequired => rfl
  | undocumentedField => rfl
  | unexpectedStatus => rfl

/-- Mismatches never upgrade evidence: the evidence grade is returned
unchanged, so an element that was not `observed` stays that way. -/
theorem mismatch_not_observed (o : Observation) (s : ProbeState)
    (h : (reconcile o s).verdict ≠ .confirmed) :
    (reconcile o s).evidence = s.evidence := by
  simp only [reconcile] at h ⊢
  cases hv : verdictOf o with
  | confirmed => exact absurd hv h
  | typeMismatch => rfl
  | missingRequired => rfl
  | undocumentedField => rfl
  | unexpectedStatus => rfl

/-- Live confirmation strengthens evidence to an `observed` count of at least
one while keeping the original citation unchanged. -/
theorem confirmed_preserves_citation (o : Observation) (s : ProbeState)
    (h : (reconcile o s).verdict = .confirmed) :
    (∃ n, 1 ≤ n ∧ (reconcile o s).evidence = .observed n) ∧
      (reconcile o s).citation = s.citation := by
  have hv : verdictOf o = .confirmed := by
    simpa only [reconcile] using h
  refine ⟨?_, ?_⟩
  · simp [reconcile, applyVerdict, hv, applyProbe]
    cases s.evidence with
    | inferred => exact ⟨1, by omega, rfl⟩
    | cited => exact ⟨1, by omega, rfl⟩
    | static => exact ⟨1, by omega, rfl⟩
    | observed n => exact ⟨n + 1, by omega, rfl⟩
  · simp [reconcile, applyVerdict, hv, applyProbe]

/-- Clean runs terminate: confirmed verdicts enqueue no requeue task. -/
theorem confirmed_no_requeue (o : Observation) (s : ProbeState)
    (h : (reconcile o s).verdict = .confirmed) :
    (reconcile o s).requeue = false := by
  have hv : verdictOf o = .confirmed := by
    simpa only [reconcile] using h
  simp only [reconcile, emitsTask, hv]

/-! ## Negative steps -/

/-- Where a negative step puts its invalid input. -/
inductive Place
  | path
  | query
  | header
  | body
  deriving DecidableEq, Repr

/-- What the answer to contract-violating input shows. -/
inductive NegativeVerdict
  /-- The server refused the input. The only pass. -/
  | rejected
  /-- A 2xx answer: the server took the input. -/
  | accepted
  /-- A 5xx answer: the server failed on the input. -/
  | serverError
  /-- Neither a refusal nor one of the above, such as a redirect. -/
  | unexpected
  /-- The request was refused before the input was judged. Shows nothing. -/
  | blocked
  deriving DecidableEq, Repr

/-- Statuses by which a server says that the input is invalid. All other 4xx
statuses are about something else, such as credentials (401), the state of the
resource (409, 412, 423, 428) or the rate of requests (429). A 404 is about the
input only when that is in the path. -/
def judges (place : Place) (status : Nat) : Bool :=
  [400, 413, 414, 422, 431].contains status || (status == 404 && place == .path)

/-- Judge the answer to a negative step. `expected` are the statuses that the
plan names; none means any 4xx. -/
def negativeVerdict (place : Place) (expected : List Nat) (status : Nat) :
    NegativeVerdict :=
  if 200 ≤ status ∧ status < 300 then .accepted
  else if 500 ≤ status then .serverError
  else if status < 400 then .unexpected
  else if expected.contains status then .rejected
  else if !judges place status then .blocked
  else if expected.isEmpty then .rejected
  else .unexpected

/-- Whether the answer contradicts the contract. -/
def negativeFails : NegativeVerdict → Bool
  | .rejected => false
  | .blocked => false
  | .accepted => true
  | .serverError => true
  | .unexpected => true

/-- The result of a negative step. -/
structure NegativeOutcome where
  verdict : NegativeVerdict
  requeue : Bool
  evidence : Evidence
  citation : Option Nat
  deriving DecidableEq, Repr

/-- The effect of a negative step on the element it is about. -/
def reconcileNegative (place : Place) (expected : List Nat) (status : Nat)
    (s : ProbeState) : NegativeOutcome :=
  let v := negativeVerdict place expected status
  { verdict := v
    requeue := negativeFails v
    evidence := s.evidence
    citation := s.citation }

/-- A pass proves that input is refused, not that an element is as drafted. -/
theorem negative_confirm_never_upgrades (place : Place) (expected : List Nat)
    (status : Nat) (s : ProbeState) :
    (reconcileNegative place expected status s).evidence = s.evidence ∧
      (reconcileNegative place expected status s).citation = s.citation :=
  ⟨rfl, rfl⟩

/-- A 2xx answer to contract-violating input fails, whatever the plan
expects. -/
theorem garbage_accepted_is_failure (place : Place) (expected : List Nat)
    (status : Nat) (s : ProbeState) (h : 200 ≤ status ∧ status < 300) :
    (reconcileNegative place expected status s).verdict = .accepted ∧
      (reconcileNegative place expected status s).requeue = true := by
  simp [reconcileNegative, negativeVerdict, h, negativeFails]

/-- A 5xx answer fails, whatever the plan expects. -/
theorem server_error_is_failure (place : Place) (expected : List Nat)
    (status : Nat) (s : ProbeState) (h : 500 ≤ status) :
    (reconcileNegative place expected status s).verdict = .serverError ∧
      (reconcileNegative place expected status s).requeue = true := by
  have h2 : ¬(200 ≤ status ∧ status < 300) := by omega
  simp [reconcileNegative, negativeVerdict, h, h2, negativeFails]

/-- Only a 4xx answer passes. -/
theorem rejected_is_4xx (place : Place) (expected : List Nat) (status : Nat)
    (h : negativeVerdict place expected status = .rejected) :
    400 ≤ status ∧ status < 500 := by
  unfold negativeVerdict at h
  split at h
  · cases h
  · split at h
    · cases h
    · split at h
      · cases h
      · omega

/-- An answer that does not judge the input passes only when the plan names
its status. -/
theorem unjudged_needs_naming (place : Place) (expected : List Nat)
    (status : Nat) (hj : judges place status = false)
    (h : negativeVerdict place expected status = .rejected) :
    status ∈ expected := by
  unfold negativeVerdict at h
  repeat' split at h
  all_goals simp_all

/-- When the plan names statuses, no other status passes. -/
theorem named_statuses_are_exact (place : Place) (expected : List Nat)
    (status : Nat) (hne : expected ≠ [])
    (h : negativeVerdict place expected status = .rejected) :
    status ∈ expected := by
  unfold negativeVerdict at h
  repeat' split at h
  all_goals simp_all

/-- A requeue task is emitted exactly for a failure. -/
theorem negative_requeue_iff (place : Place) (expected : List Nat)
    (status : Nat) (s : ProbeState) :
    (reconcileNegative place expected status s).requeue = true ↔
      (reconcileNegative place expected status s).verdict ≠ .rejected ∧
        (reconcileNegative place expected status s).verdict ≠ .blocked := by
  simp only [reconcileNegative]
  cases negativeVerdict place expected status <;> simp [negativeFails]

/-! ## Which route a step calls -/

/-- The places of `true`. -/
def places (fits : List Bool) : List Nat :=
  (List.range fits.length).filter fun i => fits[i]? == some true

/-- The only route that fits. When several do, as `{id:[0-9]+}` and `{slug:[a-z]+}` in
the same place, the step does not say which one it calls, and a response must not
confirm the wrong one. -/
def onlyOne (fits : List Bool) : Option Nat :=
  match places fits with
  | [i] => some i
  | _ => none

/-- The stored route that a step confirms. `calls` has the routes of the step's method
whose path, without constraints, is the step's operation path once every placeholder is
`{}`; literal text must be equal, so `/users/{{id}}` is not `/users/me`. A `?query` and
empty segments do not count, and a trailing slash only when it tells routes apart. A negative step
also names its operation as the contract spells it, parameter names included: `named` has
the routes of its method with that spelling, and it decides when it has any.

How Rust computes both lists is not modelled. The path of a negative step here is that of
the operation it names, not the one that is sent with the invalid value in it. -/
def selectRoute (named : Option (List Bool)) (calls : List Bool) : Option Nat :=
  match named with
  | none => onlyOne calls
  | some named => if places named = [] then onlyOne calls else onlyOne named

theorem mem_places (fits : List Bool) (i : Nat) :
    i ∈ places fits ↔ fits[i]? = some true := by
  simp only [places, List.mem_filter, List.mem_range, beq_iff_eq, and_iff_right_iff_imp]
  intro h
  exact (List.getElem?_eq_some_iff.mp h).1

/-- A route is chosen exactly when it fits and no other one does. -/
theorem onlyOne_iff (fits : List Bool) (i : Nat) :
    onlyOne fits = some i ↔
      fits[i]? = some true ∧ ∀ j, fits[j]? = some true → j = i := by
  have nodup : (places fits).Nodup := List.nodup_range.filter _
  have mem := mem_places fits
  unfold onlyOne
  revert nodup mem
  cases places fits with
  | nil => intro _ mem; simp [← mem]
  | cons a rest =>
    cases rest with
    | nil =>
      intro _ mem
      simp only [← mem, List.mem_singleton, Option.some.injEq]
      constructor
      · rintro rfl; exact ⟨rfl, fun _ h => h⟩
      · rintro ⟨h, _⟩; exact h.symm
    | cons b rest =>
      intro nodup mem
      simp only [← mem, reduceCtorEq, false_iff, not_and]
      intro _ all
      have ha := all a (by simp)
      have hb := all b (by simp)
      simp [ha, hb] at nodup

/-- An ordinary step confirms a route only when no other one has the same template. -/
theorem selected_route_is_the_only_one (calls : List Bool) (i : Nat) :
    selectRoute none calls = some i ↔
      calls[i]? = some true ∧ ∀ j, calls[j]? = some true → j = i :=
  onlyOne_iff calls i

/-- When a negative step names any stored route, it confirms the only one that it names,
whatever else its path fits. -/
theorem named_route_decides (named calls : List Bool) (k i : Nat)
    (hk : named[k]? = some true) :
    selectRoute (some named) calls = some i ↔
      named[i]? = some true ∧ ∀ j, named[j]? = some true → j = i := by
  have hne : places named ≠ [] := List.ne_nil_of_mem ((mem_places named k).mpr hk)
  simp only [selectRoute, hne, ite_false]
  exact onlyOne_iff named i

/-- When it names none, it is treated as an ordinary step. -/
theorem unnamed_route_is_ordinary (named calls : List Bool)
    (h : ∀ k : Nat, named[k]? ≠ some true) :
    selectRoute (some named) calls = selectRoute none calls := by
  have hnil : places named = [] :=
    List.eq_nil_iff_forall_not_mem.mpr fun k hk => h k ((mem_places named k).mp hk)
  simp [selectRoute, hnil]

/-! ## Invalid values -/

/-- The rule of the contract that a value breaks. -/
inductive Rule
  | required
  | type
  | enum
  | minimum
  | maximum
  | minLength
  | maxLength
  | minItems
  | pattern
  deriving DecidableEq, Repr

/-- What is sent in the place of a valid value. -/
inductive Sent
  /-- Leave the field out. -/
  | omitted
  | text (chars : List Char)
  | int (value : Int)
  | bool (value : Bool)
  /-- `[]` -/
  | emptyArray
  /-- `{}` -/
  | emptyObject
  deriving DecidableEq, Repr

/-- What the contract says about a parameter or a body field. -/
structure Field where
  place : Place
  ty : PrimType
  required : Bool
  /-- The allowed values, by type. Empty means that none are listed. -/
  enumTexts : List (List Char)
  enumInts : List Int
  minimum : Option Int
  exclusiveMinimum : Option Int
  maximum : Option Int
  exclusiveMaximum : Option Int
  minLength : Option Nat
  maxLength : Option Nat
  minItems : Option Nat
  deriving DecidableEq, Repr

/-- One invalid input. -/
structure Mutation where
  rule : Rule
  sent : Sent
  deriving DecidableEq, Repr

/-- 32 bits that depend on the seed and on what they are for. -/
def draw (seed key : Nat) : Nat :=
  ((seed + key * 11400714819323198485) * 6364136223846793005
    + 1442695040888963407) % 2 ^ 64 / 2 ^ 32

/-- A letter from `a` to `p`. -/
def letter (n : Nat) : Char := Char.ofNat (97 + n % 16)

/-- `x` and four letters. No common parser reads it as a number or a
boolean. -/
def word (n : Nat) : List Char :=
  ['x', letter n, letter (n / 16), letter (n / 256), letter (n / 4096)]

/-- Whether a parser may read a text as this type, judged by its first
character. It errs on the side of yes for ASCII text. -/
def mayRead (ty : PrimType) (text : List Char) : Bool :=
  match ty, text with
  | .int, c :: _ | .number, c :: _ => c.isDigit || "+-. iInN".toList.contains c
  | .bool, c :: _ => c.isDigit || "tTfFyYnNoO ".toList.contains c
  | .int, [] | .number, [] | .bool, [] => true
  | _, _ => true

/-- Whether a JSON value has this type. An integer is a number too. -/
def hasType (ty : PrimType) : Sent → Bool
  | .omitted => false
  | .text _ => ty = .string
  | .int _ => ty = .int || ty = .number
  | .bool _ => ty = .bool
  | .emptyArray => ty = .array
  | .emptyObject => ty = .object

/-- JSON values that do not have a type, for the seed to choose from. Values
that servers often convert, such as a number for a string or `[]` for an
object, are left out. -/
def wrongValues (ty : PrimType) (text : List Char) : List Sent :=
  match ty with
  | .int | .number | .bool => [.text text, .emptyArray, .emptyObject]
  | .string => [.emptyArray, .emptyObject]
  | .array => [.text text, .bool true]
  | .object => [.text text, .bool true]
  | .null => []

/-- The longest of these texts. -/
def longest (texts : List (List Char)) : Nat :=
  texts.foldr (fun t n => max t.length n) 0

/-- The greatest of these numbers. -/
def greatest (first : Int) (rest : List Int) : Int :=
  rest.foldr max first

/-- The longest text that is made for `maxLength`. -/
def lengthLimit : Nat := 1024

/-- `2^53 - 1`: a double holds every integer up to here, and the next one. -/
def intLimit : Int := 9007199254740991

/-- An integer to send, unless a server may round it. -/
def intCase (i : Int) : List Sent :=
  if -intLimit ≤ i ∧ i ≤ intLimit then [.int i] else []

def typeCase (n : Nat) (f : Field) : List Sent :=
  if f.place = .body then
    let values := wrongValues f.ty (word (n / 4))
    (values[n % values.length]?).toList
  else if f.ty = .int ∨ f.ty = .number ∨ f.ty = .bool then [.text (word n)]
  else []

def enumCase (n : Nat) (f : Field) : List Sent :=
  match f.enumTexts, f.enumInts with
  | [], [] => []
  | [], i :: is => intCase (greatest i is + 1 + (n % 8 : Nat))
  | ts, [] => [.text (List.replicate (longest ts) 'x' ++ word n)]
  -- Mixed values: `validate_at` refuses them.
  | _, _ => []

def numeric (f : Field) : Bool := f.ty = .int || f.ty = .number

def minimumCase (n : Nat) (f : Field) : List Sent :=
  if numeric f then
    match f.minimum, f.exclusiveMinimum with
    | some m, _ => intCase (m - 1 - (n % 8 : Nat))
    | none, some m => intCase (m - (n % 8 : Nat))
    | none, none => []
  else []

def maximumCase (n : Nat) (f : Field) : List Sent :=
  if numeric f then
    match f.maximum, f.exclusiveMaximum with
    | some m, _ => intCase (m + 1 + (n % 8 : Nat))
    | none, some m => intCase (m + (n % 8 : Nat))
    | none, none => []
  else []

/-- An empty path segment is another path, and an empty query parameter or
header is often read as an absent one, so these keep one character. -/
def shortest : Place → Nat
  | .body => 0
  | _ => 1

def minLengthCase (n : Nat) (f : Field) : List Sent :=
  match f.minLength with
  | some m =>
    if f.ty = .string ∧ shortest f.place < m ∧ m ≤ lengthLimit then
      [.text (List.replicate (shortest f.place + n % (m - shortest f.place)) 'x')]
    else []
  | none => []

def maxLengthCase (n : Nat) (f : Field) : List Sent :=
  match f.maxLength with
  | some m =>
    if f.ty = .string ∧ m ≤ lengthLimit then
      [.text (List.replicate (m + 1 + n % 4) 'x')]
    else []
  | none => []

def minItemsCase (f : Field) : List Sent :=
  match f.minItems with
  | some m => if f.ty = .array ∧ f.place = .body ∧ 0 < m then [.emptyArray] else []
  | none => []

/-- A path parameter cannot be left out: that is another path. -/
def requiredCase (f : Field) : List Sent :=
  if f.required ∧ f.place ≠ .path then [.omitted] else []

/-- The invalid inputs for one field, at most one for each rule. `index` is
the number of the field in its operation. -/
def fuzz (seed index : Nat) (f : Field) : List Mutation :=
  let n := fun rule => draw seed (index * 16 + rule)
  (requiredCase f).map (⟨.required, ·⟩)
    ++ (typeCase (n 1) f).map (⟨.type, ·⟩)
    ++ (enumCase (n 2) f).map (⟨.enum, ·⟩)
    ++ (minimumCase (n 3) f).map (⟨.minimum, ·⟩)
    ++ (maximumCase (n 4) f).map (⟨.maximum, ·⟩)
    ++ (minLengthCase (n 5) f).map (⟨.minLength, ·⟩)
    ++ (maxLengthCase (n 6) f).map (⟨.maxLength, ·⟩)
    ++ (minItemsCase f).map (⟨.minItems, ·⟩)

/-- A text that the pattern does not accept, when one of the candidates is. -/
def fuzzPattern (seed index : Nat) (accepts : List Char → Bool) :
    Option Mutation :=
  let n := draw seed (index * 16 + 8)
  let candidates := [word n, ['7', '7', '7', '7'], ['~'], ['x', '~', '7']]
  (candidates.find? (fun text => !accepts text)).map
    fun text => ⟨.pattern, .text text⟩

/-- What it means that a value breaks a rule of the field. -/
def Violates (f : Field) : Rule → Sent → Prop
  | .required, v => f.required = true ∧ v = .omitted
  | .type, v =>
    if f.place = .body then v ≠ .omitted ∧ hasType f.ty v = false
    else ∃ t, v = .text t ∧ mayRead f.ty t = false
  | .enum, v =>
    (∃ t, v = .text t ∧ f.enumTexts ≠ [] ∧ t ∉ f.enumTexts)
      ∨ (∃ i, v = .int i ∧ f.enumInts ≠ [] ∧ i ∉ f.enumInts)
  | .minimum, v => ∃ i, v = .int i ∧
    ((∃ m, f.minimum = some m ∧ i < m) ∨ (∃ m, f.exclusiveMinimum = some m ∧ i ≤ m))
  | .maximum, v => ∃ i, v = .int i ∧
    ((∃ m, f.maximum = some m ∧ m < i) ∨ (∃ m, f.exclusiveMaximum = some m ∧ m ≤ i))
  | .minLength, v => ∃ t m, v = .text t ∧ f.minLength = some m ∧ t.length < m
  | .maxLength, v => ∃ t m, v = .text t ∧ f.maxLength = some m ∧ m < t.length
  | .minItems, v => v = .emptyArray ∧ ∃ m, f.minItems = some m ∧ 0 < m
  | .pattern, _ => False

theorem word_unreadable (ty : PrimType) (n : Nat)
    (h : ty = .int ∨ ty = .number ∨ ty = .bool) :
    mayRead ty (word n) = false := by
  rcases h with h | h | h <;> subst h <;> rfl

theorem wrongValues_wrong (ty : PrimType) (text : List Char) :
    ∀ v ∈ wrongValues ty text, v ≠ .omitted ∧ hasType ty v = false := by
  cases ty <;> simp [wrongValues, hasType]

theorem length_le_longest (texts : List (List Char)) :
    ∀ t ∈ texts, t.length ≤ longest texts := by
  induction texts with
  | nil => simp
  | cons a rest ih =>
    intro t ht
    simp only [longest, List.foldr_cons] at ih ⊢
    rcases List.mem_cons.mp ht with h | h
    · subst h; omega
    · have := ih t h; omega

theorem le_greatest (first : Int) (rest : List Int) :
    ∀ i ∈ first :: rest, i ≤ greatest first rest := by
  induction rest with
  | nil => simp [greatest]
  | cons a rest ih =>
    intro i hi
    simp only [greatest, List.foldr_cons] at ih ⊢
    simp only [List.mem_cons] at hi ih
    rcases hi with h | h | h
    · have := ih i (.inl h); omega
    · omega
    · have := ih i (.inr h); omega

theorem mem_intCase (i : Int) (v : Sent) (h : v ∈ intCase i) :
    v = .int i ∧ -intLimit ≤ i ∧ i ≤ intLimit := by
  unfold intCase at h
  split at h
  · rename_i hi
    exact ⟨List.mem_singleton.mp h, hi⟩
  · simp at h

theorem typeCase_violates (n : Nat) (f : Field) :
    ∀ v ∈ typeCase n f, Violates f .type v := by
  intro v hv
  unfold typeCase at hv
  by_cases hp : f.place = .body
  · simp only [hp, ite_true, Option.mem_toList] at hv
    have := wrongValues_wrong f.ty (word (n / 4)) v (List.mem_of_getElem? hv)
    simpa [Violates, hp] using this
  · simp only [hp, ite_false] at hv
    split at hv
    · rename_i ht
      simp only [List.mem_singleton] at hv
      simp only [Violates, hp, ite_false]
      exact ⟨word n, hv, word_unreadable f.ty n ht⟩
    · simp at hv

theorem enumCase_violates (n : Nat) (f : Field) :
    ∀ v ∈ enumCase n f, Violates f .enum v := by
  intro v hv
  unfold enumCase at hv
  split at hv
  · simp at hv
  · rename_i i is ht hi
    refine .inr ⟨_, (mem_intCase _ v hv).1, by simp [hi], fun hmem => ?_⟩
    rw [hi] at hmem
    have := le_greatest i is _ hmem
    omega
  · rename_i hi hne
    simp only [List.mem_singleton] at hv
    refine .inl ⟨_, hv, hne, fun hmem => ?_⟩
    have := length_le_longest f.enumTexts _ hmem
    simp [word] at this
    omega
  · simp at hv

theorem minimumCase_violates (n : Nat) (f : Field) :
    ∀ v ∈ minimumCase n f, Violates f .minimum v := by
  intro v hv
  unfold minimumCase at hv
  split at hv
  · split at hv
    · rename_i m hm
      exact ⟨_, (mem_intCase _ v hv).1, .inl ⟨m, hm, by omega⟩⟩
    · rename_i m _ hm
      exact ⟨_, (mem_intCase _ v hv).1, .inr ⟨m, hm, by omega⟩⟩
    · simp at hv
  · simp at hv

theorem maximumCase_violates (n : Nat) (f : Field) :
    ∀ v ∈ maximumCase n f, Violates f .maximum v := by
  intro v hv
  unfold maximumCase at hv
  split at hv
  · split at hv
    · rename_i m hm
      exact ⟨_, (mem_intCase _ v hv).1, .inl ⟨m, hm, by omega⟩⟩
    · rename_i m _ hm
      exact ⟨_, (mem_intCase _ v hv).1, .inr ⟨m, hm, by omega⟩⟩
    · simp at hv
  · simp at hv

theorem minLengthCase_violates (n : Nat) (f : Field) :
    ∀ v ∈ minLengthCase n f, Violates f .minLength v := by
  intro v hv
  unfold minLengthCase at hv
  split at hv
  · rename_i m hm
    split at hv
    · rename_i h
      simp only [List.mem_singleton] at hv
      refine ⟨_, m, hv, hm, ?_⟩
      simp only [List.length_replicate]
      have := Nat.mod_lt n (Nat.sub_pos_of_lt h.2.1)
      omega
    · simp at hv
  · simp at hv

theorem maxLengthCase_violates (n : Nat) (f : Field) :
    ∀ v ∈ maxLengthCase n f, Violates f .maxLength v := by
  intro v hv
  unfold maxLengthCase at hv
  split at hv
  · rename_i m hm
    split at hv
    · simp only [List.mem_singleton] at hv
      exact ⟨_, m, hv, hm, by simp only [List.length_replicate]; omega⟩
    · simp at hv
  · simp at hv

theorem minItemsCase_violates (f : Field) :
    ∀ v ∈ minItemsCase f, Violates f .minItems v := by
  intro v hv
  unfold minItemsCase at hv
  split at hv
  · rename_i m hm
    split at hv
    · rename_i h
      simp only [List.mem_singleton] at hv
      exact ⟨hv, m, hm, h.2.2⟩
    · simp at hv
  · simp at hv

theorem requiredCase_violates (f : Field) :
    ∀ v ∈ requiredCase f, Violates f .required v := by
  intro v hv
  unfold requiredCase at hv
  split at hv
  · rename_i h
    simp only [List.mem_singleton] at hv
    exact ⟨h.1, hv⟩
  · simp at hv

/-- The same seed gives the same inputs. -/
theorem fuzz_deterministic (seed₁ seed₂ index : Nat) (f : Field)
    (h : seed₁ = seed₂) : fuzz seed₁ index f = fuzz seed₂ index f := by
  rw [h]

/-- Each generated input breaks the rule that it is made for, so a server that
follows the contract is not asked to refuse valid input. -/
theorem fuzz_violates (seed index : Nat) (f : Field) :
    ∀ m ∈ fuzz seed index f, Violates f m.rule m.sent := by
  intro m hm
  simp only [fuzz, List.mem_append, List.mem_map] at hm
  rcases hm with ((((((h | h) | h) | h) | h) | h) | h) | h <;>
    obtain ⟨v, hv, rfl⟩ := h
  · exact requiredCase_violates f v hv
  · exact typeCase_violates _ f v hv
  · exact enumCase_violates _ f v hv
  · exact minimumCase_violates _ f v hv
  · exact maximumCase_violates _ f v hv
  · exact minLengthCase_violates _ f v hv
  · exact maxLengthCase_violates _ f v hv
  · exact minItemsCase_violates f v hv

/-- The text made for a pattern is one that the pattern does not accept. -/
theorem fuzzPattern_violates (seed index : Nat) (accepts : List Char → Bool)
    (m : Mutation) (h : fuzzPattern seed index accepts = some m) :
    ∃ t, m = ⟨.pattern, .text t⟩ ∧ accepts t = false := by
  simp only [fuzzPattern, Option.map_eq_some_iff] at h
  obtain ⟨t, ht, rfl⟩ := h
  exact ⟨t, rfl, by simpa using List.find?_some ht⟩

/-- Each generated integer is one that a double holds. -/
theorem fuzz_ints_exact (seed index : Nat) (f : Field) (rule : Rule) (i : Int)
    (h : ⟨rule, .int i⟩ ∈ fuzz seed index f) :
    -intLimit ≤ i ∧ i ≤ intLimit := by
  have key : ∀ j, Sent.int i ∈ intCase j → -intLimit ≤ i ∧ i ≤ intLimit := by
    intro j hj
    obtain ⟨he, hl⟩ := mem_intCase j _ hj
    cases he
    exact hl
  simp only [fuzz, List.mem_append, List.mem_map] at h
  rcases h with ((((((h | h) | h) | h) | h) | h) | h) | h <;>
    obtain ⟨v, hv, he⟩ := h <;> cases he
  · unfold requiredCase at hv
    split at hv <;> simp at hv
  · unfold typeCase at hv
    split at hv
    · have hm := List.mem_of_getElem? (Option.mem_toList.mp hv)
      revert hm
      cases f.ty <;> simp [wrongValues]
    · split at hv <;> simp at hv
  · unfold enumCase at hv
    split at hv <;> first | exact key _ hv | simp at hv
  · unfold minimumCase at hv
    repeat' split at hv
    all_goals first | exact key _ hv | simp at hv
  · unfold maximumCase at hv
    repeat' split at hv
    all_goals first | exact key _ hv | simp at hv
  · unfold minLengthCase at hv
    repeat' split at hv
    all_goals simp at hv
  · unfold maxLengthCase at hv
    repeat' split at hv
    all_goals simp at hv
  · unfold minItemsCase at hv
    repeat' split at hv
    all_goals simp at hv

/-- A server that rounds numbers still sees a generated integer on the same
side of a bound. `round` is any rounding that keeps the order and the integers
that a double holds. -/
theorem doubles_keep_order (round : Int → Int)
    (mono : ∀ a b, a ≤ b → round a ≤ round b)
    (exact_ : ∀ a, -(intLimit + 1) ≤ a → a ≤ intLimit + 1 → round a = a)
    (i m : Int) (h : -intLimit ≤ i ∧ i ≤ intLimit) :
    (m < i → round m < round i) ∧ (i < m → round i < round m) := by
  have hi := exact_ i (by omega) (by omega)
  constructor
  · intro hm
    have := mono m (i - 1) (by omega)
    have := exact_ (i - 1) (by omega) (by omega)
    omega
  · intro hm
    have := mono (i + 1) m (by omega)
    have := exact_ (i + 1) (by omega) (by omega)
    omega

/-- A path parameter is never left out or emptied, so the request still goes
to the operation. -/
theorem fuzz_keeps_path (seed index : Nat) (f : Field) (h : f.place = .path) :
    ∀ m ∈ fuzz seed index f, m.sent ≠ .omitted ∧ m.sent ≠ .text [] := by
  intro m hm
  simp only [fuzz, List.mem_append, List.mem_map] at hm
  rcases hm with ((((((hc | hc) | hc) | hc) | hc) | hc) | hc) | hc <;>
    obtain ⟨v, hv, rfl⟩ := hc
  · simp [requiredCase, h] at hv
  · simp only [typeCase, h] at hv
    split at hv
    · contradiction
    · split at hv <;> simp_all [word]
  · unfold enumCase at hv
    split at hv <;> first
      | simp [(mem_intCase _ v hv).1]
      | simp_all [word]
  · unfold minimumCase at hv
    repeat' split at hv
    all_goals first
      | simp [(mem_intCase _ v hv).1]
      | simp at hv
  · unfold maximumCase at hv
    repeat' split at hv
    all_goals first
      | simp [(mem_intCase _ v hv).1]
      | simp at hv
  · simp only [minLengthCase, h, shortest] at hv
    repeat' split at hv
    all_goals simp_all
  · unfold maxLengthCase at hv
    repeat' split at hv
    all_goals simp_all
  · simp only [minItemsCase, h] at hv
    repeat' split at hv
    all_goals simp_all

end Nasca.Probe
