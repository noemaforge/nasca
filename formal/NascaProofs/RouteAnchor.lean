/-!
# RouteAnchor: route declarations in languages without an adapter

Models `src/core/route_anchor.rs` (issues #185 and #191). `register-route` cites a route
declaration, and the citation anchors the operation only when one declaration
names both the path and the method.

The Rust lexer turns the comment-stripped span into `Token`s. A string literal
carries an opaque id for its text, and a word or literal that spells an HTTP
method (`get`, `GET`, `GetMapping`, `MapGet`, `HttpGet`) carries that method's
id. Spelling and lexing stay in Rust.

A declaration has one of three forms:

* **head form**: the method name is applied to the path, as in
  `get "/nodes"`, `router.get("/nodes", h)` or `@GetMapping(value = "/nodes")`;
* **argument form**: a group whose head is not itself a method name holds the
  path and lists the method, as in `(value = "/nodes", method = Method.GET)`
  or `{"/nodes", handler, [get]}`;
* **enum form**: the method is a short enum case before the path, and more
  follows, as in `b.add(.Get, "/nodes", 1)`.

The path may also be an item of a list of string literals, as in Spring's
`@GetMapping({"/nodes", "/nodes/"})`, which declares each of them.

A method name with something before it that makes it a call on a value, as in
`client.get("/nodes")`, `n = get("/nodes")` or `new HttpGet("/nodes")`, needs a
sign that it declares a route: a further argument, a block, or a decorator.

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
  /-- `(` or `[`, or `{` (`brace`). -/
  | opener (brace : Bool)
  /-- `)`, `]` or `}`. -/
  | closer
  | comma
  /-- An operator that builds a longer string: `+`, `%`, `|`, ... -/
  | join
  /-- What joins a name to its owner: `.`, `::`, `->`, or the pipe `|>`. -/
  | scope
  /-- `@`, or the `#` of a PHP `#[`, before an annotation. -/
  | decorator
  /-- `do`. -/
  | block
  /-- `->` when not joining a receiver to a member (Gleam pattern arms). -/
  | arrow
  /-- Django `require_http_methods` wrapper callee. -/
  | httpMethods
  /-- A keyword that takes an expression: `if`, `while`, `new`, `return`, ... -/
  | keyword
  /-- Any other symbol. -/
  | symbol
  deriving DecidableEq, Repr

/-- Whether the text after a literal extends it, so that the literal alone is
not the path. -/
def extended : List Token → Bool
  | .join :: _ => true
  | .scope :: _ => true
  | .literal _ _ :: _ => true
  | _ => false

/-- Whether an argument ends here. -/
def ends : List Token → Bool
  | .comma :: _ => true
  | .closer :: _ => true
  | _ => false

/-- The tokens after the closer of the current group. -/
def afterGroup : (depth : Nat) → List Token → List Token
  | _, [] => []
  | depth, .opener _ :: rest => afterGroup (depth + 1) rest
  | 0, .closer :: rest => rest
  | depth + 1, .closer :: rest => afterGroup depth rest
  | depth, _ :: rest => afterGroup depth rest

/-- Where a group's arguments stand while looking for the path. -/
inductive Slot where
  /-- At the first argument. -/
  | first
  /-- After a path label. -/
  | path
  /-- Inside the value of a label. -/
  | labelled
  /-- At a later argument, when every earlier one had a label. -/
  | next
  /-- After an argument without a label. -/
  | closed
  deriving DecidableEq, Repr

/-- The slot after a token that is neither a label nor a comma. -/
def Slot.fill : Slot → Slot
  | .path | .labelled => .labelled
  | _ => .closed

/-- Whether a list, read from its first item, holds only string literals, one of
them the path, and is a whole argument. `found` says that an earlier item was
the path. -/
def listsPath (path : Nat) : (found : Bool) → List Token → Bool
  | found, .literal text _ :: .comma :: rest => listsPath path (found || text == path) rest
  | found, .literal text _ :: .closer :: rest => (found || text == path) && ends rest
  -- After a trailing comma.
  | found, .closer :: rest => found && ends rest
  | _, _ => false

/-- Whether a group's arguments include the path: as the first argument, or
under a path label that no argument without a label precedes. There it may
stand alone or in a list. `depth` counts nested groups, which are otherwise
skipped. -/
def pathArgument (path : Nat) : Slot → (depth : Nat) → List Token → Bool
  | _, _, [] => false
  | slot, depth, .opener _ :: rest =>
    (depth == 0 && (slot == .first || slot == .path) && listsPath path false rest) ||
      pathArgument path slot.fill (depth + 1) rest
  | _, 0, .closer :: _ => false
  | slot, depth + 1, .closer :: rest => pathArgument path slot depth rest
  | slot, depth + 1, _ :: rest => pathArgument path slot (depth + 1) rest
  | slot, 0, .label kind :: rest =>
    pathArgument path
      (if slot == .closed then .closed
        else if kind == .path && slot != .labelled then .path else .labelled) 0 rest
  | slot, 0, .comma :: rest =>
    pathArgument path (if slot == .labelled then .next else .closed) 0 rest
  | slot, 0, .literal text _ :: rest =>
    ((slot == .first || slot == .path) && text == path && !extended rest) ||
      pathArgument path slot.fill 0 rest
  | slot, 0, _ :: rest => pathArgument path slot.fill 0 rest

/-- How much of an argument or list item has been read. -/
inductive Phase where
  | start
  /-- After `Name`, which may be qualified further. -/
  | name
  /-- After `Name.`. -/
  | scoped
  /-- The value is not a plain name or literal. -/
  | spent
  deriving DecidableEq, Repr

/-- Position while looking for the method among a group's arguments. -/
structure Position where
  phase : Phase
  /-- Under a method label. -/
  labelled : Bool
  /-- Inside a list that is itself an argument. -/
  inList : Bool
  deriving DecidableEq, Repr

/-- The start of a group. -/
def groupStart : Position := ⟨.start, false, false⟩

/-- Whether a word or literal at this position names the method. A name
outside a method label counts only as a whole item of a list, so that a
handler called `get` is not a method. -/
def names (labelledOnly isWord : Bool) (position : Position) : Bool :=
  if position.labelled then position.phase == .start || (isWord && position.phase == .scoped)
  else !labelledOnly && isWord && position.inList && position.phase == .start

/-- Whether the value ends after the method: nothing else in the argument, and
nothing after the list that holds it. -/
def valueEnds (position : Position) (rest : List Token) : Bool :=
  ends rest && (!position.inList || ends (afterGroup 0 rest))

def nameNext : Phase → Phase
  | .start | .scoped => .name
  | _ => .spent

def scopeNext : Phase → Phase
  | .start | .name => .scoped
  | _ => .spent

/-- Whether a group's arguments name the method: the value of a method label
is a name, a qualified name or a literal, or a list of them. -/
def methodArgument (labelledOnly : Bool) (method : Nat) :
    Position → (depth : Nat) → List Token → Bool
  | _, _, [] => false
  | position, depth + 1, .opener _ :: rest =>
    methodArgument labelledOnly method position (depth + 2) rest
  | position, depth + 1, .closer :: rest =>
    methodArgument labelledOnly method position depth rest
  | position, depth + 1, _ :: rest =>
    methodArgument labelledOnly method position (depth + 1) rest
  | position, 0, .opener _ :: rest =>
    if position.phase == .start && !position.inList then
      methodArgument labelledOnly method { position with inList := true } 0 rest
    else
      methodArgument labelledOnly method { position with phase := .spent } 1 rest
  | position, 0, .closer :: rest =>
    if position.inList then
      methodArgument labelledOnly method ⟨.spent, false, false⟩ 0 rest
    else false
  | position, 0, .comma :: rest =>
    methodArgument labelledOnly method
      ⟨.start, position.labelled && position.inList, position.inList⟩ 0 rest
  | position, 0, .label kind :: rest =>
    if kind == .method && position.phase == .start && !position.inList then
      methodArgument labelledOnly method ⟨.start, true, false⟩ 0 rest
    else
      methodArgument labelledOnly method { position with phase := .spent } 0 rest
  | position, 0, .word named :: rest =>
    (names labelledOnly true position && named == some method && valueEnds position rest) ||
      methodArgument labelledOnly method { position with phase := nameNext position.phase } 0 rest
  | position, 0, .literal _ named :: rest =>
    (names labelledOnly false position && named == some method && valueEnds position rest) ||
      methodArgument labelledOnly method { position with phase := .spent } 0 rest
  | position, 0, .scope :: rest =>
    methodArgument labelledOnly method { position with phase := scopeNext position.phase } 0 rest
  | position, 0, _ :: rest =>
    methodArgument labelledOnly method { position with phase := .spent } 0 rest

/-- Whether a group has another argument besides its first. A trailing comma
adds none. -/
def furtherArgument : (depth : Nat) → List Token → Bool
  | _, [] => false
  | depth, .opener _ :: rest => furtherArgument (depth + 1) rest
  | 0, .closer :: _ => false
  | depth + 1, .closer :: rest => furtherArgument depth rest
  | 0, .comma :: rest => !(rest.isEmpty || ends rest) || furtherArgument 0 rest
  | depth, _ :: rest => furtherArgument depth rest

/-- Whether a block starts here: `{` or `do`. -/
def opensBlock : List Token → Bool
  | .opener brace :: _ => brace
  | .block :: _ => true
  | _ => false

/-- The previous token, as far as it matters to a name. -/
inductive Before where
  /-- `@` or `#`, or the `[` of `#[`. -/
  | decorator
  /-- `.`, `::`, `->`. -/
  | scope
  /-- Something else that takes the name's value: a label, an operator, or a
  keyword. -/
  | value
  | other
  deriving DecidableEq, Repr

/-- What precedes a token of the span. -/
structure Context where
  before : Before
  /-- The method that the previous token names. -/
  head : Option Nat
  /-- That name is a call on a value or part of an expression. -/
  bound : Bool
  /-- The current qualified name follows a decorator. -/
  decorated : Bool
  /-- A keyword was read, so that the next block may belong to it. -/
  keyword : Bool
  deriving DecidableEq, Repr

def spanStart : Context := ⟨.other, none, false, false, false⟩

/-- The context after a token. -/
def Context.after (context : Context) : Token → Context
  | .word named =>
    { context with
      before := .other
      head := named
      bound := context.before == .scope || context.before == .value
      decorated := context.decorated &&
        (context.before == .scope || context.before == .decorator) }
  | .scope => { context with before := .scope, head := none }
  | .decorator => ⟨.decorator, none, false, true, context.keyword⟩
  | .opener brace =>
    let decorated := context.before == .decorator
    ⟨if decorated then .decorator else .other, none, false, decorated, context.keyword && !brace⟩
  | .label _ | .join => ⟨.value, none, false, false, context.keyword⟩
  | .keyword => ⟨.value, none, false, false, true⟩
  | .block => ⟨.other, none, false, false, false⟩
  | _ => ⟨.other, none, false, false, context.keyword⟩

/-- Whether a block that starts at `rest` belongs to the call before it. -/
def Context.ownsBlock (context : Context) (rest : List Token) : Bool :=
  !context.keyword && opensBlock rest

/-- Whether the next argument starts with a string literal. -/
def literalNext : List Token → Bool
  | .comma :: .literal _ _ :: _ => true
  | _ => false

/-- Whether a group starts with the method as an enum case and then the path, and
goes on as a declaration does: `b.add(.Get, "/nodes", 0)` or
`app.on(.GET, "/nodes") { ... }`. A second literal after the path may be more of
the path, as in `app.on(.GET, "/users", ":id") { ... }`, so it refuses. A
qualified name does not count, because Spring Security's
`requestMatchers(HttpMethod.GET, "/nodes", ...)` declares no route. A client's
`client.request(.GET, "/nodes", headers)` cannot be told apart and anchors, like
`client.get("/nodes", headers)` in the head form. -/
def enumForm (method path : Nat) (context : Context) : List Token → Bool
  | .scope :: .word named :: .comma :: .literal text _ :: rest =>
    named == some method && text == path && !extended rest && !literalNext rest &&
      (furtherArgument 0 rest || context.ownsBlock (afterGroup 0 rest))
  | _ => false

/-- A group, given what precedes it. -/
def groupMatches (labelledOnly : Bool) (method path : Nat) (context : Context)
    (body : List Token) : Bool :=
  (pathArgument path .first 0 body &&
    match context.head with
    | some named =>
      !labelledOnly && named == method &&
        (!context.bound || context.decorated || furtherArgument 0 body ||
          context.ownsBlock (afterGroup 0 body))
    | none => methodArgument labelledOnly method groupStart 0 body) ||
  (!labelledOnly && context.head == none && enumForm method path context body)

/-- Whether something after the path of a call without parentheses shows that
it declares a route. -/
def commandDeclares (context : Context) (after : List Token) : Bool :=
  !context.bound || context.ownsBlock after ||
    match after with
    | .comma :: rest => !rest.isEmpty
    | .opener brace :: _ => !brace
    | _ => false

/-- A method name followed by the path without parentheses. `context` is the
one after the name. -/
def commandMatches (method path : Nat) (context : Context) (rest : List Token) : Bool :=
  context.head == some method &&
    match rest with
    | .literal text _ :: after => text == path && !extended after && commandDeclares context after
    | .label .path :: .literal text _ :: after =>
      text == path && !extended after && commandDeclares context after
    | _ => false

/-- Whether some declaration in the span names both the path and the method. -/
def anchorFrom (labelledOnly : Bool) (method path : Nat) : Context → List Token → Bool
  | _, [] => false
  | context, token :: rest =>
    (match token with
      | .opener _ => groupMatches labelledOnly method path context rest
      | .word _ => !labelledOnly && commandMatches method path (context.after token) rest
      | _ => false) ||
      anchorFrom labelledOnly method path (context.after token) rest

/-- The operation anchor for a tokenized span. -/
def anchorMatches (labelledOnly : Bool) (method path : Nat) (tokens : List Token) : Bool :=
  anchorFrom labelledOnly method path spanStart tokens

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

theorem listsPath_hasPath (path : Nat) (tokens : List Token) (found : Bool) :
    listsPath path found tokens = true → found = true ∨ hasPath path tokens := by
  fun_induction listsPath path found tokens with
  | case1 found text named rest ih =>
    intro h
    rcases ih h with h | h
    · simp only [Bool.or_eq_true, beq_iff_eq] at h
      rcases h with h | rfl
      · exact .inl h
      · exact .inr ⟨named, List.mem_cons_self⟩
    · exact .inr (hasPath_cons (hasPath_cons h))
  | case2 found text named rest =>
    intro h
    simp only [Bool.and_eq_true, Bool.or_eq_true, beq_iff_eq] at h
    rcases h.1 with h | rfl
    · exact .inl h
    · exact .inr ⟨named, List.mem_cons_self⟩
  | case3 found rest => intro h; simp only [Bool.and_eq_true] at h; exact .inl h.1
  | case4 => simp

/-- A list that holds anything but whole string literals declares no path. -/
theorem list_of_other_items_is_refused (path : Nat) (found : Bool) (token : Token)
    (rest : List Token) (h : ∀ text named, token ≠ .literal text named) (hc : token ≠ .closer) :
    listsPath path found (token :: rest) = false := by
  cases token <;> simp_all [listsPath]

theorem pathArgument_hasPath (path : Nat) (tokens : List Token) :
    ∀ (slot : Slot) (depth : Nat), pathArgument path slot depth tokens = true →
      hasPath path tokens := by
  induction tokens with
  | nil => intro slot depth h; simp [pathArgument] at h
  | cons token rest ih =>
    intro slot depth h
    cases token with
    | literal text named =>
      cases depth with
      | zero =>
        simp only [pathArgument, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq] at h
        rcases h with ⟨⟨_, heq⟩, _⟩ | h
        · subst heq; exact ⟨named, List.mem_cons_self⟩
        · exact hasPath_cons (ih _ _ h)
      | succ depth => simp only [pathArgument] at h; exact hasPath_cons (ih _ _ h)
    | opener brace =>
      simp only [pathArgument, Bool.or_eq_true, Bool.and_eq_true] at h
      rcases h with ⟨_, h⟩ | h
      · exact hasPath_cons ((listsPath_hasPath path rest false h).resolve_left (by simp))
      · exact hasPath_cons (ih _ _ h)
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
      | opener | closer | label =>
        simp only [methodArgument] at h
        split at h
        · exact hasMethod_cons (ih _ _ h)
        · first
          | exact hasMethod_cons (ih _ _ h)
          | simp at h
      | _ => simp only [methodArgument] at h; exact hasMethod_cons (ih _ _ h)

theorem commandMatches_spec {method path : Nat} {context : Context} {rest : List Token}
    (h : commandMatches method path context rest = true) :
    context.head = some method ∧ hasPath path rest := by
  simp only [commandMatches, Bool.and_eq_true, beq_iff_eq] at h
  obtain ⟨hnamed, h⟩ := h
  refine ⟨hnamed, ?_⟩
  split at h
  · simp only [Bool.and_eq_true, beq_iff_eq] at h
    rw [← h.1.1]; exact ⟨_, List.mem_cons_self⟩
  · simp only [Bool.and_eq_true, beq_iff_eq] at h
    rw [← h.1.1]; exact ⟨_, List.mem_cons_of_mem _ List.mem_cons_self⟩
  · simp at h

/-- Only a word that names a method leaves a head. -/
theorem after_head {context : Context} {token : Token} {method : Nat}
    (h : (context.after token).head = some method) : token = .word (some method) := by
  cases token <;> simp_all [Context.after]

/-- The enum form has the method, then the path, then a sign of a declaration. -/
theorem enumForm_iff {method path : Nat} {context : Context} {body : List Token} :
    enumForm method path context body = true ↔
      ∃ named rest, body = .scope :: .word (some method) :: .comma :: .literal path named :: rest ∧
        extended rest = false ∧ literalNext rest = false ∧
        (furtherArgument 0 rest = true ∨ context.ownsBlock (afterGroup 0 rest) = true) := by
  constructor
  · intro h
    unfold enumForm at h
    split at h
    · rename_i named text literalMethod rest
      simp only [Bool.and_eq_true, beq_iff_eq, Bool.not_eq_true', Bool.or_eq_true] at h
      obtain ⟨⟨⟨⟨rfl, rfl⟩, hext⟩, hnext⟩, hdeclares⟩ := h
      exact ⟨literalMethod, rest, rfl, hext, hnext, hdeclares⟩
    · cases h
  · rintro ⟨named, rest, rfl, hext, hnext, hdeclares⟩
    simp [enumForm, hext, hnext, hdeclares]

theorem enumForm_spec {method path : Nat} {context : Context} {body : List Token}
    (h : enumForm method path context body = true) : hasPath path body ∧ hasMethod method body := by
  obtain ⟨named, rest, rfl, _⟩ := enumForm_iff.mp h
  exact ⟨⟨named, by simp⟩, .inl (by simp)⟩

theorem anchorFrom_spec (labelledOnly : Bool) (method path : Nat) (tokens : List Token) :
    ∀ context, anchorFrom labelledOnly method path context tokens = true →
      hasPath path tokens ∧ (context.head = some method ∨ hasMethod method tokens) := by
  induction tokens with
  | nil => intro context h; simp [anchorFrom] at h
  | cons token rest ih =>
    intro context h
    simp only [anchorFrom, Bool.or_eq_true] at h
    rcases h with h | h
    · cases token with
      | opener brace =>
        simp only [groupMatches, Bool.or_eq_true, Bool.and_eq_true] at h
        rcases h with h | h
        · refine ⟨hasPath_cons (pathArgument_hasPath _ _ _ _ h.1), ?_⟩
          cases hhead : context.head with
          | some named =>
            have hnamed := h.2
            simp only [hhead, Bool.and_eq_true, beq_iff_eq] at hnamed
            exact .inl (by rw [hnamed.1.2])
          | none =>
            have hmethod := h.2
            rw [hhead] at hmethod
            exact .inr (hasMethod_cons (methodArgument_hasMethod _ _ _ _ _ hmethod))
        · obtain ⟨hpath, hmethod⟩ := enumForm_spec h.2
          exact ⟨hasPath_cons hpath, .inr (hasMethod_cons hmethod)⟩
      | word named =>
        simp only [Bool.and_eq_true] at h
        obtain ⟨hnamed, hpath⟩ := commandMatches_spec h.2
        exact ⟨hasPath_cons hpath, .inr (.inl (after_head hnamed ▸ List.mem_cons_self))⟩
      | _ => simp at h
    · obtain ⟨hpath, hmethod⟩ := ih _ h
      refine ⟨hasPath_cons hpath, .inr ?_⟩
      exact hmethod.elim (fun hnamed => .inl (after_head hnamed ▸ List.mem_cons_self))
        hasMethod_cons

/-- An anchored span contains the path as a string literal. -/
theorem anchor_needs_path (labelledOnly : Bool) (method path : Nat) (tokens : List Token)
    (h : anchorMatches labelledOnly method path tokens = true) : hasPath path tokens :=
  (anchorFrom_spec labelledOnly method path tokens spanStart h).1

/-- An anchored span names the method. -/
theorem anchor_needs_method (labelledOnly : Bool) (method path : Nat) (tokens : List Token)
    (h : anchorMatches labelledOnly method path tokens = true) : hasMethod method tokens :=
  (anchorFrom_spec labelledOnly method path tokens spanStart h).2.resolve_left (by simp [spanStart])

/-- A group headed by one method never anchors another, whatever its arguments
say: `post("/nodes", [get])` is not `GET /nodes`. -/
theorem other_method_head_never_matches (labelledOnly : Bool) (method path named : Nat)
    (context : Context) (body : List Token) (hhead : context.head = some named)
    (h : named ≠ method) : groupMatches labelledOnly method path context body = false := by
  simp [groupMatches, hhead, h]

/-- After an argument without a label no label makes a path. -/
theorem closed_slot_never_matches (path : Nat) (tokens : List Token) :
    ∀ depth, pathArgument path .closed depth tokens = false := by
  induction tokens with
  | nil => intro depth; rfl
  | cons token rest ih =>
    intro depth
    cases depth <;> cases token <;> simp [pathArgument, Slot.fill, ih]

/-- A first argument that is another literal settles the question:
`post("/login", path = "/nodes")` is not `/nodes`. -/
theorem first_literal_is_the_path (path text : Nat) (named : Option Nat) (rest : List Token)
    (h : text ≠ path) : pathArgument path .first 0 (.literal text named :: rest) = false := by
  simp [pathArgument, Slot.fill, closed_slot_never_matches, h]

/-- A call on a value, such as `client.get("/nodes")`, matches only with a
decorator, a further argument, or a block of its own. -/
theorem bound_call_needs_declaration {labelledOnly : Bool} {method path named : Nat}
    {context : Context} {body : List Token} (hhead : context.head = some named)
    (hbound : context.bound = true)
    (h : groupMatches labelledOnly method path context body = true) :
    context.decorated = true ∨ furtherArgument 0 body = true ∨
      context.ownsBlock (afterGroup 0 body) = true := by
  simp only [groupMatches, hhead, hbound, Bool.and_eq_true, Bool.or_eq_true] at h
  rcases h with h | h
  · simpa [or_assoc] using h.2.2
  · simp at h

/-- A value that is already more than a name does not name the method. -/
theorem spent_value_names_nothing (labelledOnly isWord : Bool) (position : Position)
    (h : position.phase = .spent) : names labelledOnly isWord position = false := by
  simp [names, h]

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
      [.word none, .scope, .word (some 1), .opener false, .literal 1 none, .comma,
        .word none, .closer] = true := by
  decide

/-- `@http.get(path: "/nodes")` (Blood). -/
theorem labelled_path_form :
    anchorMatches false 1 1
      [.decorator, .word none, .scope, .word (some 1), .opener false, .label .path, .literal 1 none,
        .closer] = true := by
  decide

/-- `@RequestMapping(value = "/nodes", method = RequestMethod.GET)` (Spring). -/
theorem labelled_method_form :
    anchorMatches false 1 1
      [.decorator, .word none, .opener false, .label .path, .literal 1 none, .comma, .label .method,
        .word none, .scope, .word (some 1), .closer] = true := by
  decide

/-- `@GetMapping({"/nodes", "/nodes/"})`, `@GetMapping(value = ["/nodes"])` and
`@RequestMapping(value = {"/nodes"}, method = GET)` (Spring). -/
theorem path_list_form :
    anchorMatches false 1 1
        [.decorator, .word (some 1), .opener false, .opener true, .literal 2 none, .comma,
          .literal 1 none, .closer, .closer] = true ∧
      anchorMatches false 1 1
        [.decorator, .word (some 1), .opener false, .label .path, .opener false, .literal 1 none,
          .closer, .closer] = true ∧
      anchorMatches false 1 1
        [.decorator, .word none, .opener false, .label .path, .opener true, .literal 1 none, .closer,
          .comma, .label .method, .word (some 1), .closer] = true := by
  decide

/-- `get({prefix + "/nodes"})`, `get({"/nodes" + x})`, `get(["/nodes"][i])` and
`get(produces = {"/nodes"})` do not. -/
theorem computed_path_list_is_refused :
    anchorMatches false 1 1
        [.word (some 1), .opener false, .opener true, .word none, .join, .literal 1 none, .closer,
          .closer] = false ∧
      anchorMatches false 1 1
        [.word (some 1), .opener false, .opener true, .literal 1 none, .join, .word none, .closer,
          .closer] = false ∧
      anchorMatches false 1 1
        [.word (some 1), .opener false, .opener false, .literal 1 none, .closer, .opener false,
          .word none, .closer, .closer] = false ∧
      anchorMatches false 1 1
        [.word (some 1), .opener false, .label .other, .opener true, .literal 1 none, .closer,
          .closer] = false := by
  decide

/-- `{"/nodes", node_handler, [get]}` (Erlang). -/
theorem tuple_form :
    anchorMatches false 1 1
      [.opener true, .literal 1 none, .comma, .word none, .comma, .opener false, .word (some 1), .closer,
        .closer] = true := by
  decide

/-- `@app.route("/nodes", methods=["GET"])` (Flask), under the Python rule. -/
theorem flask_form :
    anchorMatches true 1 1
      [.decorator, .word none, .scope, .word none, .opener false, .literal 1 none, .comma, .label .method,
        .opener false, .literal 3 (some 1), .closer, .closer] = true := by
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
        [.word none, .opener false, .literal 1 none, .comma, .word (some 1), .closer] = false ∧
      anchorMatches false 1 1
        [.word none, .opener false, .literal 1 none, .comma, .word none, .scope, .word (some 1),
          .closer] = false := by
  decide

/-- `get("/nodes" + suffix)` declares some longer path. -/
theorem concatenated_path_is_refused :
    anchorMatches false 1 1
      [.word (some 1), .opener false, .literal 1 none, .join, .word none, .closer] = false := by
  decide

/-- `path("nodes", views.list_nodes)` (Django) names no method. -/
theorem no_method_is_refused :
    anchorMatches false 1 1
      [.word none, .opener false, .literal 1 none, .comma, .word none, .scope, .word none,
        .closer] = false := by
  decide

/-- `client.get("/nodes")`, `n = get("/nodes")` and `new HttpGet("/nodes")` are
calls, and so is `if client.get("/nodes") {`. -/
theorem client_calls_are_refused :
    anchorMatches false 1 1
        [.word none, .scope, .word (some 1), .opener false, .literal 1 none, .closer] = false ∧
      anchorMatches false 1 1
        [.label .other, .word (some 1), .opener false, .literal 1 none, .closer] = false ∧
      anchorMatches false 1 1
        [.keyword, .word (some 1), .opener false, .literal 1 none, .closer] = false ∧
      anchorMatches false 1 1
        [.keyword, .word none, .scope, .word (some 1), .opener false, .literal 1 none, .closer,
          .opener true] = false := by
  decide

/-- `app.get("/nodes") {`, `app.get "/nodes" do` and `Dream.get "/nodes" (`. -/
theorem block_forms :
    anchorMatches false 1 1
        [.word none, .scope, .word (some 1), .opener false, .literal 1 none, .closer,
          .opener true] = true ∧
      anchorMatches false 1 1
        [.word none, .scope, .word (some 1), .literal 1 none, .block] = true ∧
      anchorMatches false 1 1
        [.word none, .scope, .word (some 1), .literal 1 none, .opener false] = true := by
  decide

/-- `post("/login", path = "/nodes")` does not declare `/nodes`. -/
theorem label_after_positional_is_refused :
    anchorMatches false 1 1
      [.word (some 1), .opener false, .literal 2 none, .comma, .label .path, .literal 1 none,
        .closer] = false := by
  decide

/-- `method: !get`, `method: post || get`, `methods=not "GET"` and
`methods: ["GET"] if x else ["POST"]` name no method. -/
theorem computed_method_is_refused :
    anchorMatches false 1 1
        [.word none, .opener false, .literal 1 none, .comma, .label .method, .symbol,
          .word (some 1), .closer] = false ∧
      anchorMatches false 1 1
        [.word none, .opener false, .literal 1 none, .comma, .label .method, .word (some 2), .join,
          .join, .word (some 1), .closer] = false ∧
      anchorMatches true 1 1
        [.word none, .opener false, .literal 1 none, .comma, .label .method, .keyword,
          .literal 3 (some 1), .closer] = false ∧
      anchorMatches true 1 1
        [.word none, .opener false, .literal 1 none, .comma, .label .method, .opener false,
          .literal 3 (some 1), .closer, .keyword, .word none, .word none, .opener false,
          .literal 4 (some 2), .closer, .closer] = false := by
  decide

/-! ## The enum case of issue #191 -/

/-- `b.add(.Get, "/nodes", 1)` (Blood) and `app.on(.GET, "/nodes") { ... }`
(Vapor). -/
theorem enum_case_form :
    anchorMatches false 1 1
        [.word none, .scope, .word none, .opener false, .scope, .word (some 1), .comma,
          .literal 1 none, .comma, .word none, .closer] = true ∧
      anchorMatches false 1 1
        [.word none, .scope, .word none, .opener false, .scope, .word (some 1), .comma,
          .literal 1 none, .closer, .opener true, .closer] = true := by
  decide

/-- Another method, another path, `client.send(.GET, "/nodes")` with nothing to
declare, a qualified name, `post(.Get, "/nodes", 1)`, and a path that goes on in
the next argument do not anchor. -/
theorem enum_case_near_misses :
    anchorMatches false 2 1
        [.word none, .opener false, .scope, .word (some 1), .comma, .literal 1 none, .comma,
          .word none, .closer] = false ∧
      anchorMatches false 1 1
        [.word none, .opener false, .scope, .word (some 1), .comma, .literal 2 none, .comma,
          .word none, .closer] = false ∧
      anchorMatches false 1 1
        [.word none, .scope, .word none, .opener false, .scope, .word (some 1), .comma,
          .literal 1 none, .closer] = false ∧
      anchorMatches false 1 1
        [.word none, .opener false, .word none, .scope, .word (some 1), .comma, .literal 1 none,
          .comma, .word none, .closer] = false ∧
      anchorMatches false 1 1
        [.word (some 2), .opener false, .scope, .word (some 1), .comma, .literal 1 none, .comma,
          .word none, .closer] = false ∧
      anchorMatches false 1 1
        [.word none, .scope, .word none, .opener false, .scope, .word (some 1), .comma,
          .literal 1 none, .comma, .literal 2 none, .closer, .opener true, .closer] = false := by
  decide

/-! ## Gleam segment-list pattern arms -/

/-- Consume a method name or a single-qualified method name (`http.Get`),
returning the remaining tokens. -/
def matchQualMethod (method : Nat) : List Token → Option (List Token)
  | .word none :: .scope :: .word named :: rest =>
    if named == some method then some rest else none
  | .word named :: rest => if named == some method then some rest else none
  | _ => none

/-- Match a Gleam list pattern of exact path segments against `segments`,
returning the tokens after the closing `]`. `some s` requires a literal with id
`s` and `none` requires a bare non-method identifier binding. -/
def matchSegments : List (Option Nat) → List Token → Option (List Token)
  | [], .closer :: rest => some rest
  | [none], .word none :: .closer :: rest => some rest
  | [none], .word none :: .comma :: .closer :: rest => some rest
  | [some s], .literal t _ :: .closer :: rest => if t == s then some rest else none
  | [some s], .literal t _ :: .comma :: .closer :: rest => if t == s then some rest else none
  | none :: m' :: ms', .word none :: .comma :: rest => matchSegments (m' :: ms') rest
  | some s :: m' :: ms', .literal t _ :: .comma :: rest =>
    if t == s then matchSegments (m' :: ms') rest else none
  | _, _ => none

/-- Whether a Gleam pattern arm starts here in method-first or path-first form
and ends with `->`. -/
def segmentArmAt (method : Nat) (segments : List (Option Nat)) (tokens : List Token) : Bool :=
  (match matchQualMethod method tokens with
    | some (.comma :: .opener false :: after) =>
      match matchSegments segments after with
      | some (.arrow :: _) => true
      | _ => false
    | _ => false) ||
  (match tokens with
    | .opener false :: after =>
      match matchSegments segments after with
      | some (.comma :: afterComma) =>
        match matchQualMethod method afterComma with
        | some (.arrow :: _) => true
        | _ => false
      | _ => false
    | _ => false)

/-- Whether a new pattern arm may start after `token`. -/
def afterForSeg : Token → Bool
  | .label _ | .join | .scope | .word _ | .literal _ _ => false
  | _ => true

def segmentAnchorFrom (method : Nat) (segments : List (Option Nat)) :
    Bool → List Token → Bool
  | _, [] => false
  | canStart, tokens@(t :: rest) =>
    (canStart && segmentArmAt method segments tokens) ||
      segmentAnchorFrom method segments (afterForSeg t) rest

/-- Whether a span contains a Gleam segment-list pattern arm matching `method`
and `segments`. -/
def segmentAnchorMatches (method : Nat) (segments : List (Option Nat))
    (tokens : List Token) : Bool :=
  segmentAnchorFrom method segments true tokens

/-- Every literal segment in `segments` appears as a literal token in `tokens`. -/
def hasSegments (segments : List (Option Nat)) (tokens : List Token) : Prop :=
  ∀ s, some s ∈ segments → hasPath s tokens

theorem matchQualMethod_spec {method : Nat} {tokens rest : List Token}
    (h : matchQualMethod method tokens = some rest) :
    hasMethod method tokens ∧ (∀ t, t ∈ rest → t ∈ tokens) := by
  cases tokens with
  | nil => simp [matchQualMethod] at h
  | cons a rest1 =>
    cases a with
    | word named =>
      cases named with
      | some m =>
        simp only [matchQualMethod] at h
        split at h
        · rename_i heq
          cases h
          have hm : m = method := Option.some.inj (beq_iff_eq.mp heq)
          subst hm
          exact ⟨.inl List.mem_cons_self, fun t ht => List.mem_cons_of_mem _ ht⟩
        · cases h
      | none =>
        cases rest1 with
        | nil => simp [matchQualMethod] at h
        | cons b rest2 =>
          cases b with
          | scope =>
            cases rest2 with
            | nil => simp [matchQualMethod] at h
            | cons c rest3 =>
              cases c with
              | word named2 =>
                simp only [matchQualMethod] at h
                split at h
                · rename_i heq
                  cases h
                  have hn : named2 = some method := beq_iff_eq.mp heq
                  subst hn
                  exact ⟨.inl (List.mem_cons_of_mem _ (List.mem_cons_of_mem _ List.mem_cons_self)),
                    fun t ht => List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (List.mem_cons_of_mem _ ht))⟩
                · cases h
              | _ => simp [matchQualMethod] at h
          | _ => simp [matchQualMethod] at h
    | _ => simp [matchQualMethod] at h

theorem matchSegments_spec (segments : List (Option Nat)) (tokens : List Token) :
    ∀ rest, matchSegments segments tokens = some rest →
      hasSegments segments tokens ∧ (∀ t, t ∈ rest → t ∈ tokens) := by
  fun_induction matchSegments segments tokens with
  | case1 rest =>
    intro out h; cases h
    exact ⟨(fun _ hs => nomatch hs), fun t ht => List.mem_cons_of_mem _ ht⟩
  | case2 rest =>
    intro out h; cases h
    exact ⟨fun _ hs => by simp at hs,
      fun t ht => List.mem_cons_of_mem _ (List.mem_cons_of_mem _ ht)⟩
  | case3 rest =>
    intro out h; cases h
    exact ⟨fun _ hs => by simp at hs,
      fun t ht => List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (List.mem_cons_of_mem _ ht))⟩
  | case4 s t named rest heq =>
    intro out h; cases h
    have hts : t = s := beq_iff_eq.mp heq; subst hts
    refine ⟨fun s' hs' => ?_,
      fun x hx => List.mem_cons_of_mem _ (List.mem_cons_of_mem _ hx)⟩
    simp only [List.mem_singleton, Option.some.injEq] at hs'; subst hs'
    exact ⟨named, List.mem_cons_self⟩
  | case5 => intro out h; cases h
  | case6 s t named rest heq =>
    intro out h; cases h
    have hts : t = s := beq_iff_eq.mp heq; subst hts
    refine ⟨fun s' hs' => ?_,
      fun x hx => List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (List.mem_cons_of_mem _ hx))⟩
    simp only [List.mem_singleton, Option.some.injEq] at hs'; subst hs'
    exact ⟨named, List.mem_cons_self⟩
  | case7 => intro out h; cases h
  | case8 m' ms' rest ih =>
    intro out h
    obtain ⟨hseg, hsub⟩ := ih out h
    refine ⟨fun s' hs' => ?_,
      fun x hx => List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (hsub x hx))⟩
    rcases List.mem_cons.mp hs' with hbad | hmem
    · cases hbad
    · exact hasPath_cons (hasPath_cons (hseg s' hmem))
  | case9 s m' ms' t named rest heq ih =>
    intro out h
    have hts : t = s := beq_iff_eq.mp heq; subst hts
    obtain ⟨hseg, hsub⟩ := ih out h
    refine ⟨fun s' hs' => ?_,
      fun x hx => List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (hsub x hx))⟩
    rcases List.mem_cons.mp hs' with hhead | hmem
    · cases Option.some.inj hhead; exact ⟨named, List.mem_cons_self⟩
    · exact hasPath_cons (hasPath_cons (hseg s' hmem))
  | case10 => intro out h; cases h
  | case11 => intro out h; cases h

theorem segmentArmAt_spec {method : Nat} {segments : List (Option Nat)} {tokens : List Token}
    (h : segmentArmAt method segments tokens = true) :
    hasMethod method tokens ∧ hasSegments segments tokens ∧ Token.arrow ∈ tokens := by
  unfold segmentArmAt at h
  simp only [Bool.or_eq_true] at h
  rcases h with h | h
  · split at h
    · rename_i after hq
      obtain ⟨hm, hqsub⟩ := matchQualMethod_spec hq
      split at h
      · rename_i tail hs
        obtain ⟨hseg, hssub⟩ := matchSegments_spec segments after _ hs
        refine ⟨hm, fun s hs' => ?_, ?_⟩
        · obtain ⟨n, hn⟩ := hseg s hs'
          exact ⟨n, hqsub _ (List.mem_cons_of_mem _ (List.mem_cons_of_mem _ hn))⟩
        · exact hqsub _ (List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (hssub _ List.mem_cons_self)))
      · cases h
    · cases h
  · split at h
    · rename_i after
      split at h
      · rename_i afterComma hs
        obtain ⟨hseg, hssub⟩ := matchSegments_spec segments after _ hs
        split at h
        · rename_i tail hq
          obtain ⟨hm, hqsub⟩ := matchQualMethod_spec hq
          refine ⟨?_, fun s hs' => hasPath_cons (hseg s hs'), ?_⟩
          · rcases hm with hm | ⟨x, hm⟩
            · exact .inl (List.mem_cons_of_mem _ (hssub _ (List.mem_cons_of_mem _ hm)))
            · exact .inr ⟨x, List.mem_cons_of_mem _ (hssub _ (List.mem_cons_of_mem _ hm))⟩
          · exact List.mem_cons_of_mem _ (hssub _ (List.mem_cons_of_mem _ (hqsub _ List.mem_cons_self)))
        · cases h
      · cases h
    · cases h

theorem segmentAnchorFrom_spec (method : Nat) (segments : List (Option Nat))
    (tokens : List Token) :
    ∀ canStart, segmentAnchorFrom method segments canStart tokens = true →
      hasMethod method tokens ∧ hasSegments segments tokens ∧ Token.arrow ∈ tokens := by
  induction tokens with
  | nil => intro canStart h; simp [segmentAnchorFrom] at h
  | cons t rest ih =>
    intro canStart h
    simp only [segmentAnchorFrom, Bool.or_eq_true, Bool.and_eq_true] at h
    rcases h with ⟨_, h⟩ | h
    · exact segmentArmAt_spec h
    · obtain ⟨hm, hseg, ha⟩ := ih _ h
      exact ⟨hasMethod_cons hm, fun s hs => hasPath_cons (hseg s hs), List.mem_cons_of_mem _ ha⟩

theorem segmentAnchor_needs_method {method : Nat} {segments : List (Option Nat)}
    {tokens : List Token} (h : segmentAnchorMatches method segments tokens = true) :
    hasMethod method tokens :=
  (segmentAnchorFrom_spec method segments tokens true h).1

theorem segmentAnchor_needs_arrow {method : Nat} {segments : List (Option Nat)}
    {tokens : List Token} (h : segmentAnchorMatches method segments tokens = true) :
    Token.arrow ∈ tokens :=
  (segmentAnchorFrom_spec method segments tokens true h).2.2

theorem segmentAnchor_needs_segments {method : Nat} {segments : List (Option Nat)}
    {tokens : List Token} (h : segmentAnchorMatches method segments tokens = true) :
    hasSegments segments tokens :=
  (segmentAnchorFrom_spec method segments tokens true h).2.1

theorem gleam_method_first_arm :
    segmentAnchorMatches 1 [some 1]
      [.word (some 1), .comma, .opener false, .literal 1 none, .closer, .arrow, .word none] =
      true := by
  decide

theorem gleam_path_first_arm :
    segmentAnchorMatches 2 [some 1]
      [.opener false, .literal 1 none, .closer, .comma, .word (some 2), .arrow, .word none] =
      true := by
  decide

theorem gleam_param_segment_arm :
    segmentAnchorMatches 1 [some 1, none]
      [.word none, .scope, .word (some 1), .comma, .opener false, .literal 1 none, .comma,
        .word none, .closer, .arrow, .word none] = true := by
  decide

theorem gleam_qualified_method_arm :
    segmentAnchorMatches 1 [some 1]
      [.word none, .scope, .word (some 1), .comma, .opener false, .literal 1 none, .closer,
        .arrow] = true := by
  decide

theorem gleam_root_arm :
    segmentAnchorMatches 1 []
      [.word (some 1), .comma, .opener false, .closer, .arrow, .word none] = true := by
  decide

theorem gleam_near_misses :
    -- Wrong method.
    segmentAnchorMatches 2 [some 1]
      [.word (some 1), .comma, .opener false, .literal 1 none, .closer, .arrow] = false ∧
    -- Wrong segment literal.
    segmentAnchorMatches 1 [some 2]
      [.word (some 1), .comma, .opener false, .literal 1 none, .closer, .arrow] = false ∧
    -- Missing arrow.
    segmentAnchorMatches 1 [some 1]
      [.word (some 1), .comma, .opener false, .literal 1 none, .closer, .word none] = false ∧
    -- Extra segment.
    segmentAnchorMatches 1 [some 1]
      [.word (some 1), .comma, .opener false, .literal 1 none, .comma, .word none, .closer,
        .arrow] = false ∧
    -- Literal where param binding expected.
    segmentAnchorMatches 1 [some 1, none]
      [.word (some 1), .comma, .opener false, .literal 1 none, .comma, .literal 2 none, .closer,
        .arrow] = false ∧
    -- Concatenated segment.
    segmentAnchorMatches 1 [some 1]
      [.word (some 1), .comma, .opener false, .literal 1 none, .join, .word none, .closer,
        .arrow] = false ∧
    -- Spread `..rest`.
    segmentAnchorMatches 1 [some 1, none]
      [.word (some 1), .comma, .opener false, .literal 1 none, .comma, .scope, .scope, .word none,
        .closer, .arrow] = false := by
  decide

/-! ## Next.js App Router exports -/

/-- One token for top-level Next.js App Router export detection. -/
inductive ExportToken where
  | exportKw
  | asyncKw
  | functionKw
  | varDecl
  | asKw
  | word (method : Option Nat)
  | opener
  | closer
  | braceOpen
  | braceClose
  | assign
  | comma
  | colon
  | semi
  | dot
  | other
  deriving DecidableEq, Repr

/-- Whether a `word (some method)` token occurs in `tokens`. -/
def hasExportMethod (method : Nat) (tokens : List ExportToken) : Prop :=
  ExportToken.word (some method) ∈ tokens

theorem hasExportMethod_cons {method : Nat} {t : ExportToken} {rest : List ExportToken}
    (h : hasExportMethod method rest) : hasExportMethod method (t :: rest) :=
  List.mem_cons_of_mem _ h

/-- After `:` on `export const GET: Type = ...`, whether a top-level `=` appears
before any delimiter that ends the binding. -/
def afterColonAssign : (depth : Nat) → List ExportToken → Bool
  | _, [] => false
  | 0, .assign :: _ => true
  | 0, .semi :: _ => false
  | 0, .exportKw :: _ | 0, .functionKw :: _ | 0, .varDecl :: _ => false
  | 0, .closer :: _ | 0, .braceClose :: _ => false
  | depth, .opener :: rest | depth, .braceOpen :: rest => afterColonAssign (depth + 1) rest
  | depth + 1, .closer :: rest | depth + 1, .braceClose :: rest => afterColonAssign depth rest
  | depth, _ :: rest => afterColonAssign depth rest

/-- Whether an `export { ... }` specifier list exports `method` under its
exported name (for `foo as BAR`, only `BAR` counts). Trailing comma allowed. -/
def exportListMatches (method : Nat) : List ExportToken → Bool
  | .word _ :: .asKw :: .word named :: .comma :: .braceClose :: _ => named == some method
  | .word _ :: .asKw :: .word named :: .comma :: rest =>
    (named == some method) || exportListMatches method rest
  | .word _ :: .asKw :: .word named :: .braceClose :: _ => named == some method
  | .word named :: .comma :: .braceClose :: _ => named == some method
  | .word named :: .comma :: rest => (named == some method) || exportListMatches method rest
  | .word named :: .braceClose :: _ => named == some method
  | _ => false

/-- Whether a top-level Next.js route handler export starts here. -/
def nextjsExportAt (method : Nat) : List ExportToken → Bool
  | .exportKw :: .asyncKw :: .functionKw :: .word named :: .opener :: _ => named == some method
  | .exportKw :: .functionKw :: .word named :: .opener :: _ => named == some method
  | .exportKw :: .varDecl :: .word named :: .assign :: _ => named == some method
  | .exportKw :: .varDecl :: .word named :: .colon :: rest =>
    named == some method && afterColonAssign 0 rest
  | .exportKw :: .braceOpen :: rest => exportListMatches method rest
  | _ => false

def nextjsExportFrom (method : Nat) : (depth : Nat) → (afterDot : Bool) → List ExportToken → Bool
  | _, _, [] => false
  | 0, afterDot, tokens@(t :: rest) =>
    (!afterDot && nextjsExportAt method tokens) ||
      match t with
      | .opener | .braceOpen => nextjsExportFrom method 1 false rest
      | .dot => nextjsExportFrom method 0 true rest
      | _ => nextjsExportFrom method 0 false rest
  | depth + 1, _, .opener :: rest | depth + 1, _, .braceOpen :: rest =>
    nextjsExportFrom method (depth + 2) false rest
  | depth + 1, _, .closer :: rest | depth + 1, _, .braceClose :: rest =>
    nextjsExportFrom method depth false rest
  | depth + 1, _, _ :: rest => nextjsExportFrom method (depth + 1) false rest

/-- Whether a tokenized JS/TS file exports a Next.js App Router handler for
`method` at top level. -/
def nextjsExportMatches (method : Nat) (tokens : List ExportToken) : Bool :=
  nextjsExportFrom method 0 false tokens

theorem exportListMatches_spec (method : Nat) (tokens : List ExportToken) :
    exportListMatches method tokens = true → hasExportMethod method tokens := by
  fun_induction exportListMatches method tokens with
  | case1 orig named rest =>
    intro h; have := beq_iff_eq.mp h; subst this
    exact List.mem_cons_of_mem _ (List.mem_cons_of_mem _ List.mem_cons_self)
  | case2 orig named rest _ ih =>
    intro h
    simp only [Bool.or_eq_true, beq_iff_eq] at h
    rcases h with rfl | h
    · exact List.mem_cons_of_mem _ (List.mem_cons_of_mem _ List.mem_cons_self)
    · exact hasExportMethod_cons (hasExportMethod_cons (hasExportMethod_cons (hasExportMethod_cons (ih h))))
  | case3 orig named rest =>
    intro h; have := beq_iff_eq.mp h; subst this
    exact List.mem_cons_of_mem _ (List.mem_cons_of_mem _ List.mem_cons_self)
  | case4 named rest =>
    intro h; have := beq_iff_eq.mp h; subst this
    exact List.mem_cons_self
  | case5 named rest _ ih =>
    intro h
    simp only [Bool.or_eq_true, beq_iff_eq] at h
    rcases h with rfl | h
    · exact List.mem_cons_self
    · exact hasExportMethod_cons (hasExportMethod_cons (ih h))
  | case6 named rest =>
    intro h; have := beq_iff_eq.mp h; subst this
    exact List.mem_cons_self
  | case7 => simp

theorem nextjsExportAt_spec {method : Nat} {tokens : List ExportToken}
    (h : nextjsExportAt method tokens = true) : hasExportMethod method tokens := by
  unfold nextjsExportAt at h
  split at h
  · rename_i named _
    have := beq_iff_eq.mp h; subst this
    exact List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (List.mem_cons_of_mem _ List.mem_cons_self))
  · rename_i named _
    have := beq_iff_eq.mp h; subst this
    exact List.mem_cons_of_mem _ (List.mem_cons_of_mem _ List.mem_cons_self)
  · rename_i named _
    have := beq_iff_eq.mp h; subst this
    exact List.mem_cons_of_mem _ (List.mem_cons_of_mem _ List.mem_cons_self)
  · rename_i named _
    simp only [Bool.and_eq_true, beq_iff_eq] at h
    have := h.1; subst this
    exact List.mem_cons_of_mem _ (List.mem_cons_of_mem _ List.mem_cons_self)
  · rename_i rest
    exact hasExportMethod_cons (hasExportMethod_cons (exportListMatches_spec method rest h))
  · cases h

