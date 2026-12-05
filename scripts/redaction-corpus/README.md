# The redaction corpus

The corpus is a set of PDF files, each with a secret in one of the places where a PDF can keep one,
and the marks a person would make to redact it. The redaction chain of the app runs every file, and
tools that are not PDFium judge what it saved. It runs in CI on every pull request (the jobs
"Redaction outputs" in `.github/workflows/ci.yml`).

| Part | What it does |
|---|---|
| `crates/testkit/src/redact.rs` | Makes the files, byte by byte, and the marks of each (the texts that must be gone, the regions and their fill colour, whether the document data is scrubbed). `cargo run -p partridge-testkit --bin make-pdf -- redaction-corpus DIR` writes them out. |
| `crates/engine-client/examples/redact_batch.rs` | The chain: opens each file in the real engine in its sandbox, redacts it, saves it with the save path of the app (a new file, checked by a second sandboxed engine), and writes the saved file, the spec of the verifier and `results.tsv`. |
| `manifest.tsv` | Every case, and what the chain must give for it in each mode. |
| `check.py` | The judge: the redaction verifier (`tools/redaction-verify`), `qpdf --check`, and pdfminer.six and `pdftotext` as two more readers of text, on every saved file, against the manifest. Writes a table of the results. |
| `proofs.sh` | Shows on spoiled copies of a folder that the check fails when it must. |
| `tools/redaction-verify/Dockerfile` | The image with the pinned tools: qpdf, Poppler, pdfminer.six and the Rust toolchain. |

## The cases

Two classes:

- **own**: the app's own test files (plain pages, pages of other sizes, turned and cropped pages,
  the standard fonts, right-to-left text), each with a mark over a blank corner and a text that is not
  in the file. The chain must give a file that the verifier can check and finds clean.
- **corpus**: the hiding places of the spike of the redaction work and the hard cases of its review.
  Text: one run, inside a longer run, kerned pieces of a `TJ`, letter by letter from the right, two-byte
  glyph codes of a subset font with `ToUnicode`, `/ActualText`, invisible OCR text over a scan, white,
  clipped by `W`, turned 90 and 45 degrees, a Type 3 font (also shared by two pages), horizontal and
  vertical CJK, Arabic in visual order, an embedded TrueType font, a hidden optional content group,
  a form XObject (drawn once, drawn three times with one placement marked, clipped by its `/BBox`).
  Pages: `/Rotate`, a CropBox that does not start at zero, `/UserUnit`, a page of 14 400 points.
  Annotations and fields: FreeText, a note with rich text and a pop-up, a link address, another
  appearance state, a text field's value and default with and without an appearance, the options
  of a combo box. Document data: Info, XMP of the catalog and of an image, `PieceInfo`, a
  thumbnail, a bookmark, an attachment and its description, `/Alt` and `/ActualText` of the
  structure tree, a named destination. Structure: an older revision, objects that nothing uses (in
  the body and in an update), a linearization dictionary, encryption. Images: two colours with one
  half marked, a soft mask, a stencil mask, an inline image, JPEG, CCITT, a mirrored and an
  upside-down placement, an image inside a form and inside a tiling pattern.

Most hiding places come with streams as they are and compressed; some also with object streams and
with an incremental update after them (an older revision). Not in the corpus yet: JBIG2 and JPX
images (the kit has no encoder for them) and a fully linearized file with hint tables.

## Modes and expectations

The chain runs in one mode, which `run.txt` names:

- **passthrough** (now): there is no redaction engine yet, so the chain opens and saves each file as
  it is. PDFium's save writes the whole file again, which drops an older revision and objects that
  nothing uses, and keeps everything else. So every hiding place but those must still hold its
  secret, and the verifier must say so.
- **redact** (from the step that adds the redaction request to the engine): the chain sends the marks
  to the engine before the save.

`manifest.tsv` gives for each case and mode one of:

| Expectation | The run fails when | Counted and listed |
|---|---|---|
| `clean` | the verifier gives exit 1 or 2, a reader other than the verifier still finds a text of the spec, a reader fails, or the chain did not save the file | |
| `leak` | the verifier gives exit 0 (a clean verdict on a file that still holds its secret) | exit 2, with the reason the verifier gives; a failure of the chain |
| `gone` | the verifier gives exit 1, another reader still finds the text, or a reader fails | exit 2; a failure of the chain |
| `refuse` | the chain saved the file | |

For every saved file `qpdf --check` must pass without a warning, and the verifier must finish (exit
0, 1 or 2). A file of class own fails the run on any exit 2 or failure of the chain. A missing tool,
or a tool of another version than the image pins (`REDACTION_TOOL_VERSIONS`), fails the run before
anything is checked.

When the redaction engine can redact, its step changes the mode of `redact_batch.rs` and the check
holds the outputs to the `redact` column; the step adds the differential rule of the plan then (the
self-check of the engine never says clean where the verifier gives exit 1), because the self-check
does not exist before it.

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

The values of the secrets are never printed: a case is named by its name, and the verifier names a
needle by its kind and the start of its digest.
