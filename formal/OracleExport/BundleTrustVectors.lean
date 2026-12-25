/-
# Oracle vectors for `BundleTrust.lean`

Every pairing of the listed files and the directories below, and every
combination of signature, trusted keys and directory. In the vectors a
signature is valid when its value is the key's number plus the body's `rest`
plus every listed `name * digest`, which the Rust replay restates. So a mirror
that verifies anything but the whole body differs.
-/
import NascaProofs.BundleTrust
import OracleExport.Gen

namespace Nasca.Oracle.BundleTrustVectors

open Lean Nasca.BundleTrust Nasca.Oracle

def fileJson (file : File) : Json :=
  Json.mkObj [("name", toJson file.name), ("digest", toJson file.digest)]

def filesJson (files : List File) : Json := arr (files.map fileJson)

def signatureJson : Option Signature → Json
  | none => Json.null
  | some signature =>
    Json.mkObj [("keyId", toJson signature.keyId), ("value", toJson signature.value)]

def trustedJson (trusted : List TrustedKey) : Json :=
  arr (trusted.map fun entry => Json.mkObj [("id", toJson entry.id), ("key", toJson entry.key)])

def verdictJson : Verdict → Json
  | .unsigned => toJson "unsigned"
  | .unknownKey keyId => arr [toJson "unknownKey", toJson keyId]
  | .badSignature keyId => arr [toJson "badSignature", toJson keyId]
  | .contents keyId wrong more =>
    arr [toJson "contents", toJson keyId, toJson wrong, toJson more]
  | .accepted keyId => arr [toJson "accepted", toJson keyId]

/-- File 1 to 3, each absent or with one of two digests. Names are unique and
in order, as in the maps Rust uses. -/
def directories : List (List File) :=
  let choices (name : Nat) : List (List File) := [[], [⟨name, 10⟩], [⟨name, 11⟩]]
  (choices 1).flatMap fun a => (choices 2).flatMap fun b => (choices 3).map fun c => a ++ b ++ c

def valid (key : Nat) (body : Body) (value : Nat) : Bool := 
  value == key + body.rest + (body.files.map fun file => file.name * file.digest).sum

/-- Key 1 has number 100, key 2 has number 200. In the last list, two keys
share an id. -/
def trustedLists : List (List TrustedKey) :=
  [[], [⟨1, 100⟩], [⟨2, 200⟩], [⟨1, 100⟩, ⟨2, 200⟩],
    [⟨1, 100⟩, ⟨1, 200⟩]]

/-- Signatures over the bodies below (whose files add 0 or 32) by each key, by
neither, and by one key under the other's id. -/
def signatures : List (Option Signature) :=
  [none, some ⟨1, 105⟩, some ⟨1, 137⟩, some ⟨2, 237⟩, some ⟨1, 237⟩, some ⟨1, 0⟩, some ⟨3, 137⟩]

def bodies : List Body := [⟨[], 5⟩, ⟨[⟨1, 10⟩, ⟨2, 11⟩], 5⟩, ⟨[⟨1, 10⟩, ⟨2, 11⟩], 6⟩]

def pairs (f : List File → List File → List Nat) : List Json :=
  directories.flatMap fun listed => directories.map fun directory =>
    case (Json.mkObj [("listed", filesJson listed), ("directory", filesJson directory)])
      (toJson (f listed directory))

def vectors : Vectors := {
  model := "BundleTrust"
  leanFile := "formal/NascaProofs/BundleTrust.lean"
  notes := ["Names, digests, key ids, keys and signatures are opaque natural numbers. A null signature is an unsigned manifest. A signature is valid when its value equals key + rest + the sum of name * digest over files. Verdicts with fields are arrays, [\"contents\", keyId, mismatched, extra] among them."]
  fns := [
    { lean := "mismatched", rust := "mismatched", cases := pairs mismatched },
    { lean := "extra", rust := "extra", cases := pairs extra },
    { lean := "judge", rust := "judge",
      cases := bodies.flatMap fun body => signatures.flatMap fun signature =>
        trustedLists.flatMap fun trusted => directories.map fun directory =>
          case (Json.mkObj [("files", filesJson body.files), ("rest", toJson body.rest),
            ("signature", signatureJson signature), ("trusted", trustedJson trusted),
            ("directory", filesJson directory)])
            (verdictJson (judge valid trusted ⟨body, signature⟩ directory)) },
    { lean := "exitCode", rust := "exit_code",
      cases := [.unsigned, .unknownKey 1, .badSignature 1, .contents 1 [1] [], .contents 1 [] [2],
          .accepted 1].map fun verdict =>
        case (verdictJson verdict) (toJson (exitCode verdict)) }
  ]
}

end Nasca.Oracle.BundleTrustVectors
