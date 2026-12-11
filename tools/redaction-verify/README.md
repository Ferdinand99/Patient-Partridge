# redaction-verify

An independent check that redacted content is gone from a saved PDF. It is a test and CI tool: it
takes the saved file and a list of things that must not be in it, and looks for them everywhere a
PDF can keep a copy. The main program uses no PDF library. The x-ray copy of the regions (below) is
drawn with Poppler, and with PDFium as an extra signal in a helper process. Exit status 0 needs
Poppler.

The tool runs only in tests, in CI and on corpus runs. It is not part of the app and does not ship
with it. Its reading of PDF objects, streams, content and text through fonts, the roles of streams, the
canonical profile (below), and the folded form
in which texts are compared (NFKC, case folding, invisible characters), live in `crates/pdftext`, a
pure Rust crate with no I/O that the engine's self-check uses too, so that the two judges read and
compare text alike.

```
redaction-verify --spec spec.json file.pdf
redaction-verify --text "secret phrase" --region 1:72,400,122,450:0:000000 file.pdf
```

Exit status: 0 clean, 1 a leak was found, 2 the check could not be done. A tool that is missing or
fails, a file that qpdf cannot read, a stream or font that cannot be read, content that the check
does not fully understand: each is a problem, and a report with a problem is never clean. A leak
that is found as well gives exit status 1. Needle values are never printed (a hit names the kind,
the position and the start of a digest) unless `--show-values` is given.

Exit status 0 is only for a file inside the **canonical profile**: the shape of a file that the
redaction engine writes (a full rewrite by PDFium). Every other file is "could not check" at best,
whatever the layers find; see "The canonical profile" below.

## The canonical profile

The tool judges the output of the redaction engine in tests, CI and corpus runs, not any PDF. The
engine saves with PDFium's full rewrite (`FPDF_SaveAsCopy`, no flags), so its files have one shape,
and the profile is an allowlist of that shape (`crates/pdftext/src/canon.rs`, shared with the
engine's self-check). Every structure of the file must be on it; anything else is a problem (exit
status 2, or 1 when a leak is found as well), also when it is harmless. The tests make files with PDFium itself, with the calls of the engine's save path, and
hold them to the profile (`tests/canon.rs`).

- **The file.** The header, then the objects one after the other with only white space between them
  (no comment, no stray byte, no control byte outside a string), one classic cross-reference table
  that gives each object at the offset where it is, one trailer with `/Size`, `/Root`, `/Info` and
  `/ID` only (PDFium always writes `/ID`), one `startxref` that points at the table, one `%%EOF`,
  and only white space after it. Every object number once, with generation 0, and every reference
  with generation 0 (qpdf and Poppler take a reference whose generation is not the object's for
  null, PDFium ignores the generation). Every dictionary names each key once: PDFium and qpdf read
  the last of two, Poppler the first in a large dictionary, and the parser of the tool reads the
  last, as the viewers do. Every `#` in a name is followed by two hex digits (PDFium reads the two
  characters after it whatever they are, qpdf and Poppler keep the bytes). A reference to an object
  that the file does not have is null, as the specification says: it is allowed where a key may be
  null (an unused entry of the resources, say) and "could not check" where something must be there
  (a content stream, a `Do` of it, a page, the catalog). No object that nothing refers to, also not
  the cross-reference stream of an input that had one, which PDFium keeps as an object of its own:
  its entries are bytes that no role explains, and they give the sizes of the objects of the input
  (an engine requirement: the engine must not write it). Object streams, a cross-reference stream
  as the table, an incremental update, encryption: outside.
- **Streams.** `/Length` is a direct integer of the stream's own dictionary, read with the parser of
  objects, and `endstream` follows that many bytes. The scans of the other layers, which find
  streams and objects by their keywords, must find exactly these, with the same filters. Filters:
  none, Flate (with a PNG or TIFF predictor of 8 bits or none), and DCT for an image. Flate data ends
  where the stream ends.
