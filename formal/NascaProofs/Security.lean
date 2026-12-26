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

* `owners` holds the words of everything that the element is directly a member of:
  the property around it, or its component schema and each property that refers to
  that schema, directly or as its items. All of them are tried.
* `kind` is `flag` for a boolean and `number` for an integer or a number, with
  or without null. A reference is followed first, also for `format`. What may be
  something else, or does not say what it is, is `text`.
* An element can be read in several ways: by its own name, by that of a schema
  that it refers to and that can hold a value without a field, and in each media
  type. An override for its pointer or its own name decides. Otherwise the surest
  reading counts, each with the override for its own name.
* An array item has no name. Whoever hides values has to hide everything inside a
  sensitive object or array: its members may not be sensitive by themselves.
* Rules of a person come after those of the dictionary, so that of two equally
  sure ones the dictionary's is named. Rule ids are unique among all of them.
* A carrier inside a carrier, as in `token.data.value`, has only `data` as its
  owner. It is not found by itself.
* A rule's names, stems and exceptions are the letters and digits that `words`
  leaves of what is written, and not empty. A rule's exceptions are its own.
-/

namespace Nasca.Security

/-! ## Words -/

/-- A word of a name, in lowercase. -/
abbrev Word := List Char

inductive CharClass | upper | lower | digit | separator
  deriving DecidableEq, Repr

/-- ASCII only: every other character counts as a lowercase letter. -/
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
  /-- Names that also count at the end of a longer word, as in `accesstoken`. -/
  stems : List String
  /-- Spellings that this rule is not about, such as `pagetoken`. -/
  except : List String
  /-- Values of the schema keyword `format`. -/
  formats : List String
  /-- Whether a type, a status or a yes or no already tells what is sensitive, as
  in `diagnosis_type`. Benign last words and booleans then clear nothing. -/
  always : Bool
  deriving DecidableEq, Repr

structure Dictionary where
  version : String
  /-- Last words that make a name about something else: `token_count`. -/
  benignHeads : List String
  /-- Names that say nothing by themselves: `Token.value` is a token. -/
  carriers : List String
  rules : List Rule
  deriving DecidableEq, Repr

inductive Kind | text | number | flag
  deriving DecidableEq, Repr

/-- An element of the contract that carries data. `γ` is its citation. -/
structure Element (γ : Type) where
  pointer : String
  owners : List (List Word)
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

/-- What is left of the name after each word that is longer than `stem` and ends
in it. -/
def glued (stem : Word) (name : List Word) : List (List Word) :=
  (suffixes name).filterMap fun
    | [] => none
    | word :: rest => if word != stem && stem.isSuffixOf word then some rest else none

def plurals (target : Word) : List Word :=
  [target ++ ['s']] ++
    (if [['s'], ['x'], ['z'], ['c', 'h'], ['s', 'h']].any (·.isSuffixOf target) then
      [target ++ ['e', 's']] else []) ++
    if ['y'].isSuffixOf target then [target.dropLast ++ ['i', 'e', 's']] else []

def withPlurals (targets : List String) : List Word :=
  let targets := targets.map String.toList
  targets ++ targets.flatMap plurals

/-- What is left of the name after each match of a name or a stem. -/
def ends (names stems : List Word) (owner name : List Word) : List (List Word) :=
  names.flatMap (fun target => runs target owner name) ++
    stems.flatMap fun stem => glued stem name

/-- The matches of a rule that none of its exceptions ends at. A number is never
several passwords: `prompt_tokens` counts them. -/
def nameEnds (rule : Rule) (kind : Kind) (owner name : List Word) : List (List Word) :=
  let forms := fun targets =>
    if kind = .number then targets.map String.toList else withPlurals targets
  let excused := ends (withPlurals rule.except) (withPlurals rule.except) owner name
  (ends (forms rule.names) (forms rule.stems) owner name).filter fun rest => !excused.contains rest

def isNumber (word : Word) : Bool := word.all Char.isDigit

/-- How sure a match makes us. At the end of the name, but for a number as in
`cvv2`, as sure as the rule is. Before another word less so, and not at all when
the last word is a benign one. -/
def runConfidence (dict : Dictionary) (rule : Rule) (rest : List Word) : Option Confidence :=
  match (rest.filter fun word => !isNumber word).getLast? with
  | none => some rule.confidence
  | some last =>
    if !rule.always && dict.benignHeads.any (fun head => last == head.toList) then none
    else some rule.confidence.lowered

