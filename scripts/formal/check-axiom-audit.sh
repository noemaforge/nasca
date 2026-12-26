#!/usr/bin/env bash
# Elaborate formal/NascaProofs/Audit.lean and fail unless:
#   - no Lean source under formal/NascaProofs/ (including nested dirs and
#     formal/NascaProofs.lean) or formal/OracleExport/ uses `sorry`, `admit`
#     or `native_decide` outside comments and string literals;
#   - every public theorem/lemma under formal/NascaProofs/ (including ones
#     with attributes or modifiers such as `@[simp] theorem` or
#     `protected lemma`, but not `private`) has a `#print axioms` line in
#     Audit.lean (one line per theorem, no duplicates);
#   - every answer is one line and names only Lean's standard axioms
#     (propext, Quot.sound, Classical.choice), or no axioms at all.
# Needs lake on PATH (not for --self-test).
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
audit=NascaProofs/Audit.lean

# Blank Lean line comments (`-- ...`), nested block comments (`/- ... -/`)
# and string literals (including raw strings `r#"..."#`) with spaces,
# preserving line numbers. Used both for the forbidden-escape scan (so prose
# or string text cannot trip it) and for declaration extraction (so a
# commented-out theorem or one mentioned in a string is ignored).
strip_lean_comments() {
  awk '
    BEGIN { block = 0; str = 0; raw = 0; raw_close = "" }
    {
      line = $0
      out = ""
      i = 1
      n = length(line)
      while (i <= n) {
        if (block > 0) {
          if (substr(line, i, 2) == "/-") { block++; i += 2 }
          else if (substr(line, i, 2) == "-/") { block--; i += 2 }
          else { i++ }
          continue
        }
        if (str > 0) {
          c = substr(line, i, 1)
          if (c == "\\") { out = out "  "; i += 2 }
          else if (c == "\"") { out = out " "; str = 0; i++ }
          else { out = out " "; i++ }
          continue
        }
        if (raw > 0) {
          clen = length(raw_close)
          if (substr(line, i, clen) == raw_close) {
            for (k = 0; k < clen; k++) out = out " "
            raw = 0
            i += clen
          } else {
            out = out " "
            i++
          }
          continue
        }
        if (substr(line, i, 2) == "--") break
        if (substr(line, i, 2) == "/-") { block++; i += 2; continue }
        c = substr(line, i, 1)
        if (c == "\"") { str = 1; out = out " "; i++; continue }
        if (c == "r" && (i == 1 || substr(line, i - 1, 1) !~ /[A-Za-z0-9_]/)) {
          rest = substr(line, i)
          if (match(rest, /^r#*"/)) {
            prefix = substr(rest, 1, RLENGTH)
            if (RLENGTH > 2) hashes = substr(prefix, 2, RLENGTH - 2)
            else hashes = ""
            raw_close = "\"" hashes
            raw = 1
            for (k = 0; k < RLENGTH; k++) out = out " "
            i += RLENGTH
            continue
          }
        }
        out = out c
        i++
      }
      print out
    }
  '
}

# Print the fully qualified name of every public theorem/lemma in stripped
# Lean source. Handles nested namespaces/sections/mutual blocks, leading attributes
# (`@[simp]`, possibly multiline) and modifiers (`protected`, `private`,
# `noncomputable`, ...); `private` declarations are skipped.
extract_theorems() {
  awk '
    function trim(s) {
      sub(/^[ \t\r]+/, "", s)
      sub(/[ \t\r]+$/, "", s)
      return s
    }
    function parse_decl(s, ns,    priv, word, rest, name, i, ch, depth, n) {
      priv = 0
      while (1) {
        s = trim(s)
        if (s == "") return "INCOMPLETE"
        if (substr(s, 1, 2) == "@[") {
          depth = 0
          n = length(s)
          for (i = 3; i <= n; i++) {
            ch = substr(s, i, 1)
            if (ch == "[") depth++
            else if (ch == "]") {
              if (depth == 0) break
              depth--
            }
          }
          if (i > n) return "INCOMPLETE"
          s = substr(s, i + 1)
          continue
        }
        if (match(s, /^(private|protected|noncomputable|partial|unsafe|scoped|local|meta)[ \t\r]/)) {
          word = substr(s, 1, RLENGTH)
          sub(/[ \t\r]+$/, "", word)
          if (word == "private") priv = 1
          s = substr(s, RLENGTH + 1)
          continue
        }
        break
      }
      s = trim(s)
      if (s == "") return "INCOMPLETE"
      if (match(s, /^(theorem|lemma)[ \t\r]+/)) {
        rest = substr(s, RLENGTH + 1)
        if (match(rest, /^[^ \t\r(\[{:]+/)) {
          name = substr(rest, 1, RLENGTH)
          if (priv) return ""
          if (substr(name, 1, 7) == "_root_.") name = substr(name, 8)
          else if (ns != "") name = ns "." name
          return name
        }
        return ""
      }
      return ""
    }
    BEGIN { ns = ""; sp = 0; pending = "" }
    {
      s = trim($0)
      if (s == "") next
      if (pending != "") pending = pending " " s
      else pending = s
      if (pending ~ /^namespace[ \t\r]+/) {
        if (match(pending, /^namespace[ \t\r]+/)) {
          rest = substr(pending, RLENGTH + 1)
          if (match(rest, /^[A-Za-z0-9_.]+/)) {
            nsname = substr(rest, 1, RLENGTH)
            full = (ns != "" ? ns "." nsname : nsname)
            sp++
            stype[sp] = "ns"
            sprev[sp] = ns
            ns = full
          }
        }
        pending = ""
        next
      }
      if (pending ~ /^(section|mutual)([ \t\r]|$)/) {
        sp++
        stype[sp] = "sec"
        sprev[sp] = ns
        pending = ""
        next
      }
      if (pending ~ /^end([ \t\r]|$)/) {
        if (sp > 0) {
          if (stype[sp] == "ns") ns = sprev[sp]
          sp--
        }
        pending = ""
        next
      }
      res = parse_decl(pending, ns)
      if (res == "INCOMPLETE") next
      if (res != "") print res
      pending = ""
    }
    END {
      if (pending != "") {
        res = parse_decl(pending, ns)
        if (res != "" && res != "INCOMPLETE") print res
      }
    }
  '
}

model_files() {
  find NascaProofs -type f -name '*.lean' -print 2>/dev/null
  if [ -f NascaProofs.lean ]; then printf '%s\n' NascaProofs.lean; fi
}

all_lean_files() {
  model_files
  find OracleExport -type f -name '*.lean' -print 2>/dev/null
}

self_test() {
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  cat > "$tmp/Model.lean" <<'EOF'
/-! header: theorem hidden_in_comment sorry native_decide -/
-- theorem hidden_line : True := by sorry
namespace Outer.Inner

@[simp] theorem attr_theorem : True := trivial
@[simp]
protected lemma multiline_lemma : True := trivial
private theorem private_theorem : True := trivial
lemma plain_lemma : True := trivial

section
theorem section_theorem : True := trivial
end

mutual
theorem mutual_theorem : True := trivial
end

namespace Nested
theorem nested_theorem : True := trivial
end Nested

def text : String := "theorem in_string sorry native_decide"

end Outer.Inner

theorem root_theorem : True := trivial
EOF
  got="$(strip_lean_comments < "$tmp/Model.lean" | extract_theorems | paste -sd, -)"
  want="Outer.Inner.attr_theorem,Outer.Inner.multiline_lemma,Outer.Inner.plain_lemma,Outer.Inner.section_theorem,Outer.Inner.mutual_theorem,Outer.Inner.Nested.nested_theorem,root_theorem"
  if [ "$got" != "$want" ]; then
    echo "self-test failed: theorem extraction" >&2
    echo " got:  $got" >&2
    echo " want: $want" >&2
    exit 1
  fi
  if strip_lean_comments < "$tmp/Model.lean" \
      | grep -qE '(^|[^A-Za-z0-9_])(sorry|admit|native_decide)([^A-Za-z0-9_]|$)'; then
    echo "self-test failed: forbidden scan matched a comment or string" >&2
    exit 1
  fi
  printf 'theorem bad : True := by sorry\n' > "$tmp/Bad.lean"
  if ! strip_lean_comments < "$tmp/Bad.lean" \
      | grep -qE '(^|[^A-Za-z0-9_])(sorry|admit|native_decide)([^A-Za-z0-9_]|$)'; then
    echo "self-test failed: forbidden scan missed sorry in code" >&2
    exit 1
  fi
  # End-to-end: a missing audit line for an attributed theorem must fail
  # before lake is needed.
  script_path="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
  mkdir -p "$tmp/repo/scripts/formal" "$tmp/repo/formal/NascaProofs"
  cp "$script_path" "$tmp/repo/scripts/formal/check-axiom-audit.sh"
  chmod +x "$tmp/repo/scripts/formal/check-axiom-audit.sh"
  cp "$tmp/Model.lean" "$tmp/repo/formal/NascaProofs/Model.lean"
  printf '#print axioms root_theorem\n' > "$tmp/repo/formal/NascaProofs/Audit.lean"
  set +e
  out="$("$tmp/repo/scripts/formal/check-axiom-audit.sh" 2>&1)"
  rc=$?
  set -e
  if [ "$rc" -eq 0 ] || ! printf '%s\n' "$out" | grep -q 'Outer.Inner.attr_theorem'; then
    echo "self-test failed: missing audit line for attributed theorem not caught" >&2
    echo "$out" >&2
    exit 1
  fi
  echo "self-test passed"
}

case "${1:-}" in
  "") ;;
  --self-test)
    self_test
    exit 0
    ;;
  *)
    echo "usage: $0 [--self-test]" >&2
    exit 2
    ;;
esac

cd "$root/formal"

log="$(mktemp)"
build_log="$(mktemp)"
trap 'rm -f "$log" "$build_log"' EXIT

forbidden=0
while IFS= read -r file; do
  [ -f "$file" ] || continue
  if hits="$(strip_lean_comments < "$file" \
      | grep -nE '(^|[^A-Za-z0-9_])(sorry|admit|native_decide)([^A-Za-z0-9_]|$)')"; then
    echo "error: forbidden proof escape in formal/$file:" >&2
    echo "$hits" >&2
    forbidden=1
  fi
done < <(all_lean_files | sort -u)
if [ "$forbidden" -ne 0 ]; then
  echo "error: Lean sources must not contain sorry, admit or native_decide" >&2
  exit 1
fi

missing=0
while IFS= read -r file; do
  [ "$file" = "$audit" ] && continue
  [ -f "$file" ] || continue
  while IFS= read -r full; do
    [ -n "$full" ] || continue
    if ! grep -qx "#print axioms $full" "$audit"; then
      echo "error: $full (formal/$file) has no '#print axioms' line in $audit" >&2
      missing=1
    fi
  done < <(strip_lean_comments < "$file" | extract_theorems)
done < <(model_files | sort -u)
[ "$missing" -eq 0 ] || exit 1

duplicates="$(grep '^#print axioms ' "$audit" | sort | uniq -d || true)"
if [ -n "$duplicates" ]; then
  echo "error: duplicate '#print axioms' lines in $audit:" >&2
  echo "$duplicates" >&2
  exit 1
fi

# Build the proof library first so Audit.lean cannot read stale .olean files;
# --wfail turns any Lean warning (including `declaration uses sorry`) into an
# error.
if ! lake build --wfail NascaProofs.Audit > "$build_log" 2>&1; then
  echo "error: lake build --wfail NascaProofs.Audit failed:" >&2
  cat "$build_log" >&2
  exit 1
fi

lake env lean "$audit" > "$log" 2>&1
expected="$(grep -c '^#print axioms ' "$audit")"
answer_re="^'[^']+' (depends on axioms: \[[^]]*\]|does not depend on any axioms)$"
answered="$(grep -cE "$answer_re" "$log" || true)"
occurrences="$(grep -oE "depends on axioms: \[|does not depend on any axioms" "$log" | wc -l | tr -d ' ')"
nonempty="$(grep -cv '^[[:space:]]*$' "$log" || true)"
if [ "$expected" -eq 0 ] || [ "$answered" -ne "$expected" ] \
    || [ "$occurrences" -ne "$answered" ] || [ "$nonempty" -ne "$answered" ]; then
  echo "error: the axiom audit produced $answered complete answers on $nonempty lines" >&2
  echo "       for $expected '#print axioms' lines (expected one answer per line)" >&2
  cat "$log" >&2
  exit 1
fi

bad="$(grep -oE "depends on axioms: \[[^]]*\]" "$log" \
  | sed -E 's/^depends on axioms: \[//; s/\]$//' | tr ',' '\n' | sed 's/^ *//; s/ *$//' \
  | grep -vxE 'propext|Quot\.sound|Classical\.choice' | sort -u || true)"
if [ -n "$bad" ]; then
  echo "error: non-standard axioms in the audit: $bad" >&2
  exit 1
fi
echo "audited $expected theorems; standard axioms only"
