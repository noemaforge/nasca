/-
# Workspace-root repository scope (issue #153)

Models `src/core/repo_scope.rs`: how a workspace root is classified against
the git work tree around it, which commit `init` may pin for it, whether a
command may read commits for it, and how root-relative citation paths are
translated to and from repository paths.

The bug this model rules out: git discovers a repository by walking up from
the directory it runs in, so `git -C <root>` reads the nearest *enclosing*
repository. Before the fix, an untracked copy of a project inside another
repository pinned that outer repository's `HEAD` (`init`), and a root that is a
tracked subdirectory of a monorepo read claim path `src/lib.rs` at the
repository top level instead of `sub/src/lib.rs` (`verify-citations`,
`citations --changed`).

## Abstractions

* Rust asks git three questions and reduces the answers to `RootFacts`:
  whether git could be run at all, whether a work tree encloses the root
  (`git rev-parse --show-toplevel` succeeds), the root's prefix inside that
  work tree (`--show-prefix`, as path components; `[]` at the top level), and
  whether the enclosing index tracks any path under the prefix
  (`git ls-files --error-unmatch -- .`: exit 0, exit 1, or another failure).
* Paths are lists of components (`Path := List String`). Git paths are
  always `/`-separated; Rust splits and joins them, and claim paths are
  validated (no empty, `.` or `..` components) before they reach this model.
* Commits are opaque `Nat`s.

## Boundary

Not modelled: running git, canonicalising filesystem paths, symlinks,
`GIT_CEILING_DIRECTORIES`, splitting strings into components, or what a read
does once its scope is decided. Rust computes `RootFacts` and calls these
decisions; this file proves what follows from them.
-/

namespace Nasca.RepoScope

/-- A repository or root-relative path, as components. -/
abbrev Path := List String

/-- Outcome of `git ls-files --error-unmatch -- .` in the root. -/
inductive TrackProbe
  | tracked
  | untracked
  | failed
  deriving DecidableEq, Repr

/-- What Rust learns from git about a workspace root. -/
structure RootFacts where
  gitRuns : Bool
  insideWorkTree : Bool
  pathPrefix : Path
  track : TrackProbe
  deriving DecidableEq, Repr

/-- How a workspace root relates to the enclosing work tree. -/
inductive Location
  | ownRepo
  | trackedSubdir (pathPrefix : Path)
  | untrackedInsideRepo (pathPrefix : Path)
  | noRepo
  | unavailable
  deriving DecidableEq, Repr

/-- Classify a root. The prefix alone decides "own repository": git reports
an empty prefix exactly at the work-tree top level. -/
def classify (facts : RootFacts) : Location :=
  if !facts.gitRuns then .unavailable
  else if !facts.insideWorkTree then .noRepo
  else match facts.pathPrefix with
    | [] => .ownRepo
    | pre@(_ :: _) =>
      match facts.track with
      | .tracked => .trackedSubdir pre
      | .untracked => .untrackedInsideRepo pre
      | .failed => .unavailable

