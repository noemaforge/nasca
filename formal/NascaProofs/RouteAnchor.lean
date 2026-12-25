/-!
# RouteAnchor: route declarations in languages without an adapter

Models `src/core/route_anchor.rs` (issue #185). `register-route` cites a route
declaration, and the citation anchors the operation only when one declaration
names both the path and the method.

The Rust lexer turns the comment-stripped span into `Token`s. A string literal
carries an opaque id for its text, and a word or literal that spells an HTTP
method (`get`, `GET`, `GetMapping`, `MapGet`, `HttpGet`) carries that method's
id. Spelling and lexing stay in Rust.

A declaration has one of two forms:

* **head form**: the method name is applied to the path, as in
  `get "/nodes"`, `router.get("/nodes", h)` or `@GetMapping(value = "/nodes")`;
* **argument form**: a group whose head is not itself a method name holds the
  path and lists the method, as in `(value = "/nodes", method = Method.GET)`
  or `{"/nodes", handler, [get]}`.

Python files use only the labelled argument form (`methods=["GET"]`), because
their other shapes have their own rules.
-/

namespace Nasca.RouteAnchor

/-- What a `name:` or `name =` label introduces. -/
inductive Label where
  /-- `path`, `value`. -/
  | path
  /-- `method`, `methods`, `via`. -/
  | method
  /-- Any other label. -/
  | other
  deriving DecidableEq, Repr

/-- One token of a comment-stripped span. -/
inductive Token where
  /-- An identifier, with the HTTP method it spells. -/
  | word (method : Option Nat)
  /-- A string literal: its text, and the HTTP method it spells. -/
  | literal (text : Nat) (method : Option Nat)
  /-- An identifier with its `:` or `=`. -/
  | label (kind : Label)
  /-- `(`, `[` or `{`. -/
  | opener
  /-- `)`, `]` or `}`. -/
  | closer
  | comma
  /-- An operator that builds a longer string or name: `+`, `.`, `%`, ... -/
  | join
  /-- Any other symbol. -/
  | symbol
  deriving DecidableEq, Repr

/-- Whether the text after a literal extends it, so that the literal alone is
not the path. -/
def extended : List Token → Bool
  | .join :: _ => true
  | .literal _ _ :: _ => true
  | _ => false

/-- Whether an argument ends here. -/
def ends : List Token → Bool
  | .comma :: _ => true
  | .closer :: _ => true
  | _ => false

/-- Whether a group's arguments include the path: as the first argument, or
under a path label. `fresh` is the start of an argument that may be the path;
`depth` counts nested groups, which are skipped. -/
def pathArgument (path : Nat) : (fresh : Bool) → (depth : Nat) → List Token → Bool
  | _, _, [] => false
  | _, depth, .opener :: rest => pathArgument path false (depth + 1) rest
  | _, 0, .closer :: _ => false
  | _, depth + 1, .closer :: rest => pathArgument path false depth rest
  | _, depth + 1, _ :: rest => pathArgument path false (depth + 1) rest
  | _, 0, .label kind :: rest => pathArgument path (kind == .path) 0 rest
  | fresh, 0, .literal text _ :: rest =>
    (fresh && text == path && !extended rest) || pathArgument path false 0 rest
  | _, 0, _ :: rest => pathArgument path false 0 rest

/-- Position while looking for the method among a group's arguments. -/
structure Position where
  /-- At the start of an argument or list item. -/
  fresh : Bool
  /-- The current value can still name the method. -/
  live : Bool
  /-- Under a method label. -/
  labelled : Bool
  /-- Inside a list that is itself an argument. -/
  inList : Bool
  deriving DecidableEq, Repr

/-- The start of a group. -/
def groupStart : Position := ⟨true, true, false, false⟩

/-- Whether a word or literal at this position names the method. A name
outside a method label counts only as a whole item of a list, so that a
handler called `get` is not a method. -/
def names (labelledOnly isWord : Bool) (position : Position) : Bool :=
  position.live &&
    (position.labelled ||
      (!labelledOnly && isWord && position.inList && position.fresh))

/-- After a word or symbol: a labelled value may be qualified
(`RequestMethod.GET`), any other argument is spent. -/
def spend (position : Position) : Position :=
  { position with fresh := false, live := position.live && position.labelled }

/-- Whether a group's arguments name the method. -/
def methodArgument (labelledOnly : Bool) (method : Nat) :
    Position → (depth : Nat) → List Token → Bool
  | _, _, [] => false
  | position, depth + 1, .opener :: rest =>
    methodArgument labelledOnly method position (depth + 2) rest
  | position, depth + 1, .closer :: rest =>
    methodArgument labelledOnly method position depth rest
  | position, depth + 1, _ :: rest =>
    methodArgument labelledOnly method position (depth + 1) rest
  | position, 0, .opener :: rest =>
    if position.live && position.fresh && !position.inList then
      methodArgument labelledOnly method { position with inList := true } 0 rest
    else
      methodArgument labelledOnly method { position with fresh := false, live := false } 1 rest
  | position, 0, .closer :: rest =>
    if position.inList then
      methodArgument labelledOnly method ⟨false, false, false, false⟩ 0 rest
    else false
  | position, 0, .comma :: rest =>
    methodArgument labelledOnly method
      ⟨true, true, position.labelled && position.inList, position.inList⟩ 0 rest
  | position, 0, .label kind :: rest =>
    if kind == .method && position.fresh && !position.inList then
      methodArgument labelledOnly method ⟨true, true, true, false⟩ 0 rest
    else
      methodArgument labelledOnly method { position with fresh := false, live := false } 0 rest
  | position, 0, .word named :: rest =>
    (names labelledOnly true position && named == some method && ends rest) ||
      methodArgument labelledOnly method (spend position) 0 rest
  | position, 0, .literal _ named :: rest =>
    (names labelledOnly false position && named == some method && ends rest) ||
      methodArgument labelledOnly method (spend position) 0 rest
  | position, 0, _ :: rest =>
    methodArgument labelledOnly method (spend position) 0 rest

/-- A group, given the method its head names. -/
def groupMatches (labelledOnly : Bool) (method path : Nat) (head : Option Nat)
    (body : List Token) : Bool :=
  pathArgument path true 0 body &&
    match head with
    | some named => !labelledOnly && named == method
    | none => methodArgument labelledOnly method groupStart 0 body

/-- A method name followed by the path without parentheses. -/
def commandMatches (method path : Nat) (named : Option Nat) (rest : List Token) : Bool :=
  named == some method &&
    match rest with
    | .literal text _ :: after => text == path && !extended after
    | .label .path :: .literal text _ :: after => text == path && !extended after
    | _ => false

/-- Whether some declaration in the span names both the path and the method.
`head` is the method named by the previous token. -/
def anchorFrom (labelledOnly : Bool) (method path : Nat) :
    (head : Option Nat) → List Token → Bool
  | _, [] => false
  | head, .opener :: rest =>
    groupMatches labelledOnly method path head rest ||
      anchorFrom labelledOnly method path none rest
  | _, .word named :: rest =>
    (!labelledOnly && commandMatches method path named rest) ||
      anchorFrom labelledOnly method path named rest
  | _, _ :: rest => anchorFrom labelledOnly method path none rest

/-- The operation anchor for a tokenized span. -/
def anchorMatches (labelledOnly : Bool) (method path : Nat) (tokens : List Token) : Bool :=
  anchorFrom labelledOnly method path none tokens

/-! ## The path and the method must both be there -/

/-- The path literal occurs in the tokens. -/
def hasPath (path : Nat) (tokens : List Token) : Prop :=
  ∃ named, Token.literal path named ∈ tokens

/-- A word or literal naming the method occurs in the tokens. -/
def hasMethod (method : Nat) (tokens : List Token) : Prop :=
  Token.word (some method) ∈ tokens ∨ ∃ text, Token.literal text (some method) ∈ tokens

theorem hasPath_cons {path : Nat} {token : Token} {rest : List Token}
    (h : hasPath path rest) : hasPath path (token :: rest) := by
  obtain ⟨named, hmem⟩ := h
  exact ⟨named, List.mem_cons_of_mem _ hmem⟩

theorem hasMethod_cons {method : Nat} {token : Token} {rest : List Token}
    (h : hasMethod method rest) : hasMethod method (token :: rest) := by
  rcases h with h | ⟨text, h⟩
  · exact .inl (List.mem_cons_of_mem _ h)
  · exact .inr ⟨text, List.mem_cons_of_mem _ h⟩

theorem pathArgument_hasPath (path : Nat) (tokens : List Token) :
    ∀ (fresh : Bool) (depth : Nat), pathArgument path fresh depth tokens = true →
      hasPath path tokens := by
  induction tokens with
  | nil => intro fresh depth h; simp [pathArgument] at h
  | cons token rest ih =>
    intro fresh depth h
    cases token with
    | literal text named =>
      cases depth with
      | zero =>
        simp only [pathArgument, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq] at h
        rcases h with ⟨⟨_, heq⟩, _⟩ | h
        · subst heq; exact ⟨named, List.mem_cons_self⟩
        · exact hasPath_cons (ih _ _ h)
      | succ depth => simp only [pathArgument] at h; exact hasPath_cons (ih _ _ h)
    | _ =>
      cases depth <;> simp only [pathArgument, Bool.false_eq_true] at h <;>
        exact hasPath_cons (ih _ _ h)

theorem methodArgument_hasMethod (labelledOnly : Bool) (method : Nat) (tokens : List Token) :
    ∀ (position : Position) (depth : Nat),
      methodArgument labelledOnly method position depth tokens = true →
        hasMethod method tokens := by
  induction tokens with
  | nil => intro position depth h; simp [methodArgument] at h
  | cons token rest ih =>
    intro position depth h
    cases depth with
    | succ depth =>
      cases token <;> simp only [methodArgument] at h <;> exact hasMethod_cons (ih _ _ h)
    | zero =>
      cases token with
      | word named =>
        simp only [methodArgument, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq] at h
        rcases h with ⟨⟨_, heq⟩, _⟩ | h
        · subst heq; exact .inl List.mem_cons_self
        · exact hasMethod_cons (ih _ _ h)
      | literal text named =>
        simp only [methodArgument, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq] at h
        rcases h with ⟨⟨_, heq⟩, _⟩ | h
        · subst heq; exact .inr ⟨text, List.mem_cons_self⟩
        · exact hasMethod_cons (ih _ _ h)
      | comma => simp only [methodArgument] at h; exact hasMethod_cons (ih _ _ h)
      | join => simp only [methodArgument] at h; exact hasMethod_cons (ih _ _ h)
      | symbol => simp only [methodArgument] at h; exact hasMethod_cons (ih _ _ h)
      | _ =>
        simp only [methodArgument] at h
        split at h
        · exact hasMethod_cons (ih _ _ h)
        · first
          | exact hasMethod_cons (ih _ _ h)
          | simp at h

theorem commandMatches_spec {method path : Nat} {named : Option Nat} {rest : List Token}
    (h : commandMatches method path named rest = true) :
    named = some method ∧ hasPath path rest := by
  simp only [commandMatches, Bool.and_eq_true, beq_iff_eq] at h
  obtain ⟨hnamed, h⟩ := h
  refine ⟨hnamed, ?_⟩
  split at h
  · simp only [Bool.and_eq_true, beq_iff_eq] at h
    rw [← h.1]; exact ⟨_, List.mem_cons_self⟩
  · simp only [Bool.and_eq_true, beq_iff_eq] at h
    rw [← h.1]; exact ⟨_, List.mem_cons_of_mem _ List.mem_cons_self⟩
  · simp at h

theorem anchorFrom_spec (labelledOnly : Bool) (method path : Nat) (tokens : List Token) :
    ∀ head, anchorFrom labelledOnly method path head tokens = true →
      hasPath path tokens ∧ (head = some method ∨ hasMethod method tokens) := by
  induction tokens with
  | nil => intro head h; simp [anchorFrom] at h
  | cons token rest ih =>
    intro head h
    have later : ∀ {named : Option Nat},
        anchorFrom labelledOnly method path named rest = true →
          (named = some method → hasMethod method (token :: rest)) →
          hasPath path (token :: rest) ∧
            (head = some method ∨ hasMethod method (token :: rest)) := by
      intro named h hnamed
      obtain ⟨hpath, hmethod⟩ := ih _ h
      refine ⟨hasPath_cons hpath, .inr ?_⟩
      exact hmethod.elim hnamed hasMethod_cons
    cases token with
    | opener =>
      simp only [anchorFrom, Bool.or_eq_true] at h
      rcases h with h | h
      · simp only [groupMatches, Bool.and_eq_true] at h
        refine ⟨hasPath_cons (pathArgument_hasPath _ _ _ _ h.1), ?_⟩
        cases head with
        | some named =>
          have hhead := h.2
          simp only [Bool.and_eq_true, beq_iff_eq] at hhead
          exact .inl (by rw [hhead.2])
        | none => exact .inr (hasMethod_cons (methodArgument_hasMethod _ _ _ _ _ h.2))
      · exact later h (by simp)
    | word named =>
      simp only [anchorFrom, Bool.or_eq_true, Bool.and_eq_true] at h
      rcases h with ⟨_, h⟩ | h
      · obtain ⟨hnamed, hpath⟩ := commandMatches_spec h
        exact ⟨hasPath_cons hpath, .inr (.inl (hnamed ▸ List.mem_cons_self))⟩
      · exact later h (fun hnamed => .inl (hnamed ▸ List.mem_cons_self))
    | _ => simp only [anchorFrom] at h; exact later h (by simp)

/-- An anchored span contains the path as a string literal. -/
theorem anchor_needs_path (labelledOnly : Bool) (method path : Nat) (tokens : List Token)
    (h : anchorMatches labelledOnly method path tokens = true) : hasPath path tokens :=
  (anchorFrom_spec labelledOnly method path tokens none h).1

/-- An anchored span names the method. -/
theorem anchor_needs_method (labelledOnly : Bool) (method path : Nat) (tokens : List Token)
    (h : anchorMatches labelledOnly method path tokens = true) : hasMethod method tokens :=
  (anchorFrom_spec labelledOnly method path tokens none h).2.resolve_left (by simp)

/-- A group headed by one method never anchors another, whatever its arguments
say: `post("/nodes", [get])` is not `GET /nodes`. -/
theorem other_method_head_never_matches (labelledOnly : Bool) (method path named : Nat)
    (body : List Token) (h : named ≠ method) :
    groupMatches labelledOnly method path (some named) body = false := by
  simp [groupMatches, h]

/-! ## The declarations of issue #185

`GET` is method 1, `POST` is method 2, `"/nodes"` is text 1. -/

/-- `get "/nodes", to: "nodes#index"` (Rails, Phoenix). -/
theorem command_form :
    anchorMatches false 1 1
      [.word (some 1), .literal 1 none, .comma, .label .other, .literal 2 none] = true := by
  decide

/-- `router.get("/nodes", listNodes)` (Zig, Ktor, Laravel, ASP.NET). -/
theorem call_form :
    anchorMatches false 1 1
      [.word none, .join, .word (some 1), .opener, .literal 1 none, .comma, .word none,
        .closer] = true := by
  decide

/-- `@http.get(path: "/nodes")` (Blood). -/
theorem labelled_path_form :
    anchorMatches false 1 1
      [.symbol, .word none, .join, .word (some 1), .opener, .label .path, .literal 1 none,
        .closer] = true := by
  decide

/-- `@RequestMapping(value = "/nodes", method = RequestMethod.GET)` (Spring). -/
theorem labelled_method_form :
    anchorMatches false 1 1
      [.symbol, .word none, .opener, .label .path, .literal 1 none, .comma, .label .method,
        .word none, .join, .word (some 1), .closer] = true := by
  decide

/-- `{"/nodes", node_handler, [get]}` (Erlang). -/
theorem tuple_form :
    anchorMatches false 1 1
      [.opener, .literal 1 none, .comma, .word none, .comma, .opener, .word (some 1), .closer,
        .closer] = true := by
  decide

/-- `@app.route("/nodes", methods=["GET"])` (Flask), under the Python rule. -/
theorem flask_form :
    anchorMatches true 1 1
      [.symbol, .word none, .join, .word none, .opener, .literal 1 none, .comma, .label .method,
        .opener, .literal 3 (some 1), .closer, .closer] = true := by
  decide

/-- `get "/other"` then `post "/nodes"` does not anchor `GET /nodes`. -/
theorem declarations_do_not_mix :
    anchorMatches false 1 1
      [.word (some 1), .literal 2 none, .word (some 2), .literal 1 none] = false := by
  decide

/-- `route("/nodes", get)` and `route("/nodes", Handler.get)`: a handler
called `get` is not a method. -/
theorem handler_name_is_not_a_method :
    anchorMatches false 1 1
        [.word none, .opener, .literal 1 none, .comma, .word (some 1), .closer] = false ∧
      anchorMatches false 1 1
        [.word none, .opener, .literal 1 none, .comma, .word none, .join, .word (some 1),
          .closer] = false := by
  decide

/-- `get("/nodes" + suffix)` declares some longer path. -/
theorem concatenated_path_is_refused :
    anchorMatches false 1 1
      [.word (some 1), .opener, .literal 1 none, .join, .word none, .closer] = false := by
  decide

/-- `path("nodes", views.list_nodes)` (Django) names no method. -/
theorem no_method_is_refused :
    anchorMatches false 1 1
      [.word none, .opener, .literal 1 none, .comma, .word none, .join, .word none,
        .closer] = false := by
  decide

end Nasca.RouteAnchor
