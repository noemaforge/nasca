/-
# Oracle vectors for `SseContract.lean`

* `sseFingerprint` over empty, unsorted, prose-edited, permuted, duplicate-name
  (keep-first), and full-featured SSE stream specifications.
* `diffSseFingerprints` over equal, prose-edited, permuted, dropped event,
  added event, payloadSchema/terminal/reset changes, idOrdering changes,
  lastEventIdReconnect changes, heartbeatComment add/remove/change,
  multi-delta combined, and non-canonical ordering-only fallback pairs.
* `validateSseStream` over valid streams (including heartbeats, non-decreasing
  IDs, missing IDs, trailing heartbeat after terminal), monotonic ID decreases
  (adjacent and separated), non-monotonic IDs under `idOrdering = none`,
  undeclared events, trailing events after terminal, keep-first duplicate spec
  entries, and multi-violation frames.
* `normalizeFrames` over `ignoreHeartbeats = false` and `true` across empty,
  heartbeat-only, and mixed streams.
* `compareSseStreams` over identical, heartbeat-only differences, heartbeat vs
  event polarity mismatch, frame count/event/payload/id mismatches, and
  multi-field + trailing length mismatch pairs.
-/
import NascaProofs.SseContract
import OracleExport.FingerprintVectors
import OracleExport.Gen

namespace Nasca.Oracle.SseContractVectors

open Lean Nasca.SseContract Nasca.Oracle
open Nasca.Oracle.FingerprintVectors (deltaClassName)

def idOrderingName : IdOrdering → String
  | .none => "none"
  | .monotonic => "monotonic"

def sseEventSpecJson (ev : SseEventSpec) : Json :=
  Json.mkObj [
    ("name", toJson ev.name),
    ("payloadSchema", optNatJson ev.payloadSchema),
    ("terminal", toJson ev.terminal),
    ("reset", toJson ev.reset),
    ("descriptionProse", toJson ev.descriptionProse)
  ]

def sseStreamSpecJson (spec : SseStreamSpec) : Json :=
  Json.mkObj [
    ("events", arr (spec.events.map sseEventSpecJson)),
    ("idOrdering", toJson (idOrderingName spec.idOrdering)),
    ("lastEventIdReconnect", toJson spec.lastEventIdReconnect),
    ("heartbeatComment", optNatJson spec.heartbeatComment),
    ("descriptionProse", toJson spec.descriptionProse)
  ]

def sseEventViewJson (ev : SseEventView) : Json :=
  Json.mkObj [
    ("name", toJson ev.name),
    ("payloadSchema", optNatJson ev.payloadSchema),
    ("terminal", toJson ev.terminal),
    ("reset", toJson ev.reset)
  ]

def sseFingerprintJson (fp : SseFingerprint) : Json :=
  Json.mkObj [
    ("events", arr (fp.events.map sseEventViewJson)),
    ("idOrdering", toJson (idOrderingName fp.idOrdering)),
    ("lastEventIdReconnect", toJson fp.lastEventIdReconnect),
    ("heartbeatComment", optNatJson fp.heartbeatComment)
  ]

def sseDeltaTargetJson : SseDeltaTarget → Json
  | .event name => arr [toJson "event", toJson name]
  | .idOrdering => toJson "idOrdering"
  | .lastEventIdReconnect => toJson "lastEventIdReconnect"
  | .heartbeatComment => toJson "heartbeatComment"

def sseDeltaJson (delta : SseDelta) : Json :=
  Json.mkObj [
    ("deltaClass", toJson (deltaClassName delta.deltaClass)),
    ("target", sseDeltaTargetJson delta.target)
  ]

def sseFrameJson (frame : SseFrame) : Json :=
  Json.mkObj [
    ("eventName", toJson frame.eventName),
    ("id", optNatJson frame.id),
    ("dataHash", toJson frame.dataHash),
    ("isHeartbeat", toJson frame.isHeartbeat)
  ]

def sseViolationName : SseViolation → String
  | .nonMonotonicId => "nonMonotonicId"
  | .undeclaredEvent => "undeclaredEvent"
  | .eventAfterTerminal => "eventAfterTerminal"
  | .frameCountMismatch => "frameCountMismatch"
  | .frameEventMismatch => "frameEventMismatch"
  | .framePayloadMismatch => "framePayloadMismatch"
  | .frameIdMismatch => "frameIdMismatch"

/-! ## Sample specifications and fingerprints -/

def evMessage : SseEventSpec := {
  name := 10, payloadSchema := some 100, terminal := false, reset := false,
  descriptionProse := 5001
}