/-- The commit `init` pins, given the `HEAD` git reports from the root (the
enclosing repository's `HEAD` when there is one). -/
def pinnedCommit (location : Location) (head : Option Nat) : Option Nat :=
  match location with
  | .ownRepo => head
  | .trackedSubdir _ => head
  | .untrackedInsideRepo _ => none
  | .noRepo => none
  | .unavailable => none

/-- How a command that reads commits may proceed for a root. -/
inductive ReadScope
  /-- Read the repository, translating paths with this prefix. -/
  | scoped (pathPrefix : Path)
  /-- Refuse: the enclosing repository does not track the root
  (`repo_root_untracked`). -/
  | refuseUntracked
  /-- No repository to read: git runs in the root and fails as it reports. -/
  | noRepository
  deriving DecidableEq, Repr

/-- The read scope for a root's location. -/
def readScope : Location → ReadScope
  | .ownRepo => .scoped []
  | .trackedSubdir pre => .scoped pre
  | .untrackedInsideRepo _ => .refuseUntracked
  | .noRepo => .noRepository
  | .unavailable => .noRepository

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
`none` when it must not read the repository at all. -/
def readPath (location : Location) (p : Path) : Option Path :=
  match readScope location with
  | .scoped pre => some (toGit pre p)
  | .refuseUntracked => none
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
      facts.gitRuns = true ∧ facts.insideWorkTree = true ∧ facts.pathPrefix = [] := by
  rcases facts with ⟨gitRuns, inside, pre, track⟩
  cases gitRuns <;> cases inside <;> cases pre <;> cases track <;> simp [classify]

theorem classify_trackedSubdir_iff (facts : RootFacts) (pre : Path) :
    classify facts = .trackedSubdir pre ↔
      facts.gitRuns = true ∧ facts.insideWorkTree = true ∧ facts.pathPrefix = pre ∧
        pre ≠ [] ∧ facts.track = .tracked := by
  rcases facts with ⟨gitRuns, inside, factPre, track⟩
  cases gitRuns <;> cases inside <;> cases factPre <;> cases track <;>
    simp [classify]
  intro h
  subst h
  simp

/-! ## Public theorems -/

/-- Classification is total: every root lands in exactly one of the five
locations (the function is deterministic by construction). -/
theorem classify_total (facts : RootFacts) :
    classify facts = .ownRepo ∨
      (∃ pre, pre ≠ [] ∧ classify facts = .trackedSubdir pre) ∨
      (∃ pre, pre ≠ [] ∧ classify facts = .untrackedInsideRepo pre) ∨
      classify facts = .noRepo ∨
      classify facts = .unavailable := by
  rcases facts with ⟨gitRuns, inside, pre, track⟩
  cases gitRuns <;> cases inside <;> simp [classify]
  cases pre with
  | nil => simp
  | cons a rest => cases track <;> simp

/-- An own repository has an empty prefix, so its paths are used as given. -/
theorem own_repo_empty_prefix (facts : RootFacts) (h : classify facts = .ownRepo) :
    facts.pathPrefix = [] ∧ readScope (classify facts) = .scoped [] := by
  rw [h]
  exact ⟨((classify_ownRepo_iff facts).mp h).2.2, rfl⟩

/-- An untracked or ignored root never pins a commit, whatever `HEAD` the
enclosing repository reports. -/
theorem untracked_never_pins (facts : RootFacts) (pre : Path) (head : Option Nat)
    (h : classify facts = .untrackedInsideRepo pre) :
    pinnedCommit (classify facts) head = none := by
  rw [h]
  rfl

/-- An untracked or ignored root never reads the enclosing repository:
every commit-reading command refuses it and reads no path. -/
theorem untracked_never_reads (facts : RootFacts) (pre : Path)
    (h : classify facts = .untrackedInsideRepo pre) :
    readScope (classify facts) = .refuseUntracked ∧
      ∀ p, readPath (classify facts) p = none := by
  rw [h]
  exact ⟨rfl, fun _ => rfl⟩

/-- Issue #153, `init`: a copy inside another repository that tracks nothing
under it (the `.scratch/` copy) pins no commit and reads nothing, even though
git, run from the copy, reports the outer repository's `HEAD`. -/
theorem untracked_copy_never_pins_outer_head (facts : RootFacts) (outerHead : Nat)
    (hgit : facts.gitRuns = true) (hinside : facts.insideWorkTree = true)
    (hsub : facts.pathPrefix ≠ []) (huntracked : facts.track = .untracked) :
    pinnedCommit (classify facts) (some outerHead) = none ∧
      ∀ p, readPath (classify facts) p = none := by
  rcases facts with ⟨gitRuns, inside, pre, track⟩
  simp at hgit hinside hsub huntracked
  subst hgit hinside huntracked
  cases pre with
  | nil => exact absurd rfl hsub
  | cons a rest =>
    exact ⟨rfl, fun _ => rfl⟩

/-- Only a repository that tracks the root is pinned: a pinned commit comes
from an own repository or a tracked subdirectory. -/
theorem pinned_only_if_tracked (location : Location) (head : Option Nat) (c : Nat)
    (h : pinnedCommit location head = some c) :
    location = .ownRepo ∨ ∃ pre, location = .trackedSubdir pre := by
  cases location <;> simp [pinnedCommit] at h ⊢

/-- Issue #153, `verify-citations` / `citations --changed`: in a tracked
subdirectory, a claim path is read under the prefix, never at the top level. -/
theorem subdir_claim_read_under_prefix (facts : RootFacts) (pre p : Path)
    (h : classify facts = .trackedSubdir pre) :
    readPath (classify facts) p = some (pre ++ p) ∧
      readPath (classify facts) p ≠ some p := by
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
