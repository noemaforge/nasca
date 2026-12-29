/-
# Oracle vectors for `FileContract.lean`

* `modelFileFingerprint` over empty, single-artifact, unsorted, permuted,
  duplicate-id (keep-first), unsorted/duplicate policy/requiredFields,
  idempotent re-fingerprinting, and all seven `FileFormatKind`s.
* `modelDiffFileFingerprints` over equal, permuted-after-fingerprint, missing
  artifact, added artifact, format change, normalizePolicy changes, schema
  add/remove, golden add/remove, requiredField add/remove/both, multi-delta
  combined, and non-canonical ordering-only fallback pairs (artifacts and
  requiredFields).
* `modelCompareArtifactStatus` over both absent, missingFile, extraFile,
  content hash match/drift, cues vs hash mismatch, parseError, schemaViolation,
  exact subtitle cue match, boundary timestamp tolerance match, cue timestamp
  drift, cue text drift, cue count mismatch, and combined violations.
* `fileUncovered` and `fileEvidenceGap` over absent, empty, covered, uncovered,
  stale, and combined evidence states.
* `modelFilePortGate` over zero-flag pass, skew priority (5) over evidence (4)
  and drift (3), accepted directional skew, evidence priority (4) over drift
  (3), `--skip-evidence`, structural delta relaxations (`allowAdded`,
  `allowMissing`, `bothAllowFlags`), and runtime `FileViolationKind` gating.
-/
import NascaProofs.FileContract
import OracleExport.FingerprintVectors
import OracleExport.PortGateVectors
import OracleExport.Gen

namespace Nasca.Oracle.FileContractVectors

open Lean Nasca.FileContract Nasca.PortGate Nasca.Oracle
open Nasca.Oracle.FingerprintVectors (deltaClassName)
open Nasca.Oracle.PortGateVectors
  (flagsJson gateDecisionJson allowAddedFlags allowMissingFlags bothAllowFlags
   skipEvidenceFlags acceptSkew12 acceptSkew13 acceptSkew21)

def fileFormatKindName : FileFormatKind → String
  | .json => "json"
  | .yaml => "yaml"
  | .toml => "toml"
  | .srt => "srt"
  | .vtt => "vtt"
  | .wireText => "wireText"
  | .rawBytes => "rawBytes"

def normalizePolicyJson (p : NormalizePolicy) : Json :=
  Json.mkObj [
    ("sortKeys", toJson p.sortKeys),
    ("normalizeNewlines", toJson p.normalizeNewlines),
    ("trimTrailingWhitespace", toJson p.trimTrailingWhitespace),
    ("stripBom", toJson p.stripBom),
    ("ignorePathIds", toJson p.ignorePathIds),
    ("timestampToleranceMs", toJson p.timestampToleranceMs)
  ]

def artifactSpecJson (a : ArtifactSpec) : Json :=
  Json.mkObj [
    ("id", toJson a.id),
    ("format", toJson (fileFormatKindName a.format)),
    ("policy", normalizePolicyJson a.policy),
    ("hasSchema", toJson a.hasSchema),
    ("hasGolden", toJson a.hasGolden),
    ("requiredFields", toJson a.requiredFields)
  ]

def fileContractSpecJson (spec : FileContractSpec) : Json :=
  Json.mkObj [
    ("version", toJson spec.version),
    ("artifacts", arr (spec.artifacts.map artifactSpecJson))
  ]

def fileDeltaTargetJson : FileDeltaTarget → Json
  | .artifact aid => arr [toJson "artifact", toJson aid]
  | .format aid => arr [toJson "format", toJson aid]
  | .normalizePolicy aid => arr [toJson "normalizePolicy", toJson aid]
  | .schema aid => arr [toJson "schema", toJson aid]
  | .golden aid => arr [toJson "golden", toJson aid]
  | .requiredField aid fid => arr [toJson "requiredField", toJson aid, toJson fid]

def fileDeltaJson (delta : FileDelta) : Json :=
  Json.mkObj [
    ("deltaClass", toJson (deltaClassName delta.deltaClass)),
    ("target", fileDeltaTargetJson delta.target)
  ]

