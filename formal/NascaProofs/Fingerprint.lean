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
  views. `fingerprint` canonicalizes a `Contract` deterministically, and
  `diffFingerprints` compares two fingerprints by operation key and schema
  name. Schema renames are never collapsed: they surface as a missing delta
  plus an added delta, with a likely-rename hint when shapes match uniquely.

## Boundary

Not modelled here: raw OpenAPI JSON/YAML parsing, JSON-pointer spelling,
canonical media-type/header normalization, SHA-256 subtree digests, the depth
cap, version-changelog text, and published JSON Schema validation. Those are
Rust's responsibility; this file proves what follows once the opaque
structural/prose field split and shapes are supplied.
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

/-- A component schema before canonicalization. -/
structure SchemaEntry where
  name : Nat
  shape : Shape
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
  { name := schema.name, shape := canonicalShape schema.shape }

/-- Insert an operation view by ascending opaque key, preserving equal-key order. -/
def insertOperation (operation : OperationView) : List OperationView → List OperationView
  | [] => [operation]
  | head :: tail =>
    if operation.key < head.key then operation :: head :: tail
    else head :: insertOperation operation tail

/-- Deterministic insertion sort of operation views by key. -/
def sortOperations (operations : List OperationView) : List OperationView :=
  operations.foldl (fun acc operation => insertOperation operation acc) []

/-- Insert a schema view by ascending opaque name, preserving equal-name order. -/
def insertSchema (schema : SchemaView) : List SchemaView → List SchemaView
  | [] => [schema]
  | head :: tail =>
    if schema.name < head.name then schema :: head :: tail
    else head :: insertSchema schema tail

/-- Deterministic insertion sort of schema views by name. -/
def sortSchemas (schemas : List SchemaView) : List SchemaView :=
  schemas.foldl (fun acc schema => insertSchema schema acc) []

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

/-- Missing schema delta with a unique-shape likely-rename hint. -/
def missingSchemaDelta (schema : SchemaView) (added : List SchemaView) : Delta :=
  { deltaClass := .missing,
    target := schema.name,
    likelyRename := (uniqueMatch schema.shape added).map fun newName =>
      { fromName := schema.name, toName := newName } }

/-- Added schema delta with a unique-shape likely-rename hint. -/
def addedSchemaDelta (schema : SchemaView) (removed : List SchemaView) : Delta :=
  { deltaClass := .added,
    target := schema.name,
    likelyRename := (uniqueMatch schema.shape removed).map fun oldName =>
      { fromName := oldName, toName := schema.name } }

/-- Unfiltered schema diff body. -/
def schemaDiffBase (fromSchemas toSchemas : List SchemaView) : List Delta :=
  let removed :=
    fromSchemas.filter (fun schema => !hasSchemaName schema.name toSchemas)
  let added :=
    toSchemas.filter (fun schema => !hasSchemaName schema.name fromSchemas)
  let missingDeltas := removed.map (fun schema => missingSchemaDelta schema added)
  let addedDeltas := added.map (fun schema => addedSchemaDelta schema removed)
  let changedDeltas :=
    (fromSchemas.filter (fun schema =>
      match findSchemaByName schema.name toSchemas with
      | none => false
      | some candidate => decide (candidate.shape ≠ schema.shape))).map
      (fun schema => deltaChanged schema.name)
  missingDeltas ++ addedDeltas ++ changedDeltas

/-- Schema diff: missing and added schema names are never collapsed into a
rename; matching shapes attach a likely-rename hint. -/
def diffSchemaList (fromSchemas toSchemas : List SchemaView) : List Delta :=
  if fromSchemas = toSchemas then []
  else
    let base := schemaDiffBase fromSchemas toSchemas
    if base.isEmpty then [deltaChanged 0] else base

/-- Path-item-reference shape diff. -/
def diffPathRefs (fromRefs toRefs : List (Option Nat)) : List Delta :=
  if fromRefs = toRefs then []
  else [deltaChanged 0]

/-- Diff two fingerprints deterministically into classified deltas. -/
def diffFingerprints (fromDoc toDoc : Fingerprint) : List Delta :=
  diffOperationList fromDoc.operations toDoc.operations ++
    diffSchemaList fromDoc.schemas toDoc.schemas ++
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

