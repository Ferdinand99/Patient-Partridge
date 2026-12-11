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
#  13. a manifest with an empty rule, or with no-needles and no rule, is refused, each with its
#      own message;
#  14. a run.txt that does not name the platform, or the sandbox, fails the run;
#  15. a keep file that the manifest does not name, and a keep file with an empty text, fail the run;
#  16. a self-check of the engine that calls clean a file in which the verifier finds a leak (the
#      differential rule), and a saved file without a self-check, fail the run;
#  17. an exit 2 of the verifier without a PROBLEM line, and an `outside` case whose named problems
#      do not all appear (with exit 2 or exit 0), fail the run;
#  18. a run without the passthrough folder of a system fails with --require-mode passthrough, and
#      CI runs the chain in passthrough and asks for it; the same for the scrub run;
#  19. in a folder of the scrub run: a file that still holds what the scrub removes, and a scrub
#      the chain refused where the manifest wants it saved, fail the run;
#  20. a run without the flatten folder fails with --require-mode flatten, and CI runs the chain in
#      the mode flatten and asks for it; in a folder of the flatten run, a file whose page was not
#      made flat (the passthrough file, which still holds its text) and a flatten the chain refused
#      where the manifest wants it saved fail the run;
#  21. a run of the mode redact without marks of whole objects fails with --require-kind objects,
#      and CI runs the mode redact with each kind of mark and asks for both.
#
# usage: scripts/redaction-corpus/proofs.sh DIR [SCRUB_DIR [FLATTEN_DIR]]
#
# DIR is a folder of redact_batch outputs (mode passthrough) that check.py passes, SCRUB_DIR and
# FLATTEN_DIR ones of the modes scrub and flatten of the same system; none is changed (the cases
# are spoiled in copies). Needs what check.py needs.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
dir=${1:?usage: proofs.sh DIR [SCRUB_DIR [FLATTEN_DIR]]}
scrub_dir=${2:-}
flatten_dir=${3:-}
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

# 13. Findings that would let any leak pass, each refused with its own message (any other exit 2,
# such as a wrong argument, would not do).
for spoil in "text-run.plain|rule:|'rule:' names no text" \
  "text-run.plain|no-needles|a case that must leak names what the verifier must find" \
  "own-simple|no-needles|no-needles needs a rule that the verifier must report"; do
  IFS='|' read -r case bad message <<<"$spoil"
  pattern="${case//./\\.}"
  sed "s/^\($pattern\t[^\t]*\t[^\t]*\t[^\t]*\t[^\t]*\t[^\t]*\t[^\t]*\t[^\t]*\t\).*/\1$bad/" "$here/manifest.tsv" >"$work/manifest.tsv"
  grep -q "^$case	.*$bad\$" "$work/manifest.tsv" || fail "the manifest could not be spoiled for $case"
  set +e
  out=$("$python" "$here/check.py" --manifest "$work/manifest.tsv" "$dir" 2>&1)
  rc=$?
  set -e
  [ "$rc" -eq 2 ] || fail "check.py took the finding $bad of $case (exit $rc): $out"
  grep -qF "$message" <<<"$out" || fail "the finding $bad of $case was refused for another reason: $out"
  echo "ok: the finding $bad of $case is refused ($(tail -n 1 <<<"$out"))"
done

# 18. The passthrough run must be there for each system, and CI runs and asks for it.
modes="$work/modes"
mkdir -p "$modes"
sed 's/^mode\t.*/mode\tredact/' "$dir/run.txt" >"$modes/run.txt"
: >"$modes/results.tsv"
set +e
out=$("$python" "$here/check.py" --require-mode passthrough "$modes" 2>&1)
rc=$?
set -e
[ "$rc" -eq 1 ] || fail "a run without passthrough passed --require-mode passthrough (exit $rc): $out"
grep -q "no folder of the mode passthrough for " <<<"$out" || fail "the missing mode was not named: $out"
ci="$here/../../.github/workflows/ci.yml"
grep -q -- "for run in passthrough scrub" "$ci" || fail "CI does not run the chain in passthrough"
grep -q -- "--require-mode passthrough" "$ci" || fail "CI does not ask the check for the passthrough run"
echo "ok: the passthrough run must be there, and CI runs it and asks for it"
set +e
out=$("$python" "$here/check.py" --require-mode scrub "$modes" 2>&1)
rc=$?
set -e
[ "$rc" -eq 1 ] || fail "a run without scrub passed --require-mode scrub (exit $rc): $out"
grep -q "no folder of the mode scrub for " <<<"$out" || fail "the missing mode was not named: $out"
grep -q -- "for run in passthrough scrub" "$ci" || fail "CI does not run the chain in the mode scrub"
grep -q -- "--require-mode scrub" "$ci" || fail "CI does not ask the check for the scrub run"
echo "ok: the scrub run must be there, and CI runs it and asks for it"

