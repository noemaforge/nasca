/-
# Port brief pure model

Models the pure decisions behind `src/core/brief.rs` and the cycle-marker
decision used by `src/brief.rs`: finite schema-reference closure, the
acceptance checklist projection, manifest operation scope, and cycle-closing
backedge detection. Schema and operation names are opaque `Nat` ids; JSON
pointers, excerpts, Markdown, and I/O stay outside.

Closure uses a monotone fixed point over a finite edge list. Every step only
inserts an edge target whose source is already reachable, so cyclic references
cannot make the set diverge. The executable fuel parameter bounds evaluation;
`closure_fixed` proves a fuel of at least `edges.length` reaches a fixed point,
`closure_membership` characterizes the result exactly as the reachability
relation, and `closesCycle`/`isBackedge` model cycle detection.
-/

namespace Nasca.Brief

/-- Insert an opaque schema id into a sorted duplicate-free list. Existing
members are left in place. -/
def insertNat (n : Nat) : List Nat → List Nat
  | [] => [n]
  | x :: xs =>
    if n = x then x :: xs
    else if n ∈ xs then x :: xs
    else if n < x then n :: x :: xs
    else x :: insertNat n xs

/-- Membership after `insertNat`. -/
theorem mem_insertNat (n x : Nat) (xs : List Nat) :
    x ∈ insertNat n xs ↔ x = n ∨ x ∈ xs := by
  induction xs with
  | nil => simp [insertNat]
  | cons y ys ih =>
    unfold insertNat
    by_cases hny : n = y
    · simp [hny]
    · by_cases hmem : n ∈ ys
      · have hsub : n ∈ y :: ys := List.mem_cons_of_mem y hmem
        simp only [hny, hmem, ite_false, ite_true]
        constructor
        · intro hx; exact Or.inr hx
        · intro hx
          rcases hx with rfl | hx
          · exact hsub
          · exact hx
      · by_cases hlt : n < y
        · simp only [hny, hmem, hlt, ite_false, ite_true]
          constructor
          · intro hx
            rcases List.mem_cons.mp hx with hxn | hxrest
            · exact Or.inl hxn
            · exact Or.inr hxrest
          · intro hx
            rcases hx with rfl | hxrest
            · exact List.mem_cons_self
            · exact List.mem_cons_of_mem n hxrest
        · simp only [hny, hmem, hlt, ite_false, List.mem_cons, ih]
          constructor
          · intro hx
            rcases hx with hy | hxn | hys
            · exact Or.inr (Or.inl hy)
            · exact Or.inl hxn
            · exact Or.inr (Or.inr hys)
          · intro hx
            rcases hx with rfl | hx
            · exact Or.inr (Or.inl rfl)
            · rcases hx with hy | hys
              · exact Or.inl hy
              · exact Or.inr (Or.inr hys)

/-- Inserting an existing member is a no-op. -/
theorem insertNat_of_mem (n : Nat) (xs : List Nat) (h : n ∈ xs) :
    insertNat n xs = xs := by
  induction xs with
  | nil => cases h
  | cons y ys ih =>
    unfold insertNat
    by_cases hny : n = y
    · simp [hny]
    · have hmem : n ∈ ys := by
        rcases List.mem_cons.mp h with hny' | hmem
        · exact absurd hny' hny
        · exact hmem
      simp [hny, hmem]

/-- One edge step: if the source is already visited, insert its target. -/
def stepEdge (acc : List Nat) (edge : Nat × Nat) : List Nat :=
  if edge.1 ∈ acc then insertNat edge.2 acc else acc

/-- One monotone closure step over a finite reference edge list. -/
def closureStep (edges : List (Nat × Nat)) (visited : List Nat) : List Nat :=
  edges.foldl stepEdge visited

/-- Fuel-bounded fixed-point evaluation used by the executable oracle. -/
def closureFuel : Nat → List (Nat × Nat) → List Nat → List Nat
  | 0, _, visited => visited
  | fuel + 1, edges, visited =>
    let next := closureStep edges visited
    if next = visited then visited else closureFuel fuel edges next

/-- Transitive reference closure from sorted duplicate-free roots. -/
def closure (roots : List Nat) (edges : List (Nat × Nat)) (fuel : Nat) : List Nat :=
  closureFuel fuel edges (roots.foldl (fun acc root => insertNat root acc) [])

