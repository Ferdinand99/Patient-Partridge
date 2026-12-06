# Redaction: removing hidden data

A PDF keeps more than its pages: document properties, XMP metadata, bookmarks, a structure tree
with alternative texts, thumbnails, the private data of the program that made it, attached files,
scripts, named destinations, the values of form fields, comments with their authors, earlier
versions of the file. "Remove hidden data" takes such data out of a document. It is the first part
of redaction in Patient Partridge; marking and removing content on the pages comes next (see the
[Roadmap](../README.md#roadmap)).

This page says what is removed, how, what is never removed, and how the result is checked. The
limits are also in [known-limits.md](known-limits.md#removing-hidden-data).

## Using it

**Remove hidden data…** in the menu opens a box that lists every kind of data with how many of it the
document holds. Some kinds are always removed (they are ticked and fixed); the person chooses the
rest. The document data and the structure are ticked to begin with; the form, the signatures and
what comments say are not. **Remove** takes the ticked kinds out of the document in the engine.
The pages look the same. The document then counts as changed, and Undo cannot bring what was
removed back (the steps before the removal are gone). Saving writes the file; every save of the
document from then on is checked first (below), and a file that does not pass is not written.

## What is removed

| Kind | What goes |
|---|---|
| Document properties | `/Info` of the trailer. |
| XMP metadata | `/Metadata` of the catalog and of every page, image, font and form. |
| Bookmarks | `/Outlines`. |
| Tags and structure | `/StructTreeRoot` (with its `/Alt`, `/ActualText` and `/E`), `/MarkInfo`, `/StructParents`, `/StructParent`, the marked content of content streams (`BMC`, `BDC`, `EMC`, `MP`, `DP` with their properties), and the marked-content properties of resources that are not optional content. |
| Named destinations | `/Dests` of the catalog and the `/Dests` tree of `/Names`. A link, a bookmark or a go-to action that names a destination is given the place it names; one whose name is not there loses its destination. |
| Page labels | `/PageLabels`. |
| Article threads | `/Threads`, the beads (`/B`) of the pages, thread actions. |
| Page thumbnails (always) | `/Thumb`. |
| Private data of other programs (always) | `/PieceInfo` (which can hold the whole Illustrator file), `/SpiderInfo`, `/SeparationInfo`, `/OPI`, `/Alternates`, the web capture trees of `/Names`. |
| Attached files (always) | `/EmbeddedFiles`, `/EF`, `/AF`, `/RF`, `/Collection`, file attachment annotations, embedded go-to actions. |
| Scripts and actions that run by themselves (always) | JavaScript (`/JavaScript` of `/Names`, `/JS`, JavaScript actions), `/OpenAction`, every `/AA`, launch and import actions, actions of kinds the check does not read, `/XFA`, named appearances and templates. |
| Multimedia (always) | 3D, rich media, sound, movie and screen annotations, their actions, and the keys of their data. |
| Earlier versions (always) | Every revision but the last, objects nothing uses, a cross-reference stream left from the input, trailer keys other than `/Size`, `/Root`, `/Info` and `/ID` (LibreOffice's `/DocChecksum`), and what any rewrite makes void: `/Perms`, `/DSS`, `/Legal`. |
| Authors and dates of comments | `/T`, `/CreationDate` and `/M` of annotations (not the name `/T` of a form field). |
| Text of comments | `/Contents` and `/Subj` of annotations. |
| Pop-up notes | Pop-up annotations and the `/Popup` that names them. |
| Formatted text | `/RC` of annotations and `/RV` of fields. |
| Values of form fields | `/V`, `/DV`, `/RV` and `/I` of fields, the export values (`/Opt`) of check boxes and radio buttons, the appearance of text and choice fields (it shows the value), and the on state of check boxes and radio buttons (set to off). |
| Signature fields | Signature fields, their widgets and their signatures, and `/SigFlags`. |
| The whole form | `/AcroForm`, every field and every widget, and so what the fields show. |

The kinds marked *always* are removed whatever is ticked: a file that keeps one of them is outside
the shape the check reads (below), so it could not be saved.

## What is never removed: hidden layers

Optional content groups that are off when the document opens (hidden layers) can hold anything.
`/OCProperties` is never removed: without it every layer is shown, so the hidden content would
appear. The box and the result name the pages that draw something in a hidden layer instead (a page
is named when its resources, its forms or its annotations name such a layer). Making those pages
flat (an image of the page as it is shown) is what takes the hidden content out; that is part of the
redaction of pages, which comes next.

## How it is done

The removal is one full rewrite of the document, done by the engine in its sandbox
(`crates/engine/src/scrub`). It never appends an update to the file: an update would leave what was
removed in the revision before it. The engine writes the document out (PDFium's own full rewrite),
reads every object that the document uses, takes the chosen kinds out of each by what the
dictionary is (a page, an annotation, a form field, an action, the catalog: `/T` is the author of a
comment and the name of a field, `/Contents` the text of a comment and the content of a page), and
writes the result anew: one revision, one classic cross-reference table, objects numbered from 1,
nothing that nothing uses, every stream with its filters undone and Flate alone put on (the data of
an image codec stays as it is, and a JPEG loses its application segments and comments), the content
streams without comments, the content of a page in one stream. The result is loaded as the
document, and every later save of it goes through the same rewrite with the same kinds taken out,
whatever changed in between (PDFium adds its own mark to annotations it draws, and that goes too).

The marked content of the structure is taken out of the content streams by this writer, not with
PDFium's `FPDFPageObj_RemoveMark`: removing marks through PDFium means PDFium writes every page's
content again from its objects, which loses what it does not model. The writer removes the
operators and their operands and keeps everything else byte for byte; the operators of optional
content (`/OC ... BDC` and its `EMC`) stay.

It fails closed. Anything it cannot read (an object, a stream, a filter, a cross-reference table, a
reference to a generation the object does not have) refuses the whole removal: it is never done
half way. An encrypted document is refused. The result is held to the canonical profile (below)
before it is used; a document that would still be outside it (an image in JPEG 2000, JBIG2 or
CCITT, a stencil mask with a decode array, an unapplied redaction annotation of another program)
is refused with nothing removed.

## How it is checked

- **In the app, at every save.** The kinds removed are held for the document until it is closed.
  Every save writes the new file next to the old one, and a fresh sandboxed engine checks it before
  it is put in place (step 4b of the save): the file must be inside the canonical profile, and none
  of the removed kinds may be there. Anything else, a finding or a file that could not be checked,
  and the file is not written.
- **The canonical profile** (`crates/pdftext/src/canon.rs`) is an allowlist of the shape the engine
  writes, shared by the in-app check and the verifier, so that both read a file alike.
- **In CI.** The redaction corpus runs through the chain on Linux, Windows and macOS in the mode
  `scrub` (next to `passthrough`), and the outputs are judged on Linux by the verifier
  (`redaction-verify` with `scrubbed`, exit 0), `qpdf --check`, pdfminer.six and Poppler's
  `pdftotext` (see [scripts/redaction-corpus/README.md](../scripts/redaction-corpus/README.md)).
- **Tests.** Each kind is removed in a file in the clear, with compressed streams, with an older
  revision and with object streams; ordinary documents of LibreOffice, Chromium, ReportLab,
  Ghostscript, Cairo, TeX and others are inside the profile once scrubbed; and the fuzz target
  `scrub` holds the rewrite to the profile, to the check and to giving the same bytes a second time
  (see [fuzzing.md](fuzzing.md)).
