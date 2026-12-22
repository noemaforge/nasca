/-
# Structural fingerprint model

Models the pure structural-vs-prose split, deterministic canonicalization,
schema-name diff/rename detection, and structural completeness behind
`src/core/fingerprint.rs` (issue #138). The Rust module also retains the JSON
extraction, canonical media-type/header normalization, SHA-256 depth-cap
digests, schema publication, and raw string/pointer handling; this file models
the finite decision core those steps feed.

## Abstractions

* Field ids are opaque `Nat`s: `0..38` are the canonical structural field
  slots (`structuralFields`), `39..48` are the prose fields (`proseFields`),
  and any other field id is ignored by the canonical structural view. Field
  values, operation keys, and schema names are opaque `Nat`s.
* A `Shape` is an unordered association list of `(field, value)` pairs. The
  canonical view `canonicalShape` keeps only structural fields in fixed order,
  dropping prose fields; a duplicate field uses its first value.
* `Fingerprint` contains the version and canonically ordered operation/schema
  views. `fingerprint` canonicalizes a `Contract` deterministically (including
  permutation-invariant insertion sorting by key), and `diffFingerprints`
  compares two fingerprints by operation key and schema name. Schema renames
  are never collapsed: they surface as a missing delta plus an added delta,
  with likely-rename hints from anchored rename chains. Pairing uses
  reference-erased skeletons and reference-normalized tentative mappings;
  chains are kept only when anchored by a genuinely removed old name and a
  genuinely added new name. Same-name diffs are skipped only for reused names
  in cascade/swap (`renamedAway && renamedInto`), and `$ref` changes following
  a rename are suppressed while unanchored permutations/cycles remain drift.

## Boundary

Not modelled here: raw OpenAPI JSON/YAML parsing, JSON-pointer spelling,
canonical media-type/header normalization, SHA-256 subtree digests, the depth
cap, version-changelog text, and published JSON Schema validation. Those are
Rust's responsibility. Rename anchoring, cascade/swap reuse suppression and
ref-follows-rename suppression are mirrored at the abstract schema-entity
level; per-field delta granularity and ref-string normalization syntax remain
a Rust refinement exercised by the production/model bridge test. This file
proves what follows once the opaque structural/prose field split, shapes and
`$ref` target lists are supplied.
-/

namespace Nasca.Fingerprint

/-- Opaque field/value association list representing a shape. -/
abbrev Shape := List (Nat × Nat)

/-- Canonical structural field slots (`0..38`). -/
def structuralFields : List Nat := List.range 39

/-- Prose field slots (`39..48`). -/
def proseFields : List Nat := (List.range 10).map (fun index => 39 + index)

/-- Whether a field id is structural in the canonical split. -/
def isStructuralField (field : Nat) : Bool := decide (field < 39)

/-- Whether a field id is prose and therefore ignored by the fingerprint. -/
def isProseField (field : Nat) : Bool := decide (39 ≤ field ∧ field < 49)

/-- First value stored for a field id in a shape. -/
def fieldValue (field : Nat) : Shape → Option Nat
  | [] => none
  | entry :: rest =>
    if entry.1 = field then some entry.2 else fieldValue field rest

/-- Canonical structural view: one slot per structural field in fixed order,
with prose and unknown fields dropped. -/
def canonicalShape (shape : Shape) : List (Option Nat) :=
  structuralFields.map (fun field => fieldValue field shape)

/-- An operation before canonicalization. -/
structure OperationEntry where
  key : Nat
  shape : Shape
  deriving DecidableEq, Repr

/-- A component schema before canonicalization. `refs` lists opaque `$ref`
target names in traversal order. -/
structure SchemaEntry where
  name : Nat
  shape : Shape
  refs : List Nat
  deriving DecidableEq, Repr

/-- An assembled contract supplied to the fingerprint model. -/
structure Contract where
  operations : List OperationEntry
  schemas : List SchemaEntry
  pathItemRefs : Shape
  deriving DecidableEq, Repr

/-- Canonical operation view in a fingerprint. -/
structure OperationView where
  key : Nat
  shape : List (Option Nat)
  deriving DecidableEq, Repr

/-- Canonical schema view in a fingerprint. -/
structure SchemaView where
  name : Nat
  shape : List (Option Nat)
  refs : List Nat
  deriving DecidableEq, Repr

/-- Canonical fingerprint document. -/
structure Fingerprint where
  version : Nat
  operations : List OperationView
  schemas : List SchemaView
  pathItemRefs : List (Option Nat)
  deriving DecidableEq, Repr

/-- Canonical operation projection. -/
def canonicalOperation (operation : OperationEntry) : OperationView :=
  { key := operation.key, shape := canonicalShape operation.shape }

/-- Canonical schema projection. -/
def canonicalSchema (schema : SchemaEntry) : SchemaView :=
  { name := schema.name, shape := canonicalShape schema.shape, refs := schema.refs }

/-- Insert an item into a key-sorted list by ascending opaque key, preserving
equal-key order. -/
def insertByKey {α : Type} (key : α → Nat) (item : α) : List α → List α
  | [] => [item]
  | head :: tail =>
    if key item < key head then item :: head :: tail
    else head :: insertByKey key item tail

/-- Deterministic insertion sort by ascending opaque key. -/
def sortByKey {α : Type} (key : α → Nat) (items : List α) : List α :=
  items.foldr (fun item acc => insertByKey key item acc) []

/-- A list is sorted by ascending opaque key. -/
def SortedByKey {α : Type} (key : α → Nat) : List α → Prop
  | [] => True
  | head :: tail => (∀ item ∈ tail, key head ≤ key item) ∧ SortedByKey key tail

/-- Keys in a list are unique (equal keys imply equal items). -/
def KeysUnique {α : Type} (key : α → Nat) (items : List α) : Prop :=
  ∀ a ∈ items, ∀ b ∈ items, key a = key b → a = b

/-- Deterministic insertion sort of operation views by key. -/
def sortOperations (operations : List OperationView) : List OperationView :=
  sortByKey (fun operation => operation.key) operations

/-- Deterministic insertion sort of schema views by name. -/
def sortSchemas (schemas : List SchemaView) : List SchemaView :=
  sortByKey (fun schema => schema.name) schemas

/-- Build the deterministic structural fingerprint of a contract. -/
def fingerprint (contract : Contract) : Fingerprint :=
  { version := 1,
    operations := sortOperations (contract.operations.map canonicalOperation),
    schemas := sortSchemas (contract.schemas.map canonicalSchema),
    pathItemRefs := canonicalShape contract.pathItemRefs }

/-- Append a field assignment to a shape (prose rewrite/insertion). -/
def appendField (field value : Nat) (shape : Shape) : Shape :=
  shape ++ [(field, value)]

/-- Apply a prose-only edit across all operation and schema shapes. -/
def proseEditContract (contract : Contract) (field value : Nat) : Contract :=
  { contract with
    operations := contract.operations.map fun operation =>
      { operation with shape := appendField field value operation.shape },
    schemas := contract.schemas.map fun schema =>
      { schema with shape := appendField field value schema.shape } }

/-- Delta classification: present only in the newer side, only in the older
side, or present on both sides with a structural difference. -/
inductive DeltaClass
  | added
  | missing
  | changed
  deriving DecidableEq, Repr

/-- Likely schema rename hint attached to a remove+add pair. -/
structure LikelyRename where
  fromName : Nat
  toName : Nat
  deriving DecidableEq, Repr

/-- One structural delta between two fingerprints. -/
structure Delta where
  deltaClass : DeltaClass
  target : Nat
  likelyRename : Option LikelyRename
  deriving DecidableEq, Repr

def deltaAdded (target : Nat) : Delta :=
  { deltaClass := .added, target := target, likelyRename := none }

def deltaMissing (target : Nat) : Delta :=
  { deltaClass := .missing, target := target, likelyRename := none }

def deltaChanged (target : Nat) : Delta :=
  { deltaClass := .changed, target := target, likelyRename := none }

/-- Whether an operation key appears in an operation list. -/
def hasOpKey (key : Nat) : List OperationView → Bool
  | [] => false
  | operation :: rest =>
    if operation.key = key then true else hasOpKey key rest

/-- First operation view with a key. -/
def findOpByKey (key : Nat) : List OperationView → Option OperationView
  | [] => none
  | operation :: rest =>
    if operation.key = key then some operation else findOpByKey key rest

/-- Whether a schema name appears in a schema list. -/
def hasSchemaName (name : Nat) : List SchemaView → Bool
  | [] => false
  | schema :: rest =>
    if schema.name = name then true else hasSchemaName name rest

/-- First schema view with a name. -/
def findSchemaByName (name : Nat) : List SchemaView → Option SchemaView
  | [] => none
  | schema :: rest =>
    if schema.name = name then some schema else findSchemaByName name rest

/-- Unique added schema whose canonical shape equals `shape`. -/
def uniqueMatch (shape : List (Option Nat)) (entries : List SchemaView) : Option Nat :=
  match entries.filter (fun entry => decide (entry.shape = shape)) with
  | [entry] => some entry.name
  | _ => none

/-- Unfiltered operation diff body. -/
def operationDiffBase (fromOps toOps : List OperationView) : List Delta :=
  let missing :=
    (fromOps.filter (fun operation => !hasOpKey operation.key toOps)).map
      (fun operation => deltaMissing operation.key)
  let added :=
    (toOps.filter (fun operation => !hasOpKey operation.key fromOps)).map
      (fun operation => deltaAdded operation.key)
  let changed :=
    (fromOps.filter (fun operation =>
      match findOpByKey operation.key toOps with
      | none => false
      | some candidate => decide (candidate.shape ≠ operation.shape))).map
      (fun operation => deltaChanged operation.key)
  missing ++ added ++ changed

/-- Operation diff: missing, added and changed key deltas. -/
def diffOperationList (fromOps toOps : List OperationView) : List Delta :=
  if fromOps = toOps then []
  else
    let base := operationDiffBase fromOps toOps
    if base.isEmpty then [deltaChanged 0] else base

/-- Rename mapping from old schema name to new schema name, kept sorted by
old name (mirrors the Rust `BTreeMap` order). -/
abbrev RenameMap := List (Nat × Nat)

/-- Lookup in a rename mapping. -/
def renameGet (mapping : RenameMap) (key : Nat) : Option Nat :=
  match mapping with
  | [] => none
  | (oldName, newName) :: rest =>
    if oldName = key then some newName else renameGet rest key

/-- Insert/overwrite in a sorted rename mapping. -/
def renameInsert (key value : Nat) : RenameMap → RenameMap
  | [] => [(key, value)]
  | (oldName, newName) :: rest =>
    if key = oldName then (key, value) :: rest
    else if key < oldName then (key, value) :: (oldName, newName) :: rest
    else (oldName, newName) :: renameInsert key value rest

/-- Whether any mapping value equals `value`. -/
def renameContainsValue (mapping : RenameMap) (value : Nat) : Bool :=
  match mapping with
  | [] => false
  | (_, newName) :: rest =>
    if newName = value then true else renameContainsValue rest value

/-- First mapping entry (by old-name order) whose new name equals `value`. -/
def findRenameByNew (mapping : RenameMap) (value : Nat) : Option (Nat × Nat) :=
  match mapping with
  | [] => none
  | pair :: rest =>
    if pair.2 = value then some pair else findRenameByNew rest value

/-- Exact schema shape equality (structural body and `$ref` targets). -/
def sameSchemaShape (a b : SchemaView) : Bool :=
  decide (a.shape = b.shape ∧ a.refs = b.refs)

/-- Reference-erased skeleton equality (all `$ref` targets replaced by 0). -/
def sameSchemaSkeleton (a b : SchemaView) : Bool :=
  decide (a.shape = b.shape ∧
    a.refs.map (fun _ => 0) = b.refs.map (fun _ => 0))

/-- Rewrite `$ref` targets through a rename mapping. -/
def normalizeRefs (mapping : RenameMap) (refs : List Nat) : List Nat :=
  refs.map fun reference =>
    match renameGet mapping reference with
    | some newName => newName
    | none => reference

/-- Whether normalizing the old schema's refs under the tentative mapping
equals the new schema exactly. -/
def normalizedSchemaMatches (mapping : RenameMap) (old new : SchemaView) : Bool :=
  decide (old.shape = new.shape ∧ normalizeRefs mapping old.refs = new.refs)

/-- Whether every aligned `$ref` change follows a rename mapping (or is
unchanged); length mismatch is not suppressed. -/
def refsFollowRename (mapping : RenameMap) : List Nat → List Nat → Bool
  | [], [] => true
  | oldRef :: oldRefs, newRef :: newRefs =>
    (decide (oldRef = newRef) ||
      decide (renameGet mapping oldRef = some newRef)) &&
      refsFollowRename mapping oldRefs newRefs
  | _, _ => false

/-- Lock byte-identical same-name schemas so a cascade cannot steal them. -/
def lockUnchangedSchemas (fromSchemas toSchemas : List SchemaView) :
    RenameMap × List Nat :=
  fromSchemas.foldl (fun state oldSchema =>
    match findSchemaByName oldSchema.name toSchemas with
    | none => state
    | some newSchema =>
      if sameSchemaShape oldSchema newSchema then
        (renameInsert oldSchema.name oldSchema.name state.1,
          oldSchema.name :: state.2)
      else state) ([], [])

structure RenameState where
  mapping : RenameMap
  usedNew : List Nat
  progress : Bool

/-- One pairing pass over schemas in sorted old-name order. -/
def schemaRenamesStep (fromSchemas toSchemas : List SchemaView)
    (state : RenameState) : RenameState :=
  fromSchemas.foldl (fun current oldSchema =>
    match renameGet current.mapping oldSchema.name with
    | some _ => current
    | none =>
      let candidates := toSchemas.filter fun newSchema =>
        !(current.usedNew.contains newSchema.name) &&
        sameSchemaSkeleton oldSchema newSchema &&
        normalizedSchemaMatches
          (renameInsert oldSchema.name newSchema.name current.mapping)
          oldSchema newSchema
      match candidates with
      | [newSchema] =>
        { mapping := renameInsert oldSchema.name newSchema.name current.mapping,
          usedNew := newSchema.name :: current.usedNew,
          progress := true }
      | _ => current) state

/-- Fuel-bounded pairing passes; enough fuel reaches the fixed point. -/
def schemaRenamesLoop (fuel : Nat) (fromSchemas toSchemas : List SchemaView)
    (state : RenameState) : RenameState :=
  match fuel with
  | 0 => state
  | fuel + 1 =>
    let next := schemaRenamesStep fromSchemas toSchemas state
    if next.progress then
      schemaRenamesLoop fuel fromSchemas toSchemas { next with progress := false }
    else next

/-- Walk a rename chain from a removed start to see whether it reaches a
genuinely added new name. -/
def walkAnchored (fuel : Nat) (fromSchemas toSchemas : List SchemaView)
    (mapping : RenameMap) (path : List Nat) (current : Nat) : List Nat :=
  match fuel with
  | 0 => []
  | fuel + 1 =>
    if path.contains current then []
    else
      match renameGet mapping current with
      | none => []
      | some newName =>
        let path' := current :: path
        if !(hasSchemaName newName fromSchemas) then path'
        else walkAnchored fuel fromSchemas toSchemas mapping path' newName

/-- Keep only rename chains anchored by a genuinely removed old name and a
genuinely added new name; pure permutations/cycles are discarded together. -/
def anchorRenames (fromSchemas toSchemas : List SchemaView)
    (mapping : RenameMap) : RenameMap :=
  let anchored := mapping.foldl (fun acc pair =>
    let start := pair.1
    if hasSchemaName start toSchemas then acc
    else
      let path := walkAnchored (mapping.length + 1) fromSchemas toSchemas
        mapping [] start
      path.foldl (fun acc name =>
        if acc.contains name then acc else name :: acc) acc) []
  mapping.filter fun pair =>
    decide (pair.1 ≠ pair.2) && anchored.contains pair.1

/-- Anchored schema rename pairing and chain pruning over sorted schema views. -/
def schemaRenames (fromSchemas toSchemas : List SchemaView) : RenameMap :=
  let fromSorted := sortSchemas fromSchemas
  let toSorted := sortSchemas toSchemas
  let locked := lockUnchangedSchemas fromSorted toSorted
  let state := schemaRenamesLoop (fromSorted.length + 1) fromSorted toSorted
    { mapping := locked.1, usedNew := locked.2, progress := false }
  anchorRenames fromSorted toSorted state.mapping

/-- Likely-rename hint for a removed schema name from the anchored mapping. -/
def hintForRemoved (mapping : RenameMap) (oldName : Nat) : Option LikelyRename :=
  match renameGet mapping oldName with
  | none => none
  | some newName => some { fromName := oldName, toName := newName }

/-- Likely-rename hint for an added schema name from the anchored mapping. -/
def hintForAdded (mapping : RenameMap) (newName : Nat) : Option LikelyRename :=
  match findRenameByNew mapping newName with
  | none => none
  | some pair => some { fromName := pair.1, toName := pair.2 }

/-- Missing schema delta with an anchored likely-rename hint. -/
def missingSchemaDelta (mapping : RenameMap) (schema : SchemaView) : Delta :=
  { deltaClass := .missing,
    target := schema.name,
    likelyRename := hintForRemoved mapping schema.name }

/-- Added schema delta with an anchored likely-rename hint. -/
def addedSchemaDelta (mapping : RenameMap) (schema : SchemaView) : Delta :=
  { deltaClass := .added,
    target := schema.name,
    likelyRename := hintForAdded mapping schema.name }

/-- Same-name diff is skipped only when the old name moved away and the new
name was reused by another old schema (cascade/swap reuse). -/
def skipSameNameDiff (mapping : RenameMap) (name : Nat) : Bool :=
  let renamedAway :=
    match renameGet mapping name with
    | none => false
    | some newName => decide (newName ≠ name)
  renamedAway && renameContainsValue mapping name

/-- Whether a same-name schema pair has a structural difference that is not
just `$ref` changes following a rename. -/
def schemaChanged (mapping : RenameMap) (oldSchema newSchema : SchemaView) : Bool :=
  decide (oldSchema.shape ≠ newSchema.shape) ||
    !(refsFollowRename mapping oldSchema.refs newSchema.refs)

/-- Unfiltered schema diff body using anchored renames and ref suppression. -/
def schemaDiffBase (mapping : RenameMap)
    (fromSchemas toSchemas : List SchemaView) : List Delta :=
  let removed :=
    fromSchemas.filter (fun schema => !hasSchemaName schema.name toSchemas)
  let added :=
    toSchemas.filter (fun schema => !hasSchemaName schema.name fromSchemas)
  let missingDeltas := removed.map (fun schema => missingSchemaDelta mapping schema)
  let addedDeltas := added.map (fun schema => addedSchemaDelta mapping schema)
  let changedDeltas :=
    (fromSchemas.filter (fun oldSchema =>
      match findSchemaByName oldSchema.name toSchemas with
      | none => false
      | some newSchema =>
        if skipSameNameDiff mapping oldSchema.name then false
        else schemaChanged mapping oldSchema newSchema)).map
      (fun schema => deltaChanged schema.name)
  missingDeltas ++ addedDeltas ++ changedDeltas

/-- Schema diff: anchored missing/added pairs and same-name changed deltas. -/
def diffSchemaList (mapping : RenameMap)
    (fromSchemas toSchemas : List SchemaView) : List Delta :=
  if fromSchemas = toSchemas then []
  else
    let base := schemaDiffBase mapping fromSchemas toSchemas
    if base.isEmpty then [deltaChanged 0] else base

/-- Path-item-reference shape diff. -/
def diffPathRefs (fromRefs toRefs : List (Option Nat)) : List Delta :=
  if fromRefs = toRefs then []
  else [deltaChanged 0]

/-- Diff two fingerprints deterministically into classified deltas. -/
def diffFingerprints (fromDoc toDoc : Fingerprint) : List Delta :=
  let renames := schemaRenames fromDoc.schemas toDoc.schemas
  diffOperationList fromDoc.operations toDoc.operations ++
    diffSchemaList renames fromDoc.schemas toDoc.schemas ++
    diffPathRefs fromDoc.pathItemRefs toDoc.pathItemRefs

/-! ## Supporting lemmas -/

/-- A field appended at the end does not change another field's first value. -/
theorem fieldValue_append_other (field f value : Nat) (shape : Shape)
    (h : f ≠ field) :
    fieldValue f (shape ++ [(field, value)]) = fieldValue f shape := by
  induction shape with
  | nil =>
    simp [fieldValue, Ne.symm h]
  | cons entry rest ih =>
    unfold fieldValue
    by_cases hf : entry.1 = f
    · simp [hf]
    · simp [hf, ih]

/-- Pointwise equality of maps from a finite key list. -/
theorem map_eq_map_iff_forall_mem {α β : Type} (keys : List α) (f g : α → β) :
    keys.map f = keys.map g ↔ ∀ key ∈ keys, f key = g key := by
  induction keys with
  | nil => simp
  | cons key rest ih =>
    simp only [List.map_cons, List.cons.injEq, ih, List.mem_cons]
    constructor
    · intro h
      intro x hx
      rcases hx with rfl | hmem
      · exact h.1
      · exact h.2 x hmem
    · intro h
      exact ⟨h key (Or.inl rfl), fun x hx => h x (Or.inr hx)⟩

/-- Appending a prose field leaves the canonical structural shape unchanged. -/
theorem canonicalShape_append_prose (field value : Nat) (shape : Shape)
    (hprose : isProseField field = true) :
    canonicalShape (shape ++ [(field, value)]) = canonicalShape shape := by
  unfold canonicalShape
  apply (map_eq_map_iff_forall_mem structuralFields
    (fun f => fieldValue f (shape ++ [(field, value)]))
    (fun f => fieldValue f shape)).mpr
  intro f hf
  have hf_lt : f < 39 := by
    simpa [structuralFields] using hf
  have hfield : 39 ≤ field ∧ field < 49 := by
    simpa [isProseField] using hprose
  have hne : f ≠ field := by omega
  exact fieldValue_append_other field f value shape hne

/-- Prose-only edits commute with operation canonicalization. -/
theorem canonicalOperation_proseEdit (operation : OperationEntry)
    (field value : Nat) (hprose : isProseField field = true) :
    canonicalOperation { operation with shape := appendField field value operation.shape } =
      canonicalOperation operation := by
  simp [canonicalOperation, appendField, canonicalShape_append_prose field value operation.shape hprose]

/-- Prose-only edits commute with schema canonicalization. -/
theorem canonicalSchema_proseEdit (schema : SchemaEntry)
    (field value : Nat) (hprose : isProseField field = true) :
    canonicalSchema { schema with shape := appendField field value schema.shape } =
      canonicalSchema schema := by
  simp [canonicalSchema, appendField, canonicalShape_append_prose field value schema.shape hprose]

/-- Mapping a prose-edited operation list is identical to the original map. -/
theorem map_canonicalOperation_proseEdit (operations : List OperationEntry)
    (field value : Nat) (hprose : isProseField field = true) :
    (operations.map fun operation =>
      { operation with shape := appendField field value operation.shape }).map canonicalOperation =
      operations.map canonicalOperation := by
  induction operations with
  | nil => rfl
  | cons operation rest ih =>
    simp only [List.map_cons]
    rw [canonicalOperation_proseEdit operation field value hprose, ih]

/-- Mapping a prose-edited schema list is identical to the original map. -/
theorem map_canonicalSchema_proseEdit (schemas : List SchemaEntry)
    (field value : Nat) (hprose : isProseField field = true) :
    (schemas.map fun schema =>
      { schema with shape := appendField field value schema.shape }).map canonicalSchema =
      schemas.map canonicalSchema := by
  induction schemas with
  | nil => rfl
  | cons schema rest ih =>
    simp only [List.map_cons]
    rw [canonicalSchema_proseEdit schema field value hprose, ih]

/-- Membership characterization of `hasSchemaName`. -/
theorem hasSchemaName_true_iff (name : Nat) (schemas : List SchemaView) :
    hasSchemaName name schemas = true ↔ ∃ schema ∈ schemas, schema.name = name := by
  induction schemas with
  | nil => simp [hasSchemaName]
  | cons schema rest ih =>
    unfold hasSchemaName
    by_cases h : schema.name = name
    · simp [h]
    · simp [h, ih]

/-- Falsity characterization of `hasSchemaName`. -/
theorem hasSchemaName_false_iff (name : Nat) (schemas : List SchemaView) :
    hasSchemaName name schemas = false ↔ ∀ schema ∈ schemas, schema.name ≠ name := by
  induction schemas with
  | nil => simp [hasSchemaName]
  | cons schema rest ih =>
    unfold hasSchemaName
    by_cases h : schema.name = name
    · simp [h]
    · simp [h, ih]

private theorem diffOperationList_ne_nil (fromOps toOps : List OperationView)
    (hne : fromOps ≠ toOps) :
    diffOperationList fromOps toOps ≠ [] := by
  unfold diffOperationList
  by_cases h : fromOps = toOps
  · exact absurd h hne
  · simp only [h, ite_false]
    by_cases hbase : (operationDiffBase fromOps toOps).isEmpty = true
    · simp [hbase]
    · have hfalse : (operationDiffBase fromOps toOps).isEmpty = false := by
        cases hb : (operationDiffBase fromOps toOps).isEmpty <;> simp_all
      simp only [hfalse, Bool.false_eq_true, ite_false]
      intro hnil
      rw [hnil] at hfalse
      simp at hfalse

/-- Operation diff is empty exactly when the operation lists are equal. -/
theorem diffOperationList_eq_nil_iff (fromOps toOps : List OperationView) :
    diffOperationList fromOps toOps = [] ↔ fromOps = toOps := by
  by_cases h : fromOps = toOps
  · simp [diffOperationList, h]
  · constructor
    · intro hnil
      exact absurd hnil (diffOperationList_ne_nil fromOps toOps h)
    · intro heq
      exact absurd heq h

private theorem diffSchemaList_ne_nil (mapping : RenameMap)
    (fromSchemas toSchemas : List SchemaView)
    (hne : fromSchemas ≠ toSchemas) :
    diffSchemaList mapping fromSchemas toSchemas ≠ [] := by
  unfold diffSchemaList
  by_cases h : fromSchemas = toSchemas
  · exact absurd h hne
  · simp only [h, ite_false]
    by_cases hbase : (schemaDiffBase mapping fromSchemas toSchemas).isEmpty = true
    · simp [hbase]
    · have hfalse : (schemaDiffBase mapping fromSchemas toSchemas).isEmpty = false := by
        cases hb : (schemaDiffBase mapping fromSchemas toSchemas).isEmpty <;> simp_all
      simp only [hfalse, Bool.false_eq_true, ite_false]
      intro hnil
      rw [hnil] at hfalse
      simp at hfalse

/-- Schema diff is empty exactly when the schema lists are equal. -/
theorem diffSchemaList_eq_nil_iff (mapping : RenameMap)
    (fromSchemas toSchemas : List SchemaView) :
    diffSchemaList mapping fromSchemas toSchemas = [] ↔ fromSchemas = toSchemas := by
  by_cases h : fromSchemas = toSchemas
  · simp [diffSchemaList, h]
  · constructor
    · intro hnil
      exact absurd hnil (diffSchemaList_ne_nil mapping fromSchemas toSchemas h)
    · intro heq
      exact absurd heq h

/-- Path-ref diff is empty exactly when the shapes are equal. -/
theorem diffPathRefs_eq_nil_iff (fromRefs toRefs : List (Option Nat)) :
    diffPathRefs fromRefs toRefs = [] ↔ fromRefs = toRefs := by
  unfold diffPathRefs
  by_cases h : fromRefs = toRefs
  · simp [h]
  · simp [h]

/-- Fingerprint diff is empty exactly when the structural components agree. -/
theorem diffFingerprints_eq_nil_iff (fromDoc toDoc : Fingerprint) :
    diffFingerprints fromDoc toDoc = [] ↔
      fromDoc.operations = toDoc.operations ∧ fromDoc.schemas = toDoc.schemas ∧
        fromDoc.pathItemRefs = toDoc.pathItemRefs := by
  unfold diffFingerprints
  rw [List.append_eq_nil_iff, List.append_eq_nil_iff,
    diffOperationList_eq_nil_iff, diffSchemaList_eq_nil_iff, diffPathRefs_eq_nil_iff]
  constructor
  · intro h
    exact ⟨h.1.1, h.1.2, h.2⟩
  · intro h
    exact ⟨⟨h.1, h.2.1⟩, h.2.2⟩

/-- A delta in the schema diff is also a delta in the full fingerprint diff. -/
theorem mem_diffFingerprints_of_mem_schema (fromDoc toDoc : Fingerprint)
    (delta : Delta)
    (hmem : delta ∈ diffSchemaList (schemaRenames fromDoc.schemas toDoc.schemas)
      fromDoc.schemas toDoc.schemas) :
    delta ∈ diffFingerprints fromDoc toDoc := by
  unfold diffFingerprints
  simp [List.mem_append, hmem]

private theorem mem_insertByKey {α : Type} (key : α → Nat) (item x : α)
    (items : List α) :
    x ∈ insertByKey key item items ↔ x = item ∨ x ∈ items := by
  induction items with
  | nil => simp [insertByKey]
  | cons head tail ih =>
    unfold insertByKey
    by_cases h : key item < key head
    · simp [h]
    · simp [h, ih, or_left_comm]

private theorem insertByKey_sorted {α : Type} (key : α → Nat) (item : α) :
    ∀ (items : List α), SortedByKey key items →
      SortedByKey key (insertByKey key item items) := by
  intro items
  induction items with
  | nil =>
    intro _
    simp [insertByKey, SortedByKey]
  | cons head tail ih =>
    intro hsorted
    rcases hsorted with ⟨hhead, htailSorted⟩
    unfold insertByKey
    by_cases h : key item < key head
    · simp only [h, ite_true]
      unfold SortedByKey
      constructor
      · intro y hy
        rcases List.mem_cons.mp hy with hyEq | hyTail
        · subst hyEq
          exact Nat.le_of_lt h
        · exact Nat.le_trans (Nat.le_of_lt h) (hhead y hyTail)
      · exact ⟨hhead, htailSorted⟩
    · simp only [h, ite_false]
      unfold SortedByKey
      constructor
      · intro y hy
        rcases (mem_insertByKey key item y tail).mp hy with hyEq | hyTail
        · rw [hyEq]
          have : key head ≤ key item := by omega
          exact this
        · exact hhead y hyTail
      · exact ih htailSorted

private theorem sortByKey_sorted {α : Type} (key : α → Nat) :
    ∀ items : List α, SortedByKey key (sortByKey key items) := by
  intro items
  induction items with
  | nil => simp [sortByKey, SortedByKey]
  | cons item rest ih =>
    simp only [sortByKey, List.foldr_cons]
    exact insertByKey_sorted key item (sortByKey key rest) ih

private theorem perm_insertByKey {α : Type} (key : α → Nat) (item : α) :
    ∀ items : List α, List.Perm (item :: items) (insertByKey key item items) := by
  intro items
  induction items with
  | nil => simp [insertByKey]
  | cons head tail ih =>
    unfold insertByKey
    by_cases h : key item < key head
    · simp [h]
    · simp only [h, ite_false]
      have hswap : List.Perm (item :: head :: tail) (head :: item :: tail) :=
        List.Perm.swap head item tail
      have hcons : List.Perm (head :: item :: tail)
          (head :: insertByKey key item tail) :=
        List.Perm.cons head ih
      exact List.Perm.trans hswap hcons

private theorem perm_sortByKey {α : Type} (key : α → Nat) :
    ∀ items : List α, List.Perm items (sortByKey key items) := by
  intro items
  induction items with
  | nil => exact List.Perm.nil
  | cons item rest ih =>
    simp only [sortByKey, List.foldr_cons]
    exact List.Perm.trans (List.Perm.cons item ih)
      (perm_insertByKey key item (sortByKey key rest))

private theorem keysUnique_of_perm {α : Type} (key : α → Nat)
    {xs ys : List α} (hperm : List.Perm xs ys)
    (hunique : KeysUnique key xs) : KeysUnique key ys := by
  intro a ha b hb hk
  exact hunique a ((hperm.mem_iff).mpr ha) b ((hperm.mem_iff).mpr hb) hk

private theorem keysUnique_sortByKey {α : Type} (key : α → Nat)
    {items : List α} (hunique : KeysUnique key items) :
    KeysUnique key (sortByKey key items) :=
  keysUnique_of_perm key (perm_sortByKey key items) hunique

private theorem sorted_perm_eq {α : Type} (key : α → Nat) :
    ∀ (xs ys : List α), SortedByKey key xs → SortedByKey key ys →
      KeysUnique key xs → List.Perm xs ys → xs = ys := by
  intro xs
  induction xs with
  | nil =>
    intro ys _ _ _ hperm
    have hlen := hperm.length_eq
    cases ys with
    | nil => rfl
    | cons y ys => simp at hlen
  | cons x xs ih =>
    intro ys hxsSorted hysSorted hunique hperm
    cases ys with
    | nil =>
      have hlen := hperm.length_eq
      simp at hlen
    | cons y ys =>
      rcases hxsSorted with ⟨hxHead, hxsTail⟩
      rcases hysSorted with ⟨hyHead, hysTail⟩
      have hxMem : x ∈ y :: ys := (hperm.mem_iff).mp (by simp)
      have hyMem : y ∈ x :: xs := (hperm.symm.mem_iff).mp (by simp)
      have hxy : x = y := by
        by_cases heq : x = y
        · exact heq
        · rcases List.mem_cons.mp hxMem with hxEq | hxTail
          · exact absurd hxEq heq
          · rcases List.mem_cons.mp hyMem with hyEq | hyTail
            · exact absurd hyEq.symm heq
            · have hle1 : key y ≤ key x := hyHead x hxTail
              have hle2 : key x ≤ key y := hxHead y hyTail
              have hkey : key x = key y := Nat.le_antisymm hle2 hle1
              exact absurd
                (hunique x List.mem_cons_self y
                  (List.mem_cons_of_mem x hyTail) hkey) heq
      cases hxy
      have htailPerm : List.Perm xs ys := List.Perm.cons_inv hperm
      have huniqueTail : KeysUnique key xs := by
        intro a ha b hb hk
        exact hunique a (List.mem_cons_of_mem x ha) b
          (List.mem_cons_of_mem x hb) hk
      have htailEq := ih ys hxsTail hysTail huniqueTail htailPerm
      rw [htailEq]

private theorem sortByKey_eq_of_perm {α : Type} (key : α → Nat)
    {xs ys : List α} (hperm : List.Perm xs ys)
    (hunique : KeysUnique key xs) :
    sortByKey key xs = sortByKey key ys := by
  apply sorted_perm_eq key (sortByKey key xs) (sortByKey key ys)
  · exact sortByKey_sorted key xs
  · exact sortByKey_sorted key ys
  · exact keysUnique_sortByKey key hunique
  · exact List.Perm.trans (perm_sortByKey key xs).symm
      (List.Perm.trans hperm (perm_sortByKey key ys))

private theorem keysUnique_map_canonicalOperation {operations : List OperationEntry}
    (hunique : KeysUnique (fun operation : OperationEntry => operation.key) operations) :
    KeysUnique (fun view : OperationView => view.key)
      (operations.map canonicalOperation) := by
  intro a ha b hb hk
  rcases List.mem_map.mp ha with ⟨a0, ha0, rfl⟩
  rcases List.mem_map.mp hb with ⟨b0, hb0, rfl⟩
  have hEq : a0 = b0 := hunique a0 ha0 b0 hb0 hk
  subst hEq
  rfl

private theorem keysUnique_map_canonicalSchema {schemas : List SchemaEntry}
    (hunique : KeysUnique (fun schema : SchemaEntry => schema.name) schemas) :
    KeysUnique (fun view : SchemaView => view.name)
      (schemas.map canonicalSchema) := by
  intro a ha b hb hk
  rcases List.mem_map.mp ha with ⟨a0, ha0, rfl⟩
  rcases List.mem_map.mp hb with ⟨b0, hb0, rfl⟩
  have hEq : a0 = b0 := hunique a0 ha0 b0 hb0 hk
  subst hEq
  rfl

/-- `sortOperations` output is sorted by key. -/
theorem sortOperations_sorted (operations : List OperationView) :
    SortedByKey (fun operation => operation.key) (sortOperations operations) :=
  sortByKey_sorted (fun operation => operation.key) operations

/-- `sortSchemas` output is sorted by name. -/
theorem sortSchemas_sorted (schemas : List SchemaView) :
    SortedByKey (fun schema => schema.name) (sortSchemas schemas) :=
  sortByKey_sorted (fun schema => schema.name) schemas

/-- Sorting operation views is invariant under permutation of unique-key input. -/
theorem sortOperations_perm_invariant {left right : List OperationView}
    (hperm : List.Perm left right)
    (hunique : KeysUnique (fun operation => operation.key) left) :
    sortOperations left = sortOperations right := by
  unfold sortOperations
  exact sortByKey_eq_of_perm (fun operation => operation.key) hperm hunique

/-- Sorting schema views is invariant under permutation of unique-name input. -/
theorem sortSchemas_perm_invariant {left right : List SchemaView}
    (hperm : List.Perm left right)
    (hunique : KeysUnique (fun schema => schema.name) left) :
    sortSchemas left = sortSchemas right := by
  unfold sortSchemas
  exact sortByKey_eq_of_perm (fun schema => schema.name) hperm hunique

/-- Reordering a contract's operations does not change its fingerprint. -/
theorem fingerprint_operations_perm (contract : Contract)
    (operations : List OperationEntry)
    (hperm : List.Perm contract.operations operations)
    (hunique : KeysUnique (fun operation : OperationEntry => operation.key)
      contract.operations) :
    fingerprint { contract with operations := operations } = fingerprint contract := by
  have hmapPerm : List.Perm (contract.operations.map canonicalOperation)
      (operations.map canonicalOperation) := hperm.map canonicalOperation
  have huniqueMapped := keysUnique_map_canonicalOperation hunique
  have hsort := sortOperations_perm_invariant hmapPerm huniqueMapped
  unfold fingerprint
  simp only
  rw [hsort]

/-- Reordering a contract's schemas does not change its fingerprint. -/
theorem fingerprint_schemas_perm (contract : Contract)
    (schemas : List SchemaEntry)
    (hperm : List.Perm contract.schemas schemas)
    (hunique : KeysUnique (fun schema : SchemaEntry => schema.name)
      contract.schemas) :
    fingerprint { contract with schemas := schemas } = fingerprint contract := by
  have hmapPerm : List.Perm (contract.schemas.map canonicalSchema)
      (schemas.map canonicalSchema) := hperm.map canonicalSchema
  have huniqueMapped := keysUnique_map_canonicalSchema hunique
  have hsort := sortSchemas_perm_invariant hmapPerm huniqueMapped
  unfold fingerprint
  simp only
  rw [hsort]

/-- Reordering operations and schemas (with unique keys) leaves the fingerprint
unchanged. -/
theorem fingerprint_perm_invariant (fromContract toContract : Contract)
    (hops : List.Perm fromContract.operations toContract.operations)
    (hschemas : List.Perm fromContract.schemas toContract.schemas)
    (hpath : fromContract.pathItemRefs = toContract.pathItemRefs)
    (huniqueOps : KeysUnique (fun operation : OperationEntry => operation.key)
      fromContract.operations)
    (huniqueSchemas : KeysUnique (fun schema : SchemaEntry => schema.name)
      fromContract.schemas) :
    fingerprint fromContract = fingerprint toContract := by
  unfold fingerprint
  have hsortOps : sortOperations (toContract.operations.map canonicalOperation) =
      sortOperations (fromContract.operations.map canonicalOperation) := by
    exact (sortOperations_perm_invariant (hops.map canonicalOperation)
      (keysUnique_map_canonicalOperation huniqueOps)).symm
  have hsortSchemas : sortSchemas (toContract.schemas.map canonicalSchema) =
      sortSchemas (fromContract.schemas.map canonicalSchema) := by
    exact (sortSchemas_perm_invariant (hschemas.map canonicalSchema)
      (keysUnique_map_canonicalSchema huniqueSchemas)).symm
  rw [hsortOps, hsortSchemas, hpath]

/-! ## Public theorems -/

/-- Determinism: the same contract yields the same fingerprint. -/
theorem deterministic (contract : Contract) :
    fingerprint contract = fingerprint contract := by
  rfl

/-- A prose-only edit per the canonical split yields an identical fingerprint. -/
theorem prose_edit_invariant (contract : Contract) (field value : Nat)
    (hprose : isProseField field = true) :
    fingerprint (proseEditContract contract field value) = fingerprint contract := by
  unfold fingerprint proseEditContract
  rw [map_canonicalOperation_proseEdit contract.operations field value hprose,
    map_canonicalSchema_proseEdit contract.schemas field value hprose]

/-- A schema rename surfaces as a missing delta plus an added delta, never a
silent pass or a collapsed rename. -/
theorem rename_is_remove_add (fromDoc toDoc : Fingerprint) (oldName newName : Nat)
    (hOld : hasSchemaName oldName fromDoc.schemas = true)
    (hNew : hasSchemaName newName toDoc.schemas = true)
    (hOldGone : hasSchemaName oldName toDoc.schemas = false)
    (hNewAbsent : hasSchemaName newName fromDoc.schemas = false) :
    (∃ delta ∈ diffFingerprints fromDoc toDoc,
      delta.deltaClass = .missing ∧ delta.target = oldName) ∧
    (∃ delta ∈ diffFingerprints fromDoc toDoc,
      delta.deltaClass = .added ∧ delta.target = newName) := by
  have hne : fromDoc.schemas ≠ toDoc.schemas := by
    intro heq
    have htrue : hasSchemaName oldName toDoc.schemas = true := by
      rw [← heq]
      exact hOld
    rw [hOldGone] at htrue
    simp at htrue
  rcases (hasSchemaName_true_iff oldName fromDoc.schemas).mp hOld with ⟨oldSchema, hOldMem, hOldName⟩
  rcases (hasSchemaName_true_iff newName toDoc.schemas).mp hNew with ⟨newSchema, hNewMem, hNewName⟩
  have hOldNotInTo : hasSchemaName oldSchema.name toDoc.schemas = false := by
    rw [hOldName]
    exact hOldGone
  have hNewNotInFrom : hasSchemaName newSchema.name fromDoc.schemas = false := by
    rw [hNewName]
    exact hNewAbsent
  let mapping := schemaRenames fromDoc.schemas toDoc.schemas
  let removed := fromDoc.schemas.filter (fun schema => !hasSchemaName schema.name toDoc.schemas)
  let added := toDoc.schemas.filter (fun schema => !hasSchemaName schema.name fromDoc.schemas)
  have hOldRemoved : oldSchema ∈ removed := by
    refine List.mem_filter.mpr ⟨hOldMem, ?_⟩
    simp [hOldNotInTo]
  have hNewAdded : newSchema ∈ added := by
    refine List.mem_filter.mpr ⟨hNewMem, ?_⟩
    simp [hNewNotInFrom]
  have hOldBase : missingSchemaDelta mapping oldSchema ∈
      schemaDiffBase mapping fromDoc.schemas toDoc.schemas := by
    unfold schemaDiffBase
    simp only [List.mem_append]
    refine Or.inl (Or.inl ?_)
    exact List.mem_map.mpr ⟨oldSchema, by simpa [removed] using hOldRemoved, rfl⟩
  have hNewBase : addedSchemaDelta mapping newSchema ∈
      schemaDiffBase mapping fromDoc.schemas toDoc.schemas := by
    unfold schemaDiffBase
    simp only [List.mem_append]
    refine Or.inl (Or.inr ?_)
    exact List.mem_map.mpr ⟨newSchema, by simpa [added] using hNewAdded, rfl⟩
  have hBaseNonempty : schemaDiffBase mapping fromDoc.schemas toDoc.schemas ≠ [] := by
    intro hnil
    have := hOldBase
    rw [hnil] at this
    cases this
  have hBaseFalse : (schemaDiffBase mapping fromDoc.schemas toDoc.schemas).isEmpty = false := by
    cases hb : (schemaDiffBase mapping fromDoc.schemas toDoc.schemas).isEmpty
    · rfl
    · exfalso
      apply hBaseNonempty
      simpa using hb
  have hDiffSchemas : diffSchemaList mapping fromDoc.schemas toDoc.schemas =
      schemaDiffBase mapping fromDoc.schemas toDoc.schemas := by
    unfold diffSchemaList
    by_cases h : fromDoc.schemas = toDoc.schemas
    · exact absurd h hne
    · simp [h, hBaseFalse]
  have hOldFinal : missingSchemaDelta mapping oldSchema ∈ diffFingerprints fromDoc toDoc := by
    apply mem_diffFingerprints_of_mem_schema fromDoc toDoc
    change missingSchemaDelta mapping oldSchema ∈
      diffSchemaList mapping fromDoc.schemas toDoc.schemas
    rw [hDiffSchemas]
    exact hOldBase
  have hNewFinal : addedSchemaDelta mapping newSchema ∈ diffFingerprints fromDoc toDoc := by
    apply mem_diffFingerprints_of_mem_schema fromDoc toDoc
    change addedSchemaDelta mapping newSchema ∈
      diffSchemaList mapping fromDoc.schemas toDoc.schemas
    rw [hDiffSchemas]
    exact hNewBase
  constructor
  · refine ⟨missingSchemaDelta mapping oldSchema, hOldFinal, ?_, ?_⟩
    · simp [missingSchemaDelta]
    · exact hOldName
  · refine ⟨addedSchemaDelta mapping newSchema, hNewFinal, ?_, ?_⟩
    · simp [addedSchemaDelta]
    · exact hNewName

/-- Structural completeness: two shapes have the same canonical fingerprint
exactly when every field in the structural field list has the same value. -/
theorem structural_complete (a b : Shape) :
    canonicalShape a = canonicalShape b ↔
      ∀ field ∈ structuralFields, fieldValue field a = fieldValue field b := by
  unfold canonicalShape
  exact map_eq_map_iff_forall_mem structuralFields
    (fun field => fieldValue field a) (fun field => fieldValue field b)

end Nasca.Fingerprint