/-- One edge step never removes a visited member. -/
theorem mem_stepEdge_of_mem (acc : List Nat) (e : Nat × Nat) {x : Nat}
    (h : x ∈ acc) : x ∈ stepEdge acc e := by
  unfold stepEdge
  split
  · exact (mem_insertNat e.2 x acc).mpr (Or.inr h)
  · exact h

/-- Folding edge steps never removes a visited member. -/
theorem mem_foldl_stepEdge (edges : List (Nat × Nat)) (acc : List Nat) {x : Nat}
    (h : x ∈ acc) : x ∈ edges.foldl stepEdge acc := by
  induction edges generalizing acc with
  | nil => exact h
  | cons e es ih =>
    rw [List.foldl_cons]
    exact ih (stepEdge acc e) (mem_stepEdge_of_mem acc e h)

/-- Closure steps are monotone in the visited set. -/
theorem closureStep_monotone (edges : List (Nat × Nat)) (visited : List Nat) {x : Nat}
    (h : x ∈ visited) : x ∈ closureStep edges visited :=
  mem_foldl_stepEdge edges visited h

/-- Any edge whose source is visited contributes its target to the step. -/
theorem mem_foldl_stepEdge_of_edge (edges : List (Nat × Nat)) (acc : List Nat)
    (a b : Nat) (ha : a ∈ acc) (he : (a, b) ∈ edges) :
    b ∈ edges.foldl stepEdge acc := by
  induction edges generalizing acc with
  | nil => cases he
  | cons e es ih =>
    rw [List.foldl_cons]
    rcases List.mem_cons.mp he with rfl | htail
    · have hb : b ∈ stepEdge acc (a, b) := by
        unfold stepEdge
        simp [ha]
        exact (mem_insertNat b b acc).mpr (Or.inl rfl)
      exact mem_foldl_stepEdge es (stepEdge acc (a, b)) hb
    · have ha' : a ∈ stepEdge acc e := mem_stepEdge_of_mem acc e ha
      exact ih (stepEdge acc e) ha' htail

/-- Closure steps are closed under their own edges. -/
theorem closureStep_closed (edges : List (Nat × Nat)) (visited : List Nat)
    (a b : Nat) (ha : a ∈ visited) (he : (a, b) ∈ edges) :
    b ∈ closureStep edges visited :=
  mem_foldl_stepEdge_of_edge edges visited a b ha he

/-- If every edge target is already visited, one step changes nothing. -/
theorem foldl_stepEdge_eq_of_targets (edges : List (Nat × Nat)) (acc : List Nat)
    (h : ∀ e ∈ edges, e.2 ∈ acc) :
    edges.foldl stepEdge acc = acc := by
  induction edges generalizing acc with
  | nil => rfl
  | cons e es ih =>
    rw [List.foldl_cons]
    have he : e.2 ∈ acc := h e (by simp)
    have hstep : stepEdge acc e = acc := by
      unfold stepEdge
      split
      · exact insertNat_of_mem e.2 acc he
      · rfl
    rw [hstep]
    apply ih
    intro e' he'
    exact h e' (List.mem_cons_of_mem e he')

theorem closureStep_eq_self_of_targets (edges : List (Nat × Nat)) (visited : List Nat)
    (h : ∀ e ∈ edges, e.2 ∈ visited) :
    closureStep edges visited = visited := by
  unfold closureStep
  exact foldl_stepEdge_eq_of_targets edges visited h

