/-
# Oracle vectors for `Serve.lean`

The fence over three callers, twelve hosts, five methods and all grants. The surface
over lists of operations that clash, are too long, are no HTTP request or change
data, at thresholds on both sides of their number. Calls over the same surfaces, by
right and wrong names.
-/
import NascaProofs.Serve
import OracleExport.Gen

namespace Nasca.Oracle.ServeVectors

open Lean Nasca.Serve Nasca.Oracle

def hostJson : Host → Json
  | .name text => arr [toJson "name", toJson text]
  | .v4 address => arr [toJson "v4", toJson address]
  -- As text: the number can be larger than a JSON reader takes.
  | .v6 address => arr [toJson "v6", toJson (toString address)]

def callerName : Caller → String
  | .step => "step"
  | .negative => "negative"
  | .tool => "tool"

def grantJson (grant : Grant) : Json :=
  Json.mkObj [("allowRemote", toJson grant.allowRemote),
    ("confirmRemote", toJson grant.confirmRemote), ("mutations", toJson grant.mutations)]

def refusalName : Refusal → String
  | .remoteNotAllowed => "remoteNotAllowed"
  | .remoteNotConfirmed => "remoteNotConfirmed"
  | .mutation => "mutation"

def refusalJson : Option Refusal → Json
  | none => Json.null
  | some reason => toJson (refusalName reason)

def operationJson (operation : Operation) : Json :=
  Json.mkObj [("key", toJson operation.key), ("method", toJson operation.method),
    ("path", toJson operation.path), ("http", toJson operation.http)]

def operationsJson (operations : List Operation) : Json := arr (operations.map operationJson)

def surfaceJson : Surface → Json
  | .tools named => arr [toJson "tools",
      arr (named.map fun entry => arr [toJson entry.1, toJson entry.2.key])]
  | .generic operations => arr [toJson "generic", arr (operations.map fun o => toJson o.key)]

def outcomeJson : Outcome → Json
  | .unknown => toJson "unknown"
  | .refused reason => arr [toJson "refused", toJson (refusalName reason)]
  | .sent operation => arr [toJson "sent", toJson operation.key]

def hosts : List Host :=
  [.name "localhost", .name "LocalHost", .name "localhost.",
    .name "app.localhost", .name "localhost.example.com", .name "example.com",
    .v4 2130706433, .v4 2130706434, .v4 0, .v6 1, .v6 0,
    .v6 281472812449793]

def grants : List Grant :=
  [false, true].flatMap fun allow => [false, true].flatMap fun confirm =>
    [false, true].map fun mutations => ⟨allow, confirm, mutations⟩

def callers : List Caller := [.step, .negative, .tool]

def methods : List String := ["GET", "POST", "DELETE", "HEAD", "get"]

def long (count : Nat) : String := String.ofList (List.replicate count 'a')

def op (key method path : String) (http : Bool := true) : Operation := ⟨key, method, path, http⟩

def lists : List (List Operation) := [
  [],
  [op "getUser" "GET" "/users/{id}"],
  [op "createUser" "POST" "/users"],
  -- Mixed, in no order.
  [op "listUsers" "GET" "/users", op "createUser" "POST" "/users",
    op "GET /events" "GET" "/events" false, op "deleteUser" "DELETE" "/users/{id}",
    op "GET /health" "GET" "/health"],
  -- Paths that give one name, beside an id that has it already.
  [op "GET /a-b" "GET" "/a-b", op "GET /a/b" "GET" "/a/b", op "GET /a_b" "GET" "/a_b",
    op "get_a_b" "GET" "/other"],
  -- A number that an id has already is skipped.
  [op "GET /a-b" "GET" "/a-b", op "GET /a/b" "GET" "/a/b", op "get_a_b_2" "GET" "/other"],
  -- Names that a client would refuse, and the name of the other tool.
  [op "users.list" "GET" "/v1/users//{user-id}/", op "größe" "GET" "/größe",
    op "GET /" "GET" "/"],
  [op "nasca_api" "GET" "/api"],
  -- Keys that are not unique: only the generic tool is left.
  [op "same" "GET" "/one", op "same" "GET" "/two"],
  [op "call_api" "GET" "/call", op "list-users" "GET" "/x"],
  -- The path keeps its capitals.
  [op "GET /Users/ID" "GET" "/Users/ID", op "GET /users/id" "GET" "/users/id"],
  -- Cut just after a `_`.
  [op "GET /cut1" "GET" ("/" ++ long 51 ++ "/bcd"), op "GET /cut2" "GET" ("/" ++ long 51 ++ "/bce")],
  -- Numbers of two digits.
  (List.range 12).map fun n => op s!"GET /{n}" "GET" ("/a" ++ String.ofList (List.replicate (n + 1) '/')),
  [op (long 64) "GET" "/exact", op (long 65) "GET" "/longer"],
  [op "GET /long1" "GET" ("/" ++ long 60 ++ "1"), op "GET /long2" "GET" ("/" ++ long 60 ++ "2")]
]