def evReset : SseEventSpec := {
  name := 20, payloadSchema := some 200, terminal := false, reset := true,
  descriptionProse := 5002
}

def evDone : SseEventSpec := {
  name := 30, payloadSchema := none, terminal := true, reset := false,
  descriptionProse := 5003
}

def emptySpec : SseStreamSpec := {
  events := [],
  idOrdering := .none,
  lastEventIdReconnect := false,
  heartbeatComment := none,
  descriptionProse := 1000
}

def baseSpec : SseStreamSpec := {
  events := [evDone, evMessage, evReset],
  idOrdering := .monotonic,
  lastEventIdReconnect := true,
  heartbeatComment := some 77,
  descriptionProse := 9000
}

def proseEditedSpec : SseStreamSpec :=
  editProseStream baseSpec (fun n => n + 111) (fun n => n + 222)

def permutedSpec : SseStreamSpec := {
  baseSpec with
  events := [evReset, evDone, evMessage],
  descriptionProse := 4242
}

def duplicateSpec : SseStreamSpec := {
  baseSpec with
  events := [
    evDone,
    evMessage,
    { evMessage with payloadSchema := some 999, terminal := true, descriptionProse := 8888 },
    evReset,
    { evDone with terminal := false, reset := true, descriptionProse := 7777 }
  ]
}

def unorderedNoReconnectSpec : SseStreamSpec := {
  events := [evMessage, evDone],
  idOrdering := .none,
  lastEventIdReconnect := false,
  heartbeatComment := none,
  descriptionProse := 2000
}

def baseFp : SseFingerprint := sseFingerprint baseSpec
def proseFp : SseFingerprint := sseFingerprint proseEditedSpec
def permFp : SseFingerprint := sseFingerprint permutedSpec
def dupFp : SseFingerprint := sseFingerprint duplicateSpec

def droppedEventFp : SseFingerprint :=
  { baseFp with events := baseFp.events.filter (fun ev => ev.name != 20) }

def extraEventView : SseEventView :=
  { name := 40, payloadSchema := some 400, terminal := false, reset := false }

def addedEventFp : SseFingerprint :=
  { baseFp with events := baseFp.events ++ [extraEventView] }

def payloadChangedFp : SseFingerprint :=
  { baseFp with
    events := baseFp.events.map fun ev =>
      if ev.name = 10 then { ev with payloadSchema := some 101 } else ev }

def payloadClearedFp : SseFingerprint :=
  { baseFp with
    events := baseFp.events.map fun ev =>
      if ev.name = 10 then { ev with payloadSchema := none } else ev }

def terminalChangedFp : SseFingerprint :=
  { baseFp with
    events := baseFp.events.map fun ev =>
      if ev.name = 30 then { ev with terminal := false } else ev }

def resetChangedFp : SseFingerprint :=
  { baseFp with
    events := baseFp.events.map fun ev =>
      if ev.name = 20 then { ev with reset := false } else ev }

def idOrderingChangedFp : SseFingerprint :=
  { baseFp with idOrdering := .none }

def reconnectChangedFp : SseFingerprint :=
  { baseFp with lastEventIdReconnect := false }

def heartbeatRemovedFp : SseFingerprint :=
  { baseFp with heartbeatComment := none }

def heartbeatChangedFp : SseFingerprint :=
  { baseFp with heartbeatComment := some 88 }

def multiDeltaFp : SseFingerprint := {
  events := (baseFp.events.filter (fun ev => ev.name != 30)).map (fun ev =>
    if ev.name = 10 then { ev with payloadSchema := some 555 } else ev) ++ [extraEventView],
  idOrdering := .none,
  lastEventIdReconnect := false,
  heartbeatComment := none
}

def nonCanonicalReorderedFp : SseFingerprint :=
  { baseFp with events := baseFp.events.reverse }

def fingerprintSamples : List SseStreamSpec := [
  emptySpec,
  baseSpec,
  proseEditedSpec,
  permutedSpec,
  duplicateSpec,
  unorderedNoReconnectSpec
]

def diffCases : List (SseFingerprint × SseFingerprint) := [
  (baseFp, baseFp),
  (baseFp, proseFp),
  (baseFp, permFp),
  (baseFp, dupFp),
  (baseFp, droppedEventFp),
  (baseFp, addedEventFp),
  (baseFp, payloadChangedFp),
  (baseFp, payloadClearedFp),
  (baseFp, terminalChangedFp),
  (baseFp, resetChangedFp),
  (baseFp, idOrderingChangedFp),
  (idOrderingChangedFp, baseFp),
  (baseFp, reconnectChangedFp),
  (reconnectChangedFp, baseFp),
  (baseFp, heartbeatRemovedFp),
  (heartbeatRemovedFp, baseFp),
  (baseFp, heartbeatChangedFp),
  (baseFp, multiDeltaFp),
  (baseFp, nonCanonicalReorderedFp)
]