def fileViolationKindName : FileViolationKind → String
  | .missingFile => "missingFile"
  | .extraFile => "extraFile"
  | .parseError => "parseError"
  | .schemaViolation => "schemaViolation"
  | .contentDrift => "contentDrift"
  | .cueCountMismatch => "cueCountMismatch"
  | .cueTimestampDrift => "cueTimestampDrift"
  | .cueTextDrift => "cueTextDrift"

def subtitleCueJson (c : SubtitleCue) : Json :=
  Json.mkObj [
    ("startMs", toJson c.startMs),
    ("endMs", toJson c.endMs),
    ("textHash", toJson c.textHash)
  ]

def optCuesJson : Option (List SubtitleCue) → Json
  | none => Json.null
  | some cues => arr (cues.map subtitleCueJson)

def artifactStatusJson (s : ArtifactStatus) : Json :=
  Json.mkObj [
    ("present", toJson s.present),
    ("parseOk", toJson s.parseOk),
    ("schemaOk", toJson s.schemaOk),
    ("contentHash", toJson s.contentHash),
    ("cues", optCuesJson s.cues)
  ]

def filePortEvidenceJson (ev : FilePortEvidence) : Json :=
  Json.mkObj [
    ("required", toJson ev.required),
    ("covered", toJson ev.covered),
    ("stale", toJson ev.stale)
  ]

def optFilePortEvidenceJson : Option FilePortEvidence → Json
  | none => Json.null
  | some ev => filePortEvidenceJson ev

/-! ## Sample policies, artifacts, and contract specs -/

def polJson : NormalizePolicy := {
  sortKeys := true,
  normalizeNewlines := true,
  trimTrailingWhitespace := false,
  stripBom := true,
  ignorePathIds := [30, 10, 20, 10],
  timestampToleranceMs := 0
}

def polSrt : NormalizePolicy := {
  sortKeys := false,
  normalizeNewlines := true,
  trimTrailingWhitespace := true,
  stripBom := true,
  ignorePathIds := [],
  timestampToleranceMs := 50
}

def polRaw : NormalizePolicy := {
  sortKeys := false,
  normalizeNewlines := false,
  trimTrailingWhitespace := false,
  stripBom := false,
  ignorePathIds := [],
  timestampToleranceMs := 0
}

def artJson : ArtifactSpec := {
  id := 10,
  format := .json,
  policy := polJson,
  hasSchema := true,
  hasGolden := true,
  requiredFields := [3, 1, 2, 1]
}

def artSrt : ArtifactSpec := {
  id := 20,
  format := .srt,
  policy := polSrt,
  hasSchema := false,
  hasGolden := true,
  requiredFields := []
}

def artToml : ArtifactSpec := {
  id := 30,
  format := .toml,
  policy := { polJson with ignorePathIds := [5] },
  hasSchema := true,
  hasGolden := false,
  requiredFields := [7, 4]
}

def artAllFormats : List ArtifactSpec := [
  { id := 7, format := .rawBytes, policy := polRaw, hasSchema := false, hasGolden := true, requiredFields := [] },
  { id := 6, format := .wireText, policy := polSrt, hasSchema := false, hasGolden := true, requiredFields := [] },
  { id := 5, format := .vtt, policy := polSrt, hasSchema := false, hasGolden := true, requiredFields := [] },
  { id := 4, format := .srt, policy := polSrt, hasSchema := false, hasGolden := true, requiredFields := [] },
  { id := 3, format := .toml, policy := polJson, hasSchema := true, hasGolden := false, requiredFields := [2] },
  { id := 2, format := .yaml, policy := polJson, hasSchema := true, hasGolden := true, requiredFields := [1] },
  { id := 1, format := .json, policy := polJson, hasSchema := true, hasGolden := true, requiredFields := [1, 2] }
]

def emptySpec : FileContractSpec := { version := 1, artifacts := [] }

def baseSpec : FileContractSpec := {
  version := 1,
  artifacts := [artToml, artJson, artSrt]
}

def permutedSpec : FileContractSpec := {
  version := 1,
  artifacts := [artSrt, artToml, artJson]
}

def duplicateSpec : FileContractSpec := {
  version := 1,
  artifacts := [
    artToml,
    artJson,
    { artJson with format := .yaml, hasSchema := false, requiredFields := [99] },
    artSrt,
    { artToml with hasGolden := true }
  ]
}

def allFormatsSpec : FileContractSpec := {
  version := 1,
  artifacts := artAllFormats
}

