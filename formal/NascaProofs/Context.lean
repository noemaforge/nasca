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

/-- How many optional lines to show; `none` when no view fits. -/
def plan (markerCost : Group → Nat → Nat) (budget : Nat) (contract : Contract) : Option Nat :=
  largest (fun count => decide (cost markerCost contract count ≤ budget)) (items contract).length

def smallestUpTo (costOf : Nat → Nat) : Nat → Nat
  | 0 => costOf 0
  | limit + 1 => min (costOf (limit + 1)) (smallestUpTo costOf limit)

/-- The smallest budget that some view fits. It can be less than the cost of
the view without optional lines, since a marker can cost more than the line it
stands for. -/
def smallest (markerCost : Group → Nat → Nat) (contract : Contract) : Nat :=
  smallestUpTo (cost markerCost contract) (items contract).length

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

theorem lt_smallestUpTo (costOf : Nat → Nat) (limit budget : Nat) :
    budget < smallestUpTo costOf limit ↔ ∀ count, count ≤ limit → budget < costOf count := by
  induction limit with
  | zero =>
    simp only [smallestUpTo]
    exact ⟨fun h count hc => by rwa [show count = 0 by omega], fun h => h 0 (Nat.le_refl _)⟩
  | succ limit ih =>
    simp only [smallestUpTo, Nat.lt_min, ih]
    constructor
    · intro h count hc
      by_cases heq : count = limit + 1
      · subst heq; exact h.1
      · exact h.2 count (by omega)
    · exact fun h => ⟨h _ (Nat.le_refl _), fun count hc => h count (by omega)⟩

/-- `smallest` is the exact limit: a budget is refused when it is less, and
only then. -/
theorem plan_none_iff_lt_smallest (markerCost : Group → Nat → Nat) (budget : Nat)
    (contract : Contract) :
    plan markerCost budget contract = none ↔ budget < smallest markerCost contract := by
  rw [plan_none_iff, smallest, lt_smallestUpTo]

/-! ## Markers -/

theorem shown_add_hidden (contract : Contract) (count : Nat) (group : Group) :
    shown contract count group + hidden contract count group =
      inGroup group (items contract) := by
  unfold shown hidden inGroup
  rw [← List.countP_append, List.take_append_drop]

/-- A schema that is not printed has no marker for its fields. -/
theorem marker_groups_opened (contract : Contract) (count : Nat) (group : Group)
    (number : Nat) (h : (group, number) ∈ markers contract count) :
    opened contract count group = true := by
  unfold markers at h
  simp only [List.mem_filterMap] at h
  obtain ⟨candidate, _, h⟩ := h
  split at h
  · rename_i hcond
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨rfl, _⟩ := h
    simp only [Bool.and_eq_true] at hcond
    exact hcond.1
  · cases h

theorem groups_nodup (contract : Contract) : (groups contract).Nodup := by
  have hmap : ∀ (make : Nat → Group), (∀ a b, make a = make b → a = b) → ∀ limit,
      ((List.range limit).map make).Nodup := by
    intro make hinj limit
    exact List.Pairwise.map make (fun a b hne heq => hne (hinj a b heq)) List.nodup_range
  unfold groups
  rw [List.nodup_append]
  refine ⟨hmap _ (by simp) _, ?_, ?_⟩
  · rw [List.nodup_cons, List.nodup_append]
    refine ⟨by simp, hmap _ (by simp) _, by simp, ?_⟩
    simp
  · intro first hfirst second hsecond
    simp only [List.mem_map, List.mem_cons, List.mem_append] at hfirst hsecond
    obtain ⟨operation, _, rfl⟩ := hfirst
    rcases hsecond with rfl | ⟨schema, _, rfl⟩ | rfl | h <;> simp_all

/-- No group has two markers. -/
theorem markers_unique (contract : Contract) (count : Nat) :
    ((markers contract count).map (·.1)).Nodup := by
  have hsub : ∀ list : List Group, ((list.filterMap fun group =>
      if opened contract count group && decide (0 < hidden contract count group) then
        some (group, hidden contract count group)
      else none).map (·.1)).Sublist list := by
    intro list
    induction list with
    | nil => simp
    | cons group rest ih =>
      simp only [List.filterMap_cons]
      split
      · exact List.Sublist.cons _ ih
      · rename_i value hvalue
        split at hvalue
        · cases hvalue
          exact List.Sublist.cons_cons _ ih
        · cases hvalue
  exact List.Sublist.nodup (hsub _) (groups_nodup contract)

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

