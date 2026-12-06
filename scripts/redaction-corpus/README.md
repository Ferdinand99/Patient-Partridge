# The redaction corpus

The corpus is a set of PDF files, each with a secret in one of the places where a PDF can keep one,
and the marks a person would make to redact it. The redaction chain of the app runs every file, and
tools that are not PDFium judge what it saved. It runs in CI on every pull request (the jobs
"Redaction outputs" in `.github/workflows/ci.yml`).

| Part | What it does |
|---|---|
| `crates/testkit/src/redact.rs` | Makes the files, byte by byte, and the marks of each (the texts and images that must be gone, the regions and their fill colour, whether the document data is scrubbed, and the texts that were not marked and must stay). `cargo run -p partridge-testkit --bin make-pdf -- redaction-corpus DIR` writes them out. |
| `crates/engine-client/examples/redact_batch.rs` | The chain: opens each file in the real engine in its sandbox, redacts it, saves it with the save path of the app (a new file, checked by a second sandboxed engine), and writes the saved file, the spec of the verifier, the texts that must stay and `results.tsv`. |
| `manifest.tsv` | Every case, what the chain must give for it in each mode, whether its input is damaged on purpose, whether the chain may fail on it, and what the verifier must find while it still leaks. |
| `check.py` | The judge: the sandbox of each system, `qpdf --check` on every input, and on every saved file the redaction verifier (`tools/redaction-verify`), `qpdf --check`, pdfminer.six and `pdftotext` as two more readers of text, and the texts that must stay; against the manifest. Writes a table of the results. |
| `proofs.sh` | Shows on spoiled copies of a folder that the check fails when it must. |
| `tools/redaction-verify/Dockerfile` | The image with the pinned tools: qpdf, Poppler, pdfminer.six and the Rust toolchain. |

## The cases

Two classes:

- **own**: the app's own test files (plain pages, pages of other sizes, turned and cropped pages,
  the standard fonts, right-to-left text, a form with every kind of field, annotations, an outline
  with links and an attachment, a signed file), each with a mark over a blank corner and a text that
  is not in the file. The chain must give a file that the verifier can check and finds clean.
  `own-features` is the exception for now: its Launch link and its attachment are outside the
  canonical profile, so it is "could not check" (listed with the reason) until the scrub of the
  redaction engine removes them, which is a requirement of that step.
- **corpus**: the hiding places of the spike of the redaction work and the hard cases of its review.
  Text: one run, inside a longer run, kerned pieces of a `TJ`, letter by letter from the right, two-byte
  glyph codes of a subset font with `ToUnicode`, a ligature glyph at the edge of the secret,
  `/ActualText`, invisible OCR text over a scan, white, clipped by `W`, turned 90 and 45 degrees, a
  Type 3 font (also shared by two pages), horizontal and vertical CJK, Arabic in visual order, an
  embedded TrueType font, a hidden optional content group, a form XObject (drawn once, drawn three
  times with one placement marked, clipped by its `/BBox`). Pages: `/Rotate`, a CropBox that does not
  start at zero, `/UserUnit`, a page of 14 400 points. Annotations: FreeText with and without an
  appearance, a note with rich text and a pop-up, a link address, another appearance state, a file
  attachment annotation, a highlight, an unapplied Redact annotation of another program. Fields: a
  text field's value and default with and without an appearance, the options of a combo box, a check
  box and radio buttons whose states are the secret, a push button caption, a signature value, a
  tooltip, a JavaScript action. Document data: Info (also in two revisions), XMP of the catalog and
  of an image, `PieceInfo`, a thumbnail, a bookmark, an attachment and its description, `/Alt` and
  `/ActualText` of the structure tree, a named destination. Structure: an older revision, objects
  that nothing uses (in the body and in an update), a linearization dictionary without hint tables
  (damaged on purpose), encryption. Images: two colours with one half marked, a soft mask, a stencil
  mask, an inline image, JPEG, CCITT, JPEG 2000, JBIG2, a mirrored and an upside-down placement, an
  image inside a form and inside a tiling pattern, an image drawn three times with one placement
  marked.

Most hiding places come with streams as they are and compressed; text in a run and the places held
in dictionaries also with object streams and with an incremental update after them (an older
revision). The JPEG 2000 image was made once with OpenJPEG and the JBIG2 image is written by hand in
the kit (see their comments). Not in the corpus: a real linearized file with hint tables (step 13),
and the runs of the verifier's fixtures and of the corpus sample with automatic regions (K2, K3),
which need the redaction request and belong to the steps that build it (7, then 8 and 9).