theorem nextjsExportFrom_spec (method : Nat) (tokens : List ExportToken) :
    ∀ depth afterDot, nextjsExportFrom method depth afterDot tokens = true →
      hasExportMethod method tokens := by
  induction tokens with
  | nil => intro depth afterDot h; simp [nextjsExportFrom] at h
  | cons t rest ih =>
    intro depth afterDot h
    cases depth with
    | zero =>
      simp only [nextjsExportFrom, Bool.or_eq_true, Bool.and_eq_true] at h
      rcases h with ⟨_, h⟩ | h
      · exact nextjsExportAt_spec h
      · cases t <;> simp only at h <;> exact hasExportMethod_cons (ih _ _ h)
    | succ depth =>
      cases t <;> simp only [nextjsExportFrom] at h <;> exact hasExportMethod_cons (ih _ _ h)

theorem nextjsExport_needs_method {method : Nat} {tokens : List ExportToken}
    (h : nextjsExportMatches method tokens = true) : hasExportMethod method tokens :=
  nextjsExportFrom_spec method tokens 0 false h

theorem nextjs_export_forms :
    nextjsExportMatches 1
      [.exportKw, .asyncKw, .functionKw, .word (some 1), .opener, .closer, .braceOpen,
        .braceClose] = true ∧
    nextjsExportMatches 2
      [.exportKw, .varDecl, .word (some 2), .assign, .other] = true ∧
    nextjsExportMatches 2
      [.exportKw, .varDecl, .word (some 2), .colon, .word none, .assign, .other] = true ∧
    nextjsExportMatches 1
      [.exportKw, .braceOpen, .word none, .asKw, .word (some 1), .braceClose] = true := by
  decide