/-! ## Which lines are shown -/

/-- The lines of a group, in list order. -/
def linesOf (group : Group) (list : List Item) : List Line :=
  (list.filter (·.group == group)).map (·.line)

/-- The lines a group has in the contract. -/
def ownLines (contract : Contract) : Group → List Line
  | .details operation => ((contract.operations[operation]?).map (·.lines)).getD []
  | .schemas => contract.schemas.map (·.head)
  | .fields schema => ((contract.schemas[schema]?).map (·.lines)).getD []
  | .flags => contract.flags

theorem linesOf_length (group : Group) (list : List Item) :
    (linesOf group list).length = inGroup group list := by
  simp [linesOf, inGroup, List.countP_eq_length_filter]

theorem linesOf_append (group : Group) (first second : List Item) :
    linesOf group (first ++ second) = linesOf group first ++ linesOf group second := by
  simp [linesOf]

theorem linesOf_eq_nil (group : Group) (list : List Item)
    (h : ∀ item ∈ list, item.group ≠ group) : linesOf group list = [] := by
  rw [← List.length_eq_zero_iff, linesOf_length]
  exact inGroup_eq_zero group list h

theorem linesOf_map_mk (group : Group) (lines : List Line) :
    linesOf group (lines.map (Item.mk group)) = lines := by
  induction lines with
  | nil => rfl
  | cons line rest ih => simp_all [linesOf]

theorem linesOf_cons (group : Group) (item : Item) (list : List Item) :
    linesOf group (item :: list) =
      (if item.group = group then [item.line] else []) ++ linesOf group list := by
  by_cases h : item.group = group <;> simp [linesOf, h]

theorem schemaItems_heads (blocks : List Block) (index : Nat) :
    linesOf .schemas (schemaItems index blocks) = blocks.map (·.head) := by
  induction blocks generalizing index with
  | nil => rfl
  | cons block rest ih =>
    simp only [schemaItems, List.map_cons]
    rw [linesOf_cons, linesOf_append, ih, linesOf_eq_nil _ (block.lines.map _) (by simp)]
    simp

theorem schemaItems_fields (blocks : List Block) (index offset : Nat) :
    linesOf (.fields (index + offset)) (schemaItems index blocks) =
      ((blocks[offset]?).map (·.lines)).getD [] := by
  induction blocks generalizing index offset with
  | nil => simp [schemaItems, linesOf]
  | cons first rest ih =>
    simp only [schemaItems]
    rw [linesOf_cons, linesOf_append]
    cases offset with
    | zero =>
      rw [linesOf_eq_nil _ (schemaItems (index + 1) rest)]
      · simp only [Nat.add_zero, linesOf_map_mk]
        simp
      · intro item hitem
        rcases schemaItems_group _ _ _ hitem with h | ⟨schema, h, hle, _⟩
        · simp [h]
        · simp only [h, ne_eq, Group.fields.injEq]; omega
    | succ offset =>
      have := ih (index + 1) offset
      rw [show index + 1 + offset = index + (offset + 1) by omega] at this
      rw [linesOf_eq_nil _ (first.lines.map _) (by simp), this]
      simp

theorem detailRound_lines (rank : Nat) (blocks : List Block) (index offset : Nat) :
    linesOf (.details (index + offset)) (detailRound rank index blocks) =
      ((((blocks[offset]?).map (·.lines)).getD [])[rank]?).toList := by
  induction blocks generalizing index offset with
  | nil => simp [detailRound, linesOf]
  | cons first rest ih =>
    simp only [detailRound]
    rw [linesOf_append]
    cases offset with
    | zero =>
      rw [linesOf_eq_nil _ (detailRound rank (index + 1) rest)]
      · simp only [List.getElem?_cons_zero, Option.map_some, Option.getD_some, Nat.add_zero,
          List.append_nil]
        generalize first.lines[rank]? = line
        cases line <;> simp [linesOf]
      · intro item hitem
        obtain ⟨operation, h, hle, _⟩ := detailRound_group _ _ _ _ hitem
        simp only [h, ne_eq, Group.details.injEq]; omega
    | succ offset =>
      have := ih (index + 1) offset
      rw [show index + 1 + offset = index + (offset + 1) by omega] at this
      rw [this, linesOf_eq_nil]
      · simp
      · intro item hitem
        simp only [Option.mem_toList, Option.map_eq_some_iff] at hitem
        obtain ⟨line, _, rfl⟩ := hitem
        simp