def surfaceGrants : List Grant := [⟨false, false, false⟩, ⟨false, false, true⟩]

def surfaces : List (Nat × Grant × List Operation) :=
  lists.flatMap fun operations => surfaceGrants.flatMap fun grant =>
    [0, 1, 2, 3, 4, 40].map fun threshold => (threshold, grant, operations)

def calls : List (String × Option String) :=
  [("getUser", none), ("listUsers", none), ("createUser", none), ("get_health", none),
    ("get_a_b", none), ("get_a_b_2", none), ("get_events", none), ("get_api", none),
    ("nasca_api", none),
    ("call_api", none), ("call_api", some "listUsers"), ("call_api", some "createUser"),
    ("call_api", some "GET /health"), ("call_api", some "GET /events"), ("other", some "listUsers"), ("call_api", some "same"), ("get_call", none)]

/-- Every list with a surface of each form, asked for with every call. The surface of
one grant is also called with the other: the fence does not trust the surface. -/
def callCases : List (Grant × Host × Nat × Grant × List Operation × String × Option String) :=
  lists.flatMap fun operations => [0, 40].flatMap fun threshold =>
    surfaceGrants.flatMap fun made =>
      ([(⟨false, false, false⟩, .v4 2130706433), (⟨false, false, true⟩, .v4 2130706433),
        (⟨true, false, true⟩, .name "example.com"), (⟨true, true, false⟩, .name "example.com")] :
        List (Grant × Host)).flatMap fun (grant, host) =>
        calls.map fun (tool, key) => (grant, host, threshold, made, operations, tool, key)

def vectors : Vectors := {
  model := "Serve"
  leanFile := "Serve"
  notes := ["A host is [\"name\", text], [\"v4\", number] or [\"v6\", decimal text]. A null refusal means that the request may be sent. A surface is [\"tools\", [[name, key]]] or [\"generic\", keys]; an outcome is \"unknown\", [\"refused\", reason] or [\"sent\", key]. `grant` of a call is asked by the fence, `made` made the surface."]
  fns := [
    { lean := "isLocal", rust := "is_local",
      cases := hosts.map fun host => case (hostJson host) (toJson (isLocal host)) },
    { lean := "fence", rust := "fence",
      cases := callers.flatMap fun caller => hosts.flatMap fun host =>
        methods.flatMap fun method => grants.map fun grant =>
          case (Json.mkObj [("caller", toJson (callerName caller)), ("host", hostJson host),
            ("method", toJson method), ("grant", grantJson grant)])
            (refusalJson (fence caller host method grant)) },
    { lean := "surface", rust := "surface",
      cases := surfaces.map fun (threshold, grant, operations) =>
        case (Json.mkObj [("threshold", toJson threshold), ("grant", grantJson grant),
          ("operations", operationsJson operations)])
          (Json.mkObj [("surface", surfaceJson (surface threshold grant operations)),
            ("withheld", arr ((withheld grant operations).map fun o => toJson o.key))]) },
    { lean := "call", rust := "call",
      cases := callCases.map fun (grant, host, threshold, made, operations, tool, key) =>
        case (Json.mkObj [("grant", grantJson grant), ("host", hostJson host),
          ("threshold", toJson threshold), ("made", grantJson made),
          ("operations", operationsJson operations), ("tool", toJson tool),
          ("operation", match key with | none => Json.null | some key => toJson key)])
          (outcomeJson (call grant host (surface threshold made operations) tool key)) }
  ]
}

end Nasca.Oracle.ServeVectors
