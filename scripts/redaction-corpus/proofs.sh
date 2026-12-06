#!/usr/bin/env bash
# Shows that the corpus check (check.py) can fail, on a folder of outputs that it passes:
#
#   1. the run fails when a tool is missing (each of them in turn), before anything is checked;
#   2. a file of the app's own that the verifier cannot check (exit 2) fails the run;
#   3. a hiding place that the verifier cannot check (exit 2) is counted and listed with its reason,
#      and does not fail the run;
#   4. a hiding place that the verifier calls clean while its secret must still be there fails the
#      run;
#   5. a tool of another version than the pinned one fails the run, before anything is checked;
#   6. a leak that is not the one the manifest names for the case fails the run;
#   7. a text or an image that was not marked and must stay, and is gone, fails the run;
#   8. a failure of the chain that the manifest does not allow fails the run;
#   9. an input that qpdf does not pass fails the run;
#  10. a case that must keep something, without its keep file, fails the run;
#  11. a problem of the verifier that the manifest does not name for an `outside` case fails the run;
#  12. a sandbox other than the one of the system fails the run;
#  13. a manifest with an empty rule, or with no-needles and no rule, is refused.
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

# 13. Findings that would let any leak pass.
for bad in "rule:" "no-needles"; do
  sed "s/^\(text-run\.plain\t[^\t]*\t[^\t]*\t[^\t]*\t[^\t]*\t[^\t]*\t\).*/\1$bad/" "$here/manifest.tsv" >"$work/manifest.tsv"
  grep -q "^text-run.plain.*$bad\$" "$work/manifest.tsv" || fail "the manifest could not be spoiled"
  set +e
  out=$("$python" "$here/check.py" --manifest "$work/manifest.tsv" "$dir" 2>&1)
  rc=$?
  set -e
  [ "$rc" -eq 2 ] || fail "check.py took the finding $bad (exit $rc): $out"
  echo "ok: the finding $bad is refused ($(tail -n 1 <<<"$out"))"
done

# 5. A tool of another version.
set +e
out=$(REDACTION_TOOL_VERSIONS="qpdf=0" "$python" "$here/check.py" "$dir" 2>&1)
rc=$?
set -e
[ "$rc" -eq 2 ] || fail "check.py with a wrong pinned version ended with $rc, not 2: $out"
grep -q "qpdf is .*, the pinned version is 0" <<<"$out" || fail "the wrong version was not named: $out"
echo "ok: a tool of another version fails the run ($(tail -n 1 <<<"$out"))"

# 2 to 4 and 6 to 9 on a copy, against the counts of the folder as it is.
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
# 6: a file that leaks its text in the page content, in the place of the case of a link address.
cp "$dir/text-run.plain.pdf" "$copy/annot-link-uri.plain.pdf"
# 7: a file without the texts that must stay, in the place of the shared form.
cp "$dir/own-simple.pdf" "$copy/form-reused.plain.pdf"
#    and a file without the image that must stay, in the place of the shared image.
cp "$dir/text-run.plain.pdf" "$copy/image-reused.plain.pdf"
# 8: the chain failed on a case that must not fail.
sed -i 's/^\(image-jpeg\.plain\t[^\t]*\t[^\t]*\t\)saved\t.*/\1failed\topen: spoiled on purpose/' "$copy/results.tsv"
grep -q "^image-jpeg.plain.*failed" "$copy/results.tsv" || fail "the results could not be spoiled"
# 9: a cut input.
head -c 300 "$dir/inputs/text-white.plain.pdf" >"$copy/inputs/text-white.plain.pdf"
# 10: the keep file of a case that must keep something is gone.
rm "$copy/form-reused.compressed.keep.tsv"
# 11: another problem in a file that may only be outside the profile for its known reasons.
printf '%% not part of the file\n' >>"$copy/own-features.pdf"
# 12: the engine reported less of a sandbox.
sed -i 's/^sandbox\t.*/sandbox\tseccomp/' "$copy/run.txt"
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
# text-run.plain is counted now; own-features, counted in the folder as it is, fails here (11).
expected=$((counted + 1))
grep -q "exit 2 own-features" <<<"$base" && expected=$((expected - 1))
grep -q " $expected could not be checked (counted)" <<<"$out" ||
  fail "exit 2 on a hiding place was not counted"
echo "ok: exit 2 on a hiding place is counted and listed with its reason"
grep -q "FAIL text-run.compressed: the verifier calls a file clean that still holds its secret" <<<"$out" ||
  fail "a clean verdict on a hiding place did not fail the run"
echo "ok: a clean verdict on a file that must still hold its secret fails the run"
grep -q "FAIL annot-link-uri.plain: the verifier found a leak, but not the one of this case" <<<"$out" ||
  fail "a leak that is not the one of the case did not fail the run"
echo "ok: a leak that is not the one the manifest names fails the run"
grep -q "FAIL form-reused.plain: what was not marked and must stay is gone: page 1, page 2" <<<"$out" ||
  fail "a text that must stay was gone and the run did not fail"
grep -q "FAIL image-reused.plain: what was not marked and must stay is gone: an image" <<<"$out" ||
  fail "an image that must stay was gone and the run did not fail"
echo "ok: a text or an image that must stay and is gone fails the run"
grep -q "FAIL image-jpeg.plain: the chain failed: open: spoiled on purpose" <<<"$out" ||
  fail "a failure of the chain did not fail the run"
echo "ok: a failure of the chain that the manifest does not allow fails the run"
grep -q "FAIL text-white.plain: qpdf --check does not pass the input" <<<"$out" ||
  fail "a damaged input did not fail the run"
echo "ok: an input that qpdf does not pass fails the run"
grep -q "FAIL form-reused.compressed: the manifest says something must stay, but the keep file is missing" <<<"$out" ||
  fail "a missing keep file did not fail the run"
echo "ok: a missing keep file fails the run"
grep -q "FAIL own-features: a problem the manifest does not name" <<<"$out" ||
  fail "an unexpected problem of an outside case did not fail the run"
echo "ok: a problem the manifest does not name fails an outside case"
grep -q "FAIL (run): the engine reported the sandbox 'seccomp'" <<<"$out" ||
  fail "a weaker sandbox did not fail the run"
echo "ok: a sandbox other than the one of the system fails the run"
