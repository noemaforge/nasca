/-!
# ProbeReplay: checking a probe plan against a port, and comparing two runs

Models `src/core/probe_replay.rs` (issue #142). Methods, literal path segments,
parameter names (tagged with their location) and observations are opaque
`Nat`s. Reading plans, contracts and workspaces stays in Rust.
-/

namespace Nasca.ProbeReplay

/-! ## Does the contract cover the plan? -/

/-- A path segment, of a step or of a contract path. -/
inductive Segment where
  /-- A saved variable in a step, a path parameter in a contract. -/
  | hole
  | literal (text : Nat)
  deriving DecidableEq, Repr

structure Operation where
  method : Nat
  path : List Segment
  /-- Names of query, header and API-key parameters. -/
  params : List Nat
  /-- Exact response statuses. -/
  statuses : List Nat
  /-- Response status classes: 4 is `4XX`. -/
  classes : List Nat
  /-- Whether there is a `default` response. -/
  hasDefault : Bool
  hasBody : Bool
  deriving DecidableEq, Repr

structure Step where
  method : Nat
  path : List Segment
  params : List Nat
  statuses : List Nat
  hasBody : Bool
  deriving DecidableEq, Repr

inductive Problem where
  | noOperation
  | undeclaredParam (name : Nat)
  | undeclaredStatus (status : Nat)
  | undeclaredBody
  deriving DecidableEq, Repr

/-- A step segment fits a contract segment: equal, or a concrete value for a
path parameter. A variable never fits a literal. -/
def segmentFits : Segment → Segment → Bool
  | .hole, .hole => true
  | .literal _, .hole => true
  | .literal a, .literal b => a == b
  | .hole, .literal _ => false

def pathFits : List Segment → List Segment → Bool
  | [], [] => true
  | s :: step, c :: contract => segmentFits s c && pathFits step contract
  | _, _ => false

/-- The operation a step calls. An identical path wins over a parameter. -/
def selectOperation (operations : List Operation) (step : Step) : Option Operation :=
  (operations.find? fun op => op.method == step.method && op.path == step.path) <|>
    operations.find? fun op => op.method == step.method && pathFits step.path op.path

def statusDeclared (op : Operation) (status : Nat) : Bool :=
  op.statuses.contains status || op.classes.contains (status / 100) || op.hasDefault

def stepProblems (operations : List Operation) (step : Step) : List Problem :=
  match selectOperation operations step with
  | none => [.noOperation]
  | some op =>
    (step.params.filter (!op.params.contains ·)).map .undeclaredParam ++
      (step.statuses.filter (!statusDeclared op ·)).map .undeclaredStatus ++
      if step.hasBody && !op.hasBody then [.undeclaredBody] else []

/-- Every problem of a plan, with the index of its step. -/
def planProblemsFrom (operations : List Operation) : Nat → List Step → List (Nat × Problem)
  | _, [] => []
  | index, step :: steps =>
    (stepProblems operations step).map (index, ·) ++ planProblemsFrom operations (index + 1) steps

def planProblems (operations : List Operation) (steps : List Step) : List (Nat × Problem) :=
  planProblemsFrom operations 0 steps

theorem selectOperation_spec {operations : List Operation} {step : Step} {op : Operation}
    (h : selectOperation operations step = some op) :
    op ∈ operations ∧ op.method = step.method ∧
      (op.path = step.path ∨ pathFits step.path op.path = true) := by
  unfold selectOperation at h
  cases hexact : operations.find? fun op => op.method == step.method && op.path == step.path with
  | some found =>
    simp only [hexact, Option.orElse_eq_orElse, Option.orElse_some, Option.some.injEq] at h
    subst h
    have := List.find?_some hexact
    simp only [Bool.and_eq_true, beq_iff_eq] at this
    exact ⟨List.mem_of_find?_eq_some hexact, this.1, .inl this.2⟩
  | none =>
    simp only [hexact, Option.orElse_eq_orElse, Option.orElse_none] at h
    have := List.find?_some h
    simp only [Bool.and_eq_true, beq_iff_eq] at this
    exact ⟨List.mem_of_find?_eq_some h, this.1, .inr this.2⟩

/-- An operation with exactly the step's path is preferred to one that only
fits through a parameter: `/nodes/search` is not `/nodes/{id}`. -/
theorem identical_path_wins {operations : List Operation} {step : Step} {op chosen : Operation}
    (hmem : op ∈ operations) (hmethod : op.method = step.method) (hpath : op.path = step.path)
    (h : selectOperation operations step = some chosen) : chosen.path = step.path := by
  unfold selectOperation at h
  cases hexact : operations.find? fun op => op.method == step.method && op.path == step.path with
  | some found =>
    simp only [hexact, Option.orElse_eq_orElse, Option.orElse_some, Option.some.injEq] at h
    subst h
    have := List.find?_some hexact
    simp only [Bool.and_eq_true, beq_iff_eq] at this
    exact this.2
  | none =>
    simp only [List.find?_eq_none, Bool.and_eq_true, beq_iff_eq, not_and] at hexact
    exact absurd hpath (hexact op hmem hmethod)

/-- A step without problems is covered: its operation exists and declares
every parameter, status and body the step uses. -/
theorem stepProblems_eq_nil_iff (operations : List Operation) (step : Step) :
    stepProblems operations step = [] ↔
      ∃ op, selectOperation operations step = some op ∧
        (∀ name ∈ step.params, name ∈ op.params) ∧
        (∀ status ∈ step.statuses, statusDeclared op status = true) ∧
        (step.hasBody = true → op.hasBody = true) := by
  unfold stepProblems
  cases selectOperation operations step with
  | none => simp
  | some op =>
    cases step.hasBody <;> cases op.hasBody <;>
      simp [List.filter_eq_nil_iff]

theorem planProblemsFrom_mem {operations : List Operation} {steps : List Step} {start : Nat}
    {index : Nat} {problem : Problem} :
    (index, problem) ∈ planProblemsFrom operations start steps ↔
      ∃ offset step, index = start + offset ∧ steps[offset]? = some step ∧
        problem ∈ stepProblems operations step := by
  induction steps generalizing start with
  | nil => simp [planProblemsFrom]
  | cons head tail ih =>
    simp only [planProblemsFrom, List.mem_append, List.mem_map, Prod.mk.injEq, ih]
    constructor
    · rintro (⟨p, hp, rfl, rfl⟩ | ⟨offset, step, rfl, hstep, hp⟩)
      · exact ⟨0, head, rfl, rfl, hp⟩
      · exact ⟨offset + 1, step, by omega, by simpa using hstep, hp⟩
    · rintro ⟨offset, step, rfl, hstep, hp⟩
      cases offset with
      | zero =>
        simp only [List.getElem?_cons_zero, Option.some.injEq] at hstep
        subst hstep
        exact .inl ⟨problem, hp, rfl, rfl⟩
      | succ offset =>
        exact .inr ⟨offset, step, by omega, by simpa using hstep, hp⟩

/-- Every reported problem names a step of the plan that has it. -/
theorem problem_names_its_step {operations : List Operation} {steps : List Step} {index : Nat}
    {problem : Problem} :
    (index, problem) ∈ planProblems operations steps ↔
      ∃ step, steps[index]? = some step ∧ problem ∈ stepProblems operations step := by
  simp [planProblems, planProblemsFrom_mem]

/-- A plan is accepted exactly when every step is. -/
theorem planProblems_eq_nil_iff (operations : List Operation) (steps : List Step) :
    planProblems operations steps = [] ↔ ∀ step ∈ steps, stepProblems operations step = [] := by
  constructor
  · intro h step hstep
    obtain ⟨index, hindex⟩ := List.mem_iff_getElem?.mp hstep
    cases hproblems : stepProblems operations step with
    | nil => rfl
    | cons problem rest =>
      have : (index, problem) ∈ planProblems operations steps :=
        problem_names_its_step.mpr ⟨step, hindex, by simp [hproblems]⟩
      simp [h] at this
  · intro h
    apply List.eq_nil_iff_forall_not_mem.mpr
    rintro ⟨index, problem⟩ hmem
    obtain ⟨step, hstep, hproblem⟩ := problem_names_its_step.mp hmem
    simp [h step (List.mem_of_getElem? hstep)] at hproblem

/-! ## What did the two runs observe? -/

inductive Agreement where
  | agreement
  | mismatch
  | originalOnly
  | portOnly
  deriving DecidableEq, Repr

/-- One run: pairs of an element and something observed there. -/
abbrev Run := List (Nat × Nat)

def observed (run : Run) (key : Nat) : List Nat :=
  (run.filter (·.1 == key)).map (·.2)

def sameMembers (a b : List Nat) : Bool :=
  a.all b.contains && b.all a.contains

/-- Compare what two runs observed at one element. -/
def classify (original port : List Nat) : Option Agreement :=
  match original.isEmpty, port.isEmpty with
  | true, true => none
  | false, true => some .originalOnly
  | true, false => some .portOnly
  | false, false => some (if sameMembers original port then .agreement else .mismatch)

/-- Every element either run observed, compared. -/
def compare (original port : Run) : List (Nat × Agreement) :=
  ((original ++ port).map (·.1)).eraseDups.filterMap fun key =>
    (classify (observed original key) (observed port key)).map (key, ·)

theorem mem_observed {run : Run} {key value : Nat} :
    value ∈ observed run key ↔ (key, value) ∈ run := by
  simp [observed]

theorem sameMembers_iff (a b : List Nat) : sameMembers a b = true ↔ ∀ x, x ∈ a ↔ x ∈ b := by
  simp only [sameMembers, Bool.and_eq_true, List.all_eq_true, List.contains_eq_mem,
    decide_eq_true_eq]
  exact ⟨fun h x => ⟨h.1 x, h.2 x⟩, fun h => ⟨fun x => (h x).mp, fun x => (h x).mpr⟩⟩

/-- Agreement means that both runs observed the element, and observed the same. -/
theorem classify_agreement_iff (original port : List Nat) :
    classify original port = some .agreement ↔
      original ≠ [] ∧ port ≠ [] ∧ ∀ x, x ∈ original ↔ x ∈ port := by
  rw [← sameMembers_iff]
  cases original <;> cases port <;> simp [classify]

/-- An element that only one run observed is never an agreement or a mismatch. -/
theorem classify_one_side (seen : List Nat) (h : seen ≠ []) :
    classify seen [] = some .originalOnly ∧ classify [] seen = some .portOnly := by
  cases seen <;> simp_all [classify]

def swap : Agreement → Agreement
  | .originalOnly => .portOnly
  | .portOnly => .originalOnly
  | other => other

/-- Neither side is privileged. -/
theorem classify_swap (original port : List Nat) :
    classify port original = (classify original port).map swap := by
  have h : sameMembers port original = sameMembers original port := by
    simp only [sameMembers, Bool.and_comm]
  cases original <;> cases port <;> simp [classify, swap]
  rw [h]; split <;> rfl

/-- A reported row is the classification of what the runs observed there. -/
theorem mem_compare {original port : Run} {key : Nat} {result : Agreement} :
    (key, result) ∈ compare original port ↔
      classify (observed original key) (observed port key) = some result := by
  simp only [compare, List.mem_filterMap, List.mem_eraseDups, List.mem_map, List.mem_append,
    Option.map_eq_some_iff, Prod.mk.injEq]
  constructor
  · rintro ⟨_, _, _, h, rfl, rfl⟩
    exact h
  · intro h
    refine ⟨key, ?_, result, h, rfl, rfl⟩
    cases ho : observed original key with
    | cons value rest =>
      exact ⟨(key, value), .inl (mem_observed.mp (by simp [ho])), rfl⟩
    | nil =>
      cases hp : observed port key with
      | cons value rest =>
        exact ⟨(key, value), .inr (mem_observed.mp (by simp [hp])), rfl⟩
      | nil => simp [ho, hp, classify] at h

/-- Nothing observed is left out of the report. -/
theorem observation_is_reported {original port : Run} {key value : Nat}
    (h : (key, value) ∈ original ∨ (key, value) ∈ port) :
    ∃ result, (key, result) ∈ compare original port := by
  simp only [mem_compare]
  cases ho : observed original key with
  | cons _ _ => cases hp : observed port key <;> simp [classify]
  | nil =>
    cases hp : observed port key with
    | cons _ _ => simp [classify]
    | nil =>
      rcases h with h | h
      · simp [← mem_observed, ho] at h
      · simp [← mem_observed, hp] at h

end Nasca.ProbeReplay