- **Structure.** Every stream must have a role that the walk from the trailer gives it (content,
  forms and appearances, images, fonts and their programs and maps, functions, ICC profiles, XMP
  metadata). The dictionaries that the walk enters (the catalog, the page tree, pages, resources,
  graphics states and soft masks, patterns, shadings of types 1 to 3, functions of types 2 and 3,
  colour spaces, annotations of the common subtypes, form fields, actions that go to a page, a URI,
  a named action or a form action, the output intents of PDF/A and PDF/X) are checked against the
  list of keys of their role. The dictionaries of document data that the walk does not enter (the
  Info dictionary, the outline, the structure tree, destinations, page labels, viewer preferences,
  optional content, marked-content properties) are not checked against a list of keys; they may
  hold no stream, and the needle layers read their strings and names. Attachments, related files,
  associated files, 3D and rich media, collections, JavaScript (a name tree, an action, `/JS`), XFA,
  page thumbnails, private data of applications (`/PieceInfo`), alternate images, a document
  security store: outside, wherever they are.
- **Content.** Every content stream (pages, forms, appearances, tiling patterns, Type 3 glyphs)
  holds operators of the specification with the operands that it gives, no compatibility section
  (`BX`/`EX`) and no comment (the inline property lists of marked content, `/P <</MCID 0>> BDC`,
  are dictionaries, not comments; a tagged page is inside), and its dictionaries name each key once
  and hold no reference, and can be read (one that cannot is read by each reader in its own way).
  Every resource that it names is in the resources that it is drawn with, and a form, pattern,
  appearance or Type 3 font that names a resource has `/Resources` of its own: one that has none
  takes the resources of whoever draws it, so one operator could draw another object in each place.
- **Images.** 8 bits per component in `DeviceGray`, `DeviceRGB`, an ICC profile of 1 or 3
  components, or the ramp of grays that PDFium writes for a gray image whose samples were set
  (`[/Indexed /DeviceRGB 255 ...]` whose entry `i` is the gray `i`, compared as gray); a bilevel
  scan of 1 bit in `DeviceGray`, stored with no filter or Flate (its samples are compared with the
  fill, which must be black or white; JBIG2 and CCITT are outside: they are not decoded, and JBIG2
  can share the shapes of glyphs between pages); or a stencil mask of 1 bit. No `/Decode`, no
  colour key mask; a soft mask is an 8-bit gray image itself. The
  data is exactly as long as the samples. A JPEG holds the segments of the picture only: no EXIF,
  ICC or other application segment (an EXIF segment can hold a thumbnail of the picture), no
  comment, nothing after its end. An inline image is 8-bit gray or RGB (or a stencil), with no
  filter or Flate, its data is as long as the samples, and its dictionary has no key twice (also
  not a key and its abbreviation, such as `/W` and `/Width`), no bad `#` escape and no reference.
- **Data.** No decoded stream, no string of an object and no string of a content stream holds
  another file: a PDF, a zip archive, 7-Zip, RAR or xz by their signatures, or zlib or gzip data
  (tried at every header that could start it, and counted only when it decodes to its end with a
  correct checksum). None holds the syntax of a file (`N G obj`, `endobj`, `stream` after a
  dictionary, `endstream`, a cross-reference table, a trailer, `startxref`, `%%EOF`), which the
  scans of the other layers would take for a part of this one; every keyword is looked for, and
  the one exception is a single `%%EOF` at the very end of a character map (an embedded CMap file
  ends so). XMP holds no thumbnail.

What PDFium's full rewrite leaves that is inside the profile, as the tests show: resources that a
page inherits from the page tree; a gray image that the engine blanked, written as the ramp of
grays; a JPEG that the engine blanked, written again with Flate; the Info dictionary, XMP, an
outline, links and forms of the input. What it leaves that is outside, and what the engine must
therefore not write: the cross-reference stream of an input that had one (above), a
Flate-compressed XMP stream (PDFium drops its `/Filter`), comments in the content of pages that it
does not make again, and trailer keys that it copies from the input.

## What it looks at

| layer       | what is searched                                                                  |
|-------------|-----------------------------------------------------------------------------------|
| `raw`       | the bytes of the file as written                                                  |
| `qdf`       | a copy that qpdf has normalised: streams decompressed, object streams opened      |
| `carve`     | every stream found by scanning the bytes (old revisions, orphans, object streams, attached files) |
| `decode`    | the text that every content stream shows, read through the fonts of the file      |
| `text`      | what Poppler `pdftotext` reads from the pages                                     |
| `structure` | the decoded strings, names and keys of the document, XMP, and forbidden keys      |
| `images`    | hashes of every image, and the redacted regions (samples, renders, text positions)|
| `fonts`     | traces of removed text that stay in a subset font (only with `--fonts`)           |