def baseFp : FileContractSpec := modelFileFingerprint baseSpec
def permFp : FileContractSpec := modelFileFingerprint permutedSpec
def dupFp : FileContractSpec := modelFileFingerprint duplicateSpec

def fingerprintSamples : List FileContractSpec := [
  emptySpec,
  baseSpec,
  permutedSpec,
  duplicateSpec,
  allFormatsSpec,
  baseFp
]

/-! ## Structural diff cases -/

def missingArtFp : FileContractSpec :=
  { baseFp with artifacts := baseFp.artifacts.filter (fun a => a.id != 20) }

def extraArt : ArtifactSpec :=
  canonicalArtifact {
    id := 40,
    format := .yaml,
    policy := polRaw,
    hasSchema := true,
    hasGolden := true,
    requiredFields := [11]
  }

def addedArtFp : FileContractSpec :=
  { baseFp with artifacts := baseFp.artifacts ++ [extraArt] }

def formatChangedFp : FileContractSpec :=
  { baseFp with
    artifacts := baseFp.artifacts.map fun a =>
      if a.id = 20 then { a with format := .vtt } else a }

def policyChangedFp : FileContractSpec :=
  { baseFp with
    artifacts := baseFp.artifacts.map fun a =>
      if a.id = 20 then { a with policy := { a.policy with timestampToleranceMs := 100 } } else a }

def schemaRemovedFp : FileContractSpec :=
  { baseFp with
    artifacts := baseFp.artifacts.map fun a =>
      if a.id = 10 then { a with hasSchema := false } else a }

def schemaAddedFp : FileContractSpec :=
  { baseFp with
    artifacts := baseFp.artifacts.map fun a =>
      if a.id = 20 then { a with hasSchema := true } else a }

def goldenRemovedFp : FileContractSpec :=
  { baseFp with
    artifacts := baseFp.artifacts.map fun a =>
      if a.id = 10 then { a with hasGolden := false } else a }

def goldenAddedFp : FileContractSpec :=
  { baseFp with
    artifacts := baseFp.artifacts.map fun a =>
      if a.id = 30 then { a with hasGolden := true } else a }

def reqFieldMissingFp : FileContractSpec :=
  { baseFp with
    artifacts := baseFp.artifacts.map fun a =>
      if a.id = 10 then { a with requiredFields := [1, 3] } else a }

def reqFieldAddedFp : FileContractSpec :=
  { baseFp with
    artifacts := baseFp.artifacts.map fun a =>
      if a.id = 10 then { a with requiredFields := [1, 2, 3, 9] } else a }

def multiDeltaFp : FileContractSpec := {
  version := 1,
  artifacts :=
    (baseFp.artifacts.filter (fun a => a.id != 30)).map (fun a =>
      if a.id = 10 then
        { a with format := .yaml, hasGolden := false, requiredFields := [1, 9] }
      else a) ++ [extraArt]
}

def nonCanonicalReorderedArtsFp : FileContractSpec :=
  { baseFp with artifacts := baseFp.artifacts.reverse }

def nonCanonicalReorderedFieldsFp : FileContractSpec :=
  { baseFp with
    artifacts := baseFp.artifacts.map fun a =>
      if a.id = 10 then { a with requiredFields := [3, 2, 1] } else a }

def diffCases : List (FileContractSpec × FileContractSpec) := [
  (baseFp, baseFp),
  (baseFp, permFp),
  (baseFp, dupFp),
  (baseFp, missingArtFp),
  (baseFp, addedArtFp),
  (baseFp, formatChangedFp),
  (baseFp, policyChangedFp),
  (baseFp, schemaRemovedFp),
  (baseFp, schemaAddedFp),
  (baseFp, goldenRemovedFp),
  (baseFp, goldenAddedFp),
  (baseFp, reqFieldMissingFp),
  (baseFp, reqFieldAddedFp),
  (baseFp, multiDeltaFp),
  (baseFp, nonCanonicalReorderedArtsFp),
  (baseFp, nonCanonicalReorderedFieldsFp)
]

/-! ## Artifact status comparison cases -/

def stAbsent : ArtifactStatus :=
  { present := false, parseOk := false, schemaOk := false, contentHash := 0, cues := none }