/-- A non-fixed closure step either leaves the set alone or adds an edge
target that was not visited. -/
theorem closureStep_eq_or_new (edges : List (Nat × Nat)) (visited : List Nat) :
    closureStep edges visited = visited ∨
      ∃ e ∈ edges, e.2 ∈ closureStep edges visited ∧ e.2 ∉ visited := by
  induction edges generalizing visited with
  | nil => exact Or.inl rfl
  | cons e es ih =>
    by_cases htarget : e.2 ∈ visited
    · have hstep : stepEdge visited e = visited := by
        unfold stepEdge
        by_cases hsrc : e.1 ∈ visited
        · simp [hsrc, insertNat_of_mem e.2 visited htarget]
        · simp [hsrc]
      unfold closureStep at *
      rw [List.foldl_cons, hstep]
      rcases ih visited with hfix | ⟨e', he', hmem, hnot⟩
      · exact Or.inl hfix
      · exact Or.inr ⟨e', List.mem_cons_of_mem e he', hmem, hnot⟩
    · by_cases hsource : e.1 ∈ visited
      · have hmem : e.2 ∈ stepEdge visited e := by
          unfold stepEdge
          simp [hsource]
          exact (mem_insertNat e.2 e.2 visited).mpr (Or.inl rfl)
        have hmemfinal : e.2 ∈ es.foldl stepEdge (stepEdge visited e) :=
          mem_foldl_stepEdge es (stepEdge visited e) hmem
        refine Or.inr ⟨e, by simp, ?_, htarget⟩
        unfold closureStep
        rw [List.foldl_cons]
        exact hmemfinal
      · have hstep : stepEdge visited e = visited := by
          unfold stepEdge
          simp [hsource]
        unfold closureStep at *
        rw [List.foldl_cons, hstep]
        rcases ih visited with hfix | ⟨e', he', hmem, hnot⟩
        · exact Or.inl hfix
        · exact Or.inr ⟨e', List.mem_cons_of_mem e he', hmem, hnot⟩

/-- Number of edges whose target is still outside `visited`. -/
def pending (edges : List (Nat × Nat)) (visited : List Nat) : Nat :=
  (edges.filter (fun e => !decide (e.2 ∈ visited))).length

/-- Filter length is monotone under pointwise implication of predicates. -/
theorem filter_length_le_of_imp {α : Type} (l : List α) (p q : α → Bool)
    (himp : ∀ x, q x = true → p x = true) :
    (l.filter q).length ≤ (l.filter p).length := by
  induction l with
  | nil => simp
  | cons x xs ih =>
    by_cases hq : q x = true
    · have hp : p x = true := himp x hq
      simp only [List.filter, hq, hp, List.length_cons]
      omega
    · by_cases hp : p x = true
      · simp only [List.filter, hq, hp, List.length_cons]
        omega
      · simp only [List.filter, hq, hp]
        exact ih

/-- Filter length strictly shrinks when an element satisfies the old filter
but not the new one, under implication of predicates. -/
theorem filter_length_lt_of_imp {α : Type} (l : List α) (p q : α → Bool)
    (himp : ∀ x, q x = true → p x = true)
    (hex : ∃ x ∈ l, p x = true ∧ q x = false) :
    (l.filter q).length < (l.filter p).length := by
  revert hex
  induction l with
  | nil =>
    intro hex
    rcases hex with ⟨x, hx, _⟩
    cases hx
  | cons head tail ih =>
    intro hex
    rcases hex with ⟨x, hx, hp, hq⟩
    by_cases hqhead : q head = true
    · have hphead : p head = true := himp head hqhead
      have hxtail : x ∈ tail := by
        rcases List.mem_cons.mp hx with hxe | hx'
        · subst hxe
          simp [hq] at hqhead
        · exact hx'
      simp only [List.filter, hqhead, hphead, List.length_cons]
      have := ih ⟨x, hxtail, hp, hq⟩
      omega
    · by_cases hphead : p head = true
      · simp only [List.filter, hqhead, hphead, List.length_cons]
        have hle := filter_length_le_of_imp tail p q himp
        omega
      · have hxtail : x ∈ tail := by
          rcases List.mem_cons.mp hx with hxe | hx'
          · subst hxe
            simp [hp] at hphead
          · exact hx'
        simp only [List.filter, hqhead, hphead]
        exact ih ⟨x, hxtail, hp, hq⟩

/-- A non-fixed closure step strictly decreases the pending-edge measure. -/
theorem pending_closureStep_lt (edges : List (Nat × Nat)) (visited : List Nat)
    (hne : closureStep edges visited ≠ visited) :
    pending edges (closureStep edges visited) < pending edges visited := by
  rcases closureStep_eq_or_new edges visited with hfix | ⟨e, he, hmem, hnot⟩
  · exact absurd hfix hne
  · unfold pending
    apply filter_length_lt_of_imp
    · intro x hq
      by_cases hxin : x.2 ∈ visited
      · have hnext : x.2 ∈ closureStep edges visited :=
          closureStep_monotone edges visited hxin
        simp [hnext] at hq
      · simp [hxin]
    · refine ⟨e, he, ?_, ?_⟩
      · simp [hnot]
      · simp [hmem]