`decode` reads each content stream in the order of the stream and in the order of the page (lines
from the top, then from the left), so words that were drawn in another order than they are read are
found. A word hyphenated at the end of a line is found too. `decode` also compares the names of the
content (marked-content tags, property and resource names) and the names, keys and strings of its
dictionaries (`/ActualText`, `/Alt` of marked content) as text.

The layers that compare text (`decode`, `text`, `structure`, and the markup of `/RC` and XMP)
compare the needle and the text in the same normalised form, on both sides: a language code of a
UTF-16 text string (between two escape characters) taken out, and read as it is; invisible
characters taken out (the format characters of Unicode such as the soft hyphen, the zero-width
space and joiners, bidirectional marks and the byte order mark, variation selectors and the other
default-ignorable code points, and control characters other than white space); then NFKC and case
folding. Each is compared with white space folded and with white space (and a hyphen between two
letters) taken out. Values that may be a URI (any string or name of the structure: `/URI`, file
specifications, the targets of `Launch`, `GoToR` and `SubmitForm`; the attributes of XMP such as
`rdf:resource`; and text that `pdftotext` reads) are compared also with their percent escapes
undone (again until nothing changes, at most three times; bytes that are not UTF-8 are read as
UTF-8 with those bytes replaced, as Latin-1 and as PDFDocEncoding) and with `+` read as a space,
which covers the query of a URL and a `mailto:` address. Names (field names, the names of optional
content, font names, the names, keys and strings in content) and strings that qpdf does not take
for text are read with their `#xx` escapes undone, in Latin-1, in PDFDocEncoding (as PDFium reads a
name as text), in UTF-8 and in UTF-16; glyph names of `/Differences` are read as the characters
they stand for. A name with a `#` that is not followed by two hex digits is outside the canonical
profile (PDFium reads it otherwise than qpdf and Poppler). The byte layers (`raw`, `qdf`, `carve`)
look for the bytes of the needle in each encoding, as they are.

A spec with a region needs the `images` layer: a run that leaves it out (`--only`, `--skip`) has not
checked the region, and is "could not check".

A stream ends where its `/Length` says, when `endstream` follows there, as every reader takes it,
whatever the stream holds (the bytes `endstream` in a comment, say). The `/Length` is the key of the
stream's own dictionary, read with the parser of objects: a `/Length` inside a string or a nested
dictionary is no key of the stream. A stream without a `/Length` that can be read, or whose
`/Length` does not end at `endstream`, is read by each reader in its own way: that is "could not
check". (Inside the canonical profile `/Length` is a direct number besides.)

Attached files (`/Type /EmbeddedFile`, or a stream that an `/EF` dictionary names) are carved by
what the structure says, whatever keys they have: a PDF is opened and its streams carved in turn
(up to 8 files deep), and plain text is searched as it is, so that a needle in them is found (a
leak). An attachment nested deeper, an encrypted PDF, and anything else (a zip archive such as an
office document, other compressed or binary data, text in UTF-16) are "could not check" there,
unless the spec forbids `/EmbeddedFiles` (as a scrub does), which makes the attachment a leak of the
`structure` layer. A file with an attachment, a related file or any of the other containers is
outside the canonical profile in any case: with nothing found it is "could not check", never clean.

## Time limits

Every call of qpdf, Poppler and the PDFium helper has a time limit, and all the calls for one file
share a budget.

| setting | environment variable | flag | default |
|---|---|---|---|
| one call | `VERIFIER_TOOL_TIMEOUT` (seconds) | `--tool-timeout SECS` | 120 s |
| all calls for the file | `VERIFIER_FILE_BUDGET` (seconds) | `--file-budget SECS` | 900 s |
| the walk over the content of a region page | | `--walk-steps N`, `--walk-budget SECS` | 100 000 000 steps, 120 s |

A flag wins over the variable. A call that runs over, or that is still running when the budget is
used up, is killed together with everything it started, and the run ends with exit status 2 and a
message that names the tool and the setting. On Unix the tool runs in a process group of its own,
and the group is killed, also after a normal end. On Windows a job object holds the tool and all
its descendants, and ends them on a timeout and after a normal end. A process that starts a session
of its own on Unix (`setsid`) is out of reach. That holds even when another layer has found a leak:
the file was not fully checked, so no report is given. A value must be a number above 0 (a fraction
is allowed). In the library, `Options::tool_timeout` and `Options::file_budget` carry the same
settings.