def stJsonOk : ArtifactStatus :=
  { present := true, parseOk := true, schemaOk := true, contentHash := 1001, cues := none }

def stJsonDrift : ArtifactStatus :=
  { present := true, parseOk := true, schemaOk := true, contentHash := 1002, cues := none }

def stParseErr : ArtifactStatus :=
  { present := true, parseOk := false, schemaOk := true, contentHash := 1001, cues := none }

def stSchemaErr : ArtifactStatus :=
  { present := true, parseOk := true, schemaOk := false, contentHash := 1001, cues := none }

def stBothErr : ArtifactStatus :=
  { present := true, parseOk := false, schemaOk := false, contentHash := 9999, cues := none }

def cue1 : SubtitleCue := { startMs := 1000, endMs := 2500, textHash := 501 }
def cue2 : SubtitleCue := { startMs := 3000, endMs := 4500, textHash := 502 }
def cue1InTol : SubtitleCue := { startMs := 1050, endMs := 2450, textHash := 501 }
def cue1OutTol : SubtitleCue := { startMs := 1051, endMs := 2500, textHash := 501 }
def cue2TextDiff : SubtitleCue := { startMs := 3000, endMs := 4500, textHash := 999 }
def cue2BothDiff : SubtitleCue := { startMs := 3100, endMs := 4500, textHash := 999 }

def stCuesBase : ArtifactStatus :=
  { present := true, parseOk := true, schemaOk := true, contentHash := 0, cues := some [cue1, cue2] }

def stCuesInTol : ArtifactStatus :=
  { present := true, parseOk := true, schemaOk := true, contentHash := 0, cues := some [cue1InTol, cue2] }

def stCuesOutTol : ArtifactStatus :=
  { present := true, parseOk := true, schemaOk := true, contentHash := 0, cues := some [cue1OutTol, cue2] }

def stCuesTextDiff : ArtifactStatus :=
  { present := true, parseOk := true, schemaOk := true, contentHash := 0, cues := some [cue1, cue2TextDiff] }

def stCuesShort : ArtifactStatus :=
  { present := true, parseOk := true, schemaOk := true, contentHash := 0, cues := some [cue1] }

def stCuesMultiDiff : ArtifactStatus :=
  { present := true, parseOk := true, schemaOk := true, contentHash := 0, cues := some [cue1OutTol, cue2BothDiff, cue1] }

def compareCases : List (NormalizePolicy × ArtifactStatus × ArtifactStatus) := [
  (polJson, stAbsent, stAbsent),
  (polJson, stJsonOk, stAbsent),
  (polJson, stAbsent, stJsonOk),
  (polJson, stJsonOk, stJsonOk),
  (polJson, stJsonOk, stJsonDrift),
  (polJson, stJsonOk, stParseErr),
  (polJson, stParseErr, stJsonOk),
  (polJson, stParseErr, stParseErr),
  (polJson, stJsonOk, stSchemaErr),
  (polJson, stJsonOk, stBothErr),
  (polJson, stJsonOk, stCuesBase),
  (polJson, stCuesBase, stJsonOk),
  (polSrt, stCuesBase, stCuesBase),
  (polSrt, stCuesBase, stCuesInTol),
  (polSrt, stCuesInTol, stCuesBase),
  (polSrt, stCuesBase, stCuesOutTol),
  (polSrt, stCuesBase, stCuesTextDiff),
  (polSrt, stCuesBase, stCuesShort),
  (polSrt, stCuesShort, stCuesBase),
  (polSrt, stCuesBase, stCuesMultiDiff)
]

/-! ## Evidence and port-gate cases -/

def evEmpty : FilePortEvidence := { required := [], covered := [], stale := [] }
def evValid : FilePortEvidence := { required := [10, 20, 30], covered := [30, 10, 20, 99], stale := [] }
def evUncovered : FilePortEvidence := { required := [10, 20, 30], covered := [10, 30], stale := [] }
def evStale : FilePortEvidence := { required := [10, 20], covered := [10, 20], stale := [20] }
def evBothBad : FilePortEvidence := { required := [10, 20], covered := [10], stale := [10] }

def evidenceSamples : List FilePortEvidence := [
  evEmpty,
  evValid,
  evUncovered,
  evStale,
  evBothBad
]

def optEvidenceSamples : List (Option FilePortEvidence) :=
  none :: evidenceSamples.map some

