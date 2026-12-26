/-
# Claims queries: summary accounting and repository-wide symbol scans

Models `src/core/claim_scan.rs`, the pure decisions behind two claims-file
commands:

* `nasca citations --claims` (`src/citations.rs`): every claim gets exactly
  one status, and the summary counts add up,
  `checked = matched + not_comparable + not_found + unchanged + filtered`. A
  claim excluded by `--file`/`--lines` is `filtered`, never `unchanged`
  (before the fix it was counted as `unchanged` even when its lines had
  changed), and `unchanged` exists only in `--changed` mode. Issue #176: a
  claim whose file or lines do not exist at base `A` is `notFound`. It used to
  be `unchanged`, because a diff never mentions lines that are not there.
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

  Issue #177: the scan does not read files above a size limit or files with a
  NUL byte, and said nothing about it. "Not found" now has two answers:
  `absent` when every eligible file was read, and `incomplete` when one was
  not. The same holds for `--relocate-across-files`, which looks for a snippet
  in every other regular file.

## Abstractions

* Rust evaluates each claim against the filters and the diff and reduces it
  to `ClaimFacts`: whether it passes `--file`/`--lines`, whether its explicit
  `rev` is comparable with base `A`, where its lines are at `A`
  (`locateAtBase`, from the file's line count at `A`), and whether a change
  overlaps it directly or only within `--context`.
* A scanned file is a regular file of the commit: its extension
  (`Option String`: Rust's `Path::extension`, ASCII-lowercased by Rust, `none`
  for no extension or a dotfile), an opaque path id, its size in bytes,
  whether it has a NUL byte, and whether the symbol is in its code text (Rust's
  language-aware identifier check). That last fact is about the file, not about
  what the scan saw: it is what the scan would find if it read the file.
* A cited file is its path id and its extension. Cited files were read in full
  before the scan, whatever their size, so the scan leaves them out.
* Whether a file is skipped depends on its size, its bytes and the limit only.
  Rust keeps a cache of files it has read; a file must not escape the rule
  because another claim happened to put it in that cache.

## Boundary

Not modelled: lower-casing extensions, diff parsing, hunk overlap arithmetic,
revision resolution, lexing comments and strings, matching a snippet, counting
lines, reading blobs, listing regular files, scan order (git's tree order),
paging, `--relocation-limit`, or JSON rendering. That includes returning
`notFound` claims in `results` with the reason from `locateAtBase`, and the
report's list of skipped files, which is the union over all searches with each
path once. With `--from`, a snippet found in the file git says the cited one
became is not searched for in the other files; `snippetSearch` is the search
that runs otherwise. A snippet longer than `--max-span` allows is not searched
for at all, and Rust says so on the claim. Rust computes the facts; this file proves the accounting
and the eligibility rule once they are supplied.
-/

namespace Nasca.ClaimScan

/-! ## Claims summary -/

/-- Which query `citations --claims` runs. -/
inductive QueryMode
  | file
  | changed
  deriving DecidableEq, Repr

/-- Where a claim's lines are at base `A`. -/
inductive BaseLocation
  | found
  | fileMissing
  | rangeInvalid
  deriving DecidableEq, Repr

/-- Locate lines `start..=stop` at base `A`. `lines` is the line count of the
cited path at `A`, or `none` when `A` has no regular file there. The rule and
the two reasons are those of `verify-citations`. -/
def locateAtBase (lines : Option Nat) (start stop : Nat) : BaseLocation :=
  match lines with
  | none => .fileMissing
  | some count =>
    if 1 ≤ start ∧ start ≤ stop ∧ stop ≤ count then .found else .rangeInvalid

/-- What Rust computes for one claim. -/
structure ClaimFacts where
  passesFilter : Bool
  revComparable : Bool
  atBase : BaseLocation
  direct : Bool
  nearby : Bool
  deriving DecidableEq, Repr

/-- The one status a claim receives. -/
inductive ClaimStatus
  | filtered
  | matched
  | notComparable
  | notFound
  | direct
  | nearby
  | unchanged
  deriving DecidableEq, Repr

/-- A claim's status: filters first, then (in `--changed` mode) revision
comparability, then whether its lines exist at `A`, then direct before nearby
overlap. -/
def claimStatus (mode : QueryMode) (claim : ClaimFacts) : ClaimStatus :=
  if !claim.passesFilter then .filtered
  else match mode with
    | .file => .matched
    | .changed =>
      if !claim.revComparable then .notComparable
      else if claim.atBase ≠ .found then .notFound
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
  notFound : Nat
  unchanged : Nat
  filtered : Nat
  deriving DecidableEq, Repr

/-- The empty summary. -/
def Summary.zero : Summary :=
  { checked := 0, matched := 0, direct := 0, nearby := 0,
    notComparable := 0, notFound := 0, unchanged := 0, filtered := 0 }

/-- Count one status. `matched` is every claim reported as a hit: a file-mode
match, or a direct or nearby change. -/
def Summary.add (s : Summary) : ClaimStatus → Summary
  | .filtered => { s with checked := s.checked + 1, filtered := s.filtered + 1 }
  | .matched => { s with checked := s.checked + 1, matched := s.matched + 1 }
  | .notComparable =>
    { s with checked := s.checked + 1, notComparable := s.notComparable + 1 }
  | .notFound => { s with checked := s.checked + 1, notFound := s.notFound + 1 }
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
  s.checked = s.matched + s.notComparable + s.notFound + s.unchanged + s.filtered ∧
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

/-- Why the scan does not read a file. -/
inductive SkipReason
  | tooLarge
  | binary
  deriving DecidableEq, Repr

/-- Whether the scan skips a file of `size` bytes. `limit = 0` means no size
limit. Size is decided first: a file above the limit is never opened, so
nothing is known about its bytes. -/
def scanSkip (limit size : Nat) (hasNul : Bool) : Option SkipReason :=
  if limit ≠ 0 ∧ size > limit then some .tooLarge
  else if hasNul then some .binary
  else none

/-- One file visited by the repository-wide scan, in tree order. -/
structure ScanEntry where
  path : Nat
  extension : Option String
  size : Nat := 0
  hasNul : Bool := false
  symbolInCode : Bool
  deriving DecidableEq, Repr

/-- A file that a claim about the symbol cites. -/
structure CitedFile where
  path : Nat
  extension : Option String
  deriving DecidableEq, Repr

/-- Whether the scan looks for the symbol in this entry: it is not a cited
file, and its extension is eligible. -/
def mayHit (cited : List CitedFile) (entry : ScanEntry) : Bool :=
  !(cited.map (·.path)).contains entry.path &&
    symbolScanEligible entry.extension (cited.map (·.extension))

/-- Whether the scan skips this entry, and why. -/
def ScanEntry.skip (limit : Nat) (entry : ScanEntry) : Option SkipReason :=
  scanSkip limit entry.size entry.hasNul

/-- The first eligible file that is read and whose code contains the symbol:
the `elsewhere_in_repo` location, or `none`. -/
def firstSymbolHit (limit : Nat) (cited : List CitedFile) : List ScanEntry → Option Nat
  | [] => none
  | entry :: rest =>
    if mayHit cited entry && (entry.skip limit).isNone && entry.symbolInCode then
      some entry.path
    else firstSymbolHit limit cited rest

/-- How many files a search skipped, by reason. -/
structure SkipCounts where
  tooLarge : Nat
  binary : Nat
  deriving DecidableEq, Repr

/-- Count the skipped files among those a search wanted to read. Each file has
one reason, so it is counted once. -/
def skipCounts (skips : List (Option SkipReason)) : SkipCounts :=
  { tooLarge := skips.count (some .tooLarge), binary := skips.count (some .binary) }

/-- All skipped files. -/
def SkipCounts.total (counts : SkipCounts) : Nat := counts.tooLarge + counts.binary

/-- What a repository-wide search says about one symbol. -/
inductive SearchAnswer
  | found (path : Nat)
  | absent
  | incomplete (skipped : SkipCounts)
  deriving DecidableEq, Repr

/-- The files skipped in the search for one symbol: only files it would have
looked in. -/
def symbolSkips (limit : Nat) (cited : List CitedFile) (entries : List ScanEntry) : SkipCounts :=
  skipCounts ((entries.filter (mayHit cited)).map (·.skip limit))

/-- The answer for one symbol: where it is, or `absent` when every eligible
file was read, or `incomplete` with the counts when an eligible file was
skipped. -/
def symbolAnswer (limit : Nat) (cited : List CitedFile) (entries : List ScanEntry) :
    SearchAnswer :=
  match firstSymbolHit limit cited entries with
  | some path => .found path
  | none =>
    if (symbolSkips limit cited entries).total = 0 then .absent
    else .incomplete (symbolSkips limit cited entries)

/-! ## Repository-wide snippet search (`--relocate-across-files`) -/

/-- One regular file of the commit, for a snippet search. `hasSnippet` is
about the file, whether or not the search reads it. -/
structure SnippetEntry where
  path : Nat
  size : Nat := 0
  hasNul : Bool := false
  hasSnippet : Bool
  deriving DecidableEq, Repr

/-- The files a snippet was found in, and the files that were skipped. The
search is incomplete when it skipped any: there may be more matches, also when
it has some. -/
structure SnippetSearch where
  hits : List Nat
  skipped : SkipCounts
  deriving DecidableEq, Repr

/-- Search every file but the cited one (its own matches are found
separately, and it is read whatever its size). -/
def snippetSearch (limit cited : Nat) (entries : List SnippetEntry) : SnippetSearch :=
  let others := entries.filter (fun entry => entry.path ≠ cited)
  { hits := (others.filter (fun entry =>
      (scanSkip limit entry.size entry.hasNul).isNone && entry.hasSnippet)).map (·.path)
    skipped := skipCounts (others.map (fun entry => scanSkip limit entry.size entry.hasNul)) }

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

theorem firstSymbolHit_mem (limit : Nat) (cited : List CitedFile) (entries : List ScanEntry)
    (path : Nat) (h : firstSymbolHit limit cited entries = some path) :
    ∃ entry ∈ entries, entry.path = path ∧ mayHit cited entry = true ∧
      entry.skip limit = none ∧ entry.symbolInCode = true := by
  induction entries with
  | nil => simp [firstSymbolHit] at h
  | cons entry rest ih =>
    unfold firstSymbolHit at h
    by_cases hit : (mayHit cited entry && (entry.skip limit).isNone && entry.symbolInCode) = true
    · simp only [hit, ite_true, Option.some.injEq] at h
      simp at hit
      exact ⟨entry, by simp, h, hit.1.1, hit.1.2, hit.2⟩
    · simp only [hit, Bool.false_eq_true, ite_false] at h
      rcases ih h with ⟨found, hmem, hrest⟩
      exact ⟨found, by simp [hmem], hrest⟩

theorem skipCounts_cons (skip : Option SkipReason) (rest : List (Option SkipReason)) :
    (skipCounts (skip :: rest)).total =
      (skipCounts rest).total + (if skip.isSome then 1 else 0) := by
  rcases skip with _ | reason
  · simp [skipCounts, SkipCounts.total]
  · cases reason <;> simp [skipCounts, SkipCounts.total] <;> omega

theorem skipCounts_total_zero (skips : List (Option SkipReason)) :
    (skipCounts skips).total = 0 ↔ ∀ skip ∈ skips, skip = none := by
  induction skips with
  | nil => simp [skipCounts, SkipCounts.total]
  | cons skip rest ih =>
    rw [skipCounts_cons]
    cases skip <;> simp [ih]

theorem symbolSkips_total_zero (limit : Nat) (cited : List CitedFile)
    (entries : List ScanEntry) :
    (symbolSkips limit cited entries).total = 0 ↔
      ∀ entry ∈ entries, mayHit cited entry = true → entry.skip limit = none := by
  rw [symbolSkips, skipCounts_total_zero]
  constructor
  · intro h entry hmem hmay
    exact h _ (List.mem_map.mpr ⟨entry, List.mem_filter.mpr ⟨hmem, hmay⟩, rfl⟩)
  · intro h skip hskip
    rcases List.mem_map.mp hskip with ⟨entry, hentry, rfl⟩
    exact h entry (List.mem_filter.mp hentry).1 (List.mem_filter.mp hentry).2

/-! ## Public theorems -/

/-- The summary counts add up:
`checked = matched + not_comparable + not_found + unchanged + filtered`, every
claim is counted once, and `matched` covers every direct and nearby hit. -/
theorem summary_conservation (mode : QueryMode) (claims : List ClaimFacts) :
    (summarize mode claims).checked = claims.length ∧
      (summarize mode claims).checked =
        (summarize mode claims).matched + (summarize mode claims).notComparable +
          (summarize mode claims).notFound + (summarize mode claims).unchanged +
          (summarize mode claims).filtered := by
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

/-- `unchanged` means "considered in `--changed` mode, comparable, its lines
exist at `A`, and no overlap": nothing else is counted as unchanged. -/
theorem unchanged_means_considered (mode : QueryMode) (claim : ClaimFacts)
    (h : claimStatus mode claim = .unchanged) :
    mode = .changed ∧ claim.passesFilter = true ∧ claim.revComparable = true ∧
      claim.atBase = .found ∧ claim.direct = false ∧ claim.nearby = false := by
  rcases claim with ⟨passes, comparable, located, direct, nearby⟩
  cases mode <;> cases passes <;> cases comparable <;> cases located <;> cases direct <;> cases nearby <;>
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

/-- A claim is located exactly when the file exists at `A` and has the cited
lines. -/
theorem located_iff (lines : Option Nat) (start stop : Nat) :
    locateAtBase lines start stop = .found ↔
      ∃ count, lines = some count ∧ 1 ≤ start ∧ start ≤ stop ∧ stop ≤ count := by
  cases lines <;> simp [locateAtBase]

/-- The two reasons are told apart: `fileMissing` is exactly "no such file at
`A`". -/
theorem file_missing_iff (lines : Option Nat) (start stop : Nat) :
    locateAtBase lines start stop = .fileMissing ↔ lines = none := by
  cases lines with
  | none => simp [locateAtBase]
  | some count => simp only [locateAtBase]; split <;> simp

/-- Issue #176: a claim that is not found at `A` is never `unchanged`, and
never a hit, whatever the diff says. If it was considered at all it is
`notFound`. -/
theorem not_located_is_not_found (claim : ClaimFacts) (hfilter : claim.passesFilter = true)
    (hrev : claim.revComparable = true) (hbase : claim.atBase ≠ .found) :
    claimStatus .changed claim = .notFound := by
  simp [claimStatus, hfilter, hrev, hbase]

/-- What `unchanged` promises about the repository: the cited file exists at
`A` and has every cited line. -/
theorem unchanged_lines_exist (claim : ClaimFacts) (lines : Option Nat) (start stop : Nat)
    (hbase : claim.atBase = locateAtBase lines start stop)
    (h : claimStatus .changed claim = .unchanged) :
    ∃ count, lines = some count ∧ 1 ≤ start ∧ start ≤ stop ∧ stop ≤ count :=
  (located_iff lines start stop).mp
    (hbase ▸ (unchanged_means_considered .changed claim h).2.2.2.1)

/-- `notFound` says only that: the claim passed the filters, its revision is
`A`, and `A` does not have its lines. A claim about another revision stays
`notComparable`, since its lines were never said to be at `A`. -/
theorem not_found_means_missing_at_base (mode : QueryMode) (claim : ClaimFacts)
    (h : claimStatus mode claim = .notFound) :
    mode = .changed ∧ claim.passesFilter = true ∧ claim.revComparable = true ∧
      claim.atBase ≠ .found := by
  rcases claim with ⟨passes, comparable, located, direct, nearby⟩
  cases mode <;> cases passes <;> cases comparable <;> cases located <;> cases direct <;>
    cases nearby <;> simp [claimStatus] at h ⊢

/-- A claim need only be looked up at `A` when it passes the filters and its
revision is `A`: for any other claim the location does not change the
status. -/
theorem location_matters_only_when_compared (mode : QueryMode) (claim : ClaimFacts)
    (h : mode = .file ∨ claim.passesFilter = false ∨ claim.revComparable = false)
    (located : BaseLocation) :
    claimStatus mode { claim with atBase := located } = claimStatus mode claim := by
  rcases claim with ⟨passes, comparable, atBase, direct, nearby⟩
  rcases h with h | h | h
  · subst h; cases passes <;> rfl
  · cases passes <;> simp [claimStatus] at h ⊢
  · cases mode <;> cases passes <;> cases comparable <;> simp [claimStatus] at h ⊢

/-- Only eligible files produce `elsewhere_in_repo`: a reported hit is a file
that no claim about the symbol cites, that is eligible, that was read and whose
code contains the symbol. -/
theorem symbol_hit_is_eligible (limit : Nat) (cited : List CitedFile)
    (entries : List ScanEntry) (path : Nat)
    (h : firstSymbolHit limit cited entries = some path) :
    path ∉ cited.map (·.path) ∧
      ∃ entry ∈ entries, entry.path = path ∧
        symbolScanEligible entry.extension (cited.map (·.extension)) = true ∧
        entry.skip limit = none ∧ entry.symbolInCode = true := by
  rcases firstSymbolHit_mem limit cited entries path h with ⟨entry, hmem, rfl, hmay, hread, hcode⟩
  simp only [mayHit, Bool.and_eq_true, Bool.not_eq_true', List.contains_eq_mem,
    decide_eq_false_iff_not] at hmay
  exact ⟨hmay.1, entry, hmem, rfl, hmay.2, hread, hcode⟩

/-- A file is read exactly when it is within the size limit (or there is
none) and has no NUL byte. -/
theorem read_iff (limit size : Nat) (hasNul : Bool) :
    scanSkip limit size hasNul = none ↔ (limit = 0 ∨ size ≤ limit) ∧ hasNul = false := by
  unfold scanSkip
  by_cases hlimit : limit = 0 <;> by_cases hsize : size > limit <;> cases hasNul <;>
    simp [hlimit, hsize] <;> omega

/-- Raising or removing the limit never loses a file: what was read is still
read. -/
theorem raising_limit_keeps_reads (small large size : Nat) (hasNul : Bool)
    (hlimit : large = 0 ∨ (small ≠ 0 ∧ small ≤ large))
    (h : scanSkip small size hasNul = none) : scanSkip large size hasNul = none := by
  rw [read_iff] at h ⊢
  refine ⟨?_, h.2⟩
  omega

/-- Every skipped file is counted, once, under one reason. -/
theorem skips_counted_once (skips : List (Option SkipReason)) :
    (skipCounts skips).total = skips.countP (·.isSome) := by
  induction skips with
  | nil => simp [skipCounts, SkipCounts.total]
  | cons skip rest ih => rw [skipCounts_cons, List.countP_cons, ih]

/-- No hit means that no file that was looked in has the symbol. -/
theorem no_hit_means_not_in_read_files (limit : Nat) (cited : List CitedFile)
    (entries : List ScanEntry) (h : firstSymbolHit limit cited entries = none) :
    ∀ entry ∈ entries, mayHit cited entry = true →
      entry.skip limit = none → entry.symbolInCode = false := by
  induction entries with
  | nil => simp
  | cons entry rest ih =>
    unfold firstSymbolHit at h
    split at h
    · simp at h
    · rename_i hno
      intro e he helig hread
      rcases List.mem_cons.mp he with rfl | hmem
      · cases hc : e.symbolInCode with
        | false => rfl
        | true => exact absurd (by simp [helig, hread, hc]) hno
      · exact ih h e hmem helig hread

/-- Issue #177: `absent` is a statement about every file the symbol could be
reported in, not only the ones that were read: all were read and none has it.
Conversely, that is all it takes. -/
theorem absent_iff_searched_everywhere (limit : Nat) (cited : List CitedFile)
    (entries : List ScanEntry) :
    symbolAnswer limit cited entries = .absent ↔
      ∀ entry ∈ entries, mayHit cited entry = true →
        entry.skip limit = none ∧ entry.symbolInCode = false := by
  have hzero := symbolSkips_total_zero limit cited entries
  constructor
  · intro h
    unfold symbolAnswer at h
    split at h
    · simp at h
    · rename_i hnone
      split at h
      · rename_i htotal
        intro entry hmem hmay
        have hread := hzero.mp htotal entry hmem hmay
        exact ⟨hread, no_hit_means_not_in_read_files limit cited entries hnone entry hmem hmay
          hread⟩
      · simp at h
  · intro h
    have hnone : firstSymbolHit limit cited entries = none := by
      cases hhit : firstSymbolHit limit cited entries with
      | none => rfl
      | some path =>
        rcases firstSymbolHit_mem limit cited entries path hhit with
          ⟨entry, hmem, _, hmay, _, hcode⟩
        simp [(h entry hmem hmay).2] at hcode
    simp [symbolAnswer, hnone, hzero.mpr (fun entry hmem hmay => (h entry hmem hmay).1)]

/-- `incomplete` has a cause: nothing was found, and a file the search would
have looked in was skipped. A cited file, prose or a file without an extension
never causes it. -/
theorem incomplete_iff (limit : Nat) (cited : List CitedFile) (entries : List ScanEntry) :
    (∃ skipped, symbolAnswer limit cited entries = .incomplete skipped) ↔
      firstSymbolHit limit cited entries = none ∧
        ∃ entry ∈ entries, mayHit cited entry = true ∧ entry.skip limit ≠ none := by
  have hzero := symbolSkips_total_zero limit cited entries
  unfold symbolAnswer
  cases firstSymbolHit limit cited entries with
  | some path => simp
  | none =>
    by_cases h : (symbolSkips limit cited entries).total = 0
    · simp only [h, ite_true]
      have := hzero.mp h
      constructor
      · simp
      · rintro ⟨_, entry, hmem, hmay, hskip⟩
        exact absurd (this entry hmem hmay) hskip
    · simp only [h, ite_false]
      refine ⟨fun _ => ⟨trivial, ?_⟩, fun _ => ⟨_, rfl⟩⟩
      apply Classical.byContradiction
      intro hnot
      apply h
      apply hzero.mpr
      intro entry hmem hmay
      apply Classical.byContradiction
      intro hskip
      exact hnot ⟨entry, hmem, hmay, hskip⟩

/-- The counts that come with `incomplete` are never both zero. -/
theorem incomplete_counts_something (limit : Nat) (cited : List CitedFile)
    (entries : List ScanEntry) (skipped : SkipCounts)
    (h : symbolAnswer limit cited entries = .incomplete skipped) :
    skipped = symbolSkips limit cited entries ∧ skipped.total ≠ 0 := by
  unfold symbolAnswer at h
  split at h
  · simp at h
  · split at h
    · simp at h
    · rename_i hne
      injection h with h
      subst h
      exact ⟨rfl, hne⟩

/-- Cited files were already read in full, so a large or binary cited file
does not make the search incomplete: whatever else is true of the entries that
are cited, the answer is the same without them. -/
theorem cited_files_do_not_count (limit : Nat) (cited : List CitedFile)
    (entries : List ScanEntry) :
    symbolAnswer limit cited entries =
      symbolAnswer limit cited
        (entries.filter (fun entry => !(cited.map (·.path)).contains entry.path)) := by
  have hhit : firstSymbolHit limit cited entries = firstSymbolHit limit cited
      (entries.filter (fun entry => !(cited.map (·.path)).contains entry.path)) := by
    induction entries with
    | nil => rfl
    | cons entry rest ih =>
      cases hcited : (cited.map (·.path)).contains entry.path with
      | true =>
        have hmay : mayHit cited entry = false := by simp only [mayHit, hcited]; rfl
        rw [List.filter_cons_of_neg (by simp only [hcited]; decide), firstSymbolHit, ih]
        simp [hmay]
      | false =>
        rw [List.filter_cons_of_pos (by simp only [hcited]; rfl)]
        simp only [firstSymbolHit, ih]
  have hskips : symbolSkips limit cited entries = symbolSkips limit cited
      (entries.filter (fun entry => !(cited.map (·.path)).contains entry.path)) := by
    unfold symbolSkips
    rw [List.filter_filter]
    congr 2
    apply List.filter_congr
    intro entry _
    unfold mayHit
    cases (cited.map (·.path)).contains entry.path <;> simp
  unfold symbolAnswer
  rw [← hhit, ← hskips]

/-- Example: a Rust file above the limit is the only one with the symbol. The
answer was `absent` before; now it says that one file was too large. -/
theorem oversized_only_occurrence_is_incomplete (limit size : Nat) (hlimit : limit ≠ 0)
    (hsize : size > limit) :
    symbolAnswer limit [{ path := 0, extension := some "rs" }]
        [{ path := 1, extension := some "rs", size := size, symbolInCode := true }] =
      .incomplete { tooLarge := 1, binary := 0 } := by
  simp [symbolAnswer, symbolSkips, skipCounts, SkipCounts.total, firstSymbolHit, mayHit,
    symbolScanEligible, ScanEntry.skip, scanSkip, hlimit, hsize]

/-- A snippet search that skipped nothing found every other file with the
snippet, so an empty list means that there is none. -/
theorem complete_snippet_search_finds_all (limit cited : Nat) (entries : List SnippetEntry)
    (h : (snippetSearch limit cited entries).skipped.total = 0) :
    ∀ entry ∈ entries, entry.path ≠ cited → entry.hasSnippet = true →
      entry.path ∈ (snippetSearch limit cited entries).hits := by
  intro entry hmem hother hsnippet
  have hread : scanSkip limit entry.size entry.hasNul = none := by
    simp only [snippetSearch, skipCounts_total_zero, List.mem_map, List.mem_filter] at h
    exact h _ ⟨entry, ⟨hmem, by simpa using hother⟩, rfl⟩
  simp only [snippetSearch, List.mem_map, List.mem_filter]
  exact ⟨entry, ⟨⟨hmem, by simpa using hother⟩, by simp [hread, hsnippet]⟩, rfl⟩

/-- Every reported file was read, has the snippet and is not the cited file. -/
theorem snippet_hits_are_real (limit cited path : Nat) (entries : List SnippetEntry)
    (h : path ∈ (snippetSearch limit cited entries).hits) :
    ∃ entry ∈ entries, entry.path = path ∧ path ≠ cited ∧ entry.hasSnippet = true ∧
      scanSkip limit entry.size entry.hasNul = none := by
  simp only [snippetSearch, List.mem_map, List.mem_filter] at h
  rcases h with ⟨entry, ⟨⟨hmem, hother⟩, hhit⟩, rfl⟩
  simp at hother hhit
  exact ⟨entry, hmem, rfl, hother, hhit.2, hhit.1⟩

/-- A file the symbol cannot be reported in never affects the answer: removing
every such file from the scan changes nothing, neither the hit nor the
counts. -/
theorem ineligible_never_hits (limit : Nat) (cited : List CitedFile) (entries : List ScanEntry) :
    symbolAnswer limit cited entries =
      symbolAnswer limit cited (entries.filter (mayHit cited)) := by
  have hhit : firstSymbolHit limit cited entries =
      firstSymbolHit limit cited (entries.filter (mayHit cited)) := by
    induction entries with
    | nil => rfl
    | cons entry rest ih =>
      cases hmay : mayHit cited entry <;> simp [List.filter, hmay, firstSymbolHit, ih]
  have hskips : symbolSkips limit cited entries =
      symbolSkips limit cited (entries.filter (mayHit cited)) := by
    simp [symbolSkips, List.filter_filter]
  unfold symbolAnswer
  rw [← hhit, ← hskips]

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
theorem java_sibling_is_found (limit : Nat) (rest : List ScanEntry) :
    symbolAnswer limit [{ path := 0, extension := some "java" }]
        ({ path := 1, extension := some "md", symbolInCode := true } ::
          { path := 2, extension := some "java", symbolInCode := true } :: rest) =
      .found 2 := by
  simp [symbolAnswer, firstSymbolHit, mayHit, symbolScanEligible, proseOrDataExtensions,
    ScanEntry.skip, scanSkip]

/-- The issue's case: a scan whose only occurrence of the symbol is in a
markdown file reports the symbol absent (for a claim that cites no markdown
file), when it read every other file it wanted to. The markdown file does not
make the search incomplete, whatever its size. -/
theorem markdown_only_occurrence_is_absent (limit : Nat) (cited : List CitedFile)
    (path size : Nat) (hasNul : Bool) (rest : List ScanEntry)
    (hcited : some "md" ∉ cited.map (·.extension))
    (hrest : ∀ entry ∈ rest, mayHit cited entry = true →
      entry.skip limit = none ∧ entry.symbolInCode = false) :
    symbolAnswer limit cited
        ({ path := path, extension := some "md", size := size, hasNul := hasNul,
           symbolInCode := true } :: rest) = .absent := by
  rw [absent_iff_searched_everywhere]
  intro entry hmem hmay
  rcases List.mem_cons.mp hmem with rfl | hmem
  · have hmd := (prose_never_eligible (cited.map (·.extension)) "md"
      (by simp [proseOrDataExtensions]) hcited).1
    simp [mayHit, hmd] at hmay
  · exact hrest entry hmem hmay

end Nasca.ClaimScan
