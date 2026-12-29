/-
# CLI structural fingerprint model

Models the canonical structural-vs-prose projection, deterministic sorting,
and classified structural diffing for CLI contracts (issue #217).

## Abstractions

* Every prose field (`aboutProse`, `CommandSpec.helpProse`, `FlagSpec.helpProse`,
  `PositionalSpec.helpProse`, `ExitCodeSpec.meaningProse`,
  `OutputSchemaSpec.descriptionProse`, `ConfigKeySpec.descriptionProse`) is
  stripped during canonicalization into `CliFingerprint`.
* Collections are canonically ordered: commands by `path` (`natListLt`),
  command aliases and flag aliases/conflicts/enum values by `natLt` (deduped),
  flags by `id`, positionals by `index`, exit codes by `code`, outputs by
  `(outputChannelRank, schemaId)` (deduped), config formats by `configFormatRank`
  (deduped), and config keys by `keyPath` (`natListLt`).
* `diffCliFingerprints` classifies contract name, command, config format, and
  config key changes into `CliDelta` items using `Nasca.Fingerprint.DeltaClass`.

## Boundary

Not modelled here: hashing canonical views to SHA-256 digests, CLI text
rendering, or source-language parser extraction. Those stay in Rust; this file
proves determinism, prose-edit invariance, permutation invariance, diff
completeness, and structural change detection over the finite model.
-/
import NascaProofs.CliContract
import NascaProofs.Fingerprint

namespace Nasca.CliFingerprint

open Nasca.CliContract
open Nasca.Fingerprint (DeltaClass)

/-- Canonicalize a `ValueType` by sorting and deduplicating enum values. -/
def canonicalValueType : ValueType → ValueType
  | .enumVal values => .enumVal (sortUniqueNat values)
  | other => other

/-- Canonical structural view of a CLI flag (prose stripped). -/
structure FlagView where
  id : Nat
  shortName : Option Nat
  longName : Option Nat
  aliases : List Nat
  valueType : ValueType
  defaultVal : Option Nat
  repeatable : Bool
  required : Bool
  conflicts : List Nat
  envVar : Option Nat
  configKey : Option (List Nat)
  deriving DecidableEq, Repr

/-- Canonical structural view of a positional argument (prose stripped). -/
structure PositionalView where
  index : Nat
  name : Nat
  valueType : ValueType
  required : Bool
  variadic : Bool
  defaultVal : Option Nat
  deriving DecidableEq, Repr

/-- Canonical structural view of an exit code (prose stripped). -/
structure ExitCodeView where
  code : Nat
  category : Nat
  deriving DecidableEq, Repr

/-- Canonical structural view of a command output schema (prose stripped). -/
structure OutputView where
  channel : OutputChannel
  schemaId : Nat
  deriving DecidableEq, Repr

/-- Canonical structural view of a config key (prose stripped). -/
structure ConfigKeyView where
  keyPath : List Nat
  valueType : ValueType
  required : Bool
  defaultVal : Option Nat
  deriving DecidableEq, Repr

/-- Canonical structural view of a configuration schema. -/
structure ConfigSchemaView where
  formats : List ConfigFormat
  keys : List ConfigKeyView
  deriving DecidableEq, Repr

/-- Canonical structural view of a CLI command (prose stripped). -/
structure CommandView where
  path : List Nat
  aliases : List Nat
  flags : List FlagView
  positionals : List PositionalView
  exitCodes : List ExitCodeView
  outputs : List OutputView
  deriving DecidableEq, Repr

/-- Canonical structural fingerprint of a CLI contract. -/
structure CliFingerprint where
  version : Nat
  name : Nat
  commands : List CommandView
  config : ConfigSchemaView
  deriving DecidableEq, Repr

/-- Strict order on `OutputView` by `(outputChannelRank, schemaId)`. -/
def outputViewLt (a b : OutputView) : Bool :=
  natPairLt (outputChannelRank a.channel, a.schemaId)
    (outputChannelRank b.channel, b.schemaId)

/-- Canonical flag projection. -/
def canonicalFlag (flag : FlagSpec) : FlagView :=
  { id := flag.id,
    shortName := flag.shortName,
    longName := flag.longName,
    aliases := sortUniqueNat flag.aliases,
    valueType := canonicalValueType flag.valueType,
    defaultVal := flag.defaultVal,
    repeatable := flag.repeatable,
    required := flag.required,
    conflicts := sortUniqueNat flag.conflicts,
    envVar := flag.envVar,
    configKey := flag.configKey }

/-- Canonical positional projection. -/
def canonicalPositional (pos : PositionalSpec) : PositionalView :=
  { index := pos.index,
    name := pos.name,
    valueType := canonicalValueType pos.valueType,
    required := pos.required,
    variadic := pos.variadic,
    defaultVal := pos.defaultVal }

/-- Canonical exit code projection. -/
def canonicalExitCode (ec : ExitCodeSpec) : ExitCodeView :=
  { code := ec.code, category := ec.category }

/-- Canonical output projection. -/
def canonicalOutput (out : OutputSchemaSpec) : OutputView :=
  { channel := out.channel, schemaId := out.schemaId }

/-- Canonical config key projection. -/
def canonicalConfigKey (key : ConfigKeySpec) : ConfigKeyView :=
  { keyPath := key.keyPath,
    valueType := canonicalValueType key.valueType,
    required := key.required,
    defaultVal := key.defaultVal }

/-- Sort flag views by ascending `id`. -/
def sortFlags (flags : List FlagView) : List FlagView :=
  sortByOrder natLt (fun f => f.id) flags

/-- Sort positional views by ascending `index`. -/
def sortPositionals (positionals : List PositionalView) : List PositionalView :=
  sortByOrder natLt (fun p => p.index) positionals

/-- Sort exit code views by ascending `code`. -/
def sortExitCodes (exitCodes : List ExitCodeView) : List ExitCodeView :=
  sortByOrder natLt (fun e => e.code) exitCodes

/-- Sort and deduplicate output views by `(outputChannelRank, schemaId)`. -/
def sortUniqueOutputs (outputs : List OutputView) : List OutputView :=
  sortUniqueByOrder outputViewLt outputs

/-- Sort config key views by lexicographic `keyPath`. -/
def sortConfigKeys (keys : List ConfigKeyView) : List ConfigKeyView :=
  sortByOrder natListLt (fun k => k.keyPath) keys

/-- Sort command views by lexicographic `path`. -/
def sortCommands (commands : List CommandView) : List CommandView :=
  sortByOrder natListLt (fun c => c.path) commands

/-- Canonical command projection. -/
def canonicalCommand (cmd : CommandSpec) : CommandView :=
  { path := cmd.path,
    aliases := sortUniqueNat cmd.aliases,
    flags := sortFlags (cmd.flags.map canonicalFlag),
    positionals := sortPositionals (cmd.positionals.map canonicalPositional),
    exitCodes := sortExitCodes (cmd.exitCodes.map canonicalExitCode),
    outputs := sortUniqueOutputs (cmd.outputs.map canonicalOutput) }

/-- Canonical config schema projection. -/
def canonicalConfigSchema (cfg : ConfigSchemaSpec) : ConfigSchemaView :=
  { formats := sortUniqueFormats cfg.formats,
    keys := sortConfigKeys (cfg.keys.map canonicalConfigKey) }

/-- Build the canonical structural fingerprint of a CLI contract at `version`. -/
def cliFingerprint (version : Nat) (contract : CliContract) : CliFingerprint :=
  { version := version,
    name := contract.name,
    commands := sortCommands (contract.commands.map canonicalCommand),
    config := canonicalConfigSchema contract.config }

/-- Rewrite every prose field in a `CliContract` using arbitrary functions. -/
def editProseContract (contract : CliContract)
    (fAbout fCmdHelp fFlagHelp fPosHelp fExitMeaning fOutDesc fKeyDesc : Nat → Nat) :
    CliContract :=
  { contract with
    aboutProse := fAbout contract.aboutProse,
    commands := contract.commands.map fun cmd =>
      { cmd with
        helpProse := fCmdHelp cmd.helpProse,
        flags := cmd.flags.map fun flag =>
          { flag with helpProse := fFlagHelp flag.helpProse },
        positionals := cmd.positionals.map fun pos =>
          { pos with helpProse := fPosHelp pos.helpProse },
        exitCodes := cmd.exitCodes.map fun ec =>
          { ec with meaningProse := fExitMeaning ec.meaningProse },
        outputs := cmd.outputs.map fun out =>
          { out with descriptionProse := fOutDesc out.descriptionProse } },
    config :=
      { contract.config with
        keys := contract.config.keys.map fun key =>
          { key with descriptionProse := fKeyDesc key.descriptionProse } } }

/-! ## Structural CLI diffing -/

/-- Target element identified by a CLI structural delta. -/
inductive CliDeltaTarget
  | contractName (name : Nat)
  | command (path : List Nat)
  | configFormats
  | configKey (keyPath : List Nat)
  deriving DecidableEq, Repr

/-- One structural delta between two CLI fingerprints. -/
structure CliDelta where
  deltaClass : DeltaClass
  target : CliDeltaTarget
  deriving DecidableEq, Repr

/-- Whether a command path appears in a command list. -/
def hasCommandPath (path : List Nat) : List CommandView → Bool
  | [] => false
  | cmd :: rest =>
    if cmd.path = path then true else hasCommandPath path rest

/-- First command view matching `path`. -/
def findCommandByPath (path : List Nat) : List CommandView → Option CommandView
  | [] => none
  | cmd :: rest =>
    if cmd.path = path then some cmd else findCommandByPath path rest

/-- Whether a config key path appears in a config key list. -/
def hasConfigKeyPath (keyPath : List Nat) : List ConfigKeyView → Bool
  | [] => false
  | key :: rest =>
    if key.keyPath = keyPath then true else hasConfigKeyPath keyPath rest

/-- First config key view matching `keyPath`. -/
def findConfigKeyByPath (keyPath : List Nat) : List ConfigKeyView → Option ConfigKeyView
  | [] => none
  | key :: rest =>
    if key.keyPath = keyPath then some key else findConfigKeyByPath keyPath rest

/-- Contract name diff. -/
def diffContractName (fromName toName : Nat) : List CliDelta :=
  if fromName = toName then []
  else [{ deltaClass := .changed, target := .contractName toName }]

/-- Unfiltered command list diff body. -/
def commandDiffBase (fromCmds toCmds : List CommandView) : List CliDelta :=
  let missing :=
    (fromCmds.filter (fun c => !hasCommandPath c.path toCmds)).map
      (fun c => { deltaClass := .missing, target := .command c.path })
  let added :=
    (toCmds.filter (fun c => !hasCommandPath c.path fromCmds)).map
      (fun c => { deltaClass := .added, target := .command c.path })
  let changed :=
    (fromCmds.filter (fun c =>
      match findCommandByPath c.path toCmds with
      | none => false
      | some candidate => decide (candidate ≠ c))).map
      (fun c => { deltaClass := .changed, target := .command c.path })
  missing ++ added ++ changed

/-- Command list diff: missing, added, and changed commands, with non-empty
fallback when lists differ only by order or duplicates. -/
def diffCommands (fromCmds toCmds : List CommandView) : List CliDelta :=
  if fromCmds = toCmds then []
  else
    let base := commandDiffBase fromCmds toCmds
    if base.isEmpty then [{ deltaClass := .changed, target := .command [] }]
    else base

/-- Config formats diff. -/
def diffConfigFormats (fromFormats toFormats : List ConfigFormat) : List CliDelta :=
  if fromFormats = toFormats then []
  else [{ deltaClass := .changed, target := .configFormats }]

/-- Unfiltered config key list diff body. -/
def configKeyDiffBase (fromKeys toKeys : List ConfigKeyView) : List CliDelta :=
  let missing :=
    (fromKeys.filter (fun k => !hasConfigKeyPath k.keyPath toKeys)).map
      (fun k => { deltaClass := .missing, target := .configKey k.keyPath })
  let added :=
    (toKeys.filter (fun k => !hasConfigKeyPath k.keyPath fromKeys)).map
      (fun k => { deltaClass := .added, target := .configKey k.keyPath })
  let changed :=
    (fromKeys.filter (fun k =>
      match findConfigKeyByPath k.keyPath toKeys with
      | none => false
      | some candidate => decide (candidate ≠ k))).map
      (fun k => { deltaClass := .changed, target := .configKey k.keyPath })
  missing ++ added ++ changed

/-- Config key list diff: missing, added, and changed keys, with non-empty
fallback when lists differ only by order or duplicates. -/
def diffConfigKeys (fromKeys toKeys : List ConfigKeyView) : List CliDelta :=
  if fromKeys = toKeys then []
  else
    let base := configKeyDiffBase fromKeys toKeys
    if base.isEmpty then [{ deltaClass := .changed, target := .configKey [] }]
    else base

/-- Diff two CLI fingerprints deterministically into classified `CliDelta`s. -/
def diffCliFingerprints (fromDoc toDoc : CliFingerprint) : List CliDelta :=
  diffContractName fromDoc.name toDoc.name ++
    diffCommands fromDoc.commands toDoc.commands ++
    diffConfigFormats fromDoc.config.formats toDoc.config.formats ++
    diffConfigKeys fromDoc.config.keys toDoc.config.keys

/-! ## Supporting lemmas -/

theorem outputViewLt_strictLinearOrder : StrictLinearOrder outputViewLt where
  irrefl := fun x => natPairLt_strictLinearOrder.irrefl _
  trans := fun x y z hxy hyz => natPairLt_strictLinearOrder.trans _ _ _ hxy hyz
  total := fun x y hne => by
    apply natPairLt_strictLinearOrder.total
    intro hpair
    apply hne
    rcases x with ⟨cx, sx⟩
    rcases y with ⟨cy, sy⟩
    simp only [Prod.mk.injEq] at hpair
    rcases hpair with ⟨hcEq, hsEq⟩
    have hc := outputChannelRank_injective cx cy hcEq
    subst hc
    subst hsEq
    rfl

private theorem keysUnique_map_canonicalFlag {flags : List FlagSpec}
    (hunique : KeysUnique (fun f : FlagSpec => f.id) flags) :
    KeysUnique (fun f : FlagView => f.id) (flags.map canonicalFlag) := by
  intro a ha b hb hk
  rcases List.mem_map.mp ha with ⟨a0, ha0, rfl⟩
  rcases List.mem_map.mp hb with ⟨b0, hb0, rfl⟩
  have heq := hunique a0 ha0 b0 hb0 hk
  subst heq
  rfl

private theorem keysUnique_map_canonicalPositional {positionals : List PositionalSpec}
    (hunique : KeysUnique (fun p : PositionalSpec => p.index) positionals) :
    KeysUnique (fun p : PositionalView => p.index) (positionals.map canonicalPositional) := by
  intro a ha b hb hk
  rcases List.mem_map.mp ha with ⟨a0, ha0, rfl⟩
  rcases List.mem_map.mp hb with ⟨b0, hb0, rfl⟩
  have heq := hunique a0 ha0 b0 hb0 hk
  subst heq
  rfl

private theorem keysUnique_map_canonicalExitCode {exitCodes : List ExitCodeSpec}
    (hunique : KeysUnique (fun e : ExitCodeSpec => e.code) exitCodes) :
    KeysUnique (fun e : ExitCodeView => e.code) (exitCodes.map canonicalExitCode) := by
  intro a ha b hb hk
  rcases List.mem_map.mp ha with ⟨a0, ha0, rfl⟩
  rcases List.mem_map.mp hb with ⟨b0, hb0, rfl⟩
  have heq := hunique a0 ha0 b0 hb0 hk
  subst heq
  rfl

private theorem keysUnique_map_canonicalConfigKey {keys : List ConfigKeySpec}
    (hunique : KeysUnique (fun k : ConfigKeySpec => k.keyPath) keys) :
    KeysUnique (fun k : ConfigKeyView => k.keyPath) (keys.map canonicalConfigKey) := by
  intro a ha b hb hk
  rcases List.mem_map.mp ha with ⟨a0, ha0, rfl⟩
  rcases List.mem_map.mp hb with ⟨b0, hb0, rfl⟩
  have heq := hunique a0 ha0 b0 hb0 hk
  subst heq
  rfl

private theorem keysUnique_map_canonicalCommand {commands : List CommandSpec}
    (hunique : KeysUnique (fun c : CommandSpec => c.path) commands) :
    KeysUnique (fun c : CommandView => c.path) (commands.map canonicalCommand) := by
  intro a ha b hb hk
  rcases List.mem_map.mp ha with ⟨a0, ha0, rfl⟩
  rcases List.mem_map.mp hb with ⟨b0, hb0, rfl⟩
  have heq := hunique a0 ha0 b0 hb0 hk
  subst heq
  rfl

private theorem diffCommands_ne_nil (fromCmds toCmds : List CommandView)
    (hne : fromCmds ≠ toCmds) :
    diffCommands fromCmds toCmds ≠ [] := by
  unfold diffCommands
  simp only [hne, ite_false]
  cases hb : (commandDiffBase fromCmds toCmds).isEmpty with
  | true => simp
  | false =>
    simp only [Bool.false_eq_true, ite_false]
    intro hnil
    rw [hnil] at hb
    simp at hb

theorem diffCommands_eq_nil_iff (fromCmds toCmds : List CommandView) :
    diffCommands fromCmds toCmds = [] ↔ fromCmds = toCmds := by
  by_cases h : fromCmds = toCmds
  · simp [diffCommands, h]
  · constructor
    · intro hnil; exact absurd hnil (diffCommands_ne_nil fromCmds toCmds h)
    · intro heq; exact absurd heq h

private theorem diffConfigKeys_ne_nil (fromKeys toKeys : List ConfigKeyView)
    (hne : fromKeys ≠ toKeys) :
    diffConfigKeys fromKeys toKeys ≠ [] := by
  unfold diffConfigKeys
  simp only [hne, ite_false]
  cases hb : (configKeyDiffBase fromKeys toKeys).isEmpty with
  | true => simp
  | false =>
    simp only [Bool.false_eq_true, ite_false]
    intro hnil
    rw [hnil] at hb
    simp at hb

theorem diffConfigKeys_eq_nil_iff (fromKeys toKeys : List ConfigKeyView) :
    diffConfigKeys fromKeys toKeys = [] ↔ fromKeys = toKeys := by
  by_cases h : fromKeys = toKeys
  · simp [diffConfigKeys, h]
  · constructor
    · intro hnil; exact absurd hnil (diffConfigKeys_ne_nil fromKeys toKeys h)
    · intro heq; exact absurd heq h

theorem hasCommandPath_true_iff (path : List Nat) (cmds : List CommandView) :
    hasCommandPath path cmds = true ↔ ∃ cmd ∈ cmds, cmd.path = path := by
  induction cmds with
  | nil => simp [hasCommandPath]
  | cons cmd rest ih =>
    unfold hasCommandPath
    by_cases h : cmd.path = path
    · simp [h]
    · simp [h, ih]

theorem hasConfigKeyPath_true_iff (keyPath : List Nat) (keys : List ConfigKeyView) :
    hasConfigKeyPath keyPath keys = true ↔ ∃ key ∈ keys, key.keyPath = keyPath := by
  induction keys with
  | nil => simp [hasConfigKeyPath]
  | cons key rest ih =>
    unfold hasConfigKeyPath
    by_cases h : key.keyPath = keyPath
    · simp [h]
    · simp [h, ih]

/-! ## Public theorems -/

/-- Determinism: the same version and contract yield the same fingerprint. -/
theorem cli_fingerprint_deterministic (version : Nat) (contract : CliContract) :
    cliFingerprint version contract = cliFingerprint version contract :=
  rfl

/-- Prose-edit invariance: rewriting any combination of prose fields across
the contract, commands, flags, positionals, exit codes, outputs, and config
keys never changes the canonical fingerprint. -/
theorem cli_prose_edit_invariant (version : Nat) (contract : CliContract)
    (fAbout fCmdHelp fFlagHelp fPosHelp fExitMeaning fOutDesc fKeyDesc : Nat → Nat) :
    cliFingerprint version
      (editProseContract contract fAbout fCmdHelp fFlagHelp fPosHelp
        fExitMeaning fOutDesc fKeyDesc) =
      cliFingerprint version contract := by
  unfold cliFingerprint editProseContract canonicalConfigSchema
  simp only [List.map_map, Function.comp_def]
  have hcmds :
      (fun cmd : CommandSpec =>
        canonicalCommand
          { cmd with
            helpProse := fCmdHelp cmd.helpProse,
            flags := cmd.flags.map fun flag =>
              { flag with helpProse := fFlagHelp flag.helpProse },
            positionals := cmd.positionals.map fun pos =>
              { pos with helpProse := fPosHelp pos.helpProse },
            exitCodes := cmd.exitCodes.map fun ec =>
              { ec with meaningProse := fExitMeaning ec.meaningProse },
            outputs := cmd.outputs.map fun out =>
              { out with descriptionProse := fOutDesc out.descriptionProse } }) =
      canonicalCommand := by
    funext cmd
    unfold canonicalCommand
    simp only [List.map_map, Function.comp_def]
    rfl
  have hkeys :
      (fun key : ConfigKeySpec =>
        canonicalConfigKey { key with descriptionProse := fKeyDesc key.descriptionProse }) =
      canonicalConfigKey := by
    funext key
    rfl
  rw [hcmds, hkeys]

/-- Permuting a command's aliases, flags, positionals, exit codes, and outputs
(with unique flag ids, positional indices, and exit codes) leaves its canonical
view unchanged. -/
theorem canonicalCommand_perm_invariant (fromCmd toCmd : CommandSpec)
    (hpath : fromCmd.path = toCmd.path)
    (haliases : List.Perm fromCmd.aliases toCmd.aliases)
    (hflags : List.Perm fromCmd.flags toCmd.flags)
    (hpos : List.Perm fromCmd.positionals toCmd.positionals)
    (hexits : List.Perm fromCmd.exitCodes toCmd.exitCodes)
    (houts : List.Perm fromCmd.outputs toCmd.outputs)
    (huniqueFlags : KeysUnique (fun f : FlagSpec => f.id) fromCmd.flags)
    (huniquePos : KeysUnique (fun p : PositionalSpec => p.index) fromCmd.positionals)
    (huniqueExits : KeysUnique (fun e : ExitCodeSpec => e.code) fromCmd.exitCodes) :
    canonicalCommand fromCmd = canonicalCommand toCmd := by
  unfold canonicalCommand
  have hA := sortUniqueNat_perm_invariant haliases
  have hF := sortByOrder_eq_of_perm natLt_strictLinearOrder (fun f : FlagView => f.id)
    (hflags.map canonicalFlag) (keysUnique_map_canonicalFlag huniqueFlags)
  have hP := sortByOrder_eq_of_perm natLt_strictLinearOrder (fun p : PositionalView => p.index)
    (hpos.map canonicalPositional) (keysUnique_map_canonicalPositional huniquePos)
  have hE := sortByOrder_eq_of_perm natLt_strictLinearOrder (fun e : ExitCodeView => e.code)
    (hexits.map canonicalExitCode) (keysUnique_map_canonicalExitCode huniqueExits)
  have hO := sortUniqueByOrder_eq_of_perm outputViewLt_strictLinearOrder
    (houts.map canonicalOutput)
  simp only [sortFlags, sortPositionals, sortExitCodes, sortUniqueOutputs]
  rw [hpath, hA, hF, hP, hE, hO]

/-- Permuting configuration formats and configuration keys (with unique key paths)
leaves the canonical configuration schema unchanged. -/
theorem canonicalConfigSchema_perm_invariant (fromCfg toCfg : ConfigSchemaSpec)
    (hformats : List.Perm fromCfg.formats toCfg.formats)
    (hkeys : List.Perm fromCfg.keys toCfg.keys)
    (huniqueKeys : KeysUnique (fun k : ConfigKeySpec => k.keyPath) fromCfg.keys) :
    canonicalConfigSchema fromCfg = canonicalConfigSchema toCfg := by
  unfold canonicalConfigSchema
  have hFmt := sortUniqueFormats_perm_invariant hformats
  have hK := sortByOrder_eq_of_perm natListLt_strictLinearOrder
    (fun k : ConfigKeyView => k.keyPath)
    (hkeys.map canonicalConfigKey) (keysUnique_map_canonicalConfigKey huniqueKeys)
  simp only [sortConfigKeys]
  rw [hFmt, hK]

/-- Permutation invariance: permuting commands, per-command members (up to
canonical view), config formats, and config keys leaves `cliFingerprint`
unchanged. -/
theorem cli_fingerprint_perm_invariant (version : Nat) (fromC toC : CliContract)
    (hname : fromC.name = toC.name)
    (hcmds : List.Perm (fromC.commands.map canonicalCommand) (toC.commands.map canonicalCommand))
    (hformats : List.Perm fromC.config.formats toC.config.formats)
    (hkeys : List.Perm fromC.config.keys toC.config.keys)
    (huniqueCmds : KeysUnique (fun c : CommandView => c.path)
      (fromC.commands.map canonicalCommand))
    (huniqueKeys : KeysUnique (fun k : ConfigKeySpec => k.keyPath) fromC.config.keys) :
    cliFingerprint version fromC = cliFingerprint version toC := by
  unfold cliFingerprint
  have hC := sortByOrder_eq_of_perm natListLt_strictLinearOrder
    (fun c : CommandView => c.path) hcmds huniqueCmds
  have hCfg := canonicalConfigSchema_perm_invariant fromC.config toC.config
    hformats hkeys huniqueKeys
  simp only [sortCommands]
  rw [hname, hC, hCfg]

/-- Direct command-list permutation corollary for `cliFingerprint`. -/
theorem cli_fingerprint_commands_perm (version : Nat) (contract : CliContract)
    (commands : List CommandSpec)
    (hperm : List.Perm contract.commands commands)
    (hunique : KeysUnique (fun c : CommandSpec => c.path) contract.commands) :
    cliFingerprint version { contract with commands := commands } =
      cliFingerprint version contract := by
  unfold cliFingerprint sortCommands
  have hC := sortByOrder_eq_of_perm natListLt_strictLinearOrder
    (fun c : CommandView => c.path)
    (hperm.map canonicalCommand) (keysUnique_map_canonicalCommand hunique)
  simp only
  rw [hC]

/-- Structural diff is empty iff name, commands, and config schema agree. -/
theorem cli_diff_nil_iff_structural_eq (fromDoc toDoc : CliFingerprint) :
    diffCliFingerprints fromDoc toDoc = [] ↔
      fromDoc.name = toDoc.name ∧
      fromDoc.commands = toDoc.commands ∧
      fromDoc.config = toDoc.config := by
  unfold diffCliFingerprints diffContractName diffConfigFormats
  rw [List.append_eq_nil_iff, List.append_eq_nil_iff, List.append_eq_nil_iff,
    diffCommands_eq_nil_iff, diffConfigKeys_eq_nil_iff]
  rcases fromDoc with ⟨fv, fn, fc, ⟨ffmt, fkeys⟩⟩
  rcases toDoc with ⟨tv, tn, tc, ⟨tfmt, tkeys⟩⟩
  simp only
  by_cases hn : fn = tn <;> by_cases hfmt : ffmt = tfmt <;> simp [hn, hfmt]

/-- On same-version fingerprints, `diffCliFingerprints` is empty iff the
fingerprints are equal. -/
theorem cli_diff_nil_iff_eq (fromDoc toDoc : CliFingerprint)
    (hver : fromDoc.version = toDoc.version) :
    diffCliFingerprints fromDoc toDoc = [] ↔ fromDoc = toDoc := by
  rw [cli_diff_nil_iff_structural_eq]
  rcases fromDoc with ⟨fv, fn, fc, fcfg⟩
  rcases toDoc with ⟨tv, tn, tc, tcfg⟩
  simp only [CliFingerprint.mk.injEq] at hver ⊢
  simp [hver]

/-- A newly added command path surfaces as an `.added` command delta. -/
theorem command_added_detected (fromDoc toDoc : CliFingerprint) (cmd : CommandView)
    (hmem : cmd ∈ toDoc.commands)
    (habsent : hasCommandPath cmd.path fromDoc.commands = false) :
    { deltaClass := .added, target := .command cmd.path } ∈
      diffCliFingerprints fromDoc toDoc := by
  have hne : fromDoc.commands ≠ toDoc.commands := by
    intro heq
    have htrue : hasCommandPath cmd.path fromDoc.commands = true :=
      (hasCommandPath_true_iff cmd.path fromDoc.commands).mpr ⟨cmd, heq ▸ hmem, rfl⟩
    rw [habsent] at htrue
    cases htrue
  have hbaseMem : { deltaClass := .added, target := .command cmd.path } ∈
      commandDiffBase fromDoc.commands toDoc.commands := by
    unfold commandDiffBase
    simp only [List.mem_append]
    refine Or.inl (Or.inr ?_)
    exact List.mem_map.mpr ⟨cmd, List.mem_filter.mpr ⟨hmem, by simp [habsent]⟩, rfl⟩
  have hbaseFalse : (commandDiffBase fromDoc.commands toDoc.commands).isEmpty = false := by
    cases hb : (commandDiffBase fromDoc.commands toDoc.commands).isEmpty with
    | false => rfl
    | true =>
      have hnil : commandDiffBase fromDoc.commands toDoc.commands = [] := by
        simpa using hb
      rw [hnil] at hbaseMem
      cases hbaseMem
  unfold diffCliFingerprints diffCommands
  simp only [hne, ite_false, hbaseFalse, Bool.false_eq_true, List.mem_append]
  exact Or.inl (Or.inl (Or.inr hbaseMem))

/-- A removed command path surfaces as a `.missing` command delta. -/
theorem command_missing_detected (fromDoc toDoc : CliFingerprint) (cmd : CommandView)
    (hmem : cmd ∈ fromDoc.commands)
    (habsent : hasCommandPath cmd.path toDoc.commands = false) :
    { deltaClass := .missing, target := .command cmd.path } ∈
      diffCliFingerprints fromDoc toDoc := by
  have hne : fromDoc.commands ≠ toDoc.commands := by
    intro heq
    have htrue : hasCommandPath cmd.path toDoc.commands = true :=
      (hasCommandPath_true_iff cmd.path toDoc.commands).mpr ⟨cmd, heq ▸ hmem, rfl⟩
    rw [habsent] at htrue
    cases htrue
  have hbaseMem : { deltaClass := .missing, target := .command cmd.path } ∈
      commandDiffBase fromDoc.commands toDoc.commands := by
    unfold commandDiffBase
    simp only [List.mem_append]
    refine Or.inl (Or.inl ?_)
    exact List.mem_map.mpr ⟨cmd, List.mem_filter.mpr ⟨hmem, by simp [habsent]⟩, rfl⟩
  have hbaseFalse : (commandDiffBase fromDoc.commands toDoc.commands).isEmpty = false := by
    cases hb : (commandDiffBase fromDoc.commands toDoc.commands).isEmpty with
    | false => rfl
    | true =>
      have hnil : commandDiffBase fromDoc.commands toDoc.commands = [] := by
        simpa using hb
      rw [hnil] at hbaseMem
      cases hbaseMem
  unfold diffCliFingerprints diffCommands
  simp only [hne, ite_false, hbaseFalse, Bool.false_eq_true, List.mem_append]
  exact Or.inl (Or.inl (Or.inr hbaseMem))

theorem findCommandByPath_spec (path : List Nat) (cmds : List CommandView)
    (cmd : CommandView) (h : findCommandByPath path cmds = some cmd) :
    cmd ∈ cmds ∧ cmd.path = path := by
  induction cmds with
  | nil => simp [findCommandByPath] at h
  | cons head tail ih =>
    unfold findCommandByPath at h
    by_cases hp : head.path = path
    · simp only [hp, ite_true, Option.some.injEq] at h
      subst h
      exact ⟨List.mem_cons_self, hp⟩
    · simp only [hp, ite_false] at h
      rcases ih h with ⟨hmem, hpath⟩
      exact ⟨List.mem_cons_of_mem head hmem, hpath⟩

theorem findConfigKeyByPath_spec (keyPath : List Nat) (keys : List ConfigKeyView)
    (key : ConfigKeyView) (h : findConfigKeyByPath keyPath keys = some key) :
    key ∈ keys ∧ key.keyPath = keyPath := by
  induction keys with
  | nil => simp [findConfigKeyByPath] at h
  | cons head tail ih =>
    unfold findConfigKeyByPath at h
    by_cases hp : head.keyPath = keyPath
    · simp only [hp, ite_true, Option.some.injEq] at h
      subst h
      exact ⟨List.mem_cons_self, hp⟩
    · simp only [hp, ite_false] at h
      rcases ih h with ⟨hmem, hpath⟩
      exact ⟨List.mem_cons_of_mem head hmem, hpath⟩

/-- A structural modification to an existing command (in a unique-path contract)
surfaces as a `.changed` command delta. -/
theorem command_changed_detected (fromDoc toDoc : CliFingerprint)
    (fromCmd toCmd : CommandView)
    (hunique : KeysUnique (fun c : CommandView => c.path) fromDoc.commands)
    (hmem : fromCmd ∈ fromDoc.commands)
    (hfind : findCommandByPath fromCmd.path toDoc.commands = some toCmd)
    (hdiff : toCmd ≠ fromCmd) :
    { deltaClass := .changed, target := .command fromCmd.path } ∈
      diffCliFingerprints fromDoc toDoc := by
  have hbaseMem : { deltaClass := .changed, target := .command fromCmd.path } ∈
      commandDiffBase fromDoc.commands toDoc.commands := by
    unfold commandDiffBase
    simp only [List.mem_append]
    refine Or.inr ?_
    exact List.mem_map.mpr ⟨fromCmd, List.mem_filter.mpr ⟨hmem, by simp [hfind, hdiff]⟩, rfl⟩
  have hbaseFalse : (commandDiffBase fromDoc.commands toDoc.commands).isEmpty = false := by
    cases hb : (commandDiffBase fromDoc.commands toDoc.commands).isEmpty with
    | false => rfl
    | true =>
      have hnil : commandDiffBase fromDoc.commands toDoc.commands = [] := by
        simpa using hb
      rw [hnil] at hbaseMem
      cases hbaseMem
  have hne : fromDoc.commands ≠ toDoc.commands := by
    intro heq
    rw [← heq] at hfind
    rcases findCommandByPath_spec fromCmd.path fromDoc.commands toCmd hfind with
      ⟨htoMem, htoPath⟩
    exact hdiff (hunique toCmd htoMem fromCmd hmem htoPath)
  unfold diffCliFingerprints diffCommands
  simp only [hne, ite_false, hbaseFalse, Bool.false_eq_true, List.mem_append]
  exact Or.inl (Or.inl (Or.inr hbaseMem))

/-- A newly added config key surfaces as an `.added` configKey delta. -/
theorem config_key_added_detected (fromDoc toDoc : CliFingerprint) (key : ConfigKeyView)
    (hmem : key ∈ toDoc.config.keys)
    (habsent : hasConfigKeyPath key.keyPath fromDoc.config.keys = false) :
    { deltaClass := .added, target := .configKey key.keyPath } ∈
      diffCliFingerprints fromDoc toDoc := by
  have hne : fromDoc.config.keys ≠ toDoc.config.keys := by
    intro heq
    have htrue : hasConfigKeyPath key.keyPath fromDoc.config.keys = true :=
      (hasConfigKeyPath_true_iff key.keyPath fromDoc.config.keys).mpr ⟨key, heq ▸ hmem, rfl⟩
    rw [habsent] at htrue
    cases htrue
  have hbaseMem : { deltaClass := .added, target := .configKey key.keyPath } ∈
      configKeyDiffBase fromDoc.config.keys toDoc.config.keys := by
    unfold configKeyDiffBase
    simp only [List.mem_append]
    refine Or.inl (Or.inr ?_)
    exact List.mem_map.mpr ⟨key, List.mem_filter.mpr ⟨hmem, by simp [habsent]⟩, rfl⟩
  have hbaseFalse :
      (configKeyDiffBase fromDoc.config.keys toDoc.config.keys).isEmpty = false := by
    cases hb : (configKeyDiffBase fromDoc.config.keys toDoc.config.keys).isEmpty with
    | false => rfl
    | true =>
      have hnil : configKeyDiffBase fromDoc.config.keys toDoc.config.keys = [] := by
        simpa using hb
      rw [hnil] at hbaseMem
      cases hbaseMem
  unfold diffCliFingerprints diffConfigKeys
  simp only [hne, ite_false, hbaseFalse, Bool.false_eq_true, List.mem_append]
  exact Or.inr hbaseMem

/-- A removed config key surfaces as a `.missing` configKey delta. -/
theorem config_key_missing_detected (fromDoc toDoc : CliFingerprint) (key : ConfigKeyView)
    (hmem : key ∈ fromDoc.config.keys)
    (habsent : hasConfigKeyPath key.keyPath toDoc.config.keys = false) :
    { deltaClass := .missing, target := .configKey key.keyPath } ∈
      diffCliFingerprints fromDoc toDoc := by
  have hne : fromDoc.config.keys ≠ toDoc.config.keys := by
    intro heq
    have htrue : hasConfigKeyPath key.keyPath toDoc.config.keys = true :=
      (hasConfigKeyPath_true_iff key.keyPath toDoc.config.keys).mpr ⟨key, heq ▸ hmem, rfl⟩
    rw [habsent] at htrue
    cases htrue
  have hbaseMem : { deltaClass := .missing, target := .configKey key.keyPath } ∈
      configKeyDiffBase fromDoc.config.keys toDoc.config.keys := by
    unfold configKeyDiffBase
    simp only [List.mem_append]
    refine Or.inl (Or.inl ?_)
    exact List.mem_map.mpr ⟨key, List.mem_filter.mpr ⟨hmem, by simp [habsent]⟩, rfl⟩
  have hbaseFalse :
      (configKeyDiffBase fromDoc.config.keys toDoc.config.keys).isEmpty = false := by
    cases hb : (configKeyDiffBase fromDoc.config.keys toDoc.config.keys).isEmpty with
    | false => rfl
    | true =>
      have hnil : configKeyDiffBase fromDoc.config.keys toDoc.config.keys = [] := by
        simpa using hb
      rw [hnil] at hbaseMem
      cases hbaseMem
  unfold diffCliFingerprints diffConfigKeys
  simp only [hne, ite_false, hbaseFalse, Bool.false_eq_true, List.mem_append]
  exact Or.inr hbaseMem

/-- A modified config key (in a unique-key config schema) surfaces as a
`.changed` configKey delta. -/
theorem config_key_changed_detected (fromDoc toDoc : CliFingerprint)
    (fromKey toKey : ConfigKeyView)
    (hunique : KeysUnique (fun k : ConfigKeyView => k.keyPath) fromDoc.config.keys)
    (hmem : fromKey ∈ fromDoc.config.keys)
    (hfind : findConfigKeyByPath fromKey.keyPath toDoc.config.keys = some toKey)
    (hdiff : toKey ≠ fromKey) :
    { deltaClass := .changed, target := .configKey fromKey.keyPath } ∈
      diffCliFingerprints fromDoc toDoc := by
  have hbaseMem : { deltaClass := .changed, target := .configKey fromKey.keyPath } ∈
      configKeyDiffBase fromDoc.config.keys toDoc.config.keys := by
    unfold configKeyDiffBase
    simp only [List.mem_append]
    refine Or.inr ?_
    exact List.mem_map.mpr ⟨fromKey, List.mem_filter.mpr ⟨hmem, by simp [hfind, hdiff]⟩, rfl⟩
  have hbaseFalse :
      (configKeyDiffBase fromDoc.config.keys toDoc.config.keys).isEmpty = false := by
    cases hb : (configKeyDiffBase fromDoc.config.keys toDoc.config.keys).isEmpty with
    | false => rfl
    | true =>
      have hnil : configKeyDiffBase fromDoc.config.keys toDoc.config.keys = [] := by
        simpa using hb
      rw [hnil] at hbaseMem
      cases hbaseMem
  have hne : fromDoc.config.keys ≠ toDoc.config.keys := by
    intro heq
    rw [← heq] at hfind
    rcases findConfigKeyByPath_spec fromKey.keyPath fromDoc.config.keys toKey hfind with
      ⟨htoMem, htoPath⟩
    exact hdiff (hunique toKey htoMem fromKey hmem htoPath)
  unfold diffCliFingerprints diffConfigKeys
  simp only [hne, ite_false, hbaseFalse, Bool.false_eq_true, List.mem_append]
  exact Or.inr hbaseMem

/-- A change in supported config formats surfaces as a `.changed` `.configFormats`
delta. -/
theorem config_formats_changed_detected (fromDoc toDoc : CliFingerprint)
    (hne : fromDoc.config.formats ≠ toDoc.config.formats) :
    { deltaClass := .changed, target := .configFormats } ∈
      diffCliFingerprints fromDoc toDoc := by
  unfold diffCliFingerprints diffConfigFormats
  simp [hne]

/-- A change in contract name surfaces as a `.changed` `.contractName` delta. -/
theorem contract_name_changed_detected (fromDoc toDoc : CliFingerprint)
    (hne : fromDoc.name ≠ toDoc.name) :
    { deltaClass := .changed, target := .contractName toDoc.name } ∈
      diffCliFingerprints fromDoc toDoc := by
  unfold diffCliFingerprints diffContractName
  simp [hne]

end Nasca.CliFingerprint