theorem nextjs_non_export_refused :
    nextjsExportMatches 1
      [.functionKw, .word (some 1), .opener, .closer] = false ∧
    nextjsExportMatches 2
      [.varDecl, .word (some 2), .assign, .other] = false ∧
    nextjsExportMatches 1
      [.braceOpen, .exportKw, .asyncKw, .functionKw, .word (some 1), .opener, .closer,
        .braceClose] = false := by
  decide

theorem nextjs_reexport_alias_refused :
    nextjsExportMatches 1
      [.exportKw, .braceOpen, .word (some 1), .asKw, .word none, .braceClose] = false ∧
    nextjsExportMatches 1
      [.word none, .dot, .exportKw, .functionKw, .word (some 1), .opener, .closer] = false ∧
    nextjsExportMatches 1
      [.exportKw, .varDecl, .word (some 1), .colon, .word none, .semi, .word none, .assign,
        .other] = false := by
  decide

/-! ## Django inline view wrappers -/

/-- Check a string-literal list `[ "GET", ... ]` for `method`, returning the
tokens after the closing `]` when matched. -/
def methodInStringListRest (method : Nat) : (found : Bool) → List Token → Option (List Token)
  | found, .literal _ named :: .comma :: rest =>
    methodInStringListRest method (found || named == some method) rest
  | found, .literal _ named :: .closer :: rest =>
    if found || named == some method then some rest else none
  | found, .closer :: rest => if found then some rest else none
  | _, _ => none

