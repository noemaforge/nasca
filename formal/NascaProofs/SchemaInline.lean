/-!
# SchemaInline: a port may write out a schema that the original refers to

Models `src/core/schema_inline.rs` (issue #190). A port in a language without
an adapter cannot declare shared schemas, so its contract writes them out where
the original has a `$ref`. Before the port gate looks for differences, it aligns
the two contracts:

* where one side has a reference and the other an inline schema, the reference
  is replaced by the schema that it names;
* where both sides have a reference, both stay, so a renamed schema is reported
  as before;
* a schema that only one side declares is dropped if some reference to it was
  replaced and no label mentions it, and stays, to be reported, otherwise.

The gate then compares the aligned contracts field by field. If the alignment
gives up, it compares the contracts as they were written.

A schema is a reference or a node: a label with subschemas under keys. A
reference to a declaration that is itself a reference is not replaced. `fuel`
bounds the nesting.

## What Rust owes the model

* Only a schema that is nothing but `#/components/schemas/<name>`, with the name
  unescaped, is a `ref`. A reference with keywords beside it, to another file or
  to another place is a node, and its text is in the label. Equal names have
  equal ids.
* The label holds everything of the fingerprint's schema that is not a
  subschema, the digest of a truncated schema included. Different contents have
  different labels.
* Keys differ by slot: a property called `items` is not the keyword `items`, and
  the first `oneOf` is not the first `anyOf`. Places of the operations are named
  by operation and position.
* `mentions` holds every declared name that a label of either contract mentions,
  wherever that label stands, and every one that the rest of the contract
  mentions: the fingerprint leaves out callbacks, webhooks and the `content` of a
  parameter, and what they refer to must stay, directly or through any other part
  of the contract. The same holds for a keyword that it drops because its value
  has the wrong type. Of a brief, only its operations count.
* A `discriminator` gives schema names a meaning on the wire, in the schema that
  has it and in those that extend it. If either contract has one, Rust does not
  align them.
* The fingerprint keeps only a digest of what lies beyond its depth limit, so
  the names in there are unknown. If either contract has such a schema, or a
  reference whose name cannot be read, Rust does not align them. Such a
  reference has percent encoding, or goes by `$id`, `$anchor` or another file.
* Rust may give up in more cases, such as after a fixed number of schemas. The
  contracts are then compared as they were written.
* Both contracts are reduced to the operations of a brief before the alignment.
  Every schema that a remaining one refers to, in any subschema or label,
  remains too, on both sides if either reaches it. Otherwise the alignment would
  take a name that only one side declares for one that neither does.

Outside the model: how a difference is worded and where it points.
-/

namespace Nasca.SchemaInline

/-- A schema as written. -/
inductive Schema where
  | ref (name : Nat)
  | node (label : Nat) (fields : List (Nat × Schema))
  deriving Repr

/-- Schemas under keys: the fields of a schema, the declared schemas by name, or
the places where operations use a schema. -/
abbrev Fields := List (Nat × Schema)

def find (fields : Fields) (key : Nat) : Option Schema :=
  match fields with
  | [] => none
  | (key', schema) :: rest => if key' = key then some schema else find rest key

/-- What stands at a place once a reference is followed. -/
inductive Head where
  | node (label : Nat) (fields : Fields)
  /-- A reference to a declaration that is a reference to this name. -/
  | link (name : Nat)
  /-- A reference to nothing. -/
  | dangling

def head (declared : Fields) : Schema → Head
  | .node label fields => .node label fields
  | .ref name =>
    match find declared name with
    | some (.node label fields) => .node label fields
    | some (.ref next) => .link next
    | none => .dangling

/-- Aligns the values of two field lists by position. -/
def alignPairs (step : Schema → Schema → Option (Schema × Schema)) :
    Fields → Fields → Option (Fields × Fields)
  | (key, value) :: rest, (key', value') :: rest' =>
    match step value value', alignPairs step rest rest' with
    | some (new, new'), some (more, more') => some ((key, new) :: more, (key', new') :: more')
    | _, _ => none
  | left, right => some (left, right)

/-- Replaces every value. The keys stay. -/
def replaceEach (step : Nat → Schema → Option Schema) : Fields → Option Fields
  | [] => some []
  | (key, value) :: rest =>
    match step key value, replaceEach step rest with
    | some new, some more => some ((key, new) :: more)
    | _, _ => none

/-- Aligns two field lists: by position when the keys are the same, otherwise
the values whose key the other list has too. -/
def alignFields (step : Schema → Schema → Option (Schema × Schema)) (left right : Fields) :
    Option (Fields × Fields) :=
  if left.map (·.1) = right.map (·.1) then alignPairs step left right
  else
    match
      replaceEach (fun key value =>
        match find right key with
        | some other => (step value other).map (·.1)
        | none => some value) left,
      replaceEach (fun key value =>
        match find left key with
        | some other => (step other value).map (·.2)
        | none => some value) right with
    | some new, some new' => some (new, new')
    | _, _ => none

/-- Aligns two places. Gives up when the fuel runs out, and on one name that
only one side declares. -/
def align (from_ to_ : Fields) : (fuel : Nat) → Schema → Schema → Option (Schema × Schema)
  | _, .ref a, .ref b =>
    if a = b ∧ (find from_ a).isSome ≠ (find to_ b).isSome then none else some (.ref a, .ref b)
  | 0, _, _ => none
  | fuel + 1, a, b =>
    match head from_ a, head to_ b with
    | .node label fields, .node label' fields' =>
      match alignFields (align from_ to_ fuel) fields fields' with
      | some (new, new') => some (.node label new, .node label' new')
      | none => none
    | _, _ => some (a, b)

/-- Aligns two declarations of one name. A declaration that is a reference stays
one. -/
def alignBodies (from_ to_ : Fields) (fuel : Nat) : Schema → Schema → Option (Schema × Schema)
  | .ref a, .node label fields => some (.ref a, .node label fields)
  | .node label fields, .ref b => some (.node label fields, .ref b)
  | a, b => align from_ to_ fuel a b

/-- The values that two field lists have under one key: by position when the
keys are the same. -/
def paired (left right : Fields) : List (Schema × Schema) :=
  if left.map (·.1) = right.map (·.1) then (left.map (·.2)).zip (right.map (·.2))
  else left.filterMap fun field => (find right field.1).map fun other => (field.2, other)

/-- The references that aligning two places replaces: `false` marks a name of
the original and `true` one of the port. -/
def replaced (from_ to_ : Fields) : (fuel : Nat) → Schema → Schema → List (Bool × Nat)
  | _, .ref _, .ref _ => []
  | 0, _, _ => []
  | fuel + 1, a, b =>
    match head from_ a, head to_ b with
    | .node _ fields, .node _ fields' =>
      (match a, b with
        | .ref name, _ => [(false, name)]
        | _, .ref name => [(true, name)]
        | _, _ => []) ++
      (paired fields fields').flatMap fun pair => replaced from_ to_ fuel pair.1 pair.2
    | _, _ => []

/-- A contract: its declared schemas by name, and the schemas that its
operations use, by place. -/
structure Contract where
  declared : Fields
  uses : Fields

/-- The declarations of the names that both sides declare. -/
def shared (a b : Contract) : List (Schema × Schema) :=
  a.declared.filterMap fun entry => (find b.declared entry.1).map fun other => (entry.2, other)

/-- Every reference that aligning the contracts replaces. -/
def allReplaced (fuel : Nat) (a b : Contract) : List (Bool × Nat) :=
  (paired a.uses b.uses ++ (shared a b).filter fun pair =>
      match pair with
      | (.node _ _, .node _ _) => true
      | _ => false).flatMap
    fun pair => replaced a.declared b.declared fuel pair.1 pair.2

/-- The declarations that stay: those of both sides, those that a label mentions,
and those that no replaced reference accounts for. -/
def staying (side : Bool) (mentions : List Nat) (names : List (Bool × Nat)) (own other : Fields) :
    Fields :=
  own.filter fun entry =>
    (find other entry.1).isSome || mentions.contains entry.1 || !names.contains (side, entry.1)

/-- Aligns two contracts. -/
def alignContracts (fuel : Nat) (mentions : List Nat) (a b : Contract) : Option (Contract × Contract) :=
  let names := allReplaced fuel a b
  match
    alignFields (align a.declared b.declared fuel) a.uses b.uses,
    replaceEach (fun name body =>
      match find b.declared name with
      | some other => (alignBodies a.declared b.declared fuel body other).map (·.1)
      | none => some body) (staying false mentions names a.declared b.declared),
    replaceEach (fun name body =>
      match find a.declared name with
      | some other => (alignBodies a.declared b.declared fuel other body).map (·.2)
      | none => some body) (staying true mentions names b.declared a.declared) with
  | some (uses, uses'), some declared, some declared' =>
    some (⟨declared, uses⟩, ⟨declared', uses'⟩)
  | _, _, _ => none

/-- The contracts that the gate compares. -/
def compared (fuel : Nat) (mentions : List Nat) (a b : Contract) : Contract × Contract :=
  (alignContracts fuel mentions a b).getD (a, b)

/-- The schemas give the gate nothing to report. -/
def Passes (fuel : Nat) (mentions : List Nat) (a b : Contract) : Prop :=
  (compared fuel mentions a b).1 = (compared fuel mentions a b).2

/-! ## A pass means the same shape -/

/-- What a schema says down to some depth, with every reference followed. -/
inductive Tree where
  | cut
  | node (label : Nat) (fields : List (Nat × Tree))
  | link (name : Nat)
  | dangling

def unfold (declared : Fields) : (depth : Nat) → Schema → Tree
  | 0, _ => .cut
  | depth + 1, schema =>
    match head declared schema with
    | .node label fields =>
      .node label (fields.map fun field => (field.1, unfold declared depth field.2))
    | .link name => .link name
    | .dangling => .dangling

theorem alignPairs_map {α : Type} {step : Schema → Schema → Option (Schema × Schema)}
    {f g : Schema → α} (h : ∀ a b s, step a b = some (s, s) → f a = g b) :
    ∀ {left right new : Fields}, left.map (·.1) = right.map (·.1) →
      alignPairs step left right = some (new, new) →
        left.map (fun field => (field.1, f field.2)) =
          right.map (fun field => (field.1, g field.2)) := by
  intro left
  induction left with
  | nil =>
    intro right new hkeys _
    cases right with
    | nil => rfl
    | cons => simp at hkeys
  | cons first rest ih =>
    intro right new hkeys ha
    cases right with
    | nil => simp at hkeys
    | cons first' rest' =>
      simp only [List.map_cons, List.cons.injEq] at hkeys
      simp only [alignPairs] at ha
      split at ha
      · rename_i value value' more more' hstep hmore
        simp only [Option.some.injEq, Prod.mk.injEq] at ha
        obtain ⟨hnew, hnew'⟩ := ha
        rw [← hnew'] at hnew
        simp only [List.cons.injEq, Prod.mk.injEq] at hnew
        obtain ⟨⟨_, hv⟩, hm⟩ := hnew
        subst hv hm
        simp [hkeys.1, h _ _ _ hstep, ih hkeys.2 hmore]
      · cases ha

theorem replaceEach_keys {step : Nat → Schema → Option Schema} : ∀ {fields new : Fields},
    replaceEach step fields = some new → new.map (·.1) = fields.map (·.1) := by
  intro fields
  induction fields with
  | nil => intro new h; simp only [replaceEach, Option.some.injEq] at h; simp [← h]
  | cons first rest ih =>
    intro new h
    simp only [replaceEach] at h
    split at h
    · rename_i hmore
      cases h
      simp [ih hmore]
    · cases h

/-- Field lists that are equal once aligned say the same. -/
theorem alignFields_map {α : Type} {step : Schema → Schema → Option (Schema × Schema)}
    {f g : Schema → α} (h : ∀ a b s, step a b = some (s, s) → f a = g b)
    {left right new : Fields} (ha : alignFields step left right = some (new, new)) :
    left.map (fun field => (field.1, f field.2)) =
      right.map (fun field => (field.1, g field.2)) := by
  unfold alignFields at ha
  split at ha
  · rename_i hkeys
    exact alignPairs_map h hkeys ha
  · rename_i hkeys
    split at ha
    · rename_i hleft hright
      simp only [Option.some.injEq, Prod.mk.injEq] at ha
      obtain ⟨rfl, hsame⟩ := ha
      subst hsame
      exact absurd ((replaceEach_keys hleft).symm.trans (replaceEach_keys hright)) hkeys
    · cases ha

/-- The declarations that both sides have are equal once aligned. -/
def SharedAligned (from_ to_ : Fields) (fuel : Nat) : Prop :=
  ∀ name body body', find from_ name = some body → find to_ name = some body' →
    ∃ s, alignBodies from_ to_ fuel body body' = some (s, s)

/-- Places that are equal once aligned say the same at every depth. -/
theorem aligned_same_shape {from_ to_ : Fields} {bound : Nat}
    (hshared : SharedAligned from_ to_ bound) (depth : Nat) :
    ∀ {fuel : Nat} {a b s : Schema}, align from_ to_ fuel a b = some (s, s) →
      unfold from_ depth a = unfold to_ depth b := by
  induction depth with
  | zero => intros; rfl
  | succ depth ih =>
    have nodes : ∀ {fuel : Nat} {a b s : Schema}, (∀ x y, ¬(a = .ref x ∧ b = .ref y)) →
        align from_ to_ fuel a b = some (s, s) →
        unfold from_ (depth + 1) a = unfold to_ (depth + 1) b := by
      intro fuel a b s hrefs h
      unfold align at h
      split at h
      · rename_i x y
        exact absurd ⟨rfl, rfl⟩ (hrefs x y)
      · cases h
      · split at h
        · rename_i label fields label' fields' ha hb
          split at h
          · rename_i new new' hfields
            simp only [Option.some.injEq, Prod.mk.injEq] at h
            obtain ⟨h, h'⟩ := h
            rw [← h'] at h
            simp only [Schema.node.injEq] at h
            obtain ⟨hl, hf⟩ := h
            subst hl hf
            simp only [unfold, ha, hb]
            rw [alignFields_map (fun _ _ _ hab => ih hab) hfields]
          · cases h
        · simp only [Option.some.injEq, Prod.mk.injEq] at h
          obtain ⟨rfl, rfl⟩ := h
          rename_i hnot
          cases b with
          | ref x => exact absurd ⟨rfl, rfl⟩ (hrefs x x)
          | node label fields => exact (hnot label fields label fields rfl rfl).elim
    intro fuel a b s h
    cases a with
    | node label fields => exact nodes (by simp) h
    | ref x =>
      cases b with
      | node label fields => exact nodes (by simp) h
      | ref y =>
        have hxy : x = y ∧ (find from_ x).isSome = (find to_ y).isSome := by
          unfold align at h
          split at h
          · cases h
          · rename_i hnone
            simp only [Option.some.injEq, Prod.mk.injEq] at h
            obtain ⟨rfl, h⟩ := h
            cases h
            exact ⟨rfl, by simpa using hnone⟩
        obtain ⟨rfl, hsome⟩ := hxy
        cases hx : find from_ x with
        | none =>
          cases hy : find to_ x with
          | none => simp [unfold, head, hx, hy]
          | some => simp [hx, hy] at hsome
        | some body =>
          cases hy : find to_ x with
          | none => simp [hx, hy] at hsome
          | some body' =>
            obtain ⟨s', hbody⟩ := hshared x body body' hx hy
            cases body with
            | ref p =>
              cases body' with
              | ref q =>
                have : p = q := by
                  simp only [alignBodies, align] at hbody
                  split at hbody
                  · cases hbody
                  · simp only [Option.some.injEq, Prod.mk.injEq] at hbody
                    obtain ⟨rfl, h'⟩ := hbody
                    cases h'
                    rfl
                simp [unfold, head, hx, hy, this]
              | node l f =>
                simp only [alignBodies, Option.some.injEq, Prod.mk.injEq] at hbody
                obtain ⟨rfl, h'⟩ := hbody
                cases h'
            | node label fields =>
              cases body' with
              | ref q =>
                simp only [alignBodies, Option.some.injEq, Prod.mk.injEq] at hbody
                obtain ⟨rfl, h'⟩ := hbody
                cases h'
              | node label' fields' =>
                have hnodes := nodes (a := .node label fields) (b := .node label' fields')
                  (by simp) (by simpa [alignBodies] using hbody)
                simpa [unfold, head, hx, hy] using hnodes

theorem find_replaceEach {step : Nat → Schema → Option Schema} {key : Nat} {value : Schema} :
    ∀ {fields new : Fields}, replaceEach step fields = some new → find fields key = some value →
      ∃ value', step key value = some value' ∧ find new key = some value' := by
  intro fields
  induction fields with
  | nil => intro new _ hf; simp [find] at hf
  | cons first rest ih =>
    intro new h hf
    simp only [replaceEach] at h
    split at h
    · rename_i value' more hstep hmore
      cases h
      simp only [find] at hf ⊢
      split at hf
      · rename_i hkey
        cases hf
        exact ⟨value', by rw [← hkey]; exact hstep, by simp [hkey]⟩
      · rename_i hkey
        obtain ⟨found, hs, hfound⟩ := ih hmore hf
        exact ⟨found, hs, by simp [hkey, hfound]⟩
    · cases h

theorem find_filter {keep : Nat × Schema → Bool} {key : Nat} (h : ∀ value, keep (key, value) = true) :
    ∀ fields : Fields, find (fields.filter keep) key = find fields key := by
  intro fields
  induction fields with
  | nil => rfl
  | cons first rest ih =>
    obtain ⟨key', value⟩ := first
    by_cases hkey : key' = key
    · subst hkey
      simp [h value, find]
    · by_cases hkeep : keep (key', value) = true
      · simp [hkeep, find, hkey, ih]
      · simp [hkeep, find, hkey, ih]

theorem find_key {fields : Fields} {key : Nat} {value : Schema} :
    find fields key = some value → key ∈ fields.map (·.1) := by
  induction fields with
  | nil => intro h; simp [find] at h
  | cons first rest ih =>
    intro h
    simp only [find] at h
    split at h
    · rename_i hkey; simp [hkey]
    · simp only [List.map_cons, List.mem_cons]; exact .inr (ih h)

theorem find_of_key {fields : Fields} {key : Nat} :
    key ∈ fields.map (·.1) → find fields key ≠ none := by
  induction fields with
  | nil => intro h; simp at h
  | cons first rest ih =>
    intro h
    simp only [find]
    split
    · simp
    · rename_i hkey
      simp only [List.map_cons, List.mem_cons] at h
      exact ih (h.resolve_left (fun heq => hkey heq.symm))

theorem alignContracts_shared {fuel : Nat} {mentions : List Nat} {a b c : Contract}
    (h : alignContracts fuel mentions a b = some (c, c)) : SharedAligned a.declared b.declared fuel := by
  intro name body body' ha hb
  unfold alignContracts at h
  dsimp only at h
  split at h
  · rename_i uses uses' declared declared' _ hleft hright
    simp only [Option.some.injEq, Prod.mk.injEq] at h
    obtain ⟨h, h'⟩ := h
    rw [← h'] at h
    simp only [Contract.mk.injEq] at h
    obtain ⟨hdeclared, _⟩ := h
    subst hdeclared
    obtain ⟨left, hstep, hfound⟩ := find_replaceEach (key := name) (value := body) hleft
      (by rw [staying, find_filter (by simp [hb])]; exact ha)
    obtain ⟨right, hstep', hfound'⟩ := find_replaceEach (key := name) (value := body') hright
      (by rw [staying, find_filter (by simp [ha])]; exact hb)
    simp only [hb, Option.map_eq_some_iff] at hstep
    simp only [ha, Option.map_eq_some_iff] at hstep'
    obtain ⟨pair, hpair, hl⟩ := hstep
    obtain ⟨pair', hpair', hr⟩ := hstep'
    rw [hpair] at hpair'
    cases hpair'
    rw [hfound] at hfound'
    cases hfound'
    exact ⟨left, by rw [hpair]; cases pair; simp_all⟩
  · cases h

/-- When the gate has nothing to report, the port says the same as the original
at every place where an operation uses a schema, to every depth. -/
theorem pass_means_same_shape {fuel : Nat} {mentions : List Nat} {a b : Contract}
    (h : Passes fuel mentions a b) (depth : Nat) :
    a.uses.map (fun use => (use.1, unfold a.declared depth use.2)) =
      b.uses.map (fun use => (use.1, unfold b.declared depth use.2)) := by
  unfold Passes compared at h
  cases halign : alignContracts fuel mentions a b with
  | none => simp only [halign, Option.getD_none] at h; rw [h]
  | some pair =>
    obtain ⟨c, c'⟩ := pair
    simp only [halign, Option.getD_some] at h
    subst h
    have hshared := alignContracts_shared halign
    unfold alignContracts at halign
    dsimp only at halign
    split at halign
    · rename_i uses uses' declared declared' huses _ _
      simp only [Option.some.injEq, Prod.mk.injEq] at halign
      obtain ⟨h, h'⟩ := halign
      rw [← h'] at h
      simp only [Contract.mk.injEq] at h
      obtain ⟨_, hsame⟩ := h
      subst hsame
      exact alignFields_map (fun _ _ _ hab => aligned_same_shape hshared depth hab) huses
    · cases halign

/-! ## A port that writes schemas out passes -/

/-- A schema with every reference written out, to some depth. -/
def written (declared : Fields) : (depth : Nat) → Schema → Schema
  | 0, schema => schema
  | depth + 1, schema =>
    match head declared schema with
    | .node label fields =>
      .node label (fields.map fun field => (field.1, written declared depth field.2))
    | _ => schema

/-- Whether everything below a schema can be written out within some depth: no
recursion, no dangling reference and no declaration that is a reference. -/
def finite (declared : Fields) : (depth : Nat) → Schema → Bool
  | 0, _ => false
  | depth + 1, schema =>
    match head declared schema with
    | .node _ fields => fields.all fun field => finite declared depth field.2
    | _ => false

theorem alignPairs_written {step : Schema → Schema → Option (Schema × Schema)}
    {f : Schema → Schema} : ∀ {fields : Fields},
      (∀ field ∈ fields, step field.2 (f field.2) = some (f field.2, f field.2)) →
        alignPairs step fields (fields.map fun field => (field.1, f field.2)) =
          some (fields.map fun field => (field.1, f field.2),
            fields.map fun field => (field.1, f field.2)) := by
  intro fields
  induction fields with
  | nil => intro _; rfl
  | cons first rest ih =>
    intro h
    simp [alignPairs, h first List.mem_cons_self,
      ih fun field hmem => h field (List.mem_cons_of_mem _ hmem)]

/-- A schema and itself written out are equal once aligned, whatever the port
declares. -/
theorem written_out_aligns (from_ to_ : Fields) : ∀ (depth : Nat) (schema : Schema),
    finite from_ depth schema = true →
      align from_ to_ depth schema (written from_ depth schema) =
        some (written from_ depth schema, written from_ depth schema) := by
  intro depth
  induction depth with
  | zero => intro schema h; simp [finite] at h
  | succ depth ih =>
    intro schema h
    simp only [finite] at h
    split at h
    · rename_i label fields hhead
      have hw : written from_ (depth + 1) schema =
          .node label (fields.map fun field => (field.1, written from_ depth field.2)) := by
        simp [written, hhead]
      have hfields := alignPairs_written (step := align from_ to_ depth)
        (f := written from_ depth) fun field hmem => ih field.2 (List.all_eq_true.mp h field hmem)
      have hkeys : fields.map (·.1) =
          (fields.map fun field => (field.1, written from_ depth field.2)).map (·.1) := by
        simp
      rw [hw]
      cases schema with
      | ref name =>
        simp only [align, hhead]
        simp only [head, alignFields, ite_eq_left hkeys, hfields]
      | node l fs =>
        simp only [align, hhead]
        simp only [head, alignFields, ite_eq_left hkeys, hfields]
    · cases h

/-! ## What is still reported -/

/-- References to different names stay, even when the schemas are equal: a
renamed schema is reported as before. -/
theorem renamed_reference_stays {from_ to_ : Fields} {fuel a b : Nat} (h : a ≠ b) :
    align from_ to_ fuel (.ref a) (.ref b) = some (.ref a, .ref b) := by
  cases fuel <;> simp [align, h]

/-- A schema that only the original declares makes the port fail unless some
reference to it was replaced and no label mentions it. -/
theorem unexplained_schema_is_reported {fuel : Nat} {mentions : List Nat} {a b : Contract}
    {name : Nat} (ha : (find a.declared name).isSome = true) (hb : find b.declared name = none)
    (h : name ∈ mentions ∨ (false, name) ∉ allReplaced fuel a b) : ¬Passes fuel mentions a b := by
  intro hpass
  obtain ⟨body, hbody⟩ := Option.isSome_iff_exists.mp ha
  unfold Passes compared at hpass
  cases halign : alignContracts fuel mentions a b with
  | none =>
    simp only [halign, Option.getD_none] at hpass
    rw [hpass, hb] at hbody
    cases hbody
  | some pair =>
    obtain ⟨c, c'⟩ := pair
    simp only [halign, Option.getD_some] at hpass
    subst hpass
    unfold alignContracts at halign
    dsimp only at halign
    split at halign
    · rename_i uses uses' declared declared' _ hleft hright
      simp only [Option.some.injEq, Prod.mk.injEq] at halign
      obtain ⟨h1, h2⟩ := halign
      rw [← h2] at h1
      simp only [Contract.mk.injEq] at h1
      obtain ⟨hdeclared, _⟩ := h1
      subst hdeclared
      obtain ⟨found, _, hfound⟩ := find_replaceEach (key := name) (value := body) hleft
        (by
          rw [staying, find_filter (by intro; rcases h with h | h <;> simp [h])]
          exact hbody)
      have hkeys := replaceEach_keys hright
      have hmem : name ∈ declared.map (·.1) := find_key hfound
      rw [hkeys] at hmem
      simp only [staying, List.mem_map, List.mem_filter] at hmem
      obtain ⟨entry, ⟨hentry, _⟩, hname⟩ := hmem
      exact absurd hb (find_of_key (List.mem_map.mpr ⟨entry, hentry, hname⟩))
    · cases halign

/-- A schema that only the port declares makes the port fail unless some
reference to it was replaced and no label mentions it. -/
theorem unexplained_port_schema_is_reported {fuel : Nat} {mentions : List Nat} {a b : Contract}
    {name : Nat} (hb : (find b.declared name).isSome = true) (ha : find a.declared name = none)
    (h : name ∈ mentions ∨ (true, name) ∉ allReplaced fuel a b) : ¬Passes fuel mentions a b := by
  intro hpass
  obtain ⟨body, hbody⟩ := Option.isSome_iff_exists.mp hb
  unfold Passes compared at hpass
  cases halign : alignContracts fuel mentions a b with
  | none =>
    simp only [halign, Option.getD_none] at hpass
    rw [← hpass, ha] at hbody
    cases hbody
  | some pair =>
    obtain ⟨c, c'⟩ := pair
    simp only [halign, Option.getD_some] at hpass
    subst hpass
    unfold alignContracts at halign
    dsimp only at halign
    split at halign
    · rename_i uses uses' declared declared' _ hleft hright
      simp only [Option.some.injEq, Prod.mk.injEq] at halign
      obtain ⟨h1, h2⟩ := halign
      rw [← h2] at h1
      simp only [Contract.mk.injEq] at h1
      obtain ⟨hdeclared, _⟩ := h1
      subst hdeclared
      obtain ⟨found, _, hfound⟩ := find_replaceEach (key := name) (value := body) hright
        (by
          rw [staying, find_filter (by intro; rcases h with h | h <;> simp [h])]
          exact hbody)
      have hkeys := replaceEach_keys hleft
      have hmem : name ∈ declared.map (·.1) := find_key hfound
      rw [hkeys] at hmem
      simp only [staying, List.mem_map, List.mem_filter] at hmem
      obtain ⟨entry, ⟨hentry, _⟩, hname⟩ := hmem
      exact absurd ha (find_of_key (List.mem_map.mpr ⟨entry, hentry, hname⟩))
    · cases halign

/-- When the gate has nothing to report, a schema that a label mentions says the
same in both contracts, or neither declares it. -/
theorem mentioned_schema_is_the_same {fuel : Nat} {mentions : List Nat} {a b : Contract}
    (h : Passes fuel mentions a b) {name : Nat} (hname : name ∈ mentions) (depth : Nat) :
    unfold a.declared depth (.ref name) = unfold b.declared depth (.ref name) := by
  have hsome : (find a.declared name).isSome = (find b.declared name).isSome := by
    cases ha : find a.declared name <;> cases hb : find b.declared name <;> try rfl
    · exact absurd h (unexplained_port_schema_is_reported (by simp [hb]) ha (.inl hname))
    · exact absurd h (unexplained_schema_is_reported (by simp [ha]) hb (.inl hname))
  unfold Passes compared at h
  cases halign : alignContracts fuel mentions a b with
  | none => simp only [halign, Option.getD_none] at h; rw [h]
  | some pair =>
    obtain ⟨c, c'⟩ := pair
    simp only [halign, Option.getD_some] at h
    subst h
    exact aligned_same_shape (fuel := 0) (s := .ref name) (alignContracts_shared halign) depth
      (by simp [align, hsome])

/-! ## The contracts of issue #190

Label 1 is an object, 2 a string and 3 an integer; key 1 is `status`; schema 1 is
`Health`; the one use is at place 1. -/

def health : Schema := .node 1 [(1, .node 2 [])]
def goHealth : Contract := ⟨[(1, health)], [(1, .ref 1)]⟩

/-- The port that writes `Health` out passes, in either direction. -/
theorem inline_port_passes :
    Passes 32 [] goHealth ⟨[], [(1, health)]⟩ ∧ Passes 32 [] ⟨[], [(1, health)]⟩ goHealth :=
  ⟨rfl, rfl⟩

/-- A port that writes out another type, or leaves the field out, fails. -/
theorem different_inline_port_fails :
    ¬Passes 32 [] goHealth ⟨[], [(1, .node 1 [(1, .node 3 [])])]⟩ ∧
      ¬Passes 32 [] goHealth ⟨[], [(1, .node 1 [])]⟩ := by
  constructor <;> intro h <;> have := pass_means_same_shape h 2 <;>
    simp [goHealth, health, unfold, head, find] at this

/-- A port that renames `Health` still fails. -/
theorem renamed_port_fails : ¬Passes 32 [] goHealth ⟨[(2, health)], [(1, .ref 2)]⟩ :=
  unexplained_schema_is_reported (name := 1) rfl rfl (.inr <| by simp [allReplaced, paired, shared,
    goHealth, find, replaced])

/-- `Health` with a keyword beside the reference (label 7) at a second place: the
port that writes the first out and declares nothing fails, because its second
place refers to nothing. -/
theorem mentioned_schema_is_not_dropped :
    ¬Passes 32 [1] ⟨[(1, health)], [(1, .ref 1), (2, .node 7 [])]⟩
      ⟨[], [(1, health), (2, .node 7 [])]⟩ :=
  unexplained_schema_is_reported (name := 1) rfl rfl (.inl (by simp))

end Nasca.SchemaInline