/-- One of a plural: `cards.number` is a card number. -/
def singular (word : Word) : Word :=
  if ['i', 'e', 's'].isSuffixOf word then word.take (word.length - 3) ++ ['y']
  else if ['s', 's', 'e', 's'].isSuffixOf word then word.take (word.length - 2)
  else if ['s', 's'].isSuffixOf word then word
  else if ['s'].isSuffixOf word then word.dropLast
  else word

def singularLast (name : List Word) : List Word :=
  match name.getLast? with
  | none => []
  | some last => name.dropLast ++ [singular last]

/-- The owners and names to try. A carrier is also named by its owner. -/
def readings {γ : Type} (dict : Dictionary) (e : Element γ) : List (List Word × List Word) :=
  let owners := if e.owners.isEmpty then [[]] else
    e.owners.flatMap fun owner => [owner, singularLast owner]
  let carrier := !e.name.isEmpty &&
    e.name.all fun word => dict.carriers.any fun text => word == text.toList
  owners.flatMap fun owner =>
    (owner, e.name) :: if carrier then [([], owner)] else []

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

/-- What one rule says of an element, format first. A boolean says something
about a secret, as in `password_required`; it does not hold one. -/
def candidates {γ : Type} (dict : Dictionary) (rule : Rule) (e : Element γ) :
    List Classification :=
  if e.kind = .flag && !rule.always then [] else
  (if e.format.any rule.formats.contains then
    [⟨rule.id, rule.category, rule.confidence, .format⟩] else []) ++
  (readings dict e).flatMap fun (owner, name) =>
    (nameEnds rule e.kind owner name).filterMap fun rest =>
      (runConfidence dict rule rest).map fun confidence =>
        ⟨rule.id, rule.category, confidence, .name⟩

/-- What the dictionary says. -/
def classify {γ : Type} (dict : Dictionary) (e : Element γ) : Option Classification :=
  surest (dict.rules.flatMap fun rule => candidates dict rule e)

/-! ## Overrides -/

inductive Selector
  /-- One element. -/
  | pointer (pointer : String)
  /-- Every element with this name, however it is spelled. -/
  | name (text : String)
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
  | .name text => !e.name.isEmpty && e.name.flatten == (words text.toList).flatten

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

/-- An element with what is said about it, and why. -/
structure Entry where
  pointer : String
  verdict : Verdict
  deriving DecidableEq, Repr

structure Finding (γ : Type) where
  entry : Entry
  citation : γ
  deriving DecidableEq, Repr

structure Review (γ : Type) where
  findings : List (Finding γ)
  /-- Sensitive elements without a citation. -/
  uncited : List Entry
  /-- Elements that an override made, or kept, not sensitive. -/
  dismissed : List Entry
  /-- Overrides that applied to no element. -/
  unused : List Override
  deriving DecidableEq, Repr

def entry {γ : Type} (dict : Dictionary) (overrides : List Override) (e : Element γ) : Entry :=
  ⟨e.pointer, judge dict overrides e⟩

def finding {γ : Type} (dict : Dictionary) (overrides : List Override) (e : Element γ) :
    Option (Finding γ) :=
  if (judge dict overrides e).outcome.isSome then
    e.citation.map fun citation => ⟨entry dict overrides e, citation⟩
  else none

def review {γ : Type} (dict : Dictionary) (overrides : List Override)
    (elements : List (Element γ)) : Review γ where
  findings := elements.filterMap (finding dict overrides)
  uncited := (elements.filter fun e =>
    (judge dict overrides e).outcome.isSome && e.citation.isNone).map (entry dict overrides)
  dismissed := (elements.filter fun e =>
    (judge dict overrides e).outcome.isNone && (judge dict overrides e).override.isSome).map
      (entry dict overrides)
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