/-- Skip past the first argument of a call group to the start of its second
argument. -/
def skipFirstArg : (depth : Nat) → List Token → Option (List Token)
  | _, [] => none
  | depth, .opener _ :: rest => skipFirstArg (depth + 1) rest
  | 0, .closer :: _ => none
  | depth + 1, .closer :: rest => skipFirstArg depth rest
  | 0, .comma :: rest => some rest
  | depth, _ :: rest => skipFirstArg depth rest

/-- Whether the start of a Django view argument wraps the view with `method`
(`require_GET(view)`, `require_http_methods(["GET"])(view)`). -/
def djangoViewMethod (method : Nat) : List Token → Bool
  | .httpMethods :: .opener false :: .opener false :: listBody =>
    match methodInStringListRest method false listBody with
    | some (.closer :: .opener false :: _) => true
    | _ => false
  | .word named :: .opener false :: _ => named == some method
  | _ => false

/-- Whether a `path(...)` or `re_path(...)` call starting at offset 0 declares
`path` in its first argument and wraps its view argument with `method`. -/
def djangoInlineAt (method path : Nat) : List Token → Bool
  | .word none :: .opener false :: body =>
    pathArgument path .first 0 body &&
      match skipFirstArg 0 body with
      | some viewArg => djangoViewMethod method viewArg
      | none => false
  | _ => false

