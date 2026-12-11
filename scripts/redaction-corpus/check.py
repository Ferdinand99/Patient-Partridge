#!/usr/bin/env python3
"""Judges the files that the redaction chain wrote for the corpus, with tools that are not PDFium.

    scripts/redaction-corpus/check.py [--verifier PATH] [--jobs N] [--table FILE] DIR [DIR ...]

Each DIR is the output of crates/engine-client/examples/redact_batch.rs on one system (results.tsv,
run.txt, inputs/, and <name>.pdf, <name>.json and maybe <name>.keep.tsv for each case). Every case of
manifest.tsv must be there. It checks:

- the run: the sandbox layers the engine reported are the ones of that system;
- every input with qpdf --check (an input marked damaged in the manifest must not pass it);
- every saved file with the redaction verifier (tools/redaction-verify) and the spec of the case,
  the judge; for a case that must still leak, the findings of the verifier must include the ones
  the manifest names (so that a case cannot pass on a rule that has nothing to do with its hiding
  place);
- every saved file with qpdf --check, which must pass without a warning;
- pdfminer.six (pdf2txt.py) and Poppler's pdftotext (-layout and -raw) as readers of the text, each
  searched for the texts of the spec;
- the texts that must stay (<name>.keep.tsv), on their pages, with pdftotext;
- the verdict of the engine's own self-check of the saved file (the sixth column of results.tsv):
  it must be there for every saved file, and it must never call a file clean in which the verifier
  finds a leak (exit 1), the differential rule of the plan. The table counts the self-check's
  verdicts against the verifier's exits.

With --require-mode MODE (repeatable), every system among the folders must have a folder of that
mode: CI asks for passthrough, the one run that shows that the verifier sees each hiding place,
scrub, the run of the removal of hidden data, and flatten, the run in which every page is made flat
(with the regions of the case burned in). In the mode flatten no text or image must stay: a page
made flat keeps nothing of its own, so the texts that must stay are not looked for. With
--require-kind KIND (repeatable), every system with a folder of the mode redact must have one whose
marks are of that kind (`kind` in run.txt: partial or objects); CI asks for both. A folder of the
mode redact may be named redact-<kind>.

What each verdict means depends on what manifest.tsv expects of the case in the mode the chain ran
in (run.txt): see README.md. The run fails (exit status 1) when a result is not what the case must
give. An exit 2 of the verifier on a hiding place, and a failure of the chain that the manifest
allows (with its reason), are counted and listed, and do not fail the run. A tool that is missing,
or a version other than REDACTION_TOOL_VERSIONS names (set by the image of
tools/redaction-verify/Dockerfile), fails the run before anything is checked (exit status 2).

Values of the secrets are never printed; a case is named by its name only.
"""

import argparse
import concurrent.futures
import json
import os
import re
import shutil
import subprocess
import sys
import unicodedata
from pathlib import Path

HERE = Path(__file__).resolve().parent
# pdftoppm, pdfimages, pdfinfo and pdffonts are run by the verifier, the others by this check too.
TOOLS = ["qpdf", "pdftotext", "pdftoppm", "pdfimages", "pdfinfo", "pdffonts", "pdf2txt.py"]
MODES = ("passthrough", "redact", "scrub", "flatten")
# The kinds of the marks of the mode redact (run.txt; partial when it names none).
KINDS = ("partial", "objects")
EXPECTATIONS = ("clean", "leak", "gone", "refuse", "outside")
# The needle kinds of a spec, and the names the verifier gives them in its findings.
NEEDLE_KINDS = {"text": "text", "metadata": "metadata", "fields": "field", "bookmarks": "bookmark",
                "attachments": "attachment", "image_sha256": "image-sha256"}
# The sandbox layers that the engine must report on each system (the start of `platform`).
SANDBOX = {
    "linux": "seccomp+landlock+empty-root",
    "windows": "restricted-token+low-integrity+job+mitigations+appcontainer+no-privileges+no-network+own-desktop",
    "macos": "seatbelt",
}
# Longest a single tool may take on one file. The verifier has budgets of its own (900 s for a file).
TIMEOUT = 1200


