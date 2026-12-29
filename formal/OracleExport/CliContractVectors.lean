/-
# Oracle vectors for `CliContract.lean`

* `precedenceRank` over all four `ValueSource` constructors.
* `resolveEffectiveValue` over all 16 presence combinations of
  `(flagVal, envVal, configVal, defaultVal)`.
* `configFormatRank` and `outputChannelRank` over all constructors.
* `hasConflict` and `activeFlagsConflict` over representative flag specs and
  active flag sets (verifying symmetry and transitive declaration lookup).
* `sortUniqueNat`, `sortUniqueFormats`, and `natListLt` over representative
  inputs including unsorted, duplicate, and prefix-comparable lists.
-/
import NascaProofs.CliContract
import OracleExport.Gen

namespace Nasca.Oracle.CliContractVectors

open Lean Nasca.CliContract Nasca.Oracle

def valueTypeJson : ValueType → Json
  | .bool => toJson "bool"
  | .string => toJson "string"
  | .int => toJson "int"
  | .float => toJson "float"
  | .path => toJson "path"
  | .enumVal values => arr [toJson "enumVal", toJson values]

def valueSourceName : ValueSource → String
  | .flag => "flag"
  | .env => "env"
  | .config => "config"
  | .defaultVal => "defaultVal"

def configFormatName : ConfigFormat → String
  | .json => "json"
  | .toml => "toml"
  | .yaml => "yaml"

def outputChannelName : OutputChannel → String
  | .stdout => "stdout"
  | .stderr => "stderr"
  | .jsonStdout => "jsonStdout"

def optNatListJson : Option (List Nat) → Json
  | none => Json.null
  | some xs => toJson xs

def flagSpecJson (flag : FlagSpec) : Json :=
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
    ("configKey", optNatListJson flag.configKey),
    ("helpProse", toJson flag.helpProse)
  ]

def positionalSpecJson (pos : PositionalSpec) : Json :=
  Json.mkObj [
    ("index", toJson pos.index),
    ("name", toJson pos.name),
    ("valueType", valueTypeJson pos.valueType),
    ("required", toJson pos.required),
    ("variadic", toJson pos.variadic),
    ("defaultVal", optNatJson pos.defaultVal),
    ("helpProse", toJson pos.helpProse)
  ]

def exitCodeSpecJson (ec : ExitCodeSpec) : Json :=
  Json.mkObj [
    ("code", toJson ec.code),
    ("category", toJson ec.category),
    ("meaningProse", toJson ec.meaningProse)
  ]

def configKeySpecJson (key : ConfigKeySpec) : Json :=
  Json.mkObj [
    ("keyPath", toJson key.keyPath),
    ("valueType", valueTypeJson key.valueType),
    ("required", toJson key.required),
    ("defaultVal", optNatJson key.defaultVal),
    ("descriptionProse", toJson key.descriptionProse)
  ]

def configSchemaSpecJson (cfg : ConfigSchemaSpec) : Json :=
  Json.mkObj [
    ("formats", arr (cfg.formats.map fun f => toJson (configFormatName f))),
    ("keys", arr (cfg.keys.map configKeySpecJson))
  ]

def outputSchemaSpecJson (out : OutputSchemaSpec) : Json :=
  Json.mkObj [
    ("channel", toJson (outputChannelName out.channel)),
    ("schemaId", toJson out.schemaId),
    ("descriptionProse", toJson out.descriptionProse)
  ]

def commandSpecJson (cmd : CommandSpec) : Json :=
  Json.mkObj [
    ("path", toJson cmd.path),
    ("aliases", toJson cmd.aliases),
    ("flags", arr (cmd.flags.map flagSpecJson)),
    ("positionals", arr (cmd.positionals.map positionalSpecJson)),
    ("exitCodes", arr (cmd.exitCodes.map exitCodeSpecJson)),
    ("outputs", arr (cmd.outputs.map outputSchemaSpecJson)),
    ("helpProse", toJson cmd.helpProse)
  ]

def cliContractJson (contract : CliContract) : Json :=
  Json.mkObj [
    ("name", toJson contract.name),
    ("commands", arr (contract.commands.map commandSpecJson)),
    ("config", configSchemaSpecJson contract.config),
    ("aboutProse", toJson contract.aboutProse)
  ]

def resolvedValueJson : Option (ValueSource × Nat) → Json
  | none => Json.null
  | some (src, v) => arr [toJson (valueSourceName src), toJson v]

def allValueSources : List ValueSource := [.flag, .env, .config, .defaultVal]
def allConfigFormats : List ConfigFormat := [.json, .toml, .yaml]
def allOutputChannels : List OutputChannel := [.stdout, .stderr, .jsonStdout]

def resolveCases : List (Option Nat × Option Nat × Option Nat × Option Nat) :=
  [none, some 10].flatMap fun f =>
    [none, some 20].flatMap fun e =>
      [none, some 30].flatMap fun c =>
        [none, some 40].map fun d => (f, e, c, d)