/-- Offset-0 check only: an inner nested call inside `path("other/", ...)`
cannot anchor `path`. -/
def djangoInlineMatches (method path : Nat) (tokens : List Token) : Bool :=
  djangoInlineAt method path tokens

theorem methodInStringListRest_hasMethod (method : Nat) (tokens : List Token) (found : Bool) :
    ∀ rest, methodInStringListRest method found tokens = some rest →
      found = true ∨ hasMethod method tokens := by
  fun_induction methodInStringListRest method found tokens with
  | case1 found text named rest ih =>
    intro out h
    rcases ih out h with hf | hm
    · simp only [Bool.or_eq_true, beq_iff_eq] at hf
      rcases hf with hf | rfl
      · exact .inl hf
      · exact .inr (.inr ⟨text, List.mem_cons_self⟩)
    · exact .inr (hasMethod_cons (hasMethod_cons hm))
  | case2 found text named rest hf =>
    intro out h; cases h
    simp only [Bool.or_eq_true, beq_iff_eq] at hf
    rcases hf with hf | rfl
    · exact .inl hf
    · exact .inr (.inr ⟨text, List.mem_cons_self⟩)
  | case3 => intro out h; cases h
  | case4 rest => intro out h; cases h; exact .inl rfl
  | case5 => intro out h; cases h
  | case6 => intro out h; cases h