/-- Sufficient fuel reaches a fixed point. -/
theorem closureFuel_fixed_aux (edges : List (Nat × Nat)) :
    ∀ (fuel : Nat) (visited : List Nat),
      pending edges visited ≤ fuel →
      closureStep edges (closureFuel fuel edges visited) =
        closureFuel fuel edges visited := by
  intro fuel
  induction fuel with
  | zero =>
    intro visited h
    have hp : pending edges visited = 0 := Nat.eq_zero_of_le_zero h
    have hall : ∀ e ∈ edges, e.2 ∈ visited := by
      intro e he
      by_cases hnot : e.2 ∈ visited
      · exact hnot
      · have hmem : e ∈ edges.filter (fun e => !decide (e.2 ∈ visited)) := by
          rw [List.mem_filter]
          refine ⟨he, ?_⟩
          simp [hnot]
        have hpos := List.length_pos_of_mem hmem
        unfold pending at hp
        omega
    have hstep := closureStep_eq_self_of_targets edges visited hall
    simp [closureFuel, hstep]
  | succ n ih =>
    intro visited h
    unfold closureFuel
    by_cases hfix : closureStep edges visited = visited
    · simp [hfix]
    · have hdec := pending_closureStep_lt edges visited hfix
      have hle : pending edges (closureStep edges visited) ≤ n := by omega
      have hrec := ih (closureStep edges visited) hle
      simp [hfix]
      exact hrec

/-- Reachability relation: a root, or an edge away from a reachable node. -/
inductive Reachable (edges : List (Nat × Nat)) (roots : List Nat) : Nat → Prop
  | root {n : Nat} : n ∈ roots → Reachable edges roots n
  | step {a b : Nat} : Reachable edges roots a → (a, b) ∈ edges → Reachable edges roots b

theorem reachable_trans {edges : List (Nat × Nat)} {roots : List Nat} {a b : Nat}
    (h : Reachable edges [a] b) (h0 : Reachable edges roots a) :
    Reachable edges roots b := by
  induction h with
  | root hr =>
    rcases List.mem_cons.mp hr with rfl | hnil
    · exact h0
    · cases hnil
  | step _ he ih => exact Reachable.step ih he

/-- Folding `insertNat` preserves the initial accumulator. -/
theorem mem_foldl_insertNat (roots : List Nat) (acc : List Nat) {x : Nat}
    (h : x ∈ acc) :
    x ∈ roots.foldl (fun acc root => insertNat root acc) acc := by
  induction roots generalizing acc with
  | nil => exact h
  | cons r rs ih =>
    rw [List.foldl_cons]
    exact ih (insertNat r acc) ((mem_insertNat r x acc).mpr (Or.inr h))

/-- Folding `insertNat` contains every root. -/
theorem mem_foldl_insertNat_of_mem (roots : List Nat) (acc : List Nat) {x : Nat}
    (h : x ∈ roots) :
    x ∈ roots.foldl (fun acc root => insertNat root acc) acc := by
  induction roots generalizing acc with
  | nil => cases h
  | cons r rs ih =>
    rw [List.foldl_cons]
    rcases List.mem_cons.mp h with hxr | htail
    · subst x
      have h1 : r ∈ insertNat r acc := (mem_insertNat r r acc).mpr (Or.inl rfl)
      exact mem_foldl_insertNat rs (insertNat r acc) h1
    · exact ih (insertNat r acc) htail

/-- Folding `insertNat` only adds members from the roots, relative to any
ambient set containing both the roots and the initial accumulator. -/
theorem foldl_insertNat_mem_of_mem (roots : List Nat) (acc : List Nat) (s : List Nat)
    (hroots : ∀ y, y ∈ roots → y ∈ s) (hacc : ∀ y, y ∈ acc → y ∈ s) :
    ∀ x, x ∈ roots.foldl (fun acc root => insertNat root acc) acc → x ∈ s := by
  induction roots generalizing acc with
  | nil => exact hacc
  | cons r rs ih =>
    rw [List.foldl_cons]
    apply ih (insertNat r acc)
    · intro y hy
      exact hroots y (List.mem_cons_of_mem r hy)
    · intro y hy
      rcases (mem_insertNat r y acc).mp hy with hyr | hyacc
      · rw [hyr]
        exact hroots r (by simp)
      · exact hacc y hyacc

