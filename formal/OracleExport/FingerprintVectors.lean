/-
# Oracle vectors for `Fingerprint.lean`

* `isStructuralField` / `isProseField` over field ids `0..50` (covering the
  structural, prose and out-of-range boundaries).
* `fieldValue` and `canonicalShape` on representative shapes including prose
  fields, reordered structural fields, duplicates and unknown ids.
* `fingerprint` on base contracts, reordered input operations/schemas, and
  prose-only edits (prose invariance).
* `diffFingerprints` on equal/prose-only pairs, schema renames (with and
  without likely-rename hints), cascade A->B/B->C, self-referential rename,
  swap/reuse/unanchored permutation, `$ref`-follows-rename suppression,
  changed/added/missing schemas and operations, path-item-ref changes, and
  ordering-only fallback deltas.
-/
import NascaProofs.Fingerprint
import OracleExport.Gen

namespace Nasca.Oracle.FingerprintVectors

open Lean Nasca.Fingerprint Nasca.Oracle

def shapeJson (shape : Shape) : Json :=
  arr (shape.map fun entry => arr [toJson entry.1, toJson entry.2])

def optionNatListJson (values : List (Option Nat)) : Json :=
  arr (values.map optNatJson)

def natListJson (values : List Nat) : Json :=
  arr (values.map toJson)

def operationEntryJson (operation : OperationEntry) : Json :=
  Json.mkObj [("key", toJson operation.key), ("shape", shapeJson operation.shape)]

def schemaEntryJson (schema : SchemaEntry) : Json :=
  Json.mkObj [
    ("name", toJson schema.name),
    ("shape", shapeJson schema.shape),
    ("refs", natListJson schema.refs)
  ]

def contractJson (contract : Contract) : Json :=
  Json.mkObj [
    ("operations", arr (contract.operations.map operationEntryJson)),
    ("schemas", arr (contract.schemas.map schemaEntryJson)),
    ("pathItemRefs", shapeJson contract.pathItemRefs)
  ]

def operationViewJson (operation : OperationView) : Json :=
  Json.mkObj [("key", toJson operation.key), ("shape", optionNatListJson operation.shape)]

def schemaViewJson (schema : SchemaView) : Json :=
  Json.mkObj [
    ("name", toJson schema.name),
    ("shape", optionNatListJson schema.shape),
    ("refs", natListJson schema.refs)
  ]

def fingerprintJson (document : Fingerprint) : Json :=
  Json.mkObj [
    ("version", toJson document.version),
    ("operations", arr (document.operations.map operationViewJson)),
    ("schemas", arr (document.schemas.map schemaViewJson)),
    ("pathItemRefs", optionNatListJson document.pathItemRefs)
  ]

def deltaClassName : DeltaClass → String
  | .added => "added"
  | .missing => "missing"
  | .changed => "changed"

def likelyRenameJson (hint : LikelyRename) : Json :=
  Json.mkObj [("fromName", toJson hint.fromName), ("toName", toJson hint.toName)]

def deltaJson (delta : Delta) : Json :=
  Json.mkObj [
    ("deltaClass", toJson (deltaClassName delta.deltaClass)),
    ("target", toJson delta.target),
    ("likelyRename", match delta.likelyRename with
      | none => Json.null
      | some hint => likelyRenameJson hint)
  ]

def shapeSamples : List Shape := [
  [],
  [(0, 11), (14, 22), (38, 33)],
  [(39, 1), (40, 2), (48, 3)],
  [(39, 1), (14, 22), (0, 11), (14, 99), (99, 7)],
  [(27, 5), (15, 6), (39, 7)]
]

def fieldSamples : List Nat := List.range 51

def baseContract : Contract :=
  { operations := [
      { key := 20, shape := [(14, 2), (15, 3), (39, 7)] },
      { key := 10, shape := [(14, 1), (15, 2), (40, 8)] }
    ],
    schemas := [
      { name := 1, shape := [(14, 1), (15, 2), (39, 7)], refs := [] }
    ],
    pathItemRefs := [(0, 1)] }

def reorderedContract : Contract :=
  { baseContract with
    operations := baseContract.operations.reverse,
    schemas := baseContract.schemas.reverse }

