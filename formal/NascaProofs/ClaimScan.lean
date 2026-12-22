/-
# Claims queries: summary accounting and repository-wide symbol scans

Models `src/core/claim_scan.rs`, the pure decisions behind two claims-file
commands:

* `nasca citations --claims` (`src/citations.rs`): every claim gets exactly
  one status, and the summary counts add up,
  `checked = matched + not_comparable + unchanged + filtered`. A claim
  excluded by `--file`/`--lines` is `filtered`, never `unchanged` (before the
  fix it was counted as `unchanged` even when its lines had changed), and
  `unchanged` exists only in `--changed` mode.
* `nasca verify-citations` symbol claims (`src/verify_citations.rs`): when a
  symbol is absent from the cited file, the repository-wide scan may report
  it `elsewhere_in_repo` only from a file that can hold code. Before #153 a
  markdown file counted, so prose (`README.md`) could "define" a symbol. The
  first fix then allowed only the four languages with a dedicated lexer mode
  (Rust, JavaScript/TypeScript, Go, Python), which made a symbol that moved
  to a sibling Java, Kotlin, C# or Ruby file `absent` (review finding F6),
  although the in-file check and the fallback adapter handle any language.
  Eligibility is now a denylist: a file is eligible unless it has no
  extension or its extension names a prose, markup, data or configuration
  format, and the cited file's own extension is always eligible (a symbol
  cited in a YAML schema can move to another YAML file).

## Abstractions

* Rust evaluates each claim against the filters and the diff and reduces it
  to `ClaimFacts`: whether it passes `--file`/`--lines`, whether its explicit
  `rev` is comparable with base `A`, and whether a change overlaps it directly
  or only within `--context`.
* A scanned file is its extension (`Option String`: Rust's
  `Path::extension`, ASCII-lowercased by Rust, `none` for no extension or a
  dotfile), an opaque path id, and whether Rust's language-aware identifier
  check found the symbol in its code text. The cited files' extensions are
  supplied the same way.

## Boundary

