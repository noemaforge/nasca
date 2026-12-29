/-
# CLI contract model

Models the pure contract representation, option value-source precedence,
flag conflict detection, and deterministic ordering/canonicalization primitives
for CLI contracts (issue #217).

## Abstractions

* Identifiers, flag names, command path segments, config key path segments,
  exit code categories, schema ids, default values, and prose payloads are
  opaque `Nat`s (or `List Nat` for hierarchical command/config paths).
* `ValueSource` models the four precedence layers (`flag < env < config < defaultVal`)
  and `resolveEffectiveValue` resolves the highest-precedence present source.
* `hasConflict` checks symmetric conflict declarations between two flag ids
  over a `List FlagSpec`.
* Generic strict linear order helpers (`natLt`, `natListLt`, `natPairLt`,
  `sortByOrder`, `sortUniqueByOrder`) provide total deterministic canonical
  ordering reused by `Nasca.CliFingerprint`.

## Boundary

Not modelled here: CLI argument parsing, shell tokenization, environment
variable lookup, JSON/TOML/YAML file I/O, or clap/cobra/click/argparse
source extraction. Those belong to the Rust implementation; this file proves
the finite semantic and canonicalization invariants over the extracted model.
-/

namespace Nasca.CliContract

/-- Typed value domain for CLI flags, positional arguments, and config keys. -/
inductive ValueType
  | bool
  | string
  | int
  | float
  | path
  | enumVal (values : List Nat)
  deriving DecidableEq, Repr

/-- Source supplying an effective option value, ordered by precedence. -/
inductive ValueSource
  | flag
  | env
  | config
  | defaultVal
  deriving DecidableEq, Repr

/-- Strict precedence rank (`flag < env < config < defaultVal`). -/
def precedenceRank : ValueSource → Nat
  | .flag => 0
  | .env => 1
  | .config => 2
  | .defaultVal => 3

/-- Resolve the effective value and winning source from optional values at each
precedence layer: `flag` beats `env`, `env` beats `config`, `config` beats
`defaultVal`. -/
def resolveEffectiveValue
    (flagVal envVal configVal defaultVal : Option Nat) :
    Option (ValueSource × Nat) :=
  match flagVal with
  | some v => some (.flag, v)
  | none =>
    match envVal with
    | some v => some (.env, v)
    | none =>
      match configVal with
      | some v => some (.config, v)
      | none =>
        match defaultVal with
        | some v => some (.defaultVal, v)
        | none => none

/-- Supported configuration file formats. -/
inductive ConfigFormat
  | json
  | toml
  | yaml
  deriving DecidableEq, Repr

/-- Canonical rank for configuration formats. -/
def configFormatRank : ConfigFormat → Nat
  | .json => 0
  | .toml => 1
  | .yaml => 2

/-- Output channels produced by a CLI command. -/
inductive OutputChannel
  | stdout
  | stderr
  | jsonStdout
  deriving DecidableEq, Repr

/-- Canonical rank for output channels. -/
def outputChannelRank : OutputChannel → Nat
  | .stdout => 0
  | .stderr => 1
  | .jsonStdout => 2

/-- Specification of a CLI flag/option. -/
structure FlagSpec where
  id : Nat
  shortName : Option Nat
  longName : Option Nat
  aliases : List Nat
  valueType : ValueType
  defaultVal : Option Nat
  repeatable : Bool
  required : Bool
  conflicts : List Nat
  envVar : Option Nat
  configKey : Option (List Nat)
  helpProse : Nat
  deriving DecidableEq, Repr

/-- Specification of a CLI positional argument. -/
structure PositionalSpec where
  index : Nat
  name : Nat
  valueType : ValueType
  required : Bool
  variadic : Bool
  defaultVal : Option Nat
  helpProse : Nat
  deriving DecidableEq, Repr

/-- Specification of a CLI process exit code. -/
structure ExitCodeSpec where
  code : Nat
  category : Nat
  meaningProse : Nat
  deriving DecidableEq, Repr

/-- Specification of a configuration key. -/
structure ConfigKeySpec where
  keyPath : List Nat
  valueType : ValueType
  required : Bool
  defaultVal : Option Nat
  descriptionProse : Nat
  deriving DecidableEq, Repr

/-- Configuration schema for a CLI contract. -/
structure ConfigSchemaSpec where
  formats : List ConfigFormat
  keys : List ConfigKeySpec
  deriving DecidableEq, Repr

/-- Output schema specification for a command channel. -/
structure OutputSchemaSpec where
  channel : OutputChannel
  schemaId : Nat
  descriptionProse : Nat
  deriving DecidableEq, Repr

/-- Specification of a CLI command or subcommand. -/
structure CommandSpec where
  path : List Nat
  aliases : List Nat
  flags : List FlagSpec
  positionals : List PositionalSpec
  exitCodes : List ExitCodeSpec
  outputs : List OutputSchemaSpec
  helpProse : Nat
  deriving DecidableEq, Repr

/-- Top-level CLI contract. -/
structure CliContract where
  name : Nat
  commands : List CommandSpec
  config : ConfigSchemaSpec
  aboutProse : Nat
  deriving DecidableEq, Repr

/-! ## Conflict detection -/

/-- Whether any flag in `flags` with id `src` lists `dst` in its `conflicts`. -/
def declaresConflict (flags : List FlagSpec) (src dst : Nat) : Bool :=
  flags.any (fun flag => decide (flag.id = src) && flag.conflicts.contains dst)

/-- Symmetric conflict relation between two flag ids under `flags`. -/
def hasConflict (flags : List FlagSpec) (a b : Nat) : Bool :=
  declaresConflict flags a b || declaresConflict flags b a

/-- Whether a set of active flag ids contains any conflicting pair under `flags`. -/
def activeFlagsConflict (flags : List FlagSpec) (active : List Nat) : Bool :=
  active.any (fun a => active.any (fun b => hasConflict flags a b))

/-! ## Canonical ordering and sorting helpers -/

/-- Strict order on `Nat`. -/
def natLt (a b : Nat) : Bool :=
  decide (a < b)

/-- Lexicographic strict order on `List Nat`. -/
def natListLt : List Nat → List Nat → Bool
  | [], [] => false
  | [], _ :: _ => true
  | _ :: _, [] => false
  | a :: as, b :: bs =>
    if a < b then true
    else if b < a then false
    else natListLt as bs

/-- Lexicographic strict order on `Nat × Nat`. -/
def natPairLt (a b : Nat × Nat) : Bool :=
  if a.1 < b.1 then true
  else if b.1 < a.1 then false
  else decide (a.2 < b.2)

/-- Strict order on `ConfigFormat` by canonical rank. -/
def configFormatLt (a b : ConfigFormat) : Bool :=
  decide (configFormatRank a < configFormatRank b)

/-- Strict linear order axioms for a boolean comparison predicate. -/
structure StrictLinearOrder {α : Type} (lt : α → α → Bool) : Prop where
  irrefl : ∀ x, lt x x = false
  trans : ∀ x y z, lt x y = true → lt y z = true → lt x z = true
  total : ∀ x y, x ≠ y → lt x y = true ∨ lt y x = true

/-- Insert into a key-sorted list under `lt`, preserving equal-key order. -/
def insertByOrder {α κ : Type} (lt : κ → κ → Bool) (key : α → κ) (item : α) :
    List α → List α
  | [] => [item]
  | head :: tail =>
    if lt (key item) (key head) then item :: head :: tail
    else head :: insertByOrder lt key item tail

/-- Deterministic insertion sort by ascending key under `lt`. -/
def sortByOrder {α κ : Type} (lt : κ → κ → Bool) (key : α → κ) (items : List α) :
    List α :=
  items.foldr (fun item acc => insertByOrder lt key item acc) []

/-- Insert into a strictly sorted, duplicate-free list under `lt`. -/
def insertUniqueByOrder {α : Type} (lt : α → α → Bool) (item : α) :
    List α → List α
  | [] => [item]
  | head :: tail =>
    if lt item head then item :: head :: tail
    else if lt head item then head :: insertUniqueByOrder lt item tail
    else head :: tail

/-- Deterministic sort and deduplication under a strict linear order `lt`. -/
def sortUniqueByOrder {α : Type} (lt : α → α → Bool) (items : List α) : List α :=
  items.foldr (fun item acc => insertUniqueByOrder lt item acc) []

/-- Sort and deduplicate a list of `Nat`s. -/
def sortUniqueNat (items : List Nat) : List Nat :=
  sortUniqueByOrder natLt items

/-- Sort and deduplicate a list of `ConfigFormat`s by canonical rank. -/
def sortUniqueFormats (formats : List ConfigFormat) : List ConfigFormat :=
  sortUniqueByOrder configFormatLt formats

/-- Non-decreasing key order under `lt` (`¬ lt y x` for every `y` after `x`). -/
def SortedByOrder {α κ : Type} (lt : κ → κ → Bool) (key : α → κ) : List α → Prop
  | [] => True
  | head :: tail =>
    (∀ item ∈ tail, lt (key item) (key head) = false) ∧ SortedByOrder lt key tail

/-- Strictly increasing order under `lt`. -/
def StrictlySorted {α : Type} (lt : α → α → Bool) : List α → Prop
  | [] => True
  | head :: tail =>
    (∀ item ∈ tail, lt head item = true) ∧ StrictlySorted lt tail

/-- Keys uniquely identify items in the list. -/
def KeysUnique {α κ : Type} (key : α → κ) (items : List α) : Prop :=
  ∀ a ∈ items, ∀ b ∈ items, key a = key b → a = b

/-! ## Strict linear order proofs -/

theorem natLt_strictLinearOrder : StrictLinearOrder natLt where
  irrefl := fun x => by simp [natLt]
  trans := fun x y z hxy hyz => by
    simp only [natLt, decide_eq_true_eq] at hxy hyz ⊢
    omega
  total := fun x y hne => by
    simp only [natLt, decide_eq_true_eq]
    omega

private theorem natListLt_irrefl (xs : List Nat) : natListLt xs xs = false := by
  induction xs with
  | nil => rfl
  | cons x rest ih =>
    simp [natListLt, ih]

private theorem natListLt_trans :
    ∀ xs ys zs : List Nat,
      natListLt xs ys = true → natListLt ys zs = true → natListLt xs zs = true
  | [], [], _, hxy, _ => by simp [natListLt] at hxy
  | [], _ :: _, [], _, hyz => by simp [natListLt] at hyz
  | [], _ :: _, _ :: _, _, _ => rfl
  | _ :: _, [], _, hxy, _ => by simp [natListLt] at hxy
  | _ :: _, _ :: _, [], _, hyz => by simp [natListLt] at hyz
  | a :: as, b :: bs, c :: cs, hxy, hyz => by
    unfold natListLt at hxy hyz ⊢
    by_cases hab : a < b
    · by_cases hbc : b < c
      · have hac : a < c := by omega
        simp [hac]
      · simp only [hbc, ite_false] at hyz
        by_cases hcb : c < b
        · simp [hcb] at hyz
        · have hac : a < c := by omega
          simp [hac]
    · simp only [hab, ite_false] at hxy
      by_cases hba : b < a
      · simp [hba] at hxy
      · simp only [hba, ite_false] at hxy
        have habEq : a = b := by omega
        subst habEq
        by_cases hbc : a < c
        · simp [hbc]
        · simp only [hbc, ite_false] at hyz ⊢
          by_cases hcb : c < a
          · simp [hcb] at hyz
          · simp only [hcb, ite_false] at hyz ⊢
            exact natListLt_trans as bs cs hxy hyz

private theorem natListLt_total :
    ∀ xs ys : List Nat, xs ≠ ys → natListLt xs ys = true ∨ natListLt ys xs = true
  | [], [], hne => absurd rfl hne
  | [], _ :: _, _ => Or.inl rfl
  | _ :: _, [], _ => Or.inr rfl
  | a :: as, b :: bs, hne => by
    by_cases hab : a < b
    · exact Or.inl (by simp [natListLt, hab])
    · by_cases hba : b < a
      · exact Or.inr (by simp [natListLt, hba])
      · have habEq : a = b := by omega
        subst habEq
        have htailNe : as ≠ bs := by
          intro h
          apply hne
          rw [h]
        rcases natListLt_total as bs htailNe with h1 | h2
        · exact Or.inl (by simp [natListLt, h1])
        · exact Or.inr (by simp [natListLt, h2])

theorem natListLt_strictLinearOrder : StrictLinearOrder natListLt where
  irrefl := natListLt_irrefl
  trans := natListLt_trans
  total := natListLt_total

theorem natPairLt_strictLinearOrder : StrictLinearOrder natPairLt where
  irrefl := fun x => by simp [natPairLt]
  trans := fun x y z hxy hyz => by
    rcases x with ⟨x1, x2⟩
    rcases y with ⟨y1, y2⟩
    rcases z with ⟨z1, z2⟩
    unfold natPairLt at hxy hyz ⊢
    dsimp only at hxy hyz ⊢
    split at hxy
    · split at hyz
      · have : x1 < z1 := by omega
        simp [this]
      · split at hyz
        · simp at hyz
        · have : x1 < z1 := by omega
          simp [this]
    · split at hxy
      · simp at hxy
      · simp only [decide_eq_true_eq] at hxy
        split at hyz
        · have : x1 < z1 := by omega
          simp [this]
        · split at hyz
          · simp at hyz
          · simp only [decide_eq_true_eq] at hyz
            have hx1 : ¬ x1 < z1 := by omega
            have hz1 : ¬ z1 < x1 := by omega
            have hx2 : x2 < z2 := by omega
            simp [hx1, hz1, hx2]
  total := fun x y hne => by
    rcases x with ⟨x1, x2⟩
    rcases y with ⟨y1, y2⟩
    unfold natPairLt
    dsimp only
    by_cases h1 : x1 < y1
    · exact Or.inl (by simp [h1])
    · by_cases h2 : y1 < x1
      · exact Or.inr (by simp [h2])
      · have heq1 : x1 = y1 := by omega
        subst heq1
        have hne2 : x2 ≠ y2 := by
          intro h
          apply hne
          rw [h]
        by_cases h3 : x2 < y2
        · exact Or.inl (by simp [h3])
        · have h4 : y2 < x2 := by omega
          exact Or.inr (by simp [h4])

theorem configFormatRank_injective (a b : ConfigFormat)
    (h : configFormatRank a = configFormatRank b) : a = b := by
  cases a <;> cases b <;> simp [configFormatRank] at h ⊢

theorem outputChannelRank_injective (a b : OutputChannel)
    (h : outputChannelRank a = outputChannelRank b) : a = b := by
  cases a <;> cases b <;> simp [outputChannelRank] at h ⊢

theorem configFormatLt_strictLinearOrder : StrictLinearOrder configFormatLt where
  irrefl := fun x => by simp [configFormatLt]
  trans := fun x y z hxy hyz => by
    simp only [configFormatLt, decide_eq_true_eq] at hxy hyz ⊢
    omega
  total := fun x y hne => by
    simp only [configFormatLt, decide_eq_true_eq]
    have hr : configFormatRank x ≠ configFormatRank y := by
      intro heq
      exact hne (configFormatRank_injective x y heq)
    omega

/-! ## Generic sorting lemmas -/

theorem strictLinearOrder_asymm {α : Type} {lt : α → α → Bool}
    (hord : StrictLinearOrder lt) {x y : α} (hxy : lt x y = true) :
    lt y x = false := by
  cases hyx : lt y x with
  | false => rfl
  | true =>
    have hxx := hord.trans x y x hxy hyx
    rw [hord.irrefl x] at hxx
    cases hxx

theorem strictLinearOrder_eq_of_not_lt {α : Type} {lt : α → α → Bool}
    (hord : StrictLinearOrder lt) {x y : α}
    (h1 : lt x y = false) (h2 : lt y x = false) : x = y := by
  by_cases h : x = y
  · exact h
  · rcases hord.total x y h with hlt | hgt
    · rw [hlt] at h1; cases h1
    · rw [hgt] at h2; cases h2

private theorem mem_insertByOrder {α κ : Type} (lt : κ → κ → Bool) (key : α → κ)
    (item x : α) (items : List α) :
    x ∈ insertByOrder lt key item items ↔ x = item ∨ x ∈ items := by
  induction items with
  | nil => simp [insertByOrder]
  | cons head tail ih =>
    unfold insertByOrder
    by_cases h : lt (key item) (key head) = true
    · simp [h]
    · have hf : lt (key item) (key head) = false := by
        cases hlt : lt (key item) (key head) <;> simp_all
      simp [hf, ih, or_left_comm]

private theorem insertByOrder_sorted {α κ : Type} {lt : κ → κ → Bool}
    (hord : StrictLinearOrder lt) (key : α → κ) (item : α) :
    ∀ items : List α, SortedByOrder lt key items →
      SortedByOrder lt key (insertByOrder lt key item items) := by
  intro items
  induction items with
  | nil =>
    intro _
    simp [insertByOrder, SortedByOrder]
  | cons head tail ih =>
    intro hsorted
    rcases hsorted with ⟨hhead, htailSorted⟩
    unfold insertByOrder
    cases h : lt (key item) (key head) with
    | true =>
      simp only [ite_true]
      unfold SortedByOrder
      constructor
      · intro y hy
        rcases List.mem_cons.mp hy with hyEq | hyTail
        · subst hyEq
          exact strictLinearOrder_asymm hord h
        · cases hlt : lt (key y) (key item) with
          | false => rfl
          | true =>
            have hyHead := hord.trans (key y) (key item) (key head) hlt h
            rw [hhead y hyTail] at hyHead
            cases hyHead
      · exact ⟨hhead, htailSorted⟩
    | false =>
      simp only [Bool.false_eq_true, ite_false]
      unfold SortedByOrder
      constructor
      · intro y hy
        rcases (mem_insertByOrder lt key item y tail).mp hy with hyEq | hyTail
        · rw [hyEq]
          exact h
        · exact hhead y hyTail
      · exact ih htailSorted

theorem sortByOrder_sorted {α κ : Type} {lt : κ → κ → Bool}
    (hord : StrictLinearOrder lt) (key : α → κ) (items : List α) :
    SortedByOrder lt key (sortByOrder lt key items) := by
  induction items with
  | nil => simp [sortByOrder, SortedByOrder]
  | cons item rest ih =>
    simp only [sortByOrder, List.foldr_cons]
    exact insertByOrder_sorted hord key item (sortByOrder lt key rest) ih

private theorem perm_insertByOrder {α κ : Type} (lt : κ → κ → Bool) (key : α → κ)
    (item : α) :
    ∀ items : List α, List.Perm (item :: items) (insertByOrder lt key item items) := by
  intro items
  induction items with
  | nil => simp [insertByOrder]
  | cons head tail ih =>
    unfold insertByOrder
    cases h : lt (key item) (key head) with
    | true => simp
    | false =>
      simp only [Bool.false_eq_true, ite_false]
      exact List.Perm.trans (List.Perm.swap head item tail) (List.Perm.cons head ih)

theorem perm_sortByOrder {α κ : Type} (lt : κ → κ → Bool) (key : α → κ)
    (items : List α) :
    List.Perm items (sortByOrder lt key items) := by
  induction items with
  | nil => exact List.Perm.nil
  | cons item rest ih =>
    simp only [sortByOrder, List.foldr_cons]
    exact List.Perm.trans (List.Perm.cons item ih)
      (perm_insertByOrder lt key item (sortByOrder lt key rest))

private theorem keysUnique_of_perm {α κ : Type} (key : α → κ)
    {xs ys : List α} (hperm : List.Perm xs ys)
    (hunique : KeysUnique key xs) : KeysUnique key ys := by
  intro a ha b hb hk
  exact hunique a ((hperm.mem_iff).mpr ha) b ((hperm.mem_iff).mpr hb) hk

private theorem sortedByOrder_perm_eq {α κ : Type} {lt : κ → κ → Bool}
    (hord : StrictLinearOrder lt) (key : α → κ) :
    ∀ (xs ys : List α), SortedByOrder lt key xs → SortedByOrder lt key ys →
      KeysUnique key xs → List.Perm xs ys → xs = ys := by
  intro xs
  induction xs with
  | nil =>
    intro ys _ _ _ hperm
    have hlen := hperm.length_eq
    cases ys with
    | nil => rfl
    | cons _ _ => simp at hlen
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
            · have h1 : lt (key x) (key y) = false := hyHead x hxTail
              have h2 : lt (key y) (key x) = false := hxHead y hyTail
              have hkey : key x = key y :=
                strictLinearOrder_eq_of_not_lt hord h1 h2
              exact absurd
                (hunique x List.mem_cons_self y
                  (List.mem_cons_of_mem x hyTail) hkey) heq
      cases hxy
      have htailPerm : List.Perm xs ys := List.Perm.cons_inv hperm
      have huniqueTail : KeysUnique key xs := by
        intro a ha b hb hk
        exact hunique a (List.mem_cons_of_mem x ha) b
          (List.mem_cons_of_mem x hb) hk
      rw [ih ys hxsTail hysTail huniqueTail htailPerm]

theorem sortByOrder_eq_of_perm {α κ : Type} {lt : κ → κ → Bool}
    (hord : StrictLinearOrder lt) (key : α → κ)
    {xs ys : List α} (hperm : List.Perm xs ys)
    (hunique : KeysUnique key xs) :
    sortByOrder lt key xs = sortByOrder lt key ys := by
  apply sortedByOrder_perm_eq hord key (sortByOrder lt key xs) (sortByOrder lt key ys)
  · exact sortByOrder_sorted hord key xs
  · exact sortByOrder_sorted hord key ys
  · exact keysUnique_of_perm key (perm_sortByOrder lt key xs) hunique
  · exact List.Perm.trans (perm_sortByOrder lt key xs).symm
      (List.Perm.trans hperm (perm_sortByOrder lt key ys))

private theorem mem_insertUniqueByOrder {α : Type} {lt : α → α → Bool}
    (hord : StrictLinearOrder lt) (item x : α) (items : List α) :
    x ∈ insertUniqueByOrder lt item items ↔ x = item ∨ x ∈ items := by
  induction items with
  | nil => simp [insertUniqueByOrder]
  | cons head tail ih =>
    unfold insertUniqueByOrder
    cases h1 : lt item head with
    | true => simp
    | false =>
      simp only [Bool.false_eq_true, ite_false]
      cases h2 : lt head item with
      | true =>
        simp [ih, or_left_comm]
      | false =>
        have heq : item = head := strictLinearOrder_eq_of_not_lt hord h1 h2
        subst heq
        simp

private theorem insertUniqueByOrder_strictlySorted {α : Type} {lt : α → α → Bool}
    (hord : StrictLinearOrder lt) (item : α) :
    ∀ items : List α, StrictlySorted lt items →
      StrictlySorted lt (insertUniqueByOrder lt item items) := by
  intro items
  induction items with
  | nil =>
    intro _
    simp [insertUniqueByOrder, StrictlySorted]
  | cons head tail ih =>
    intro hsorted
    rcases hsorted with ⟨hhead, htail⟩
    unfold insertUniqueByOrder
    cases h1 : lt item head with
    | true =>
      simp only [ite_true]
      unfold StrictlySorted
      constructor
      · intro y hy
        rcases List.mem_cons.mp hy with hyEq | hyTail
        · subst hyEq; exact h1
        · exact hord.trans item head y h1 (hhead y hyTail)
      · exact ⟨hhead, htail⟩
    | false =>
      simp only [Bool.false_eq_true, ite_false]
      cases h2 : lt head item with
      | true =>
        simp only [ite_true]
        unfold StrictlySorted
        constructor
        · intro y hy
          rcases (mem_insertUniqueByOrder hord item y tail).mp hy with hyEq | hyTail
          · rw [hyEq]; exact h2
          · exact hhead y hyTail
        · exact ih htail
      | false =>
        simp only [Bool.false_eq_true, ite_false]
        exact ⟨hhead, htail⟩

theorem sortUniqueByOrder_strictlySorted {α : Type} {lt : α → α → Bool}
    (hord : StrictLinearOrder lt) (items : List α) :
    StrictlySorted lt (sortUniqueByOrder lt items) := by
  induction items with
  | nil => simp [sortUniqueByOrder, StrictlySorted]
  | cons item rest ih =>
    simp only [sortUniqueByOrder, List.foldr_cons]
    exact insertUniqueByOrder_strictlySorted hord item (sortUniqueByOrder lt rest) ih

theorem mem_sortUniqueByOrder_iff {α : Type} {lt : α → α → Bool}
    (hord : StrictLinearOrder lt) (x : α) (items : List α) :
    x ∈ sortUniqueByOrder lt items ↔ x ∈ items := by
  induction items with
  | nil => simp [sortUniqueByOrder]
  | cons item rest ih =>
    have hstep :
        sortUniqueByOrder lt (item :: rest) =
          insertUniqueByOrder lt item (sortUniqueByOrder lt rest) := rfl
    rw [hstep, mem_insertUniqueByOrder hord, ih, List.mem_cons]

private theorem strictlySorted_eq_of_mem_iff {α : Type} {lt : α → α → Bool}
    (hord : StrictLinearOrder lt) :
    ∀ (xs ys : List α), StrictlySorted lt xs → StrictlySorted lt ys →
      (∀ x, x ∈ xs ↔ x ∈ ys) → xs = ys := by
  intro xs
  induction xs with
  | nil =>
    intro ys _ _ hmem
    cases ys with
    | nil => rfl
    | cons y _ =>
      have hy : y ∈ ([] : List α) := (hmem y).mpr List.mem_cons_self
      cases hy
  | cons x xs ih =>
    intro ys hxs hys hmem
    cases ys with
    | nil =>
      have hx : x ∈ ([] : List α) := (hmem x).mp List.mem_cons_self
      cases hx
    | cons y ys =>
      rcases hxs with ⟨hxHead, hxsTail⟩
      rcases hys with ⟨hyHead, hysTail⟩
      have hxIn : x ∈ y :: ys := (hmem x).mp List.mem_cons_self
      have hyIn : y ∈ x :: xs := (hmem y).mpr List.mem_cons_self
      have hxy : x = y := by
        rcases List.mem_cons.mp hxIn with hxEq | hxTail
        · exact hxEq
        · rcases List.mem_cons.mp hyIn with hyEq | hyTail
          · exact hyEq.symm
          · have h1 := hyHead x hxTail
            have h2 := hxHead y hyTail
            have hxx := hord.trans x y x h2 h1
            rw [hord.irrefl x] at hxx
            cases hxx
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
            rw [hord.irrefl z] at hlt
            cases hlt
          rcases hz.mp (Or.inr hzx) with heq | hzy
          · exact absurd heq hne
          · exact hzy
        · intro hzy
          have hne : z ≠ x := by
            intro heq
            subst heq
            have hlt := hyHead z hzy
            rw [hord.irrefl z] at hlt
            cases hlt
          rcases hz.mpr (Or.inr hzy) with heq | hzx
          · exact absurd heq hne
          · exact hzx
      rw [ih ys hxsTail hysTail htailMem]

theorem sortUniqueByOrder_eq_of_mem_iff {α : Type} {lt : α → α → Bool}
    (hord : StrictLinearOrder lt) {xs ys : List α}
    (hmem : ∀ x, x ∈ xs ↔ x ∈ ys) :
    sortUniqueByOrder lt xs = sortUniqueByOrder lt ys := by
  apply strictlySorted_eq_of_mem_iff hord
  · exact sortUniqueByOrder_strictlySorted hord xs
  · exact sortUniqueByOrder_strictlySorted hord ys
  · intro x
    rw [mem_sortUniqueByOrder_iff hord, mem_sortUniqueByOrder_iff hord]
    exact hmem x

theorem sortUniqueByOrder_eq_of_perm {α : Type} {lt : α → α → Bool}
    (hord : StrictLinearOrder lt) {xs ys : List α}
    (hperm : List.Perm xs ys) :
    sortUniqueByOrder lt xs = sortUniqueByOrder lt ys :=
  sortUniqueByOrder_eq_of_mem_iff hord (fun _ => hperm.mem_iff)

/-! ## Public theorems: precedence and conflicts -/

/-- Precedence ranks are strictly ordered: `flag < env < config < defaultVal`. -/
theorem precedenceRank_strict :
    precedenceRank .flag < precedenceRank .env ∧
    precedenceRank .env < precedenceRank .config ∧
    precedenceRank .config < precedenceRank .defaultVal := by
  simp [precedenceRank]

/-- Precedence rank uniquely identifies a `ValueSource`. -/
theorem precedenceRank_injective (a b : ValueSource)
    (h : precedenceRank a = precedenceRank b) : a = b := by
  cases a <;> cases b <;> simp [precedenceRank] at h ⊢

/-- A flag value always wins over environment, config, and default values. -/
theorem flag_wins (v : Nat) (envVal configVal defaultVal : Option Nat) :
    resolveEffectiveValue (some v) envVal configVal defaultVal = some (.flag, v) := by
  rfl

/-- Without a flag value, an environment variable wins over config and default. -/
theorem env_beats_config (v : Nat) (configVal defaultVal : Option Nat) :
    resolveEffectiveValue none (some v) configVal defaultVal = some (.env, v) := by
  rfl

/-- Without flag or env values, a config value wins over default. -/
theorem config_beats_default (v : Nat) (defaultVal : Option Nat) :
    resolveEffectiveValue none none (some v) defaultVal = some (.config, v) := by
  rfl

/-- When only a default is present, the default value is selected. -/
theorem default_fallback (v : Nat) :
    resolveEffectiveValue none none none (some v) = some (.defaultVal, v) := by
  rfl

/-- When all four value sources are absent, resolution returns `none`. -/
theorem none_when_all_absent :
    resolveEffectiveValue none none none none = none := by
  rfl

/-- Resolution returns `none` if and only if every source is absent. -/
theorem resolveEffectiveValue_none_iff
    (flagVal envVal configVal defaultVal : Option Nat) :
    resolveEffectiveValue flagVal envVal configVal defaultVal = none ↔
      flagVal = none ∧ envVal = none ∧ configVal = none ∧ defaultVal = none := by
  cases flagVal <;> cases envVal <;> cases configVal <;> cases defaultVal <;>
    simp [resolveEffectiveValue]

/-- Conflict detection between two flag ids is symmetric. -/
theorem hasConflict_symm (flags : List FlagSpec) (a b : Nat) :
    hasConflict flags a b = hasConflict flags b a := by
  unfold hasConflict
  exact Bool.or_comm _ _

/-- Any flag declaring a conflict with `b` triggers `hasConflict flags flag.id b`. -/
theorem hasConflict_of_mem (flags : List FlagSpec) (flag : FlagSpec) (b : Nat)
    (hflag : flag ∈ flags) (hb : b ∈ flag.conflicts) :
    hasConflict flags flag.id b = true := by
  unfold hasConflict declaresConflict
  simp only [Bool.or_eq_true, List.any_eq_true, Bool.and_eq_true, decide_eq_true_eq]
  exact Or.inl ⟨flag, hflag, rfl, by simpa using hb⟩

/-- If an active flag list contains a conflicting pair, `activeFlagsConflict`
reports `true`. -/
theorem activeFlagsConflict_of_pair (flags : List FlagSpec) (active : List Nat)
    (a b : Nat) (ha : a ∈ active) (hb : b ∈ active)
    (hconf : hasConflict flags a b = true) :
    activeFlagsConflict flags active = true := by
  unfold activeFlagsConflict
  simp only [List.any_eq_true]
  exact ⟨a, ha, b, hb, hconf⟩

/-- Canonical `Nat` list sorting/deduplication is permutation invariant. -/
theorem sortUniqueNat_perm_invariant {xs ys : List Nat} (hperm : List.Perm xs ys) :
    sortUniqueNat xs = sortUniqueNat ys :=
  sortUniqueByOrder_eq_of_perm natLt_strictLinearOrder hperm

/-- Canonical `ConfigFormat` list sorting/deduplication is permutation invariant. -/
theorem sortUniqueFormats_perm_invariant {xs ys : List ConfigFormat}
    (hperm : List.Perm xs ys) :
    sortUniqueFormats xs = sortUniqueFormats ys :=
  sortUniqueByOrder_eq_of_perm configFormatLt_strictLinearOrder hperm

end Nasca.CliContract
