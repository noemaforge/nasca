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

/-- The trusted key with an id. -/
def trustedKey (trusted : List TrustedKey) (keyId : Nat) : Option Nat :=
  (trusted.find? (·.id == keyId)).map (·.key)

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
  have hnone : trustedKey trusted signature.keyId = none := by simpa [trustedKey] using h
  simp [judge, hnone]

/-- The guarantee. Suppose a trusted key validates only what its owner signed.
Then every file of an accepted directory is one that a key owner signed, and no
signed file is missing. -/
theorem accepted_directory_was_signed {valid : Nat → Body → Nat → Bool}
    {signedBy : Nat → Body → Prop} {trusted : List TrustedKey}
    (hsound : ∀ entry ∈ trusted, ∀ body value,
      valid entry.key body value = true → signedBy entry.key body)
    {manifest : Manifest} {directory : List File} {keyId : Nat}
    (h : judge valid trusted manifest directory = .accepted keyId) :
    ∃ entry ∈ trusted, entry.id = keyId ∧ signedBy entry.key manifest.body ∧
      ∀ name, digestOf directory name = digestOf manifest.body.files name := by
  obtain ⟨signature, key, _, _, htrusted, hvalid, hfiles⟩ := (accepted_iff ..).mp h
  simp only [trustedKey, Option.map_eq_some_iff] at htrusted
  obtain ⟨entry, hfind, rfl⟩ := htrusted
  have hid : entry.id = keyId := by simpa using List.find?_some hfind
  have hmem := List.mem_of_find?_eq_some hfind
  exact ⟨entry, hmem, hid, hsound entry hmem _ _ hvalid, hfiles⟩

/-- Tampering: change, add or remove any file of an accepted bundle, and it is
refused. The verdict names the key id and at least one file. -/
theorem tampered_directory_is_refused {valid : Nat → Body → Nat → Bool}
    {trusted : List TrustedKey} {manifest : Manifest} {directory tampered : List File}
    {keyId : Nat} (h : judge valid trusted manifest directory = .accepted keyId) {name : Nat}
    (hchanged : digestOf tampered name ≠ digestOf directory name) :
    ∃ wrong more, judge valid trusted manifest tampered = .contents keyId wrong more ∧
      (wrong ≠ [] ∨ more ≠ []) := by
  obtain ⟨signature, key, hs, rfl, hk, hvalid, hfiles⟩ := (accepted_iff ..).mp h
  have hdiff : ¬(mismatched manifest.body.files tampered = [] ∧
      extra manifest.body.files tampered = []) := by
    rw [contents_agree_iff]
    exact fun hall => hchanged ((hall name).trans (hfiles name).symm)
  refine ⟨mismatched manifest.body.files tampered, extra manifest.body.files tampered, ?_, ?_⟩
  · have hcond : ((mismatched manifest.body.files tampered).isEmpty &&
        (extra manifest.body.files tampered).isEmpty) = false := by
      rw [Bool.eq_false_iff]
      simpa [List.isEmpty_iff] using hdiff
    simp [judge, hs, hk, hvalid, hcond]
  · by_cases hwrong : mismatched manifest.body.files tampered = []
    · exact .inr fun hmore => hdiff ⟨hwrong, hmore⟩
    · exact .inl hwrong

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

/-- Retiring a key: once no entry has its id, nothing signed with it is
accepted. -/
theorem retired_key_accepts_nothing (valid : Nat → Body → Nat → Bool)
    (trusted : List TrustedKey) (manifest : Manifest) (directory : List File) (retired : Nat) :
    judge valid (trusted.filter (·.id != retired)) manifest directory ≠ .accepted retired := by
  intro h
  obtain ⟨_, key, _, _, hk, _⟩ := (accepted_iff ..).mp h
  simp only [trustedKey, Option.map_eq_some_iff] at hk
  obtain ⟨entry, hfind, _⟩ := hk
  have hid : entry.id = retired := by simpa using List.find?_some hfind
  have hmem := List.mem_filter.mp (List.mem_of_find?_eq_some hfind)
  simp [hid] at hmem

end Nasca.BundleTrust
