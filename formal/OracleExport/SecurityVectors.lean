/-
# Oracle vectors for `Security.lean`

The dictionary itself, the words of names in many spellings, every rule against
its own names in every type and position, and overrides over a small contract.
-/
import NascaProofs.Security
import OracleExport.Gen

namespace Nasca.Oracle.SecurityVectors

open Lean Nasca.Security Nasca.Oracle

def wordJson (word : Word) : Json := toJson (String.ofList word)
def wordsJson (ws : List Word) : Json := arr (ws.map wordJson)
def stringsJson (texts : List String) : Json := arr (texts.map (toJson ·))

def categoryJson : Category → Json
  | .secret => toJson "secret"
  | .financial => toJson "financial"
  | .health => toJson "health"
  | .pii => toJson "pii"

def confidenceJson : Confidence → Json
  | .low => toJson "low"
  | .medium => toJson "medium"
  | .high => toJson "high"

def kindJson : Kind → Json
  | .text => toJson "text"
  | .number => toJson "number"
  | .flag => toJson "flag"

def basisJson : Basis → Json
  | .name => toJson "name"
  | .format => toJson "format"

def optJson {α : Type} (encode : α → Json) : Option α → Json
  | none => Json.null
  | some value => encode value

def ruleJson (rule : Rule) : Json :=
  Json.mkObj [("id", toJson rule.id), ("category", categoryJson rule.category),
    ("confidence", confidenceJson rule.confidence), ("names", stringsJson rule.names),
    ("except", stringsJson rule.except), ("formats", stringsJson rule.formats)]

def dictionaryJson (dict : Dictionary) : Json :=
  Json.mkObj [("version", toJson dict.version), ("benignHeads", stringsJson dict.benignHeads),
    ("rules", arr (dict.rules.map ruleJson))]

def elementJson (e : Element Nat) : Json :=
  Json.mkObj [("pointer", toJson e.pointer), ("owner", wordsJson e.owner),
    ("name", wordsJson e.name), ("kind", kindJson e.kind), ("format", optJson (toJson ·) e.format),
    ("citation", optNatJson e.citation)]

def classificationJson (c : Classification) : Json :=
  Json.mkObj [("rule", toJson c.rule), ("category", categoryJson c.category),
    ("confidence", confidenceJson c.confidence), ("basis", basisJson c.basis)]

def selectorJson : Selector → Json
  | .pointer p => arr [toJson "pointer", toJson p]
  | .name spelling => arr [toJson "name", wordJson spelling]

def decisionJson : Decision → Json
  | .notSensitive => toJson "notSensitive"
  | .sensitive category confidence =>
    arr [toJson "sensitive", categoryJson category, confidenceJson confidence]

def overrideJson (o : Override) : Json :=
  Json.mkObj [("selector", selectorJson o.selector), ("decision", decisionJson o.decision)]

def outcomeJson (outcome : Category × Confidence) : Json :=
  arr [categoryJson outcome.1, confidenceJson outcome.2]

def verdictJson (v : Verdict) : Json :=
  Json.mkObj [("outcome", optJson outcomeJson v.outcome),
    ("dictionary", optJson classificationJson v.dictionary),
    ("override", optJson overrideJson v.override)]

def findingJson (f : Finding Nat) : Json :=
  Json.mkObj [("pointer", toJson f.pointer), ("citation", toJson f.citation),
    ("category", categoryJson f.category), ("confidence", confidenceJson f.confidence)]

def reviewJson (r : Review Nat) : Json :=
  Json.mkObj [("findings", arr (r.findings.map findingJson)), ("uncited", stringsJson r.uncited),
    ("dismissed", stringsJson r.dismissed), ("unused", arr (r.unused.map overrideJson))]

def element (owner name : String) (kind : Kind) (format : Option String) : Element Nat :=
  ⟨"/x", words owner.toList, words name.toList, kind, format, some 1⟩

def spellings : List String := [
  "", "_", "a", "A", "accessToken", "access_token", "ACCESS-TOKEN", "AccessTOKEN", "HTTPServer",
  "XMLHttpRequest", "userSSN", "SSNs", "APIKeys", "X-API-Key", "x.api.key", "cvv2", "2fa", "a1B2c3",
  "sha256Hash", "oauth2_token", "ssn_last4", "__init__", "trailing_", "é", "prénom", "ÉcoleNom",
  "日本Name", "with space", "tab\tname", "e-mail", "E_Mail", "iOSToken", "aB", "Ab", "ABc", "ABCd",
  "[]", "items[0].token", "$filter", "@type", "naïveToken", "TOKENé"]

def ownNames : List String := dictionary.rules.flatMap fun rule => rule.names ++ rule.except

def tricky : List String := [
  "id", "number", "name", "code", "key", "value", "accountNumber", "email_address_2",
  "token_count", "tokenCount", "promptTokens", "max_tokens", "tokens", "token", "tokenId",
  "next_page_token", "page_tokens", "password_reset_token_url", "reset_password", "passwordHash",
  "password_policy", "passwordExpiresIn", "password_updated_at", "emailVerified", "email_id",
  "emails", "pinned", "pin", "pin2", "pin_code", "secretary", "secrets", "apiKeyId", "api_keys",
  "card_last4", "cvv2", "address", "address_line_1", "tokenizer", "pass_word", "ssn_last_4",
  "email_token", "username_password", "status", "authorization_endpoint", "set-cookie",
  "session_id", "count", "count_token", "last"]