private theorem diffSchemaList_ne_nil (fromSchemas toSchemas : List SchemaView)
    (hne : fromSchemas ≠ toSchemas) :
    diffSchemaList fromSchemas toSchemas ≠ [] := by
  unfold diffSchemaList
  by_cases h : fromSchemas = toSchemas
  · exact absurd h hne
  · simp only [h, ite_false]
    by_cases hbase : (schemaDiffBase fromSchemas toSchemas).isEmpty = true
    · simp [hbase]
    · have hfalse : (schemaDiffBase fromSchemas toSchemas).isEmpty = false := by
        cases hb : (schemaDiffBase fromSchemas toSchemas).isEmpty <;> simp_all
      simp only [hfalse, Bool.false_eq_true, ite_false]
      intro hnil
      rw [hnil] at hfalse
      simp at hfalse

/-- Schema diff is empty exactly when the schema lists are equal. -/
theorem diffSchemaList_eq_nil_iff (fromSchemas toSchemas : List SchemaView) :
    diffSchemaList fromSchemas toSchemas = [] ↔ fromSchemas = toSchemas := by
  by_cases h : fromSchemas = toSchemas
  · simp [diffSchemaList, h]
  · constructor
    · intro hnil
      exact absurd hnil (diffSchemaList_ne_nil fromSchemas toSchemas h)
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
theorem mem_diffFingerprints_of_mem_schema (fromDoc toDoc : Fingerprint) (delta : Delta)
    (hmem : delta ∈ diffSchemaList fromDoc.schemas toDoc.schemas) :
    delta ∈ diffFingerprints fromDoc toDoc := by
  unfold diffFingerprints
  simp [List.mem_append, hmem]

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
  let removed := fromDoc.schemas.filter (fun schema => !hasSchemaName schema.name toDoc.schemas)
  let added := toDoc.schemas.filter (fun schema => !hasSchemaName schema.name fromDoc.schemas)
  have hOldRemoved : oldSchema ∈ removed := by
    refine List.mem_filter.mpr ⟨hOldMem, ?_⟩
    simp [hOldNotInTo]
  have hNewAdded : newSchema ∈ added := by
    refine List.mem_filter.mpr ⟨hNewMem, ?_⟩
    simp [hNewNotInFrom]
  have hOldBase : missingSchemaDelta oldSchema added ∈ schemaDiffBase fromDoc.schemas toDoc.schemas := by
    unfold schemaDiffBase
    simp only [List.mem_append]
    refine Or.inl (Or.inl ?_)
    exact List.mem_map.mpr ⟨oldSchema, by simpa [removed] using hOldRemoved, rfl⟩
  have hNewBase : addedSchemaDelta newSchema removed ∈ schemaDiffBase fromDoc.schemas toDoc.schemas := by
    unfold schemaDiffBase
    simp only [List.mem_append]
    refine Or.inl (Or.inr ?_)
    exact List.mem_map.mpr ⟨newSchema, by simpa [added] using hNewAdded, rfl⟩
  have hBaseNonempty : schemaDiffBase fromDoc.schemas toDoc.schemas ≠ [] := by
    intro hnil
    have := hOldBase
    rw [hnil] at this
    cases this
  have hBaseFalse : (schemaDiffBase fromDoc.schemas toDoc.schemas).isEmpty = false := by
    cases hb : (schemaDiffBase fromDoc.schemas toDoc.schemas).isEmpty
    · rfl
    · exfalso
      apply hBaseNonempty
      simpa using hb
  have hDiffSchemas : diffSchemaList fromDoc.schemas toDoc.schemas =
      schemaDiffBase fromDoc.schemas toDoc.schemas := by
    unfold diffSchemaList
    by_cases h : fromDoc.schemas = toDoc.schemas
    · exact absurd h hne
    · simp [h, hBaseFalse]
  have hOldFinal : missingSchemaDelta oldSchema added ∈ diffFingerprints fromDoc toDoc := by
    apply mem_diffFingerprints_of_mem_schema
    rw [hDiffSchemas]
    exact hOldBase
  have hNewFinal : addedSchemaDelta newSchema removed ∈ diffFingerprints fromDoc toDoc := by
    apply mem_diffFingerprints_of_mem_schema
    rw [hDiffSchemas]
    exact hNewBase
  constructor
  · refine ⟨missingSchemaDelta oldSchema added, hOldFinal, ?_, ?_⟩
    · simp [missingSchemaDelta]
    · exact hOldName
  · refine ⟨addedSchemaDelta newSchema removed, hNewFinal, ?_, ?_⟩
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
