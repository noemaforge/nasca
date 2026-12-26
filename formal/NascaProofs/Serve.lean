import Std.Data.String.ToNat

/-!
# Serve: which operations an agent can call, and the fence in front of requests

Models `src/core/serve.rs` and `src/core/fence.rs` (issue #150). `nasca serve`
offers the operations of a contract as MCP tools. A tool call is a real request
to a real service.

`fence` decides whether a request may be sent. It is the only such decision in
Nasca: an ordinary probe step, a negative step (#149) and a tool call are its
three callers. An ordinary step may use any method, because a person wrote it in
the plan. What a negative step sends was made up, and what a tool call sends was
chosen by an agent, so both need an opt-in for anything but a `GET`.

`surface` decides what an agent sees: one tool for each operation, or, when these
are more than the threshold, one tool that calls any of them.

## Abstractions

* Operations have the keys of a bundle's operation index: the `operationId`, or
  `METHOD /path` when there is none that is usable. Keys are unique.
* A host is a name or the number of an address. Parsing a URL is not modelled, and
  neither is what a name resolves to: `localhost` counts as this machine.
* A `GET` counts as reading. That a server changes nothing on a `GET` is a
  convention, which Nasca cannot check.
* `Operation.http` is false for what is not one request with one response: a
  WebSocket route, a stream of server-sent events, and the static fallback.
* Schemas, arguments, credentials, HTTP, MCP, the text of the tools (their
  citations, the active form) and the signature of a bundle (`BundleTrust.lean`)
  stay outside.

The model picks the operation that a call sends, not the URL. So the Rust must see to
it that arguments cannot change the method, the origin or the path template: a path
argument is one encoded segment that is not empty, `.` or `..` and has no slash, only
parameters of the contract are taken, none of them sets the host, the framing, the credentials or
another method, and redirects are not followed. An argument can still name the
literal segment of another path (`me` for `/users/{id}`), with the same method.

`aboutTool` sends nothing, so it is answered before `call`. It finds operations in
either form; the query tools of `nasca mcp` need a workspace and are not served.
-/

namespace Nasca.Serve

/-! ## The fence -/

inductive Host
  | name (text : String)
  | v4 (address : Nat)
  | v6 (address : Nat)
  deriving DecidableEq, Repr

/-- Whether a host is this machine: `localhost`, `127.0.0.1` or `::1`. -/
def isLocal : Host → Bool
  | .name text => text.toLower == "localhost"
  | .v4 address => address == 2130706433
  | .v6 address => address == 1

/-- Who wants to send a request. -/
inductive Caller
  /-- An ordinary step of a probe plan. -/
  | step
  /-- A step that sends invalid input. -/
  | negative
  /-- An agent, through a tool. -/
  | tool
  deriving DecidableEq, Repr

/-- What a person has allowed. -/
structure Grant where
  allowRemote : Bool
  confirmRemote : Bool
  mutations : Bool
  deriving DecidableEq, Repr

inductive Refusal
  | remoteNotAllowed
  | remoteNotConfirmed
  | mutation
  deriving DecidableEq, Repr

/-- Whether a host may be reached. -/
def hostRefusal (host : Host) (grant : Grant) : Option Refusal :=
  if isLocal host then none
  else if !grant.allowRemote then some .remoteNotAllowed
  else if !grant.confirmRemote then some .remoteNotConfirmed
  else none

/-- Whether a method may be used. -/
def methodRefusal (caller : Caller) (method : String) (grant : Grant) : Option Refusal :=
  if caller == .step || method == "GET" || grant.mutations then none else some .mutation

/-- Whether a request may be sent; `none` is yes. -/
def fence (caller : Caller) (host : Host) (method : String) (grant : Grant) : Option Refusal :=
  (hostRefusal host grant).or (methodRefusal caller method grant)

/-- Whoever asks, another machine is reached only with both flags. -/
theorem remote_requires_dual_flags (caller : Caller) (host : Host) (method : String)
    (grant : Grant) (passed : fence caller host method grant = none)
    (remote : isLocal host = false) :
    grant.allowRemote = true ∧ grant.confirmRemote = true := by
  simp only [fence, Option.or_eq_none_iff, hostRefusal, remote] at passed
  cases h1 : grant.allowRemote <;> cases h2 : grant.confirmRemote <;> simp_all

/-- Made-up input and agents use only `GET` without the opt-in. -/
theorem mutation_requires_opt_in (caller : Caller) (host : Host) (method : String)
    (grant : Grant) (passed : fence caller host method grant = none)
    (unplanned : caller ≠ .step) (closed : grant.mutations = false) : method = "GET" := by
  simp only [fence, Option.or_eq_none_iff, methodRefusal] at passed
  cases caller <;> simp_all

/-- The fence refuses nothing else. -/
theorem fence_none_iff (caller : Caller) (host : Host) (method : String) (grant : Grant) :
    fence caller host method grant = none ↔
      (isLocal host = true ∨ (grant.allowRemote = true ∧ grant.confirmRemote = true)) ∧
        (caller = .step ∨ method = "GET" ∨ grant.mutations = true) := by
  simp only [fence, Option.or_eq_none_iff, hostRefusal, methodRefusal]
  cases isLocal host <;> cases h1 : grant.allowRemote <;> cases h2 : grant.confirmRemote <;>
    cases grant.mutations <;> by_cases get : method = "GET" <;> cases caller <;> simp [get]

/-- Allowing more never refuses more. -/
theorem fence_monotone (caller : Caller) (host : Host) (method : String) (less more : Grant)
    (remote : less.allowRemote = true → more.allowRemote = true)
    (confirm : less.confirmRemote = true → more.confirmRemote = true)
    (mutations : less.mutations = true → more.mutations = true)
    (passed : fence caller host method less = none) :
    fence caller host method more = none := by
  rw [fence_none_iff] at passed ⊢
  refine ⟨passed.1.imp id fun both => ⟨remote both.1, confirm both.2⟩, ?_⟩
  exact passed.2.imp id fun rest => rest.imp id mutations

/-! ## Names -/

structure Operation where
  key : String
  /-- In capitals. -/
  method : String
  path : String
  /-- Whether it is an ordinary HTTP request. -/
  http : Bool
  deriving DecidableEq, Repr

def nameLimit : Nat := 64

/-- MCP clients take names of ASCII letters, digits, `_` and `-`. -/
def legalName (name : String) : Bool :=
  !name.toList.isEmpty && name.toList.length ≤ nameLimit &&
    name.toList.all fun c => c.isAlphanum || c == '_' || c == '-'

/-- Keep letters and digits. What is between them becomes one `_`, and what follows the
last of them goes. -/
def addChar (c : Char) (rest : List Char) : List Char :=
  if c.isAlphanum then c :: rest
  else if rest.isEmpty || rest.head? == some '_' then rest
  else '_' :: rest

/-- A name made of the method and the path: `get_users_id` for `GET /users/{id}`.
It is cut to leave room for a number, which can be just after a `_`. -/
def slug (operation : Operation) : String :=
  String.ofList
    (((operation.method.toLower ++ "_" ++ operation.path).toList.foldr addChar []).take 56)

/-- The tool that says what is served, in either form. -/
def aboutTool : String := "nasca_api"

/-- The tool that calls any operation. -/
def genericTool : String := "call_api"

/-- Names that no operation gets, so that each always means one thing. -/
def reserved : List String := [aboutTool, genericTool]

/-- Whether a key can be the name of a tool as it is. -/
def usable (key : String) : Bool := legalName key && !reserved.contains key

/-- The first of `base`, `base_2`, `base_3` and so on that is not taken. -/
def freeName (taken : List String) (base : String) : String :=
  let numbered := (List.range (taken.length + 1)).map fun n => base ++ "_" ++ toString (n + 2)
  ((base :: numbered).find? fun name => !taken.contains name).getD base

def number (taken : List String) : List Operation → List (String × Operation)
  | [] => []
  | operation :: rest =>
    if usable operation.key then (operation.key, operation) :: number taken rest
    else
      let name := freeName taken (slug operation)
      (name, operation) :: number (name :: taken) rest

/-- Name the operations. One with a usable `operationId` has that name, whatever the
others are called. The rest are named after their paths, with a number when a name
is taken. -/
def named (operations : List Operation) : List (String × Operation) :=
  number (reserved ++ (operations.map (·.key)).filter usable) operations

/-- Whether every tool can have its name, which `named_distinct` shows for the
operations of a contract. Anything else gets the generic tool. -/
def distinct (names : List String) : Bool :=
  decide (aboutTool :: names).Nodup && names.all legalName

theorem number_operations (operations : List Operation) (taken : List String) :
    (number taken operations).map (·.2) = operations := by
  induction operations generalizing taken with
  | nil => rfl
  | cons operation rest ih =>
    simp only [number]
    split <;> simp [ih]

theorem number_keeps_id (operations : List Operation) (taken : List String)
    (tool : String × Operation) (mem : tool ∈ number taken operations)
    (legal : usable tool.2.key = true) : tool.1 = tool.2.key := by
  induction operations generalizing taken with
  | nil => simp [number] at mem
  | cons operation rest ih =>
    simp only [number] at mem
    split at mem
    · rcases List.mem_cons.mp mem with rfl | mem
      · rfl
      · exact ih _ mem
    · rcases List.mem_cons.mp mem with rfl | mem
      · simp_all
      · exact ih _ mem

theorem not_mem_reserved (key : String) (h : usable key = true) : key ∉ reserved := by
  simp only [usable, Bool.and_eq_true, Bool.not_eq_true', List.contains_eq_mem,
    decide_eq_false_iff_not] at h
  exact h.2

theorem numbered_inj (base : String) (m n : Nat)
    (eq : base ++ "_" ++ toString (m + 2) = base ++ "_" ++ toString (n + 2)) : m = n := by
  have h := Nat.repr_injective ((String.append_right_inj _).mp eq)
  omega

theorem numbered_ne (base : String) (n : Nat) : base ≠ base ++ "_" ++ toString (n + 2) := by
  intro eq
  have h := congrArg (fun s => s.toList.length) eq
  simp [String.toList_append] at h

/-- There are more names to try than names that are taken. -/
theorem freeName_spec (taken : List String) (base : String) :
    freeName taken base ∉ taken ∧ (freeName taken base = base ∨
      ∃ n, n ≤ taken.length ∧ freeName taken base = base ++ "_" ++ toString (n + 2)) := by
  simp only [freeName]
  generalize names_eq : (base :: (List.range (taken.length + 1)).map fun n =>
    base ++ "_" ++ toString (n + 2)) = names
  cases found : names.find? (fun name => !taken.contains name) with
  | some name =>
    have fresh := List.find?_some found
    have mem := List.mem_of_find?_eq_some found
    simp only [Bool.not_eq_true', List.contains_eq_mem, decide_eq_false_iff_not] at fresh
    refine ⟨fresh, ?_⟩
    rw [← names_eq] at mem
    rcases List.mem_cons.mp mem with rfl | mem
    · exact .inl rfl
    · obtain ⟨n, lt, rfl⟩ := List.mem_map.mp mem
      exact .inr ⟨n, by have := List.mem_range.mp lt; omega, rfl⟩
  | none =>
    exfalso
    have all : names ⊆ taken := by
      intro name mem
      simpa using List.find?_eq_none.mp found name mem
    have nodup : names.Nodup := by
      rw [← names_eq, List.nodup_cons]
      constructor
      · intro mem
        obtain ⟨n, _, eq⟩ := List.mem_map.mp mem
        exact numbered_ne base n eq.symm
      · refine List.pairwise_map.mpr (List.nodup_range.imp ?_)
        intro m n ne eq
        exact ne (numbered_inj base m n eq)
    have := nodup.length_le_of_subset all
    rw [← names_eq] at this
    simp at this
    omega

theorem addChar_legal (text : List Char) :
    ∀ c ∈ text.foldr addChar [], (c.isAlphanum || c == '_' || c == '-') = true := by
  induction text with
  | nil => simp
  | cons head tail ih =>
    intro c mem
    simp only [List.foldr_cons, addChar] at mem
    split at mem
    · rcases List.mem_cons.mp mem with rfl | mem
      · simp_all
      · exact ih c mem
    · split at mem
      · exact ih c mem
      · rcases List.mem_cons.mp mem with rfl | mem
        · decide
        · exact ih c mem

theorem slug_chars (operation : Operation) :
    (slug operation).toList.length ≤ 56 ∧
      ∀ c ∈ (slug operation).toList, (c.isAlphanum || c == '_' || c == '-') = true := by
  simp only [slug, String.toList_ofList]
  exact ⟨List.length_take_le .., fun c mem => addChar_legal _ c (List.mem_of_mem_take mem)⟩

/-- A method that starts with a letter gives a name. -/
theorem slug_nonempty (operation : Operation) (first : Char) (rest : List Char)
    (method : operation.method.toLower.toList = first :: rest)
    (letter : first.isAlphanum = true) : slug operation ≠ "" := by
  intro eq
  have h := congrArg String.toList eq
  simp [slug, String.toList_append, method, addChar, letter] at h

theorem freeName_legal (taken : List String) (operation : Operation)
    (name : slug operation ≠ "") (few : taken.length + 2 < 10 ^ 7) :
    legalName (freeName taken (slug operation)) = true := by
  obtain ⟨length, chars⟩ := slug_chars operation
  have nonempty : (slug operation).toList ≠ [] := fun h => name (String.toList_eq_nil_iff.mp h)
  rcases (freeName_spec taken (slug operation)).2 with eq | ⟨n, le, eq⟩ <;> rw [eq]
  · simp only [legalName, Bool.and_eq_true, decide_eq_true_eq, List.all_eq_true]
    exact ⟨⟨by simpa using nonempty, by simp only [nameLimit]; omega⟩, chars⟩
  · have digits : (n + 2).repr.length ≤ 7 :=
      (Nat.length_repr_le_iff (by decide)).mpr (by omega)
    simp only [legalName, Bool.and_eq_true, decide_eq_true_eq, List.all_eq_true,
      String.toList_append]
    refine ⟨⟨by simp, ?_⟩, ?_⟩
    · simp only [nameLimit, List.length_append, String.length_toList]
      simp only [String.length_toList] at length
      have : (toString (n + 2)).length ≤ 7 := digits
      have : "_".length = 1 := by decide
      omega
    · intro c mem
      rcases List.mem_append.mp mem with mem | mem
      · rcases List.mem_append.mp mem with mem | mem
        · exact chars c mem
        · have : c = '_' := by simpa using mem
          subst this; decide
      · have digit : c.isDigit = true := by
          have mem : c ∈ (Nat.repr (n + 2)).toList := mem
          rw [Nat.repr_eq_ofList_toDigits, String.toList_ofList] at mem
          exact Nat.isDigit_of_mem_toDigits (by decide) (by decide) mem
        simp [Char.isAlphanum, digit]

/-- The names are distinct, and only an operation's own key is a name that was taken. -/
theorem number_distinct (operations : List Operation) (taken : List String)
    (unique : (operations.map (·.key)).Nodup)
    (keys : ∀ operation ∈ operations, usable operation.key = true → operation.key ∈ taken) :
    ((number taken operations).map (·.1)).Nodup ∧
      ∀ tool ∈ number taken operations, tool.1 ∈ taken →
        usable tool.2.key = true ∧ tool.1 = tool.2.key := by
  induction operations generalizing taken with
  | nil => simp [number]
  | cons operation rest ih =>
    simp only [List.map_cons, List.nodup_cons] at unique
    have keys_rest := fun other mem => keys other (List.mem_cons_of_mem _ mem)
    simp only [number]
    split
    · rename_i own
      obtain ⟨nodup, only⟩ := ih taken unique.2 keys_rest
      refine ⟨List.nodup_cons.mpr ⟨?_, nodup⟩, ?_⟩
      · intro mem
        obtain ⟨tool, tool_mem, eq⟩ := List.mem_map.mp mem
        have same := (only tool tool_mem (eq ▸ keys operation (List.mem_cons_self ..) own)).2
        have origin : tool.2 ∈ rest := by
          rw [← number_operations rest taken]; exact List.mem_map.mpr ⟨tool, tool_mem, rfl⟩
        exact unique.1 (List.mem_map.mpr ⟨tool.2, origin, same.symm.trans eq⟩)
      · intro tool mem was
        rcases List.mem_cons.mp mem with rfl | mem
        · exact ⟨own, rfl⟩
        · exact only tool mem was
    · have fresh := (freeName_spec taken (slug operation)).1
      generalize freeName taken (slug operation) = name at fresh
      obtain ⟨nodup, only⟩ := ih (name :: taken) unique.2
        fun other mem legal => List.mem_cons_of_mem _ (keys_rest other mem legal)
      refine ⟨List.nodup_cons.mpr ⟨?_, nodup⟩, ?_⟩
      · intro mem
        obtain ⟨tool, tool_mem, eq⟩ := List.mem_map.mp mem
        have own := only tool tool_mem (by rw [eq]; exact List.mem_cons_self ..)
        have origin : tool.2 ∈ rest := by
          rw [← number_operations rest (name :: taken)]
          exact List.mem_map.mpr ⟨tool, tool_mem, rfl⟩
        have taken_key := keys_rest tool.2 origin own.1
        rw [← own.2] at taken_key
        rw [show tool.1 = name from eq] at taken_key
        exact fresh taken_key
      · intro tool mem was
        rcases List.mem_cons.mp mem with rfl | mem
        · exact absurd was fresh
        · exact only tool mem (List.mem_cons_of_mem _ was)

theorem number_legal (operations : List Operation) (taken : List String)
    (names : ∀ operation ∈ operations, slug operation ≠ "")
    (few : taken.length + operations.length + 2 < 10 ^ 7) :
    ∀ tool ∈ number taken operations, legalName tool.1 = true := by
  induction operations generalizing taken with
  | nil => simp [number]
  | cons operation rest ih =>
    have names_rest := fun other mem => names other (List.mem_cons_of_mem _ mem)
    simp only [List.length_cons] at few
    intro tool mem
    simp only [number] at mem
    split at mem
    · rename_i own
      rcases List.mem_cons.mp mem with rfl | mem
      · simp only [usable, Bool.and_eq_true] at own; exact own.1
      · exact ih taken names_rest (by omega) tool mem
    · rcases List.mem_cons.mp mem with rfl | mem
      · exact freeName_legal _ _ (names operation (List.mem_cons_self ..)) (by omega)
      · exact ih _ names_rest (by simp only [List.length_cons]; omega) tool mem

/-- Unique keys and methods that give a name are enough for every tool to have its own.
The bound is far above any contract. -/
theorem named_distinct (operations : List Operation)
    (unique : (operations.map (·.key)).Nodup)
    (names : ∀ operation ∈ operations, slug operation ≠ "")
    (few : operations.length ≤ 1000000) :
    distinct ((named operations).map (·.1)) = true := by
  have keys : ∀ operation ∈ operations, usable operation.key = true →
      operation.key ∈ reserved ++ (operations.map (·.key)).filter usable :=
    fun operation mem legal => List.mem_append_right _
      (List.mem_filter.mpr ⟨List.mem_map.mpr ⟨operation, mem, rfl⟩, legal⟩)
  obtain ⟨nodup, only⟩ := number_distinct operations _ unique keys
  have length := List.length_filter_le usable (operations.map (·.key))
  simp only [List.length_map] at length
  simp only [distinct, Bool.and_eq_true, decide_eq_true_eq, List.all_eq_true]
  refine ⟨List.nodup_cons.mpr ⟨?_, nodup⟩, ?_⟩
  · intro mem
    obtain ⟨tool, tool_mem, eq⟩ := List.mem_map.mp mem
    have about : aboutTool ∈ reserved := List.mem_cons_self ..
    have own := only tool tool_mem (by rw [eq]; exact List.mem_append_left _ about)
    refine not_mem_reserved _ own.1 ?_
    rw [← own.2, eq]
    exact about
  · intro name mem
    obtain ⟨tool, tool_mem, rfl⟩ := List.mem_map.mp mem
    refine number_legal operations _ names ?_ tool tool_mem
    simp only [List.length_append, reserved, List.length_cons, List.length_nil]
    omega

/-! ## The surface -/

/-- What an agent sees, besides `aboutTool`. -/
inductive Surface
  /-- One tool for each operation, with its name. -/
  | tools (named : List (String × Operation))
  /-- One tool that calls any of these. -/
  | generic (operations : List Operation)
  deriving DecidableEq, Repr

def Surface.operations : Surface → List Operation
  | .tools named => named.map (·.2)
  | .generic operations => operations

/-- Whether an operation is offered. -/
def offers (grant : Grant) (operation : Operation) : Bool :=
  operation.http && methodRefusal .tool operation.method grant == none

def sorted (operations : List Operation) : List Operation :=
  operations.mergeSort fun a b => decide (a.key ≤ b.key)

/-- The operations that are offered, in the order of their keys. -/
def offered (grant : Grant) (operations : List Operation) : List Operation :=
  (sorted operations).filter (offers grant)

/-- Those that are not, which `aboutTool` lists. -/
def withheld (grant : Grant) (operations : List Operation) : List Operation :=
  (sorted operations).filter fun operation => !offers grant operation

def surface (threshold : Nat) (grant : Grant) (operations : List Operation) : Surface :=
  let some := offered grant operations
  if some.length ≤ threshold && distinct ((named some).map (·.1)) then .tools (named some)
  else .generic some

/-- Both forms offer the same operations. -/
theorem surface_operations (threshold : Nat) (grant : Grant) (operations : List Operation) :
    (surface threshold grant operations).operations = offered grant operations := by
  simp only [surface]
  split
  · exact number_operations _ _
  · rfl

theorem mem_offered (grant : Grant) (operations : List Operation) (operation : Operation) :
    operation ∈ offered grant operations ↔
      operation ∈ operations ∧ offers grant operation = true := by
  simp [offered, sorted, List.mem_filter, List.mem_mergeSort]

/-- Without the opt-in every tool, and every operation that the generic tool can
call, is a `GET` of the contract. -/
theorem no_mutation_tool_without_opt_in (threshold : Nat) (grant : Grant)
    (operations : List Operation) (closed : grant.mutations = false) (operation : Operation)
    (mem : operation ∈ (surface threshold grant operations).operations) :
    operation.method = "GET" ∧ operation ∈ operations := by
  rw [surface_operations, mem_offered] at mem
  refine ⟨?_, mem.1⟩
  have offer := mem.2
  simp only [offers, methodRefusal, closed] at offer
  by_cases get : operation.method = "GET"
  · exact get
  · simp [get] at offer

/-- What is not offered is listed as withheld. -/
theorem nothing_is_hidden (grant : Grant) (operations : List Operation)
    (operation : Operation) (mem : operation ∈ operations) :
    operation ∈ offered grant operations ∨ operation ∈ withheld grant operations := by
  cases offer : offers grant operation
  · right; simp [withheld, sorted, List.mem_filter, List.mem_mergeSort, mem, offer]
  · left; exact (mem_offered ..).mpr ⟨mem, offer⟩

/-- With the opt-in only operations that are no HTTP request are withheld. -/
theorem withheld_iff (grant : Grant) (operations : List Operation) (operation : Operation) :
    operation ∈ withheld grant operations ↔ operation ∈ operations ∧
      (operation.http = false ∨ (operation.method ≠ "GET" ∧ grant.mutations = false)) := by
  simp only [withheld, sorted, List.mem_filter, List.mem_mergeSort, offers, methodRefusal]
  cases operation.http <;> cases grant.mutations <;>
    by_cases get : operation.method = "GET" <;> simp [get]

/-- The threshold is on what is offered. Names that are not distinct also lead to the
generic tool, which `threshold_decides` rules out for a contract. -/
theorem surface_tools_iff (threshold : Nat) (grant : Grant) (operations : List Operation) :
    (∃ tools, surface threshold grant operations = .tools tools) ↔
      (offered grant operations).length ≤ threshold ∧
        distinct ((named (offered grant operations)).map (·.1)) = true := by
  simp only [surface]
  split <;> simp_all

/-- With distinct keys, an entry is what its key finds. -/
theorem find_by_key {α : Type} (key : α → String) (list : List α)
    (unique : (list.map key).Nodup) (entry : α) (mem : entry ∈ list) :
    list.find? (fun other => key other == key entry) = some entry := by
  induction list with
  | nil => cases mem
  | cons head tail ih =>
    simp only [List.map_cons, List.nodup_cons] at unique
    rcases List.mem_cons.mp mem with rfl | mem
    · simp
    · have other : key head ≠ key entry := fun eq =>
        unique.1 (eq ▸ List.mem_map.mpr ⟨entry, mem, rfl⟩)
      simp [other, ih unique.2 mem]

/-- Keys are unique, so one order is right. -/
theorem sorted_perm (first second : List Operation) (perm : first.Perm second)
    (unique : (first.map (·.key)).Nodup) : sorted first = sorted second := by
  have trans : ∀ a b c : Operation, decide (a.key ≤ b.key) = true →
      decide (b.key ≤ c.key) = true → decide (a.key ≤ c.key) = true := by
    intro a b c h1 h2
    simp only [decide_eq_true_eq] at *
    exact Std.le_trans h1 h2
  have total : ∀ a b : Operation, (decide (a.key ≤ b.key) || decide (b.key ≤ a.key)) = true := by
    intro a b
    simpa using Std.le_total (a := a.key) (b := b.key)
  refine List.Perm.eq_of_pairwise ?_ (List.pairwise_mergeSort trans total first)
    (List.pairwise_mergeSort trans total second)
    ((List.mergeSort_perm ..).trans (perm.trans (List.mergeSort_perm ..).symm))
  intro a b ha hb h1 h2
  simp only [decide_eq_true_eq] at h1 h2
  have eq : a.key = b.key := Std.le_antisymm h1 h2
  have fa := find_by_key (·.key) first unique a (List.mem_mergeSort.mp ha)
  have fb := find_by_key (·.key) first unique b (perm.mem_iff.mpr (List.mem_mergeSort.mp hb))
  simp only [eq] at fa
  exact Option.some.inj (fa.symm.trans fb)

theorem offered_keys (grant : Grant) (operations : List Operation)
    (unique : (operations.map (·.key)).Nodup) :
    ((offered grant operations).map (·.key)).Nodup := by
  have sort : ((sorted operations).map (·.key)).Nodup :=
    ((List.mergeSort_perm operations _).map _).nodup_iff.mpr unique
  exact sort.sublist (List.filter_sublist.map _)

/-- For a contract the threshold alone decides: there is one tool for each operation
exactly when no more than that are offered. -/
theorem threshold_decides (threshold : Nat) (grant : Grant) (operations : List Operation)
    (unique : (operations.map (·.key)).Nodup)
    (names : ∀ operation ∈ operations, slug operation ≠ "")
    (few : operations.length ≤ 1000000) :
    (∃ tools, surface threshold grant operations = .tools tools) ↔
      (offered grant operations).length ≤ threshold := by
  have shorter : (offered grant operations).length ≤ operations.length := by
    have := List.length_filter_le (offers grant) (sorted operations)
    simpa [offered, sorted] using this
  rw [surface_tools_iff, named_distinct _ (offered_keys grant operations unique)
    (fun operation mem => names operation ((mem_offered ..).mp mem).1) (by omega)]
  simp

/-- The same contract, opt-ins and threshold give the same tools with the same
names, in whatever order the operations are read. -/
theorem threshold_collapse_deterministic (threshold : Nat) (grant : Grant)
    (first second : List Operation) (perm : first.Perm second)
    (unique : (first.map (·.key)).Nodup) :
    surface threshold grant first = surface threshold grant second := by
  have same : offered grant first = offered grant second := by
    simp only [offered, sorted_perm first second perm unique]
  unfold surface
  rw [same]

/-- No two tools have one name, and clients take every name. -/
theorem tool_names_are_distinct (threshold : Nat) (grant : Grant)
    (operations : List Operation) (tools : List (String × Operation))
    (eq : surface threshold grant operations = .tools tools) :
    (aboutTool :: tools.map (·.1)).Nodup ∧ ∀ tool ∈ tools, legalName tool.1 = true := by
  simp only [surface] at eq
  split at eq
  · rename_i cond
    cases eq
    simp only [distinct, Bool.and_eq_true, decide_eq_true_eq, List.all_eq_true,
      List.mem_map] at cond
    exact ⟨cond.2.1, fun tool mem => cond.2.2 _ ⟨tool, mem, rfl⟩⟩
  · cases eq

/-- A usable `operationId` is the name of the tool. -/
theorem operation_id_is_the_name (threshold : Nat) (grant : Grant)
    (operations : List Operation) (tools : List (String × Operation))
    (eq : surface threshold grant operations = .tools tools)
    (tool : String × Operation) (mem : tool ∈ tools)
    (legal : usable tool.2.key = true) : tool.1 = tool.2.key := by
  simp only [surface] at eq
  split at eq
  · cases eq
    exact number_keeps_id _ _ _ mem legal
  · cases eq

/-! ## A call -/

/-- What a call of `tool` leads to. `operation` is the key that `genericTool` takes. -/
def resolve (surface : Surface) (tool : String) (operation : Option String) :
    Option Operation :=
  match surface with
  | .tools named => (named.find? fun entry => entry.1 == tool).map (·.2)
  | .generic operations =>
    if tool == genericTool then operations.find? fun entry => some entry.key == operation
    else none

inductive Outcome
  | unknown
  | refused (reason : Refusal)
  | sent (operation : Operation)
  deriving DecidableEq, Repr

/-- Answer a call. The fence is asked again, whatever the surface offers. -/
def call (grant : Grant) (host : Host) (surface : Surface) (tool : String)
    (operation : Option String) : Outcome :=
  match resolve surface tool operation with
  | none => .unknown
  | some found =>
    match fence .tool host found.method grant with
    | some reason => .refused reason
    | none => .sent found

theorem resolve_mem (surface : Surface) (tool : String) (operation : Option String)
    (found : Operation) (eq : resolve surface tool operation = some found) :
    found ∈ surface.operations := by
  cases surface with
  | tools named =>
    simp only [resolve, Option.map_eq_some_iff] at eq
    obtain ⟨entry, find, rfl⟩ := eq
    exact List.mem_map.mpr ⟨entry, List.mem_of_find?_eq_some find, rfl⟩
  | generic operations =>
    simp only [resolve] at eq
    split at eq
    · exact List.mem_of_find?_eq_some eq
    · cases eq

/-- Every request that a call sends is an operation of the contract that passed the
fence. -/
theorem sent_passed_the_fence (threshold : Nat) (grant : Grant) (host : Host)
    (operations : List Operation) (tool : String) (operation : Option String)
    (found : Operation)
    (eq : call grant host (surface threshold grant operations) tool operation = .sent found) :
    found ∈ operations ∧ found.http = true ∧
      fence .tool host found.method grant = none := by
  simp only [call] at eq
  split at eq
  · cases eq
  · rename_i entry resolved
    split at eq
    · cases eq
    · rename_i passed
      cases eq
      have mem := resolve_mem _ _ _ _ resolved
      rw [surface_operations, mem_offered] at mem
      refine ⟨mem.1, ?_, passed⟩
      have offer := mem.2
      simp only [offers, Bool.and_eq_true] at offer
      exact offer.1

/-- Every offered operation can be called. -/
theorem offered_is_reachable (threshold : Nat) (grant : Grant) (operations : List Operation)
    (unique : (operations.map (·.key)).Nodup) (operation : Operation)
    (mem : operation ∈ offered grant operations) :
    ∃ tool key, resolve (surface threshold grant operations) tool key = some operation := by
  cases eq : surface threshold grant operations with
  | tools named =>
    have names := (tool_names_are_distinct _ _ _ _ eq).1
    have all := surface_operations threshold grant operations
    rw [eq] at all
    rw [← all] at mem
    obtain ⟨entry, entry_mem, rfl⟩ := List.mem_map.mp mem
    refine ⟨entry.1, none, ?_⟩
    simp [resolve, find_by_key (·.1) named (List.nodup_cons.mp names).2 entry entry_mem]
  | generic operations' =>
    have all := surface_operations threshold grant operations
    rw [eq] at all
    simp only [Surface.operations] at all
    subst all
    have keys := offered_keys grant operations unique
    refine ⟨genericTool, some operation.key, ?_⟩
    simp [resolve, find_by_key (·.key) _ keys operation mem]

end Nasca.Serve