def proseEditedContract : Contract :=
  proseEditContract baseContract 41 12345

def schemaShape (fields : Shape) : List (Option Nat) := canonicalShape fields

def mkView (name : Nat) (fields : Shape) (refs : List Nat) : SchemaView :=
  { name := name, shape := schemaShape fields, refs := refs }

def baseFp : Fingerprint := fingerprint baseContract

def schemaOne : SchemaView := mkView 1 [(14, 1), (15, 2), (39, 7)] []
def schemaOneChanged : SchemaView := mkView 1 [(14, 9), (15, 2), (39, 7)] []
def schemaTwoSame : SchemaView := mkView 2 [(14, 1), (15, 2), (39, 7)] []
def schemaTwoOther : SchemaView := mkView 2 [(14, 8), (15, 2), (39, 7)] []

def renameFp : Fingerprint :=
  { baseFp with schemas := [schemaTwoSame] }

def renameChangedShapeFp : Fingerprint :=
  { baseFp with schemas := [schemaTwoOther] }

def twoAddedSameShapeFp : Fingerprint :=
  { baseFp with schemas := [
      schemaTwoSame,
      { name := 3, shape := schemaOne.shape, refs := [] }
    ] }

def addedFp : Fingerprint :=
  { baseFp with schemas := baseFp.schemas ++ [schemaTwoOther] }

def missingFp : Fingerprint :=
  { baseFp with schemas := [] }

def changedFp : Fingerprint :=
  { baseFp with schemas := [schemaOneChanged] }

def selfRefRenameFrom : Fingerprint :=
  { baseFp with schemas := [mkView 1 [(14, 1)] [1]] }
def selfRefRenameTo : Fingerprint :=
  { baseFp with schemas := [mkView 2 [(14, 1)] [2]] }

def cascadeFrom : Fingerprint :=
  { baseFp with schemas := [
      mkView 1 [(14, 1)] [2],
      mkView 2 [(14, 2)] []
    ] }
def cascadeTo : Fingerprint :=
  { baseFp with schemas := [
      mkView 2 [(14, 1)] [3],
      mkView 3 [(14, 2)] []
    ] }

def swapFrom : Fingerprint :=
  { baseFp with schemas := [
      mkView 1 [(14, 1)] [],
      mkView 2 [(14, 2)] []
    ] }
def swapTo : Fingerprint :=
  { baseFp with schemas := [
      mkView 1 [(14, 2)] [],
      mkView 2 [(14, 1)] []
    ] }

def reuseFrom : Fingerprint :=
  { baseFp with schemas := [
      mkView 1 [(14, 1)] [],
      mkView 2 [(14, 2)] []
    ] }
def reuseTo : Fingerprint :=
  { baseFp with schemas := [
      mkView 1 [(14, 9)] [],
      mkView 3 [(14, 2)] []
    ] }

def refFollowsRenameFrom : Fingerprint :=
  { baseFp with schemas := [
      mkView 1 [(14, 1)] [],
      mkView 2 [(14, 7)] [1]
    ] }
def refFollowsRenameTo : Fingerprint :=
  { baseFp with schemas := [
      mkView 3 [(14, 1)] [],
      mkView 2 [(14, 7)] [3]
    ] }

def refSwapFrom : Fingerprint :=
  { baseFp with schemas := [
      mkView 1 [(14, 1)] [],
      mkView 2 [(14, 2)] [],
      mkView 4 [(14, 7)] [1]
    ] }
def refSwapTo : Fingerprint :=
  { baseFp with schemas := [
      mkView 1 [(14, 2)] [],
      mkView 2 [(14, 1)] [],
      mkView 4 [(14, 7)] [2]
    ] }

def operationAddedFp : Fingerprint :=
  { baseFp with operations := baseFp.operations ++ [
      { key := 30, shape := schemaShape [(14, 3)] }
    ] }

def operationMissingFp : Fingerprint :=
  { baseFp with operations := [] }

def operationChangedFp : Fingerprint :=
  { baseFp with operations := baseFp.operations.map fun operation =>
      if operation.key = 10 then
        { operation with shape := schemaShape [(14, 99), (15, 2)] }
      else operation }

def reorderedFp : Fingerprint :=
  { baseFp with operations := baseFp.operations.reverse }

