/-!
# Security: which elements of a contract look sensitive

Models `src/core/security.rs` (issue #145). `nasca review-security` names the
parameters, headers and fields that seem to carry secrets, personal data and the
like. A finding is a guess from a name or a format. It is never evidence and it
gates nothing, so these theorems are about consistency, not about truth: the
review can miss a sensitive field and can name a harmless one.

What is modelled:

* `words`: how a name is split, so that `accessToken`, `access_token` and
  `ACCESS-TOKEN` are the same words.
* `classify`: the dictionary against one element.
* `judge`: a person's overrides, which always win over the dictionary.
* `review`: findings only for elements that have a citation. A sensitive element
  without one is listed apart, never dropped.

The dictionary is data: `dictionary` below and
`schemas/security-dictionary-v1.json` hold the same rules, and the oracle
compares them.

Outside the model: reading the contract, following `$ref`, and the text of a
report. Rust owes the model these things:

* `owner` holds the words of what the element is a member of: a property's
  parent, or its component schema. The parent of an array item's member is named
  in the singular. A parameter, a header and the top of an inline body have none.
* `kind` is `flag` for a boolean and `number` for an integer or a number, with
  or without null. A reference is followed first.
* A rule's names are lowercase letters and digits, and not empty.
-/

namespace Nasca.Security

/-! ## Words -/

/-- A word of a name, in lowercase. -/
abbrev Word := List Char

inductive CharClass | upper | lower | digit | separator
  deriving DecidableEq, Repr

/-- ASCII only: every other letter counts as a lowercase one. -/
def classOf (c : Char) : CharClass :=
  if c.isUpper then .upper
  else if c.isDigit then .digit
  else if c.isLower || 128 ≤ c.toNat then .lower
  else .separator

/-- Whether a new word starts at a character of class `cur` that follows one of
class `prev` and comes before `next`. `HTTPServer` is `http server`. -/
def startsWord (prev cur : CharClass) (next : Option CharClass) : Bool :=
  match prev, cur with
  | .upper, .upper => next == some .lower
  | .upper, .lower => false
  | .lower, .lower => false
  | .digit, .digit => false
  | _, _ => true

def flush (word : Word) : List Word :=
  if word.isEmpty then [] else [word]

/-- The words of the text that is left, after `word` has been read. -/
def splitFrom (prev : CharClass) (word : Word) : List Char → List Word
  | [] => flush word
  | c :: rest =>
    match classOf c with
    | .separator => flush word ++ splitFrom .separator [] rest
    | cur =>
      if startsWord prev cur (rest.head?.map classOf) then
        flush word ++ splitFrom cur [c.toLower] rest
      else
        splitFrom cur (word ++ [c.toLower]) rest

def words (name : List Char) : List Word :=
  splitFrom .separator [] name

/-! ## The dictionary -/

inductive Category | secret | financial | health | pii
  deriving DecidableEq, Repr

inductive Confidence | low | medium | high
  deriving DecidableEq, Repr

def Confidence.rank : Confidence → Nat
  | .low => 0
  | .medium => 1
  | .high => 2

/-- One step less sure. -/
def Confidence.lowered : Confidence → Confidence
  | .high => .medium
  | _ => .low

structure Rule where
  id : String
  category : Category
  confidence : Confidence
  /-- Spellings without separators: `apikey` is also `api_key` and `ApiKey`. -/
  names : List String
  /-- Spellings that this rule is not about, such as `pagetoken`. -/
  except : List String
  /-- Values of the schema keyword `format`. -/
  formats : List String
  deriving DecidableEq, Repr

structure Dictionary where
  version : String
  /-- Last words that make a name about something else: `token_count`. -/
  benignHeads : List String
  rules : List Rule
  deriving DecidableEq, Repr

inductive Kind | text | number | flag
  deriving DecidableEq, Repr

/-- An element of the contract that carries data. `γ` is its citation. -/
structure Element (γ : Type) where
  pointer : String
  owner : List Word
  name : List Word
  kind : Kind
  format : Option String
  citation : Option γ
  deriving DecidableEq, Repr

/-! ## Matching -/

/-- The words left after the ones that spell `target`, from the first word on. -/
def afterRun (target : Word) : List Word → Option (List Word)
  | [] => none
  | word :: rest =>
    if word == target then some rest
    else if word.isPrefixOf target then afterRun (target.drop word.length) rest
    else none

def suffixes {α : Type} : List α → List (List α)
  | [] => []
  | x :: rest => (x :: rest) :: suffixes rest

/-- What is left of the element's own name after each run that spells `target`.
A run may begin in the owner, as in `card.number`, but it ends in the name. -/
def runs (target : Word) (owner name : List Word) : List (List Word) :=
  ((suffixes (owner ++ name)).filterMap (afterRun target)).filter
    fun rest => decide (rest.length < name.length)

def plural (target : Word) : Word := target ++ ['s']

def spelled (target : Word) (owner name : List Word) : Bool :=
  !(runs target owner name).isEmpty || !(runs (plural target) owner name).isEmpty

/-- How sure a run makes us. At the end of the name, but for a number as in
`cvv2`, as sure as the rule is. Before another word less so, and not at all when
the last word is a benign one. -/
def runConfidence (dict : Dictionary) (rule : Rule) (rest : List Word) : Option Confidence :=
  if rest.all (fun word => word.all Char.isDigit) then some rule.confidence
  else if dict.benignHeads.any (fun head => rest.getLast? == some head.toList) then none
  else some rule.confidence.lowered

/-- A number is never several passwords: `prompt_tokens` counts them. -/
def nameTargets (kind : Kind) (rule : Rule) : List Word :=
  let names := rule.names.map String.toList
  if kind = .number then names else names ++ names.map plural

inductive Basis | name | format
  deriving DecidableEq, Repr

structure Classification where
  rule : String
  category : Category
  confidence : Confidence
  basis : Basis
  deriving DecidableEq, Repr

/-- The surest of the candidates; of equals the first. -/
def surest : List Classification → Option Classification
  | [] => none
  | c :: rest =>
    match surest rest with
    | none => some c
    | some d => if c.confidence.rank < d.confidence.rank then some d else some c

/-- What one rule says of an element, format first. -/
def candidates {γ : Type} (dict : Dictionary) (rule : Rule) (e : Element γ) :
    List Classification :=
  (if e.format.any rule.formats.contains then
    [⟨rule.id, rule.category, rule.confidence, .format⟩] else []) ++
  (if rule.except.any (fun spelling => spelled spelling.toList e.owner e.name) then [] else
    (nameTargets e.kind rule).flatMap fun target =>
      (runs target e.owner e.name).filterMap fun rest =>
        (runConfidence dict rule rest).map fun confidence =>
          ⟨rule.id, rule.category, confidence, .name⟩)

/-- What the dictionary says. A boolean says something about a secret, as in
`password_required`; it does not hold one. -/
def classify {γ : Type} (dict : Dictionary) (e : Element γ) : Option Classification :=
  if e.kind = .flag then none
  else surest (dict.rules.flatMap fun rule => candidates dict rule e)

/-! ## Overrides -/

inductive Selector
  /-- One element. -/
  | pointer (pointer : String)
  /-- Every element with this name, however it is spelled. -/
  | name (spelling : Word)
  deriving DecidableEq, Repr

inductive Decision
  | notSensitive
  | sensitive (category : Category) (confidence : Confidence)
  deriving DecidableEq, Repr

structure Override where
  selector : Selector
  decision : Decision
  deriving DecidableEq, Repr

def Selector.isPointer : Selector → Bool
  | .pointer _ => true
  | .name _ => false

def Selector.selects {γ : Type} (s : Selector) (e : Element γ) : Bool :=
  match s with
  | .pointer p => p == e.pointer
  | .name spelling => !e.name.isEmpty && e.name.flatten == spelling

/-- The override that applies: one for the element itself before one for its
name, and the first of several. -/
def overrideFor {γ : Type} (overrides : List Override) (e : Element γ) : Option Override :=
  ((overrides.filter (·.selector.isPointer)) ++
    (overrides.filter fun o => !o.selector.isPointer)).find? fun o => o.selector.selects e

structure Verdict where
  /-- The outcome: `none` is not sensitive. -/
  outcome : Option (Category × Confidence)
  /-- What the dictionary says, also when it was overridden. -/
  dictionary : Option Classification
  override : Option Override
  deriving DecidableEq, Repr

def Decision.outcome : Decision → Option (Category × Confidence)
  | .notSensitive => none
  | .sensitive category confidence => some (category, confidence)

def judge {γ : Type} (dict : Dictionary) (overrides : List Override) (e : Element γ) : Verdict :=
  let found := classify dict e
  match overrideFor overrides e with
  | some o => ⟨o.decision.outcome, found, some o⟩
  | none => ⟨found.map fun c => (c.category, c.confidence), found, none⟩

/-! ## The review -/

/-- A finding is about an element and its citation, both taken from the list. -/
structure Finding (γ : Type) where
  pointer : String
  citation : γ
  category : Category
  confidence : Confidence
  deriving DecidableEq, Repr

structure Review (γ : Type) where
  findings : List (Finding γ)
  /-- Sensitive elements without a citation. -/
  uncited : List String
  /-- Elements that an override made, or kept, not sensitive. -/
  dismissed : List String
  /-- Overrides that applied to no element. -/
  unused : List Override
  deriving DecidableEq, Repr

def finding {γ : Type} (dict : Dictionary) (overrides : List Override) (e : Element γ) :
    Option (Finding γ) :=
  match (judge dict overrides e).outcome, e.citation with
  | some (category, confidence), some citation =>
    some ⟨e.pointer, citation, category, confidence⟩
  | _, _ => none

def review {γ : Type} (dict : Dictionary) (overrides : List Override)
    (elements : List (Element γ)) : Review γ where
  findings := elements.filterMap (finding dict overrides)
  uncited := (elements.filter fun e =>
    (judge dict overrides e).outcome.isSome && e.citation.isNone).map (·.pointer)
  dismissed := (elements.filter fun e =>
    (judge dict overrides e).outcome.isNone && (judge dict overrides e).override.isSome).map
      (·.pointer)
  unused := overrides.filter fun o =>
    elements.all fun e => overrideFor overrides e != some o

/-! ## The words of a name -/

theorem flush_flatten (word : Word) : (flush word).flatten = word := by
  cases word <;> simp [flush]

theorem flush_nonempty (word : Word) : ∀ w ∈ flush word, w ≠ [] := by
  cases word <;> simp [flush]

/-- Splitting loses and adds nothing: the words are the name without its
separators, in lowercase. -/
theorem splitFrom_flatten (prev : CharClass) (word : Word) (text : List Char) :
    (splitFrom prev word text).flatten =
      word ++ (text.filter fun c => classOf c != .separator).map Char.toLower := by
  induction text generalizing prev word with
  | nil => simp [splitFrom, flush_flatten]
  | cons c rest ih =>
    unfold splitFrom
    cases h : classOf c <;> dsimp only <;>
      first
        | (split <;> simp [ih, flush_flatten, h])
        | simp [ih, flush_flatten, h]

theorem words_flatten (name : List Char) :
    (words name).flatten =
      (name.filter fun c => classOf c != .separator).map Char.toLower := by
  simp [words, splitFrom_flatten]

theorem splitFrom_nonempty (prev : CharClass) (word : Word) (text : List Char) :
    ∀ w ∈ splitFrom prev word text, w ≠ [] := by
  induction text generalizing prev word with
  | nil => exact flush_nonempty word
  | cons c rest ih =>
    intro w hw
    unfold splitFrom at hw
    cases h : classOf c <;> simp only [h] at hw <;>
      first
        | (split at hw
           · rcases List.mem_append.mp hw with hw | hw
             · exact flush_nonempty _ _ hw
             · exact ih _ _ _ hw
           · exact ih _ _ _ hw)
        | (rcases List.mem_append.mp hw with hw | hw
           · exact flush_nonempty _ _ hw
           · exact ih _ _ _ hw)

/-- No word is empty, so a run always reads something. -/
theorem words_nonempty (name : List Char) : ∀ w ∈ words name, w ≠ [] :=
  splitFrom_nonempty _ _ _

/-! ## Runs -/

/-- A run is what it says: whole words, next to each other, that spell the
target. -/
theorem afterRun_spells (target : Word) (ws rest : List Word) :
    afterRun target ws = some rest → ∃ run, ws = run ++ rest ∧ run.flatten = target := by
  induction ws generalizing target with
  | nil => simp [afterRun]
  | cons word more ih =>
    unfold afterRun
    intro h
    split at h
    · rename_i heq
      cases h
      exact ⟨[word], by simp, by simpa using heq⟩
    · split at h
      · rename_i hprefix
        obtain ⟨run, hws, hrun⟩ := ih _ h
        obtain ⟨tail, htail⟩ := List.isPrefixOf_iff_prefix.mp hprefix
        refine ⟨word :: run, by simp [hws], ?_⟩
        rw [List.flatten_cons, hrun, ← htail]
        simp
      · cases h

theorem mem_suffixes {α : Type} (xs ys : List α) (h : ys ∈ suffixes xs) :
    ∃ before, xs = before ++ ys := by
  induction xs with
  | nil => simp [suffixes] at h
  | cons x rest ih =>
    rcases List.mem_cons.mp h with rfl | h
    · exact ⟨[], rfl⟩
    · obtain ⟨before, hb⟩ := ih h
      exact ⟨x :: before, by simp [hb]⟩

/-- Every run is part of the owner and the name, and ends in the name. -/
theorem run_in_name (target : Word) (owner name rest : List Word)
    (h : rest ∈ runs target owner name) :
    (∃ before run, owner ++ name = before ++ run ++ rest ∧ run.flatten = target) ∧
      rest.length < name.length := by
  obtain ⟨hm, hl⟩ := List.mem_filter.mp h
  obtain ⟨suffix, hs, hr⟩ := List.mem_filterMap.mp hm
  obtain ⟨before, hb⟩ := mem_suffixes _ _ hs
  obtain ⟨run, hrun, hspell⟩ := afterRun_spells _ _ _ hr
  exact ⟨⟨before, run, by simp [hb, hrun], hspell⟩, by simpa using hl⟩

/-- An element without a name of its own, such as an array item, is judged by
its format only. -/
theorem no_run_without_name (target : Word) (owner : List Word) :
    runs target owner [] = [] := by
  cases h : runs target owner [] with
  | nil => rfl
  | cons rest more =>
    have := (run_in_name target owner [] rest (by simp [h])).2
    simp at this

/-! ## Classifications -/

theorem surest_mem (cs : List Classification) (c : Classification)
    (h : surest cs = some c) : c ∈ cs := by
  induction cs generalizing c with
  | nil => simp [surest] at h
  | cons d rest ih =>
    unfold surest at h
    split at h
    · cases h; simp
    · rename_i e he
      split at h <;> cases h
      · exact List.mem_cons_of_mem _ (ih _ he)
      · simp

theorem surest_max (cs : List Classification) (c : Classification)
    (h : surest cs = some c) : ∀ d ∈ cs, d.confidence.rank ≤ c.confidence.rank := by
  induction cs generalizing c with
  | nil => simp
  | cons x rest ih =>
    unfold surest at h
    split at h
    · rename_i hnone
      cases h
      cases rest with
      | nil => simp
      | cons y ys =>
        unfold surest at hnone
        split at hnone
        · cases hnone
        · split at hnone <;> cases hnone
    · rename_i e he
      intro d hd
      split at h <;> cases h <;> rcases List.mem_cons.mp hd with rfl | hd
      · omega
      · exact ih _ he _ hd
      · exact Nat.le_refl _
      · have := ih _ he _ hd
        omega

theorem surest_none_iff (cs : List Classification) : surest cs = none ↔ cs = [] := by
  cases cs with
  | nil => simp [surest]
  | cons c rest =>
    simp only [surest]
    split
    · simp
    · split <;> simp

/-- A classification comes from a rule of the dictionary, and no rule says
something surer. -/
theorem classify_from_rule {γ : Type} (dict : Dictionary) (e : Element γ) (c : Classification)
    (h : classify dict e = some c) :
    (∃ rule ∈ dict.rules, c ∈ candidates dict rule e ∧ c.rule = rule.id ∧
        c.category = rule.category) ∧
      ∀ rule ∈ dict.rules, ∀ d ∈ candidates dict rule e,
        d.confidence.rank ≤ c.confidence.rank := by
  unfold classify at h
  split at h
  · cases h
  · constructor
    · obtain ⟨rule, hr, hc⟩ := List.mem_flatMap.mp (surest_mem _ _ h)
      refine ⟨rule, hr, hc, ?_⟩
      unfold candidates at hc
      rcases List.mem_append.mp hc with hc | hc
      · split at hc <;> simp at hc
        subst hc; simp
      · split at hc
        · simp at hc
        · obtain ⟨_, _, hc⟩ := List.mem_flatMap.mp hc
          obtain ⟨_, _, hc⟩ := List.mem_filterMap.mp hc
          obtain ⟨_, _, rfl⟩ := Option.map_eq_some_iff.mp hc
          simp
    · intro rule hr d hd
      exact surest_max _ _ h _ (List.mem_flatMap.mpr ⟨rule, hr, hd⟩)

/-- Nothing is overlooked that a rule says: an element is not classified only
when it is a boolean or no rule has a candidate. -/
theorem unclassified_iff {γ : Type} (dict : Dictionary) (e : Element γ) :
    classify dict e = none ↔
      e.kind = .flag ∨ ∀ rule ∈ dict.rules, candidates dict rule e = [] := by
  unfold classify
  by_cases h : e.kind = .flag <;> simp [h, surest_none_iff]

theorem flag_is_not_sensitive {γ : Type} (dict : Dictionary) (e : Element γ)
    (h : e.kind = .flag) : classify dict e = none := by
  simp [classify, h]

/-- The classification depends on the words, the type and the format, and on
nothing else: not on where the element stands or what cites it. -/
theorem classification_deterministic {γ δ : Type} (dict : Dictionary)
    (a : Element γ) (b : Element δ) (howner : a.owner = b.owner) (hname : a.name = b.name)
    (hkind : a.kind = b.kind) (hformat : a.format = b.format) :
    classify dict a = classify dict b := by
  simp only [classify, candidates, howner, hname, hkind, hformat]

/-! ## Overrides -/

/-- An override decides the outcome, whatever the dictionary says. -/
theorem override_dominates {γ : Type} (dict : Dictionary) (overrides : List Override)
    (e : Element γ) (o : Override) (h : overrideFor overrides e = some o) :
    (judge dict overrides e).outcome = o.decision.outcome ∧
      (judge dict overrides e).override = some o := by
  simp [judge, h]

/-- An override applies whenever one selects the element, and only then. -/
theorem override_applies_iff {γ : Type} (overrides : List Override) (e : Element γ) :
    (overrideFor overrides e).isSome ↔ ∃ o ∈ overrides, o.selector.selects e = true := by
  simp only [overrideFor, List.find?_isSome, List.mem_append, List.mem_filter]
  constructor
  · rintro ⟨o, ho | ho, hs⟩
    · exact ⟨o, ho.1, hs⟩
    · exact ⟨o, ho.1, hs⟩
  · rintro ⟨o, ho, hs⟩
    refine ⟨o, ?_, hs⟩
    cases o.selector.isPointer <;> simp [ho]

/-- One for the element itself wins over one for its name. -/
theorem pointer_override_first {γ : Type} (overrides : List Override) (e : Element γ)
    (o p : Override) (h : overrideFor overrides e = some o) (hp : p ∈ overrides)
    (hs : p.selector = .pointer e.pointer) : o.selector.isPointer = true := by
  unfold overrideFor at h
  rw [List.find?_append] at h
  cases hf : (overrides.filter (·.selector.isPointer)).find? (fun o => o.selector.selects e) with
  | some q =>
    rw [hf] at h
    simp only [Option.some_or, Option.some.injEq] at h
    subst h
    exact (List.mem_filter.mp (List.mem_of_find?_eq_some hf)).2
  | none =>
    have := List.find?_eq_none.mp hf p (by simp [hp, hs, Selector.isPointer])
    simp [hs, Selector.selects] at this

/-- Without an override the dictionary decides. -/
theorem no_override_no_change {γ : Type} (dict : Dictionary) (overrides : List Override)
    (e : Element γ) (h : ∀ o ∈ overrides, o.selector.selects e = false) :
    (judge dict overrides e).outcome =
        (classify dict e).map (fun c => (c.category, c.confidence)) ∧
      (judge dict overrides e).override = none := by
  have hn : overrideFor overrides e = none := by
    cases ho : overrideFor overrides e with
    | none => rfl
    | some o =>
      obtain ⟨p, hp, hs⟩ := (override_applies_iff overrides e).mp (by simp [ho])
      simp [h p hp] at hs
  simp [judge, hn]

/-! ## The review -/

/-- A finding is about an element of the contract, with that element's own
citation. -/
theorem no_finding_without_element {γ : Type} (dict : Dictionary) (overrides : List Override)
    (elements : List (Element γ)) (f : Finding γ)
    (h : f ∈ (review dict overrides elements).findings) :
    ∃ e ∈ elements, e.pointer = f.pointer ∧ e.citation = some f.citation ∧
      (judge dict overrides e).outcome = some (f.category, f.confidence) := by
  obtain ⟨e, he, hf⟩ := List.mem_filterMap.mp h
  refine ⟨e, he, ?_⟩
  unfold finding at hf
  split at hf
  · rename_i ho hc
    cases hf
    exact ⟨rfl, hc, ho⟩
  · cases hf

/-- Every sensitive element is reported: as a finding when it has a citation, and
in the list of uncited elements when it has none. -/
theorem sensitive_is_reported {γ : Type} (dict : Dictionary) (overrides : List Override)
    (elements : List (Element γ)) (e : Element γ) (he : e ∈ elements)
    (category : Category) (confidence : Confidence)
    (h : (judge dict overrides e).outcome = some (category, confidence)) :
    (∃ citation, e.citation = some citation ∧
        ⟨e.pointer, citation, category, confidence⟩ ∈ (review dict overrides elements).findings) ∨
      (e.citation = none ∧ e.pointer ∈ (review dict overrides elements).uncited) := by
  cases hc : e.citation with
  | none =>
    refine .inr ⟨rfl, List.mem_map.mpr ⟨e, ?_, rfl⟩⟩
    simp [he, h, hc]
  | some citation =>
    refine .inl ⟨citation, rfl, List.mem_filterMap.mpr ⟨e, he, ?_⟩⟩
    simp [finding, h, hc]

/-- What a person dismisses is listed as dismissed. -/
theorem dismissal_is_reported {γ : Type} (dict : Dictionary) (overrides : List Override)
    (elements : List (Element γ)) (e : Element γ) (he : e ∈ elements) (o : Override)
    (ho : overrideFor overrides e = some o) (hd : o.decision = .notSensitive) :
    e.pointer ∈ (review dict overrides elements).dismissed := by
  refine List.mem_map.mpr ⟨e, ?_, rfl⟩
  simp [he, judge, ho, hd, Decision.outcome]

/-- An override is unused exactly when it is applied to no element. -/
theorem unused_iff {γ : Type} (dict : Dictionary) (overrides : List Override)
    (elements : List (Element γ)) (o : Override) :
    o ∈ (review dict overrides elements).unused ↔
      o ∈ overrides ∧ ∀ e ∈ elements, overrideFor overrides e ≠ some o := by
  simp [review]

/-! ## The rules themselves -/

/-- The same data as `schemas/security-dictionary-v1.json`. -/
def dictionary : Dictionary where
  version := "1.0"
  benignHeads := [
    "count", "counts", "limit", "limits", "length", "size", "type", "kind",
    "status", "policy", "expiry", "expiration", "expires", "in", "at", "ttl",
    "lifetime", "verified", "enabled", "required", "valid", "template", "endpoint", "format",
    "version", "schema"]
  rules := [
    ⟨"password", .secret, .high,
      ["password", "passwd", "pwd", "passphrase", "passcode"],
      [], ["password"]⟩,
    ⟨"secret", .secret, .high,
      ["secret"],
      [], []⟩,
    ⟨"token", .secret, .high,
      ["token", "jwt"],
      ["pagetoken", "nexttoken", "previoustoken", "prevtoken", "continuationtoken",
        "cursortoken", "synctoken", "designtoken"], []⟩,
    ⟨"api-key", .secret, .high,
      ["apikey", "accesskey", "secretkey", "privatekey", "signingkey", "encryptionkey",
        "sshkey"],
      [], []⟩,
    ⟨"authorization", .secret, .high,
      ["authorization", "cookie", "credential"],
      [], []⟩,
    ⟨"one-time-code", .secret, .high,
      ["otp", "totp", "mfacode", "verificationcode", "recoverycode", "backupcode"],
      [], []⟩,
    ⟨"session", .secret, .medium,
      ["sessionid", "sessionkey"],
      [], []⟩,
    ⟨"pin", .secret, .medium,
      ["pin"],
      ["pincode"], []⟩,
    ⟨"card-number", .financial, .high,
      ["cardnumber", "creditcard", "debitcard", "ccnumber"],
      [], []⟩,
    ⟨"card-security-code", .financial, .high,
      ["cvv", "cvc", "securitycode"],
      [], []⟩,
    ⟨"bank-account", .financial, .high,
      ["iban", "bankaccount", "accountnumber", "routingnumber", "sortcode"],
      [], []⟩,
    ⟨"income", .financial, .medium,
      ["salary", "income"],
      [], []⟩,
    ⟨"health", .health, .high,
      ["diagnosis", "medicalrecord", "bloodtype"],
      [], []⟩,
    ⟨"national-id", .pii, .high,
      ["ssn", "socialsecurity", "nationalid", "taxid", "passport", "driverlicense",
        "driverslicense", "aadhaar"],
      [], []⟩,
    ⟨"birth-date", .pii, .high,
      ["dob", "birthdate", "dateofbirth", "birthday"],
      [], []⟩,
    ⟨"email", .pii, .high,
      ["email", "emailaddress"],
      [], ["email", "idn-email"]⟩,
    ⟨"phone", .pii, .high,
      ["phone", "phonenumber", "telephone", "mobilenumber", "msisdn"],
      [], []⟩,
    ⟨"person-name", .pii, .medium,
      ["firstname", "lastname", "fullname", "middlename", "surname", "maidenname",
        "givenname", "familyname"],
      [], []⟩,
    ⟨"postal-address", .pii, .medium,
      ["streetaddress", "homeaddress", "postaladdress", "mailingaddress", "billingaddress",
        "shippingaddress", "addressline"],
      [], []⟩,
    ⟨"location", .pii, .medium,
      ["latitude", "longitude", "geolocation"],
      [], []⟩,
    ⟨"demographic", .pii, .medium,
      ["gender", "ethnicity", "religion", "nationality"],
      [], []⟩,
    ⟨"username", .pii, .low,
      ["username"],
      [], []⟩,
    ⟨"postal-code", .pii, .low,
      ["postalcode", "postcode", "zipcode", "pincode"],
      [], []⟩,
    ⟨"ip-address", .pii, .low,
      ["ipaddress", "clientip", "remoteip"],
      [], ["ipv4", "ipv6"]⟩]

def lowercase (text : String) : Bool :=
  !text.isEmpty && text.toList.all fun c => c.isLower || c.isDigit

/-- The dictionary keeps what the model expects of it. -/
theorem dictionary_well_formed :
    dictionary.rules.all (fun rule =>
      (rule.names ++ rule.except).all lowercase && !rule.names.isEmpty) = true ∧
    dictionary.benignHeads.all lowercase = true ∧
    (dictionary.rules.map (·.id)).Nodup := by
  decide +kernel

def named (owner name : String) (kind : Kind) : Element Unit :=
  ⟨"", words owner.toList, words name.toList, kind, none, none⟩

/-- Names that must not be findings. -/
theorem benign_names :
    [named "" "token_count" .text, named "" "tokenCount" .number, named "" "promptTokens" .number,
      named "" "next_page_token" .text, named "" "password_required" .flag,
      named "" "tokenizer" .text, named "" "emailVerifiedAt" .text, named "" "pinned" .text,
      named "" "secretary" .text, named "Order" "number" .text].all
      (fun e => (classify dictionary e).isNone) = true := by
  decide +kernel

/-- Names that must be findings, however they are spelled. -/
theorem sensitive_names :
    [named "" "email" .text, named "" "userEmailAddress" .text, named "" "X-API-Key" .text,
      named "" "APIKeys" .text, named "" "refresh_token" .text, named "" "SSN" .number,
      named "" "cvv2" .text, named "Card" "number" .text, named "" "Set-Cookie" .text,
      named "" "dateOfBirth" .text].all
      (fun e => (classify dictionary e).isSome) = true := by
  decide +kernel

end Nasca.Security