def sampleFlags : List FlagSpec := [
  { id := 1, shortName := some 101, longName := some 201, aliases := [301],
    valueType := .bool, defaultVal := none, repeatable := false, required := false,
    conflicts := [2], envVar := some 401, configKey := some [501], helpProse := 901 },
  { id := 2, shortName := some 102, longName := some 202, aliases := [],
    valueType := .string, defaultVal := some 1, repeatable := false, required := false,
    conflicts := [], envVar := none, configKey := none, helpProse := 902 },
  { id := 3, shortName := none, longName := some 203, aliases := [303, 302],
    valueType := .int, defaultVal := some 42, repeatable := true, required := false,
    conflicts := [4], envVar := some 403, configKey := some [501, 502], helpProse := 903 },
  { id := 4, shortName := none, longName := some 204, aliases := [],
    valueType := .enumVal [3, 1, 2], defaultVal := none, repeatable := false, required := true,
    conflicts := [3], envVar := none, configKey := none, helpProse := 904 }
]

def flagIdSamples : List Nat := [1, 2, 3, 4, 99]

def activeFlagSamples : List (List Nat) := [
  [],
  [1],
  [1, 3],
  [1, 2],
  [2, 1],
  [3, 4],
  [4, 3],
  [1, 3, 4],
  [2, 99]
]

def natListSamples : List (List Nat) := [
  [],
  [5],
  [1, 2, 3],
  [3, 2, 1],
  [3, 1, 2, 1, 3, 2],
  [7, 7, 7]
]

def formatListSamples : List (List ConfigFormat) := [
  [],
  [.json],
  [.yaml, .toml, .json],
  [.toml, .json, .toml, .yaml, .json],
  [.yaml, .yaml]
]

def pathSamples : List (List Nat) := [
  [],
  [1],
  [2],
  [1, 0],
  [1, 2],
  [2, 0]
]

def vectors : Vectors := {
  model := "CliContract"
  leanFile := "CliContract"
  notes := [
    encodingNote,
    "ValueType is \"bool\"|\"string\"|\"int\"|\"float\"|\"path\" or [\"enumVal\", [Nat]].",
    "ValueSource is \"flag\"|\"env\"|\"config\"|\"defaultVal\"; ConfigFormat is \"json\"|\"toml\"|\"yaml\"; OutputChannel is \"stdout\"|\"stderr\"|\"jsonStdout\".",
    "resolveEffectiveValue input: {\"flagVal\": Option Nat, \"envVal\": Option Nat, \"configVal\": Option Nat, \"defaultVal\": Option Nat}; output: null or [ValueSource, Nat].",
    "hasConflict input: {\"flags\": [FlagSpec], \"a\": Nat, \"b\": Nat}; activeFlagsConflict input: {\"flags\": [FlagSpec], \"active\": [Nat]}."
  ]
  fns := [
    { lean := "precedenceRank", rust := "model_precedence_rank",
      cases := allValueSources.map fun src =>
        case (toJson (valueSourceName src)) (toJson (precedenceRank src)) },
    { lean := "resolveEffectiveValue", rust := "model_resolve_effective_value",
      cases := resolveCases.map fun (f, e, c, d) =>
        case (Json.mkObj [
            ("flagVal", optNatJson f),
            ("envVal", optNatJson e),
            ("configVal", optNatJson c),
            ("defaultVal", optNatJson d)
          ]) (resolvedValueJson (resolveEffectiveValue f e c d)) },
    { lean := "configFormatRank", rust := "model_config_format_rank",
      cases := allConfigFormats.map fun fmt =>
        case (toJson (configFormatName fmt)) (toJson (configFormatRank fmt)) },
    { lean := "outputChannelRank", rust := "model_output_channel_rank",
      cases := allOutputChannels.map fun ch =>
        case (toJson (outputChannelName ch)) (toJson (outputChannelRank ch)) },
    { lean := "hasConflict", rust := "model_has_conflict",
      cases := flagIdSamples.flatMap fun a =>
        flagIdSamples.map fun b =>
          case (Json.mkObj [
              ("flags", arr (sampleFlags.map flagSpecJson)),
              ("a", toJson a),
              ("b", toJson b)
            ]) (toJson (hasConflict sampleFlags a b)) },
    { lean := "activeFlagsConflict", rust := "model_active_flags_conflict",
      cases := activeFlagSamples.map fun active =>
        case (Json.mkObj [
            ("flags", arr (sampleFlags.map flagSpecJson)),
            ("active", toJson active)
          ]) (toJson (activeFlagsConflict sampleFlags active)) },
    { lean := "sortUniqueNat", rust := "model_sort_unique_nat",
      cases := natListSamples.map fun xs =>
        case (toJson xs) (toJson (sortUniqueNat xs)) },
    { lean := "sortUniqueFormats", rust := "model_sort_unique_formats",
      cases := formatListSamples.map fun xs =>
        case (arr (xs.map fun f => toJson (configFormatName f)))
          (arr ((sortUniqueFormats xs).map fun f => toJson (configFormatName f))) },
    { lean := "natListLt", rust := "model_nat_list_lt",
      cases := pathSamples.flatMap fun a =>
        pathSamples.map fun b =>
          case (Json.mkObj [("a", toJson a), ("b", toJson b)])
            (toJson (natListLt a b)) }
  ]
}

end Nasca.Oracle.CliContractVectors