def fail(msg, code=2):
    print(f"check: {msg}", file=sys.stderr)
    sys.exit(code)


def parse_finding(text):
    """The requirements of the finding column: a list of (kind, a, b). Tokens are separated by
    `;`: `<needle>#<i>` (a hit of that needle), `<needle>#<i>@<text>` (a hit whose place contains
    the text), `rule:<text>` (a rule hit whose rule contains the text), `no-needles` (no needle hit
    at all), `problem:<text>` (a problem of the verifier that may be there), `keep` (the case has
    texts or images that must stay), `keep-whole` (with `keep`: the texts that must stay share the
    run of the secret, so marks of whole objects take them with it and they are not looked for in
    the mode redact with marks of kind objects), `-` (nothing)."""
    out = []
    for token in (t.strip() for t in text.split(";")):
        if token in ("", "-"):
            continue
        if token == "no-needles":
            out.append(("none", None, None))
        elif token == "keep":
            out.append(("keep", None, None))
        elif token == "keep-whole":
            out.append(("keep-whole", None, None))
        elif token.startswith(("rule:", "problem:", "scrub-problem:")):
            kind, _, value = token.partition(":")
            if not value.strip():
                raise ValueError(f"{token!r} names no text")
            out.append((kind, value, None))
        else:
            m = re.fullmatch(r"([a-z0-9-]+)#(\d+)(?:@(.+))?", token)
            if not m:
                raise ValueError(f"bad finding {token!r}")
            out.append(("needle", f"{m.group(1)} #{m.group(2)}", m.group(3)))
    return out


def read_manifest(path):
    cases = {}
    for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) != 9:
            fail(f"{path}:{n}: want name, class, passthrough, redact, scrub, flatten, input, chain, finding")
        name, cls, passthrough, redact, scrub, flatten, inp, chain, finding = parts
        if cls not in ("own", "corpus"):
            fail(f"{path}:{n}: class {cls!r}")
        if scrub in ("leak", "gone"):
            fail(f"{path}:{n}: the scrub mode has clean, refuse and outside only (its spec holds what it removes)")
        if flatten in ("leak", "gone"):
            fail(f"{path}:{n}: the flatten mode has clean, refuse and outside only (its spec holds what it removes)")
        for e in (passthrough, redact, scrub, flatten):
            if e not in EXPECTATIONS:
                fail(f"{path}:{n}: expectation {e!r}")
        if inp not in ("valid", "damaged"):
            fail(f"{path}:{n}: input {inp!r}")
        if chain != "ok" and not (chain.startswith("may-fail:") and len(chain) > 12):
            fail(f"{path}:{n}: chain {chain!r} (ok, or may-fail: and the reason)")
        try:
            finding = parse_finding(finding)
        except ValueError as e:
            fail(f"{path}:{n}: {e}")
        kinds = {k for k, _, _ in finding}
        if passthrough == "leak" and not kinds & {"needle", "rule"}:
            fail(f"{path}:{n}: a case that must leak names what the verifier must find")
        if "none" in kinds and "rule" not in kinds:
            fail(f"{path}:{n}: no-needles needs a rule that the verifier must report")
        if "outside" in (passthrough, redact) and "problem" not in kinds:
            fail(f"{path}:{n}: a case that may be outside the profile names the problems it may have")
        if "outside" in (scrub, flatten) and "scrub-problem" not in kinds:
            fail(f"{path}:{n}: a case that may be outside the profile after a scrub names its scrub-problem: items")
        if name in cases:
            fail(f"{path}:{n}: {name} twice")
        cases[name] = {"class": cls, "passthrough": passthrough, "redact": redact, "scrub": scrub,
                       "flatten": flatten, "input": inp, "chain": chain, "finding": finding}
    return cases


def run(cmd, timeout=TIMEOUT):
    """Runs a tool; returns (exit status, stdout, stderr). A tool that cannot run is status 127,
    one that runs over its time is status -1."""
    try:
        p = subprocess.run(cmd, capture_output=True, timeout=timeout)
        return p.returncode, p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        return -1, "", f"timed out after {timeout} s"
    except OSError as e:
        return 127, "", str(e)