# 21. The mode redact must be there with each kind of mark (the folder above is of the mode redact
# and names no kind, so its marks are partial), and CI runs and asks for both.
set +e
out=$("$python" "$here/check.py" --require-kind objects "$modes" 2>&1)
rc=$?
set -e
[ "$rc" -eq 1 ] || fail "a redact run without marks of whole objects passed --require-kind objects (exit $rc): $out"
grep -q "no folder of the mode redact with marks of kind objects for " <<<"$out" || fail "the missing kind was not named: $out"
grep -q -- "for run in passthrough scrub flatten redact redact-objects" "$ci" || fail "CI does not run the mode redact with marks of whole objects"
grep -q -- "--require-kind partial --require-kind objects" "$ci" || fail "CI does not ask the check for both kinds of marks"
echo "ok: the mode redact must be there with each kind of mark, and CI runs and asks for both"

# 19. The scrub run: a file that still holds what the scrub removes (the passthrough file of the
# document information), and a refusal where a saved file is wanted, fail the run.
if [ -n "$scrub_dir" ]; then
  "$python" "$here/check.py" "$scrub_dir" >/dev/null 2>&1 || fail "check.py does not pass the scrub folder as it is"
  scopy="$work/scrub"
  cp -R "$scrub_dir" "$scopy"
  rm -rf "$scopy/check" "$scopy/check.tsv"
  cp "$dir/doc-info.plain.pdf" "$scopy/doc-info.plain.pdf"
  sed -i 's/^\(doc-xmp\.plain\t[^\t]*\t[^\t]*\t\)saved\t.*/\1refused\tscrub_unchecked: spoiled on purpose\t/' "$scopy/results.tsv"
  grep -q "^doc-xmp.plain.*refused" "$scopy/results.tsv" || fail "the scrub results could not be spoiled"
  set +e
  out=$("$python" "$here/check.py" "$scopy" 2>&1)
  rc=$?
  set -e
  [ "$rc" -eq 1 ] || fail "check.py passed spoiled scrub outputs (exit $rc)"
  grep -q "FAIL doc-info.plain: the verifier found a leak" <<<"$out" ||
    grep -q "FAIL doc-info.plain: the self-check of the engine calls clean" <<<"$out" ||
    fail "a scrubbed file that still holds its document information passed: $out"
  grep -q "FAIL doc-xmp.plain: the chain refused it" <<<"$out" ||
    fail "a refused scrub where a saved file is wanted passed: $out"
  echo "ok: a scrub output that still holds what the scrub removes, or a refused scrub, fails the run"
fi

# 20. The flatten run must be there, and CI runs and asks for it; a page that was not made flat,
# and a refusal where a saved file is wanted, fail the run.
set +e
out=$("$python" "$here/check.py" --require-mode flatten "$modes" 2>&1)
rc=$?
set -e
[ "$rc" -eq 1 ] || fail "a run without flatten passed --require-mode flatten (exit $rc): $out"
grep -q "no folder of the mode flatten for " <<<"$out" || fail "the missing mode was not named: $out"
grep -q -- "for run in passthrough scrub flatten" "$ci" || fail "CI does not run the chain in the mode flatten"
grep -q -- "--require-mode flatten" "$ci" || fail "CI does not ask the check for the flatten run"
echo "ok: the flatten run must be there, and CI runs it and asks for it"
if [ -n "$flatten_dir" ]; then
  "$python" "$here/check.py" "$flatten_dir" >/dev/null 2>&1 || fail "check.py does not pass the flatten folder as it is"
  fcopy="$work/flatten"
  cp -R "$flatten_dir" "$fcopy"
  rm -rf "$fcopy/check" "$fcopy/check.tsv"
  cp "$dir/text-run.plain.pdf" "$fcopy/text-run.plain.pdf"
  sed -i 's/^\(text-kerned\.plain\t[^\t]*\t[^\t]*\t\)saved\t.*/\1refused\tflatten_failed: spoiled on purpose\t/' "$fcopy/results.tsv"
  grep -q "^text-kerned.plain.*refused" "$fcopy/results.tsv" || fail "the flatten results could not be spoiled"
  set +e
  out=$("$python" "$here/check.py" "$fcopy" 2>&1)
  rc=$?
  set -e
  [ "$rc" -eq 1 ] || fail "check.py passed spoiled flatten outputs (exit $rc)"
  grep -q "FAIL text-run.plain: the verifier found a leak" <<<"$out" ||
    grep -q "FAIL text-run.plain: the self-check of the engine calls clean" <<<"$out" ||
    fail "a page that was not made flat passed: $out"
  grep -q "FAIL text-kerned.plain: the chain refused it" <<<"$out" ||
    fail "a refused flatten where a saved file is wanted passed: $out"
  echo "ok: a page that was not made flat, or a refused flatten, fails the run"
