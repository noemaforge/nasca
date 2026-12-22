/-
# Oracle vectors for `RepoScope.lean`

* `classify` on every combination of git-runs x inside-work-tree x
  representative prefixes (top level, one and two components) x track probe.
* `pinnedCommit` and `readScope` on every location shape, with and without a
  `HEAD`.
* `toGit` / `fromGit` on representative prefixes x paths, including paths
  outside the prefix, a sibling with a shared name prefix (`svc` vs `svcx`),
  the prefix directory itself, and the empty path.
* `scopePaths` on representative `ls-tree`/`diff` path lists.
* `readPath` on every location shape x representative claim paths.
-/
import NascaProofs.RepoScope
import OracleExport.Gen

namespace Nasca.Oracle.RepoScopeVectors

open Lean Nasca.RepoScope Nasca.Oracle

def pathJson (p : Path) : Json := arr (p.map toJson)

def optPathJson : Option Path → Json
  | none => Json.null
  | some p => pathJson p

def trackName : TrackProbe → String
  | .tracked => "tracked"
  | .untracked => "untracked"
  | .failed => "failed"

def factsJson (facts : RootFacts) : Json :=
  Json.mkObj [
    ("gitRuns", toJson facts.gitRuns),
    ("insideWorkTree", toJson facts.insideWorkTree),
    ("pathPrefix", pathJson facts.pathPrefix),
    ("track", toJson (trackName facts.track))
  ]

def locationJson : Location → Json
  | .ownRepo => toJson "ownRepo"
  | .trackedSubdir pre => arr [toJson "trackedSubdir", pathJson pre]
  | .untrackedInsideRepo pre => arr [toJson "untrackedInsideRepo", pathJson pre]
  | .noRepo => toJson "noRepo"
  | .unavailable => toJson "unavailable"

def readScopeJson : ReadScope → Json
  | .scoped pre => arr [toJson "scoped", pathJson pre]
  | .refuseUntracked => toJson "refuseUntracked"
  | .noRepository => toJson "noRepository"

def prefixSamples : List Path := [[], ["svc"], ["services", "api"]]

def allTracks : List TrackProbe := [.tracked, .untracked, .failed]

def factSamples : List RootFacts :=
  [false, true].flatMap fun gitRuns =>
    [false, true].flatMap fun inside =>
      prefixSamples.flatMap fun pre =>
        allTracks.map fun track =>
          { gitRuns := gitRuns, insideWorkTree := inside, pathPrefix := pre, track := track }

def locationSamples : List Location := [
  .ownRepo,
  .trackedSubdir ["svc"],
  .trackedSubdir ["services", "api"],
  .untrackedInsideRepo ["copy"],
  .noRepo,
  .unavailable
]

def pathSamples : List Path := [
  [],
  ["src", "lib.rs"],
  ["svc"],
  ["svc", "src", "lib.rs"],
  ["svcx", "lib.rs"],
  ["services", "api", "main.go"],
  ["services", "web", "main.go"]
]

def pathListSamples : List (List Path) := [
  [],
  [["README.md"], ["svc", "src", "lib.rs"], ["svc", "Cargo.toml"], ["svcx", "lib.rs"]],
  [["services", "api", "main.go"], ["services", "web", "main.go"], ["services", "api"]],
  [["svc"], ["svc", "a.rs"]]
]

def vectors : Vectors := {
  model := "RepoScope"
  leanFile := "RepoScope"
  notes := [
    encodingNote,
    "Path is an array of component strings. RootFacts is {\"gitRuns\": Bool, \"insideWorkTree\": Bool, \"pathPrefix\": Path, \"track\": \"tracked\"|\"untracked\"|\"failed\"}.",
    "Location is \"ownRepo\" | [\"trackedSubdir\", Path] | [\"untrackedInsideRepo\", Path] | \"noRepo\" | \"unavailable\"; ReadScope is [\"scoped\", Path] | \"refuseUntracked\" | \"noRepository\".",
    "classify input: RootFacts; output: Location. pinnedCommit input: {\"location\": Location, \"head\": null or Nat}; output: null or Nat. readScope input: Location; output: ReadScope.",
    "toGit/fromGit input: {\"pathPrefix\": Path, \"path\": Path}; output: Path / null or Path. scopePaths input: {\"pathPrefix\": Path, \"paths\": [Path]}; output: [Path]. readPath input: {\"location\": Location, \"path\": Path}; output: null or Path."
  ]
  fns := [
    { lean := "classify", rust := "classify",
      cases := factSamples.map fun facts =>
        case (factsJson facts) (locationJson (classify facts)) },
    { lean := "pinnedCommit", rust := "pinned_commit",
      cases := locationSamples.flatMap fun location =>
        [none, some 7].map fun head =>
          case (Json.mkObj [("location", locationJson location), ("head", optNatJson head)])
            (optNatJson (pinnedCommit location head)) },
    { lean := "readScope", rust := "read_scope",
      cases := locationSamples.map fun location =>
        case (locationJson location) (readScopeJson (readScope location)) },
    { lean := "toGit", rust := "to_git",
      cases := prefixSamples.flatMap fun pre =>
        pathSamples.map fun p =>
          case (Json.mkObj [("pathPrefix", pathJson pre), ("path", pathJson p)])
            (pathJson (toGit pre p)) },
    { lean := "fromGit", rust := "from_git",
      cases := (prefixSamples ++ [["svc", "src"]]).flatMap fun pre =>
        pathSamples.map fun p =>
          case (Json.mkObj [("pathPrefix", pathJson pre), ("path", pathJson p)])
            (optPathJson (fromGit pre p)) },
    { lean := "scopePaths", rust := "scope_paths",
      cases := prefixSamples.flatMap fun pre =>
        pathListSamples.map fun paths =>
          case (Json.mkObj [("pathPrefix", pathJson pre), ("paths", arr (paths.map pathJson))])
            (arr ((scopePaths pre paths).map pathJson)) },
    { lean := "readPath", rust := "read_path",
      cases := locationSamples.flatMap fun location =>
        pathSamples.map fun p =>
          case (Json.mkObj [("location", locationJson location), ("path", pathJson p)])
            (optPathJson (readPath location p)) }
  ]
}

end Nasca.Oracle.RepoScopeVectors