theorem skipFirstArg_sub (depth : Nat) (tokens : List Token) :
    ∀ rest, skipFirstArg depth tokens = some rest → ∀ t, t ∈ rest → t ∈ tokens := by
  induction tokens generalizing depth with
  | nil => intro rest h; cases h
  | cons tok rest ih =>
    intro out h t ht
    cases tok with
    | opener brace =>
      simp only [skipFirstArg] at h
      exact List.mem_cons_of_mem _ (ih (depth + 1) out h t ht)
    | closer =>
      cases depth with
      | zero => simp [skipFirstArg] at h
      | succ d =>
        simp only [skipFirstArg] at h
        exact List.mem_cons_of_mem _ (ih d out h t ht)
    | comma =>
      cases depth with
      | zero =>
        simp only [skipFirstArg, Option.some.injEq] at h
        subst h
        exact List.mem_cons_of_mem _ ht
      | succ d =>
        simp only [skipFirstArg] at h
        exact List.mem_cons_of_mem _ (ih (d + 1) out h t ht)
    | _ =>
      simp only [skipFirstArg] at h
      exact List.mem_cons_of_mem _ (ih depth out h t ht)

theorem djangoViewMethod_hasMethod {method : Nat} {tokens : List Token}
    (h : djangoViewMethod method tokens = true) : hasMethod method tokens := by
  unfold djangoViewMethod at h
  split at h
  · rename_i listBody
    split at h
    · rename_i hs
      have hm := (methodInStringListRest_hasMethod method listBody false _ hs).resolve_left (by simp)
      exact hasMethod_cons (hasMethod_cons (hasMethod_cons hm))
    · cases h
  · rename_i named _
    have := beq_iff_eq.mp h; subst this
    exact .inl List.mem_cons_self
  · cases h