## Regions

A region (`{"page": 1, "rect": [x0, y0, x1, y1], "fill": "#000000"}`) is a rectangle of the page,
in its default user space, that was redacted. Its numbers are units of that space, as the content
of the page has them, also on a page with a `/UserUnit` other than 1 (which only says how large a
unit is); a render or text positions that a tool gives at the size in points are placed by that
size. A region is checked where it lies on the page as a reader shows it: it is cut to the crop
box within the media box (the media box when there is no crop box of four numbers), as the
redaction engine and its own check cut it (the three read the box with the same code,
`partridge_pdftext::canon::page_box`); a region with nothing on the page stays as it is (and is
"could not check", as no pixel of it is left to look at). A region on a page with no media box of
four numbers with an area, or with a crop box that does not meet it, is "could not check": readers
show such a page each their own way (PDFium as a US Letter page, or not at all), so the region has
no one place. The engine refuses to redact such a page.
A page-sized image (a scan, or a page made flat) then holds the part of a region on the page.

**The contract.** Once the box that redacts is taken away, neither renderer draws anything inside
the region: not with the colours, clips, masks, transparency, render modes, optional content and
hidden annotations that the file has, and not with all of them taken away. No text that Poppler
extracts lies inside the region, whether it draws ink or not. Every sample of an image under the
region has the fill colour of the region (compared at the full depth of the sample), and its masks
are one value there; an image may stay under the region only like a page background (it holds the
whole region, with no clip or soft mask that cuts into it, it is not a stencil mask, and every run
of the operator that draws it draws that same image). No annotation lies over the region but a
widget with no text and no action. This is what the redaction engine must leave, and it is
stricter than "the page looks black there". And the file is inside the canonical profile.

Before the region is checked, the tool's own reading of the file is held against qpdf's and
Poppler's (see "The parser is not the judge" below). Then a region must pass five checks.

1. **The render.** The page as it is, drawn by Poppler (`pdftoppm`) at 144 dpi, is the fill colour
   inside the region (an edge of two device pixels is left out). With no fill named, it is one
   colour. This says that the box is there.
2. **The images.** Every image that is drawn over the region (in the page content, forms, every
   state of every annotation appearance, the icons of widgets, soft mask groups and Type 3 glyph
   procedures), also one that is turned, is decoded with its soft mask (`/SMask`) and its stencil
   mask (`/Mask`), and every sample whose square overlaps the region (less half a point at the
   edge, the edge that the x-ray render leaves out) must have the fill colour of the region (a
   gray image: the fill must be a gray, and its value). The masks must be one value there. A
   colour key mask is a function of the samples, which are checked anyway. Only samples in
   `DeviceGray` or `DeviceRGB` (or a JPEG, which decodes to gray or RGB), with no `/Decode` array
   that maps them elsewhere, can be compared with a colour: an image in another colour space under
   a region, and any image under a region that names no fill, is "could not check". A stencil mask
   (`/ImageMask`) paints the colour of the moment, which can be a pattern or a shading that draws a
   picture through it: a stencil mask that meets the region is "could not check", and it is ink in
   the x-ray copy. Samples of 16 bits are compared at their full depth (the fill `v` is `v * 257`);
   a sample of 16 bits that is no value of 8 bits cannot be compared, and that is "could not check"
   (16-bit images are outside the canonical profile anyway). PDFium's ramp of grays
   (`[/Indexed /DeviceRGB 255 ...]` whose entry `i` is the gray `i`) is compared as gray. An inline image
   is checked the same way when it has no filter and no mask. A JPEG is compared only in the blocks
   that lie wholly under the region (8 x 8 samples, 16 x 16 with subsampled colour, with the
   samples that take colour from a neighbour block), with a tolerance from the quantisation tables
   that its components use, capped at 12 levels of 255 (about libjpeg quality 15).
3. **The walk.** One interpreter walks the content of the page with a complete graphics state, and
   follows forms, soft mask groups, every state of every annotation appearance, the icons of
   widgets and the glyph procedures of Type 3 fonts. It finds the images and where they are drawn
   (check 2), the fills and strokes that carry nothing about a region (below), the shadings that
   can reach a region, the annotations that a viewer draws from their own entries or whose text a
   viewer shows, the glyphs shown on the page, and whatever is outside the strict profile (below).