/-- The first `rounds` rounds of details. -/
def roundsUpTo (operations : List Block) (rounds : Nat) : List Item :=
  (List.range rounds).flatMap fun rank => detailRound rank 0 operations

theorem roundsUpTo_succ (operations : List Block) (rounds : Nat) :
    roundsUpTo operations (rounds + 1) =
      roundsUpTo operations rounds ++ detailRound rounds 0 operations := by
  simp [roundsUpTo, List.range_succ]

theorem roundsUpTo_lines (operations : List Block) (operation rounds : Nat) :
    linesOf (.details operation) (roundsUpTo operations rounds) =
      (((operations[operation]?).map (·.lines)).getD []).take rounds := by
  induction rounds with
  | zero => simp [roundsUpTo, linesOf]
  | succ rounds ih =>
    have := detailRound_lines rounds operations 0 operation
    rw [Nat.zero_add] at this
    rw [roundsUpTo_succ, linesOf_append, ih, this, List.take_add_one]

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

theorem detailItems_lines (operations : List Block) (operation : Nat) :
    linesOf (.details operation) (detailItems operations) =
      ((operations[operation]?).map (·.lines)).getD [] := by
  have h := roundsUpTo_lines operations operation (longest operations)
  unfold detailItems
  unfold roundsUpTo at h
  rw [h]
  cases hblock : operations[operation]? with
  | none => simp
  | some block =>
    exact List.take_of_length_le (length_le_longest _ _ (List.mem_of_getElem? hblock))

/-- Every optional line of the contract is in the list exactly once, under its
own group and in its own order. -/
theorem items_lines (contract : Contract) (group : Group) :
    linesOf group (items contract) = ownLines contract group := by
  have hdetails : (∀ operation, group ≠ .details operation) →
      linesOf group (detailItems contract.operations) = [] := by
    intro hgroup
    apply linesOf_eq_nil
    intro item hitem
    obtain ⟨operation, h1, _⟩ := detailItems_group _ _ hitem
    rw [h1]
    exact fun heq => hgroup operation heq.symm
  have hschemas : group ≠ .schemas → (∀ schema, group ≠ .fields schema) →
      linesOf group (schemaItems 0 contract.schemas) = [] := by
    intro hhead hfield
    apply linesOf_eq_nil
    intro item hitem
    rcases schemaItems_group _ _ _ hitem with h | ⟨schema, h, _⟩
    · rw [h]; exact fun heq => hhead heq.symm
    · rw [h]; exact fun heq => hfield schema heq.symm
  have hflags : group ≠ .flags →
      linesOf group (contract.flags.map (Item.mk .flags)) = [] := by
    intro hgroup
    apply linesOf_eq_nil
    intro item hitem
    simp only [List.mem_map] at hitem
    obtain ⟨line, _, rfl⟩ := hitem
    exact fun heq => hgroup heq.symm
  unfold items
  rw [linesOf_append, linesOf_append]
  cases group with
  | details operation =>
    rw [detailItems_lines, hschemas (by simp) (by simp), hflags (by simp)]
    simp [ownLines]
  | schemas =>
    rw [hdetails (by simp), schemaItems_heads, hflags (by simp)]
    simp [ownLines]
  | fields schema =>
    have := schemaItems_fields contract.schemas 0 schema
    rw [Nat.zero_add] at this
    rw [hdetails (by simp), this, hflags (by simp)]
    simp [ownLines]
  | flags =>
    rw [hdetails (by simp), hschemas (by simp) (by simp), linesOf_map_mk]
    simp [ownLines]

/-- So the shown and hidden lines of a group add up to the lines it has. -/
theorem group_counted (contract : Contract) (group : Group) :
    inGroup group (items contract) = (ownLines contract group).length := by
  rw [← linesOf_length, items_lines]