theorem djangoInlineAt_spec {method path : Nat} {tokens : List Token}
    (h : djangoInlineAt method path tokens = true) :
    hasPath path tokens ∧ hasMethod method tokens := by
  unfold djangoInlineAt at h
  split at h
  · rename_i body
    simp only [Bool.and_eq_true] at h
    refine ⟨hasPath_cons (hasPath_cons (pathArgument_hasPath path body .first 0 h.1)), ?_⟩
    cases hs : skipFirstArg 0 body with
    | none => rw [hs] at h; simp at h
    | some viewArg =>
      rw [hs] at h
      have hm := djangoViewMethod_hasMethod h.2
      have hsub := skipFirstArg_sub 0 body viewArg hs
      rcases hm with hm | ⟨x, hm⟩
      · exact .inl (List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (hsub _ hm)))
      · exact .inr ⟨x, List.mem_cons_of_mem _ (List.mem_cons_of_mem _ (hsub _ hm))⟩
  · cases h

theorem djangoInline_spec (method path : Nat) (tokens : List Token) :
    djangoInlineMatches method path tokens = true →
      hasPath path tokens ∧ hasMethod method tokens :=
  djangoInlineAt_spec

theorem djangoInline_needs_path {method path : Nat} {tokens : List Token}
    (h : djangoInlineMatches method path tokens = true) : hasPath path tokens :=
  (djangoInline_spec method path tokens h).1