4. **The x-ray render.** The tool writes an x-ray copy of the file in which nothing is left that
   could hide drawn content, and has Poppler and PDFium draw each region page of it at 144 dpi.
   Every pixel inside the region (less an edge of one pixel, half a point) must be white in both.
   A pixel that is not is a leak: something is drawn there.
5. **The text positions.** Poppler (`pdftotext -bbox`) reads each region page of the x-ray copy,
   and of the file as it is, and a word whose box overlaps the region (less the same half-point
   edge) is a leak, whatever the spec names. That holds for text that draws no ink: invisible text
   (render mode 3), white text, glyphs with empty outlines, text that a clip or the box of a form
   hides, text in the group of a soft mask. A word box is the union of the boxes of its glyphs
   (advance across, the ascent and descent of the font up and down); a turned or slanted word
   counts by the bounds of its box. Every word that Poppler reads on the page of the file must lie
   inside a word that it reads at the same place in the x-ray copy (which only adds to the page);
   one that does not means that the page the check looked at is not the page Poppler shows, and is
   "could not check". When pdftotext fails, reports an error, writes no page, or gives a word
   without a box, or a page of another size, the check is "could not check". This check sees what
   Poppler extracts: Poppler drops the small characters of a page (an advance under 3 points across
   and down) after the first 50 000, so a region page that shows more than 50 000 glyphs that may
   be that small (a glyph whose width is not known counts) is "could not check".

An annotation that is not a widget, lies over the region and has text that a viewer shows on a hover
or a click (`/Contents`, `/RC`, `/T`, `/Subj`, or a pop-up) is a leak, whatever its appearance draws
(FreeText, Text, Square and every other markup annotation). So is any annotation over the region
with an action that carries text (a URI, a script, a file or a URL, in `/A` or `/AA`), and a widget
over the region with text in its own or inherited `/V`, `/DV`, `/TU`, `/TM`, `/T`, `/Contents`, `/RC`,
`/RV` or `/Opt` (the options of a choice field, which a viewer lists when the field is opened), or a
caption of `/MK`; a name is text there too (PDFium reads a field name or value that is a name as
its text, `#xx` escapes undone), except the off state `/Off`. Any other annotation over the region
(a square with no text, a link that goes to a page, a widget with an action) is "could not check":
only a widget with no text and no action may lie over a region. The engine deletes every
annotation that meets a region.

### The parser is not the judge

The region check reads a copy of the file that qpdf wrote, through the tool's own parser, and
Poppler and PDFium draw a copy that this parser built. So before the regions are checked:

- every object that qpdf lists in its copy (`qpdf --show-xref`) must be one that the parser read, at
  the offset where qpdf put it, and the parser must read no object that qpdf does not list; an
  object that the parser cannot read (nested deeper than it reads, say) is never dropped in
  silence;
- every stream of the copy must end where its `/Length` says;
- the page tree must be read in full, and Poppler (`pdfinfo`) must count as many pages, with the same
  media box on each, in the same order; a `/Contents` entry that names no stream is a problem;
- qpdf must not have had to repair the file to write its copy (exit status 3: a page tree that
  Poppler reads another way, say);
- the file must have one revision: the regions are checked on the pages of the last one, and an
  earlier revision is a cut of the file away (more than one `%%EOF`, `startxref`, trailer, a
  cross-reference stream where there is no trailer, or a `/Prev`). The engine's redaction writes the
  whole file again, so its outputs have one. Old content kept inside one revision (an object
  number that the file holds twice, an object that nothing uses) is outside the canonical profile.

Any of these that fails is "could not check". The text positions of the file as it is (check 5)
need no parser of the tool at all.

### The x-ray copy

It is written by the tool's own code from the objects of the qpdf-normalised file, never by PDFium.
Every content stream that a page, form, annotation appearance, pattern or Type 3 glyph can draw is
rewritten operator by operator:

- the text render modes 3 and 7 (invisible) become 0, and 4 to 6 lose their clip;
- the clip operators `W` and `W*` are dropped;
- every colour becomes black, in any colour space, a pattern colour too (so a pattern fill is a
  solid black fill);
- marked content is dropped;
- an image (`Do` of an image, an inline image) that is like a page background is dropped (see
  "Images"), and every other one is ink over its square;
- a `d1` glyph box of a Type 3 procedure becomes `d0`, so that no renderer caches the glyph in a
  bitmap that clips it;