fi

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
# 15: a keep file that the manifest does not name, and one with an empty text.
printf '1\tLine 0\n' >"$copy/own-rtl.keep.tsv"
printf '1\t \n' >"$copy/form-reused.objstm.keep.tsv"
# 16: the self-check says clean where the verifier finds a leak, and one saved file has no self-check.
sed -i 's/^\(text-kerned\.plain\t\([^\t]*\t\)\{3\}[^\t]*\)\t.*/\1\tclean/' "$copy/results.tsv"
grep -q "^text-kerned.plain.*	clean$" "$copy/results.tsv" || fail "the self-check could not be spoiled"
sed -i 's/^\(text-inside-run\.plain\t\([^\t]*\t\)\{3\}[^\t]*\)\t.*/\1/' "$copy/results.tsv"
# 14: two more folders of one case each, whose run.txt lacks the platform or the sandbox; their
# other cases are absent (red, and quick).
for what in platform sandbox; do
  mkdir -p "$work/no-$what/inputs"
  grep -v "^$what	" "$dir/run.txt" >"$work/no-$what/run.txt"
  grep "^own-features	" "$dir/results.tsv" >"$work/no-$what/results.tsv"
  cp "$dir/own-features.pdf" "$dir/own-features.json" "$work/no-$what/"
  cp "$dir/inputs/own-features.pdf" "$work/no-$what/inputs/"
done
# 17: a verifier that gives exit 2 without a word on one hiding place, and on the outside case of
# one of the extra folders names only one of the problems the manifest pins for it.
wrapper="$work/bin-wrapper/redaction-verify"
mkdir -p "$(dirname "$wrapper")"
cat >"$wrapper" <<EOF
#!/usr/bin/env bash
for last; do :; done
case "\$last" in
  */text-type3.plain.pdf) echo "spoiled on purpose" >&2; exit 2 ;;
  */no-platform/own-features.pdf) echo "PROBLEM canonical profile: an action of the type Launch"; exit 2 ;;
  */no-sandbox/own-features.pdf) exit 0 ;;
esac
exec "$verifier" "\$@"
EOF
chmod +x "$wrapper"
set +e
# The two small folders in a run of their own: their absent cases are red, and must not mix with
# the cases of the copy.
out2=$(REDACTION_VERIFY="$wrapper" "$python" "$here/check.py" "$work/no-platform" "$work/no-sandbox" 2>&1)
rc2=$?
out=$(REDACTION_VERIFY="$wrapper" "$python" "$here/check.py" "$copy" 2>&1)
rc=$?
set -e
echo "$out" | grep -E "FAIL|exit 2" || true
[ "$rc2" -eq 1 ] || fail "check.py passed the folders without a platform or a sandbox (exit $rc2)"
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
grep -q "FAIL (run): run.txt does not name the platform" <<<"$out2" ||
  fail "a run.txt without the platform did not fail the run"
grep -q "FAIL (run): run.txt does not name the sandbox" <<<"$out2" ||
  fail "a run.txt without the sandbox did not fail the run"
echo "ok: a run.txt that does not name the platform or the sandbox fails the run"
grep -q "FAIL own-rtl: a keep file that the manifest does not name" <<<"$out" ||
  fail "a keep file without the keep token did not fail the run"
grep -q "FAIL form-reused.objstm: the keep file has an empty text" <<<"$out" ||
  fail "a keep file with an empty text did not fail the run"
echo "ok: a keep file the manifest does not name, and an empty keep text, fail the run"
grep -q "FAIL text-kerned.plain: the self-check of the engine calls clean a file in which the verifier finds a leak" <<<"$out" ||
  fail "a clean self-check of a file the verifier finds a leak in did not fail the run"
grep -q "FAIL text-inside-run.plain: the self-check of the engine did not run" <<<"$out" ||
  fail "a saved file without a self-check did not fail the run"
echo "ok: the differential rule holds, and a self-check must be there"
grep -q "FAIL text-type3.plain: the verifier gave exit 2 without a PROBLEM line" <<<"$out" ||
  fail "an exit 2 without a PROBLEM line was counted"
# Both extra folders: one gives exit 2 with only one of the pinned problems, the other exit 0.
[ "$(grep -c "FAIL own-features: a problem the manifest names did not appear" <<<"$out2")" -eq 2 ] ||
  fail "an outside case whose named problems did not appear passed (with exit 2 or exit 0)"
echo "ok: an exit 2 must name its problems, and an outside case must show all of those the manifest pins, whatever the exit"