def v2Fp : FileContractSpec := { baseFp with version := 2 }
def v2ChangedFp : FileContractSpec := { formatChangedFp with version := 2 }

def portGateCases :
    List (Flags × FileContractSpec × FileContractSpec × Option FilePortEvidence × List FileViolationKind) := [
  -- Strict zero-flag pass (exit 0)
  (zeroFlags, baseFp, baseFp, some evValid, []),
  (zeroFlags, baseFp, permFp, some evValid, []),
  (zeroFlags, baseFp, baseFp, some evEmpty, []),
  -- Priority 1: version skew (exit 5) beats evidence (4) and drift (3)
  (zeroFlags, baseFp, v2Fp, some evValid, []),
  (zeroFlags, baseFp, v2ChangedFp, none, [.contentDrift, .schemaViolation]),
  (acceptSkew12, baseFp, v2Fp, some evValid, []),
  (acceptSkew13, baseFp, v2Fp, some evValid, []),
  (acceptSkew21, baseFp, v2Fp, some evValid, []),
  -- Priority 2: missing/stale/uncovered evidence (exit 4) beats drift (3)
  (zeroFlags, baseFp, baseFp, none, []),
  (zeroFlags, baseFp, formatChangedFp, none, [.contentDrift]),
  (acceptSkew12, baseFp, v2ChangedFp, none, [.parseError]),
  (zeroFlags, baseFp, baseFp, some evUncovered, []),
  (zeroFlags, baseFp, baseFp, some evStale, []),
  (zeroFlags, baseFp, baseFp, some evBothBad, []),
  (skipEvidenceFlags, baseFp, baseFp, none, []),
  (skipEvidenceFlags, baseFp, baseFp, some evUncovered, []),
  ({ acceptSkew12 with skipEvidence := true }, baseFp, v2Fp, none, []),
  -- Priority 3: structural fingerprint deltas (exit 3 vs 0 under flags)
  (zeroFlags, baseFp, addedArtFp, some evValid, []),
  (allowAddedFlags, baseFp, addedArtFp, some evValid, []),
  (allowMissingFlags, baseFp, addedArtFp, some evValid, []),
  (zeroFlags, baseFp, missingArtFp, some evValid, []),
  (allowMissingFlags, baseFp, missingArtFp, some evValid, []),
  (allowAddedFlags, baseFp, missingArtFp, some evValid, []),
  (zeroFlags, baseFp, formatChangedFp, some evValid, []),
  (bothAllowFlags, baseFp, formatChangedFp, some evValid, []),
  (zeroFlags, baseFp, schemaAddedFp, some evValid, []),
  (allowAddedFlags, baseFp, schemaAddedFp, some evValid, []),
  (zeroFlags, baseFp, goldenRemovedFp, some evValid, []),
  (allowMissingFlags, baseFp, goldenRemovedFp, some evValid, []),
  (bothAllowFlags, baseFp, multiDeltaFp, some evValid, []),
  -- Priority 3: runtime/golden/schema/cue violations (exit 3 vs 0 under flags)
  (zeroFlags, baseFp, baseFp, some evValid, [.extraFile]),
  (allowAddedFlags, baseFp, baseFp, some evValid, [.extraFile]),
  (zeroFlags, baseFp, baseFp, some evValid, [.missingFile]),
  (allowMissingFlags, baseFp, baseFp, some evValid, [.missingFile]),
  (bothAllowFlags, baseFp, baseFp, some evValid, [.parseError]),
  (bothAllowFlags, baseFp, baseFp, some evValid, [.schemaViolation]),
  (bothAllowFlags, baseFp, baseFp, some evValid, [.contentDrift]),
  (bothAllowFlags, baseFp, baseFp, some evValid, [.cueCountMismatch]),
  (bothAllowFlags, baseFp, baseFp, some evValid, [.cueTimestampDrift]),
  (bothAllowFlags, baseFp, baseFp, some evValid, [.cueTextDrift])
]