def pathRefsChangedFp : Fingerprint :=
  { baseFp with pathItemRefs := canonicalShape [(0, 2)] }

def diffCases : List (Fingerprint × Fingerprint) := [
  (baseFp, baseFp),
  (baseFp, fingerprint reorderedContract),
  (baseFp, fingerprint proseEditedContract),
  (baseFp, renameFp),
  (baseFp, renameChangedShapeFp),
  (baseFp, twoAddedSameShapeFp),
  (selfRefRenameFrom, selfRefRenameTo),
  (cascadeFrom, cascadeTo),
  (swapFrom, swapTo),
  (reuseFrom, reuseTo),
  (refFollowsRenameFrom, refFollowsRenameTo),
  (refSwapFrom, refSwapTo),
  (baseFp, addedFp),
  (baseFp, missingFp),
  (baseFp, changedFp),
  (baseFp, operationAddedFp),
  (baseFp, operationMissingFp),
  (baseFp, operationChangedFp),
  (baseFp, reorderedFp),
  (baseFp, pathRefsChangedFp),
  (changedFp, baseFp)
]

def fieldValueCases : List (Nat × Shape) := [
  (0, [(0, 5), (1, 6)]),
  (14, [(39, 1), (14, 22), (14, 99)]),
  (39, [(39, 1), (40, 2)]),
  (7, [(0, 5), (1, 6)]),
  (14, [])
]

def vectors : Vectors := {
  model := "Fingerprint"
  leanFile := "Fingerprint"
  notes := [
    encodingNote,
    "Shape is [[fieldId, valueId]]; Option Nat is null or a Nat; Fingerprint is {\"version\": Nat, \"operations\": [{\"key\": Nat, \"shape\": [Option Nat]}], \"schemas\": [{\"name\": Nat, \"shape\": [Option Nat], \"refs\": [Nat]}], \"pathItemRefs\": [Option Nat]}.",
    "Delta is {\"deltaClass\": \"added\"|\"missing\"|\"changed\", \"target\": Nat, \"likelyRename\": null or {\"fromName\": Nat, \"toName\": Nat}}.",
    "Field ids 0..38 are structural, 39..48 are prose, and ids outside both ranges are ignored by canonicalShape.",
    "fingerprint inputs are Contracts: {\"operations\": [{\"key\": Nat, \"shape\": Shape}], \"schemas\": [{\"name\": Nat, \"shape\": Shape, \"refs\": [Nat]}], \"pathItemRefs\": Shape}.",
    "diffFingerprints inputs are {\"from\": Fingerprint, \"to\": Fingerprint}; schema renames use anchored chains with ref-normalized pairing, cascade/swap reuse suppression, and ref-follows-rename suppression; prose-only edits produce an empty diff."
  ]
  fns := [
    { lean := "isStructuralField", rust := "model_is_structural_field",
      cases := fieldSamples.map fun field =>
        case (toJson field) (toJson (isStructuralField field)) },
    { lean := "isProseField", rust := "model_is_prose_field",
      cases := fieldSamples.map fun field =>
        case (toJson field) (toJson (isProseField field)) },
    { lean := "fieldValue", rust := "model_field_value",
      cases := fieldValueCases.map fun (field, shape) =>
        case (Json.mkObj [("field", toJson field), ("shape", shapeJson shape)])
          (optNatJson (fieldValue field shape)) },
    { lean := "canonicalShape", rust := "model_canonical_shape",
      cases := shapeSamples.map fun shape =>
        case (shapeJson shape) (optionNatListJson (canonicalShape shape)) },
    { lean := "fingerprint", rust := "model_fingerprint",
      cases := [baseContract, reorderedContract, proseEditedContract].map fun contract =>
        case (contractJson contract) (fingerprintJson (fingerprint contract)) },
    { lean := "diffFingerprints", rust := "model_diff_fingerprints",
      cases := diffCases.map fun (fromDoc, toDoc) =>
        case (Json.mkObj [("from", fingerprintJson fromDoc), ("to", fingerprintJson toDoc)])
          (arr ((diffFingerprints fromDoc toDoc).map deltaJson)) }
  ]
}

end Nasca.Oracle.FingerprintVectors
