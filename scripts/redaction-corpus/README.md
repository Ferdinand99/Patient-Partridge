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
file: the region says what must go, and `<name>.keep.tsv` says what must not: texts that must still
be on a page, and images (by the hash of their samples) that must still be in the file. Today the
image check sees only that the image is still there, not where it is drawn; a check of the drawing
outside the regions comes with the redaction request.

The glyph-code fonts of the corpus (two-byte codes, the ligature, CJK, Arabic) carry a font
program, the signature font of the app (SIL Open Font License 1.1), so that every reader can draw
those pages: without a program Poppler refuses to draw a page with glyph codes, and the verifier
could not check it after any redaction. The glyphs drawn are not the letters; the text comes from
`ToUnicode`.

## Modes and expectations

The chain runs in a mode (`redact_batch --mode`), which `run.txt` names:

- **passthrough**: the chain opens and saves each file as it is. PDFium's save writes the whole file
  again, which drops an older revision and objects that nothing uses, and keeps everything else. So
  every hiding place but those must still hold its secret, and the verifier must find it where it
  is. This is the one run that shows that the verifier sees each hiding place, so CI keeps it for
  good.
- **scrub**: the chain removes the hidden data of each file before the save (`Redact(Scrub)` with the
  places of the verifier's `scrubbed` and the defaults of the dialog, see
  [docs/redaction.md](../../docs/redaction.md)) and saves it the way the app saves it then, through
  the self-check of the save (`save_as_checked`). The spec is the scrub (`scrubbed`, which also
  forbids `/Dests`, `/PageLabels` and `/Threads`, and `scrubbed_places` with multimedia, checked by
  what each dictionary is) and the needles of the document data (metadata, bookmarks, attachments:
  `Marks::scrub_marks`); text, field values,
  images and regions are left to the redaction of pages. So every file the engine scrubs must be
  clean (exit 0, inside the canonical profile, nothing of the scrub left, and no other reader finds
  a text of the spec), and a file it refuses (encrypted, or holding what the check cannot read) is
  `refuse`. The column `scrub` of the manifest says which.