/-! ## Sample frames for validation, normalization, and comparison -/

def fHb : SseFrame := { eventName := 0, id := none, dataHash := 77, isHeartbeat := true }
def fHbWithId : SseFrame := { eventName := 999, id := some 1, dataHash := 77, isHeartbeat := true }
def fMsg1 : SseFrame := { eventName := 10, id := some 1, dataHash := 1001, isHeartbeat := false }
def fMsg1Eq : SseFrame := { eventName := 10, id := some 1, dataHash := 1002, isHeartbeat := false }
def fMsgNoId : SseFrame := { eventName := 10, id := none, dataHash := 1003, isHeartbeat := false }
def fMsg5 : SseFrame := { eventName := 10, id := some 5, dataHash := 1005, isHeartbeat := false }
def fMsg11 : SseFrame := { eventName := 10, id := some 11, dataHash := 1011, isHeartbeat := false }
def fMsg3 : SseFrame := { eventName := 10, id := some 3, dataHash := 1003, isHeartbeat := false }
def fReset6 : SseFrame := { eventName := 20, id := some 6, dataHash := 2006, isHeartbeat := false }
def fDone10 : SseFrame := { eventName := 30, id := some 10, dataHash := 3010, isHeartbeat := false }
def fDone2 : SseFrame := { eventName := 30, id := some 2, dataHash := 3002, isHeartbeat := false }
def fUndecl7 : SseFrame := { eventName := 99, id := some 7, dataHash := 9907, isHeartbeat := false }
def fUndecl2 : SseFrame := { eventName := 99, id := some 2, dataHash := 9902, isHeartbeat := false }

def validateCases : List (SseStreamSpec × List SseFrame) := [
  (baseSpec, []),
  (baseSpec, [fHb, fMsg1, fMsg1Eq, fMsgNoId, fMsg5, fHb, fReset6, fDone10, fHb]),
  (baseSpec, [fMsg5, fMsg3]),
  (baseSpec, [fMsg5, fMsgNoId, fHb, fMsg3]),
  (baseSpec, [fMsg5, fMsg1, fMsg3]),
  (unorderedNoReconnectSpec, [fMsg5, fMsg3, fDone2]),
  (baseSpec, [fMsg1, fUndecl7, fDone10]),
  (baseSpec, [fHbWithId, fMsg5, fDone10]),
  (baseSpec, [fMsg1, fDone10, fMsg11]),
  (baseSpec, [fMsg1, fDone10, fHb, fMsg11]),
  (duplicateSpec, [fMsg1, fDone10, fMsg11]),
  (baseSpec, [fMsg5, fDone10, fUndecl2])
]

def frameListSamples : List (List SseFrame) := [
  [],
  [fHb, fHbWithId],
  [fMsg1, fDone10],
  [fHb, fMsg1, fHb, fDone10, fHb]
]

def normalizeCases : List (Bool × List SseFrame) :=
  [false, true].flatMap fun ignoreHb =>
    frameListSamples.map fun frames => (ignoreHb, frames)

def fHbNotHb : SseFrame := { fHb with isHeartbeat := false }
def fMsg1OtherEvent : SseFrame := { fMsg1 with eventName := 20 }
def fMsg1OtherPayload : SseFrame := { fMsg1 with dataHash := 9999 }
def fMsg1OtherId : SseFrame := { fMsg1 with id := some 2 }
def fMsg1NoId : SseFrame := { fMsg1 with id := none }
def fMsg1AllDiff : SseFrame := { eventName := 20, id := some 99, dataHash := 8888, isHeartbeat := false }