/-- The shown lines of a group are its first ones: a renderer that prints the
first `shown` lines of every block prints exactly the lines that `cost`
counts. -/
theorem shown_lines_are_first (contract : Contract) (count : Nat) (group : Group) :
    linesOf group ((items contract).take count) =
      (ownLines contract group).take (shown contract count group) := by
  have hsplit := linesOf_append group ((items contract).take count) ((items contract).drop count)
  rw [List.take_append_drop, items_lines] at hsplit
  rw [hsplit, shown, ← linesOf_length, List.take_left]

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
        rw [group_counted] at this
        simp only [ownLines, List.length_map] at this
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

/-- Details come first: while an operation lacks a detail, no schema is shown. -/
theorem details_before_schemas (contract : Contract) (count operation : Nat)
    (h : 0 < hidden contract count (.details operation)) :
    shown contract count .schemas = 0 ∧ shown contract count .flags = 0 := by
  have hrest : ∀ item ∈ schemaItems 0 contract.schemas ++ contract.flags.map (Item.mk .flags),
      item.group ≠ .details operation := by
    intro item hitem
    rcases List.mem_append.mp hitem with hitem | hitem
    · rcases schemaItems_group _ _ _ hitem with h | ⟨schema, h, _⟩ <;> simp [h]
    · simp only [List.mem_map] at hitem
      obtain ⟨line, _, rfl⟩ := hitem
      simp
  by_cases hle : count ≤ (detailItems contract.operations).length
  · have htake : (items contract).take count = (detailItems contract.operations).take count := by
      unfold items
      rw [List.take_append_of_le_length hle]
    unfold shown
    rw [htake]
    constructor <;>
    · apply inGroup_eq_zero
      intro item hitem
      obtain ⟨other, h1, _⟩ := detailItems_group _ _ (List.mem_of_mem_take hitem)
      simp [h1]
  · exfalso
    unfold hidden items at h
    rw [List.drop_append, List.drop_eq_nil_of_le (by omega), List.nil_append] at h
    rw [inGroup_eq_zero _ _ fun item hitem => hrest item (List.mem_of_mem_drop hitem)] at h
    omega

/-- Flags come last: while a schema or a field is missing, no flag is shown. -/
theorem schemas_before_flags (contract : Contract) (count : Nat) (group : Group)
    (hgroup : group ≠ .flags) (h : 0 < hidden contract count group) :
    shown contract count .flags = 0 := by
  have hitems : items contract = (detailItems contract.operations ++
      schemaItems 0 contract.schemas) ++ contract.flags.map (Item.mk .flags) := by
    simp [items]
  by_cases hle : count ≤ (detailItems contract.operations ++
      schemaItems 0 contract.schemas).length
  · unfold shown
    rw [hitems, List.take_append_of_le_length hle]
    apply inGroup_eq_zero
    intro item hitem
    rcases List.mem_append.mp (List.mem_of_mem_take hitem) with hitem | hitem
    · obtain ⟨other, h1, _⟩ := detailItems_group _ _ hitem
      simp [h1]
    · rcases schemaItems_group _ _ _ hitem with h | ⟨schema, h, _⟩ <;> simp [h]
  · exfalso
    unfold hidden at h
    rw [hitems, List.drop_append, List.drop_eq_nil_of_le (by omega), List.nil_append] at h
    rw [inGroup_eq_zero] at h
    · omega
    · intro item hitem
      have := List.mem_of_mem_drop hitem
      simp only [List.mem_map] at this
      obtain ⟨line, _, rfl⟩ := this
      exact fun heq => hgroup heq.symm

