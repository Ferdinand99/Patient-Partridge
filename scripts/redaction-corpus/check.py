#!/usr/bin/env python3
"""Judges the files that the redaction chain wrote for the corpus, with tools that are not PDFium.

    scripts/redaction-corpus/check.py [--verifier PATH] [--jobs N] [--table FILE] DIR [DIR ...]

Each DIR is the output of crates/engine-client/examples/redact_batch.rs on one system (results.tsv,
run.txt, and <name>.pdf and <name>.json for each case). Every case of manifest.tsv must be there.
For every saved file it runs:

- the redaction verifier (tools/redaction-verify) with the spec of the case: the judge;
- qpdf --check, which must pass without a warning;
- pdfminer.six (pdf2txt.py) and Poppler's pdftotext (-layout and -raw) as readers of the text,
  each searched for the texts of the spec.

What each verdict of the verifier means depends on what manifest.tsv expects of the case in the mode
the chain ran in (run.txt): see README.md. The run fails (exit status 1) when a result is not what
the case must give: a file of the app's own that the verifier cannot check (exit 2) or finds a leak
in, a hiding place that it calls clean while the secret must still be there, a secret that another
reader still finds where the verifier found nothing, a file qpdf warns about. An exit 2 of the
verifier on a hiding place is counted and listed with its reason, and does not fail the run. A tool
that is missing, or a version other than REDACTION_TOOL_VERSIONS names (set by the image of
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
TOOLS = ["qpdf", "pdftotext", "pdftoppm", "pdfimages", "pdfinfo", "pdffonts", "pdf2txt.py"]
MODES = ("passthrough", "redact")
EXPECTATIONS = ("clean", "leak", "gone", "refuse")
# Longest a single tool may take on one file. The verifier has budgets of its own (900 s for a file).
TIMEOUT = 1200


def fail(msg, code=2):
    print(f"check: {msg}", file=sys.stderr)
    sys.exit(code)


def read_manifest(path):
    cases = {}
    for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) != 4:
            fail(f"{path}:{n}: want name, class, passthrough, redact")
        name, cls, passthrough, redact = parts
        if cls not in ("own", "corpus"):
            fail(f"{path}:{n}: class {cls!r}")
        for e in (passthrough, redact):
            if e not in EXPECTATIONS:
                fail(f"{path}:{n}: expectation {e!r}")
        if name in cases:
            fail(f"{path}:{n}: {name} twice")
        cases[name] = {"class": cls, "passthrough": passthrough, "redact": redact}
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


def check_case(d, name, cls, expect, status, detail, verifier, logs):
    """Returns a row: the facts and the verdict (ok, counted, red) with a note."""
    row = {"name": name, "class": cls, "expect": expect, "status": status, "verifier": "",
           "qpdf": "", "readers": "", "verdict": "ok", "note": ""}

    def red(note):
        row["verdict"], row["note"] = "red", note
        return row

    def counted(note):
        row["verdict"], row["note"] = "counted", note
        return row

    if status == "refused":
        return row if expect == "refuse" else red(f"the chain refused it: {detail}")
    if status == "failed":
        if cls == "own" or expect in ("clean", "refuse"):
            return red(f"the chain failed: {detail}")
        return counted(f"the chain failed: {detail}")
    if status != "saved":
        return red(f"unknown status {status!r}")
    if expect == "refuse":
        return red("the chain saved a file it must refuse")

    pdf, spec = d / f"{name}.pdf", d / f"{name}.json"
    if not pdf.is_file() or not spec.is_file():
        return red("the saved file or its spec is missing")
    needles = json.loads(spec.read_text(encoding="utf-8")).get("text", [])

    rc, out, err = run([verifier, "--spec", str(spec), str(pdf)])
    (logs / f"{name}.verify.txt").write_text(out + err, encoding="utf-8")
    row["verifier"] = str(rc)
    problems = [l[len("PROBLEM "):] for l in out.splitlines() if l.startswith("PROBLEM ")]
    reason = problems[0][:200] if problems else (err.strip().splitlines() or ["no reason given"])[-1][:200]

    qrc, qout, qerr = run(["qpdf", "--check", str(pdf)])
    (logs / f"{name}.qpdf.txt").write_text(qout + qerr, encoding="utf-8")
    qpdf_ok = qrc == 0 and "WARNING" not in (qout + qerr).upper()
    row["qpdf"] = "ok" if qpdf_ok else f"exit {qrc}"

    texts, errors = readers(pdf)
    seen = sorted(r for r, t in texts.items() if t is not None and any(fold(n) in fold(t) for n in needles))
    row["readers"] = ",".join(seen) if seen else "-"
    failed_readers = sorted(errors)

    if rc not in (0, 1, 2):
        return red(f"the verifier did not finish (exit {rc}): {reason}")
    if not qpdf_ok:
        return red("qpdf --check does not pass without warnings")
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
    if expect == "gone":
        if rc == 1:
            return red("the verifier found a leak where the rewrite must have removed it")
        if seen:
            return red("another reader still finds a text: " + ", ".join(seen))
        if rc == 2:
            return counted(f"could not check: {reason}")
        return row
    # leak: the secret is still in the file.
    if rc == 0:
        return red("the verifier calls a file clean that still holds its secret")
    if rc == 2:
        return counted(f"could not check: {reason}")
    if failed_readers:
        row["note"] = "a reader failed: " + ", ".join(failed_readers)
    return row


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("dirs", nargs="+", type=Path)
    ap.add_argument("--verifier", default=os.environ.get("REDACTION_VERIFY") or shutil.which("redaction-verify"))
    ap.add_argument("--manifest", type=Path, default=HERE / "manifest.tsv")
    ap.add_argument("--jobs", type=int, default=min(4, os.cpu_count() or 1))
    ap.add_argument("--table", type=Path, help="write the result table (Markdown) here as well")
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
            fail(f"{tool} is {versions.get(tool)}, the pinned version is {want}")
    manifest = read_manifest(a.manifest)

    lines = ["# Redaction corpus", "",
             "Tools: " + ", ".join(f"{k} {v}" for k, v in versions.items()), ""]
    red_total = 0
    for d in a.dirs:
        run_txt = dict(l.split("\t", 1) for l in (d / "run.txt").read_text(encoding="utf-8").splitlines() if "\t" in l)
        mode, platform = run_txt.get("mode", "?"), run_txt.get("platform", "?")
        if mode not in MODES:
            fail(f"{d}: unknown mode {mode!r}")
        results = {}
        for l in (d / "results.tsv").read_text(encoding="utf-8").splitlines():
            parts = l.split("\t")
            if len(parts) >= 4:
                results[parts[0]] = (parts[3], parts[4] if len(parts) > 4 else "")
        logs = d / "check"
        logs.mkdir(exist_ok=True)
        rows = []
        for name in sorted(set(results) - set(manifest)):
            rows.append({"name": name, "class": "?", "expect": "?", "status": results[name][0], "verifier": "",
                         "qpdf": "", "readers": "", "verdict": "red", "note": "not in manifest.tsv"})
        jobs = {}
        with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, a.jobs)) as pool:
            for name, m in manifest.items():
                if name not in results:
                    rows.append({"name": name, "class": m["class"], "expect": m[mode], "status": "absent",
                                 "verifier": "", "qpdf": "", "readers": "", "verdict": "red",
                                 "note": "the chain did not run it"})
                    continue
                status, detail = results[name]
                jobs[pool.submit(check_case, d, name, m["class"], m[mode], status, detail, a.verifier, logs)] = name
            for f in concurrent.futures.as_completed(jobs):
                rows.append(f.result())
        rows.sort(key=lambda r: (r["class"] != "own", r["name"]))
        red = [r for r in rows if r["verdict"] == "red"]
        counted = [r for r in rows if r["verdict"] == "counted"]
        exits = {}
        for r in rows:
            exits[r["verifier"] or r["status"]] = exits.get(r["verifier"] or r["status"], 0) + 1
        red_total += len(red)
        summary = (f"{platform} ({mode}): {len(rows)} cases, {len(red)} failed, {len(counted)} could not be "
                   f"checked (counted), verifier exits " + ", ".join(f"{k}: {v}" for k, v in sorted(exits.items())))
        print(summary)
        for r in red:
            print(f"  FAIL {r['name']}: {r['note']}")
        for r in counted:
            print(f"  exit 2 {r['name']}: {r['note']}")
        lines += [f"## {platform}, mode {mode}", "", summary, "",
                  "| case | class | expect | chain | verifier | qpdf | readers that see a text | verdict | note |",
                  "|---|---|---|---|---|---|---|---|---|"]
        for r in rows:
            note = r["note"].replace("|", "/")
            lines.append(f"| {r['name']} | {r['class']} | {r['expect']} | {r['status']} | {r['verifier']} | "
                         f"{r['qpdf']} | {r['readers']} | {r['verdict']} | {note} |")
        lines.append("")
        with open(d / "check.tsv", "w", encoding="utf-8") as f:
            for r in rows:
                f.write("\t".join(r[k] for k in ("name", "class", "expect", "status", "verifier", "qpdf",
                                                 "readers", "verdict", "note")) + "\n")
    if a.table:
        a.table.write_text("\n".join(lines), encoding="utf-8")
    if red_total:
        print(f"check: {red_total} result(s) are not what the corpus must give", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