def compareCases : List (Bool × List SseFrame × List SseFrame) := [
  (false, [], []),
  (true, [], []),
  (false, [fMsg1, fDone10], [fMsg1, fDone10]),
  (true, [fHb, fMsg1, fHb, fDone10], [fMsg1, fDone10, fHb]),
  (false, [fHb, fMsg1, fDone10], [fMsg1, fDone10]),
  (false, [fHb], [fHbNotHb]),
  (true, [fHb], [fHbNotHb]),
  (false, [fMsg1], [fMsg1, fDone10]),
  (false, [fMsg1, fDone10], [fMsg1]),
  (false, [fMsg1], [fMsg1OtherEvent]),
  (false, [fMsg1], [fMsg1OtherPayload]),
  (false, [fMsg1], [fMsg1OtherId]),
  (false, [fMsg1], [fMsg1NoId]),
  (false, [fMsg1NoId], [fMsg1]),
  (false, [fMsg1], [fMsg1AllDiff]),
  (false, [fMsg1, fDone10], [fMsg1OtherPayload]),
  (true, [fHb, fMsg1, fDone10], [fMsg1OtherEvent, fHb, fDone2])
]

def vectors : Vectors := {
  model := "SseContract"
  leanFile := "SseContract"
  notes := [
    encodingNote,
    "IdOrdering is \"none\"|\"monotonic\".",
    "SseEventSpec is {\"name\": Nat, \"payloadSchema\": Option Nat, \"terminal\": Bool, \"reset\": Bool, \"descriptionProse\": Nat}; SseEventView omits descriptionProse.",
    "SseStreamSpec is {\"events\": [SseEventSpec], \"idOrdering\": IdOrdering, \"lastEventIdReconnect\": Bool, \"heartbeatComment\": Option Nat, \"descriptionProse\": Nat}; SseFingerprint omits descriptionProse and stores events deduplicated (keep-first per name) and sorted ascending by name.",
    "SseDeltaTarget is [\"event\", Nat] | \"idOrdering\" | \"lastEventIdReconnect\" | \"heartbeatComment\"; SseDelta is {\"deltaClass\": \"added\"|\"missing\"|\"changed\", \"target\": SseDeltaTarget}.",
    "SseFrame is {\"eventName\": Nat, \"id\": Option Nat, \"dataHash\": Nat, \"isHeartbeat\": Bool}.",
    "SseViolation is \"nonMonotonicId\"|\"undeclaredEvent\"|\"eventAfterTerminal\"|\"frameCountMismatch\"|\"frameEventMismatch\"|\"framePayloadMismatch\"|\"frameIdMismatch\".",
    "diffSseFingerprints input: {\"from\": SseFingerprint, \"to\": SseFingerprint}; validateSseStream input: {\"spec\": SseStreamSpec, \"frames\": [SseFrame]}; normalizeFrames input: {\"ignoreHeartbeats\": Bool, \"frames\": [SseFrame]}; compareSseStreams input: {\"ignoreHeartbeats\": Bool, \"origFrames\": [SseFrame], \"portFrames\": [SseFrame]}."
  ]
  fns := [
    { lean := "sseFingerprint", rust := "model_sse_fingerprint",
      cases := fingerprintSamples.map fun spec =>
        case (sseStreamSpecJson spec) (sseFingerprintJson (sseFingerprint spec)) },
    { lean := "diffSseFingerprints", rust := "model_diff_sse_fingerprints",
      cases := diffCases.map fun (fromFp, toFp) =>
        case (Json.mkObj [("from", sseFingerprintJson fromFp), ("to", sseFingerprintJson toFp)])
          (arr ((diffSseFingerprints fromFp toFp).map sseDeltaJson)) },
    { lean := "validateSseStream", rust := "model_validate_sse_stream",
      cases := validateCases.map fun (spec, frames) =>
        case (Json.mkObj [
            ("spec", sseStreamSpecJson spec),
            ("frames", arr (frames.map sseFrameJson))
          ])
          (arr ((validateSseStream spec frames).map fun v => toJson (sseViolationName v))) },
    { lean := "normalizeFrames", rust := "model_normalize_frames",
      cases := normalizeCases.map fun (ignoreHb, frames) =>
        case (Json.mkObj [
            ("ignoreHeartbeats", toJson ignoreHb),
            ("frames", arr (frames.map sseFrameJson))
          ])
          (arr ((normalizeFrames ignoreHb frames).map sseFrameJson)) },
    { lean := "compareSseStreams", rust := "model_compare_sse_streams",
      cases := compareCases.map fun (ignoreHb, origFrames, portFrames) =>
        case (Json.mkObj [
            ("ignoreHeartbeats", toJson ignoreHb),
            ("origFrames", arr (origFrames.map sseFrameJson)),
            ("portFrames", arr (portFrames.map sseFrameJson))
          ])
          (arr ((compareSseStreams ignoreHb origFrames portFrames).map fun v =>
            toJson (sseViolationName v))) }
  ]
}

end Nasca.Oracle.SseContractVectors