def tool_versions():
    found = {}
    _, out, err = run(["qpdf", "--version"])
    m = re.search(r"qpdf version (\S+)", out + err)
    found["qpdf"] = m.group(1) if m else "?"
    _, out, err = run(["pdftotext", "-v"])
    m = re.search(r"pdftotext version (\S+)", out + err)
    found["poppler"] = m.group(1) if m else "?"
    _, out, err = run(["pdf2txt.py", "--version"])
    m = re.search(r"v?(\d{8})", out + err)
    found["pdfminer.six"] = m.group(1) if m else "?"
    return found


def fold(text):
    """The text in a form to compare: NFKC, case folded, without white space and invisible
    characters (format characters such as the soft hyphen and zero width spaces)."""
    text = unicodedata.normalize("NFKC", text).casefold()
    return "".join(c for c in text if not c.isspace() and unicodedata.category(c) != "Cf")


def qpdf_check(pdf):
    """(passes without a warning, exit status, report)."""
    rc, out, err = run(["qpdf", "--check", str(pdf)])
    return rc == 0 and "WARNING" not in (out + err).upper(), rc, out + err


def readers(pdf):
    """The text that each reader other than the verifier gets from the file: {reader: text or None}
    (None: the reader failed), and the first error line of a reader that failed."""
    texts, errors = {}, {}
    for name, cmd in (
        ("pdfminer", ["pdf2txt.py", str(pdf)]),
        ("pdftotext-layout", ["pdftotext", "-layout", "-q", str(pdf), "-"]),
        ("pdftotext-raw", ["pdftotext", "-raw", "-q", str(pdf), "-"]),
    ):
        rc, out, err = run(cmd)
        if rc == 0:
            texts[name] = out
        else:
            texts[name] = None
            errors[name] = (err.strip().splitlines() or [f"exit {rc}"])[-1][:160]
    return texts, errors


def missing_findings(out, spec, finding):
    """What the verifier's report `out` lacks of the `finding` of the manifest, and the needles of
    the spec that the finding does not name (each needle must be named)."""
    leaks = [l[len("LEAK "):] for l in out.splitlines() if l.startswith("LEAK ")]
    needle_hits = [l for l in leaks if re.search(r" (\S+ #\d+) \[sha256 [0-9a-f]+\] at ", l)]
    lacking = []
    for kind, a, b in finding:
        if kind in ("problem", "scrub-problem", "keep", "keep-whole"):
            continue
        if kind == "none":
            if needle_hits:
                lacking.append("no needle hit (the verifier found one)")
        elif kind == "rule":
            # The rule itself, not where it was found.
            rules = [l.split("rule: ", 1)[1].split(" at ", 1)[0] for l in leaks if "rule: " in l]
            if not any(a in r for r in rules):
                lacking.append(f"rule {a!r}")
        else:
            hits = [l for l in needle_hits if f" {a} [sha256 " in l]
            if b is not None:
                hits = [l for l in hits if b in l.split(" at ", 1)[-1]]
            if not hits:
                lacking.append(f"{a}" + (f" at {b!r}" if b else ""))
    named = {a for kind, a, _ in finding if kind == "needle"}
    if not any(kind == "none" for kind, _, _ in finding):
        index = 0
        # The verifier numbers the needles in the order of the keys of the spec, which its JSON reader
        # keeps sorted (attachments, bookmarks, fields, image_sha256, metadata, text).
        for key in sorted(NEEDLE_KINDS):
            for _ in spec.get(key, []):
                label = f"{NEEDLE_KINDS[key]} #{index}"
                if label not in named:
                    lacking.append(f"{label} is not named in the manifest")
                index += 1
    return lacking


