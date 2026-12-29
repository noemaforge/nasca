/-
# Oracle vectors for `CliFingerprint.lean`

* `canonicalValueType` over scalar types and unsorted/duplicate `enumVal`s.
* `canonicalFlag` stripping prose and sorting/deduping aliases, conflicts, and
  enum values.
* `cliFingerprint` on base, prose-edited, permuted, and version-bumped CLI
  contracts.
* `diffCliFingerprints` on equal, prose-edited, permuted, contract-name changed,
  command added/missing/changed, config-formats changed, config-key
  added/missing/changed, multi-delta, and ordering-only fallback pairs.
-/
import NascaProofs.CliFingerprint
import OracleExport.CliContractVectors
import OracleExport.FingerprintVectors
import OracleExport.Gen

namespace Nasca.Oracle.CliFingerprintVectors

open Lean Nasca.CliContract Nasca.CliFingerprint Nasca.Oracle
open Nasca.Oracle.CliContractVectors
open Nasca.Oracle.FingerprintVectors (deltaClassName)

def flagViewJson (flag : FlagView) : Json :=
  Json.mkObj [
    ("id", toJson flag.id),
    ("shortName", optNatJson flag.shortName),
    ("longName", optNatJson flag.longName),
    ("aliases", toJson flag.aliases),
    ("valueType", valueTypeJson flag.valueType),
    ("defaultVal", optNatJson flag.defaultVal),
    ("repeatable", toJson flag.repeatable),
    ("required", toJson flag.required),
    ("conflicts", toJson flag.conflicts),
    ("envVar", optNatJson flag.envVar),
    ("configKey", optNatListJson flag.configKey)
  ]

def positionalViewJson (pos : PositionalView) : Json :=
  Json.mkObj [
    ("index", toJson pos.index),
    ("name", toJson pos.name),
    ("valueType", valueTypeJson pos.valueType),
    ("required", toJson pos.required),
    ("variadic", toJson pos.variadic),
    ("defaultVal", optNatJson pos.defaultVal)
  ]

def exitCodeViewJson (ec : ExitCodeView) : Json :=
  Json.mkObj [
    ("code", toJson ec.code),
    ("category", toJson ec.category)
  ]

def outputViewJson (out : OutputView) : Json :=
  Json.mkObj [
    ("channel", toJson (outputChannelName out.channel)),
    ("schemaId", toJson out.schemaId)
  ]

def configKeyViewJson (key : ConfigKeyView) : Json :=
  Json.mkObj [
    ("keyPath", toJson key.keyPath),
    ("valueType", valueTypeJson key.valueType),
    ("required", toJson key.required),
    ("defaultVal", optNatJson key.defaultVal)
  ]

def configSchemaViewJson (cfg : ConfigSchemaView) : Json :=
  Json.mkObj [
    ("formats", arr (cfg.formats.map fun f => toJson (configFormatName f))),
    ("keys", arr (cfg.keys.map configKeyViewJson))
  ]

def commandViewJson (cmd : CommandView) : Json :=
  Json.mkObj [
    ("path", toJson cmd.path),
    ("aliases", toJson cmd.aliases),
    ("flags", arr (cmd.flags.map flagViewJson)),
    ("positionals", arr (cmd.positionals.map positionalViewJson)),
    ("exitCodes", arr (cmd.exitCodes.map exitCodeViewJson)),
    ("outputs", arr (cmd.outputs.map outputViewJson))
  ]

def cliFingerprintJson (fp : CliFingerprint) : Json :=
  Json.mkObj [
    ("version", toJson fp.version),
    ("name", toJson fp.name),
    ("commands", arr (fp.commands.map commandViewJson)),
    ("config", configSchemaViewJson fp.config)
  ]

def cliDeltaTargetJson : CliDeltaTarget → Json
  | .contractName name => arr [toJson "contractName", toJson name]
  | .command path => arr [toJson "command", toJson path]
  | .configFormats => toJson "configFormats"
  | .configKey keyPath => arr [toJson "configKey", toJson keyPath]

def cliDeltaJson (delta : CliDelta) : Json :=
  Json.mkObj [
    ("deltaClass", toJson (deltaClassName delta.deltaClass)),
    ("target", cliDeltaTargetJson delta.target)
  ]

def valueTypeSamples : List ValueType := [
  .bool,
  .string,
  .int,
  .float,
  .path,
  .enumVal [],
  .enumVal [3, 1, 2, 1],
  .enumVal [10, 5, 10]
]

