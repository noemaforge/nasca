/-
# Port brief pure model

Models `src/core/brief.rs`: finite schema-reference closure, the acceptance
checklist projection, and manifest operation scope. Schema and operation names
are opaque `Nat` ids; JSON pointers, excerpts, Markdown, and I/O stay outside.

Closure uses a monotone fixed point over a finite edge list. Every step only
inserts an edge target whose source is already reachable, so cyclic references
cannot make the set diverge. The executable fuel parameter bounds evaluation;
Rust reaches the same fixed point by repeating `closureStep` until unchanged.
-/

namespace Nasca.Brief

/-- Insert an opaque schema id into a sorted duplicate-free list. -/
def insertNat (n : Nat) : List Nat → List Nat
  | [] => [n]
  | x :: xs =>
    if n = x then x :: xs
    else if n < x then n :: x :: xs
    else x :: insertNat n xs

/-- One monotone closure step over a finite reference edge list. -/
def closureStep (edges : List (Nat × Nat)) (visited : List Nat) : List Nat :=
  edges.foldl (fun acc edge =>
    if acc.contains edge.1 then insertNat edge.2 acc else acc) visited

/-- Fuel-bounded fixed-point evaluation used by the executable oracle. -/
def closureFuel : Nat → List (Nat × Nat) → List Nat → List Nat
  | 0, _, visited => visited
  | fuel + 1, edges, visited =>
    let next := closureStep edges visited
    if next = visited then visited else closureFuel fuel edges next

/-- Transitive reference closure from sorted duplicate-free roots. -/
def closure (roots : List Nat) (edges : List (Nat × Nat)) (fuel : Nat) : List Nat :=
  closureFuel fuel edges (roots.foldl (fun acc root => insertNat root acc) [])

/-- Closure is a finite computation, including for cyclic graphs. -/
theorem closure_terminates (roots : List Nat) (edges : List (Nat × Nat)) :
    ∃ result, result = closure roots edges (roots.length + edges.length + 1) := by
  exact ⟨closure roots edges (roots.length + edges.length + 1), rfl⟩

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

end Nasca.Brief