def check_case(d, name, m, mode, kind, status, detail, selfcheck, verifier, logs):
    """Returns a row: the facts and the verdict (ok, counted, red) with a note."""
    cls, expect = m["class"], m[mode]
    row = {"name": name, "class": cls, "expect": expect, "status": status, "input": "",
           "verifier": "", "qpdf": "", "readers": "", "selfcheck": selfcheck.split(" ", 1)[0] or "-",
           "verdict": "ok", "note": ""}

    def red(note):
        row["verdict"], row["note"] = "red", note
        return row

    def counted(note):
        row["verdict"], row["note"] = "counted", note
        return row

    inp = d / "inputs" / f"{name}.pdf"
    if not inp.is_file():
        return red("the input is missing")
    ok, rc, report = qpdf_check(inp)
    (logs / f"{name}.input-qpdf.txt").write_text(report, encoding="utf-8")
    row["input"] = "ok" if ok else f"exit {rc}"
    if m["input"] == "valid" and not ok:
        return red("qpdf --check does not pass the input without warnings: the case would test a repair")
    if m["input"] == "damaged" and ok:
        return red("the input is marked damaged, but qpdf --check passes it")

    if status == "refused":
        return row if expect == "refuse" else red(f"the chain refused it: {detail}")
    if status == "failed":
        if cls == "corpus" and expect in ("leak", "gone") and m["chain"] != "ok":
            row["verdict"], row["note"] = "chain-failed", f"{detail} ({m['chain']})"
            return row
        return red(f"the chain failed: {detail}")
    if status != "saved":
        return red(f"unknown status {status!r}")
    if expect == "refuse":
        return red("the chain saved a file it must refuse")

    pdf, spec_path = d / f"{name}.pdf", d / f"{name}.json"
    if not pdf.is_file() or not spec_path.is_file():
        return red("the saved file or its spec is missing")
    spec = json.loads(spec_path.read_text(encoding="utf-8"))
    needles = spec.get("text", [])

    rc, out, err = run([verifier, "--spec", str(spec_path), str(pdf)])
    (logs / f"{name}.verify.txt").write_text(out + err, encoding="utf-8")
    row["verifier"] = str(rc)
    problems = [l[len("PROBLEM "):] for l in out.splitlines() if l.startswith("PROBLEM ")]
    reason = problems[0][:200] if problems else (err.strip().splitlines() or ["no reason given"])[-1][:200]

    ok, qrc, report = qpdf_check(pdf)
    (logs / f"{name}.qpdf.txt").write_text(report, encoding="utf-8")
    row["qpdf"] = "ok" if ok else f"exit {qrc}"

    texts, errors = readers(pdf)
    seen = sorted(r for r, t in texts.items() if t is not None and any(fold(n) in fold(t) for n in needles))
    row["readers"] = ",".join(seen) if seen else "-"
    failed_readers = sorted(errors)

    gone_texts = []
    keep_path = d / f"{name}.keep.tsv"
    # A page made flat keeps nothing of its own: what must stay in the other modes is not looked for.
    wants_keep = mode != "flatten" and any(k == "keep" for k, _, _ in m["finding"])
    # Marks of whole objects take the texts in the run of the secret with it.
    if mode == "redact" and kind == "objects" and any(k == "keep-whole" for k, _, _ in m["finding"]):
        wants_keep = False
        keep_path = d / f"{name}.keep-not-looked-for"
    if wants_keep and not keep_path.is_file():
        return red("the manifest says something must stay, but the keep file is missing")
    if keep_path.is_file() and not wants_keep:
        return red("a keep file that the manifest does not name (add keep to its finding)")
    if keep_path.is_file():
        lines = keep_path.read_text(encoding="utf-8").splitlines()
        if not lines:
            return red("the keep file is empty")
        for line in lines:
            where, _, what = line.partition("\t")
            if not fold(what):
                return red("the keep file has an empty text")
            if where == "image":
                # The image must still be in the file, where it was not marked.
                krc, kout, _ = run([verifier, "--only", "carve,images", "--image-sha256", what, str(pdf)])
                if not re.search(r"^LEAK .* image-sha256 #0 \[sha256 ", kout, re.M):
                    gone_texts.append("an image")
                continue
            krc, kout, _ = run(["pdftotext", "-raw", "-q", "-f", where, "-l", where, str(pdf), "-"])
            if krc != 0 or fold(what) not in fold(kout):
                gone_texts.append(f"page {where}")

    if rc not in (0, 1, 2):
        return red(f"the verifier did not finish (exit {rc}): {reason}")
    # The engine's self-check of the same file: it must have run, and it must never call clean a
    # file in which the verifier finds a leak.
    if not selfcheck:
        return red("the self-check of the engine did not run on the saved file")
    if row["selfcheck"] not in ("clean", "found", "unchecked"):
        return red(f"the self-check of the engine failed: {selfcheck[:200]}")
    if row["selfcheck"] == "clean" and rc == 1:
        return red("the self-check of the engine calls clean a file in which the verifier finds a leak")
    # An exit 2 must say why: a crash or a usage error of the verifier is no verdict.
    if rc == 2 and not problems:
        return red(f"the verifier gave exit 2 without a PROBLEM line: {reason}")
    if not ok:
        return red("qpdf --check does not pass without warnings")
    if gone_texts:
        return red("what was not marked and must stay is gone: " + ", ".join(gone_texts))
    if failed_readers and (cls == "own" or expect in ("clean", "gone")):
        return red("a reader failed: " + "; ".join(f"{r}: {errors[r]}" for r in failed_readers))
    if expect == "clean":
        if rc == 1:
            return red("the verifier found a leak")
        if rc == 2:
            return red(f"the verifier could not check it: {reason}")
        if seen:
            return red("the verifier is clean but another reader still finds a text: " + ", ".join(seen))
        return row
    if expect == "outside":
        # A file that holds what the verifier cannot vouch for (outside the canonical profile, a
        # page too large to draw): exit 2 is listed with its reason, as long as every problem is
        # one that the manifest names; any other problem, and a leak, fail.
        if rc == 1:
            return red("the verifier found a leak")
        if seen:
            return red("another reader finds a text of the spec: " + ", ".join(seen))
        wanted = "scrub-problem" if mode in ("scrub", "flatten") else "problem"
        named = [a for k, a, _ in m["finding"] if k == wanted]
        others = [p for p in problems if not any(t in p for t in named)]
        if others:
            return red(f"a problem the manifest does not name: {others[0][:200]}")
        absent = [t for t in named if not any(t in p for p in problems)]
        if absent:
            return red(f"a problem the manifest names did not appear: {absent[0][:200]}")
        if rc == 2:
            return counted(f"could not check, as the manifest expects: {reason}")
        return row
    if expect == "gone":
        if rc == 1:
            return red("the verifier found a leak where the rewrite must have removed it")
        if seen:
            return red("another reader still finds a text: " + ", ".join(seen))
        if rc == 2:
            return counted(f"could not check: {reason}")
        return row
    # leak: the secret is still in the file, and the verifier must find it where it is.
    if rc == 0:
        return red("the verifier calls a file clean that still holds its secret")
    if rc == 2:
        return counted(f"could not check: {reason}")
    lacking = missing_findings(out, spec, m["finding"])
    if lacking:
        return red("the verifier found a leak, but not the one of this case: lacks " + "; ".join(lacking))
    if failed_readers:
        row["note"] = "a reader failed: " + ", ".join(failed_readers)
    return row