def cmdRoot : CommandSpec := {
  path := [1],
  aliases := [12, 11, 12],
  flags := [
    { id := 20, shortName := some 118, longName := some 1002, aliases := [2002, 2001],
      valueType := .bool, defaultVal := some 0, repeatable := true, required := false,
      conflicts := [10, 30, 10], envVar := some 3002, configKey := some [1, 2],
      helpProse := 5002 },
    { id := 10, shortName := some 113, longName := some 1001, aliases := [],
      valueType := .enumVal [4, 2, 2, 1], defaultVal := some 1, repeatable := false,
      required := false, conflicts := [20], envVar := none, configKey := none,
      helpProse := 5001 }
  ],
  positionals := [
    { index := 1, name := 402, valueType := .path, required := false, variadic := true,
      defaultVal := none, helpProse := 6002 },
    { index := 0, name := 401, valueType := .string, required := true, variadic := false,
      defaultVal := none, helpProse := 6001 }
  ],
  exitCodes := [
    { code := 2, category := 20, meaningProse := 7002 },
    { code := 0, category := 10, meaningProse := 7001 }
  ],
  outputs := [
    { channel := .jsonStdout, schemaId := 50, descriptionProse := 8002 },
    { channel := .stdout, schemaId := 10, descriptionProse := 8001 },
    { channel := .stdout, schemaId := 10, descriptionProse := 8009 }
  ],
  helpProse := 4001
}

def cmdSub : CommandSpec := {
  path := [1, 2],
  aliases := [],
  flags := [
    { id := 30, shortName := none, longName := some 1003, aliases := [],
      valueType := .int, defaultVal := some 8080, repeatable := false, required := false,
      conflicts := [], envVar := some 3003, configKey := some [2, 1], helpProse := 5003 }
  ],
  positionals := [],
  exitCodes := [
    { code := 0, category := 10, meaningProse := 7003 },
    { code := 3, category := 30, meaningProse := 7004 }
  ],
  outputs := [
    { channel := .stderr, schemaId := 99, descriptionProse := 8003 }
  ],
  helpProse := 4002
}

def baseCliContract : CliContract := {
  name := 100,
  commands := [cmdSub, cmdRoot],
  config := {
    formats := [.yaml, .json, .yaml],
    keys := [
      { keyPath := [2, 1], valueType := .int, required := false,
        defaultVal := some 8080, descriptionProse := 9002 },
      { keyPath := [1, 2], valueType := .bool, required := true,
        defaultVal := none, descriptionProse := 9001 }
    ]
  },
  aboutProse := 3000
}

def proseEditedCliContract : CliContract :=
  editProseContract baseCliContract
    (fun n => n + 11) (fun n => n + 22) (fun n => n + 33) (fun n => n + 44)
    (fun n => n + 55) (fun n => n + 66) (fun n => n + 77)

def permutedCliContract : CliContract := {
  name := baseCliContract.name,
  commands := [
    { cmdRoot with
      aliases := cmdRoot.aliases.reverse,
      flags := cmdRoot.flags.reverse,
      positionals := cmdRoot.positionals.reverse,
      exitCodes := cmdRoot.exitCodes.reverse,
      outputs := cmdRoot.outputs.reverse },
    { cmdSub with exitCodes := cmdSub.exitCodes.reverse }
  ],
  config := {
    formats := [.json, .yaml],
    keys := baseCliContract.config.keys.reverse
  },
  aboutProse := 99999
}

def baseCliFp : CliFingerprint := cliFingerprint 1 baseCliContract
def proseCliFp : CliFingerprint := cliFingerprint 1 proseEditedCliContract
def permCliFp : CliFingerprint := cliFingerprint 1 permutedCliContract
def v2CliFp : CliFingerprint := cliFingerprint 2 baseCliContract

def nameChangedFp : CliFingerprint :=
  { baseCliFp with name := 200 }

def extraCmdView : CommandView :=
  canonicalCommand {
    path := [2],
    aliases := [21],
    flags := [],
    positionals := [],
    exitCodes := [{ code := 0, category := 10, meaningProse := 1 }],
    outputs := [],
    helpProse := 1
  }

def cmdAddedFp : CliFingerprint :=
  { baseCliFp with commands := sortCommands (baseCliFp.commands ++ [extraCmdView]) }

def cmdMissingFp : CliFingerprint :=
  { baseCliFp with commands := baseCliFp.commands.filter (fun c => c.path != [1, 2]) }

