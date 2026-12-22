/-
# Oracle vectors for `RepoScope.lean`

* `classify` on every combination of git-runs x inside-work-tree x
  representative prefixes (unreadable, top level, one and two components) x
  track probe x ignored.
* `pinnedCommit` on every location shape, with and without a `HEAD`;
  `readScope` on every location shape x every read target.
* `toGit` / `fromGit` on representative prefixes x paths, including paths
  outside the prefix, a sibling with a shared name prefix (`svc` vs `svcx`),
  the prefix directory itself, and the empty path.
* `scopePaths` on representative `ls-tree`/`diff` path lists.
* `readPath` on every location shape x every read target x representative
  claim paths.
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
  | .gitlink => "gitlink"
  | .untracked => "untracked"
  | .failed => "failed"

def factsJson (facts : RootFacts) : Json :=
  Json.mkObj [
    ("gitRuns", toJson facts.gitRuns),
    ("insideWorkTree", toJson facts.insideWorkTree),
    ("pathPrefix", optPathJson facts.pathPrefix),
    ("track", toJson (trackName facts.track)),
    ("ignored", toJson facts.ignored)
  ]

def locationJson : Location → Json
  | .ownRepo => toJson "ownRepo"
  | .trackedSubdir pre => arr [toJson "trackedSubdir", pathJson pre]
  | .unindexedSubdir pre => arr [toJson "unindexedSubdir", pathJson pre]
  | .ignoredInsideRepo pre => arr [toJson "ignoredInsideRepo", pathJson pre]
  | .uninitializedSubmodule pre => arr [toJson "uninitializedSubmodule", pathJson pre]
  | .trackingUnknown pre => arr [toJson "trackingUnknown", pathJson pre]
  | .noRepo => toJson "noRepo"
  | .gitUnavailable => toJson "gitUnavailable"

def targetJson : ReadTarget → Json
  | .workTree => toJson "workTree"
  | .revision hasRoot => arr [toJson "revision", toJson hasRoot]
  | .diff a b => arr [toJson "diff", toJson a, toJson b]

def refusalName : Refusal → String
  | .ignored => "ignored"
  | .notInIndex => "notInIndex"
  | .absentFromRevision => "absentFromRevision"
  | .uninitializedSubmodule => "uninitializedSubmodule"
  | .trackingUnknown => "trackingUnknown"

def readScopeJson : ReadScope → Json
  | .scoped pre => arr [toJson "scoped", pathJson pre]
  | .refuse reason => arr [toJson "refuse", toJson (refusalName reason)]
  | .noRepository => toJson "noRepository"

def prefixSamples : List Path := [[], ["svc"], ["services", "api"]]

def factPrefixSamples : List (Option Path) := none :: prefixSamples.map some

def allTracks : List TrackProbe := [.tracked, .gitlink, .untracked, .failed]

def allTargets : List ReadTarget := [
  .workTree, .revision false, .revision true,
  .diff false false, .diff true false, .diff false true, .diff true true
]

def factSamples : List RootFacts :=
  [false, true].flatMap fun gitRuns =>
    [false, true].flatMap fun inside =>
      factPrefixSamples.flatMap fun pre =>
        allTracks.flatMap fun track =>
          [false, true].map fun ignored =>
            { gitRuns := gitRuns, insideWorkTree := inside, pathPrefix := pre, track := track,
              ignored := ignored }

def locationSamples : List Location := [
  .ownRepo,
  .trackedSubdir ["svc"],
  .trackedSubdir ["services", "api"],
  .unindexedSubdir ["svc"],
  .ignoredInsideRepo ["copy"],
  .uninitializedSubmodule ["vendored"],
  .trackingUnknown ["svc"],
  .trackingUnknown [],
  .noRepo,
  .gitUnavailable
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
    "Path is an array of component strings. RootFacts is {\"gitRuns\": Bool, \"insideWorkTree\": Bool, \"pathPrefix\": null or Path, \"track\": \"tracked\"|\"gitlink\"|\"untracked\"|\"failed\", \"ignored\": Bool}.",
    "Location is \"ownRepo\" | [\"trackedSubdir\"|\"unindexedSubdir\"|\"ignoredInsideRepo\"|\"uninitializedSubmodule\"|\"trackingUnknown\", Path] | \"noRepo\" | \"gitUnavailable\". ReadTarget is \"workTree\" | [\"revision\", Bool] | [\"diff\", Bool, Bool]. ReadScope is [\"scoped\", Path] | [\"refuse\", \"ignored\"|\"notInIndex\"|\"absentFromRevision\"|\"uninitializedSubmodule\"|\"trackingUnknown\"] | \"noRepository\".",
    "classify input: RootFacts; output: Location. pinnedCommit input: {\"location\": Location, \"head\": null or Nat}; output: null or Nat. readScope input: {\"location\": Location, \"target\": ReadTarget}; output: ReadScope.",
    "toGit/fromGit input: {\"pathPrefix\": Path, \"path\": Path}; output: Path / null or Path. scopePaths input: {\"pathPrefix\": Path, \"paths\": [Path]}; output: [Path]. readPath input: {\"location\": Location, \"target\": ReadTarget, \"path\": Path}; output: null or Path."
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
      cases := locationSamples.flatMap fun location =>
        allTargets.map fun target =>
          case (Json.mkObj [("location", locationJson location), ("target", targetJson target)])
            (readScopeJson (readScope location target)) },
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
        allTargets.flatMap fun target =>
          pathSamples.map fun p =>
            case (Json.mkObj [
                ("location", locationJson location),
                ("target", targetJson target),
                ("path", pathJson p)
              ]) (optPathJson (readPath location target p)) }
  ]
}

end Nasca.Oracle.RepoScopeVectors
