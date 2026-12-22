/-
# Workspace-root repository scope (issue #153)

Models `src/core/repo_scope.rs`: how a workspace root is classified against
the git work tree around it, which commit `init` may pin for it, whether a
command may read commits (or the work tree) for it, and how root-relative
citation paths are translated to and from repository paths.

The bug this model rules out: git discovers a repository by walking up from
the directory it runs in, so `git -C <root>` reads the nearest *enclosing*
repository. Before the fix, an untracked copy of a project inside another
repository pinned that outer repository's `HEAD` (`init`), and a root that is a
tracked subdirectory of a monorepo read claim path `src/lib.rs` at the
repository top level instead of `sub/src/lib.rs` (`verify-citations`,
`citations --changed`).

The review of the first fix found that the facts it decided on were too
coarse, and this revision widens them:

* A tracking probe that *failed* inside a work tree (a corrupt or newer index)
  used to fall back to "no repository", which runs git in the root, so git
  rediscovered the enclosing repository and read claim paths unprefixed: the
  #153 bug again. That case is now `trackingUnknown`, a refusal
  (`never_reads_unprefixed_inside_work_tree`,
  `no_repository_only_outside_work_tree`).
* An index entry at the root that is a gitlink (an uninitialised submodule)
  used to count as a tracked subdirectory of the superproject. It is now
  `uninitializedSubmodule`, a refusal.
* "Tracked" used to mean "listed in today's index", so a historical query
  (`verify-citations --rev <old>`, `citations --changed <old>..HEAD`) was
  refused once the subtree had been moved or removed. A root that is not in
  the index and not ignored is now `unindexedSubdir`: it is read at a revision
  whose tree contains it (and diffed between two revisions when either
  contains it), and refused at any other revision and for work-tree reads.
  An ignored root is still refused everywhere.

## Abstractions