theorem roundsUpTo_fair (operations : List Block) (rounds count first second : Nat) :
    inGroup (.details first) ((roundsUpTo operations rounds).take count) ≤
        inGroup (.details second) ((roundsUpTo operations rounds).take count) + 1 ∨
      inGroup (.details second) ((roundsUpTo operations rounds).take count) =
        min rounds (((operations[second]?).map (·.lines)).getD []).length := by
  induction rounds with
  | zero => simp [roundsUpTo, inGroup]
  | succ rounds ih =>
    have htotal : ∀ operation limit, inGroup (.details operation) (roundsUpTo operations limit) =
        min limit (((operations[operation]?).map (·.lines)).getD []).length := by
      intro operation limit
      rw [← linesOf_length, roundsUpTo_lines, List.length_take]
    have hle : ∀ operation, inGroup (.details operation)
        ((roundsUpTo operations (rounds + 1)).take count) ≤
          inGroup (.details operation) (roundsUpTo operations (rounds + 1)) := by
      intro operation
      exact List.Sublist.countP_le (List.take_sublist _ _)
    have h1 := hle first
    have h2 := hle second
    rw [htotal] at h1 h2
    by_cases hcount : count ≤ (roundsUpTo operations rounds).length
    · rw [roundsUpTo_succ, List.take_append_of_le_length hcount]
      rcases ih with h | h
      · exact .inl h
      · have h3 : inGroup (.details first) ((roundsUpTo operations rounds).take count) ≤
            inGroup (.details first) (roundsUpTo operations rounds) :=
          List.Sublist.countP_le (List.take_sublist _ _)
        rw [htotal] at h3
        omega
    · have h3 : inGroup (.details second) (roundsUpTo operations rounds) ≤
          inGroup (.details second) ((roundsUpTo operations (rounds + 1)).take count) := by
        rw [roundsUpTo_succ, List.take_append, List.take_of_length_le (by omega), inGroup_append]
        omega
      rw [htotal] at h3
      omega

/-- Details are shared out evenly: no operation shows two more than another
that still has some hidden. -/
theorem details_shared_evenly (contract : Contract) (count first second : Nat)
    (h : 0 < hidden contract count (.details second)) :
    shown contract count (.details first) ≤ shown contract count (.details second) + 1 := by
  have hrest : ∀ operation limit, inGroup (.details operation)
      ((schemaItems 0 contract.schemas ++ contract.flags.map (Item.mk .flags)).take limit) = 0 := by
    intro operation limit
    apply inGroup_eq_zero
    intro item hitem
    rcases List.mem_append.mp (List.mem_of_mem_take hitem) with hitem | hitem
    · rcases schemaItems_group _ _ _ hitem with h | ⟨schema, h, _⟩ <;> simp [h]
    · simp only [List.mem_map] at hitem
      obtain ⟨line, _, rfl⟩ := hitem
      simp
  have hshown : ∀ operation, shown contract count (.details operation) =
      inGroup (.details operation)
        ((roundsUpTo contract.operations (longest contract.operations)).take count) := by
    intro operation
    unfold shown items
    rw [List.take_append, inGroup_append, hrest]
    rfl
  have htotal := shown_add_hidden contract count (.details second)
  rw [group_counted] at htotal
  simp only [ownLines] at htotal
  rw [hshown] at htotal
  rw [hshown, hshown]
  rcases roundsUpTo_fair contract.operations (longest contract.operations) count first second with
    hfair | hfair
  · exact hfair
  · have hlongest : (((contract.operations[second]?).map (·.lines)).getD []).length ≤
        longest contract.operations := by
      cases hblock : contract.operations[second]? with
      | none => simp
      | some block => exact length_le_longest _ _ (List.mem_of_getElem? hblock)
    omega

/-! ## Citations -/

/-- Every printed citation is the one of the sidecar's entry for that element. -/
theorem citations_rendered_exist (contract : Contract) (entries : List Bundle.Entry)
    (count pointer citation : Nat)
    (h : (pointer, citation) ∈ citations contract entries count) :
    ∃ entry ∈ entries, Bundle.lookup entries pointer = some entry ∧
      entry.pointer = pointer ∧ entry.citation = some citation := by
  unfold citations at h
  simp only [List.mem_filterMap, Option.bind_eq_some_iff, Option.map_eq_some_iff,
    Prod.mk.injEq] at h
  obtain ⟨line, _, found, _, entry, hlookup, value, hvalue, rfl, rfl⟩ := h
  have hfind := hlookup
  unfold Bundle.lookup at hfind
  refine ⟨entry, List.mem_of_find?_eq_some hfind, hlookup, ?_, hvalue⟩
  simpa using List.find?_some hfind

end Nasca.Context