/-- Closure fuel is monotone in its starting set. -/
theorem closureFuel_monotone (fuel : Nat) (edges : List (Nat × Nat))
    (visited : List Nat) {x : Nat} (h : x ∈ visited) :
    x ∈ closureFuel fuel edges visited := by
  induction fuel generalizing visited with
  | zero => exact h
  | succ n ih =>
    unfold closureFuel
    by_cases hfix : closureStep edges visited = visited
    · simp [hfix]
      exact h
    · simp [hfix]
      exact ih (closureStep edges visited) (closureStep_monotone edges visited h)

/-- Folding edge steps preserves reachability from an initial set. -/
theorem foldl_stepEdge_reachable (todo : List (Nat × Nat)) (allEdges : List (Nat × Nat))
    (hsub : ∀ e ∈ todo, e ∈ allEdges) (acc : List Nat) (roots : List Nat)
    (hacc : ∀ x, x ∈ acc → Reachable allEdges roots x) :
    ∀ x, x ∈ todo.foldl stepEdge acc → Reachable allEdges roots x := by
  induction todo generalizing acc with
  | nil => exact hacc
  | cons e es ih =>
    rw [List.foldl_cons]
    apply ih (fun e' he' => hsub e' (List.mem_cons_of_mem e he')) (stepEdge acc e)
    intro x hx
    unfold stepEdge at hx
    split at hx
    · rename_i hsrc
      rcases (mem_insertNat e.2 x acc).mp hx with hxeq | hxacc
      · subst hxeq
        have hroot : Reachable allEdges [e.1] e.1 := Reachable.root (by simp)
        have he' : (e.1, e.2) ∈ allEdges := hsub e (by simp)
        have hstep : Reachable allEdges [e.1] e.2 := Reachable.step hroot he'
        exact reachable_trans hstep (hacc e.1 hsrc)
      · exact hacc x hxacc
    · exact hacc x hx

/-- Closure fuel preserves reachability from a set of roots. -/
theorem closureFuel_reachable (fuel : Nat) (edges : List (Nat × Nat))
    (roots : List Nat) (visited : List Nat)
    (hvis : ∀ x, x ∈ visited → Reachable edges roots x) :
    ∀ x, x ∈ closureFuel fuel edges visited → Reachable edges roots x := by
  induction fuel generalizing visited with
  | zero => intro x hx; exact hvis x hx
  | succ n ih =>
    intro x hx
    by_cases hfix : closureStep edges visited = visited
    · simp [closureFuel, hfix] at hx
      exact hvis x hx
    · simp only [closureFuel, hfix, ite_false] at hx
      apply ih (closureStep edges visited) ?_ x hx
      intro y hy
      unfold closureStep at hy
      exact foldl_stepEdge_reachable edges edges (fun e he => he) visited roots hvis y hy

/-- Soundness: closure members are reachable from the roots. -/
theorem closure_sound (roots : List Nat) (edges : List (Nat × Nat)) (fuel : Nat)
    {x : Nat} (h : x ∈ closure roots edges fuel) :
    Reachable edges roots x := by
  unfold closure at h
  have hinit : ∀ y, y ∈ roots.foldl (fun acc root => insertNat root acc) [] →
      Reachable edges roots y := by
    intro y hy
    exact Reachable.root (foldl_insertNat_mem_of_mem roots [] roots
      (fun y hy => hy) (fun z hz => by cases hz) y hy)
  exact closureFuel_reachable fuel edges roots
    (roots.foldl (fun acc root => insertNat root acc) []) hinit x h

/-- Sufficient fuel reaches a fixed point. -/
theorem closure_fixed (roots : List Nat) (edges : List (Nat × Nat)) (fuel : Nat)
    (hfuel : edges.length ≤ fuel) :
    closureStep edges (closure roots edges fuel) = closure roots edges fuel := by
  unfold closure
  apply closureFuel_fixed_aux
  unfold pending
  exact Nat.le_trans (List.length_filter_le _ _) hfuel