When one placement of shared content (a form or an image drawn more than once) is marked, the
engine redacts only that placement (a copy of the shared object for it) and leaves the others; the
plan tells the person where else the content appears. So those cases name no needle for the whole
file: the region says what must go, and the texts that must stay (`<name>.keep.tsv`) say what must
not.

## Modes and expectations

The chain runs in one mode, which `run.txt` names:

- **passthrough** (now): there is no redaction engine yet, so the chain opens and saves each file as
  it is. PDFium's save writes the whole file again, which drops an older revision and objects that
  nothing uses, and keeps everything else. So every hiding place but those must still hold its
  secret, and the verifier must find it where it is.
- **redact** (from the step that adds the redaction request to the engine): the chain sends the marks
  to the engine before the save.

`manifest.tsv` gives for each case and mode one of:

| Expectation | The run fails when | Counted and listed |
|---|---|---|
| `clean` | the verifier gives exit 1 or 2, a reader other than the verifier still finds a text of the spec, a reader fails, or the chain did not save the file | |
| `leak` | the verifier gives exit 0 (a clean verdict on a file that still holds its secret), or exit 1 without the findings that the column `finding` names | exit 2, with the reason the verifier gives |
| `gone` | the verifier gives exit 1, another reader still finds the text, or a reader fails | exit 2 |
| `outside` | the verifier gives exit 1, or another reader finds a text of the spec | exit 2 (the file holds what the canonical profile leaves out; a requirement of a later step) |
| `refuse` | the chain saved the file | |

The column `finding` pins what the verifier must report while a case leaks: each needle of the
spec, in the place where the case hides it (`text#0@/ActualText`), or the rule of the case
(`rule:soft mask inside a redaction region is not blank`). Passthrough is the one time the corpus
can show that the verifier sees each hiding place; once the engine redacts, a verifier that has
gone blind to one would give a clean verdict. The header of the manifest describes the syntax.

For every case: the input must pass `qpdf --check` without a warning, unless the manifest marks it
damaged (then it must not pass). A failure of the chain fails the run, unless the manifest says
`may-fail:` with the reason; such a failure is listed under "chain failed". For every saved file
`qpdf --check` must pass without a warning, the verifier must finish (exit 0, 1 or 2), and the texts
that must stay must be on their pages. The engine of each system must report its sandbox: Linux
`seccomp+landlock+empty-root`, Windows `restricted-token+low-integrity+job+mitigations+appcontainer+no-privileges+no-network+own-desktop`,
macOS `seatbelt`. A missing tool, or a tool of another version than the image pins
(`REDACTION_TOOL_VERSIONS`), fails the run before anything is checked; so does a missing folder of
outputs, and a folder whose `run.txt` names another system than its name.

When the redaction engine can redact, its step changes the mode of `redact_batch.rs` and the check
holds the outputs to the `redact` column; the step adds the differential rule of the plan then (the
self-check of the engine never says clean where the verifier gives exit 1), because the self-check
does not exist before it. The other cross-checks of the plan (`pdfimages -list` and `-all`,
`pdffonts`, `qpdf --json` and `--qdf` as checks of their own, and the damage outside the regions
measured as a difference of the drawing) come with the redaction request too: before it there is
nothing redacted to compare.

## Running it

In CI, Linux, Windows and macOS each run the chain and keep their outputs as artifacts
(`redaction-outputs-<system>`); the Linux job checks all three in the image and uploads the table
and the reports of every file (`redaction-check`). To run it yourself, on Linux or in a container
of `tools/redaction-verify/Dockerfile`:

```sh
node scripts/fetch-pdfium.mjs
cargo build -p partridge-engine
cargo run -p partridge-engine-client --example redact_batch -- \
  --engine target/debug/partridge-engine --pdfium-dir vendor/pdfium/linux-x64 --out /tmp/redaction
(cd tools/redaction-verify && cargo build --release --locked)
export VERIFIER_PDFIUM_DIR=$PWD/vendor/pdfium/linux-x64
export REDACTION_VERIFY=$PWD/tools/redaction-verify/target/release/redaction-verify
python3 scripts/redaction-corpus/check.py --table /tmp/redaction/table.md /tmp/redaction
scripts/redaction-corpus/proofs.sh /tmp/redaction
```

A folder made this way is named `redaction`, not `redaction-outputs-<system>`, so the check of the
system name is skipped; the sandbox is still checked.

The values of the secrets are never printed: a case is named by its name, and the verifier names a
needle by its kind and the start of its digest.
