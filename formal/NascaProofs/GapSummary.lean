/-!
# GapSummary: what a contract still leaves open, and where

Models `src/core/gap_summary.rs` (issues #158 and #163). `nasca assemble` and
`nasca verify` print a short summary of the completeness rows that
`nasca report` lists in full. A summary must not look better than the rows it
stands for. The rows name their element with the pointer that `assemble` emits.

Capabilities and pointer tokens are opaque `Nat`s. Rust orders capabilities by
name. Classifying an element (`src/completeness.rs`) and splitting a pointer into
tokens stay outside the model: a base only matches whole tokens, so `/paths/GET ~1a`
is no base of `/paths/GET ~1ab`.
-/

namespace Nasca.GapSummary

inductive Status where
  | known
  | absent
  | unknown
  | notApplicable
  deriving DecidableEq, Repr

structure Row where
  capability : Nat
  status : Status
  deriving DecidableEq, Repr

structure Tally where
  known : Nat
  unknown : Nat
  deriving DecidableEq, Repr

structure Gap where
  capability : Nat
  unknown : Nat
  deriving DecidableEq, Repr

structure Summary where
  /-- What the source can show. -/
  documented : Tally
  /-- What only a probe of the running service can show. -/
  probed : Tally
  /-- The capabilities with unknown elements, most unknowns first. -/
  gaps : List Gap
  deriving DecidableEq, Repr

def count (status : Status) (rows : List Row) : Nat :=
  rows.countP (·.status == status)

def tally (rows : List Row) : Tally :=
  { known := count .known rows, unknown := count .unknown rows }

/-- The number of unknown rows of one capability. -/
def unknowns (rows : List Row) (capability : Nat) : Nat :=
  rows.countP fun row => row.status == .unknown && row.capability == capability

/-- Most unknowns first, and then by capability. -/
def before (a b : Gap) : Bool :=
  b.unknown < a.unknown || (a.unknown == b.unknown && a.capability ≤ b.capability)

def insert (gap : Gap) : List Gap → List Gap
  | [] => [gap]
  | head :: rest => if before gap head then gap :: head :: rest else head :: insert gap rest

def sort : List Gap → List Gap
  | [] => []
  | gap :: rest => insert gap (sort rest)

/-- Each capability once, at its last row. -/
def capabilities : List Row → List Nat
  | [] => []
  | row :: rest =>
    if (capabilities rest).contains row.capability then capabilities rest
    else row.capability :: capabilities rest

def gaps (rows : List Row) : List Gap :=
  let open' := rows.filter (·.status == .unknown)
  sort ((capabilities open').map fun capability => ⟨capability, unknowns rows capability⟩)

def summarize (probe : Nat) (rows : List Row) : Summary :=
  let contract := rows.filter (·.capability != probe)
  { documented := tally contract
    probed := tally (rows.filter (·.capability == probe))
    gaps := gaps contract }

/-! ## Pointers -/

/-- `pointer` below `new` where it was below `old`, and any other unchanged (Rust
returns `None` for those, and its callers keep the pointer). -/
def rebase (old new pointer : List Nat) : List Nat :=
  if old.isPrefixOf pointer then new ++ pointer.drop old.length else pointer

/-! ## Lemmas -/

theorem mem_insert {gap other : Gap} {list : List Gap} :
    other ∈ insert gap list ↔ other = gap ∨ other ∈ list := by
  induction list with
  | nil => simp [insert]
  | cons head rest ih =>
    unfold insert
    split
    · simp
    · simp [ih]; constructor
      · rintro (h | h | h) <;> simp [h]
      · rintro (h | h | h) <;> simp [h]

theorem mem_sort {gap : Gap} {list : List Gap} : gap ∈ sort list ↔ gap ∈ list := by
  induction list with
  | nil => simp [sort]
  | cons head rest ih => simp [sort, mem_insert, ih]

theorem mem_capabilities {capability : Nat} {rows : List Row} :
    capability ∈ capabilities rows ↔ ∃ row ∈ rows, row.capability = capability := by
  induction rows with
  | nil => simp [capabilities]
  | cons row rest ih =>
    unfold capabilities
    split
    · rename_i h
      have h : row.capability ∈ capabilities rest := by simpa using h
      constructor
      · intro found
        obtain ⟨other, member, same⟩ := ih.mp found
        exact ⟨other, by simp [member], same⟩
      · rintro ⟨other, member, same⟩
        rcases List.mem_cons.mp member with rfl | member
        · exact same ▸ h
        · exact ih.mpr ⟨other, member, same⟩
    · simp only [List.mem_cons, ih]
      constructor
      · rintro (same | ⟨other, member, same⟩)
        · exact ⟨row, by simp, same.symm⟩
        · exact ⟨other, by simp [member], same⟩
      · rintro ⟨other, rfl | member, same⟩
        · exact .inl same.symm
        · exact .inr ⟨other, member, same⟩

theorem capabilities_nodup (rows : List Row) : (capabilities rows).Nodup := by
  induction rows with
  | nil => simp [capabilities]
  | cons row rest ih =>
    unfold capabilities
    split
    · exact ih
    · rename_i h
      exact List.nodup_cons.mpr ⟨by simpa using h, ih⟩

theorem unknowns_pos_iff {rows : List Row} {capability : Nat} :
    0 < unknowns rows capability ↔
      ∃ row ∈ rows, row.status = .unknown ∧ row.capability = capability := by
  simp [unknowns, List.countP_pos_iff]

/-! ## The summary hides nothing -/

/-- The gaps are exactly the capabilities with an unknown row, each with the
number of them. -/
theorem mem_gaps_iff {rows : List Row} {gap : Gap} :
    gap ∈ gaps rows ↔ gap.unknown = unknowns rows gap.capability ∧ 0 < gap.unknown := by
  unfold gaps
  simp only [mem_sort, List.mem_map, mem_capabilities, List.mem_filter]
  constructor
  · rintro ⟨capability, ⟨row, ⟨member, status⟩, same⟩, rfl⟩
    exact ⟨rfl, unknowns_pos_iff.mpr ⟨row, member, by simpa using status, same⟩⟩
  · rintro ⟨number, positive⟩
    rw [number] at positive
    obtain ⟨row, member, status, same⟩ := unknowns_pos_iff.mp positive
    exact ⟨gap.capability, ⟨row, ⟨member, by simp [status]⟩, same⟩, by rw [← number]⟩

/-- A capability other than probing is listed exactly when one of its elements is
unknown. -/
theorem summary_gap_iff {probe : Nat} {rows : List Row} {capability : Nat} :
    (∃ gap ∈ (summarize probe rows).gaps, gap.capability = capability) ↔
      capability ≠ probe ∧ ∃ row ∈ rows, row.status = .unknown ∧ row.capability = capability := by
  simp only [summarize]
  constructor
  · rintro ⟨gap, member, rfl⟩
    obtain ⟨number, positive⟩ := mem_gaps_iff.mp member
    rw [number] at positive
    obtain ⟨row, member, status, same⟩ := unknowns_pos_iff.mp positive
    obtain ⟨member, other⟩ := List.mem_filter.mp member
    exact ⟨by rw [← same]; simpa using other, row, member, status, same⟩
  · rintro ⟨other, row, member, status, same⟩
    refine ⟨⟨capability, unknowns (rows.filter (·.capability != probe)) capability⟩,
      mem_gaps_iff.mpr ⟨rfl, ?_⟩, rfl⟩
    exact unknowns_pos_iff.mpr
      ⟨row, List.mem_filter.mpr ⟨member, by simpa [same] using other⟩, status, same⟩

theorem count_split (probe : Nat) (status : Status) (rows : List Row) :
    count status (rows.filter (·.capability != probe)) +
      count status (rows.filter (·.capability == probe)) = count status rows := by
  induction rows with
  | nil => simp [count]
  | cons row rest ih =>
    simp only [count] at ih ⊢
    by_cases h : row.capability = probe <;>
      by_cases s : row.status = status <;>
      simp [h, s] <;> omega

/-- The two parts of the summary add up to the totals of the report. -/
theorem parts_add_up (probe : Nat) (rows : List Row) :
    (summarize probe rows).documented.known + (summarize probe rows).probed.known =
        (tally rows).known ∧
      (summarize probe rows).documented.unknown + (summarize probe rows).probed.unknown =
        (tally rows).unknown :=
  ⟨count_split probe .known rows, count_split probe .unknown rows⟩

def total (gaps : List Gap) : Nat := (gaps.map (·.unknown)).sum

theorem total_insert (gap : Gap) (list : List Gap) :
    total (insert gap list) = gap.unknown + total list := by
  induction list with
  | nil => simp [insert, total]
  | cons head rest ih =>
    unfold insert
    split
    · simp [total]
    · simp only [total, List.map_cons, List.sum_cons] at ih ⊢
      omega

theorem total_sort (list : List Gap) : total (sort list) = total list := by
  induction list with
  | nil => simp [sort]
  | cons gap rest ih => rw [sort, total_insert, ih]; simp [total]

theorem unknowns_elsewhere {row : Row} {rest : List Row} {list : List Nat}
    (h : row.status = .unknown → row.capability ∉ list) :
    list.map (unknowns (row :: rest)) = list.map (unknowns rest) := by
  refine List.map_congr_left fun capability member => ?_
  have other : ¬(row.status = .unknown ∧ row.capability = capability) := by
    rintro ⟨status, rfl⟩
    exact h status member
  simp [unknowns, other]

theorem sum_unknowns {rows : List Row} {list : List Nat} (once : list.Nodup)
    (all : ∀ row ∈ rows, row.status = .unknown → row.capability ∈ list) :
    (list.map (unknowns rows)).sum = count .unknown rows := by
  induction rows with
  | nil =>
    have zero : ∀ list : List Nat, (list.map (unknowns [])).sum = 0 := by
      intro list
      induction list with
      | nil => rfl
      | cons _ _ ih => simpa [unknowns] using ih
    simpa [count] using zero list
  | cons row rest ih =>
    have ih := ih fun other member => all other (by simp [member])
    by_cases status : row.status = .unknown
    · obtain ⟨front, back, rfl⟩ := List.append_of_mem (all row (by simp) status)
      obtain ⟨_, tail, apart⟩ := List.nodup_append.mp once
      have notFront : row.capability ∉ front := fun member => apart _ member _ (by simp) rfl
      have notBack : row.capability ∉ back := (List.nodup_cons.mp tail).1
      have own : unknowns (row :: rest) row.capability = unknowns rest row.capability + 1 := by
        simp [unknowns, status]
      simp only [List.map_append, List.map_cons, List.sum_append, List.sum_cons] at ih ⊢
      rw [unknowns_elsewhere fun _ => notFront, unknowns_elsewhere fun _ => notBack, own]
      simp only [count, List.countP_cons, status] at ih ⊢
      simp; omega
    · rw [unknowns_elsewhere fun h => absurd h status, ih]
      simp [count, status]

/-- The numbers next to the gaps add up to the number of unknowns. -/
theorem gaps_add_up (probe : Nat) (rows : List Row) :
    total (summarize probe rows).gaps = (summarize probe rows).documented.unknown := by
  simp only [summarize, gaps, tally, total_sort]
  rw [total, List.map_map]
  refine sum_unknowns (capabilities_nodup _) fun row member status => ?_
  exact mem_capabilities.mpr ⟨row, by simp [List.mem_filter.mp member, status], rfl⟩

/-- No gap is listed exactly when nothing but probing is unknown. -/
theorem no_gaps_iff {probe : Nat} {rows : List Row} :
    (summarize probe rows).gaps = [] ↔ (summarize probe rows).documented.unknown = 0 := by
  have empty : ∀ list : List Row, gaps list = [] ↔ count .unknown list = 0 := by
    intro list
    rw [List.eq_nil_iff_forall_not_mem, count, List.countP_eq_zero]
    constructor
    · intro none row member status
      refine none ⟨row.capability, unknowns list row.capability⟩ (mem_gaps_iff.mpr ⟨rfl, ?_⟩)
      exact unknowns_pos_iff.mpr ⟨row, member, by simpa using status, rfl⟩
    · intro none gap member
      obtain ⟨number, positive⟩ := mem_gaps_iff.mp member
      rw [number] at positive
      obtain ⟨row, member, status, _⟩ := unknowns_pos_iff.mp positive
      exact none row member (by simp [status])
  exact empty _

/-- What is absent or cannot apply never changes the summary. -/
theorem settled_rows_do_not_count (probe : Nat) (rows : List Row) (row : Row)
    (settled : row.status = .absent ∨ row.status = .notApplicable) :
    summarize probe (row :: rows) = summarize probe rows := by
  obtain ⟨capability, status⟩ := row
  by_cases h : capability = probe <;> rcases settled with s | s <;> simp at s <;> subst s <;>
    simp [summarize, tally, count, gaps, unknowns, h]

/-- A new unknown element always shows: the number of unknowns goes up. -/
theorem unknown_row_counts (probe : Nat) (rows : List Row) (capability : Nat)
    (other : capability ≠ probe) :
    (summarize probe (⟨capability, .unknown⟩ :: rows)).documented.unknown =
      (summarize probe rows).documented.unknown + 1 := by
  simp [summarize, tally, count, other]

/-! ## Order -/

theorem before_total (a b : Gap) : before a b = true ∨ before b a = true := by
  simp only [before, Bool.or_eq_true, decide_eq_true_eq, Bool.and_eq_true, beq_iff_eq]
  omega

theorem before_trans {a b c : Gap} (ab : before a b = true) (bc : before b c = true) :
    before a c = true := by
  simp only [before, Bool.or_eq_true, decide_eq_true_eq, Bool.and_eq_true, beq_iff_eq] at *
  omega

theorem insert_sorted {gap : Gap} {list : List Gap}
    (sorted : list.Pairwise (before · · = true)) :
    (insert gap list).Pairwise (before · · = true) := by
  induction list with
  | nil => simp [insert]
  | cons head rest ih =>
    obtain ⟨first, later⟩ := List.pairwise_cons.mp sorted
    unfold insert
    split
    · rename_i h
      refine List.pairwise_cons.mpr ⟨?_, sorted⟩
      intro other member
      rcases List.mem_cons.mp member with rfl | member
      · exact h
      · exact before_trans h (first other member)
    · rename_i h
      refine List.pairwise_cons.mpr ⟨?_, ih later⟩
      intro other member
      rcases mem_insert.mp member with rfl | member
      · exact (before_total head other).resolve_right h
      · exact first other member

/-- The capability with the most unknowns comes first. -/
theorem gaps_sorted (rows : List Row) : (gaps rows).Pairwise (before · · = true) := by
  have sorted : ∀ list, (sort list).Pairwise (before · · = true) := by
    intro list
    induction list with
    | nil => simp [sort]
    | cons gap rest ih => exact insert_sorted ih
  exact sorted _

/-! ## Pointers -/

theorem rebase_below (old new suffix : List Nat) :
    rebase old new (old ++ suffix) = new ++ suffix := by
  have h : old.isPrefixOf (old ++ suffix) = true := by simp
  simp [rebase, h]

theorem rebase_elsewhere {old new pointer : List Nat} (h : ¬ old <+: pointer) :
    rebase old new pointer = pointer := by
  have h : old.isPrefixOf pointer = false := by
    rw [Bool.eq_false_iff]; simpa using h
  simp [rebase, h]

/-- Two elements of one operation stay two elements. -/
theorem rebase_injective {old new a b : List Nat} (ha : old <+: a) (hb : old <+: b)
    (same : rebase old new a = rebase old new b) : a = b := by
  obtain ⟨s, rfl⟩ := ha
  obtain ⟨t, rfl⟩ := hb
  rw [rebase_below, rebase_below] at same
  rw [List.append_cancel_left same]

/-- The stored spelling can be found again. -/
theorem rebase_back (old new suffix : List Nat) :
    rebase new old (rebase old new (old ++ suffix)) = old ++ suffix := by
  rw [rebase_below, rebase_below]

end Nasca.GapSummary