/-- No run is missed: reading a word as soon as it fits finds every run. -/
theorem afterRun_complete (run rest : List Word) (hne : run ≠ []) (h : ∀ w ∈ run, w ≠ []) :
    afterRun run.flatten (run ++ rest) = some rest := by
  induction run with
  | nil => exact absurd rfl hne
  | cons word more ih =>
    cases more with
    | nil => simp [afterRun]
    | cons next others =>
      have hnext : next ≠ [] := h next (by simp)
      have hstep : (word == word ++ (next :: others).flatten) = false := by
        cases next with
        | nil => exact absurd rfl hnext
        | cons c cs => simp
      have hprefix : word.isPrefixOf (word ++ (next :: others).flatten) = true :=
        List.isPrefixOf_iff_prefix.mpr (List.prefix_append _ _)
      have := ih (by simp) fun w hw => h w (List.mem_cons_of_mem _ hw)
      rw [List.flatten_cons, List.cons_append, afterRun, hstep, hprefix]
      simpa using this

theorem suffixes_complete {α : Type} (before : List α) (x : α) (after : List α) :
    x :: after ∈ suffixes (before ++ x :: after) := by
  induction before with
  | nil => simp [suffixes]
  | cons y ys ih => simp [suffixes, ih]

/-- Whole words that spell the target, and end in the name, are always found. -/
theorem run_is_found (owner name before run rest : List Word) (hne : run ≠ [])
    (h : ∀ w ∈ run, w ≠ []) (hsplit : owner ++ name = before ++ run ++ rest)
    (hlen : rest.length < name.length) : rest ∈ runs run.flatten owner name := by
  refine List.mem_filter.mpr ⟨List.mem_filterMap.mpr ⟨run ++ rest, ?_, ?_⟩, by simpa using hlen⟩
  · rw [hsplit, List.append_assoc]
    cases run with
    | nil => exact absurd rfl hne
    | cons w ws => exact suffixes_complete _ _ _
  · exact afterRun_complete run rest hne h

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

/-- A stem counts only at the end of a longer word of the name. -/
theorem glued_in_name (stem : Word) (name rest : List Word) (h : rest ∈ glued stem name) :
    ∃ before word, name = before ++ word :: rest ∧ word ≠ stem ∧ stem <:+ word := by
  obtain ⟨suffix, hs, hr⟩ := List.mem_filterMap.mp h
  obtain ⟨before, hb⟩ := mem_suffixes _ _ hs
  cases suffix with
  | nil => simp at hr
  | cons word more =>
    simp only at hr
    split at hr
    · rename_i hc
      cases hr
      simp only [Bool.and_eq_true, bne_iff_ne, ne_eq, List.isSuffixOf_iff_suffix] at hc
      exact ⟨before, word, hb, hc.1, hc.2⟩
    · cases hr

/-- No name matches an element without one, whatever its owner is called. -/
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
  constructor
  · obtain ⟨rule, hr, hc⟩ := List.mem_flatMap.mp (surest_mem _ _ h)
    refine ⟨rule, hr, hc, ?_⟩
    unfold candidates at hc
    split at hc
    · simp at hc
    · rcases List.mem_append.mp hc with hc | hc
      · split at hc <;> simp at hc
        subst hc; simp
      · obtain ⟨_, _, hc⟩ := List.mem_flatMap.mp hc
        obtain ⟨_, _, hc⟩ := List.mem_filterMap.mp hc
        obtain ⟨_, _, rfl⟩ := Option.map_eq_some_iff.mp hc
        simp
  · intro rule hr d hd
    exact surest_max _ _ h _ (List.mem_flatMap.mpr ⟨rule, hr, hd⟩)

/-- An element is unclassified only when no rule has a candidate. -/
theorem unclassified_iff {γ : Type} (dict : Dictionary) (e : Element γ) :
    classify dict e = none ↔ ∀ rule ∈ dict.rules, candidates dict rule e = [] := by
  simp [classify, surest_none_iff]

/-- A format that a rule names is a candidate, whatever the name is. -/
theorem format_is_enough {γ : Type} (dict : Dictionary) (rule : Rule) (e : Element γ)
    (format : String) (hk : e.kind ≠ .flag) (hf : e.format = some format)
    (hm : format ∈ rule.formats) :
    ⟨rule.id, rule.category, rule.confidence, .format⟩ ∈ candidates dict rule e := by
  simp [candidates, hk, hf, hm]