theorem djangoInline_needs_method {method path : Nat} {tokens : List Token}
    (h : djangoInlineMatches method path tokens = true) : hasMethod method tokens :=
  (djangoInline_spec method path tokens h).2

theorem django_inline_forms :
    djangoInlineMatches 1 1
      [.word none, .opener false, .literal 1 none, .comma, .word (some 1), .opener false,
        .word none, .closer, .closer] = true ∧
    djangoInlineMatches 2 1
      [.word none, .opener false, .literal 1 none, .comma, .httpMethods, .opener false,
        .opener false, .literal 3 (some 1), .comma, .literal 4 (some 2), .closer, .closer,
        .opener false, .word none, .closer, .closer] = true := by
  decide

theorem django_inline_near_misses :
    djangoInlineMatches 1 1
      [.word none, .opener false, .literal 1 none, .comma, .word none, .scope, .word none,
        .closer] = false ∧
    djangoInlineMatches 2 1
      [.word none, .opener false, .literal 1 none, .comma, .word (some 1), .opener false,
        .word none, .closer, .closer] = false ∧
    djangoInlineMatches 1 1
      [.word none, .opener false, .literal 1 none, .comma, .word none, .comma, .label .other,
        .literal 3 (some 1), .closer] = false ∧
    -- Arbitrary callee `exclude_methods(["GET"])(v)` refused.
    djangoInlineMatches 1 1
      [.word none, .opener false, .literal 1 none, .comma, .word none, .opener false,
        .opener false, .literal 3 (some 1), .closer, .closer, .opener false, .word none,
        .closer, .closer] = false ∧
    -- Unapplied `require_http_methods(["GET"])` refused.
    djangoInlineMatches 1 1
      [.word none, .opener false, .literal 1 none, .comma, .httpMethods, .opener false,
        .opener false, .literal 3 (some 1), .closer, .closer, .closer] = false ∧
    -- Nested call inside another `path(...)` refused.
    djangoInlineMatches 1 1
      [.word none, .opener false, .literal 2 none, .comma, .word none, .opener false,
        .word none, .opener false, .literal 1 none, .comma, .word (some 1), .opener false,
        .word none, .closer, .closer, .closer, .closer] = false := by
  decide

end Nasca.RouteAnchor
