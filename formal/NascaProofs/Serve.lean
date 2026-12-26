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
* `Operation.http` is false for what is not an ordinary request, such as a
  WebSocket route.
* Schemas, arguments, credentials, HTTP and MCP stay outside.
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

/-- Put `_` before a word, but not two of them and none at the end. -/
def addChar (c : Char) (rest : List Char) : List Char :=
  if c.isAlphanum then c :: rest
  else if rest.isEmpty || rest.head? == some '_' then rest
  else '_' :: rest

/-- A name made of the method and the path: `get_users_id` for `GET /users/{id}`.
It leaves room for a number. -/
def slug (operation : Operation) : String :=
  String.ofList
    (((operation.method.toLower ++ "_" ++ operation.path).toList.foldr addChar []).take 56)

/-- The tool that says what is served, in either form. -/
def aboutTool : String := "nasca_api"

/-- Whether a key can be the name of a tool as it is. -/
def usable (key : String) : Bool := legalName key && key != aboutTool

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
  number (aboutTool :: (operations.map (·.key)).filter usable) operations

/-- Whether every tool can have its name. `named` sees to it for unique keys; a
contract that breaks this gets the generic tool. -/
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

/-- The threshold is on what is offered, and nothing but the names can also ask for
the generic tool. -/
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

/-- The tool that calls any operation. -/
def genericTool : String := "call_api"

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
    have keys : ((offered grant operations).map (·.key)).Nodup := by
      have sort : ((sorted operations).map (·.key)).Nodup :=
        ((List.mergeSort_perm operations _).map _).nodup_iff.mpr unique
      exact sort.sublist (List.filter_sublist.map _)
    refine ⟨genericTool, some operation.key, ?_⟩
    simp [resolve, find_by_key (·.key) _ keys operation mem]

end Nasca.Serve
