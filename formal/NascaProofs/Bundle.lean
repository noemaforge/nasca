/-!
# Bundle: what an exported contract bundle may claim

Models `src/core/bundle.rs` (issue #136). `nasca export` turns a contract and
its evidence sidecar into a source map and an operation index. Pointers,
operations, grades, citations, parameters and operation names are opaque
`Nat`s; walking the OpenAPI document, resolving references, reading files and
writing the bundle stay in Rust.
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

/-- A parameter: what identifies it (`in` and `name`), and its value. -/
structure Parameter where
  key : Nat
  value : Nat
  deriving DecidableEq, Repr

/-- The parameters in force for an operation: its own, then those of its path
that it does not override. -/
def effectiveParameters (operation path : List Parameter) : List Parameter :=
  operation ++ path.filter fun parameter => !operation.any (·.key == parameter.key)

/-- What a path item says under `key`, such as `get` or `parameters`. Its layers are the
item itself and then what its `$ref` leads to, one after the other: OpenAPI 3.1 lets an
item have members beside its `$ref`. The first layer that has the key decides, and the
whole value is taken: `parameters` beside a `$ref` replace those behind it. -/
def member (layers : List (List Parameter)) (key : Nat) : Option Nat :=
  layers.findSome? fun layer => (layer.find? (·.key == key)).map (·.value)

/-- The security in force for an operation: its own, `[]` included, or else
the document's. -/
def effectiveSecurity (operation document : Option Nat) : Option Nat :=
  operation.or document

/-- What names an operation: `METHOD /path`, and its `operationId`. -/
structure Name where
  route : Nat
  id : Option Nat
  deriving DecidableEq, Repr

/-- Whether an `operationId` may be a key: one operation has it, and it is not
the route of any operation. -/
def usableId (names : List Name) (id : Nat) : Bool :=
  (names.filter (·.id == some id)).length == 1 && !names.any (·.route == id)

/-- The key of an operation in `operations.json`. -/
def operationKey (names : List Name) (name : Name) : Nat :=
  match name.id with
  | some id => if usableId names id then id else name.route
  | none => name.route

def operationKeys (names : List Name) : List Nat :=
  names.map (operationKey names)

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

/-! ## What is in force for an operation -/

theorem mem_effectiveParameters {operation path : List Parameter} {parameter : Parameter} :
    parameter ∈ effectiveParameters operation path ↔
      parameter ∈ operation ∨
        (parameter ∈ path ∧ ∀ own ∈ operation, own.key ≠ parameter.key) := by
  simp [effectiveParameters]

/-- No parameter of the path is lost: it is in force, or the operation
overrides it. -/
theorem path_parameter_in_force {operation path : List Parameter} {parameter : Parameter}
    (h : parameter ∈ path) :
    ∃ found ∈ effectiveParameters operation path, found.key = parameter.key := by
  by_cases hown : ∃ own ∈ operation, own.key = parameter.key
  · obtain ⟨own, hmem, hkey⟩ := hown
    exact ⟨own, mem_effectiveParameters.mpr (.inl hmem), hkey⟩
  · refine ⟨parameter, mem_effectiveParameters.mpr (.inr ⟨h, ?_⟩), rfl⟩
    exact fun own hmem hkey => hown ⟨own, hmem, hkey⟩

/-- An operation's own parameter wins over the path's. -/
theorem own_parameter_wins {operation path : List Parameter} {own found : Parameter}
    (hown : own ∈ operation) (hfound : found ∈ effectiveParameters operation path)
    (hkey : found.key = own.key) : found ∈ operation := by
  rcases mem_effectiveParameters.mp hfound with h | ⟨_, h⟩
  · exact h
  · exact absurd hkey.symm (h own hown)

/-- Nothing in a path item is overlooked, neither beside its `$ref` nor behind it. -/
theorem member_isSome_iff (layers : List (List Parameter)) (key : Nat) :
    (member layers key).isSome ↔ ∃ layer ∈ layers, ∃ found ∈ layer, found.key = key := by
  simp [member, List.findSome?_isSome_iff]

/-- What stands beside a `$ref` wins over what is behind it. -/
theorem first_layer_wins (layer : List Parameter) (rest : List (List Parameter))
    (key : Nat) (h : ∃ found ∈ layer, found.key = key) :
    member (layer :: rest) key = member [layer] key := by
  obtain ⟨found, hmem, hkey⟩ := h
  cases hfind : layer.find? (·.key == key) with
  | none => exact absurd (List.find?_eq_none.mp hfind found hmem) (by simp [hkey])
  | some first => simp [member, hfind]

/-- What a layer does not have is decided by the next one that does. -/
theorem next_layer_decides (layer : List Parameter) (rest : List (List Parameter))
    (key : Nat) (h : ∀ found ∈ layer, found.key ≠ key) :
    member (layer :: rest) key = member rest key := by
  have hfind : layer.find? (·.key == key) = none :=
    List.find?_eq_none.mpr fun found hmem => by simpa using h found hmem
  simp [member, hfind]

/-- `null` means that neither the operation nor the document states security. -/
theorem effectiveSecurity_eq_none_iff (operation document : Option Nat) :
    effectiveSecurity operation document = none ↔ operation = none ∧ document = none := by
  cases operation <;> simp [effectiveSecurity]

/-! ## No operation is lost -/

theorem filter_length_one_unique {names : List Name} {p : Name → Bool}
    (hlength : (names.filter p).length = 1) {a b : Name} (ha : a ∈ names) (hb : b ∈ names)
    (hpa : p a = true) (hpb : p b = true) : a = b := by
  obtain ⟨only, honly⟩ := List.length_eq_one_iff.mp hlength
  have ha' : a ∈ names.filter p := List.mem_filter.mpr ⟨ha, hpa⟩
  have hb' : b ∈ names.filter p := List.mem_filter.mpr ⟨hb, hpb⟩
  rw [honly, List.mem_singleton] at ha' hb'
  rw [ha', hb']

/-- Different operations have different keys, whatever their ids are. -/
theorem operationKey_injective {names : List Name}
    (hroutes : ∀ a ∈ names, ∀ b ∈ names, a.route = b.route → a = b) {a b : Name}
    (ha : a ∈ names) (hb : b ∈ names) (h : operationKey names a = operationKey names b) :
    a = b := by
  have key : ∀ name : Name, operationKey names name = name.route ∨
      ∃ id, name.id = some id ∧ usableId names id = true ∧ operationKey names name = id := by
    intro name
    unfold operationKey
    split
    · next id hid =>
      split
      · next husable => exact .inr ⟨id, hid, husable, rfl⟩
      · exact .inl rfl
    · exact .inl rfl
  have notRoute : ∀ id, usableId names id = true → ∀ name ∈ names, name.route ≠ id := by
    intro id husable name hmem hroute
    simp only [usableId, Bool.and_eq_true, Bool.not_eq_true', List.any_eq_false, beq_iff_eq]
      at husable
    exact husable.2 name hmem hroute
  rcases key a with hka | ⟨ia, hia, hua, hka⟩ <;> rcases key b with hkb | ⟨ib, hib, hub, hkb⟩
  · exact hroutes a ha b hb (by rw [← hka, ← hkb, h])
  · exact absurd (by rw [← hka, h, hkb]) (notRoute ib hub a ha)
  · exact absurd (by rw [← hkb, ← h, hka]) (notRoute ia hua b hb)
  · have hid : ia = ib := by rw [← hka, h, hkb]
    subst hid
    simp only [usableId, Bool.and_eq_true, beq_iff_eq] at hua
    exact filter_length_one_unique hua.1 ha hb (by simp [hia]) (by simp [hib])

theorem route_determines_name {names : List Name}
    (h : names.Pairwise fun a b => a.route ≠ b.route) :
    ∀ a ∈ names, ∀ b ∈ names, a.route = b.route → a = b := by
  induction names with
  | nil => simp
  | cons name rest ih =>
    obtain ⟨hname, hrest⟩ := List.pairwise_cons.mp h
    intro a ha b hb hroute
    rcases List.mem_cons.mp ha with ea | ha' <;> rcases List.mem_cons.mp hb with eb | hb'
    · rw [ea, eb]
    · exact absurd (ea ▸ hroute) (hname b hb')
    · exact absurd (eb ▸ hroute.symm) (hname a ha')
    · exact ih hrest a ha' b hb' hroute

/-- Operations with different routes have different keys, so writing the index
overwrites none of them. -/
theorem operationKeys_nodup {names : List Name} (h : (names.map (·.route)).Nodup) :
    (operationKeys names).Nodup := by
  have hroute := List.pairwise_map.mp h
  refine List.pairwise_map.mpr (hroute.imp_of_mem fun {a b} ha hb hne hkey => hne ?_)
  rw [operationKey_injective (route_determines_name hroute) ha hb hkey]

end Nasca.Bundle
