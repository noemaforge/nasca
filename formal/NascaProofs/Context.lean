/-
# Context: what a budgeted contract view may leave out

Models `src/core/context.rs` (issue #147). The agent view of a contract is a
list of lines. The heading of every operation is always printed. Every other
line is optional and has a fixed priority: operation details, then schemas with
their fields, then attention flags. The view shows the longest prefix that fits
the budget, together with a marker for whatever it leaves out.

A line is its cost in characters and the contract element it cites. The text,
the order of the schemas (closest to an operation first) and the marker texts
are made in Rust (`src/context.rs`); here a marker is only its cost.
-/
import NascaProofs.Bundle

namespace Nasca.Context

/-- One printed line. -/
structure Line where
  cost : Nat
  /-- The contract element whose evidence the line shows. -/
  pointer : Option Nat
  deriving DecidableEq, Repr

/-- An operation with its details, or a schema with its fields. -/
structure Block where
  head : Line
  lines : List Line
  deriving DecidableEq, Repr

/-- What a truncation marker counts. -/
inductive Group where
  | details (operation : Nat)
  | schemas
  | fields (schema : Nat)
  | flags
  deriving DecidableEq, Repr

/-- An optional line and the marker that counts it when it is hidden. -/
structure Item where
  group : Group
  line : Line
  deriving DecidableEq, Repr

structure Contract where
  /-- Cost of the title and the section headings. -/
  base : Nat
  operations : List Block
  schemas : List Block
  flags : List Line
  deriving DecidableEq, Repr

/-! ## Priority -/

/-- The `rank`-th detail of every operation that has one. -/
def detailRound (rank : Nat) : Nat → List Block → List Item
  | _, [] => []
  | index, block :: rest =>
    (block.lines[rank]?.map (Item.mk (.details index))).toList ++
      detailRound rank (index + 1) rest

def longest (blocks : List Block) : Nat :=
  blocks.foldr (fun block most => max block.lines.length most) 0

/-- Every operation's first detail, then every second one, and so on. -/
def detailItems (operations : List Block) : List Item :=
  (List.range (longest operations)).flatMap fun rank => detailRound rank 0 operations

/-- Each schema's heading followed by its fields. -/
def schemaItems : Nat → List Block → List Item
  | _, [] => []
  | index, block :: rest =>
    ⟨.schemas, block.head⟩ :: (block.lines.map (Item.mk (.fields index)) ++
      schemaItems (index + 1) rest)

/-- Every optional line, most important first. -/
def items (contract : Contract) : List Item :=
  detailItems contract.operations ++
    (schemaItems 0 contract.schemas ++ contract.flags.map (Item.mk .flags))

/-! ## The view that shows the first `count` optional lines -/

def inGroup (group : Group) (list : List Item) : Nat :=
  list.countP (·.group == group)

def shown (contract : Contract) (count : Nat) (group : Group) : Nat :=
  inGroup group ((items contract).take count)

def hidden (contract : Contract) (count : Nat) (group : Group) : Nat :=
  inGroup group ((items contract).drop count)

/-- Whether the block of a group is printed. A schema's fields have no marker
when the schema itself is hidden: the schema marker counts it. -/
def opened (contract : Contract) (count : Nat) : Group → Bool
  | .fields schema => decide (schema < shown contract count .schemas)
  | _ => true

def groups (contract : Contract) : List Group :=
  (List.range contract.operations.length).map .details ++
    (.schemas :: ((List.range contract.schemas.length).map .fields ++ [.flags]))

/-- The truncation markers, with the number each one states. -/
def markers (contract : Contract) (count : Nat) : List (Group × Nat) :=
  (groups contract).filterMap fun group =>
    if opened contract count group && decide (0 < hidden contract count group) then
      some (group, hidden contract count group)
    else none

def total (costs : List Nat) : Nat := costs.foldr (· + ·) 0

/-- Lines of the view that come from the contract. -/
def visible (contract : Contract) (count : Nat) : List Line :=
  contract.operations.map (·.head) ++ ((items contract).take count).map (·.line)

/-- Characters in the view. -/
def cost (markerCost : Group → Nat → Nat) (contract : Contract) (count : Nat) : Nat :=
  contract.base + total ((visible contract count).map (·.cost)) +
    total ((markers contract count).map fun marker => markerCost marker.1 marker.2)

/-! ## The decision -/

/-- The largest number up to `limit` that fits. -/
def largest (fits : Nat → Bool) : Nat → Option Nat
  | 0 => if fits 0 then some 0 else none
  | limit + 1 => if fits (limit + 1) then some (limit + 1) else largest fits limit

/-- How many optional lines to show; `none` when even the headings do not fit. -/
def plan (markerCost : Group → Nat → Nat) (budget : Nat) (contract : Contract) : Option Nat :=
  largest (fun count => decide (cost markerCost contract count ≤ budget)) (items contract).length

/-- The citations a view prints, looked up in the evidence sidecar. -/
def citations (contract : Contract) (entries : List Bundle.Entry) (count : Nat) :
    List (Nat × Nat) :=
  (visible contract count).filterMap fun line =>
    line.pointer.bind fun pointer =>
      (Bundle.lookup entries pointer).bind fun entry =>
        entry.citation.map fun citation => (pointer, citation)

/-! ## Budget -/

theorem largest_spec (fits : Nat → Bool) (limit count : Nat)
    (h : largest fits limit = some count) :
    fits count = true ∧ count ≤ limit ∧
      ∀ other, count < other → other ≤ limit → fits other = false := by
  induction limit with
  | zero =>
    unfold largest at h
    split at h
    · rename_i hfits
      cases h
      exact ⟨hfits, Nat.le_refl _, fun other h1 h2 => by omega⟩
    · cases h
  | succ limit ih =>
    unfold largest at h
    split at h
    · rename_i hfits
      cases h
      exact ⟨hfits, Nat.le_refl _, fun other h1 h2 => by omega⟩
    · rename_i hfits
      obtain ⟨h1, h2, h3⟩ := ih h
      refine ⟨h1, by omega, fun other h4 h5 => ?_⟩
      by_cases heq : other = limit + 1
      · subst heq; simpa using hfits
      · exact h3 other h4 (by omega)

theorem largest_none (fits : Nat → Bool) (limit : Nat) :
    largest fits limit = none ↔ ∀ count, count ≤ limit → fits count = false := by
  induction limit with
  | zero =>
    unfold largest
    constructor
    · intro h count hc
      have : count = 0 := by omega
      subst this
      split at h
      · cases h
      · simp_all
    · intro h
      simp [h 0 (Nat.le_refl _)]
  | succ limit ih =>
    unfold largest
    constructor
    · intro h count hc
      split at h
      · cases h
      · rename_i hfits
        by_cases heq : count = limit + 1
        · subst heq; simpa using hfits
        · exact ih.mp h count (by omega)
    · intro h
      simp only [h (limit + 1) (Nat.le_refl _)]
      exact ih.mpr fun count hc => h count (by omega)

/-- The view never exceeds the budget, markers included. -/
theorem plan_within_budget (markerCost : Group → Nat → Nat) (budget : Nat)
    (contract : Contract) (count : Nat) (h : plan markerCost budget contract = some count) :
    cost markerCost contract count ≤ budget := by
  simpa using (largest_spec _ _ _ h).1

/-- Nothing is left out that would have fitted: every longer view is over
budget. -/
theorem plan_is_maximal (markerCost : Group → Nat → Nat) (budget : Nat)
    (contract : Contract) (count other : Nat)
    (h : plan markerCost budget contract = some count)
    (hlt : count < other) (hle : other ≤ (items contract).length) :
    budget < cost markerCost contract other := by
  simpa using (largest_spec _ _ _ h).2.2 other hlt hle

/-- The view is refused only when no view fits. -/
theorem plan_none_iff (markerCost : Group → Nat → Nat) (budget : Nat) (contract : Contract) :
    plan markerCost budget contract = none ↔
      ∀ count, count ≤ (items contract).length → budget < cost markerCost contract count := by
  unfold plan
  rw [largest_none]
  simp

/-- A larger budget never shows less. -/
theorem larger_budget_shows_no_less (markerCost : Group → Nat → Nat) (small large : Nat)
    (contract : Contract) (count : Nat) (hle : small ≤ large)
    (h : plan markerCost small contract = some count) :
    ∃ more, plan markerCost large contract = some more ∧ count ≤ more := by
  have hcost := plan_within_budget _ _ _ _ h
  have hcount := (largest_spec _ _ _ h).2.1
  cases hlarge : plan markerCost large contract with
  | none =>
    have := (plan_none_iff _ _ _).mp hlarge count hcount
    omega
  | some more =>
    refine ⟨more, rfl, ?_⟩
    apply Classical.byContradiction
    intro hlt
    have := plan_is_maximal _ _ _ _ count hlarge (by omega) hcount
    omega

/-! ## Markers -/

theorem shown_add_hidden (contract : Contract) (count : Nat) (group : Group) :
    shown contract count group + hidden contract count group =
      inGroup group (items contract) := by
  unfold shown hidden inGroup
  rw [← List.countP_append, List.take_append_drop]

/-- A marker states exactly how many lines of its group are missing. -/
theorem truncation_markers_accurate (contract : Contract) (count : Nat) (group : Group)
    (number : Nat) (h : (group, number) ∈ markers contract count) :
    0 < number ∧ shown contract count group + number = inGroup group (items contract) := by
  unfold markers at h
  simp only [List.mem_filterMap] at h
  obtain ⟨candidate, _, h⟩ := h
  split at h
  · rename_i hcond
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨rfl, rfl⟩ := h
    simp only [Bool.and_eq_true, decide_eq_true_eq] at hcond
    exact ⟨hcond.2, shown_add_hidden _ _ _⟩
  · cases h

theorem inGroup_append (group : Group) (first second : List Item) :
    inGroup group (first ++ second) = inGroup group first + inGroup group second := by
  simp [inGroup, List.countP_append]

theorem inGroup_eq_zero (group : Group) (list : List Item)
    (h : ∀ item ∈ list, item.group ≠ group) : inGroup group list = 0 := by
  unfold inGroup
  rw [List.countP_eq_zero]
  intro item hitem
  simpa using h item hitem

theorem inGroup_map_mk (group : Group) (lines : List Line) :
    inGroup group (lines.map (Item.mk group)) = lines.length := by
  induction lines with
  | nil => rfl
  | cons line rest ih => simp_all [inGroup]

theorem detailRound_group (rank : Nat) (blocks : List Block) (index : Nat) :
    ∀ item ∈ detailRound rank index blocks,
      ∃ operation, item.group = .details operation ∧ index ≤ operation ∧
        operation < index + blocks.length := by
  induction blocks generalizing index with
  | nil => intro item h; simp [detailRound] at h
  | cons block rest ih =>
    intro item h
    simp only [detailRound, List.mem_append, Option.mem_toList, Option.map_eq_some_iff] at h
    rcases h with ⟨line, _, rfl⟩ | h
    · exact ⟨index, rfl, Nat.le_refl _, by simp⟩
    · obtain ⟨operation, h1, h2, h3⟩ := ih (index + 1) item h
      exact ⟨operation, h1, by omega, by simp only [List.length_cons]; omega⟩

theorem schemaItems_group (blocks : List Block) (index : Nat) :
    ∀ item ∈ schemaItems index blocks,
      item.group = .schemas ∨ ∃ schema, item.group = .fields schema ∧ index ≤ schema ∧
        schema < index + blocks.length := by
  induction blocks generalizing index with
  | nil => intro item h; simp [schemaItems] at h
  | cons block rest ih =>
    intro item h
    simp only [schemaItems, List.mem_cons, List.mem_append, List.mem_map] at h
    rcases h with rfl | ⟨line, _, rfl⟩ | h
    · exact .inl rfl
    · exact .inr ⟨index, rfl, Nat.le_refl _, by simp⟩
    · rcases ih (index + 1) item h with h | ⟨schema, h1, h2, h3⟩
      · exact .inl h
      · exact .inr ⟨schema, h1, by omega, by simp only [List.length_cons]; omega⟩

theorem detailItems_group (operations : List Block) :
    ∀ item ∈ detailItems operations,
      ∃ operation, item.group = .details operation ∧ operation < operations.length := by
  intro item h
  simp only [detailItems, List.mem_flatMap] at h
  obtain ⟨rank, _, h⟩ := h
  obtain ⟨operation, h1, _, h3⟩ := detailRound_group rank operations 0 item h
  exact ⟨operation, h1, by omega⟩

/-- Every optional line belongs to a group that can have a marker. -/
theorem item_group_mem (contract : Contract) (item : Item) (h : item ∈ items contract) :
    item.group ∈ groups contract := by
  unfold items at h
  unfold groups
  simp only [List.mem_append, List.mem_map] at h
  simp only [List.mem_append, List.mem_cons, List.mem_map, List.mem_range]
  rcases h with h | h | ⟨line, _, rfl⟩
  · obtain ⟨operation, h1, h2⟩ := detailItems_group _ _ h
    exact .inl ⟨operation, h2, h1.symm⟩
  · rcases schemaItems_group _ _ _ h with h | ⟨schema, h1, _, h3⟩
    · exact .inr (.inl h)
    · exact .inr (.inr (.inl ⟨schema, by omega, h1.symm⟩))
  · exact .inr (.inr (.inr (.inl rfl)))

theorem schemaItems_heads (blocks : List Block) (index : Nat) :
    inGroup .schemas (schemaItems index blocks) = blocks.length := by
  induction blocks generalizing index with
  | nil => rfl
  | cons block rest ih =>
    have hfields : inGroup .schemas (block.lines.map (Item.mk (.fields index))) = 0 :=
      inGroup_eq_zero _ _ (by simp)
    have := ih (index + 1)
    simp only [schemaItems, List.length_cons]
    rw [show ∀ (item : Item) (list : List Item), item :: list = [item] ++ list from
      fun _ _ => rfl, inGroup_append, inGroup_append, hfields, this]
    simp [inGroup]
    omega

/-- Every schema is one line of the schema group. -/
theorem schemas_counted (contract : Contract) :
    inGroup .schemas (items contract) = contract.schemas.length := by
  unfold items
  rw [inGroup_append, inGroup_append, schemaItems_heads]
  rw [inGroup_eq_zero _ (detailItems _), inGroup_eq_zero _ (contract.flags.map _)]
  · omega
  · simp
  · intro item h
    obtain ⟨operation, h1, _⟩ := detailItems_group _ _ h
    simp [h1]

/-- Every flag is one line of the flag group. -/
theorem flags_counted (contract : Contract) :
    inGroup .flags (items contract) = contract.flags.length := by
  unfold items
  rw [inGroup_append, inGroup_append, inGroup_map_mk]
  rw [inGroup_eq_zero _ (detailItems _), inGroup_eq_zero _ (schemaItems 0 _)]
  · omega
  · intro item h
    rcases schemaItems_group _ _ _ h with h | ⟨schema, h, _⟩ <;> simp [h]
  · intro item h
    obtain ⟨operation, h1, _⟩ := detailItems_group _ _ h
    simp [h1]

theorem schemaItems_fields (blocks : List Block) (index offset : Nat) (block : Block)
    (h : blocks[offset]? = some block) :
    inGroup (.fields (index + offset)) (schemaItems index blocks) = block.lines.length := by
  induction blocks generalizing index offset with
  | nil => simp at h
  | cons first rest ih =>
    simp only [schemaItems]
    rw [show ∀ (item : Item) (list : List Item), item :: list = [item] ++ list from
      fun _ _ => rfl, inGroup_append, inGroup_append]
    have hhead : inGroup (.fields (index + offset)) [⟨.schemas, first.head⟩] = 0 :=
      inGroup_eq_zero _ _ (by simp)
    cases offset with
    | zero =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at h
      subst h
      have hrest : inGroup (.fields (index + 0)) (schemaItems (index + 1) rest) = 0 := by
        apply inGroup_eq_zero
        intro item hitem
        rcases schemaItems_group _ _ _ hitem with h | ⟨schema, h, hle, _⟩
        · simp [h]
        · simp only [h, ne_eq, Group.fields.injEq]; omega
      rw [hhead, hrest]
      simp only [Nat.add_zero, Nat.zero_add]
      exact inGroup_map_mk _ _
    | succ offset =>
      simp only [List.getElem?_cons_succ] at h
      have hown : inGroup (.fields (index + (offset + 1)))
          (first.lines.map (Item.mk (.fields index))) = 0 :=
        inGroup_eq_zero _ _ (by simp)
      have := ih (index + 1) offset h
      rw [show index + 1 + offset = index + (offset + 1) by omega] at this
      rw [hhead, hown, this]
      omega

/-- Every field is one line of its schema's group. -/
theorem fields_counted (contract : Contract) (schema : Nat) (block : Block)
    (h : contract.schemas[schema]? = some block) :
    inGroup (.fields schema) (items contract) = block.lines.length := by
  have hfields := schemaItems_fields contract.schemas 0 schema block h
  rw [Nat.zero_add] at hfields
  unfold items
  rw [inGroup_append, inGroup_append, hfields]
  rw [inGroup_eq_zero _ (detailItems _), inGroup_eq_zero _ (contract.flags.map _)]
  · omega
  · simp
  · intro item h
    obtain ⟨operation, h1, _⟩ := detailItems_group _ _ h
    simp [h1]

theorem detailRound_count (rank : Nat) (blocks : List Block) (index offset : Nat)
    (block : Block) (h : blocks[offset]? = some block) :
    inGroup (.details (index + offset)) (detailRound rank index blocks) =
      if rank < block.lines.length then 1 else 0 := by
  induction blocks generalizing index offset with
  | nil => simp at h
  | cons first rest ih =>
    simp only [detailRound]
    rw [inGroup_append]
    cases offset with
    | zero =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at h
      subst h
      have hrest : inGroup (.details (index + 0)) (detailRound rank (index + 1) rest) = 0 := by
        apply inGroup_eq_zero
        intro item hitem
        obtain ⟨operation, h, hle, _⟩ := detailRound_group _ _ _ _ hitem
        simp only [h, ne_eq, Group.details.injEq]; omega
      rw [hrest]
      by_cases hrank : rank < first.lines.length
      · simp [hrank, inGroup]
      · simp [hrank, inGroup]
    | succ offset =>
      simp only [List.getElem?_cons_succ] at h
      have hown : inGroup (.details (index + (offset + 1)))
          (first.lines[rank]?.map (Item.mk (.details index))).toList = 0 := by
        apply inGroup_eq_zero
        intro item hitem
        simp only [Option.mem_toList, Option.map_eq_some_iff] at hitem
        obtain ⟨line, _, rfl⟩ := hitem
        simp
      have := ih (index + 1) offset h
      rw [show index + 1 + offset = index + (offset + 1) by omega] at this
      rw [hown, this, Nat.zero_add]

theorem rounds_count (operations : List Block) (operation : Nat) (block : Block)
    (h : operations[operation]? = some block) (rounds : Nat) :
    inGroup (.details operation)
      ((List.range rounds).flatMap fun rank => detailRound rank 0 operations) =
      min rounds block.lines.length := by
  induction rounds with
  | zero => simp [inGroup]
  | succ rounds ih =>
    have hround := detailRound_count rounds operations 0 operation block h
    rw [Nat.zero_add] at hround
    rw [List.range_succ, List.flatMap_append, inGroup_append, ih]
    simp only [List.flatMap_cons, List.flatMap_nil, List.append_nil]
    rw [hround]
    split <;> omega

theorem length_le_longest (blocks : List Block) (block : Block) (h : block ∈ blocks) :
    block.lines.length ≤ longest blocks := by
  induction blocks with
  | nil => simp at h
  | cons first rest ih =>
    simp only [longest, List.foldr_cons]
    rcases List.mem_cons.mp h with rfl | h
    · omega
    · have := ih h
      simp only [longest] at this
      omega

/-- Every detail is one line of its operation's group. -/
theorem details_counted (contract : Contract) (operation : Nat) (block : Block)
    (h : contract.operations[operation]? = some block) :
    inGroup (.details operation) (items contract) = block.lines.length := by
  have hle := length_le_longest _ _ (List.mem_of_getElem? h)
  unfold items detailItems
  rw [inGroup_append, inGroup_append, rounds_count _ _ _ h]
  rw [inGroup_eq_zero _ (schemaItems 0 _), inGroup_eq_zero _ (contract.flags.map _)]
  · omega
  · simp
  · intro item h
    rcases schemaItems_group _ _ _ h with h | ⟨schema, h, _⟩ <;> simp [h]

theorem mem_markers (contract : Contract) (count : Nat) (group : Group)
    (hmem : group ∈ groups contract) (hopen : opened contract count group = true)
    (hpos : 0 < hidden contract count group) :
    (group, hidden contract count group) ∈ markers contract count := by
  unfold markers
  simp only [List.mem_filterMap]
  exact ⟨group, hmem, by simp [hopen, hpos]⟩

/-- Nothing is left out silently: a hidden line is counted by the marker of its
group, or it is a field of a schema that the schema marker counts. -/
theorem no_silent_omission (contract : Contract) (count : Nat) (item : Item)
    (h : item ∈ (items contract).drop count) :
    (item.group, hidden contract count item.group) ∈ markers contract count ∨
      ∃ schema, item.group = .fields schema ∧ shown contract count .schemas ≤ schema ∧
        (.schemas, hidden contract count .schemas) ∈ markers contract count := by
  have hmem := item_group_mem contract item (List.mem_of_mem_drop h)
  have hpos : 0 < hidden contract count item.group := by
    unfold hidden inGroup
    exact List.countP_pos_iff.mpr ⟨item, h, by simp⟩
  cases hopen : opened contract count item.group with
  | true => exact .inl (mem_markers _ _ _ hmem hopen hpos)
  | false =>
    right
    cases hgroup : item.group with
    | details operation => simp [hgroup, opened] at hopen
    | schemas => simp [hgroup, opened] at hopen
    | flags => simp [hgroup, opened] at hopen
    | fields schema =>
      simp only [hgroup, opened, decide_eq_false_iff_not, Nat.not_lt] at hopen
      refine ⟨schema, rfl, hopen, mem_markers _ _ _ ?_ rfl ?_⟩
      · simp [groups]
      · have hlt : schema < contract.schemas.length := by
          rw [hgroup] at hmem
          simpa [groups] using hmem
        have := shown_add_hidden contract count .schemas
        rw [schemas_counted] at this
        omega

/-- The view with every line has no marker, and costs what its lines cost. -/
theorem full_view_has_no_markers (contract : Contract) :
    markers contract (items contract).length = [] := by
  unfold markers
  rw [List.filterMap_eq_nil_iff]
  intro group _
  simp [hidden, inGroup]

/-- When everything fits, everything is shown. -/
theorem everything_shown_when_it_fits (markerCost : Group → Nat → Nat) (budget : Nat)
    (contract : Contract)
    (h : contract.base + total ((visible contract (items contract).length).map (·.cost)) ≤
      budget) :
    plan markerCost budget contract = some (items contract).length := by
  have hfits : cost markerCost contract (items contract).length ≤ budget := by
    unfold cost
    rw [full_view_has_no_markers]
    simpa [total] using h
  unfold plan
  cases hlen : (items contract).length with
  | zero => rw [hlen] at hfits; simp [largest, hfits]
  | succ limit => rw [hlen] at hfits; simp [largest, hfits]

/-! ## What is kept -/

/-- The heading of every operation is printed, whatever the budget. -/
theorem operations_always_shown (contract : Contract) (count : Nat) (block : Block)
    (h : block ∈ contract.operations) : block.head ∈ visible contract count := by
  unfold visible
  exact List.mem_append_left _ (List.mem_map_of_mem h)

theorem schemaItems_prefix (blocks : List Block) (index count schema : Nat)
    (h : 0 < inGroup (.fields schema) ((schemaItems index blocks).take count)) :
    schema < index + inGroup .schemas ((schemaItems index blocks).take count) := by
  induction blocks generalizing index count with
  | nil => simp [schemaItems, inGroup] at h
  | cons first rest ih =>
    cases count with
    | zero => simp [inGroup] at h
    | succ count =>
      simp only [schemaItems, List.take_succ_cons, List.take_append] at h ⊢
      rw [show ∀ (item : Item) (list : List Item), item :: list = [item] ++ list from
        fun _ _ => rfl, inGroup_append, inGroup_append] at h ⊢
      have hhead : inGroup .schemas [⟨.schemas, first.head⟩] = 1 := by simp [inGroup]
      have hnone : inGroup (.fields schema) [⟨.schemas, first.head⟩] = 0 := by simp [inGroup]
      rw [hnone] at h
      rw [hhead]
      by_cases hown : schema = index
      · omega
      · have hzero : inGroup (.fields schema)
            ((first.lines.map (Item.mk (.fields index))).take count) = 0 := by
          apply inGroup_eq_zero
          intro item hitem
          have := List.mem_of_mem_take hitem
          simp only [List.mem_map] at this
          obtain ⟨line, _, rfl⟩ := this
          simp only [ne_eq, Group.fields.injEq]
          omega
        rw [hzero] at h
        have := ih (index + 1) (count - (first.lines.map (Item.mk (.fields index))).length)
          (by omega)
        omega

/-- A field is shown only under its schema's heading. -/
theorem shown_fields_have_their_schema (contract : Contract) (count schema : Nat)
    (h : 0 < shown contract count (.fields schema)) :
    opened contract count (.fields schema) = true := by
  have hdetails : ∀ group, (∀ operation, group ≠ .details operation) → ∀ limit,
      inGroup group ((detailItems contract.operations).take limit) = 0 := by
    intro group hgroup limit
    apply inGroup_eq_zero
    intro item hitem
    obtain ⟨operation, h1, _⟩ := detailItems_group _ _ (List.mem_of_mem_take hitem)
    rw [h1]
    exact fun heq => hgroup operation heq.symm
  have hflags : ∀ group, group ≠ .flags → ∀ limit,
      inGroup group ((contract.flags.map (Item.mk .flags)).take limit) = 0 := by
    intro group hgroup limit
    apply inGroup_eq_zero
    intro item hitem
    have := List.mem_of_mem_take hitem
    simp only [List.mem_map] at this
    obtain ⟨line, _, rfl⟩ := this
    exact fun heq => hgroup heq.symm
  simp only [opened, decide_eq_true_eq]
  unfold shown items at h ⊢
  simp only [List.take_append, inGroup_append] at h ⊢
  rw [hdetails _ (by simp), hflags _ (by simp)] at h
  rw [hdetails _ (by simp), hflags _ (by simp)]
  have := schemaItems_prefix contract.schemas 0 _ schema (by simpa using h)
  omega

/-- Schemas are hidden from the end of their order: a shown schema has every
earlier one shown too. -/
theorem earlier_schemas_shown_first (contract : Contract) (count first second : Nat)
    (hle : first ≤ second) (h : opened contract count (.fields second) = true) :
    opened contract count (.fields first) = true := by
  simp only [opened, decide_eq_true_eq] at h ⊢
  omega

/-! ## Citations -/

/-- Every printed citation is the one the evidence sidecar has for that
element. -/
theorem citations_rendered_exist (contract : Contract) (entries : List Bundle.Entry)
    (count pointer citation : Nat)
    (h : (pointer, citation) ∈ citations contract entries count) :
    ∃ entry ∈ entries, entry.pointer = pointer ∧ entry.citation = some citation := by
  unfold citations at h
  simp only [List.mem_filterMap, Option.bind_eq_some_iff, Option.map_eq_some_iff,
    Prod.mk.injEq] at h
  obtain ⟨line, _, found, _, entry, hlookup, value, hvalue, rfl, rfl⟩ := h
  unfold Bundle.lookup at hlookup
  refine ⟨entry, List.mem_of_find?_eq_some hlookup, ?_, hvalue⟩
  simpa using List.find?_some hlookup

end Nasca.Context