/-- An array item has no name, so only its format counts. -/
theorem nameless_by_format {γ : Type} (dict : Dictionary) (rule : Rule) (e : Element γ)
    (hn : e.name = []) : ∀ c ∈ candidates dict rule e, c.basis = .format := by
  have hends : ∀ owner, nameEnds rule e.kind owner [] = [] := by
    intro owner
    simp [nameEnds, ends, no_run_without_name, glued, suffixes]
  intro c hc
  unfold candidates at hc
  split at hc
  · simp at hc
  · rcases List.mem_append.mp hc with hc | hc
    · split at hc <;> simp at hc
      subst hc; rfl
    · obtain ⟨⟨owner, name⟩, hr, hc⟩ := List.mem_flatMap.mp hc
      have hname : name = [] := by
        simp only [readings, hn] at hr
        simp at hr
        obtain ⟨_, _, _, hr⟩ := hr
        exact hr
      subst hname
      simp [hends] at hc

/-- A boolean is classified only by a rule for which a yes or no tells enough. -/
theorem flag_needs_always {γ : Type} (dict : Dictionary) (rule : Rule) (e : Element γ)
    (hk : e.kind = .flag) (ha : rule.always = false) : candidates dict rule e = [] := by
  simp [candidates, hk, ha]

/-- The classification depends on the words, the type and the format, and on
nothing else: not on where the element stands or what cites it. -/
theorem classification_deterministic {γ δ : Type} (dict : Dictionary)
    (a : Element γ) (b : Element δ) (howners : a.owners = b.owners) (hname : a.name = b.name)
    (hkind : a.kind = b.kind) (hformat : a.format = b.format) :
    classify dict a = classify dict b := by
  simp only [classify, candidates, readings, howners, hname, hkind, hformat]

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
citation and verdict. The verdict names the override that was applied. -/
theorem no_finding_without_element {γ : Type} (dict : Dictionary) (overrides : List Override)
    (elements : List (Element γ)) (f : Finding γ)
    (h : f ∈ (review dict overrides elements).findings) :
    ∃ e ∈ elements, f.entry = entry dict overrides e ∧ e.citation = some f.citation ∧
      f.entry.verdict.outcome.isSome = true ∧
      f.entry.verdict.override = overrideFor overrides e := by
  obtain ⟨e, he, hf⟩ := List.mem_filterMap.mp h
  refine ⟨e, he, ?_⟩
  unfold finding at hf
  split at hf
  · rename_i ho
    obtain ⟨citation, hc, rfl⟩ := Option.map_eq_some_iff.mp hf
    refine ⟨rfl, hc, ho, ?_⟩
    simp only [entry, judge]
    split <;> simp_all
  · cases hf