- the box that redacts, a page background that holds the region, and at most two rules across it
  are taken away (`n`), so that what they cover shows;
- a shading painted with `sh` is dropped when it cannot reach a region, and made black when it can.

And in the rest of the file:

- every graphics state has constant alpha 1, no soft mask, no blend mode, no transfer function, so
  what a soft mask would shape is drawn in full; the group of every soft mask that the walk saw set
  is drawn as a form of its own where it was set, so that what it paints and the text in it are
  drawn and read;
- every image object is replaced by an image mask of one sample that paints, and an inline image by
  a fill of its square: an image is ink over all of its square (see "Images" below);
- optional content is gone (`/OCProperties` and every `/OC`), so every layer is on;
- pages have no `/CropBox`, `/UserUnit` or transparency `/Group`;
- annotations have no Invisible, Hidden, NoView or ToggleNoView flag and no opacity, and every
  state of every appearance (`/N`, `/R`, `/D`, every `/AS` state, the `/MK` icons) is added as an
  annotation of its own, so that both renderers draw all of them;
- the `/BBox` of every form that the walk saw drawn is widened to hold the whole page wherever it
  is drawn, so that what the box clips away is drawn too (text that `pdftotext` reads but no viewer
  shows, for example). An annotation appearance keeps its box, because its box places it on the
  page; a copy of it with the wide box is drawn from the page content, where the walk placed it,
  and a form of the page that is also an appearance is drawn through that copy.

Whatever the rewrite cannot neutralise with certainty is "could not check": an operator that is not
in the specification (also between `BX` and `EX`), an operand that is not clean, an inline image
whose end is in doubt, a stream that cannot be decoded, a shading of a type other than 2 or 3 that
can reach a region, a form drawn with a matrix that collapses it.

### Images

An image can hide a picture in two ways: in its samples, and in where it is drawn (many small
images of one colour can spell a name; one image of one colour painted through a clip or a soft
mask draws the shape of the clip or the mask). The tool closes both:

- **The samples.** Every placement of an image that meets a region is compared sample by sample
  with the fill colour of the region, with its soft mask and its stencil mask (check 2). A secret
  that is only in the soft mask or the stencil mask of an otherwise blank image is a leak.
- **The placements.** In the x-ray copy every image is ink over all of its square, and the clips and
  soft masks are gone, so the shape that the placements make is drawn. A placement is left out of
  the x-ray copy only when it is like a page background, for every region it meets: its square
  holds the whole region (less the edge of the render), it is drawn with no clip that cuts into
  the region and no soft mask, it is not a stencil mask, and no sample under the region differs
  from the fill colour (its masks: from one value). The exemption follows the image object that is
  drawn: a `Do` operator is left out only when every run of it drew one and the same image object
  (a form without resources of its own takes the resources of whoever draws it, so one operator can
  draw an image in one place and a form in another; such a form is outside the canonical profile
  too). That is the image the engine leaves when it blanks the pixels of a picture that runs across
  the region. Such an image paints one colour over all of the region and can carry no shape there.
- An image under a region that is not fully compared is "could not check": one that cannot be
  decoded (a filter that the tool does not decode, JPX, JBIG2, CCITT), one in a colour space whose
  samples cannot be compared with a colour, any image under a region that names no fill colour, a
  JPEG whose blocks the edge of the region cuts, an inline image with a filter or a mask, an image
  drawn with a matrix that collapses it, an image drawn through a tiling pattern (also through a
  pattern, a form or a Type 3 glyph inside the pattern), and an image of a Type 3 glyph whose place
  is not known. When the placement of such an image is like a page background, it is left out of
  the x-ray copy (the problem makes the result exit status 2); otherwise it is ink, and a leak.

The cost: an image that lies partly or wholly inside a region and does not hold it (a picture whose
edge or corner is inside the region, even when its samples there are the fill colour) is ink in the
x-ray render, and a leak. The engine removes an image that a region meets in this way, or blanks a
picture that runs across the whole region.

### The two renderers

Poppler and the tool's own code are the judge; PDFium is a veto.

- Exit status 0 needs every layer clean, the Poppler render of the x-ray copy clean, the PDFium
  render clean, and no problem.
- PDFium can only add a leak (exit 1) or a problem (exit 2). A PDFium render that is clean never
  counts when Poppler failed, is missing or could not draw the page: that is exit 2.
