/-!
# Bundle: what an exported contract bundle may claim

Models `src/core/bundle.rs` (issue #136). `nasca export` turns a contract and
its evidence sidecar into a source map and an operation index. Pointers,
operations, grades and citations are opaque `Nat`s; walking the OpenAPI
document, reading files and writing the bundle stay in Rust.
-/

namespace Nasca.Bundle

/-- One element of the contract. -/
structure Element where
  pointer : Nat
  /-- The operation the element is part of; `none` for shared components. -/
  owner : Option Nat
  /-- Whether the element must have evidence. -/
  required : Bool
  deriving DecidableEq, Repr

/-- One entry of the evidence sidecar. -/
structure Entry where
  pointer : Nat
  grade : Nat
  citation : Option Nat
  deriving DecidableEq, Repr

/-- One row of the source map. -/
structure Row where
  pointer : Nat
  owner : Option Nat
  grade : Nat
  citation : Option Nat
  deriving DecidableEq, Repr

/-- The sidecar entry for a pointer. -/
def lookup (entries : List Entry) (pointer : Nat) : Option Entry :=
  entries.find? (·.pointer == pointer)

/-- Required elements without an entry. -/
def gaps (elements : List Element) (entries : List Entry) : List Nat :=
  (elements.filter fun element =>
    element.required && (lookup entries element.pointer).isNone).map (·.pointer)

/-- Entries for something the contract does not contain. -/
def orphans (elements : List Element) (entries : List Entry) : List Nat :=
  (entries.filter fun entry => !elements.any (·.pointer == entry.pointer)).map (·.pointer)

/-- Every contract element that has an entry, in contract order. -/
def rows (elements : List Element) (entries : List Entry) : List Row :=
  elements.filterMap fun element =>
    (lookup entries element.pointer).map fun entry =>
      ⟨element.pointer, element.owner, entry.grade, entry.citation⟩

/-- The source map, or `none` when the contract and the sidecar disagree. -/
def sourceMap (elements : List Element) (entries : List Entry) : Option (List Row) :=
  if (gaps elements entries).isEmpty && (orphans elements entries).isEmpty then
    some (rows elements entries)
  else none

/-- The pointers listed for one operation. -/
def operationPointers (operation : Nat) (map : List Row) : List Nat :=
  (map.filter (·.owner == some operation)).map (·.pointer)

theorem lookup_spec {entries : List Entry} {pointer : Nat} {entry : Entry}
    (h : lookup entries pointer = some entry) : entry ∈ entries ∧ entry.pointer = pointer := by
  refine ⟨List.mem_of_find?_eq_some h, ?_⟩
  simpa using List.find?_some h

/-- An export happens exactly when nothing is missing and nothing is left
over. -/
theorem sourceMap_isSome_iff (elements : List Element) (entries : List Entry) :
    (sourceMap elements entries).isSome = true ↔
      gaps elements entries = [] ∧ orphans elements entries = [] := by
  unfold sourceMap
  split <;> simp_all

theorem sourceMap_eq_rows {elements : List Element} {entries : List Entry} {map : List Row}
    (h : sourceMap elements entries = some map) :
    map = rows elements entries ∧ gaps elements entries = [] ∧ orphans elements entries = [] := by
  unfold sourceMap at h
  split at h <;> simp_all

/-- No fabrication: every row restates a contract element and a sidecar entry
for the same pointer. -/
theorem row_comes_from_evidence {elements : List Element} {entries : List Entry}
    {map : List Row} (h : sourceMap elements entries = some map) {row : Row} (hrow : row ∈ map) :
    (∃ element ∈ elements, element.pointer = row.pointer ∧ element.owner = row.owner) ∧
      ∃ entry ∈ entries, entry.pointer = row.pointer ∧ entry.grade = row.grade ∧
        entry.citation = row.citation := by
  rw [(sourceMap_eq_rows h).1] at hrow
  simp only [rows, List.mem_filterMap, Option.map_eq_some_iff] at hrow
  obtain ⟨element, hmem, entry, hlookup, rfl⟩ := hrow
  obtain ⟨hentry, hpointer⟩ := lookup_spec hlookup
  exact ⟨⟨element, hmem, rfl, rfl⟩, ⟨entry, hentry, hpointer, rfl, rfl⟩⟩

/-- Every required element of an exported contract has a row. -/
theorem required_element_has_row {elements : List Element} {entries : List Entry}
    {map : List Row} (h : sourceMap elements entries = some map) {element : Element}
    (hmem : element ∈ elements) (hrequired : element.required = true) :
    ∃ row ∈ map, row.pointer = element.pointer ∧ row.owner = element.owner := by
  obtain ⟨hmap, hgaps, _⟩ := sourceMap_eq_rows h
  cases hlookup : lookup entries element.pointer with
  | none =>
    simp only [gaps, List.map_eq_nil_iff, List.filter_eq_nil_iff] at hgaps
    exact absurd (by simp [hrequired, hlookup]) (hgaps element hmem)
  | some entry =>
    refine ⟨⟨element.pointer, element.owner, entry.grade, entry.citation⟩, ?_, rfl, rfl⟩
    rw [hmap]
    simp only [rows, List.mem_filterMap, Option.map_eq_some_iff]
    exact ⟨element, hmem, entry, hlookup, rfl⟩

/-- No evidence is dropped: every entry of an exported sidecar has a row. -/
theorem entry_has_row {elements : List Element} {entries : List Entry} {map : List Row}
    (h : sourceMap elements entries = some map) {entry : Entry} (hmem : entry ∈ entries) :
    ∃ row ∈ map, row.pointer = entry.pointer := by
  obtain ⟨hmap, _, horphans⟩ := sourceMap_eq_rows h
  simp only [orphans, List.map_eq_nil_iff, List.filter_eq_nil_iff] at horphans
  have hany := horphans entry hmem
  simp only [Bool.not_eq_true', Bool.not_eq_false, List.any_eq_true, beq_iff_eq] at hany
  obtain ⟨element, helement, hpointer⟩ := hany
  cases hlookup : lookup entries element.pointer with
  | none =>
    simp only [lookup, List.find?_eq_none, beq_iff_eq] at hlookup
    exact absurd hpointer.symm (hlookup entry hmem)
  | some found =>
    refine ⟨⟨element.pointer, element.owner, found.grade, found.citation⟩, ?_, hpointer⟩
    rw [hmap]
    simp only [rows, List.mem_filterMap, Option.map_eq_some_iff]
    exact ⟨element, helement, found, hlookup, rfl⟩

/-- Every pointer listed for an operation is in the source map, under that
operation. -/
theorem operation_pointer_in_source_map {operation pointer : Nat} {map : List Row}
    (h : pointer ∈ operationPointers operation map) :
    ∃ row ∈ map, row.pointer = pointer ∧ row.owner = some operation := by
  simp only [operationPointers, List.mem_map, List.mem_filter, beq_iff_eq] at h
  obtain ⟨row, ⟨hmem, howner⟩, hpointer⟩ := h
  exact ⟨row, hmem, hpointer, howner⟩

/-- Two operations share no pointer, because a pointer has one owner. -/
theorem operations_share_no_pointer {elements : List Element} {entries : List Entry}
    {map : List Row} (h : sourceMap elements entries = some map)
    (hunique : ∀ a ∈ elements, ∀ b ∈ elements, a.pointer = b.pointer → a.owner = b.owner)
    {first second pointer : Nat} (hfirst : pointer ∈ operationPointers first map)
    (hsecond : pointer ∈ operationPointers second map) : first = second := by
  obtain ⟨a, ha, hap, hao⟩ := operation_pointer_in_source_map hfirst
  obtain ⟨b, hb, hbp, hbo⟩ := operation_pointer_in_source_map hsecond
  obtain ⟨⟨ea, hea, heap, heao⟩, _⟩ := row_comes_from_evidence h ha
  obtain ⟨⟨eb, heb, hebp, hebo⟩, _⟩ := row_comes_from_evidence h hb
  have := hunique ea hea eb heb (by rw [heap, hebp, hap, hbp])
  rw [heao, hebo, hao, hbo] at this
  exact Option.some.inj this

end Nasca.Bundle
