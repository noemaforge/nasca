/-!
# BundleTrust: when a signed bundle is accepted

Models `src/core/bundle_trust.rs` (issue #146). A bundle's manifest lists the
digest of every other file and is signed with ed25519. `nasca verify --bundle`
accepts the directory only when a trusted key signed the manifest and the
directory holds exactly the listed files.

Names, digests, key ids, keys and signatures are opaque `Nat`s. Whether a
signature is valid is a parameter: ed25519, SHA-256, the canonical bytes that
are signed, walking the directory and reading key files stay in Rust. So the
theorems speak about digests; that equal digests mean equal contents is the
usual assumption about SHA-256.

File names are unique on both sides. In Rust they are map keys, and a manifest
that repeats one is refused when it is parsed. Key ids are not assumed unique:
an id that two entries share is trusted by neither.

A genuine older bundle, or one the same signer made for another repository, is
accepted: the model says who signed a bundle, not that it is the one wanted.
-/

namespace Nasca.BundleTrust

/-- A file name and the digest of its contents. -/
structure File where
  name : Nat
  digest : Nat
  deriving DecidableEq, Repr

/-- Everything in the manifest that is signed: all of it but the signature. -/
structure Body where
  files : List File
  /-- The other manifest fields: versions, commit, repository. -/
  rest : Nat
  deriving DecidableEq, Repr

structure Signature where
  keyId : Nat
  value : Nat
  deriving DecidableEq, Repr

structure Manifest where
  body : Body
  signature : Option Signature
  deriving DecidableEq, Repr

/-- One entry of the consumer's trusted-key file. -/
structure TrustedKey where
  id : Nat
  key : Nat
  deriving DecidableEq, Repr

inductive Verdict
  | unsigned
  | unknownKey (keyId : Nat)
  | badSignature (keyId : Nat)
  /-- The manifest is authentic, but the directory is not what it lists. -/
  | contents (keyId : Nat) (mismatched extra : List Nat)
  | accepted (keyId : Nat)
  deriving DecidableEq, Repr

/-- The digest of a file; `none` when it is not there. -/
def digestOf (files : List File) (name : Nat) : Option Nat :=
  (files.find? (·.name == name)).map (·.digest)

/-- Listed files that the directory lacks, or holds with other contents. -/
def mismatched (listed directory : List File) : List Nat :=
  (listed.filter fun file => digestOf directory file.name != digestOf listed file.name).map
    (·.name)

/-- Files in the directory that the manifest does not list. -/
def extra (listed directory : List File) : List Nat :=
  (directory.filter fun file => (digestOf listed file.name).isNone).map (·.name)

/-- The trusted key with an id; `none` when no entry has it, or several do. -/
def trustedKey (trusted : List TrustedKey) (keyId : Nat) : Option Nat :=
  match trusted.filter (·.id == keyId) with
  | [entry] => some entry.key
  | _ => none

/-- Judge a bundle. The signature comes first, so nothing is said about the
contents on the word of an unauthenticated manifest. -/
def judge (valid : Nat → Body → Nat → Bool) (trusted : List TrustedKey) (manifest : Manifest)
    (directory : List File) : Verdict :=
  match manifest.signature with
  | none => .unsigned
  | some signature =>
    match trustedKey trusted signature.keyId with
    | none => .unknownKey signature.keyId
    | some key =>
      if valid key manifest.body signature.value then
        let wrong := mismatched manifest.body.files directory
        let more := extra manifest.body.files directory
        if wrong.isEmpty && more.isEmpty then .accepted signature.keyId
        else .contents signature.keyId wrong more
      else .badSignature signature.keyId

/-- Only an accepted bundle exits zero. -/
def exitCode : Verdict → Nat
  | .accepted _ => 0
  | _ => 1

theorem exit_zero_iff (verdict : Verdict) :
    exitCode verdict = 0 ↔ ∃ keyId, verdict = .accepted keyId := by
  cases verdict <;> simp [exitCode]

theorem trustedKey_mem {trusted : List TrustedKey} {keyId key : Nat}
    (h : trustedKey trusted keyId = some key) :
    ∃ entry ∈ trusted, entry.id = keyId ∧ entry.key = key := by
  unfold trustedKey at h
  split at h
  · next entry hfilter =>
    have hmem : entry ∈ trusted.filter (·.id == keyId) := by simp [hfilter]
    obtain ⟨hmem, hid⟩ := List.mem_filter.mp hmem
    exact ⟨entry, hmem, by simpa using hid, Option.some.inj h⟩
  · cases h

/-- Two entries with one id: neither is trusted. -/
theorem shared_id_is_not_trusted {trusted : List TrustedKey} {keyId : Nat}
    (h : 1 < (trusted.filter (·.id == keyId)).length) : trustedKey trusted keyId = none := by
  unfold trustedKey
  split
  · next hfilter => simp [hfilter] at h
  · rfl

/-! ## The directory is what the manifest lists -/

theorem digestOf_eq_none_iff (files : List File) (name : Nat) :
    digestOf files name = none ↔ ∀ file ∈ files, file.name ≠ name := by
  simp [digestOf]

/-- Nothing mismatched and nothing extra means that every name, listed or not,
has the same digest on both sides. -/
theorem contents_agree_iff (listed directory : List File) :
    (mismatched listed directory = [] ∧ extra listed directory = []) ↔
      ∀ name, digestOf directory name = digestOf listed name := by
  simp only [mismatched, extra, List.map_eq_nil_iff, List.filter_eq_nil_iff, bne_iff_ne, ne_eq,
    Decidable.not_not, Option.isNone_iff_eq_none]
  constructor
  · rintro ⟨hlisted, hextra⟩ name
    by_cases hin : ∃ file ∈ listed, file.name = name
    · obtain ⟨file, hmem, rfl⟩ := hin
      exact hlisted file hmem
    · have hnone : digestOf listed name = none :=
        (digestOf_eq_none_iff listed name).mpr fun file hmem hname => hin ⟨file, hmem, hname⟩
      rw [hnone, digestOf_eq_none_iff]
      rintro file hmem rfl
      exact hextra file hmem hnone
  · intro h
    refine ⟨fun file _ => h file.name, fun file hmem hnone => ?_⟩
    rw [← h file.name, digestOf_eq_none_iff] at hnone
    exact hnone file hmem rfl

/-- With unique names, looking a file up finds that file. -/
theorem digestOf_of_mem {files : List File} (hunique : (files.map (·.name)).Nodup) {file : File}
    (hmem : file ∈ files) : digestOf files file.name = some file.digest := by
  induction files with
  | nil => cases hmem
  | cons first rest ih =>
    simp only [List.map_cons, List.nodup_cons, List.mem_map, not_exists, not_and] at hunique
    rcases List.mem_cons.mp hmem with rfl | hrest
    · simp [digestOf]
    · have hne : (first.name == file.name) = false := by
        simpa using fun heq => hunique.1 file hrest heq.symm
      simpa [digestOf, hne] using ih hunique.2 hrest

theorem digestOf_eq_some_mem {files : List File} {name digest : Nat}
    (h : digestOf files name = some digest) : ⟨name, digest⟩ ∈ files := by
  simp only [digestOf, Option.map_eq_some_iff] at h
  obtain ⟨file, hfind, rfl⟩ := h
  have hname : file.name = name := by simpa using List.find?_some hfind
  subst hname
  exact List.mem_of_find?_eq_some hfind

/-- Every name whose digest differs is reported by one of the two lists. -/
theorem difference_is_reported {listed directory : List File} {name : Nat}
    (h : digestOf directory name ≠ digestOf listed name) :
    name ∈ mismatched listed directory ∨ name ∈ extra listed directory := by
  cases hlisted : digestOf listed name with
  | some digest =>
    refine .inl (List.mem_map.mpr ⟨⟨name, digest⟩, List.mem_filter.mpr ⟨?_, ?_⟩, rfl⟩)
    · exact digestOf_eq_some_mem hlisted
    · simpa using h
  | none =>
    cases hdirectory : digestOf directory name with
    | none => exact absurd (hdirectory.trans hlisted.symm) h
    | some digest =>
      refine .inr (List.mem_map.mpr ⟨⟨name, digest⟩, List.mem_filter.mpr ⟨?_, ?_⟩, rfl⟩)
      · exact digestOf_eq_some_mem hdirectory
      · simp [hlisted]

/-! ## What acceptance means -/

/-- A bundle is accepted exactly when it is signed, its key id is trusted, the
signature is valid under that key, and the directory holds exactly the listed
files. -/
theorem accepted_iff (valid : Nat → Body → Nat → Bool) (trusted : List TrustedKey)
    (manifest : Manifest) (directory : List File) (keyId : Nat) :
    judge valid trusted manifest directory = .accepted keyId ↔
      ∃ signature key, manifest.signature = some signature ∧ signature.keyId = keyId ∧
        trustedKey trusted keyId = some key ∧ valid key manifest.body signature.value = true ∧
          ∀ name, digestOf directory name = digestOf manifest.body.files name := by
  rw [← contents_agree_iff]
  unfold judge
  cases hs : manifest.signature with
  | none => simp
  | some signature =>
    cases hk : trustedKey trusted signature.keyId with
    | none =>
      simp only [hk, reduceCtorEq, Option.some.injEq, false_iff]
      rintro ⟨found, key, rfl, rfl, htrusted, _⟩
      rw [hk] at htrusted
      cases htrusted
    | some key =>
      simp only [hk]
      constructor
      · intro h
        split at h
        · next hvalid =>
          split at h
          · next hcontents =>
            cases h
            simp only [Bool.and_eq_true, List.isEmpty_iff] at hcontents
            exact ⟨signature, key, rfl, rfl, hk, hvalid, hcontents⟩
          · cases h
        · cases h
      · rintro ⟨found, other, hfound, rfl, htrusted, hvalid, hwrong, hextra⟩
        cases hfound
        rw [hk] at htrusted
        cases htrusted
        simp [hvalid, hwrong, hextra]

theorem unsigned_is_refused (valid : Nat → Body → Nat → Bool) (trusted : List TrustedKey)
    (body : Body) (directory : List File) :
    judge valid trusted ⟨body, none⟩ directory = .unsigned := rfl

/-- A key id that is not trusted is refused by name, whatever the signature. -/
theorem unknown_key_is_refused (valid : Nat → Body → Nat → Bool) {trusted : List TrustedKey}
    (body : Body) (signature : Signature) (directory : List File)
    (h : ∀ key ∈ trusted, key.id ≠ signature.keyId) :
    judge valid trusted ⟨body, some signature⟩ directory = .unknownKey signature.keyId := by
  have hnone : trustedKey trusted signature.keyId = none := by
    cases hk : trustedKey trusted signature.keyId with
    | none => rfl
    | some key =>
      obtain ⟨entry, hmem, hid, _⟩ := trustedKey_mem hk
      exact absurd hid (h entry hmem)
  simp [judge, hnone]

/-- The guarantee. Suppose a trusted key validates only what its owner signed.
Then the files of an accepted directory are exactly those that the owner of the
named key signed. -/
theorem accepted_directory_was_signed {valid : Nat → Body → Nat → Bool}
    {signedBy : Nat → Body → Prop} {trusted : List TrustedKey}
    (hsound : ∀ entry ∈ trusted, ∀ body value,
      valid entry.key body value = true → signedBy entry.key body)
    {manifest : Manifest} {directory : List File} {keyId : Nat}
    (hlisted : (manifest.body.files.map (·.name)).Nodup)
    (hdirectory : (directory.map (·.name)).Nodup)
    (h : judge valid trusted manifest directory = .accepted keyId) :
    ∃ entry ∈ trusted, entry.id = keyId ∧ signedBy entry.key manifest.body ∧
      ∀ file, file ∈ directory ↔ file ∈ manifest.body.files := by
  obtain ⟨signature, key, _, _, htrusted, hvalid, hfiles⟩ := (accepted_iff ..).mp h
  obtain ⟨entry, hmem, hid, rfl⟩ := trustedKey_mem htrusted
  refine ⟨entry, hmem, hid, hsound entry hmem _ _ hvalid, fun file => ⟨fun hin => ?_, fun hin => ?_⟩⟩
  · exact digestOf_eq_some_mem ((hfiles _).symm.trans (digestOf_of_mem hdirectory hin))
  · exact digestOf_eq_some_mem ((hfiles _).trans (digestOf_of_mem hlisted hin))

/-- Tampering: change, add or remove any file of an accepted bundle, and it is
refused. The verdict names the key id and that file. -/
theorem tampered_directory_is_refused {valid : Nat → Body → Nat → Bool}
    {trusted : List TrustedKey} {manifest : Manifest} {directory tampered : List File}
    {keyId : Nat} (h : judge valid trusted manifest directory = .accepted keyId) {name : Nat}
    (hchanged : digestOf tampered name ≠ digestOf directory name) :
    ∃ wrong more, judge valid trusted manifest tampered = .contents keyId wrong more ∧
      (name ∈ wrong ∨ name ∈ more) := by
  obtain ⟨signature, key, hs, rfl, hk, hvalid, hfiles⟩ := (accepted_iff ..).mp h
  have hreported := difference_is_reported (hfiles name ▸ hchanged)
  refine ⟨mismatched manifest.body.files tampered, extra manifest.body.files tampered, ?_,
    hreported⟩
  have hcond : ((mismatched manifest.body.files tampered).isEmpty &&
      (extra manifest.body.files tampered).isEmpty) = false := by
    rw [Bool.eq_false_iff]
    intro hempty
    simp only [Bool.and_eq_true, List.isEmpty_iff] at hempty
    simp [hempty.1, hempty.2] at hreported
  simp [judge, hs, hk, hvalid, hcond]

/-- The contents are judged only under a manifest that a trusted key signed. -/
theorem contents_verdict_is_authenticated {valid : Nat → Body → Nat → Bool}
    {trusted : List TrustedKey} {manifest : Manifest} {directory : List File} {keyId : Nat}
    {wrong more : List Nat}
    (h : judge valid trusted manifest directory = .contents keyId wrong more) :
    ∃ signature key, manifest.signature = some signature ∧ signature.keyId = keyId ∧
      trustedKey trusted keyId = some key ∧ valid key manifest.body signature.value = true := by
  unfold judge at h
  split at h
  · cases h
  · next signature hs =>
    split at h
    · cases h
    · next key hk =>
      split at h
      · next hvalid =>
        dsimp only at h
        split at h
        · cases h
        · cases h
          exact ⟨signature, key, hs, rfl, hk, hvalid⟩
      · cases h

/-! ## Key rotation -/

/-- Adding a trusted key with a new id changes no verdict about bundles signed
with the others, so both can be trusted while signers move. -/
theorem added_key_keeps_verdicts (valid : Nat → Body → Nat → Bool) (trusted : List TrustedKey)
    (added : TrustedKey) (manifest : Manifest) (directory : List File)
    (h : ∀ signature, manifest.signature = some signature → signature.keyId ≠ added.id) :
    judge valid (added :: trusted) manifest directory =
      judge valid trusted manifest directory := by
  unfold judge
  cases hs : manifest.signature with
  | none => rfl
  | some signature =>
    have hne : (added.id == signature.keyId) = false := by
      simpa using fun heq => h signature hs heq.symm
    simp [trustedKey, hne]

/-- Retiring a key: once no entry has its id, no bundle is accepted under that
id. In Rust the id is computed from the key, so the key has no other id. -/
theorem retired_key_accepts_nothing (valid : Nat → Body → Nat → Bool)
    (trusted : List TrustedKey) (manifest : Manifest) (directory : List File) (retired : Nat) :
    judge valid (trusted.filter (·.id != retired)) manifest directory ≠ .accepted retired := by
  intro h
  obtain ⟨_, key, _, _, hk, _⟩ := (accepted_iff ..).mp h
  obtain ⟨entry, hmem, hid, _⟩ := trustedKey_mem hk
  simp [hid] at hmem

end Nasca.BundleTrust
