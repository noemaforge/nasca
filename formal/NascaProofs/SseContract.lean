/-
# SSE contract model

Models the pure contract representation, prose-free canonical fingerprinting,
classified structural diffing, frame-stream validation, and differential
stream comparison for Server-Sent Events (SSE) endpoints (issue #222).

## Abstractions

* Event names, payload schema ids, heartbeat comment templates, prose fields,
  and frame data hashes are opaque `Nat`s (or `Option Nat`).
* `sseFingerprint` strips all prose fields (`SseStreamSpec.descriptionProse`,
  `SseEventSpec.descriptionProse`) and canonically deduplicates (keeping the
  first occurrence per event `name`) and sorts events by ascending `name`.
* `diffSseFingerprints` classifies event additions, removals, and modifications
  as well as `idOrdering`, `lastEventIdReconnect`, and `heartbeatComment`
  changes into `SseDelta` items using `Nasca.Fingerprint.DeltaClass`.
* `validateSseStream` checks non-heartbeat frames against declared events,
  non-decreasing IDs when `idOrdering = .monotonic`, and forbids non-heartbeat
  frames after a `terminal` event.
* `normalizeFrames` and `compareSseStreams` provide optional heartbeat
  filtering and pairwise differential frame comparison.

## Boundary

Not modelled here: RFC SSE wire parsing (`event:`, `id:`, multi-line `data:`,
`: comment`, `retry:`), HTTP streaming I/O, `Last-Event-ID` reconnect requests,
canonical JSON payload hashing, or source-language SSE extraction. Those stay
in Rust; this file proves the finite semantic, canonicalization, diff,
validation, and comparison invariants over the extracted model.
-/
import NascaProofs.Fingerprint

namespace Nasca.SseContract

open Nasca.Fingerprint (DeltaClass)

/-! ## Contract and fingerprint types -/

/-- Event ID ordering guarantee declared by an SSE stream. -/
inductive IdOrdering
  | none
  | monotonic
  deriving DecidableEq, Repr

/-- Specification of a single SSE event type. -/
structure SseEventSpec where
  name : Nat
  payloadSchema : Option Nat
  terminal : Bool
  reset : Bool
  descriptionProse : Nat
  deriving DecidableEq, Repr

/-- Specification of an SSE stream contract. -/
structure SseStreamSpec where
  events : List SseEventSpec
  idOrdering : IdOrdering
  lastEventIdReconnect : Bool
  heartbeatComment : Option Nat
  descriptionProse : Nat
  deriving DecidableEq, Repr

/-- Canonical prose-free view of an SSE event specification. -/
structure SseEventView where
  name : Nat
  payloadSchema : Option Nat
  terminal : Bool
  reset : Bool
  deriving DecidableEq, Repr

/-- Canonical prose-free structural fingerprint of an SSE stream contract. -/
structure SseFingerprint where
  events : List SseEventView
  idOrdering : IdOrdering
  lastEventIdReconnect : Bool
  heartbeatComment : Option Nat
  deriving DecidableEq, Repr

/-- Target element identified by an SSE structural delta. -/
inductive SseDeltaTarget
  | event (name : Nat)
  | idOrdering
  | lastEventIdReconnect
  | heartbeatComment
  deriving DecidableEq, Repr

/-- One structural delta between two SSE fingerprints. -/
structure SseDelta where
  deltaClass : DeltaClass
  target : SseDeltaTarget
  deriving DecidableEq, Repr

/-! ## Canonical projection and fingerprinting -/

/-- Project an `SseEventSpec` to its prose-free `SseEventView`. -/
def canonicalEvent (ev : SseEventSpec) : SseEventView :=
  { name := ev.name,
    payloadSchema := ev.payloadSchema,
    terminal := ev.terminal,
    reset := ev.reset }

/-- Insert an `SseEventView` into a list strictly sorted by ascending `name`,
keeping the existing (earlier) entry on duplicate `name`. -/
def insertEventView (item : SseEventView) : List SseEventView → List SseEventView
  | [] => [item]
  | head :: tail =>
    if item.name < head.name then item :: head :: tail
    else if head.name < item.name then head :: insertEventView item tail
    else head :: tail

/-- Canonically deduplicate (keep first entry per event `name`) and sort
event specifications by ascending `name`. -/
def canonicalEvents (events : List SseEventSpec) : List SseEventView :=
  events.foldl (fun acc ev => insertEventView (canonicalEvent ev) acc) []

/-- Build the canonical prose-free structural fingerprint of an SSE stream. -/
def sseFingerprint (spec : SseStreamSpec) : SseFingerprint :=
  { events := canonicalEvents spec.events,
    idOrdering := spec.idOrdering,
    lastEventIdReconnect := spec.lastEventIdReconnect,
    heartbeatComment := spec.heartbeatComment }

/-- Rewrite every prose field in an `SseStreamSpec` using arbitrary functions. -/
def editProseStream (spec : SseStreamSpec)
    (fStreamDesc fEventDesc : Nat → Nat) : SseStreamSpec :=
  { spec with
    descriptionProse := fStreamDesc spec.descriptionProse,
    events := spec.events.map fun ev =>
      { ev with descriptionProse := fEventDesc ev.descriptionProse } }

/-- Strictly increasing order on `SseEventView` by `name`. -/
def StrictlySortedByName : List SseEventView → Prop
  | [] => True
  | head :: tail =>
    (∀ ev ∈ tail, head.name < ev.name) ∧ StrictlySortedByName tail

/-- Event names uniquely identify event views in a list. -/
def EventNamesUnique (events : List SseEventView) : Prop :=
  ∀ a ∈ events, ∀ b ∈ events, a.name = b.name → a = b

/-! ## Structural SSE diffing -/

/-- Whether an event `name` appears in an event view list. -/
def hasEventName (name : Nat) : List SseEventView → Bool
  | [] => false
  | ev :: rest =>
    if ev.name = name then true else hasEventName name rest

/-- First event view matching `name`. -/
def findEventByName (name : Nat) : List SseEventView → Option SseEventView
  | [] => none
  | ev :: rest =>
    if ev.name = name then some ev else findEventByName name rest

/-- Unfiltered event list diff body: missing, added, and changed events. -/
def eventDiffBase (fromEvents toEvents : List SseEventView) : List SseDelta :=
  let missing :=
    (fromEvents.filter (fun ev => !hasEventName ev.name toEvents)).map
      (fun ev => { deltaClass := .missing, target := .event ev.name })
  let added :=
    (toEvents.filter (fun ev => !hasEventName ev.name fromEvents)).map
      (fun ev => { deltaClass := .added, target := .event ev.name })
  let changed :=
    (fromEvents.filter (fun ev =>
      match findEventByName ev.name toEvents with
      | none => false
      | some candidate => decide (candidate ≠ ev))).map
      (fun ev => { deltaClass := .changed, target := .event ev.name })
  missing ++ added ++ changed

/-- Event list diff with non-empty fallback when lists differ only by order
or duplicates. -/
def diffEvents (fromEvents toEvents : List SseEventView) : List SseDelta :=
  if fromEvents = toEvents then []
  else
    let base := eventDiffBase fromEvents toEvents
    if base.isEmpty then [{ deltaClass := .changed, target := .event 0 }]
    else base

/-- Diff `idOrdering`. -/
def diffIdOrdering (fromOrd toOrd : IdOrdering) : List SseDelta :=
  if fromOrd = toOrd then []
  else [{ deltaClass := .changed, target := .idOrdering }]

/-- Diff `lastEventIdReconnect`. -/
def diffReconnect (fromRec toRec : Bool) : List SseDelta :=
  if fromRec = toRec then []
  else [{ deltaClass := .changed, target := .lastEventIdReconnect }]

/-- Diff `heartbeatComment` (`none -> some` is `.added`, `some -> none` is
`.missing`, `some a -> some b` with `a ≠ b` is `.changed`). -/
def diffHeartbeat (fromHb toHb : Option Nat) : List SseDelta :=
  if fromHb = toHb then []
  else
    let cls : DeltaClass :=
      match fromHb, toHb with
      | none, some _ => .added
      | some _, none => .missing
      | _, _ => .changed
    [{ deltaClass := cls, target := .heartbeatComment }]

/-- Diff two SSE fingerprints deterministically into classified `SseDelta`s. -/
def diffSseFingerprints (fromFp toFp : SseFingerprint) : List SseDelta :=
  diffEvents fromFp.events toFp.events ++
    diffIdOrdering fromFp.idOrdering toFp.idOrdering ++
    diffReconnect fromFp.lastEventIdReconnect toFp.lastEventIdReconnect ++
    diffHeartbeat fromFp.heartbeatComment toFp.heartbeatComment

/-! ## Differential SSE frame validation and comparison -/

/-- One captured SSE frame. -/
structure SseFrame where
  eventName : Nat
  id : Option Nat
  dataHash : Nat
  isHeartbeat : Bool
  deriving DecidableEq, Repr

/-- Validation or differential comparison violation on SSE frame streams. -/
inductive SseViolation
  | nonMonotonicId
  | undeclaredEvent
  | eventAfterTerminal
  | frameCountMismatch
  | frameEventMismatch
  | framePayloadMismatch
  | frameIdMismatch
  deriving DecidableEq, Repr

/-- First `SseEventSpec` matching `name` (consistent with keep-first dedup). -/
def findSpecEvent (name : Nat) : List SseEventSpec → Option SseEventSpec
  | [] => none
  | ev :: rest =>
    if ev.name = name then some ev else findSpecEvent name rest

/-- Validate a single frame against `spec` given the highest previously seen
ID (`lastId`) and whether a `terminal` event has already been observed
(`seenTerminal`). Heartbeat frames produce no violations. -/
def validateFrameViolations (spec : SseStreamSpec)
    (lastId : Option Nat) (seenTerminal : Bool) (frame : SseFrame) :
    List SseViolation :=
  if frame.isHeartbeat then []
  else
    let vTerminal := if seenTerminal then [SseViolation.eventAfterTerminal] else []
    let vDeclared :=
      match findSpecEvent frame.eventName spec.events with
      | none => [SseViolation.undeclaredEvent]
      | some _ => []
    let vMono :=
      match spec.idOrdering, lastId, frame.id with
      | .monotonic, some prev, some curr =>
        if curr < prev then [SseViolation.nonMonotonicId] else []
      | _, _, _ => []
    vTerminal ++ vDeclared ++ vMono

/-- Advance the running high-water mark of non-heartbeat frame IDs. -/
def nextLastId (lastId : Option Nat) (frame : SseFrame) : Option Nat :=
  if frame.isHeartbeat then lastId
  else
    match frame.id with
    | none => lastId
    | some curr =>
      match lastId with
      | none => some curr
      | some prev => some (max prev curr)

/-- Advance the `seenTerminal` flag after processing `frame`. -/
def nextSeenTerminal (spec : SseStreamSpec) (seenTerminal : Bool) (frame : SseFrame) : Bool :=
  if frame.isHeartbeat then seenTerminal
  else
    seenTerminal ||
      match findSpecEvent frame.eventName spec.events with
      | some ev => ev.terminal
      | none => false

/-- Validate a stream of frames starting from state `(lastId, seenTerminal)`. -/
def validateSseFramesAux (spec : SseStreamSpec)
    (lastId : Option Nat) (seenTerminal : Bool) : List SseFrame → List SseViolation
  | [] => []
  | frame :: rest =>
    validateFrameViolations spec lastId seenTerminal frame ++
      validateSseFramesAux spec (nextLastId lastId frame)
        (nextSeenTerminal spec seenTerminal frame) rest

/-- Validate a captured SSE frame stream against `spec`: checks non-heartbeat
frames against declared events, enforces non-decreasing IDs when
`spec.idOrdering = .monotonic`, and forbids non-heartbeat frames after any
`terminal` event. -/
def validateSseStream (spec : SseStreamSpec) (frames : List SseFrame) : List SseViolation :=
  validateSseFramesAux spec none false frames

/-- Optionally drop heartbeat frames prior to stream comparison. -/
def normalizeFrames (ignoreHeartbeats : Bool) (frames : List SseFrame) : List SseFrame :=
  if ignoreHeartbeats then frames.filter (fun f => !f.isHeartbeat)
  else frames

/-- Compare two aligned frames field by field. -/
def compareFrame (orig port : SseFrame) : List SseViolation :=
  let vEvent :=
    if orig.isHeartbeat != port.isHeartbeat || orig.eventName != port.eventName then
      [SseViolation.frameEventMismatch]
    else []
  let vPayload :=
    if orig.dataHash != port.dataHash then
      [SseViolation.framePayloadMismatch]
    else []
  let vId :=
    if orig.id != port.id then
      [SseViolation.frameIdMismatch]
    else []
  vEvent ++ vPayload ++ vId

/-- Compare two already-normalized frame lists element-by-element. -/
def compareFrameLists : List SseFrame → List SseFrame → List SseViolation
  | [], [] => []
  | [], _ :: _ => [SseViolation.frameCountMismatch]
  | _ :: _, [] => [SseViolation.frameCountMismatch]
  | o :: os, p :: ps => compareFrame o p ++ compareFrameLists os ps

/-- Differentially compare original and ported SSE frame streams after
optional heartbeat normalization. -/
def compareSseStreams (ignoreHeartbeats : Bool)
    (origFrames portFrames : List SseFrame) : List SseViolation :=
  compareFrameLists
    (normalizeFrames ignoreHeartbeats origFrames)
    (normalizeFrames ignoreHeartbeats portFrames)

/-! ## Private supporting lemmas -/

private theorem mem_insertEventView_of_mem (item x : SseEventView) (acc : List SseEventView)
    (hx : x ∈ acc) :
    x ∈ insertEventView item acc := by
  induction acc with
  | nil => cases hx
  | cons head tail ih =>
    unfold insertEventView
    by_cases h1 : item.name < head.name
    · simp only [h1, ite_true]
      exact List.mem_cons_of_mem item hx
    · simp only [h1, ite_false]
      by_cases h2 : head.name < item.name
      · simp only [h2, ite_true]
        rcases List.mem_cons.mp hx with rfl | htail
        · exact List.mem_cons_self
        · exact List.mem_cons_of_mem head (ih htail)
      · simp only [h2, ite_false]
        exact hx

private theorem mem_insertEventView_imp (item x : SseEventView) (acc : List SseEventView)
    (hx : x ∈ insertEventView item acc) :
    x = item ∨ x ∈ acc := by
  induction acc with
  | nil =>
    simp [insertEventView] at hx
    exact Or.inl hx
  | cons head tail ih =>
    unfold insertEventView at hx
    by_cases h1 : item.name < head.name
    · simp only [h1, ite_true] at hx
      rcases List.mem_cons.mp hx with rfl | hrest
      · exact Or.inl rfl
      · exact Or.inr hrest
    · simp only [h1, ite_false] at hx
      by_cases h2 : head.name < item.name
      · simp only [h2, ite_true] at hx
        rcases List.mem_cons.mp hx with rfl | hrest
        · exact Or.inr List.mem_cons_self
        · rcases ih hrest with rfl | htail
          · exact Or.inl rfl
          · exact Or.inr (List.mem_cons_of_mem head htail)
      · simp only [h2, ite_false] at hx
        exact Or.inr hx

private theorem mem_insertEventView_self (item : SseEventView) (acc : List SseEventView)
    (hcompat : ∀ y ∈ acc, y.name = item.name → y = item) :
    item ∈ insertEventView item acc := by
  induction acc with
  | nil => simp [insertEventView]
  | cons head tail ih =>
    unfold insertEventView
    by_cases h1 : item.name < head.name
    · simp [h1]
    · simp only [h1, ite_false]
      by_cases h2 : head.name < item.name
      · simp only [h2, ite_true]
        apply List.mem_cons_of_mem
        exact ih (fun y hy => hcompat y (List.mem_cons_of_mem head hy))
      · simp only [h2, ite_false]
        have hname : head.name = item.name := by omega
        have heq : head = item := hcompat head List.mem_cons_self hname
        rw [heq]
        exact List.mem_cons_self

private theorem insertEventView_strictlySorted (item : SseEventView) :
    ∀ acc : List SseEventView, StrictlySortedByName acc →
      StrictlySortedByName (insertEventView item acc) := by
  intro acc
  induction acc with
  | nil =>
    intro _
    simp [insertEventView, StrictlySortedByName]
  | cons head tail ih =>
    intro hsorted
    rcases hsorted with ⟨hhead, htail⟩
    unfold insertEventView
    by_cases h1 : item.name < head.name
    · simp only [h1, ite_true]
      unfold StrictlySortedByName
      constructor
      · intro y hy
        rcases List.mem_cons.mp hy with rfl | hyTail
        · exact h1
        · exact Nat.lt_trans h1 (hhead y hyTail)
      · exact ⟨hhead, htail⟩
    · simp only [h1, ite_false]
      by_cases h2 : head.name < item.name
      · simp only [h2, ite_true]
        unfold StrictlySortedByName
        constructor
        · intro y hy
          rcases mem_insertEventView_imp item y tail hy with rfl | hyTail
          · exact h2
          · exact hhead y hyTail
        · exact ih htail
      · simp only [h2, ite_false]
        exact ⟨hhead, htail⟩

private theorem foldl_insertEventView_strictlySorted :
    ∀ (xs : List SseEventSpec) (acc : List SseEventView),
      StrictlySortedByName acc →
      StrictlySortedByName (xs.foldl (fun a e => insertEventView (canonicalEvent e) a) acc) := by
  intro xs
  induction xs with
  | nil =>
    intro acc hsorted
    exact hsorted
  | cons x rest ih =>
    intro acc hsorted
    simp only [List.foldl_cons]
    exact ih _ (insertEventView_strictlySorted (canonicalEvent x) acc hsorted)

private theorem strictlySortedByName_unique :
    ∀ xs : List SseEventView, StrictlySortedByName xs → EventNamesUnique xs := by
  intro xs
  induction xs with
  | nil =>
    intro _ a ha
    cases ha
  | cons head tail ih =>
    intro hsorted a ha b hb hname
    rcases hsorted with ⟨hhead, htail⟩
    rcases List.mem_cons.mp ha with rfl | haTail
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · rfl
      · have hlt := hhead b hbTail
        omega
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · have hlt := hhead a haTail
        omega
      · exact ih htail a haTail b hbTail hname

private theorem strictlySortedByName_eq_of_mem_iff :
    ∀ (xs ys : List SseEventView),
      StrictlySortedByName xs → StrictlySortedByName ys →
      (∀ v, v ∈ xs ↔ v ∈ ys) → xs = ys := by
  intro xs
  induction xs with
  | nil =>
    intro ys _ _ hmem
    cases ys with
    | nil => rfl
    | cons y _ =>
      have hy : y ∈ ([] : List SseEventView) := (hmem y).mpr List.mem_cons_self
      cases hy
  | cons x xs ih =>
    intro ys hxs hys hmem
    cases ys with
    | nil =>
      have hx : x ∈ ([] : List SseEventView) := (hmem x).mp List.mem_cons_self
      cases hx
    | cons y ys =>
      rcases hxs with ⟨hxHead, hxsTail⟩
      rcases hys with ⟨hyHead, hysTail⟩
      have hxIn : x ∈ y :: ys := (hmem x).mp List.mem_cons_self
      have hyIn : y ∈ x :: xs := (hmem y).mpr List.mem_cons_self
      have hxy : x = y := by
        rcases List.mem_cons.mp hxIn with rfl | hxTail
        · rfl
        · rcases List.mem_cons.mp hyIn with h | hyTail
          · exact h.symm
          · have h1 := hyHead x hxTail
            have h2 := hxHead y hyTail
            omega
      subst hxy
      have htailMem : ∀ z, z ∈ xs ↔ z ∈ ys := by
        intro z
        have hz := hmem z
        simp only [List.mem_cons] at hz
        constructor
        · intro hzx
          have hne : z ≠ x := by
            intro heq
            subst heq
            have hlt := hxHead z hzx
            omega
          rcases hz.mp (Or.inr hzx) with heq | hzy
          · exact absurd heq hne
          · exact hzy
        · intro hzy
          have hne : z ≠ x := by
            intro heq
            subst heq
            have hlt := hyHead z hzy
            omega
          rcases hz.mpr (Or.inr hzy) with heq | hzx
          · exact absurd heq hne
          · exact hzx
      rw [ih ys hxsTail hysTail htailMem]

private theorem foldl_insertEventView_mem_iff :
    ∀ (xs : List SseEventSpec) (acc : List SseEventView),
      (∀ y ∈ acc, ∀ e ∈ xs, y.name = e.name → y = canonicalEvent e) →
      (∀ a ∈ xs, ∀ b ∈ xs, a.name = b.name → canonicalEvent a = canonicalEvent b) →
      ∀ v, v ∈ xs.foldl (fun a e => insertEventView (canonicalEvent e) a) acc ↔
        v ∈ acc ∨ ∃ e ∈ xs, canonicalEvent e = v := by
  intro xs
  induction xs with
  | nil =>
    intro acc _ _ v
    simp
  | cons x rest ih =>
    intro acc hcompat hagree v
    simp only [List.foldl_cons]
    have hcompat' :
        ∀ y ∈ insertEventView (canonicalEvent x) acc,
          ∀ e ∈ rest, y.name = e.name → y = canonicalEvent e := by
      intro y hy e he hname
      rcases mem_insertEventView_imp (canonicalEvent x) y acc hy with rfl | hyAcc
      · exact hagree x List.mem_cons_self e (List.mem_cons_of_mem x he) hname
      · exact hcompat y hyAcc e (List.mem_cons_of_mem x he) hname
    have hagree' :
        ∀ a ∈ rest, ∀ b ∈ rest, a.name = b.name → canonicalEvent a = canonicalEvent b := by
      intro a ha b hb
      exact hagree a (List.mem_cons_of_mem x ha) b (List.mem_cons_of_mem x hb)
    rw [ih (insertEventView (canonicalEvent x) acc) hcompat' hagree' v]
    constructor
    · intro h
      rcases h with hvAcc' | ⟨e, he, rfl⟩
      · rcases mem_insertEventView_imp (canonicalEvent x) v acc hvAcc' with rfl | hvAcc
        · exact Or.inr ⟨x, List.mem_cons_self, rfl⟩
        · exact Or.inl hvAcc
      · exact Or.inr ⟨e, List.mem_cons_of_mem x he, rfl⟩
    · intro h
      rcases h with hvAcc | ⟨e, he, rfl⟩
      · exact Or.inl (mem_insertEventView_of_mem (canonicalEvent x) v acc hvAcc)
      · rcases List.mem_cons.mp he with rfl | heRest
        · apply Or.inl
          apply mem_insertEventView_self
          intro y hy hname
          exact hcompat y hy e List.mem_cons_self hname
        · exact Or.inr ⟨e, heRest, rfl⟩

private theorem agree_of_names_nodup :
    ∀ xs : List SseEventSpec, (xs.map (fun e => e.name)).Nodup →
      ∀ a ∈ xs, ∀ b ∈ xs, a.name = b.name → canonicalEvent a = canonicalEvent b := by
  intro xs
  induction xs with
  | nil =>
    intro _ a ha
    cases ha
  | cons head tail ih =>
    intro hnodup a ha b hb hname
    rw [List.map_cons, List.nodup_cons] at hnodup
    rcases hnodup with ⟨hnotMem, htailNodup⟩
    rcases List.mem_cons.mp ha with rfl | haTail
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · rfl
      · exfalso
        apply hnotMem
        exact List.mem_map.mpr ⟨b, hbTail, hname.symm⟩
    · rcases List.mem_cons.mp hb with rfl | hbTail
      · exfalso
        apply hnotMem
        exact List.mem_map.mpr ⟨a, haTail, hname⟩
      · exact ih htailNodup a haTail b hbTail hname

private theorem foldl_insertEventView_prose (fEventDesc : Nat → Nat) :
    ∀ (xs : List SseEventSpec) (acc : List SseEventView),
      (xs.map fun ev => { ev with descriptionProse := fEventDesc ev.descriptionProse }).foldl
        (fun a e => insertEventView (canonicalEvent e) a) acc =
      xs.foldl (fun a e => insertEventView (canonicalEvent e) a) acc := by
  intro xs
  induction xs with
  | nil => intro acc; rfl
  | cons x rest ih =>
    intro acc
    simp only [List.map_cons, List.foldl_cons]
    exact ih (insertEventView (canonicalEvent x) acc)

private theorem hasEventName_true_iff (name : Nat) (events : List SseEventView) :
    hasEventName name events = true ↔ ∃ ev ∈ events, ev.name = name := by
  induction events with
  | nil => simp [hasEventName]
  | cons ev rest ih =>
    unfold hasEventName
    by_cases h : ev.name = name
    · simp [h]
    · simp [h, ih]

private theorem findEventByName_spec (name : Nat) (events : List SseEventView)
    (ev : SseEventView) (h : findEventByName name events = some ev) :
    ev ∈ events ∧ ev.name = name := by
  induction events with
  | nil => simp [findEventByName] at h
  | cons head tail ih =>
    unfold findEventByName at h
    by_cases hp : head.name = name
    · simp only [hp, ite_true, Option.some.injEq] at h
      subst h
      exact ⟨List.mem_cons_self, hp⟩
    · simp only [hp, ite_false] at h
      rcases ih h with ⟨hmem, hname⟩
      exact ⟨List.mem_cons_of_mem head hmem, hname⟩

private theorem diffEvents_ne_nil (fromEvents toEvents : List SseEventView)
    (hne : fromEvents ≠ toEvents) :
    diffEvents fromEvents toEvents ≠ [] := by
  unfold diffEvents
  simp only [hne, ite_false]
  cases hb : (eventDiffBase fromEvents toEvents).isEmpty with
  | true => simp
  | false =>
    simp only [Bool.false_eq_true, ite_false]
    intro hnil
    rw [hnil] at hb
    simp at hb

private theorem diffEvents_eq_nil_iff (fromEvents toEvents : List SseEventView) :
    diffEvents fromEvents toEvents = [] ↔ fromEvents = toEvents := by
  by_cases h : fromEvents = toEvents
  · simp [diffEvents, h]
  · constructor
    · intro hnil; exact absurd hnil (diffEvents_ne_nil fromEvents toEvents h)
    · intro heq; exact absurd heq h

private def advanceLastId (lastId : Option Nat) (frames : List SseFrame) : Option Nat :=
  frames.foldl nextLastId lastId

private def advanceSeenTerminal (spec : SseStreamSpec) (seenTerminal : Bool)
    (frames : List SseFrame) : Bool :=
  frames.foldl (nextSeenTerminal spec) seenTerminal

private theorem validateSseFramesAux_append (spec : SseStreamSpec) :
    ∀ (xs ys : List SseFrame) (lastId : Option Nat) (seenTerminal : Bool),
      validateSseFramesAux spec lastId seenTerminal (xs ++ ys) =
        validateSseFramesAux spec lastId seenTerminal xs ++
          validateSseFramesAux spec (advanceLastId lastId xs)
            (advanceSeenTerminal spec seenTerminal xs) ys := by
  intro xs
  induction xs with
  | nil =>
    intro ys lastId seenTerminal
    simp [validateSseFramesAux, advanceLastId, advanceSeenTerminal]
  | cons x rest ih =>
    intro ys lastId seenTerminal
    simp only [List.cons_append, validateSseFramesAux, advanceLastId, advanceSeenTerminal,
      List.foldl_cons, List.append_assoc]
    rw [ih ys (nextLastId lastId x) (nextSeenTerminal spec seenTerminal x)]
    rfl

private theorem nextLastId_ge (n : Nat) (frame : SseFrame) :
    ∃ m, nextLastId (some n) frame = some m ∧ n ≤ m := by
  unfold nextLastId
  by_cases hhb : frame.isHeartbeat = true
  · simp only [hhb, ite_true]
    exact ⟨n, rfl, Nat.le_refl n⟩
  · have hf : frame.isHeartbeat = false := by
      cases h : frame.isHeartbeat <;> simp_all
    simp only [hf, Bool.false_eq_true, ite_false]
    cases hid : frame.id with
    | none => exact ⟨n, rfl, Nat.le_refl n⟩
    | some curr => exact ⟨max n curr, rfl, Nat.le_max_left n curr⟩

private theorem advanceLastId_ge :
    ∀ (xs : List SseFrame) (n : Nat),
      ∃ m, advanceLastId (some n) xs = some m ∧ n ≤ m := by
  intro xs
  induction xs with
  | nil =>
    intro n
    exact ⟨n, rfl, Nat.le_refl n⟩
  | cons x rest ih =>
    intro n
    simp only [advanceLastId, List.foldl_cons]
    rcases nextLastId_ge n x with ⟨m1, hm1, hle1⟩
    rw [hm1]
    rcases ih m1 with ⟨m2, hm2, hle2⟩
    exact ⟨m2, hm2, Nat.le_trans hle1 hle2⟩

private theorem nextSeenTerminal_true (spec : SseStreamSpec) (frame : SseFrame) :
    nextSeenTerminal spec true frame = true := by
  unfold nextSeenTerminal
  by_cases hhb : frame.isHeartbeat = true
  · simp [hhb]
  · have hf : frame.isHeartbeat = false := by
      cases h : frame.isHeartbeat <;> simp_all
    simp [hf]

private theorem advanceSeenTerminal_true (spec : SseStreamSpec) :
    ∀ xs : List SseFrame, advanceSeenTerminal spec true xs = true := by
  intro xs
  induction xs with
  | nil => rfl
  | cons x rest ih =>
    simp only [advanceSeenTerminal, List.foldl_cons]
    rw [nextSeenTerminal_true spec x]
    exact ih

private theorem validateSseFramesAux_filter_heartbeats (spec : SseStreamSpec) :
    ∀ (frames : List SseFrame) (lastId : Option Nat) (seenTerminal : Bool),
      validateSseFramesAux spec lastId seenTerminal frames =
        validateSseFramesAux spec lastId seenTerminal
          (frames.filter (fun f => !f.isHeartbeat)) := by
  intro frames
  induction frames with
  | nil => intro _ _; rfl
  | cons f rest ih =>
    intro lastId seenTerminal
    cases hhb : f.isHeartbeat with
    | true =>
      simp [validateSseFramesAux, validateFrameViolations, nextLastId, nextSeenTerminal, hhb]
      exact ih lastId seenTerminal
    | false =>
      simp [validateSseFramesAux, hhb]
      exact ih (nextLastId lastId f) (nextSeenTerminal spec seenTerminal f)

private theorem compareFrame_eq_nil_iff (orig port : SseFrame) :
    compareFrame orig port = [] ↔ orig = port := by
  rcases orig with ⟨oe, oi, od, oh⟩
  rcases port with ⟨pe, pi, pd, ph⟩
  unfold compareFrame
  simp only [List.append_eq_nil_iff, SseFrame.mk.injEq]
  by_cases hh : oh = ph <;> by_cases he : oe = pe <;>
    by_cases hd : od = pd <;> by_cases hi : oi = pi <;>
    simp [hh, he, hd, hi]

private theorem compareFrameLists_eq_nil_iff :
    ∀ (xs ys : List SseFrame), compareFrameLists xs ys = [] ↔ xs = ys := by
  intro xs
  induction xs with
  | nil =>
    intro ys
    cases ys with
    | nil => simp [compareFrameLists]
    | cons _ _ => simp [compareFrameLists]
  | cons o os ih =>
    intro ys
    cases ys with
    | nil => simp [compareFrameLists]
    | cons p ps =>
      simp only [compareFrameLists, List.append_eq_nil_iff, List.cons.injEq]
      rw [compareFrame_eq_nil_iff, ih ps]

/-! ## Public theorems: fingerprinting and structural diffing -/

/-- Canonical SSE fingerprints always have strictly sorted event names. -/
theorem sse_fingerprint_events_sorted (spec : SseStreamSpec) :
    StrictlySortedByName (sseFingerprint spec).events :=
  foldl_insertEventView_strictlySorted spec.events [] trivial

/-- Canonical SSE fingerprints always have unique event names. -/
theorem sse_fingerprint_events_unique (spec : SseStreamSpec) :
    EventNamesUnique (sseFingerprint spec).events :=
  strictlySortedByName_unique _ (sse_fingerprint_events_sorted spec)

/-- Determinism: the same SSE stream spec always yields the same fingerprint. -/
theorem sse_fingerprint_deterministic (spec : SseStreamSpec) :
    sseFingerprint spec = sseFingerprint spec :=
  rfl

/-- Prose-edit invariance: rewriting stream or event prose descriptions never
changes the canonical SSE fingerprint. -/
theorem sse_prose_edit_invariant (spec : SseStreamSpec)
    (fStreamDesc fEventDesc : Nat → Nat) :
    sseFingerprint (editProseStream spec fStreamDesc fEventDesc) =
      sseFingerprint spec := by
  unfold sseFingerprint editProseStream canonicalEvents
  simp only [SseFingerprint.mk.injEq, and_true]
  exact foldl_insertEventView_prose fEventDesc spec.events []

/-- Permutation invariance: permuting a duplicate-free event list (with equal
stream-level structural fields) leaves `sseFingerprint` unchanged, regardless
of prose differences. -/
theorem sse_fingerprint_perm_invariant (fromSpec toSpec : SseStreamSpec)
    (hevents : List.Perm fromSpec.events toSpec.events)
    (hnodup : (fromSpec.events.map (fun e => e.name)).Nodup)
    (hord : fromSpec.idOrdering = toSpec.idOrdering)
    (hrec : fromSpec.lastEventIdReconnect = toSpec.lastEventIdReconnect)
    (hhb : fromSpec.heartbeatComment = toSpec.heartbeatComment) :
    sseFingerprint fromSpec = sseFingerprint toSpec := by
  unfold sseFingerprint
  have hagreeFrom :
      ∀ a ∈ fromSpec.events, ∀ b ∈ fromSpec.events,
        a.name = b.name → canonicalEvent a = canonicalEvent b :=
    agree_of_names_nodup fromSpec.events hnodup
  have hagreeTo :
      ∀ a ∈ toSpec.events, ∀ b ∈ toSpec.events,
        a.name = b.name → canonicalEvent a = canonicalEvent b := by
    intro a ha b hb
    exact hagreeFrom a (hevents.mem_iff.mpr ha) b (hevents.mem_iff.mpr hb)
  have hcanonEq : canonicalEvents fromSpec.events = canonicalEvents toSpec.events := by
    apply strictlySortedByName_eq_of_mem_iff
    · exact foldl_insertEventView_strictlySorted fromSpec.events [] trivial
    · exact foldl_insertEventView_strictlySorted toSpec.events [] trivial
    · intro v
      unfold canonicalEvents
      rw [foldl_insertEventView_mem_iff fromSpec.events [] (by simp) hagreeFrom v]
      rw [foldl_insertEventView_mem_iff toSpec.events [] (by simp) hagreeTo v]
      simp only [List.not_mem_nil, false_or]
      constructor
      · rintro ⟨e, he, rfl⟩
        exact ⟨e, hevents.mem_iff.mp he, rfl⟩
      · rintro ⟨e, he, rfl⟩
        exact ⟨e, hevents.mem_iff.mpr he, rfl⟩
  rw [hcanonEq, hord, hrec, hhb]

/-- Structural diff is empty if and only if the two SSE fingerprints are equal. -/
theorem sse_diff_nil_iff_eq (fromFp toFp : SseFingerprint) :
    diffSseFingerprints fromFp toFp = [] ↔ fromFp = toFp := by
  unfold diffSseFingerprints diffIdOrdering diffReconnect diffHeartbeat
  rw [List.append_eq_nil_iff, List.append_eq_nil_iff, List.append_eq_nil_iff,
    diffEvents_eq_nil_iff]
  rcases fromFp with ⟨fe, fo, fr, fh⟩
  rcases toFp with ⟨te, to_, tr, th⟩
  simp only [SseFingerprint.mk.injEq]
  by_cases ho : fo = to_ <;> by_cases hr : fr = tr <;> by_cases hh : fh = th <;>
    simp [ho, hr, hh]

/-- A dropped event surfaces as a `.missing` delta targeting `.event ev.name`. -/
theorem sse_dropped_event_detected (fromFp toFp : SseFingerprint) (ev : SseEventView)
    (hmem : ev ∈ fromFp.events)
    (habsent : hasEventName ev.name toFp.events = false) :
    { deltaClass := .missing, target := .event ev.name } ∈
      diffSseFingerprints fromFp toFp := by
  have hne : fromFp.events ≠ toFp.events := by
    intro heq
    have htrue : hasEventName ev.name toFp.events = true :=
      (hasEventName_true_iff ev.name toFp.events).mpr ⟨ev, heq ▸ hmem, rfl⟩
    rw [habsent] at htrue
    cases htrue
  have hbaseMem : { deltaClass := .missing, target := .event ev.name } ∈
      eventDiffBase fromFp.events toFp.events := by
    unfold eventDiffBase
    simp only [List.mem_append]
    refine Or.inl (Or.inl ?_)
    exact List.mem_map.mpr ⟨ev, List.mem_filter.mpr ⟨hmem, by simp [habsent]⟩, rfl⟩
  have hbaseFalse : (eventDiffBase fromFp.events toFp.events).isEmpty = false := by
    cases hb : (eventDiffBase fromFp.events toFp.events).isEmpty with
    | false => rfl
    | true =>
      have hnil : eventDiffBase fromFp.events toFp.events = [] := by
        simpa using hb
      rw [hnil] at hbaseMem
      cases hbaseMem
  unfold diffSseFingerprints diffEvents
  simp only [hne, ite_false, hbaseFalse, Bool.false_eq_true, List.mem_append]
  exact Or.inl (Or.inl (Or.inl hbaseMem))

/-- A newly added event surfaces as an `.added` delta targeting `.event ev.name`. -/
theorem sse_added_event_detected (fromFp toFp : SseFingerprint) (ev : SseEventView)
    (hmem : ev ∈ toFp.events)
    (habsent : hasEventName ev.name fromFp.events = false) :
    { deltaClass := .added, target := .event ev.name } ∈
      diffSseFingerprints fromFp toFp := by
  have hne : fromFp.events ≠ toFp.events := by
    intro heq
    have htrue : hasEventName ev.name fromFp.events = true :=
      (hasEventName_true_iff ev.name fromFp.events).mpr ⟨ev, heq.symm ▸ hmem, rfl⟩
    rw [habsent] at htrue
    cases htrue
  have hbaseMem : { deltaClass := .added, target := .event ev.name } ∈
      eventDiffBase fromFp.events toFp.events := by
    unfold eventDiffBase
    simp only [List.mem_append]
    refine Or.inl (Or.inr ?_)
    exact List.mem_map.mpr ⟨ev, List.mem_filter.mpr ⟨hmem, by simp [habsent]⟩, rfl⟩
  have hbaseFalse : (eventDiffBase fromFp.events toFp.events).isEmpty = false := by
    cases hb : (eventDiffBase fromFp.events toFp.events).isEmpty with
    | false => rfl
    | true =>
      have hnil : eventDiffBase fromFp.events toFp.events = [] := by
        simpa using hb
      rw [hnil] at hbaseMem
      cases hbaseMem
  unfold diffSseFingerprints diffEvents
  simp only [hne, ite_false, hbaseFalse, Bool.false_eq_true, List.mem_append]
  exact Or.inl (Or.inl (Or.inl hbaseMem))

/-- Any structural modification to an existing event (in a unique-name
fingerprint) surfaces as a `.changed` delta targeting `.event fromEv.name`. -/
theorem sse_event_changed_detected (fromFp toFp : SseFingerprint)
    (fromEv toEv : SseEventView)
    (hunique : EventNamesUnique fromFp.events)
    (hmem : fromEv ∈ fromFp.events)
    (hfind : findEventByName fromEv.name toFp.events = some toEv)
    (hdiff : toEv ≠ fromEv) :
    { deltaClass := .changed, target := .event fromEv.name } ∈
      diffSseFingerprints fromFp toFp := by
  have hbaseMem : { deltaClass := .changed, target := .event fromEv.name } ∈
      eventDiffBase fromFp.events toFp.events := by
    unfold eventDiffBase
    simp only [List.mem_append]
    refine Or.inr ?_
    exact List.mem_map.mpr ⟨fromEv, List.mem_filter.mpr ⟨hmem, by simp [hfind, hdiff]⟩, rfl⟩
  have hbaseFalse : (eventDiffBase fromFp.events toFp.events).isEmpty = false := by
    cases hb : (eventDiffBase fromFp.events toFp.events).isEmpty with
    | false => rfl
    | true =>
      have hnil : eventDiffBase fromFp.events toFp.events = [] := by
        simpa using hb
      rw [hnil] at hbaseMem
      cases hbaseMem
  have hne : fromFp.events ≠ toFp.events := by
    intro heq
    rw [← heq] at hfind
    rcases findEventByName_spec fromEv.name fromFp.events toEv hfind with
      ⟨htoMem, htoName⟩
    exact hdiff (hunique toEv htoMem fromEv hmem htoName)
  unfold diffSseFingerprints diffEvents
  simp only [hne, ite_false, hbaseFalse, Bool.false_eq_true, List.mem_append]
  exact Or.inl (Or.inl (Or.inl hbaseMem))

/-- Changing an event's `payloadSchema` surfaces as a `.changed` event delta. -/
theorem sse_payload_schema_change_detected (fromFp toFp : SseFingerprint)
    (fromEv toEv : SseEventView)
    (hunique : EventNamesUnique fromFp.events)
    (hmem : fromEv ∈ fromFp.events)
    (hfind : findEventByName fromEv.name toFp.events = some toEv)
    (hschema : fromEv.payloadSchema ≠ toEv.payloadSchema) :
    { deltaClass := .changed, target := .event fromEv.name } ∈
      diffSseFingerprints fromFp toFp := by
  apply sse_event_changed_detected fromFp toFp fromEv toEv hunique hmem hfind
  intro heq
  apply hschema
  rw [heq]

/-- Changing `lastEventIdReconnect` surfaces as a `.changed` reconnect delta. -/
theorem sse_reconnect_change_detected (fromFp toFp : SseFingerprint)
    (hrec : fromFp.lastEventIdReconnect ≠ toFp.lastEventIdReconnect) :
    { deltaClass := .changed, target := .lastEventIdReconnect } ∈
      diffSseFingerprints fromFp toFp := by
  unfold diffSseFingerprints diffReconnect
  simp [hrec]

/-- Changing an event's `terminal` flag surfaces as a `.changed` event delta. -/
theorem sse_terminal_change_detected (fromFp toFp : SseFingerprint)
    (fromEv toEv : SseEventView)
    (hunique : EventNamesUnique fromFp.events)
    (hmem : fromEv ∈ fromFp.events)
    (hfind : findEventByName fromEv.name toFp.events = some toEv)
    (hterm : fromEv.terminal ≠ toEv.terminal) :
    { deltaClass := .changed, target := .event fromEv.name } ∈
      diffSseFingerprints fromFp toFp := by
  apply sse_event_changed_detected fromFp toFp fromEv toEv hunique hmem hfind
  intro heq
  apply hterm
  rw [heq]

/-- Changing an event's `reset` flag surfaces as a `.changed` event delta. -/
theorem sse_reset_change_detected (fromFp toFp : SseFingerprint)
    (fromEv toEv : SseEventView)
    (hunique : EventNamesUnique fromFp.events)
    (hmem : fromEv ∈ fromFp.events)
    (hfind : findEventByName fromEv.name toFp.events = some toEv)
    (hreset : fromEv.reset ≠ toEv.reset) :
    { deltaClass := .changed, target := .event fromEv.name } ∈
      diffSseFingerprints fromFp toFp := by
  apply sse_event_changed_detected fromFp toFp fromEv toEv hunique hmem hfind
  intro heq
  apply hreset
  rw [heq]

/-- Changing `idOrdering` surfaces as a `.changed` `idOrdering` delta. -/
theorem sse_id_ordering_change_detected (fromFp toFp : SseFingerprint)
    (hord : fromFp.idOrdering ≠ toFp.idOrdering) :
    { deltaClass := .changed, target := .idOrdering } ∈
      diffSseFingerprints fromFp toFp := by
  unfold diffSseFingerprints diffIdOrdering
  simp [hord]

/-! ## Public theorems: validation and differential stream comparison -/

/-- Comparing any frame stream against itself yields no violations. -/
theorem compare_self_nil (ignoreHeartbeats : Bool) (frames : List SseFrame) :
    compareSseStreams ignoreHeartbeats frames frames = [] := by
  unfold compareSseStreams
  exact (compareFrameLists_eq_nil_iff _ _).mpr rfl

/-- Stream comparison returns `[]` if and only if the normalized frame
streams are equal. -/
theorem compare_nil_iff_norm_eq (ignoreHeartbeats : Bool)
    (origFrames portFrames : List SseFrame) :
    compareSseStreams ignoreHeartbeats origFrames portFrames = [] ↔
      normalizeFrames ignoreHeartbeats origFrames =
        normalizeFrames ignoreHeartbeats portFrames :=
  compareFrameLists_eq_nil_iff _ _

/-- Heartbeat frames have no effect on `validateSseStream`. -/
theorem validate_ignores_heartbeats (spec : SseStreamSpec) (frames : List SseFrame) :
    validateSseStream spec frames =
      validateSseStream spec (normalizeFrames true frames) := by
  unfold validateSseStream normalizeFrames
  simp only [ite_true]
  exact validateSseFramesAux_filter_heartbeats spec frames none false

/-- Under `idOrdering = .monotonic`, any decrease in non-heartbeat frame IDs
(even separated by intermediate frames) triggers `SseViolation.nonMonotonicId`. -/
theorem validate_monotonic_rejects_decrease (spec : SseStreamSpec)
    (pre mid suf : List SseFrame) (f1 f2 : SseFrame) (id1 id2 : Nat)
    (hord : spec.idOrdering = .monotonic)
    (hhb1 : f1.isHeartbeat = false)
    (hhb2 : f2.isHeartbeat = false)
    (hid1 : f1.id = some id1)
    (hid2 : f2.id = some id2)
    (hdec : id2 < id1) :
    SseViolation.nonMonotonicId ∈
      validateSseStream spec (pre ++ f1 :: mid ++ f2 :: suf) := by
  unfold validateSseStream
  rw [validateSseFramesAux_append]
  simp only [List.mem_append]
  apply Or.inr
  simp only [validateSseFramesAux, List.mem_append]
  apply Or.inl
  have hadv :
      advanceLastId none (pre ++ f1 :: mid) =
        advanceLastId (nextLastId (advanceLastId none pre) f1) mid := by
    simp [advanceLastId, List.foldl_append]
  rw [hadv]
  have hnext1 : ∃ m1, nextLastId (advanceLastId none pre) f1 = some m1 ∧ id1 ≤ m1 := by
    unfold nextLastId
    simp only [hhb1, Bool.false_eq_true, ite_false, hid1]
    cases advanceLastId none pre with
    | none => exact ⟨id1, rfl, Nat.le_refl id1⟩
    | some prev => exact ⟨max prev id1, rfl, Nat.le_max_right prev id1⟩
  rcases hnext1 with ⟨m1, hm1, hle1⟩
  rw [hm1]
  rcases advanceLastId_ge mid m1 with ⟨m2, hm2, hle2⟩
  rw [hm2]
  have hlt : id2 < m2 := Nat.lt_of_lt_of_le hdec (Nat.le_trans hle1 hle2)
  unfold validateFrameViolations
  simp [hhb2, hord, hid2, hlt]

/-- Any non-heartbeat frame arriving after a non-heartbeat frame of a `terminal`
event (even separated by intermediate frames) triggers
`SseViolation.eventAfterTerminal`. -/
theorem validate_terminal_rejects_trailing_event (spec : SseStreamSpec)
    (pre mid suf : List SseFrame) (f1 f2 : SseFrame) (ev : SseEventSpec)
    (hhb1 : f1.isHeartbeat = false)
    (hhb2 : f2.isHeartbeat = false)
    (hfind : findSpecEvent f1.eventName spec.events = some ev)
    (hterm : ev.terminal = true) :
    SseViolation.eventAfterTerminal ∈
      validateSseStream spec (pre ++ f1 :: mid ++ f2 :: suf) := by
  unfold validateSseStream
  rw [validateSseFramesAux_append]
  simp only [List.mem_append]
  apply Or.inr
  simp only [validateSseFramesAux, List.mem_append]
  apply Or.inl
  have hadv :
      advanceSeenTerminal spec false (pre ++ f1 :: mid) =
        advanceSeenTerminal spec
          (nextSeenTerminal spec (advanceSeenTerminal spec false pre) f1) mid := by
    simp [advanceSeenTerminal, List.foldl_append]
  rw [hadv]
  have hnext1 : nextSeenTerminal spec (advanceSeenTerminal spec false pre) f1 = true := by
    unfold nextSeenTerminal
    simp [hhb1, hfind, hterm]
  rw [hnext1, advanceSeenTerminal_true spec mid]
  unfold validateFrameViolations
  simp [hhb2]

/-- Any non-heartbeat frame whose `eventName` is not declared in `spec.events`
triggers `SseViolation.undeclaredEvent`. -/
theorem validate_undeclared_event_detected (spec : SseStreamSpec)
    (frames : List SseFrame) (f : SseFrame)
    (hmem : f ∈ frames)
    (hhb : f.isHeartbeat = false)
    (hundecl : findSpecEvent f.eventName spec.events = none) :
    SseViolation.undeclaredEvent ∈ validateSseStream spec frames := by
  rcases List.append_of_mem hmem with ⟨pre, suf, rfl⟩
  unfold validateSseStream
  rw [validateSseFramesAux_append]
  simp only [List.mem_append]
  apply Or.inr
  simp only [validateSseFramesAux, List.mem_append]
  apply Or.inl
  unfold validateFrameViolations
  simp [hhb, hundecl]

end Nasca.SseContract
