/-
# `lake exe oracle`: write the differential-oracle vectors

Evaluates every Lean model listed in `allVectors` over exhaustive or fixed
representative inputs and writes one JSON file per model to `formal/oracle/` (or to the directory given as the only
argument). `src/core/formal_oracle.rs` replays the inputs through the Rust
`src/core/` functions and asserts the same outputs. See `formal/README.md`,
"Differential oracle", and the encoding note in each JSON file.
-/
import OracleExport.Gen
import OracleExport.EvidenceVectors
import OracleExport.CitationVectors
import OracleExport.DiscoveryVectors
import OracleExport.MergeVectors
import OracleExport.ProbeVectors
import OracleExport.BriefVectors
import OracleExport.FingerprintVectors
import OracleExport.PortGateVectors
import OracleExport.RepoScopeVectors
import OracleExport.ClaimScanVectors
import OracleExport.LexicalVectors
import OracleExport.RouteAnchorVectors
import OracleExport.BundleVectors
import OracleExport.ProbeReplayVectors
import OracleExport.ParamKeyVectors
import OracleExport.LockVectors
import OracleExport.BundleTrustVectors
import OracleExport.ContextVectors
import OracleExport.SchemaInlineVectors
import OracleExport.ConstraintVectors
import OracleExport.GapSummaryVectors
import OracleExport.SecurityVectors
import OracleExport.ServeVectors
import OracleExport.CliContractVectors
import OracleExport.CliFingerprintVectors
import OracleExport.CliPortGateVectors
import OracleExport.SseContractVectors
import OracleExport.FileContractVectors
import OracleExport.SqliteContractVectors

open Nasca.Oracle

def allVectors : List Vectors := [
  EvidenceVectors.vectors,
  CitationVectors.vectors,
  DiscoveryVectors.vectors,
  MergeVectors.vectors,
  ProbeVectors.vectors,
  BriefVectors.vectors,
  FingerprintVectors.vectors,
  PortGateVectors.vectors,
  RepoScopeVectors.vectors,
  ClaimScanVectors.vectors,
  LexicalVectors.vectors,
  RouteAnchorVectors.vectors,
  BundleVectors.vectors,
  ProbeReplayVectors.vectors,
  ParamKeyVectors.vectors,
  LockVectors.vectors,
  BundleTrustVectors.vectors,
  ContextVectors.vectors,
  SchemaInlineVectors.vectors,
  ConstraintVectors.vectors,
  GapSummaryVectors.vectors,
  SecurityVectors.vectors,
  ServeVectors.vectors,
  CliContractVectors.vectors,
  CliFingerprintVectors.vectors,
  CliPortGateVectors.vectors,
  SseContractVectors.vectors,
  FileContractVectors.vectors,
  SqliteContractVectors.vectors
]

def main (args : List String) : IO UInt32 := do
  if args.length > 1 then
    IO.eprintln "usage: lake exe oracle [OUT_DIR]"
    return 2
  let dir : System.FilePath :=
    match args with
    | [d] => d
    | _ => "oracle"
  IO.FS.createDirAll dir
  for v in allVectors do
    let path := dir / s!"{v.model}.json"
    IO.FS.writeFile path v.render
    IO.println s!"wrote {path}"
  return 0
