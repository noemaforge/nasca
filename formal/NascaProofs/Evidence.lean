import NascaProofs.Security

/-
# Evidence model

Models `src/core/evidence.rs`: the evidence grades attached to every OpenAPI
element, the element kinds that may carry them, the merge used when parallel
work is assembled, admissibility of an evidence value for an element kind, and
the effect of a probe confirmation or mismatch on a grade.

## Abstractions

* `Evidence` is `inferred`, `cited`, `static`, or `observed n`. The grades are
  ordered `inferred < cited < static < observed`, and `mergeEvidence` is their
  join: two `observed` counts join by taking the larger count (never by
  adding), so merging is commutative, associative and idempotent. A live probe
  confirmation increments the count in `applyProbe`.
* `applyProbe confirmed e` is the probe transition over `Evidence`: when
  `confirmed = true` it strengthens any grade to `observed` (incrementing an
  existing `observed n` to `observed (n + 1)`, otherwise `observed 1`); when
  `confirmed = false` it returns `e` unchanged. `Probe.confirm` is
  `applyProbe true` and mismatch handling is `applyProbe false`, so the Lean
  probe model and the Rust mirror share one transition.
* `ElementKind` is the finite set of OpenAPI element kinds. Every kind except
  `description` is structural; a description may be `inferred` only after its
  parent element has been verified (the citation gate enforces the parent,
  not this module).
* `isAdmissible k e` says whether `e` is admissible for kind `k`: structural
  elements may not be `inferred`, and an `observed` count must be at least 1.

## Boundary

Not modelled here: citation verification and parent attachment for inferred
descriptions (`Citation.lean`), probe verdict classification and requeue
decisions (`Probe.lean`), citation-token preservation (the probe state carries
an opaque citation token untouched by reconciliation), and provenance assembly
over pointer tables (`Merge.lean`). Raw strings, files, and JSON pointers stay
in Rust.

