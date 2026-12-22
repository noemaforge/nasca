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
  it `elsewhere_in_repo` only from a source file in a language the anchor
  lexer understands (Rust, JavaScript/TypeScript, Go, Python). Before the fix
  a markdown file counted, so prose (`README.md`) could "define" a symbol.

## Abstractions

* Rust evaluates each claim against the filters and the diff and reduces it
  to `ClaimFacts`: whether it passes `--file`/`--lines`, whether its explicit
  `rev` is comparable with base `A`, and whether a change overlaps it directly
  or only within `--context`.
* A scanned file is its extension (`Option String`, as Rust's
  `Path::extension` gives it: case-sensitive, `none` for no extension or a
  dotfile), an opaque path id, and whether Rust's language-aware
  identifier check found the symbol in its code text.

## Boundary

Not modelled: diff parsing, hunk overlap arithmetic, revision resolution,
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

/-- Languages the anchor lexer has a dedicated mode for. -/
inductive SourceLanguage
  | rust
  | javaScript
  | go
  | python
  deriving DecidableEq, Repr

/-- The source language of a file extension, if any. Exact, case-sensitive
extensions, mirroring the lexer's own selection. -/
def sourceLanguage : Option String → Option SourceLanguage
  | some "rs" => some .rust
  | some "js" | some "jsx" | some "mjs" | some "cjs"
  | some "ts" | some "tsx" | some "mts" | some "cts" => some .javaScript
  | some "go" => some .go
  | some "py" | some "pyi" => some .python
  | _ => none

/-- Whether a file may produce a repository-wide symbol hit. -/
def symbolScanEligible (extension : Option String) : Bool :=
  (sourceLanguage extension).isSome

/-- One file visited by the repository-wide scan, in tree order. -/
structure ScanEntry where
  path : Nat
  extension : Option String
  symbolInCode : Bool
  deriving DecidableEq, Repr

/-- The first eligible file whose code contains the symbol: the
`elsewhere_in_repo` location, or `none` (`absent`). -/
def firstSymbolHit : List ScanEntry → Option Nat
  | [] => none
  | entry :: rest =>
    if symbolScanEligible entry.extension && entry.symbolInCode then some entry.path
    else firstSymbolHit rest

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

theorem firstSymbolHit_mem (entries : List ScanEntry) (path : Nat)
    (h : firstSymbolHit entries = some path) :
    ∃ entry ∈ entries, entry.path = path ∧
      symbolScanEligible entry.extension = true ∧ entry.symbolInCode = true := by
  induction entries with
  | nil => simp [firstSymbolHit] at h
  | cons entry rest ih =>
    unfold firstSymbolHit at h
    by_cases hit : (symbolScanEligible entry.extension && entry.symbolInCode) = true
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

/-- Only source-language files produce `elsewhere_in_repo`: a reported hit is
an eligible file whose code contains the symbol. -/
theorem symbol_hit_is_source (entries : List ScanEntry) (path : Nat)
    (h : firstSymbolHit entries = some path) :
    ∃ entry ∈ entries, entry.path = path ∧
      (sourceLanguage entry.extension).isSome = true ∧ entry.symbolInCode = true :=
  firstSymbolHit_mem entries path h

/-- A non-source file never produces a hit: removing every ineligible file
from the scan changes nothing. -/
theorem nonsource_never_hits (entries : List ScanEntry) :
    firstSymbolHit entries =
      firstSymbolHit (entries.filter (fun entry => symbolScanEligible entry.extension)) := by
  induction entries with
  | nil => rfl
  | cons entry rest ih =>
    by_cases helig : symbolScanEligible entry.extension = true
    · simp [List.filter, helig, firstSymbolHit, ih]
    · have hfalse : symbolScanEligible entry.extension = false := by simpa using helig
      simp [List.filter, hfalse, firstSymbolHit, ih]

/-- Markdown, plain text, and files without an extension are never eligible:
`README.md` prose cannot be reported as a symbol's definition. -/
theorem prose_not_eligible :
    symbolScanEligible (some "md") = false ∧
      symbolScanEligible (some "markdown") = false ∧
      symbolScanEligible (some "txt") = false ∧
      symbolScanEligible (some "rst") = false ∧
      symbolScanEligible none = false := by
  decide

/-- The issue's case: a scan whose only occurrence of the symbol is in a
markdown file reports the symbol absent. -/
theorem markdown_only_occurrence_is_absent (path : Nat) (rest : List ScanEntry)
    (hrest : ∀ entry ∈ rest, entry.symbolInCode = false) :
    firstSymbolHit ({ path := path, extension := some "md", symbolInCode := true } :: rest) =
      none := by
  have hnone : ∀ entries : List ScanEntry,
      (∀ entry ∈ entries, entry.symbolInCode = false) → firstSymbolHit entries = none := by
    intro entries
    induction entries with
    | nil => intro _; rfl
    | cons entry tail ih =>
      intro hall
      have hhead := hall entry (by simp)
      simp [firstSymbolHit, hhead]
      exact ih (fun e he => hall e (by simp [he]))
  simp [firstSymbolHit, symbolScanEligible, sourceLanguage]
  exact hnone rest hrest

end Nasca.ClaimScan