def cmdChangedFp : CliFingerprint :=
  { baseCliFp with
    commands := baseCliFp.commands.map fun c =>
      if c.path = [1, 2] then { c with aliases := [77] } else c }

def formatsChangedFp : CliFingerprint :=
  { baseCliFp with
    config := { baseCliFp.config with formats := sortUniqueFormats [.json, .toml, .yaml] } }

def extraKeyView : ConfigKeyView :=
  { keyPath := [3], valueType := .float, required := false, defaultVal := none }

def keyAddedFp : CliFingerprint :=
  { baseCliFp with
    config := { baseCliFp.config with
      keys := sortConfigKeys (baseCliFp.config.keys ++ [extraKeyView]) } }

def keyMissingFp : CliFingerprint :=
  { baseCliFp with
    config := { baseCliFp.config with
      keys := baseCliFp.config.keys.filter (fun k => k.keyPath != [2, 1]) } }

def keyChangedFp : CliFingerprint :=
  { baseCliFp with
    config := { baseCliFp.config with
      keys := baseCliFp.config.keys.map fun k =>
        if k.keyPath = [1, 2] then { k with required := false } else k } }

def multiDeltaFp : CliFingerprint :=
  { nameChangedFp with
    commands := cmdAddedFp.commands.filter (fun c => c.path != [1, 2]),
    config := { formats := [.toml], keys := keyAddedFp.config.keys } }

def reorderedUncanonicalFp : CliFingerprint :=
  { baseCliFp with commands := baseCliFp.commands.reverse }

def cliDiffCases : List (CliFingerprint × CliFingerprint) := [
  (baseCliFp, baseCliFp),
  (baseCliFp, proseCliFp),
  (baseCliFp, permCliFp),
  (baseCliFp, v2CliFp),
  (baseCliFp, nameChangedFp),
  (baseCliFp, cmdAddedFp),
  (baseCliFp, cmdMissingFp),
  (baseCliFp, cmdChangedFp),
  (baseCliFp, formatsChangedFp),
  (baseCliFp, keyAddedFp),
  (baseCliFp, keyMissingFp),
  (baseCliFp, keyChangedFp),
  (baseCliFp, multiDeltaFp),
  (baseCliFp, reorderedUncanonicalFp),
  (cmdAddedFp, baseCliFp)
]

def vectors : Vectors := {
  model := "CliFingerprint"
  leanFile := "CliFingerprint"
  notes := [
    encodingNote,
    "CliFingerprint strips all prose fields and canonically sorts commands (by path), aliases, flags (by id), flag aliases/conflicts/enum values, positionals (by index), exitCodes (by code), outputs (by (channelRank, schemaId)), config formats (by rank), and config keys (by keyPath).",
    "CliDeltaTarget is [\"contractName\", Nat] | [\"command\", [Nat]] | \"configFormats\" | [\"configKey\", [Nat]].",
    "CliDelta is {\"deltaClass\": \"added\"|\"missing\"|\"changed\", \"target\": CliDeltaTarget}.",
    "cliFingerprint input: {\"version\": Nat, \"contract\": CliContract}; diffCliFingerprints input: {\"from\": CliFingerprint, \"to\": CliFingerprint}."
  ]
  fns := [
    { lean := "canonicalValueType", rust := "model_canonical_value_type",
      cases := valueTypeSamples.map fun vt =>
        case (valueTypeJson vt) (valueTypeJson (canonicalValueType vt)) },
    { lean := "canonicalFlag", rust := "model_canonical_flag",
      cases := (cmdRoot.flags ++ cmdSub.flags).map fun flag =>
        case (flagSpecJson flag) (flagViewJson (canonicalFlag flag)) },
    { lean := "cliFingerprint", rust := "model_cli_fingerprint",
      cases := [
        (1, baseCliContract),
        (1, proseEditedCliContract),
        (1, permutedCliContract),
        (2, baseCliContract)
      ].map fun (ver, contract) =>
        case (Json.mkObj [("version", toJson ver), ("contract", cliContractJson contract)])
          (cliFingerprintJson (cliFingerprint ver contract)) },
    { lean := "diffCliFingerprints", rust := "model_diff_cli_fingerprints",
      cases := cliDiffCases.map fun (fromDoc, toDoc) =>
        case (Json.mkObj [("from", cliFingerprintJson fromDoc), ("to", cliFingerprintJson toDoc)])
          (arr ((diffCliFingerprints fromDoc toDoc).map cliDeltaJson)) }
  ]
}

end Nasca.Oracle.CliFingerprintVectors