The second part, `Nasca.Evidence`, is about captured examples (issue #148) and has
its own comment.
-/

/-- Evidence grade attached to an OpenAPI element (`core::evidence::Evidence`). -/
inductive Evidence
  | inferred
  | cited
  | static
  | observed (n : Nat)
  deriving DecidableEq, Repr

/-- The kinds of OpenAPI elements that carry evidence. -/
inductive ElementKind
  | operation
  | param
  | requestField
  | responseField
  | statusCode
  | header
  | security
  | description
  deriving DecidableEq, Repr

/-- Whether an element kind is structural. Descriptions are annotations;
every other kind is part of the API's structural contract and may never be
guessed (`inferred`). -/
def ElementKind.isStructural : ElementKind → Bool
  | .description => false
  | .operation | .param | .requestField | .responseField
  | .statusCode | .header | .security => true

/-- Join of two evidence grades: the stronger grade wins
(`inferred < cited < static < observed`), and two live-probe counts combine by
taking the larger count. This is the semilattice join used by parallel
assembly. -/
def mergeEvidence : Evidence → Evidence → Evidence
  | .inferred, e => e
  | e, .inferred => e
  | .cited, .cited => .cited
  | .cited, .static => .static
  | .static, .cited => .static
  | .static, .static => .static
  | .observed n, .observed m => .observed (max n m)
  | .observed n, _ => .observed n
  | _, .observed n => .observed n

/-- Whether evidence `e` is admissible for element kind `k`: structural
elements may not be `inferred`, and an `observed` count must be positive. -/
def isAdmissible (k : ElementKind) (e : Evidence) : Bool :=
  match e with
  | .inferred => !k.isStructural
  | .cited => true
  | .static => true
  | .observed n => decide (1 ≤ n)

/-- `mergeEvidence` is commutative: parallel assembly is order-independent. -/
theorem merge_comm (a b : Evidence) : mergeEvidence a b = mergeEvidence b a := by
  cases a with
  | inferred => cases b <;> rfl
  | cited => cases b <;> rfl
  | static => cases b <;> rfl
  | observed n =>
    cases b with
    | inferred => rfl
    | cited => rfl
    | static => rfl
    | observed m =>
      simp only [mergeEvidence]
      rw [Nat.max_comm]

/-- `mergeEvidence` is associative: grouping parallel merges does not change
the result. -/
theorem merge_assoc (a b c : Evidence) :
    mergeEvidence (mergeEvidence a b) c = mergeEvidence a (mergeEvidence b c) := by
  cases a <;> cases b <;> cases c <;> simp [mergeEvidence, Nat.max_assoc]

/-- `mergeEvidence` is idempotent: merging an evidence value with itself is a
no-op. -/
theorem merge_idem (e : Evidence) : mergeEvidence e e = e := by
  cases e with
  | inferred => rfl
  | cited => rfl
  | static => rfl
  | observed n => simp [mergeEvidence]

/-- No structural element may be `inferred`: structural facts are `static`,
`cited` or `observed`. -/
theorem structural_never_inferred (k : ElementKind) (e : Evidence)
    (hk : k.isStructural = true) (ha : isAdmissible k e = true) :
    e ≠ .inferred := by
  intro he
  subst he
  simp [isAdmissible, hk] at ha

/-- An admissible `observed` count is always at least 1. -/
theorem observed_positive (k : ElementKind) (n : Nat)
    (ha : isAdmissible k (.observed n) = true) : n ≥ 1 := by
  simpa [isAdmissible] using ha

/-- Evidence strength order induced by the merge join: `a.le b` holds when
merging `a` with `b` yields `b`, i.e. `b` is at least as strong as `a`. -/
def Evidence.le (a b : Evidence) : Prop := mergeEvidence a b = b

/-- Apply a probe outcome to evidence. A confirmed probe (`true`) strengthens
the grade to `observed`: an existing `observed n` increments to
`observed (n + 1)` and every other grade becomes `observed 1`. A mismatch
(`false`) leaves the grade unchanged. `applyProbe true` is the probe-side
`confirm` transition and `applyProbe false` is the identity. -/
def applyProbe (confirmed : Bool) : Evidence → Evidence
  | .observed n => if confirmed then .observed (n + 1) else .observed n
  | .inferred => if confirmed then .observed 1 else .inferred
  | .cited => if confirmed then .observed 1 else .cited
  | .static => if confirmed then .observed 1 else .static

/-- A confirming probe never weakens evidence: the result is at least the
original grade in the merge order, is an `observed n` with `n ≥ 1`, and
increments an existing `observed m` to `observed (m + 1)`. -/
theorem probe_confirm_monotone (e : Evidence) :
    e.le (applyProbe true e) ∧
      (∃ n, 1 ≤ n ∧ applyProbe true e = .observed n) ∧
      (∀ m, e = .observed m → applyProbe true e = .observed (m + 1)) := by
  cases e with
  | inferred =>
    refine ⟨?_, ⟨1, by omega, rfl⟩, ?_⟩
    · simp [Evidence.le, applyProbe, mergeEvidence]
    · intro m hm
      cases hm
  | cited =>
    refine ⟨?_, ⟨1, by omega, rfl⟩, ?_⟩
    · simp [Evidence.le, applyProbe, mergeEvidence]
    · intro m hm
      cases hm
  | static =>
    refine ⟨?_, ⟨1, by omega, rfl⟩, ?_⟩
    · simp [Evidence.le, applyProbe, mergeEvidence]
    · intro m hm
      cases hm
  | observed m =>
    refine ⟨?_, ⟨m + 1, by omega, rfl⟩, ?_⟩
    · simp only [Evidence.le, applyProbe, ↓reduceIte, mergeEvidence]
      rw [Nat.max_eq_right (Nat.le_succ m)]
    · intro k hk
      cases hk
      rfl

/-- A probe mismatch never upgrades evidence: it returns the evidence
unchanged, so an `observed n` result means the evidence was already
`observed n`. -/
theorem probe_mismatch_never_upgrades (e : Evidence) :
    applyProbe false e = e ∧
      (∀ n, applyProbe false e = .observed n → e = .observed n) := by
  have hfix : applyProbe false e = e := by
    cases e <;> rfl
  refine ⟨hfix, ?_⟩
  intro n h
  exact hfix ▸ h

/-!
# Captured examples (issue #148)

A probe can keep the bodies of the responses it got. `nasca assemble` can show them
as examples in the contract, but only through the filter below. A captured body is
real data, so this is about two things: it never counts as evidence from source, and
nothing that the review flags is shown. The review goes by names and formats: it can
miss a field, and a harmless one can have a personal text in it.

Every value of a body has a `Mark`, which comes from the contract as it is now and
from the security review (`Security.judge`), not from when the body was captured.

Rust owes the model these things:

* The whole body is named by the contract when the response has a schema. A member is
  named when `properties` of a schema that applies to the object around it has its
  key, and an item when `items` or `prefixItems` of a schema that applies to its array
  covers it. The key of a map (`additionalProperties`, `patternProperties`) is data,
  so its value is not named, whatever its schema says.
* The schemas that apply to a value are all that references and combinations lead to,
  also the alternatives that the value does not match. It is sensitive if it is so for
  any of them.
* Values inside one that is not named have marks too, as far as schemas apply to them.
* `fits` says that the response is still in the contract and that every named value has
  a type that some schema which applies to it allows. A number is judged as a number
  only because of that.
* The name of an array item is its index. The other names in a list of members are
  the keys of the object, each once.
* The kinds of provenance are apart in `evidence.json` too: the examples are not among
  the elements, and have no grade and no citation.
* `step` is the name from the probe plan, never a resolved path.

A placeholder, or an array without some of its items, can make an example break its
own schema. That is the price of saying what was taken away.
-/

namespace Nasca.Evidence

open Nasca.Security (Category Verdict)

/-- What the contract and the security review say about one value. -/
inductive Mark
  | clear
  /-- Not named by the contract. The category is what its schema says of it. -/
  | undocumented (category : Option Category)
  | sensitive (category : Category)
  deriving DecidableEq, Repr

/-- The mark of a value, from the verdict on its element. A value that the contract
does not name, or has no element for, is undocumented even when it is sensitive. -/
def Mark.of (named : Bool) (verdict : Option Verdict) : Mark :=
  match named, verdict with
  | true, some v =>
    match v.outcome with
    | none => .clear
    | some (category, _) => .sensitive category
  | _, _ => .undocumented (verdict.bind fun v => v.outcome.map (·.1))

/-- The category of a value that the review flags. -/
def Mark.category : Mark → Option Category
  | .clear => none
  | .undocumented category => category
  | .sensitive category => some category

def Mark.isUndocumented : Mark → Bool
  | .undocumented _ => true
  | _ => false

mutual
/-- A captured JSON value. A scalar is its JSON text. -/
inductive Body
  | scalar (text : String)
  | group (array : Bool) (members : Members)

/-- The items of an array or the fields of an object. -/
inductive Members
  | nil
  | cons (name : String) (mark : Mark) (value : Body) (rest : Members)
end

mutual
/-- A value as the contract shows it. Only `scalar` holds captured data. -/
inductive Shown
  | scalar (text : String)
  | redacted (category : Category)
  | group (array : Bool) (members : ShownMembers)

inductive ShownMembers
  | nil
  | cons (name : String) (value : Shown) (rest : ShownMembers)
end

mutual
/-- A value without what may not be shown: a sensitive one is replaced as a whole
and an undocumented one is left out. -/
def filter : Mark → Body → Option Shown
  | .undocumented _, _ => none
  | .sensitive category, _ => some (.redacted category)
  | .clear, .scalar text => some (.scalar text)
  | .clear, .group array members => some (.group array (filterMembers members))

def filterMembers : Members → ShownMembers
  | .nil => .nil
  | .cons name mark value rest =>
    match filter mark value with
    | none => filterMembers rest
    | some shown => .cons name shown (filterMembers rest)
end

abbrev Path := List String

mutual
/-- What the filter took away, for the report: the outermost values that are not
clear. The key of an undocumented value can be data, so it is reported at the object
or array that it was in. -/
def hidden (path : Path) : Mark → Body → List (Path × Mark)
  | .undocumented category, _ => [(path, .undocumented category)]
  | .sensitive category, _ => [(path, .sensitive category)]
  | .clear, .scalar _ => []
  | .clear, .group _ members => hiddenMembers path members

def hiddenMembers (path : Path) : Members → List (Path × Mark)
  | .nil => []
  | .cons name mark value rest =>
    hidden (if mark.isUndocumented then path else path ++ [name]) mark value ++
      hiddenMembers path rest
end

mutual
/-- Whether the review flags anything in a body, also inside what is not shown. -/
def holdsSensitive : Mark → Body → Bool
  | mark, .scalar _ => mark.category.isSome
  | mark, .group _ members => mark.category.isSome || membersHoldSensitive members

def membersHoldSensitive : Members → Bool
  | .nil => false
  | .cons _ mark value rest => holdsSensitive mark value || membersHoldSensitive rest
end

/-- What to do with an example that has something sensitive in it. -/
inductive Policy | redact | skip
  deriving DecidableEq, Repr

inductive SkipReason | unfit | undocumented | sensitive
  deriving DecidableEq, Repr

/-- Where a captured body comes from. -/
structure Origin where
  run : Nat
  step : String
  capturedAt : String
  /-- The response in the contract. -/
  pointer : String
  deriving DecidableEq, Repr

structure Captured where
  origin : Origin
  fits : Bool
  mark : Mark
  body : Body

inductive Outcome
  | merged (value : Shown)
  | skipped (reason : SkipReason)

/-- The decision about one captured body. -/
structure Decision where
  origin : Origin
  outcome : Outcome
  hidden : List (Path × Mark)

def decideExample (policy : Policy) (captured : Captured) : Decision :=
  if !captured.fits then ⟨captured.origin, .skipped .unfit, []⟩ else
  let hidden := hidden [] captured.mark captured.body
  let outcome :=
    if policy = .skip && holdsSensitive captured.mark captured.body then .skipped .sensitive else
    match filter captured.mark captured.body with
    | none => .skipped .undocumented
    -- A placeholder alone is no example.
    | some (.redacted _) => .skipped .sensitive
    | some shown => .merged shown
  ⟨captured.origin, outcome, hidden⟩

/-- Why something is in the contract. The two kinds have nothing in common, so that
a captured example cannot pass as a fact from source. -/
inductive Provenance
  | graded (evidence : _root_.Evidence)
  | observedExample (origin : Origin)

structure Example where
  origin : Origin
  value : Shown

def Example.provenance (e : Example) : Provenance := .observedExample e.origin

/-- What `evidence.json` records. -/
structure Sidecar where
  elements : List (String × _root_.Evidence)
  examples : List Example

def Decision.example? (d : Decision) : Option Example :=
  match d.outcome with
  | .merged value => some ⟨d.origin, value⟩
  | .skipped _ => none

/-- The examples come from the captured bodies every time, never from an earlier
sidecar. -/
def withExamples (sidecar : Sidecar) (policy : Policy) (captured : List Captured) : Sidecar :=
  { sidecar with examples := (captured.map (decideExample policy)).filterMap Decision.example? }

/-! ## What the theorems speak of -/

mutual
/-- Every scalar of a body, with the marks of everything around it. -/
def scalars (path : Path) (marks : List Mark) : Mark → Body → List (Path × List Mark × String)
  | mark, .scalar text => [(path, marks ++ [mark], text)]
  | mark, .group _ members => scalarsOf path (marks ++ [mark]) members

def scalarsOf (path : Path) (marks : List Mark) : Members → List (Path × List Mark × String)
  | .nil => []
  | .cons name mark value rest =>
    scalars (path ++ [name]) marks mark value ++ scalarsOf path marks rest
end

mutual
/-- Every captured scalar that is shown. -/
def shownScalars (path : Path) : Shown → List (Path × String)
  | .scalar text => [(path, text)]
  | .redacted _ => []
  | .group _ members => shownScalarsOf path members

def shownScalarsOf (path : Path) : ShownMembers → List (Path × String)
  | .nil => []
  | .cons name value rest => shownScalars (path ++ [name]) value ++ shownScalarsOf path rest
end

def allClear (marks : List Mark) : Bool := marks.all (· == .clear)

/-- The scalars with nothing but clear values around them. -/
def clearOnes (all : List (Path × List Mark × String)) : List (Path × String) :=
  (all.filter fun s => allClear s.2.1).map fun s => (s.1, s.2.2)

theorem clearOnes_append (a b : List (Path × List Mark × String)) :
    clearOnes (a ++ b) = clearOnes a ++ clearOnes b := by
  simp [clearOnes]

theorem allClear_append (a b : List Mark) : allClear (a ++ b) = (allClear a && allClear b) := by
  simp [allClear]

theorem allClear_snoc (marks : List Mark) (h : allClear marks = true) :
    allClear (marks ++ [.clear]) = true := by
  rw [allClear_append, h]; rfl

mutual
/-- Below something that is not clear, nothing is. -/
theorem clearOnes_scalars_unclear (path : Path) (marks : List Mark) (h : allClear marks = false)
    (mark : Mark) : (body : Body) → clearOnes (scalars path marks mark body) = []
  | .scalar text => by simp [scalars, clearOnes, allClear_append, h]
  | .group _ members => by
    rw [scalars]
    exact clearOnes_scalarsOf_unclear path _ (by simp [allClear_append, h]) members

theorem clearOnes_scalarsOf_unclear (path : Path) (marks : List Mark)
    (h : allClear marks = false) :
    (members : Members) → clearOnes (scalarsOf path marks members) = []
  | .nil => by simp [scalarsOf, clearOnes]
  | .cons name mark value rest => by
    rw [scalarsOf, clearOnes_append,
      clearOnes_scalars_unclear (path ++ [name]) marks h mark value,
      clearOnes_scalarsOf_unclear path marks h rest]
    rfl
end

theorem clearOnes_marked (path : Path) (marks : List Mark) (mark : Mark) (h : mark ≠ .clear) :
    (body : Body) → clearOnes (scalars path marks mark body) = []
  | .scalar text => by simp [scalars, clearOnes, allClear, h]
  | .group _ members => by
    rw [scalars]
    exact clearOnes_scalarsOf_unclear path _ (by simp [allClear, h]) members

mutual
/-- The filter shows exactly the scalars with nothing but clear values around them. -/
theorem filter_shows (path : Path) (marks : List Mark) (h : allClear marks = true) :
    (mark : Mark) → (body : Body) →
      ((filter mark body).map (shownScalars path)).getD [] =
        clearOnes (scalars path marks mark body)
  | .undocumented category, body => by
    rw [clearOnes_marked path marks _ (by simp) body]; simp [filter]
  | .sensitive category, body => by
    rw [clearOnes_marked path marks _ (by simp) body]; simp [filter, shownScalars]
  | .clear, .scalar text => by
    simp [filter, shownScalars, scalars, clearOnes, allClear_snoc marks h]
  | .clear, .group array members => by
    simp only [filter, Option.map_some, Option.getD_some, shownScalars, scalars]
    exact filterMembers_shows path _ (allClear_snoc marks h) members

theorem filterMembers_shows (path : Path) (marks : List Mark) (h : allClear marks = true) :
    (members : Members) →
      shownScalarsOf path (filterMembers members) = clearOnes (scalarsOf path marks members)
  | .nil => by simp [filterMembers, shownScalarsOf, scalarsOf, clearOnes]
  | .cons name mark value rest => by
    have here := filter_shows (path ++ [name]) marks h mark value
    have there := filterMembers_shows path marks h rest
    rw [scalarsOf, clearOnes_append, ← here, ← there, filterMembers]
    cases filter mark value <;> simp [shownScalarsOf]
end

/-- Whether something in the report is around the scalar at `path`, or is it. -/
def Reported (report : List (Path × Mark)) (path : Path) : Prop :=
  ∃ entry ∈ report, entry.2 ≠ .clear ∧ entry.1 <+: path

mutual
theorem scalars_path (path : Path) (marks : List Mark) (mark : Mark) :
    (body : Body) → ∀ s ∈ scalars path marks mark body, path <+: s.1
  | .scalar text => by simp [scalars]
  | .group _ members => by
    rw [scalars]
    exact scalarsOf_path path _ members

theorem scalarsOf_path (path : Path) (marks : List Mark) :
    (members : Members) → ∀ s ∈ scalarsOf path marks members, path <+: s.1
  | .nil => by simp [scalarsOf]
  | .cons name mark value rest => by
    intro s hs
    rw [scalarsOf, List.mem_append] at hs
    rcases hs with hs | hs
    · exact (List.prefix_append path [name]).trans
        (scalars_path (path ++ [name]) marks mark value s hs)
    · exact scalarsOf_path path marks rest s hs
end

mutual
theorem hidden_reports (path : Path) (marks : List Mark) (h : allClear marks = true) :
    (mark : Mark) → (body : Body) → ∀ s ∈ scalars path marks mark body,
      allClear s.2.1 = true ∨ Reported (hidden path mark body) s.1
  | .undocumented category, body => fun s hs =>
    .inr ⟨(path, .undocumented category), by simp [hidden], by simp, scalars_path path marks _ body s hs⟩
  | .sensitive category, body => fun s hs =>
    .inr ⟨(path, .sensitive category), by simp [hidden], by simp, scalars_path path marks _ body s hs⟩
  | .clear, .scalar text => fun s hs => by
    simp only [scalars, List.mem_singleton] at hs
    subst hs
    exact .inl (allClear_snoc marks h)
  | .clear, .group _ members => fun s hs => by
    rw [scalars] at hs
    rw [hidden]
    exact hiddenMembers_reports path _ (allClear_snoc marks h) members s hs

theorem hiddenMembers_reports (path : Path) (marks : List Mark) (h : allClear marks = true) :
    (members : Members) → ∀ s ∈ scalarsOf path marks members,
      allClear s.2.1 = true ∨ Reported (hiddenMembers path members) s.1
  | .nil => by simp [scalarsOf]
  | .cons name mark value rest => fun s hs => by
    rw [scalarsOf, List.mem_append] at hs
    rw [hiddenMembers]
    rcases hs with hs | hs
    · cases mark with
      | undocumented category =>
        exact .inr ⟨(path, .undocumented category), by simp [hidden, Mark.isUndocumented],
          by simp, (List.prefix_append path [name]).trans
            (scalars_path (path ++ [name]) marks _ value s hs)⟩
      | _ =>
        refine (hidden_reports (path ++ [name]) marks h _ value s hs).imp id ?_
        rintro ⟨e, he, rest⟩
        exact ⟨e, List.mem_append_left _ (by simpa [Mark.isUndocumented] using he), rest⟩
    · refine (hiddenMembers_reports path marks h rest s hs).imp id ?_
      rintro ⟨e, he, rest⟩
      exact ⟨e, List.mem_append_right _ he, rest⟩
end

mutual
/-- The names in a body that the contract has, up to the first value it does not. -/
def namesIn : Mark → Body → List String
  | .undocumented _, _ => []
  | _, .scalar _ => []
  | _, .group _ members => namesOf members

def namesOf : Members → List String
  | .nil => []
  | .cons name mark value rest =>
    (if mark.isUndocumented then [] else [name]) ++ namesIn mark value ++ namesOf rest
end

mutual
def shownNames : Shown → List String
  | .scalar _ => []
  | .redacted _ => []
  | .group _ members => shownNamesOf members

def shownNamesOf : ShownMembers → List String
  | .nil => []
  | .cons name value rest => name :: shownNames value ++ shownNamesOf rest
end

mutual
theorem filter_names : (mark : Mark) → (body : Body) → (shown : Shown) →
    filter mark body = some shown → ∀ n ∈ shownNames shown, n ∈ namesIn mark body
  | .undocumented _, _, _, h => by simp [filter] at h
  | .sensitive _, _, _, h => by simp [filter] at h; subst h; simp [shownNames]
  | .clear, .scalar _, _, h => by simp [filter] at h; subst h; simp [shownNames]
  | .clear, .group _ members, _, h => by
    simp [filter] at h; subst h
    simpa [shownNames, namesIn] using filterMembers_names members

theorem filterMembers_names : (members : Members) →
    ∀ n ∈ shownNamesOf (filterMembers members), n ∈ namesOf members
  | .nil => by simp [filterMembers, shownNamesOf]
  | .cons name mark value rest => by
    intro n hn
    rw [filterMembers] at hn
    rw [namesOf]
    cases h : filter mark value with
    | none =>
      rw [h] at hn
      exact List.mem_append_right _ (filterMembers_names rest n hn)
    | some shown =>
      rw [h] at hn
      have named : mark.isUndocumented = false := by
        cases mark <;> simp_all [filter, Mark.isUndocumented]
      simp only [shownNamesOf, List.cons_append, List.mem_cons, List.mem_append] at hn
      simp only [named, List.mem_append]
      rcases hn with hn | hn | hn
      · exact .inl (.inl (by simp [hn]))
      · exact .inl (.inr (filter_names mark value shown h n hn))
      · exact .inr (filterMembers_names rest n hn)
end

mutual
theorem hidden_names (path : Path) : (mark : Mark) → (body : Body) →
    ∀ e ∈ hidden path mark body, ∀ n ∈ e.1, n ∈ path ∨ n ∈ namesIn mark body
  | .undocumented _, _ => by simp [hidden]; exact fun n hn => .inl hn
  | .sensitive _, _ => by simp [hidden]; exact fun n hn => .inl hn
  | .clear, .scalar _ => by simp [hidden]
  | .clear, .group _ members => by
    simpa [hidden, namesIn] using hiddenMembers_names path members

theorem hiddenMembers_names (path : Path) : (members : Members) →
    ∀ e ∈ hiddenMembers path members, ∀ n ∈ e.1, n ∈ path ∨ n ∈ namesOf members
  | .nil => by simp [hiddenMembers]
  | .cons name mark value rest => by
    intro e he n hn
    rw [hiddenMembers, List.mem_append] at he
    simp only [namesOf, List.mem_append]
    rcases he with he | he
    · have := hidden_names _ mark value e he n hn
      cases u : mark.isUndocumented <;> simp [u] at this ⊢ <;> grind
    · have := hiddenMembers_names path rest e he n hn
      grind
end

mutual
/-- Where a placeholder is, and what it says. -/
def placeholders (path : Path) : Shown → List (Path × Category)
  | .scalar _ => []
  | .redacted category => [(path, category)]
  | .group _ members => placeholdersOf path members

def placeholdersOf (path : Path) : ShownMembers → List (Path × Category)
  | .nil => []
  | .cons name value rest => placeholders (path ++ [name]) value ++ placeholdersOf path rest
end

/-- The sensitive entries of a report. -/
def redactions (report : List (Path × Mark)) : List (Path × Category) :=
  report.filterMap fun
    | (path, .sensitive category) => some (path, category)
    | _ => none

theorem redactions_append (a b : List (Path × Mark)) :
    redactions (a ++ b) = redactions a ++ redactions b := by
  simp [redactions]

mutual
theorem filter_placeholders (path : Path) : (mark : Mark) → (body : Body) →
    ((filter mark body).map (placeholders path)).getD [] = redactions (hidden path mark body)
  | .undocumented _, _ => by simp [filter, hidden, redactions]
  | .sensitive _, _ => by simp [filter, hidden, redactions, placeholders]
  | .clear, .scalar _ => by simp [filter, hidden, redactions, placeholders]
  | .clear, .group _ members => by
    simpa [filter, hidden, placeholders] using filterMembers_placeholders path members

theorem filterMembers_placeholders (path : Path) : (members : Members) →
    placeholdersOf path (filterMembers members) = redactions (hiddenMembers path members)
  | .nil => by simp [filterMembers, placeholdersOf, hiddenMembers, redactions]
  | .cons name mark value rest => by
    have there := filterMembers_placeholders path rest
    rw [hiddenMembers, redactions_append, ← there, filterMembers]
    cases mark with
    | undocumented _ => simp [filter, hidden, redactions]
    | _ =>
      rw [← filter_placeholders]
      simp only [Mark.isUndocumented]
      generalize filter _ value = shown
      cases shown <;> simp [placeholdersOf]
end

mutual
theorem scalars_unflagged (path : Path) (marks : List Mark)
    (h : ∀ m ∈ marks, m.category = none) : (mark : Mark) → (body : Body) →
      holdsSensitive mark body = false →
        ∀ s ∈ scalars path marks mark body, ∀ m ∈ s.2.1, m.category = none
  | mark, .scalar _, none_held => by
    simp [holdsSensitive] at none_held
    simp only [scalars, List.mem_singleton]
    rintro s rfl m hm
    rcases List.mem_append.mp hm with hm | hm
    · exact h m hm
    · simp at hm; subst hm; exact none_held
  | mark, .group _ members, none_held => by
    simp [holdsSensitive] at none_held
    rw [scalars]
    refine scalarsOf_unflagged path _ (fun m hm => ?_) members none_held.2
    rcases List.mem_append.mp hm with hm | hm
    · exact h m hm
    · simp at hm; subst hm; exact none_held.1

theorem scalarsOf_unflagged (path : Path) (marks : List Mark)
    (h : ∀ m ∈ marks, m.category = none) : (members : Members) →
      membersHoldSensitive members = false →
        ∀ s ∈ scalarsOf path marks members, ∀ m ∈ s.2.1, m.category = none
  | .nil, _ => by simp [scalarsOf]
  | .cons name mark value rest, none_held => by
    simp [membersHoldSensitive] at none_held
    intro s hs
    rw [scalarsOf, List.mem_append] at hs
    rcases hs with hs | hs
    · exact scalars_unflagged (path ++ [name]) marks h mark value none_held.1 s hs
    · exact scalarsOf_unflagged path marks h rest none_held.2 s hs
end

/-! ## Guarantees -/

/-- Only a value that the contract names and the review leaves alone is clear, a flagged
one keeps its category whether it is named or not, and one that is not named never
gets a mark that would show its key. -/
theorem flagged_is_never_clear (named : Bool) (verdict : Option Verdict) :
    (Mark.of named verdict = .clear ↔
      named = true ∧ ∃ v, verdict = some v ∧ v.outcome = none) ∧
    (Mark.of named verdict).category = (verdict.bind fun v => v.outcome.map (·.1)) ∧
    ((Mark.of named verdict).isUndocumented = false → named = true) := by
  cases named <;> cases verdict with
  | none => simp [Mark.of, Mark.category, Mark.isUndocumented]
  | some v => cases h : v.outcome <;> simp [Mark.of, Mark.category, Mark.isUndocumented, h]

theorem merged_is_filtered (policy : Policy) (captured : Captured) (value : Shown)
    (h : (decideExample policy captured).outcome = .merged value) :
    captured.fits = true ∧ filter captured.mark captured.body = some value := by
  unfold decideExample at h
  split at h
  · simp at h
  · rename_i fits
    refine ⟨by simpa using fits, ?_⟩
    dsimp only at h
    split at h
    · simp at h
    · split at h <;> simp_all

/-- What a merged example shows is exactly the scalars that are clear, inside values
that are clear. A field that the security review flags is never among them, nor is
anything inside it, whatever the policy. -/
theorem no_raw_sensitive_merge (policy : Policy) (captured : Captured) (value : Shown)
    (h : (decideExample policy captured).outcome = .merged value) :
    shownScalars [] value = clearOnes (scalars [] [] captured.mark captured.body) := by
  have shows := filter_shows [] [] rfl captured.mark captured.body
  rw [(merged_is_filtered policy captured value h).2] at shows
  simpa using shows

/-- With `skip`, an example is shown only when the review flags nothing in it, not
even inside a value that is left out. -/
theorem skip_shows_no_sensitive_example (captured : Captured) (value : Shown)
    (h : (decideExample .skip captured).outcome = .merged value) :
    holdsSensitive captured.mark captured.body = false ∧
      ∀ s ∈ scalars [] [] captured.mark captured.body, ∀ m ∈ s.2.1, m.category = none := by
  have none_held : holdsSensitive captured.mark captured.body = false := by
    unfold decideExample at h
    split at h
    · simp at h
    · dsimp only at h
      split at h
      · simp at h
      · rename_i none_held
        simpa using none_held
  exact ⟨none_held, scalars_unflagged [] [] (by simp) _ _ none_held⟩

/-- The example and the report have no name that the contract does not have: the key
of a map or of an unknown field is in neither. -/
theorem names_come_from_the_contract (policy : Policy) (captured : Captured) :
    (∀ value, (decideExample policy captured).outcome = .merged value →
      ∀ n ∈ shownNames value, n ∈ namesIn captured.mark captured.body) ∧
    ∀ e ∈ (decideExample policy captured).hidden, ∀ n ∈ e.1,
      n ∈ namesIn captured.mark captured.body := by
  refine ⟨fun value h => filter_names _ _ value (merged_is_filtered policy captured value h).2,
    fun e he n hn => ?_⟩
  unfold decideExample at he
  split at he
  · simp at he
  · simpa using hidden_names [] _ _ e he n hn

/-- A merged example has a placeholder with the right category at each sensitive entry
of the report, and nowhere else. -/
theorem placeholders_match_report (policy : Policy) (captured : Captured) (value : Shown)
    (h : (decideExample policy captured).outcome = .merged value) :
    placeholders [] value = redactions (decideExample policy captured).hidden := by
  have merged := merged_is_filtered policy captured value h
  have shows := filter_placeholders [] captured.mark captured.body
  rw [merged.2] at shows
  simpa [decideExample, merged.1] using shows

/-- Nothing is left out of a merged example silently: each scalar is shown, or it is
in the report or inside something that is. For an undocumented one, that is the object
or array it was in. -/
theorem every_loss_is_reported (policy : Policy) (captured : Captured) (value : Shown)
    (h : (decideExample policy captured).outcome = .merged value) :
    ∀ s ∈ scalars [] [] captured.mark captured.body,
      (s.1, s.2.2) ∈ shownScalars [] value ∨
        Reported (decideExample policy captured).hidden s.1 := by
  intro s hs
  rw [no_raw_sensitive_merge policy captured value h]
  have fits := (merged_is_filtered policy captured value h).1
  have report : (decideExample policy captured).hidden = hidden [] captured.mark captured.body := by
    simp [decideExample, fits]
  rw [report]
  refine (hidden_reports [] [] rfl captured.mark captured.body s hs).imp (fun clear => ?_) id
  exact List.mem_map.mpr ⟨s, List.mem_filter.mpr ⟨hs, clear⟩, rfl⟩

/-- Captured examples change no grade, and their own provenance is never one: not
`static`, and no other grade either. -/
theorem captured_example_never_static (sidecar : Sidecar) (policy : Policy)
    (captured : List Captured) :
    (withExamples sidecar policy captured).elements = sidecar.elements ∧
      ∀ e ∈ (withExamples sidecar policy captured).examples,
        ∀ grade, e.provenance ≠ .graded grade := by
  refine ⟨rfl, fun e _ grade => ?_⟩
  simp [Example.provenance]

/-- Every captured body gets a decision, in order, with its own origin. -/
theorem decision_for_every_capture (policy : Policy) (captured : List Captured) :
    (captured.map (decideExample policy)).map Decision.origin = captured.map Captured.origin := by
  simp only [List.map_map]
  refine List.map_congr_left fun c _ => ?_
  simp only [Function.comp, decideExample]
  split <;> rfl

/-- The examples are the merged bodies, all of them and in order, each with the run,
step, time and response of its body. What the sidecar had before does not matter, so
assembling again with the same bodies, marks and policy keeps every example. -/
theorem merge_preserves_provenance (sidecar : Sidecar) (policy : Policy)
    (captured : List Captured) :
    (withExamples sidecar policy captured).examples =
      captured.filterMap (fun c =>
        match (decideExample policy c).outcome with
        | .merged value => some ⟨c.origin, value⟩
        | .skipped _ => none) ∧
    withExamples (withExamples sidecar policy captured) policy captured =
      withExamples sidecar policy captured := by
  refine ⟨?_, rfl⟩
  simp only [withExamples, List.filterMap_map]
  congr 1
  funext c
  have origin : (decideExample policy c).origin = c.origin := by
    simp only [decideExample]
    split <;> rfl
  simp only [Function.comp, Decision.example?, origin]

end Nasca.Evidence