- **flatten**: the chain makes every page flat (`Redact(Flatten)` at 150 dpi in colour, with the
  regions of the case burned into the images, see
  [docs/redaction.md](../../docs/redaction.md#making-pages-flat)), then removes the hidden data as
  in `scrub`, and saves through the self-check of the save. The pages' own images and annotations
  go with the pages, so a file that the scrub alone refuses for what its pages hold (an image in
  JPEG 2000, JBIG2 or CCITT, a stencil mask, an unapplied redaction annotation) is saved here. The spec is every needle and region of the case and the scrub
  (`Marks::flatten_marks`): a page made flat holds nothing of its own, so every file must be clean
  (exit 0), and the texts that must stay in the other modes are not looked for. A file the engine
  refuses to scrub or to make flat is `refuse`. The column `flatten` of the manifest says which.
- **redact**: the regions of the case and the hits of a search for its texts are redacted with marks
  of kind partial (of a run of text the engine can split, only the glyphs a region meets go; what
  stays of the run is written again where it was, and the texts a case names to stay are looked
  for; everything else a region meets goes whole), pages the engine refuses made flat, then the
  hidden data removed and the file saved with its self-check. A plan that does not apply is
  `refuse`. With `--kind objects` the marks are of whole objects instead (what the window does with
  "Only what lies under the marks" off): everything a region meets goes whole, and the texts a case marks
  `keep-whole` (they share the run of the secret) are not looked for. CI runs this mode with each
  kind of mark (folders `redact` and `redact-objects`) next to the passthrough run; the check judges
  each folder by the mode and the kind in its `run.txt`.

`manifest.tsv` gives for each case and mode one of:

| Expectation | The run fails when | Counted and listed |
|---|---|---|
| `clean` | the verifier gives exit 1 or 2, a reader other than the verifier still finds a text of the spec, a reader fails, or the chain did not save the file | |
| `leak` | the verifier gives exit 0 (a clean verdict on a file that still holds its secret), or exit 1 without the findings that the column `finding` names | exit 2, with the reason the verifier gives |
| `gone` | the verifier gives exit 1, another reader still finds the text, or a reader fails | exit 2 |
| `outside` | the verifier gives exit 1 or exit 0, another reader finds a text of the spec, the verifier reports a problem that the case does not name (`problem:` in the column `finding`, `scrub-problem:` for the mode scrub), or a named problem is missing | exit 2 with only the named problems: the file holds what the canonical profile leaves out (own-features in passthrough, a requirement of the scrub), or what the verifier cannot draw (page-giant: a page too large to render) or follow (image-in-pattern: an image drawn through a tiling pattern), where failing closed is right |
| `refuse` | the chain saved the file | |

The column `finding` pins what the verifier must report while a case leaks: each needle of the
spec, in the place where the case hides it (`text#0@/ActualText`), or the rule of the case
(`rule:soft mask inside a redaction region is not blank`). Passthrough is the one time the corpus
can show that the verifier sees each hiding place; once the engine redacts, a verifier that has
gone blind to one would give a clean verdict. The header of the manifest describes the syntax.

A case marked `keep` must have its keep file, and no keep text may be empty. A case marked
`keep-whole` too keeps its texts only with marks of kind partial: marks of whole objects take them
with the run of the secret, so the mode redact with `--kind objects` does not look for them.

For every case: the input must pass `qpdf --check` without a warning, unless the manifest marks it
damaged (then it must not pass). A failure of the chain fails the run, unless the manifest says
`may-fail:` with the reason; such a failure is listed under "chain failed". For every saved file
`qpdf --check` must pass without a warning, the verifier must finish (exit 0, 1 or 2), and the texts
that must stay must be on their pages. The engine of each system must report its sandbox: Linux
`seccomp+landlock+empty-root`, Windows `restricted-token+low-integrity+job+mitigations+appcontainer+no-privileges+no-network+own-desktop`,
macOS `seatbelt`. A missing tool, or a tool of another version than the image pins
(`REDACTION_TOOL_VERSIONS`), fails the run before anything is checked; so does a missing folder of
outputs, and a folder whose `run.txt` names another system than its name.

An exit 2 must name its problems: an exit 2 without a `PROBLEM` line (a crash or a usage error of
the verifier) fails the run, and for an `outside` case every `problem:` of the manifest must appear
among them.

**The self-check of the engine.** The chain gives every saved file to the engine's own self-check
(`Redact(Check)`, see `crates/engine/src/selfcheck`) with the marks of the case, in a fresh
sandboxed engine, and writes its verdict into the sixth column of `results.tsv` (`clean`, `found`
with the kinds and counts, `unchecked` with the reason, or `failed`). The check holds it to the
differential rule of the plan: the self-check never says `clean` where the verifier gives exit 1. A
saved file without a verdict, and a self-check that failed, fail the run. The table counts the
verdicts against the exits of the verifier; on Linux in passthrough (205 cases) it is
`clean/0: 12, found/1: 189, found/2: 3, unchecked/2: 1`: the self-check is clean exactly on the
app's own files and the four whose secret the rewrite removes, finds every leak the verifier finds,
and holds every file to the same canonical profile as the verifier (`own-features`, which has an
attachment and a Launch action, is outside it for both).

Ten cases hold the places that the first version of the self-check did not read (the probes of its
review): a JPEG comment behind Flate (`image-jpeg-comment`), rich text split by tags
(`annot-rich-text-tags`), the glyph names of `/Differences` in a font nothing uses
(`font-differences-unused`), an appearance in glyph codes of a subset font
(`annot-appearance-glyph-codes`), WinAnsi text in a form nothing draws (`form-winansi-undrawn`), a
widget value without `/FT` (`field-widget-without-ft`), XFA data with a character reference
(`doc-xfa-reference`), XMP with filter parameters by reference (`filter-parms-by-reference`), the
name in compatibility forms that NFKC folds (`text-compatibility`), and a Launch action with a file
attachment annotation under a scrub (`doc-launch-attachment`). Three more come from the second
review: an appearance stream without `/Subtype` (`annot-appearance-without-subtype`), and
ToUnicode maps whose code space is not the one of their font, in a simple font
(`annot-appearance-simple-font-map`) and in Identity-H (`annot-appearance-identity-map`). Three
come from the third review: a ToUnicode map that has the first letter only
(`annot-appearance-partial-map`) or empty destinations for the other codes
(`annot-appearance-empty-map-entries`), whose text readers take from the encoding code by code,
and letters drawn right to left by the offsets of one TJ (`text-tj-reversed`).

The structural probes (objects in object streams, duplicate object numbers, a length that swallows
an object, a header glued to `endobj`, objects inside strings or stream data, an indirect
`/Length`, a `stream` keyword with odd white space) cannot be corpus cases: the full rewrite of the
passthrough chain writes every file anew, so the saved file no longer has them. They are tests of
the engine (`crates/engine/tests/selfcheck_probes.rs`, `selfcheck_rereview_probes.rs` and the unit
tests of the self-check), and the canonical profile keeps every such file from being called
clean.

CI runs the chain in passthrough, in scrub and in flatten on every system, each into a folder of its
own (`redaction-outputs-<system>/<mode>`), and asks the check for all three runs (`--require-mode
passthrough --require-mode scrub --require-mode flatten`): a folder of each system in each mode
must be there, or the run fails before anything is checked. `proofs.sh` checks that CI does all
three, and on copies of the scrub and flatten folders that a file that still holds what the scrub
removes, a page that was not made flat, and a refusal where a saved file is wanted, fail the run.

When the redaction engine can redact, the `redact` run holds the outputs to the `redact` column
and saves through the self-check of the save itself (`save_as_checked`), which refuses a file it
does not call clean. The other cross-checks of the plan (`pdfimages -list` and `-all`,
`pdffonts`, `qpdf --json` and `--qdf` as checks of their own, and the damage outside the regions
measured as a difference of the drawing) come with the redaction request too: before it there is
nothing redacted to compare.

## Running it

In CI, Linux, Windows and macOS each run the chain in every mode (the mode redact with each kind of
mark) and keep their outputs as artifacts (`redaction-outputs-<system>`, a folder per run); the
Linux job checks them all in the image and uploads the table
and the reports of every file (`redaction-check`). To run it yourself, on Linux or in a container
of `tools/redaction-verify/Dockerfile`:

```sh
node scripts/fetch-pdfium.mjs
cargo build -p partridge-engine
for mode in passthrough scrub flatten; do
  cargo run -p partridge-engine-client --example redact_batch -- --mode $mode \
    --engine target/debug/partridge-engine --pdfium-dir vendor/pdfium/linux-x64 --out /tmp/redaction/$mode
done
(cd tools/redaction-verify && cargo build --release --locked)
export VERIFIER_PDFIUM_DIR=$PWD/vendor/pdfium/linux-x64
export REDACTION_VERIFY=$PWD/tools/redaction-verify/target/release/redaction-verify
python3 scripts/redaction-corpus/check.py --table /tmp/redaction/table.md /tmp/redaction/passthrough   /tmp/redaction/scrub /tmp/redaction/flatten
scripts/redaction-corpus/proofs.sh /tmp/redaction/passthrough /tmp/redaction/scrub /tmp/redaction/flatten
```

A folder made this way is named `redaction`, not `redaction-outputs-<system>`, so the check of the
system name is skipped; the sandbox is still checked.

The values of the secrets are never printed: a case is named by its name, and the verifier names a
needle by its kind and the start of its digest.