def read_run(d):
    if not d.is_dir():
        fail(f"{d}: no such folder: the outputs of that system are missing (did its job run?)")
    for f in ("run.txt", "results.tsv"):
        if not (d / f).is_file():
            fail(f"{d}: no {f}: this is not a folder of redact_batch outputs")
    run_txt = dict(l.split("\t", 1) for l in (d / "run.txt").read_text(encoding="utf-8").splitlines() if "\t" in l)
    return run_txt


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("dirs", nargs="+", type=Path)
    ap.add_argument("--verifier", default=os.environ.get("REDACTION_VERIFY") or shutil.which("redaction-verify"))
    ap.add_argument("--manifest", type=Path, default=HERE / "manifest.tsv")
    ap.add_argument("--jobs", type=int, default=min(4, os.cpu_count() or 1))
    ap.add_argument("--table", type=Path, help="write the result table (Markdown) here as well")
    ap.add_argument("--require-mode", action="append", default=[], choices=MODES,
                    help="every system among the folders must have a folder of this mode")
    ap.add_argument("--require-kind", action="append", default=[], choices=KINDS,
                    help="every system with a folder of the mode redact must have one with marks of this kind")
    a = ap.parse_args()

    missing = [t for t in TOOLS if shutil.which(t) is None]
    if not a.verifier or not Path(a.verifier).is_file():
        missing.append("redaction-verify")
    if missing:
        fail("missing tools: " + ", ".join(missing) + "; nothing was checked")
    versions = tool_versions()
    pinned = os.environ.get("REDACTION_TOOL_VERSIONS", "")
    for item in pinned.split():
        tool, _, want = item.partition("=")
        if versions.get(tool) != want:
            fail(f"{tool} is {versions.get(tool)}, the pinned version is {want}; nothing was checked")
    manifest = read_manifest(a.manifest)
    runs = {d: read_run(d) for d in a.dirs}
    # The runs that must be there: each required mode on each system that has a folder.
    have = {(r.get("platform", "?").split("-")[0], r.get("mode")) for r in runs.values()}
    for mode in a.require_mode:
        for system in sorted({s for s, _ in have}):
            if (system, mode) not in have:
                fail(f"no folder of the mode {mode} for {system}: that run must always be there", code=1)
    kinds = {(r.get("platform", "?").split("-")[0], r.get("kind", "partial")) for r in runs.values()
             if r.get("mode") == "redact"}
    for kind in a.require_kind:
        for system in sorted({s for s, _ in kinds}):
            if (system, kind) not in kinds:
                fail(f"no folder of the mode redact with marks of kind {kind} for {system}: that run must always be there", code=1)

    lines = ["# Redaction corpus", "",
             "Tools: " + ", ".join(f"{k} {v}" for k, v in versions.items()), ""]
    red_total = 0
    for d, run_txt in runs.items():
        mode, platform = run_txt.get("mode", "?"), run_txt.get("platform", "?")
        if mode not in MODES:
            fail(f"{d}: unknown mode {mode!r}")
        kind = run_txt.get("kind", "partial") if mode == "redact" else None
        if mode == "redact" and kind not in KINDS:
            fail(f"{d}: unknown kind of marks {kind!r}")
        rows = []
        system = platform.split("-")[0]

        def run_red(note):
            rows.append({"name": "(run)", "class": "-", "expect": "-", "status": "-", "input": "",
                         "verifier": "", "qpdf": "", "readers": "", "selfcheck": "", "verdict": "red",
                         "note": note})

        # A folder of a system, or a folder of one mode inside it (redaction-outputs-linux/scrub).
        folder = re.fullmatch(r"redaction-outputs-(\w+)", d.name)
        named, _, named_kind = d.name.partition("-")
        if named in MODES:
            folder = re.fullmatch(r"redaction-outputs-(\w+)", d.parent.name)
            if named != mode:
                run_red(f"the folder is of the mode {named}, but the run says {mode}")
            elif named_kind and named_kind != kind:
                run_red(f"the folder is of marks of kind {named_kind}, but the run says {kind}")
        if folder and folder.group(1) != system:
            run_red(f"the folder is of {folder.group(1)}, but the run says {platform}")
        if "platform" not in run_txt:
            run_red("run.txt does not name the platform")
        elif "sandbox" not in run_txt:
            run_red("run.txt does not name the sandbox")
        elif SANDBOX.get(system) != run_txt.get("sandbox"):
            run_red(f"the engine reported the sandbox {run_txt.get('sandbox')!r}, "
                    f"{system} must give {SANDBOX.get(system)!r}")
        results = {}
        for l in (d / "results.tsv").read_text(encoding="utf-8").splitlines():
            parts = l.split("\t")
            if len(parts) >= 4:
                results[parts[0]] = (parts[3], parts[4] if len(parts) > 4 else "",
                                     parts[5] if len(parts) > 5 else "")
        logs = d / "check"
        logs.mkdir(exist_ok=True)
        for name in sorted(set(results) - set(manifest)):
            rows.append({"name": name, "class": "?", "expect": "?", "status": results[name][0], "input": "",
                         "verifier": "", "qpdf": "", "readers": "", "selfcheck": "", "verdict": "red",
                         "note": "not in manifest.tsv"})
        jobs = {}
        with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, a.jobs)) as pool:
            for name, m in manifest.items():
                if name not in results:
                    rows.append({"name": name, "class": m["class"], "expect": m[mode], "status": "absent",
                                 "input": "", "verifier": "", "qpdf": "", "readers": "", "selfcheck": "",
                                 "verdict": "red", "note": "the chain did not run it"})
                    continue
                status, detail, selfcheck = results[name]
                jobs[pool.submit(check_case, d, name, m, mode, kind, status, detail, selfcheck,
                                 a.verifier, logs)] = name
            for f in concurrent.futures.as_completed(jobs):
                rows.append(f.result())
        rows.sort(key=lambda r: (r["class"] != "own", r["name"]))
        red = [r for r in rows if r["verdict"] == "red"]
        counted = [r for r in rows if r["verdict"] == "counted"]
        chain_failed = [r for r in rows if r["verdict"] == "chain-failed"]
        exits = {}
        for r in rows:
            exits[r["verifier"] or r["status"]] = exits.get(r["verifier"] or r["status"], 0) + 1
        # The self-check of the engine against the verifier: never clean where the verifier gives 1.
        matrix = {}
        for r in rows:
            if r["verifier"] in ("0", "1", "2") and r["selfcheck"] not in ("", "-"):
                key = (r["selfcheck"], r["verifier"])
                matrix[key] = matrix.get(key, 0) + 1
        red_total += len(red)
        label = f"{mode}, {kind}" if kind else mode
        summary = (f"{platform} ({label}): {len(rows)} cases, {len(red)} failed, {len(counted)} could not be "
                   f"checked (counted), {len(chain_failed)} chain failures the manifest allows, verifier exits "
                   + ", ".join(f"{k}: {v}" for k, v in sorted(exits.items())))
        differential = ("self-check against verifier exit: "
                        + ", ".join(f"{s}/{v}: {n}" for (s, v), n in sorted(matrix.items())))
        print(summary)
        print(differential)
        for r in red:
            print(f"  FAIL {r['name']}: {r['note']}")
        for r in counted:
            print(f"  exit 2 {r['name']}: {r['note']}")
        for r in chain_failed:
            print(f"  chain failed {r['name']}: {r['note']}")
        lines += [f"## {platform}, mode {label}", "", summary, "",
                  "| self-check / verifier exit | 0 | 1 | 2 |", "|---|---|---|---|"]
        for verdict in ("clean", "found", "unchecked"):
            lines.append(f"| {verdict} | " + " | ".join(str(matrix.get((verdict, v), 0)) for v in "012") + " |")
        lines += ["",
                  "| case | class | expect | input | chain | verifier | self-check | qpdf | readers that see a text | verdict | note |",
                  "|---|---|---|---|---|---|---|---|---|---|---|"]
        for r in rows:
            note = r["note"].replace("|", "/")
            lines.append(f"| {r['name']} | {r['class']} | {r['expect']} | {r['input']} | {r['status']} | "
                         f"{r['verifier']} | {r['selfcheck']} | {r['qpdf']} | {r['readers']} | {r['verdict']} | {note} |")
        lines.append("")
        with open(d / "check.tsv", "w", encoding="utf-8") as f:
            for r in rows:
                f.write("\t".join(r[k] for k in ("name", "class", "expect", "input", "status", "verifier",
                                                 "selfcheck", "qpdf", "readers", "verdict", "note")) + "\n")
    if a.table:
        a.table.write_text("\n".join(lines), encoding="utf-8")
    if red_total:
        print(f"check: {red_total} result(s) are not what the corpus must give", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