/-- Every sensitive element is reported: as a finding when it has a citation, and
in the list of uncited elements when it has none. -/
theorem sensitive_is_reported {γ : Type} (dict : Dictionary) (overrides : List Override)
    (elements : List (Element γ)) (e : Element γ) (he : e ∈ elements)
    (h : (judge dict overrides e).outcome.isSome = true) :
    (∃ citation, e.citation = some citation ∧
        ⟨entry dict overrides e, citation⟩ ∈ (review dict overrides elements).findings) ∨
      (e.citation = none ∧ entry dict overrides e ∈ (review dict overrides elements).uncited) := by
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
    entry dict overrides e ∈ (review dict overrides elements).dismissed := by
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
  benignHeads :=
      ["count", "counts", "limit", "limits", "length", "size", "type", "kind", "status",
        "policy", "expiry", "expiration", "expires", "in", "at", "ttl", "lifetime",
        "verified", "enabled", "required", "valid", "template", "endpoint", "format",
        "version", "schema", "method", "provider", "scheme", "scope", "scopes", "response",
        "request"]
  carriers := ["value", "values", "data", "raw", "text", "plaintext"]
  rules := [
    ⟨"password", .secret, .high,
      ["password", "passwd", "pwd", "passphrase", "passcode", "passwordhash", "creds",
        "credential", "dbpass"],
      ["password", "passwd", "pwd"], [], ["password"], false⟩,
    ⟨"secret", .secret, .high,
      ["secret", "securityanswer", "connectionstring", "mnemonic", "seedphrase",
        "recoveryphrase", "signedurl", "presignedurl", "sasurl", "databaseurl", "dsn",
        "privatepem", "clientassertion"],
      ["secret"], [], [], false⟩,
    ⟨"token", .secret, .high,
      ["token", "jwt", "bearer"],
      ["token"], ["pagetoken", "nexttoken", "previoustoken", "prevtoken",
        "continuationtoken", "cursortoken", "synctoken", "designtoken", "paginationtoken",
        "resumetoken", "starttoken", "skiptoken", "cancellationtoken", "eostoken",
        "bostoken", "padtoken", "stoptoken"], [], false⟩,
    ⟨"api-key", .secret, .high,
      ["apikey", "accesskey", "secretkey", "privatekey", "signingkey", "encryptionkey",
        "decryptionkey", "sshkey", "authkey", "appkey", "masterkey", "clientkey",
        "consumerkey", "sharedkey", "servicekey", "accountkey", "subscriptionkey",
        "licensekey", "symmetrickey", "aeskey", "rsakey", "hmackey", "encryptedkey",
        "recoverykey", "accesskeyid", "storagekey", "gpgkey", "pgpkey", "deploykey"],
      ["apikey", "accesskey", "secretkey", "privatekey"], [], [], false⟩,
    ⟨"authorization", .secret, .high,
      ["authorization", "cookie", "basicauth"],
      [], [], [], false⟩,
    ⟨"one-time-code", .secret, .high,
      ["otp", "totp", "otpcode", "mfacode", "2facode", "twofactorcode", "verificationcode",
        "recoverycode", "backupcode", "authcode", "authorizationcode", "smscode",
        "confirmationcode", "resetcode", "accesscode", "devicecode", "codeverifier",
        "onetimecode", "activationcode", "logincode"],
      [], [], [], false⟩,
    ⟨"session", .secret, .medium,
      ["sessionid", "sessionkey", "sid", "jsessionid", "phpsessid"],
      [], [], [], false⟩,
    ⟨"pin", .secret, .medium,
      ["pin", "pincode"],
      [], [], [], false⟩,
    ⟨"possible-secret", .secret, .medium,
      ["pass", "auth", "signature"],
      [], [], [], false⟩,
    ⟨"card-number", .financial, .high,
      ["cardnumber", "cardno", "creditcard", "debitcard", "ccnumber", "ccnum"],
      [], [], [], false⟩,
    ⟨"card-security-code", .financial, .high,
      ["cvv", "cvc", "csc", "securitycode"],
      ["cvv"], [], [], false⟩,
    ⟨"card-details", .financial, .medium,
      ["pan", "cardexpiry", "cardholder", "cardholdername"],
      [], [], [], false⟩,
    ⟨"bank-account", .financial, .high,
      ["iban", "bankaccount", "accountnumber", "accountno", "acctnumber", "acctno",
        "routingnumber", "sortcode", "swiftcode", "bic", "ifsc", "ifsccode"],
      [], [], [], false⟩,
    ⟨"income", .financial, .medium,
      ["salary", "income", "balance", "creditscore"],
      [], [], [], false⟩,
    ⟨"national-id", .pii, .high,
      ["ssn", "ssnlast", "socialsecurity", "socialsecuritynumber", "nationalid",
        "nationalinsurance", "nationalinsurancenumber", "idnumber", "taxid", "taxnumber",
        "taxpayerid", "itin", "cpf", "passport", "passportnumber", "driverlicense",
        "driverslicense", "driverlicence", "driverslicence", "drivinglicense",
        "drivinglicence", "aadhaar", "aadhar", "nhsnumber"],
      ["ssn"], [], [], false⟩,
    ⟨"health", .health, .high,
      ["diagnosis", "diagnoses", "medicalrecord", "medicalrecordnumber", "mrn",
        "medication", "allergy", "prescription", "bloodtype", "bloodgroup",
        "insurancenumber", "disability", "pregnant", "insuranceid"],
      [], [], [], true⟩,
    ⟨"biometric", .health, .medium,
      ["biometric", "fingerprint"],
      [], [], [], false⟩,
    ⟨"birth-date", .pii, .high,
      ["dob", "birthdate", "dateofbirth", "birthday"],
      [], [], [], false⟩,
    ⟨"email", .pii, .high,
      ["email", "emailaddress"],
      ["email"], ["voicemail"], ["email", "idn-email"], false⟩,
    ⟨"phone", .pii, .high,
      ["phone", "phonenumber", "telephone", "mobilenumber", "cellphone", "contactnumber",
        "msisdn", "fax", "cellnumber", "homephone", "userphone"],
      [], [], [], false⟩,
    ⟨"mobile", .pii, .medium,
      ["mobile"],
      [], [], [], false⟩,
    ⟨"person-name", .pii, .medium,
      ["firstname", "lastname", "fullname", "middlename", "surname", "maidenname",
        "givenname", "familyname", "legalname", "customername", "patientname",
        "contactname", "fname", "lname", "forename", "nickname"],
      [], [], [], false⟩,
    ⟨"postal-address", .pii, .medium,
      ["streetaddress", "homeaddress", "postaladdress", "mailingaddress", "billingaddress",
        "shippingaddress", "addressline", "street"],
      [], [], [], false⟩,
    ⟨"location", .pii, .medium,
      ["latitude", "longitude", "geolocation", "coordinates", "lat", "lng", "lon"],
      [], [], [], false⟩,
    ⟨"demographic", .pii, .medium,
      ["gender", "ethnicity", "religion", "nationality", "race", "sexualorientation",
        "maritalstatus", "sex", "citizenship"],
      [], [], [], true⟩,
    ⟨"username", .pii, .low,
      ["username", "displayname"],
      [], [], [], false⟩,
    ⟨"postal-code", .pii, .low,
      ["postalcode", "postcode", "zipcode", "zip"],
      [], [], [], false⟩,
    ⟨"ip-address", .pii, .low,
      ["ip", "ipaddress", "clientip", "remoteip", "sourceip", "userip", "remoteaddr",
        "forwardedfor"],
      [], [], ["ipv4", "ipv6"], false⟩,
    ⟨"address", .pii, .low,
      ["address", "city"],
      [], [], [], false⟩]