- A PDFium helper or library that is missing or fails, a render of another size, a helper that runs
  over its time limit: exit 2. No flag gives exit 0 with Poppler alone, in CI or anywhere else.
- PDFium runs in a program of its own, `redaction-verify-pdfium`, which gets the x-ray copy only,
  with the same time limits as the other tools. It uses the PDFium build of the app
  (`pdfium.lock.json`, fetched and checked by `scripts/fetch-pdfium.mjs`). The library folder is
  `--pdfium-dir`, the variable `VERIFIER_PDFIUM_DIR`, or `vendor/pdfium/<platform>` of the
  repository; the helper is found next to the verifier, or named by `VERIFIER_PDFIUM_HELPER`.

Why both: what can say "clean" must not share code with the engine. If the engine's PDFium misses an
object, a PDFium render would often miss it too, and a leak would pass. Poppler and the tool's own
interpreter are other code with other faults. PDFium is still there because it is what a user sees
in the app and in Chrome, so a leak that only PDFium shows is the one most likely to be noticed.

### Geometry that carries nothing

The x-ray copy takes away paint that tells nothing about what was under a region, when it is
painted with no clip that cuts into the region and no soft mask:

- the box that redacts: one rectangle that is the region (within half a pixel of the render), in
  the colour that the region names;
- one rectangle in one device colour that holds the whole region (a page background, the shading
  of a table cell);
- at most two horizontal or vertical lines, or rectangles, at most 2 points thick, that cross the
  whole region from one side to the other (a table rule and an underline), when they are solid,
  have no constant alpha or blend mode, and are not clipped to the region on their own axis. A
  third rule, and every one after it, stays: many rules are a picture (a bar code).

Everything else that is painted stays in the x-ray copy and is drawn.

### The strict profile and the causes of exit status 2

The region check gives exit status 0 only for pages that lie inside a profile that the tool
understands fully (`src/profile.rs`). What is outside it is "could not check", never a pass:

- an operator that is not one of the specification (Table A.1), or with other operands than the
  specification gives (Poppler reads extra operands from the last ones, others from the first), a
  number that a strict reader does not accept (`1+19000`, `110.-0`, `1e5`), a name with a bad
  escape, a string that does not end;
- a `/Matrix`, `/BBox`, `/Rect`, `/MediaBox` or `/FontMatrix` that is not exactly six or four
  finite numbers, and a form without a `/BBox`;
- a resource that cannot be found: a font, a form or image, a graphics state, a pattern, a shading;
- a Type 3 font whose `/FontMatrix` turns, skews or collapses its glyphs, whose `/Widths` do not fit
  `/FirstChar`..`/LastChar`, or whose shown codes are not named by `/Differences` or have no
  procedure, and Type 3 text whose place is not known;
- an annotation with the NoRotate flag on a turned page, when its rectangle widened by its longer
  side meets a region (a viewer turns it back about a corner); the engine deletes every annotation
  whose widened rectangle meets a region, so the app's own files do not meet this rule;
- a shading of a type other than 2 or 3 (`sh`) that can reach a region; the engine removes whole
  shading objects that meet a region, so the app's own files do not meet it;
- an annotation that a viewer draws from its own entries (no appearance, or one that the viewer
  makes again), over a region, when it has no text (with text it is a leak);
- every image that is not covered, as above, and an image under a region that names no fill;
- everything in "The parser is not the judge": an object the tool's parser cannot read, a stream
  whose `/Length` does not end at `endstream`, a page tree that qpdf repairs or that Poppler reads
  otherwise (page count, media boxes, or a word of the file that the x-ray copy does not have), a
  `/Contents` entry that is not a stream, a file with more than one revision;
- a file outside the canonical profile (see above), whatever else the check finds;
- a stencil mask that meets a region, and an annotation over a region that is not a widget with
  no text and no action and has no text either;
- a region page that shows more than 50 000 glyphs with an advance under 3 points (Poppler's text
  extraction keeps such characters only up to that);
- a walk that needs more steps or time than its budget, a region too small to leave a pixel after
  the edge, a page too large to render, a render that fails or that Poppler reports an error for;
- text positions that Poppler cannot give (check 5).

Fonts are not in this profile of the region check: their widths, boxes, encodings and programs are
not read for where the ink is, and no font is refused here (except a Type 3 font, whose procedures
the walk follows); the canonical profile above holds their kinds, programs and maps. The
renderers draw the text of the x-ray copy, and its ink decides.

