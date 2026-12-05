#!/usr/bin/env bash
# Shows that the corpus check (check.py) can fail, on a folder of outputs that it passes:
#
#   1. the run fails when a tool is missing (each of them in turn), before anything is checked;
#   2. a file of the app's own that the verifier cannot check (exit 2) fails the run;
#   3. a hiding place that the verifier cannot check (exit 2) is counted and listed with its reason,
#      and does not fail the run;
#   4. a hiding place that the verifier calls clean while its secret must still be there fails the
#      run.
#
# usage: scripts/redaction-corpus/proofs.sh DIR
#
# DIR is a folder of redact_batch outputs (mode passthrough) that check.py passes; it is not
# changed (the cases are spoiled in a copy). Needs what check.py needs.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
dir=${1:?usage: proofs.sh DIR}
python=$(command -v python3)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fail() {
  echo "PROOF FAILED: $*" >&2
  exit 1
}

# 1. A missing tool. Every tool but one is put on a PATH of its own.
verifier=${REDACTION_VERIFY:-$(command -v redaction-verify || true)}
[ -n "$verifier" ] || fail "no redaction-verify to start from"
for hidden in qpdf pdftotext pdftoppm pdfimages pdfinfo pdffonts pdf2txt.py redaction-verify; do
  bin="$work/bin-$hidden"
  mkdir -p "$bin"
  for t in qpdf pdftotext pdftoppm pdfimages pdfinfo pdffonts pdf2txt.py; do
    [ "$t" = "$hidden" ] || ln -s "$(command -v "$t")" "$bin/$t"
  done
  v=$verifier
  [ "$hidden" = redaction-verify ] && v="$work/none/redaction-verify"
  set +e
  out=$(PATH="$bin" REDACTION_VERIFY="$v" "$python" "$here/check.py" "$dir" 2>&1)
  rc=$?
  set -e
  [ "$rc" -eq 2 ] || fail "check.py without $hidden ended with $rc, not 2: $out"
  grep -q "missing tools: .*$hidden" <<<"$out" || fail "check.py without $hidden did not name it: $out"
  echo "ok: without $hidden the run fails ($(tail -n 1 <<<"$out"))"
done

# 2 to 4 on a copy, against the counts of the folder as it is.
base=$("$python" "$here/check.py" "$dir" 2>&1) || fail "check.py does not pass the folder as it is: $base"
counted=$(sed -n 's/.* failed, \([0-9]*\) could not be checked.*/\1/p' <<<"$base" | head -n 1)
[ -n "$counted" ] || fail "no count in: $base"
# A byte after %%EOF puts a file outside the canonical profile of the verifier
# (exit 2 when nothing is found), and qpdf does not mind it.
copy="$work/outputs"
cp -R "$dir" "$copy"
rm -rf "$copy/check" "$copy/check.tsv"
printf '%% not part of the file\n' >>"$copy/own-simple.pdf"
cp "$copy/own-simple.pdf" "$copy/text-run.plain.pdf"
cp "$copy/own-simple.json" "$copy/text-run.plain.json"
cp "$dir/own-simple.pdf" "$copy/text-run.compressed.pdf"
cp "$dir/own-simple.json" "$copy/text-run.compressed.json"
set +e
out=$("$python" "$here/check.py" "$copy" 2>&1)
rc=$?
set -e
echo "$out" | grep -E "FAIL|exit 2" || true
[ "$rc" -eq 1 ] || fail "check.py passed spoiled outputs (exit $rc)"
grep -q "FAIL own-simple: the verifier could not check it" <<<"$out" ||
  fail "exit 2 on a file of the app's own did not fail the run"
echo "ok: exit 2 on a file of the app's own fails the run"
grep -q "exit 2 text-run.plain: could not check: " <<<"$out" ||
  fail "exit 2 on a hiding place was not listed with its reason"
! grep -q "FAIL text-run.plain" <<<"$out" || fail "exit 2 on a hiding place failed the run"
grep -q " $((counted + 1)) could not be checked (counted)" <<<"$out" ||
  fail "exit 2 on a hiding place was not counted"
echo "ok: exit 2 on a hiding place is counted and listed with its reason"
grep -q "FAIL text-run.compressed: the verifier calls a file clean that still holds its secret" <<<"$out" ||
  fail "a clean verdict on a hiding place did not fail the run"
echo "ok: a clean verdict on a file that must still hold its secret fails the run"