def lowercase (text : String) : Bool :=
  !text.isEmpty && text.toList.all fun c => c.isLower || c.isDigit

/-- The dictionary keeps what the model expects of it. -/
theorem dictionary_well_formed :
    dictionary.rules.all (fun rule =>
      (rule.names ++ rule.stems ++ rule.except).all lowercase && !rule.names.isEmpty) = true ∧
    (dictionary.benignHeads ++ dictionary.carriers).all lowercase = true ∧
    (dictionary.rules.map (·.id)).Nodup := by
  decide +kernel

def named (owner name : String) (kind : Kind) : Element Unit :=
  ⟨"", if owner.isEmpty then [] else [words owner.toList], words name.toList, kind, none, none⟩

/-- Names that must not be findings. -/
theorem benign_names :
    [named "" "token_count" .text, named "" "token_count_2" .text, named "" "tokenCount" .number,
      named "" "promptTokens" .number, named "" "next_page_token" .text,
      named "" "nextpagetoken" .text, named "" "password_required" .flag,
      named "" "tokenizer" .text, named "" "emailVerifiedAt" .text, named "" "pinned" .text,
      named "" "secretary" .text, named "Order" "number" .text, named "Order" "value" .text,
      named "Token" "id" .text, named "TokenResponse" "data" .text, named "" "sides" .text,
      named "" "voicemail" .text].all
      (fun e => (classify dictionary e).isNone) = true := by
  decide +kernel

/-- Names that must be findings, however they are spelled. -/
theorem sensitive_names :
    [named "" "email" .text, named "" "userEmailAddress" .text, named "" "X-API-Key" .text,
      named "" "APIKeys" .text, named "" "refresh_token" .text, named "" "accesstoken" .text,
      named "" "JWTtoken" .text, named "" "clientsecret" .text, named "" "SSN" .number,
      named "" "cvv2" .text, named "Cards" "number" .text, named "" "Set-Cookie" .text,
      named "" "dateOfBirth" .text, named "Token" "value" .text, named "emails" "value" .text,
      named "" "billingAddresses" .text, named "" "salaries" .text,
      named "" "diagnosis_status" .text, named "" "has_disability" .flag, named "" "one_time_code" .text,
      named "" "awssecretaccesskey" .text, named "" "database_url" .text].all
      (fun e => (classify dictionary e).isSome) = true := by
  decide +kernel

end Nasca.Security