/-- A fixed-point closure is closed under its edges. -/
theorem closure_closed (roots : List Nat) (edges : List (Nat × Nat)) (fuel : Nat)
    (hfuel : edges.length ≤ fuel) {a b : Nat}
    (ha : a ∈ closure roots edges fuel) (he : (a, b) ∈ edges) :
    b ∈ closure roots edges fuel := by
  have hfix := closure_fixed roots edges fuel hfuel
  rw [← hfix]
  exact closureStep_closed edges (closure roots edges fuel) a b ha he

/-- Completeness: every reachable node is in the closure at sufficient fuel. -/
theorem reachable_mem_closure (roots : List Nat) (edges : List (Nat × Nat)) (fuel : Nat)
    (hfuel : edges.length ≤ fuel) {x : Nat} (h : Reachable edges roots x) :
    x ∈ closure roots edges fuel := by
  induction h with
  | root hr =>
    unfold closure
    apply closureFuel_monotone
    exact mem_foldl_insertNat_of_mem roots [] hr
  | step _ he ih => exact closure_closed roots edges fuel hfuel ih he

/-- Membership characterization: the closure is exactly the reachable set at
sufficient fuel. -/
theorem closure_membership (roots : List Nat) (edges : List (Nat × Nat)) (fuel : Nat)
    (hfuel : edges.length ≤ fuel) (x : Nat) :
    x ∈ closure roots edges fuel ↔ Reachable edges roots x :=
  ⟨closure_sound roots edges fuel, fun h => reachable_mem_closure roots edges fuel hfuel h⟩

/-- Adding `source -> target` closes a cycle when `source` is reachable from
`target`. -/
def closesCycle (edges : List (Nat × Nat)) (source target : Nat) : Bool :=
  (closure [target] edges (edges.length + 1)).contains source

theorem closesCycle_eq_true_iff (edges : List (Nat × Nat)) (source target : Nat) :
    closesCycle edges source target = true ↔ Reachable edges [target] source := by
  unfold closesCycle
  rw [List.contains_iff_mem]
  exact closure_membership [target] edges (edges.length + 1) (Nat.le_succ _) source

/-- Whether `(source, target)` is an edge that closes a cycle. -/
def isBackedge (edges : List (Nat × Nat)) (source target : Nat) : Bool :=
  decide ((source, target) ∈ edges) && closesCycle edges source target

theorem isBackedge_sound (edges : List (Nat × Nat)) (source target : Nat)
    (h : isBackedge edges source target = true) :
    (source, target) ∈ edges ∧ Reachable edges [target] source := by
  unfold isBackedge at h
  simp only [Bool.and_eq_true, decide_eq_true_eq] at h
  exact ⟨h.1, (closesCycle_eq_true_iff edges source target).mp h.2⟩

/-- The acceptance checklist is the fingerprint per-operation view itself. -/
def checklist (fingerprintView : Nat) : Nat := fingerprintView

/-- A brief cannot state a criterion absent from the fingerprint view. -/
theorem checklist_equals_fingerprint_view (fingerprintView : Nat) :
    checklist fingerprintView = fingerprintView := by
  rfl

/-- Membership in the manifest's complete operation scope. -/
def manifestContains (scope : List Nat) (operation : Nat) : Bool :=
  scope.contains operation

/-- Operations selected by a manifest are exactly its declared members. -/
def manifestScope (scope available : List Nat) : List Nat :=
  available.filter (fun operation => manifestContains scope operation)

/-- Scoped comparison never admits an operation absent from the manifest. -/
theorem manifest_scope_sound (scope available : List Nat) (operation : Nat)
    (h : operation ∈ manifestScope scope available) :
    manifestContains scope operation = true := by
  exact (List.mem_filter.mp h).2

/-- Scoped comparison retains every available operation the manifest declares. -/
theorem manifest_scope_complete (scope available : List Nat) (operation : Nat)
    (havailable : operation ∈ available)
    (hscope : manifestContains scope operation = true) :
    operation ∈ manifestScope scope available := by
  exact List.mem_filter.mpr ⟨havailable, hscope⟩

/-- Exact membership characterization of the manifest scope. -/
theorem manifest_scope_membership (scope available : List Nat) (operation : Nat) :
    operation ∈ manifestScope scope available ↔
      operation ∈ available ∧ manifestContains scope operation = true :=
  List.mem_filter

end Nasca.Brief