Name the fill colour: without it the samples of an image under the region cannot be compared with
anything (that is "could not check"), and a box of any colour cannot be told from a region that was
not redacted.

## Known limits

- A space draws nothing and is no word, so a space inside a region is not a leak. A glyph that
  maps to a space and draws a letter is ink in the x-ray render.
- The text positions are word boxes: a word that only reaches into the region by the box of its
  font (a line above or below set tight) counts, and the engine removes such glyphs too.
- A clip path through which nothing is painted draws nothing, so it is not a leak.
- A composite font without `ToUnicode`, an embedded symbolic font without an encoding or
  `ToUnicode`, and a Type 3 font whose glyph names are not glyph names make the text shown with
  them "could not check" in the text layers: the font program is not parsed for characters.
- A `ToUnicode` map into a private use area (U+E000 to U+F8FF, planes 15 and 16) says nothing about
  the glyph and is read as unmapped.
- A phrase over the text of a page and the text of a form it draws, or over two annotation
  appearances, is not joined. A word that one glyph of a Type 3 font draws is a gap of at most three
  characters.
- The text-position check sees what Poppler extracts. A glyph that Poppler maps to nothing it can
  output (no word) is left to the x-ray ink and to the text layers of a needle.
- An image whose edge or corner lies inside a region is a leak even when its samples there are the
  fill colour (see "Images").
- Attachments are searched when they are PDF (up to 8 files deep) or plain text; anything else is
  "could not check", not unpacked. A file with an attachment is outside the canonical profile.
- The search for another file inside data finds the signatures of PDF, zip, 7-Zip, RAR and xz and
  tries zlib and gzip at every header; raw Deflate data with no header and data in a format of its
  own are not recognised. Inside the profile such data can only sit in the samples of an image, a
  font program, an ICC profile or a string, which the needle layers search as bytes.
- Content of objects that no region page draws (an orphan form, a pattern that is not used) is read
  for text, not drawn.
- The end of an inline image is taken from `/L` or `/Length`, from the size of the samples when the
  image has no filter, or else from the first `EI` that white space and content follow, as Poppler
  finds it. Where none of these fits, the image is "could not check". The regions are read from a
  copy of the file in which qpdf has not normalised the content, because qpdf reads the end of an
  inline image in its own way.
- Pages are drawn at 144 dpi; an edge of one pixel (half a point) of the region is left out of the
  x-ray render, and an edge of two pixels out of the render of the page.
- The normal form of text does not fold look-alike characters (Cyrillic or Greek letters for Latin
  ones, small capitals such as `ᴏʟᴀ`, which NFKC keeps), and does not undo a bidirectional override
  that stores the phrase reversed and shows it in order. Those are other strings; the engine's own
  search does not match them either.
- URI values are decoded for percent escapes (three rounds at most) and for `+` as a space only.
  Base64 (`data:` URIs), punycode host names (`xn--`), `%u` escapes and HTML entities in a URI are
  not decoded, and more generally a phrase in an encoding of its own (base64, hex as text, rot13, a
  compressed format without a header) is not found.
- The needle is a phrase, not a person: other forms of a name (`ola.nordmann@`, initials,
  `Nordmann, Ola`) are other needles, and the spec must name each one.
- The canonical profile describes the output of the pinned PDFium build (chromium/8125, through
  pdfium-render 0.9.5). An update of PDFium can change what its writer writes (marked content, the
  layout of the cross-reference data, `/ID`): before CI trusts exit status 0 again, the PDFium-made
  positives of `tests/canon.rs` (which the suite runs against the pinned build) and the engine
  corpus (PDFium's rewrite of a corpus sample, saved and redacted, checked by the tool) must be run
  again with the new build.

## Running the tests

`cargo test --locked` needs qpdf and Poppler (`pdftotext`, `pdftoppm`, `pdfimages`, `pdfinfo`) on the path, and
the PDFium library: run `node scripts/fetch-pdfium.mjs` in the repository (it fills
`vendor/pdfium/<platform>`, checked against `pdfium.lock.json`), or set `VERIFIER_PDFIUM_DIR`. The
test image in `Dockerfile` has the tools that CI uses. `scripts/run-in-docker.sh` builds and runs
the tests in a container, so that nothing heavy runs on the machine you work on; it fetches PDFium
for the container and hands it in.