def vectors : Vectors := {
  model := "FileContract"
  leanFile := "FileContract"
  notes := [
    encodingNote,
    "FileFormatKind is \"json\"|\"yaml\"|\"toml\"|\"srt\"|\"vtt\"|\"wireText\"|\"rawBytes\".",
    "NormalizePolicy is {\"sortKeys\": Bool, \"normalizeNewlines\": Bool, \"trimTrailingWhitespace\": Bool, \"stripBom\": Bool, \"ignorePathIds\": [Nat], \"timestampToleranceMs\": Nat}.",
    "ArtifactSpec is {\"id\": Nat, \"format\": FileFormatKind, \"policy\": NormalizePolicy, \"hasSchema\": Bool, \"hasGolden\": Bool, \"requiredFields\": [Nat]}; FileContractSpec is {\"version\": Nat, \"artifacts\": [ArtifactSpec]}.",
    "FileDeltaTarget is [\"artifact\", Nat] | [\"format\", Nat] | [\"normalizePolicy\", Nat] | [\"schema\", Nat] | [\"golden\", Nat] | [\"requiredField\", Nat, Nat]; FileDelta is {\"deltaClass\": \"added\"|\"missing\"|\"changed\", \"target\": FileDeltaTarget}.",
    "FileViolationKind is \"missingFile\"|\"extraFile\"|\"parseError\"|\"schemaViolation\"|\"contentDrift\"|\"cueCountMismatch\"|\"cueTimestampDrift\"|\"cueTextDrift\".",
    "SubtitleCue is {\"startMs\": Nat, \"endMs\": Nat, \"textHash\": Nat}; ArtifactStatus is {\"present\": Bool, \"parseOk\": Bool, \"schemaOk\": Bool, \"contentHash\": Nat, \"cues\": Option [SubtitleCue]}.",
    "FilePortEvidence is {\"required\": [Nat], \"covered\": [Nat], \"stale\": [Nat]}; Option FilePortEvidence is null or FilePortEvidence.",
    "modelDiffFileFingerprints input: {\"from\": FileContractSpec, \"to\": FileContractSpec}; modelCompareArtifactStatus input: {\"policy\": NormalizePolicy, \"orig\": ArtifactStatus, \"port\": ArtifactStatus}; modelFilePortGate input: {\"flags\": Flags, \"from\": FileContractSpec, \"to\": FileContractSpec, \"evidence\": Option FilePortEvidence, \"violations\": [FileViolationKind]}."
  ]
  fns := [
    { lean := "modelFileFingerprint", rust := "model_file_fingerprint",
      cases := fingerprintSamples.map fun spec =>
        case (fileContractSpecJson spec) (fileContractSpecJson (modelFileFingerprint spec)) },
    { lean := "modelDiffFileFingerprints", rust := "model_diff_file_fingerprints",
      cases := diffCases.map fun (fromFp, toFp) =>
        case (Json.mkObj [("from", fileContractSpecJson fromFp), ("to", fileContractSpecJson toFp)])
          (arr ((modelDiffFileFingerprints fromFp toFp).map fileDeltaJson)) },
    { lean := "modelCompareArtifactStatus", rust := "model_compare_artifact_status",
      cases := compareCases.map fun (policy, orig, port) =>
        case (Json.mkObj [
            ("policy", normalizePolicyJson policy),
            ("orig", artifactStatusJson orig),
            ("port", artifactStatusJson port)
          ])
          (arr ((modelCompareArtifactStatus policy orig port).map fun v =>
            toJson (fileViolationKindName v))) },
    { lean := "fileUncovered", rust := "model_file_uncovered",
      cases := evidenceSamples.map fun ev =>
        case (filePortEvidenceJson ev) (toJson (fileUncovered ev)) },
    { lean := "fileEvidenceGap", rust := "model_file_evidence_gap",
      cases := optEvidenceSamples.map fun ev =>
        case (optFilePortEvidenceJson ev) (toJson (fileEvidenceGap ev)) },
    { lean := "modelFilePortGate", rust := "model_file_port_gate",
      cases := portGateCases.map fun (flags, fromFp, toFp, ev, violations) =>
        case (Json.mkObj [
            ("flags", flagsJson flags),
            ("from", fileContractSpecJson fromFp),
            ("to", fileContractSpecJson toFp),
            ("evidence", optFilePortEvidenceJson ev),
            ("violations", arr (violations.map fun v => toJson (fileViolationKindName v)))
          ])
          (gateDecisionJson (modelFilePortGate flags fromFp toFp ev violations)) }
  ]
}

end Nasca.Oracle.FileContractVectors