* Rust asks git up to four questions and reduces the answers to `RootFacts`:
  whether git could be run at all; whether a work tree encloses the root
  (`git rev-parse --show-toplevel --show-prefix` succeeds); the root's prefix
  inside that work tree (as path components, `[]` at the top level, `none`
  when git's output could not be read); what the index says about the root
  (the first record of `git ls-files --stage -z --full-name -- .`: some entry,
  a gitlink exactly at the root, no entry, or a failure); and, for a root
  with no index entry, whether it is ignored (`git check-ignore -q -- .`;
  Rust counts a failed answer as ignored).
* A read is of the work tree (and index), of one revision, or of a diff
  between two revisions; for a revision, Rust supplies whether that
  revision's tree has a directory at the prefix
  (`git cat-file -t <commit>:<prefix>`). Rust asks this only for an
  `unindexedSubdir` root, the one location whose decision depends on it
  (`target_matters_only_for_unindexed`).
* Paths are lists of components (`Path := List String`). Git paths are
  always `/`-separated; Rust splits and joins them, and claim paths are
  validated (no empty, `.` or `..` components) before they reach this model.
* Commits are opaque `Nat`s.

## Boundary

Not modelled: running git, canonicalising filesystem paths, symlinks,
`GIT_CEILING_DIRECTORIES`, splitting strings into components, or what a read
does once its scope is decided. Rust computes `RootFacts` and the read
target and calls these decisions; this file proves what follows from them.
-/

namespace Nasca.RepoScope

/-- A repository or root-relative path, as components. -/
abbrev Path := List String

/-- What the index says about the root: the first record of
`git ls-files --stage -z --full-name -- .` run in the root. -/
inductive TrackProbe
  /-- Some entry under the root (not a gitlink at the root itself). -/
  | tracked
  /-- The entry at the root itself is a gitlink (mode `160000`): an
  uninitialised submodule directory. -/
  | gitlink
  /-- No entry under the root (git exited 0 with no output). -/
  | untracked
  /-- Git failed: a corrupt, unreadable or newer index, a signal. -/
  | failed
  deriving DecidableEq, Repr

/-- What Rust learns from git about a workspace root. -/
structure RootFacts where
  gitRuns : Bool
  insideWorkTree : Bool
  /-- `--show-prefix` as components; `none` when git reported a work tree but
  its output could not be read. -/
  pathPrefix : Option Path
  track : TrackProbe
  /-- The root is ignored by the enclosing repository (asked only for an
  untracked root; a failed answer counts as ignored). -/
  ignored : Bool
  deriving DecidableEq, Repr

/-- How a workspace root relates to the enclosing work tree. -/
inductive Location
  /-- The root is the top level of its own work tree. -/
  | ownRepo
  /-- The index lists a path under the root. -/
  | trackedSubdir (pathPrefix : Path)
  /-- Nothing under the root is in the index and the root is not ignored: a
  subtree that was moved or removed, or a never-added directory. -/
  | unindexedSubdir (pathPrefix : Path)
  /-- Nothing under the root is in the index and the root is ignored (the
  `.scratch/` copy). -/
  | ignoredInsideRepo (pathPrefix : Path)
  /-- The index entry at the root is a gitlink: an uninitialised submodule. -/
  | uninitializedSubmodule (pathPrefix : Path)
  /-- A work tree encloses the root but git could not say what its index
  holds under the root (or what the prefix is). -/
  | trackingUnknown (pathPrefix : Path)
  /-- No work tree encloses the root. -/
  | noRepo
  /-- Git could not be run. -/
  | gitUnavailable
  deriving DecidableEq, Repr

/-- Classify a root. The prefix alone decides "own repository": git reports
an empty prefix exactly at the work-tree top level. -/
def classify (facts : RootFacts) : Location :=
  if !facts.gitRuns then .gitUnavailable
  else if !facts.insideWorkTree then .noRepo
  else match facts.pathPrefix with
    | none => .trackingUnknown []
    | some [] => .ownRepo
    | some pre@(_ :: _) =>
      match facts.track with
      | .tracked => .trackedSubdir pre
      | .gitlink => .uninitializedSubmodule pre
      | .untracked => if facts.ignored then .ignoredInsideRepo pre else .unindexedSubdir pre
      | .failed => .trackingUnknown pre

/-- The commit `init` pins, given the `HEAD` git reports from the root (the
enclosing repository's `HEAD` when there is one). Only a repository whose
index tracks the root is pinned. -/
def pinnedCommit (location : Location) (head : Option Nat) : Option Nat :=
  match location with
  | .ownRepo => head
  | .trackedSubdir _ => head
  | .unindexedSubdir _ => none
  | .ignoredInsideRepo _ => none
  | .uninitializedSubmodule _ => none
  | .trackingUnknown _ => none
  | .noRepo => none
  | .gitUnavailable => none

/-- What a command reads for the root. -/
inductive ReadTarget
  /-- The work tree and index (`diff` against the work tree, `status`,
  `ls-files`). -/
  | workTree
  /-- One revision; `hasRoot`: its tree has a directory at the prefix. -/
  | revision (hasRoot : Bool)
  /-- A diff between two revisions (`citations --changed A..B`, `changes
  --from A --to B`); whether each side's tree has a directory at the prefix.
  A diff in which only one side has the root is meaningful: the subtree was
  added or removed between them. -/
  | diff (fromHasRoot toHasRoot : Bool)
  deriving DecidableEq, Repr

/-- Why a read is refused (`repo_root_untracked`, or `repo_root_unknown` for
`trackingUnknown`). -/
inductive Refusal
  | ignored
  | notInIndex
  | absentFromRevision
  | uninitializedSubmodule
  | trackingUnknown
  deriving DecidableEq, Repr

/-- How a command that reads commits may proceed for a root. -/
inductive ReadScope
  /-- Read the repository, translating paths with this prefix. -/
  | scoped (pathPrefix : Path)
  /-- Refuse, for this reason. -/
  | refuse (reason : Refusal)
  /-- No work tree encloses the root: git runs in the root and fails as it
  reports. -/
  | noRepository
  deriving DecidableEq, Repr

/-- The read scope for a root's location and what is read. -/
def readScope : Location → ReadTarget → ReadScope
  | .ownRepo, _ => .scoped []
  | .trackedSubdir pre, _ => .scoped pre
  | .unindexedSubdir pre, .revision true => .scoped pre
  | .unindexedSubdir _, .revision false => .refuse .absentFromRevision
  | .unindexedSubdir pre, .diff a b => if a || b then .scoped pre else .refuse .absentFromRevision
  | .unindexedSubdir _, .workTree => .refuse .notInIndex
  | .ignoredInsideRepo _, _ => .refuse .ignored
  | .uninitializedSubmodule _, _ => .refuse .uninitializedSubmodule
  | .trackingUnknown _, _ => .refuse .trackingUnknown
  | .noRepo, _ => .noRepository
  | .gitUnavailable, _ => .noRepository

/-- Root-relative path to repository path. -/
def toGit (pre p : Path) : Path := pre ++ p

/-- Repository path to root-relative path; `none` outside the prefix. -/
def fromGit : Path → Path → Option Path
  | [], q => some q
  | _ :: _, [] => none
  | a :: pre, b :: q => if a = b then fromGit pre q else none

/-- Restrict repository paths (from `ls-tree`, `diff`, `ls-files`) to the
root and translate them; the root directory itself is dropped. -/
def scopePaths (pre : Path) (paths : List Path) : List Path :=
  (paths.filterMap (fromGit pre)).filter (fun p => !p.isEmpty)

/-- The repository path a command reads for a root-relative claim path, or
`none` when it must not read the repository at all. Rust performs this in
two steps: `GitRepo::for_root`/`admit_*` decide `readScope`, then
`GitRepo::to_git_path` applies `toGit` with the scoped prefix. -/
def readPath (location : Location) (target : ReadTarget) (p : Path) : Option Path :=
  match readScope location target with
  | .scoped pre => some (toGit pre p)
  | .refuse _ => none
  | .noRepository => none

/-! ## Supporting lemmas -/

theorem fromGit_toGit (pre p : Path) : fromGit pre (toGit pre p) = some p := by
  induction pre with
  | nil => rfl
  | cons a pre ih => simp [toGit, fromGit] at ih ⊢; exact ih

theorem toGit_of_fromGit (pre q p : Path) (h : fromGit pre q = some p) :
    toGit pre p = q := by
  induction pre generalizing q with
  | nil =>
    simp [fromGit] at h
    simp [toGit, h]
  | cons a pre ih =>
    cases q with
    | nil => simp [fromGit] at h
    | cons b q =>
      by_cases hab : a = b
      · subst hab
        simp [fromGit] at h
        have := ih q h
        simp [toGit] at this ⊢
        exact this
      · simp [fromGit, hab] at h

theorem fromGit_some_iff (pre q p : Path) :
    fromGit pre q = some p ↔ q = toGit pre p := by
  constructor
  · intro h
    exact (toGit_of_fromGit pre q p h).symm
  · intro h
    subst h
    exact fromGit_toGit pre p

theorem fromGit_eq_none_iff (pre q : Path) :
    fromGit pre q = none ↔ ¬ pre <+: q := by
  constructor
  · intro h hpre
    rcases hpre with ⟨rest, hrest⟩
    have := fromGit_toGit pre rest
    simp [toGit, hrest, h] at this
  · intro h
    cases hq : fromGit pre q with
    | none => rfl
    | some p =>
      exfalso
      apply h
      have := toGit_of_fromGit pre q p hq
      exact ⟨p, this⟩

theorem toGit_ne_self (pre p : Path) (hpre : pre ≠ []) : toGit pre p ≠ p := by
  intro h
  have hlen := congrArg List.length h
  simp [toGit] at hlen
  exact hpre hlen

theorem classify_ownRepo_iff (facts : RootFacts) :
    classify facts = .ownRepo ↔
      facts.gitRuns = true ∧ facts.insideWorkTree = true ∧ facts.pathPrefix = some [] := by
  rcases facts with ⟨gitRuns, inside, pre, track, ignored⟩
  cases gitRuns <;> cases inside <;> simp [classify]
  rcases pre with _ | _ | ⟨a, rest⟩ <;> simp
  cases track <;> cases ignored <;> simp

theorem classify_trackedSubdir_iff (facts : RootFacts) (pre : Path) :
    classify facts = .trackedSubdir pre ↔
      facts.gitRuns = true ∧ facts.insideWorkTree = true ∧ facts.pathPrefix = some pre ∧
        pre ≠ [] ∧ facts.track = .tracked := by
  rcases facts with ⟨gitRuns, inside, factPre, track, ignored⟩
  rcases factPre with _ | _ | ⟨a, rest⟩ <;> cases gitRuns <;> cases inside <;>
    cases track <;> cases ignored <;> simp [classify]
  all_goals
    intro h
    subst h
    simp

/-- Every location other than `noRepo`/`gitUnavailable` comes from facts
with git running inside a work tree. -/
theorem classify_inside (facts : RootFacts)
    (h : classify facts ≠ .noRepo ∧ classify facts ≠ .gitUnavailable) :
    facts.gitRuns = true ∧ facts.insideWorkTree = true := by
  rcases facts with ⟨gitRuns, inside, pre, track, ignored⟩
  cases gitRuns <;> cases inside <;> simp [classify] at h ⊢

/-- The prefix a location carries is the one git reported (or `[]` when the
prefix was unreadable, a location that never reads). -/
theorem readScope_scoped_prefix (facts : RootFacts) (target : ReadTarget) (pre : Path)
    (h : readScope (classify facts) target = .scoped pre) :
    facts.pathPrefix = some pre := by
  rcases facts with ⟨gitRuns, inside, factPre, track, ignored⟩
  rcases factPre with _ | _ | ⟨a, rest⟩ <;> cases gitRuns <;> cases inside <;>
    cases track <;> cases ignored <;> rcases target with _ | ⟨_ | _⟩ | ⟨_ | _, _ | _⟩ <;>
    simp [classify, readScope] at h ⊢ <;> simp_all

/-! ## Public theorems -/

/-- Classification is total: every root lands in exactly one of the eight
locations (the function is deterministic by construction), and every
subdirectory location carries a non-empty prefix. -/
theorem classify_total (facts : RootFacts) :
    classify facts = .ownRepo ∨
      (∃ pre, pre ≠ [] ∧ classify facts = .trackedSubdir pre) ∨
      (∃ pre, pre ≠ [] ∧ classify facts = .unindexedSubdir pre) ∨
      (∃ pre, pre ≠ [] ∧ classify facts = .ignoredInsideRepo pre) ∨
      (∃ pre, pre ≠ [] ∧ classify facts = .uninitializedSubmodule pre) ∨
      (∃ pre, classify facts = .trackingUnknown pre) ∨
      classify facts = .noRepo ∨
      classify facts = .gitUnavailable := by
  rcases facts with ⟨gitRuns, inside, pre, track, ignored⟩
  cases gitRuns <;> cases inside <;> simp [classify]
  rcases pre with _ | _ | ⟨a, rest⟩ <;> simp
  cases track <;> cases ignored <;> simp

/-- An own repository has an empty prefix, so its paths are used as given. -/
theorem own_repo_empty_prefix (facts : RootFacts) (h : classify facts = .ownRepo)
    (target : ReadTarget) :
    facts.pathPrefix = some [] ∧ readScope (classify facts) target = .scoped [] := by
  rw [h]
  exact ⟨((classify_ownRepo_iff facts).mp h).2.2, rfl⟩

/-- Review finding F1, the #153 bug through the back door: a read always
applies the prefix git reported, or does not happen. No combination of facts
(a failed tracking probe, an unreadable prefix, a gitlink, an ignored or
unindexed root) reads a claim path unprefixed at the enclosing repository's
top level. -/
theorem never_reads_unprefixed_inside_work_tree (facts : RootFacts) (target : ReadTarget)
    (p q : Path)
    (h : readPath (classify facts) target p = some q) :
    ∃ pre, facts.pathPrefix = some pre ∧ q = pre ++ p := by
  cases hscope : readScope (classify facts) target with
  | «scoped» pre =>
    simp [readPath, hscope, toGit] at h
    exact ⟨pre, readScope_scoped_prefix facts target pre hscope, h.symm⟩
  | refuse _ => simp [readPath, hscope] at h
  | noRepository => simp [readPath, hscope] at h

/-- Review finding F1: "no repository" (git runs in the root and fails as it
reports) is reached only when git cannot run or no work tree encloses the
root. Inside a work tree the decision is always a scoped read or a refusal,
never a fallback that lets git rediscover the enclosing repository. -/
theorem no_repository_only_outside_work_tree (facts : RootFacts) (target : ReadTarget)
    (h : readScope (classify facts) target = .noRepository) :
    facts.gitRuns = false ∨ facts.insideWorkTree = false := by
  rcases facts with ⟨gitRuns, inside, pre, track, ignored⟩
  cases gitRuns <;> cases inside <;> simp [classify] at h ⊢
  rcases pre with _ | _ | ⟨a, rest⟩ <;> cases track <;> cases ignored <;>
    rcases target with _ | ⟨_ | _⟩ | ⟨_ | _, _ | _⟩ <;> simp [readScope] at h

/-- Review finding F1, the lab case: a work tree encloses the root but the
index cannot be read (`ls-files` exits 128). Nothing is pinned and every
read is refused with `trackingUnknown`. -/
theorem tracking_unknown_never_reads (facts : RootFacts) (head : Option Nat)
    (hgit : facts.gitRuns = true) (hinside : facts.insideWorkTree = true)
    (hunknown : facts.track = .failed ∨ facts.pathPrefix = none)
    (hsub : facts.pathPrefix ≠ some []) :
    pinnedCommit (classify facts) head = none ∧
      ∀ target, readScope (classify facts) target = .refuse .trackingUnknown := by
  rcases facts with ⟨gitRuns, inside, pre, track, ignored⟩
  simp at hgit hinside hunknown hsub
  subst hgit hinside
  rcases pre with _ | _ | ⟨a, rest⟩
  · exact ⟨rfl, fun _ => rfl⟩
  · exact absurd rfl hsub
  · rcases hunknown with hfailed | hnone
    · subst hfailed
      exact ⟨rfl, fun _ => rfl⟩
    · simp at hnone

/-- An ignored root never pins a commit and is refused for every read,
whatever `HEAD` the enclosing repository reports and whatever its history
contains. -/
theorem ignored_never_reads (facts : RootFacts) (pre : Path) (head : Option Nat)
    (h : classify facts = .ignoredInsideRepo pre) :
    pinnedCommit (classify facts) head = none ∧
      ∀ target p, readScope (classify facts) target = .refuse .ignored ∧
        readPath (classify facts) target p = none := by
  rw [h]
  exact ⟨rfl, fun _ _ => ⟨rfl, rfl⟩⟩

/-- Issue #153, `init`: a copy inside another repository whose index tracks
nothing under it (the `.scratch/` copy) pins no commit, even though git, run
from the copy, reports the outer repository's `HEAD`. It never reads the work
tree, never reads a revision that lacks it, and, when ignored, reads
nothing at all. -/
theorem untracked_copy_never_pins_outer_head (facts : RootFacts) (outerHead : Nat)
    (hgit : facts.gitRuns = true) (hinside : facts.insideWorkTree = true)
    (hsub : facts.pathPrefix ≠ some []) (huntracked : facts.track = .untracked) :
    pinnedCommit (classify facts) (some outerHead) = none ∧
      (∀ p, readPath (classify facts) .workTree p = none) ∧
      (∀ p, readPath (classify facts) (.revision false) p = none) ∧
      (facts.ignored = true → ∀ target p, readPath (classify facts) target p = none) := by
  rcases facts with ⟨gitRuns, inside, pre, track, ignored⟩
  simp at hgit hinside hsub huntracked
  subst hgit hinside huntracked
  rcases pre with _ | _ | ⟨a, rest⟩
  · exact ⟨rfl, fun _ => rfl, fun _ => rfl, fun _ _ _ => rfl⟩
  · exact absurd rfl hsub
  · cases ignored
    · refine ⟨rfl, fun _ => rfl, fun _ => rfl, ?_⟩
      intro hfalse
      simp at hfalse
    · exact ⟨rfl, fun _ => rfl, fun _ => rfl, fun _ _ _ => rfl⟩

/-- Review finding F7: a root that is not in today's index and not ignored
(a subtree moved or removed since) is read exactly at the revisions whose
tree contains it, and diffed exactly between revisions at least one of
which contains it, always under its own prefix; it is refused for the work
tree and for revisions that lack it. -/
theorem unindexed_reads_only_revisions_with_root (facts : RootFacts) (pre : Path)
    (h : classify facts = .unindexedSubdir pre) (target : ReadTarget) :
    (readScope (classify facts) target = .scoped pre ↔
        (target = .revision true ∨ ∃ a b, target = .diff a b ∧ (a || b) = true)) ∧
      (∀ pre', readScope (classify facts) target = .scoped pre' → pre' = pre) ∧
      pinnedCommit (classify facts) none = none := by
  rw [h]
  refine ⟨?_, ?_, rfl⟩
  · rcases target with _ | ⟨_ | _⟩ | ⟨_ | _, _ | _⟩ <;> simp [readScope]
  · intro pre' hscope
    rcases target with _ | ⟨_ | _⟩ | ⟨_ | _, _ | _⟩ <;> simp [readScope] at hscope <;>
      exact hscope.symm

/-- Review finding F8: an uninitialised submodule directory (a gitlink at the
root in the superproject's index) is never treated as a subdirectory of the
superproject: nothing is pinned and every read is refused. -/
theorem uninitialized_submodule_refused (facts : RootFacts) (head : Option Nat)
    (hgit : facts.gitRuns = true) (hinside : facts.insideWorkTree = true)
    (hsub : facts.pathPrefix ≠ some []) (hlink : facts.track = .gitlink) :
    pinnedCommit (classify facts) head = none ∧
      ∀ target, readScope (classify facts) target = .refuse .uninitializedSubmodule ∨
        readScope (classify facts) target = .refuse .trackingUnknown := by
  rcases facts with ⟨gitRuns, inside, pre, track, ignored⟩
  simp at hgit hinside hsub hlink
  subst hgit hinside hlink
  rcases pre with _ | _ | ⟨a, rest⟩
  · exact ⟨rfl, fun _ => Or.inr rfl⟩
  · exact absurd rfl hsub
  · exact ⟨rfl, fun _ => Or.inl rfl⟩

/-- A revision that contains the root is the most permissive read: whatever
a location allows for some target, it allows for `.revision true`, with the
same prefix. `GitRepo::for_root` refuses a root up front exactly when this
target is refused. -/
theorem revision_with_root_most_permissive (location : Location) (target : ReadTarget)
    (pre : Path) (h : readScope location target = .scoped pre) :
    readScope location (.revision true) = .scoped pre := by
  cases location <;> rcases target with _ | ⟨_ | _⟩ | ⟨_ | _, _ | _⟩ <;> simp [readScope] at h ⊢ <;> exact h

/-- The target decides nothing except for an unindexed root, so Rust asks
whether a revision contains the root only for that location. -/
theorem target_matters_only_for_unindexed (location : Location)
    (h : ∀ pre, location ≠ .unindexedSubdir pre) (target target' : ReadTarget) :
    readScope location target = readScope location target' := by
  cases location <;> simp at h <;> rfl

/-- Only a repository whose index tracks the root is pinned: a pinned commit
comes from an own repository or a tracked subdirectory. -/
theorem pinned_only_if_tracked (location : Location) (head : Option Nat) (c : Nat)
    (h : pinnedCommit location head = some c) :
    location = .ownRepo ∨ ∃ pre, location = .trackedSubdir pre := by
  cases location <;> simp [pinnedCommit] at h ⊢

/-- Issue #153, `verify-citations` / `citations --changed`: in a tracked
subdirectory, a claim path is read under the prefix, never at the top level,
for every target. -/
theorem subdir_claim_read_under_prefix (facts : RootFacts) (pre p : Path)
    (h : classify facts = .trackedSubdir pre) (target : ReadTarget) :
    readPath (classify facts) target p = some (pre ++ p) ∧
      readPath (classify facts) target p ≠ some p := by
  have hne := ((classify_trackedSubdir_iff facts pre).mp h).2.2.2.1
  rw [h]
  refine ⟨rfl, ?_⟩
  simp [readPath, readScope]
  exact toGit_ne_self pre p hne

/-- Path translation round-trips: a root-relative path read from git comes
back unchanged. -/
theorem path_round_trip (pre p : Path) : fromGit pre (toGit pre p) = some p :=
  fromGit_toGit pre p

/-- `fromGit` rejects every repository path outside the prefix. -/
theorem fromGit_rejects_outside (pre q : Path) (h : ¬ pre <+: q) :
    fromGit pre q = none :=
  (fromGit_eq_none_iff pre q).mpr h

/-- A scan or diff restricted to the root reports only paths that git listed
inside the prefix subtree, each translated back exactly. -/
theorem scope_paths_inside (pre : Path) (paths : List Path) (p : Path)
    (h : p ∈ scopePaths pre paths) :
    toGit pre p ∈ paths ∧ pre <+: toGit pre p ∧ p ≠ [] := by
  simp [scopePaths, List.mem_filterMap] at h
  rcases h with ⟨⟨q, hq, hfrom⟩, hne⟩
  have hq' := toGit_of_fromGit pre q p hfrom
  refine ⟨hq' ▸ hq, ⟨p, rfl⟩, ?_⟩
  intro hp
  subst hp
  simp at hne

/-- Every non-empty path git lists under the prefix is reported. -/
theorem scope_paths_complete (pre : Path) (paths : List Path) (p : Path)
    (hmem : toGit pre p ∈ paths) (hne : p ≠ []) :
    p ∈ scopePaths pre paths := by
  simp [scopePaths, List.mem_filterMap]
  refine ⟨⟨toGit pre p, hmem, fromGit_toGit pre p⟩, ?_⟩
  cases p with
  | nil => exact absurd rfl hne
  | cons _ _ => simp

end Nasca.RepoScope