def owners : List String := ["", "Card", "credit_card", "access", "UserEmail", "next_page", "token"]

def kinds : List Kind := [.text, .number, .flag]

def formats : List (Option String) :=
  [none, some "email", some "password", some "ipv4", some "date-time", some "EMAIL", some ""]

/-- Rules that do not come from the dictionary: a benign word that is also a
rule's name, equal confidences, and a rule with a format only. -/
def custom : Dictionary where
  version := "test"
  benignHeads := ["count", "b"]
  rules := [⟨"first", .pii, .medium, ["a", "ab"], ["ba"], ["f"]⟩,
    ⟨"second", .health, .medium, ["b", "ab"], [], ["f", "g"]⟩,
    ⟨"third", .secret, .high, ["aba"], [], []⟩,
    ⟨"fourth", .financial, .low, [], [], ["h"]⟩]

def customNames : List (List Word) :=
  let parts : List Word := [['a'], ['b'], ['a', 'b'], ['s'], ['1'], ['c', 'o', 'u', 'n', 't']]
  [[]] ++ parts.map (fun p => [p]) ++ parts.flatMap (fun p => parts.map fun q => [p, q]) ++
    parts.flatMap fun p => [['a'], ['b'], ['1']].flatMap fun q => parts.map fun r => [p, q, r]

def overrides : List Override := [
  ⟨.name "token".toList, .notSensitive⟩,
  ⟨.name "token".toList, .sensitive .secret .low⟩,
  ⟨.pointer "/a", .sensitive .health .high⟩,
  ⟨.pointer "/b", .notSensitive⟩,
  ⟨.name "accesstoken".toList, .sensitive .pii .medium⟩,
  ⟨.name [], .notSensitive⟩]

def overrideLists : List (List Override) :=
  [[]] ++ overrides.map (fun o => [o]) ++
    overrides.flatMap (fun o => overrides.map fun p => [o, p]) ++ [overrides, overrides.reverse]

def contract : List (Element Nat) := [
  ⟨"/a", [], words "token".toList, .text, none, some 1⟩,
  ⟨"/b", [], words "access_token".toList, .text, none, some 2⟩,
  ⟨"/c", [], words "Token".toList, .flag, none, some 3⟩,
  ⟨"/d", [], [], .text, some "email", some 4⟩,
  ⟨"/e", [], words "email".toList, .text, none, none⟩,
  ⟨"/f", [], words "id".toList, .text, none, none⟩]

def classifyCase (dict : Dictionary) (name : String) (e : Element Nat) : Json :=
  case (Json.mkObj [("dictionary", toJson name), ("element", elementJson e)])
    (optJson classificationJson (classify dict e))

def vectors : Vectors := {
  model := "Security"
  leanFile := "Security"
  notes := [
    "Words are strings. The dictionary \"built-in\" is the one of the case of `dictionary`; \"custom\" is the one of the case of `customDictionary`.",
    "A selector is [\"pointer\", text] or [\"name\", spelling]; a decision is \"notSensitive\" or [\"sensitive\", category, confidence]; an outcome is [category, confidence] or null."]
  fns := [
    { lean := "dictionary", rust := "dictionary",
      cases := [case (toJson "built-in") (dictionaryJson dictionary),
        case (toJson "custom") (dictionaryJson custom)] },
    { lean := "words", rust := "words",
      cases := (spellings ++ tricky).map fun name =>
        case (toJson name) (wordsJson (words name.toList)) },
    { lean := "runs", rust := "runs",
      cases := ["a", "ab", "aba", "abs"].flatMap fun target =>
        [[], [['a']], [['a'], ['b']]].flatMap fun owner => customNames.map fun name =>
          case (Json.mkObj [("target", toJson target), ("owner", wordsJson owner),
            ("name", wordsJson name)])
            (arr ((runs target.toList owner name).map wordsJson)) },
    { lean := "classify", rust := "classify",
      cases :=
        (ownNames.flatMap fun name => kinds.map fun kind =>
          classifyCase dictionary "built-in" (element "" name kind none)) ++
        (tricky.flatMap fun name => owners.flatMap fun owner => kinds.map fun kind =>
          classifyCase dictionary "built-in" (element owner name kind none)) ++
        (formats.flatMap fun format => ["", "id", "email", "token"].flatMap fun name =>
          kinds.map fun kind => classifyCase dictionary "built-in" (element "" name kind format)) ++
        (customNames.flatMap fun name => [[], [['a']]].flatMap fun owner =>
          [Kind.text, .number].map fun kind =>
            classifyCase custom "custom" ⟨"/x", owner, name, kind, none, none⟩) ++
        ([some "f", some "g", some "h"].flatMap fun format => customNames.take 7 |>.map fun name =>
          classifyCase custom "custom" ⟨"/x", [], name, .text, format, none⟩) },
    { lean := "judge", rust := "judge",
      cases := overrideLists.flatMap fun list => contract.map fun e =>
        case (Json.mkObj [("overrides", arr (list.map overrideJson)), ("element", elementJson e)])
          (verdictJson (judge dictionary list e)) },
    { lean := "review", rust := "review",
      cases := overrideLists.flatMap fun list => [[], contract, contract.reverse].map fun elements =>
        case (Json.mkObj [("overrides", arr (list.map overrideJson)),
          ("elements", arr (elements.map elementJson))])
          (reviewJson (review dictionary list elements)) }
  ]
}

end Nasca.Oracle.SecurityVectors