Not modelled: lower-casing extensions, diff parsing, hunk overlap arithmetic, revision resolution,
lexing comments and strings, reading blobs, scan order (git's tree order),
paging, or JSON rendering. Rust computes the facts; this file proves the
accounting and the eligibility rule once they are supplied.
-/

namespace Nasca.ClaimScan

/-! ## Claims summary -/

/-- Which query `citations --claims` runs. -/
inductive QueryMode
  | file
  | changed
  deriving DecidableEq, Repr

/-- What Rust computes for one claim. -/
structure ClaimFacts where
  passesFilter : Bool
  revComparable : Bool
  direct : Bool
  nearby : Bool
  deriving DecidableEq, Repr

/-- The one status a claim receives. -/
inductive ClaimStatus
  | filtered
  | matched
  | notComparable
  | direct
  | nearby
  | unchanged
  deriving DecidableEq, Repr

/-- A claim's status: filters first, then (in `--changed` mode) revision
comparability, then direct before nearby overlap. -/
def claimStatus (mode : QueryMode) (claim : ClaimFacts) : ClaimStatus :=
  if !claim.passesFilter then .filtered
  else match mode with
    | .file => .matched
    | .changed =>
      if !claim.revComparable then .notComparable
      else if claim.direct then .direct
      else if claim.nearby then .nearby
      else .unchanged

/-- Summary counts of a claims query. -/
structure Summary where
  checked : Nat
  matched : Nat
  direct : Nat
  nearby : Nat
  notComparable : Nat
  unchanged : Nat
  filtered : Nat
  deriving DecidableEq, Repr

/-- The empty summary. -/
def Summary.zero : Summary :=
  { checked := 0, matched := 0, direct := 0, nearby := 0,
    notComparable := 0, unchanged := 0, filtered := 0 }

/-- Count one status. `matched` is every claim reported as a hit: a file-mode
match, or a direct or nearby change. -/
def Summary.add (s : Summary) : ClaimStatus → Summary
  | .filtered => { s with checked := s.checked + 1, filtered := s.filtered + 1 }
  | .matched => { s with checked := s.checked + 1, matched := s.matched + 1 }
  | .notComparable =>
    { s with checked := s.checked + 1, notComparable := s.notComparable + 1 }
  | .direct =>
    { s with checked := s.checked + 1, matched := s.matched + 1, direct := s.direct + 1 }
  | .nearby =>
    { s with checked := s.checked + 1, matched := s.matched + 1, nearby := s.nearby + 1 }
  | .unchanged => { s with checked := s.checked + 1, unchanged := s.unchanged + 1 }

/-- Summarise a claims file. -/
def summarize (mode : QueryMode) (claims : List ClaimFacts) : Summary :=
  claims.foldl (fun s claim => s.add (claimStatus mode claim)) Summary.zero

/-- The accounting invariant of a summary. -/
def Summary.Balanced (s : Summary) : Prop :=
  s.checked = s.matched + s.notComparable + s.unchanged + s.filtered ∧
    s.matched ≥ s.direct + s.nearby

/-! ## Repository-wide symbol scan -/

/-- Extensions of prose, markup, data and configuration formats (lower-case).
A symbol mentioned in one of these is not defined there. -/
def proseOrDataExtensions : List String := [
  "adoc", "asciidoc", "cfg", "conf", "csv", "diff", "htm", "html", "ini", "ipynb",
  "json", "json5", "jsonc", "jsonl", "lock", "log", "markdown", "md", "mdown", "mdx",
  "mkd", "ndjson", "org", "patch", "pdf", "properties", "rst", "rtf", "sum", "svg",
  "tex", "text", "toml", "tsv", "txt", "xml", "yaml", "yml"
]

/-- Whether a file may produce a repository-wide symbol hit for a symbol
cited from files with extensions `cited`: it has an extension, and that
extension is one of the cited files' own or not a prose/data format. -/
def symbolScanEligible (extension : Option String) (cited : List (Option String)) : Bool :=
  match extension with
  | none => false
  | some e => cited.contains (some e) || !proseOrDataExtensions.contains e

/-- One file visited by the repository-wide scan, in tree order. -/
structure ScanEntry where
  path : Nat
  extension : Option String
  symbolInCode : Bool
  deriving DecidableEq, Repr

/-- The first eligible file whose code contains the symbol: the
`elsewhere_in_repo` location, or `none` (`absent`). -/
def firstSymbolHit (cited : List (Option String)) : List ScanEntry → Option Nat
  | [] => none
  | entry :: rest =>
    if symbolScanEligible entry.extension cited && entry.symbolInCode then some entry.path
    else firstSymbolHit cited rest

/-! ## Supporting lemmas -/

theorem summary_add_balanced (s : Summary) (status : ClaimStatus) (h : s.Balanced) :
    (s.add status).Balanced := by
  rcases h with ⟨hcount, hmatched⟩
  cases status <;> simp [Summary.add, Summary.Balanced] <;> omega

theorem summarize_foldl_balanced (mode : QueryMode) (claims : List ClaimFacts)
    (s : Summary) (h : s.Balanced) :
    (claims.foldl (fun s claim => s.add (claimStatus mode claim)) s).Balanced := by
  induction claims generalizing s with
  | nil => exact h
  | cons claim rest ih => exact ih _ (summary_add_balanced s _ h)

theorem summarize_foldl_unchanged_zero (claims : List ClaimFacts) (s : Summary)
    (h : s.unchanged = 0) :
    (claims.foldl (fun s claim => s.add (claimStatus .file claim)) s).unchanged = 0 := by
  induction claims generalizing s with
  | nil => exact h
  | cons claim rest ih =>
    apply ih
    unfold claimStatus
    cases hp : claim.passesFilter <;> simp [Summary.add, h, hp]

theorem summarize_foldl_checked (mode : QueryMode) (claims : List ClaimFacts) (s : Summary) :
    (claims.foldl (fun s claim => s.add (claimStatus mode claim)) s).checked =
      s.checked + claims.length := by
  induction claims generalizing s with
  | nil => simp
  | cons claim rest ih =>
    rw [List.foldl_cons, ih]
    cases claimStatus mode claim <;> simp [Summary.add] <;> omega

theorem firstSymbolHit_mem (cited : List (Option String)) (entries : List ScanEntry)
    (path : Nat) (h : firstSymbolHit cited entries = some path) :
    ∃ entry ∈ entries, entry.path = path ∧
      symbolScanEligible entry.extension cited = true ∧ entry.symbolInCode = true := by
  induction entries with
  | nil => simp [firstSymbolHit] at h
  | cons entry rest ih =>
    unfold firstSymbolHit at h
    by_cases hit : (symbolScanEligible entry.extension cited && entry.symbolInCode) = true
    · simp only [hit, ite_true, Option.some.injEq] at h
      simp at hit
      exact ⟨entry, by simp, h, hit.1, hit.2⟩
    · simp only [hit, Bool.false_eq_true, ite_false] at h
      rcases ih h with ⟨found, hmem, hpath, helig, hcode⟩
      exact ⟨found, by simp [hmem], hpath, helig, hcode⟩

/-! ## Public theorems -/

/-- The summary counts add up:
`checked = matched + not_comparable + unchanged + filtered`, every claim is
counted once, and `matched` covers every direct and nearby hit. -/
theorem summary_conservation (mode : QueryMode) (claims : List ClaimFacts) :
    (summarize mode claims).checked = claims.length ∧
      (summarize mode claims).checked =
        (summarize mode claims).matched + (summarize mode claims).notComparable +
          (summarize mode claims).unchanged + (summarize mode claims).filtered := by
  refine ⟨?_, ?_⟩
  · unfold summarize
    rw [summarize_foldl_checked]
    simp [Summary.zero]
  · have h := summarize_foldl_balanced mode claims Summary.zero
      (by simp [Summary.Balanced, Summary.zero])
    exact h.1

/-- A claim excluded by `--file`/`--lines` is `filtered` and never
`unchanged`, whatever the diff says about its lines. -/
theorem filtered_never_unchanged (mode : QueryMode) (claim : ClaimFacts)
    (h : claim.passesFilter = false) :
    claimStatus mode claim = .filtered ∧ claimStatus mode claim ≠ .unchanged := by
  simp [claimStatus, h]

/-- `unchanged` means "considered in `--changed` mode, comparable, and no
overlap": nothing else is counted as unchanged. -/
theorem unchanged_means_considered (mode : QueryMode) (claim : ClaimFacts)
    (h : claimStatus mode claim = .unchanged) :
    mode = .changed ∧ claim.passesFilter = true ∧ claim.revComparable = true ∧
      claim.direct = false ∧ claim.nearby = false := by
  rcases claim with ⟨passes, comparable, direct, nearby⟩
  cases mode <;> cases passes <;> cases comparable <;> cases direct <;> cases nearby <;>
    simp [claimStatus] at h ⊢

/-- The bug behind the old count: a filtered claim whose lines changed is
still `filtered`, not counted as unchanged (or as a hit). -/
theorem filtered_changed_claim_not_unchanged (claim : ClaimFacts)
    (hfilter : claim.passesFilter = false) (_hdirect : claim.direct = true) :
    claimStatus .changed claim = .filtered := by
  simp [claimStatus, hfilter]

/-- In `--file` mode nothing is `unchanged`: the count is meaningless there. -/
theorem file_mode_no_unchanged (claims : List ClaimFacts) :
    (summarize .file claims).unchanged = 0 :=
  summarize_foldl_unchanged_zero claims Summary.zero rfl

/-- Review finding F12: whether a claim passes `--file`/`--lines` is decided
before its revision is looked at, so a filtered claim's status does not
depend on its `rev` at all. Rust therefore resolves a claim's `rev` only for
claims that pass the filters (a bad `rev` on a filtered claim cannot abort
the query). -/
theorem filtered_ignores_rev (mode : QueryMode) (claim : ClaimFacts)
    (h : claim.passesFilter = false) (comparable : Bool) :
    claimStatus mode { claim with revComparable := comparable } = .filtered := by
  simp [claimStatus, h]

/-- Only eligible files produce `elsewhere_in_repo`: a reported hit is an
eligible file whose code contains the symbol. -/
theorem symbol_hit_is_eligible (cited : List (Option String)) (entries : List ScanEntry)
    (path : Nat) (h : firstSymbolHit cited entries = some path) :
    ∃ entry ∈ entries, entry.path = path ∧
      symbolScanEligible entry.extension cited = true ∧ entry.symbolInCode = true :=
  firstSymbolHit_mem cited entries path h

/-- An ineligible file never produces a hit: removing every ineligible file
from the scan changes nothing. -/
theorem ineligible_never_hits (cited : List (Option String)) (entries : List ScanEntry) :
    firstSymbolHit cited entries =
      firstSymbolHit cited
        (entries.filter (fun entry => symbolScanEligible entry.extension cited)) := by
  induction entries with
  | nil => rfl
  | cons entry rest ih =>
    by_cases helig : symbolScanEligible entry.extension cited = true
    · simp [List.filter, helig, firstSymbolHit, ih]
    · have hfalse : symbolScanEligible entry.extension cited = false := by simpa using helig
      simp [List.filter, hfalse, firstSymbolHit, ih]

/-- A prose, markup, data or configuration file is never eligible unless the
claim itself cites a file of that format, and a file without an extension
(`Makefile`, `LICENSE`, a dotfile) never is. -/
theorem prose_never_eligible (cited : List (Option String)) (e : String)
    (hprose : e ∈ proseOrDataExtensions) (hcited : some e ∉ cited) :
    symbolScanEligible (some e) cited = false ∧ symbolScanEligible none cited = false := by
  simp [symbolScanEligible]
  exact ⟨hcited, hprose⟩

/-- The concrete prose formats of the issue, for a claim citing a Rust file:
markdown, plain text, reStructuredText, JSON, YAML and extension-less files
are ineligible. -/
theorem prose_not_eligible :
    symbolScanEligible (some "md") [some "rs"] = false ∧
      symbolScanEligible (some "markdown") [some "rs"] = false ∧
      symbolScanEligible (some "txt") [some "rs"] = false ∧
      symbolScanEligible (some "rst") [some "rs"] = false ∧
      symbolScanEligible (some "json") [some "rs"] = false ∧
      symbolScanEligible (some "yaml") [some "rs"] = false ∧
      symbolScanEligible none [some "rs"] = false := by
  decide

/-- Review finding F6: a file in any language without a dedicated lexer mode
is eligible, whatever was cited: a symbol that moved to a sibling Java,
Kotlin, C#, Ruby, PHP, Swift, Scala or C/C++ file is found. -/
theorem other_languages_eligible (cited : List (Option String)) :
    symbolScanEligible (some "java") cited = true ∧
      symbolScanEligible (some "kt") cited = true ∧
      symbolScanEligible (some "cs") cited = true ∧
      symbolScanEligible (some "rb") cited = true ∧
      symbolScanEligible (some "php") cited = true ∧
      symbolScanEligible (some "swift") cited = true ∧
      symbolScanEligible (some "scala") cited = true ∧
      symbolScanEligible (some "c") cited = true ∧
      symbolScanEligible (some "cpp") cited = true ∧
      symbolScanEligible (some "rs") cited = true ∧
      symbolScanEligible (some "py") cited = true := by
  simp [symbolScanEligible, proseOrDataExtensions]

/-- The cited file's own extension is always eligible, even a data format: a
symbol cited in one YAML schema can be found in another. -/
theorem cited_extension_eligible (cited : List (Option String)) (e : String)
    (h : some e ∈ cited) : symbolScanEligible (some e) cited = true := by
  simp [symbolScanEligible]
  exact Or.inl h

/-- The review's lab case (`j/`): `src/A.java` cites `handleUser`, which
moved to `src/B.java`. Markdown that mentions it earlier in tree order is
skipped and the Java sibling is reported. -/
theorem java_sibling_is_found (rest : List ScanEntry) :
    firstSymbolHit [some "java"]
        ({ path := 1, extension := some "md", symbolInCode := true } ::
          { path := 2, extension := some "java", symbolInCode := true } :: rest) =
      some 2 := by
  simp [firstSymbolHit, symbolScanEligible, proseOrDataExtensions]

/-- The issue's case: a scan whose only occurrence of the symbol is in a
markdown file reports the symbol absent (for a claim that cites no markdown
file). -/
theorem markdown_only_occurrence_is_absent (cited : List (Option String)) (path : Nat)
    (rest : List ScanEntry) (hcited : some "md" ∉ cited)
    (hrest : ∀ entry ∈ rest, entry.symbolInCode = false) :
    firstSymbolHit cited ({ path := path, extension := some "md", symbolInCode := true } :: rest) =
      none := by
  have hnone : ∀ entries : List ScanEntry,
      (∀ entry ∈ entries, entry.symbolInCode = false) → firstSymbolHit cited entries = none := by
    intro entries
    induction entries with
    | nil => intro _; rfl
    | cons entry tail ih =>
      intro hall
      have hhead := hall entry (by simp)
      simp [firstSymbolHit, hhead]
      exact ih (fun e he => hall e (by simp [he]))
  have hmd := (prose_never_eligible cited "md" (by simp [proseOrDataExtensions]) hcited).1
  simp [firstSymbolHit, hmd]
  exact hnone rest hrest

end Nasca.ClaimScan
