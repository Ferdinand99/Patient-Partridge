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

**Remove hidden data…** in the menu opens a box that lists every kind of data with how much of it the
document holds: a number for what a person counts (entries of the document properties, bookmarks,
named destinations, threads, thumbnails, attached files, comments, fields, signature fields,
multimedia), "found" or "none found" for the rest. Some kinds are always removed (they are ticked
and fixed); the person chooses the rest. The document data and the structure are ticked to begin
with; the form, the signatures and what comments say are not. **Remove** takes the ticked kinds out
of the document in the engine. Some of it shows on the pages: attachment icons and multimedia go,
and so do pop-ups, free text comments, form fields and the looks of signatures when their kinds are
ticked. The document then counts as changed, and Undo cannot bring what was removed back (the steps
before the removal are gone). Saving writes the file; every save of the document from then on is
checked first (below), and a file that does not pass is not written.

**It stays active until the document is closed.** Every later save removes the chosen kinds again,
also from what was added or filled in after the removal: a field filled after "What was typed or
chosen in form fields" is saved empty, a comment added after "Text of comments" is saved without its
text. The box says so, and so does a line under the toolbar while the document is open. A document
with signature fields is written again, which breaks its signatures; the box says that too. A saved
file gets a new file identifier, made at random, so that it is not tied to the file it came from.

## What is removed

| Kind | What goes |
|---|---|
| Document properties | `/Info` of the trailer, and the information of each article thread (its `/I`: the title, author, subject, keywords, dates, creator and producer of the thread), which the threads keep otherwise. |
| XMP metadata | `/Metadata` of the catalog and of every page, image, font and form. |
| Bookmarks | `/Outlines`. |
| Tags and structure | `/StructTreeRoot` (with its `/Alt`, `/ActualText` and `/E`), `/MarkInfo`, `/StructParents`, `/StructParent`, the marked content of content streams (`BMC`, `BDC`, `EMC`, `MP`, `DP` with their properties), and the marked-content properties of resources that are not optional content. |
| Named destinations | `/Dests` of the catalog and the `/Dests` tree of `/Names`. A link, a bookmark or a go-to action that names a destination is given the place it names; one whose name is not there loses its destination. |
| Page labels | `/PageLabels`. |
| Article threads | `/Threads`, the beads (`/B`) of the pages, thread actions. |
| Page thumbnails (always) | `/Thumb`. |
| Private data of other programs (always) | `/PieceInfo` (which can hold the whole Illustrator file), `/SpiderInfo`, `/SeparationInfo`, `/OPI`, `/Alternates`, the web capture trees of `/Names`; the geospatial viewports, measures and point data of pages (`/VP`) and the measures of annotations (`/Measure`), the colours of the boxes for prepress (`/BoxColorInfo`) and the transitions of a presentation (`/Trans`); and, in the viewer preferences, the optional content (its groups, membership dictionaries, configurations, their usage applications and the usage of a group), `/MarkInfo` and the border styles and effects of annotations, every key the specification does not give and every value not of the shape it gives, at every level (so the `/User` names of people and the `/CreatorInfo` of a group's usage go, and the `/Creator` of a configuration). Where the specification lists the names a key may have, only those stay. A layer dictionary is one by where it is named (the groups, states and order of `/OCProperties`, what a membership dictionary names, every `/OC`), with or without a `/Type`, as readers take it. The kind of a dictionary (`/Type`, `/Subtype`, `/FT`, `/S`) given by a reference to a name is written as that name. The canonical profile holds those dictionaries to the same lists and refuses a kind given by a reference. The same holds for the dictionaries that a reader finds by their place and that draw nothing, whatever else is ticked: the developer extensions of the catalog, the outline and its items, article threads, their beads and their information (the keys of the document information only; it goes with "Document properties"), page labels, named destinations, the structure (its root, elements, marked-content and object references, the parent and identifier trees, the role and class maps, and the standard attributes of layout, lists, print fields and tables: attributes of any other kind, such as user properties, lose every key), navigation nodes of presentations, file specifications of go-to-remote and submit-form actions (which file, never its data), the marked-content properties of resources, and the signatures, locks and seed values of signature fields (a signature keeps the build properties of the programs that made it to their keys only). Property lists written in place in content streams (`/Span <</ActualText (..)>> BDC`, the dictionary of `DP`, and a layer written in place, `/OC <<..>> BDC`, which stays a layer as one named in the resources does) are cut to the keys of their kind: a group or membership dictionary for `/OC`, the property list of an artifact for `/Artifact` (its type, box, attachment and subtype), and otherwise the keys a property list of the resources has. The plain values of pages, annotations and form fields (a name, a number, a colour of 0, 1, 3 or 4 numbers, a rectangle, as the specification gives them: `/Tabs`, `/C`, `/IC`, `/Rect`, `/Border`, `/F` and the like) go when they are not of that shape, so no text sits where a reader takes a name or numbers; an annotation's `/Type` other than `/Annot` goes too. A dictionary of this kind is found as readers find it: the outline down `/First` and `/Next`, a thread down its beads, the structure down `/K`, a tree down `/Kids`, however long the chain. |
| Attached files (always) | `/EmbeddedFiles`, `/EF`, `/AF`, `/RF`, `/Collection`, file attachment annotations, embedded go-to actions. |
| Scripts and actions that run by themselves (always) | JavaScript (`/JavaScript` of `/Names`, `/JS`, JavaScript actions), `/OpenAction`, every `/AA`, launch and import actions, actions of kinds the check does not read, `/XFA`, named appearances and templates. |
| Multimedia (always) | 3D, rich media, sound, movie and screen annotations, their actions, and the keys of their data. |
| Earlier versions (always) | Every revision but the last, objects nothing uses, a cross-reference stream left from the input, trailer keys other than `/Size`, `/Root`, `/Info` and `/ID` (LibreOffice's `/DocChecksum`), and what any rewrite makes void: `/Perms`, `/DSS`, `/Legal`. |
| Authors and dates of comments | `/T`, `/CreationDate` and `/M` of annotations (not the name `/T` of a form field). |
| Text of comments | `/Contents`, `/Subj` and the rich text `/RC` of annotations (the same text), and free text annotations as a whole (their appearance draws the text). |
| Pop-up notes | Pop-up annotations and the `/Popup` that names them. |
| Formatted text of fields (and of comments) | `/RV` of fields and `/RC` wherever it is. |
| What was typed or chosen in form fields | `/V`, `/DV`, `/RV` and `/I` of fields; the appearance of every widget of a text, choice or signature field, and of one whose type cannot be told (it shows the value). A dictionary is a node of the field tree by its keys and by where it sits: in `/Fields`, `/CO` or `/Kids`, on the `/Parent` chain of a node, or named by the `/Fields` of an action; its values go wherever it sits. Its types are every type any way of reading the tree gives it (its own `/FT`, and that of every node above it, down from `/Fields` and up through `/Parent`): an appearance stays only when every one is a button, and a widget goes with the signature fields when any one is a signature; `/Opt` of check boxes and radio buttons (the export values some of them keep there); and the state of check boxes and radio buttons, set to off. The fields, their names, the names of their states, the options of choice fields and the tooltips stay: they are the form, not what was put in it. So do the seed value (`/SV`: the reasons, signers and certificates a signature made in the field must have) and the lock (`/Lock`: the fields signing it locks) of a signature field, cut to their lists: they are what the author of the form asks of a signature, and removing them would let a later signature ignore them. "Signature fields" removes them with the field, and "The whole form" removes all of it. |
| Signature fields | Signature fields, every widget under them (also one that names no `/Parent`) with the look of the signature, their signatures, and `/SigFlags`. |
| The whole form | `/AcroForm`, every field and every widget, and so what the fields show; and every action that names fields (reset, submit, hide), so that no field stays reachable. |

The kinds marked *always* are removed whatever is ticked: a file that keeps one of them is outside
the shape the check reads (below), so it could not be saved.

## What is never removed: hidden layers

Optional content groups that are off when the document opens (hidden layers) can hold anything.
`/OCProperties` is never removed: without it every layer is shown, so the hidden content would
appear. The box and the result name the pages that draw something in a hidden layer instead (a page
is named when its resources, its forms or its annotations name such a layer). Making those pages
flat (below) is what takes the hidden content out.

## How it is done

The removal is one full rewrite of the document, done by the engine in its sandbox
(`crates/engine/src/scrub`). It never appends an update to the file: an update would leave what was
removed in the revision before it. The engine writes the document out (PDFium's own full rewrite),
reads every object that the document uses, takes the chosen kinds out of each by what the
dictionary is (a page, an annotation, a form field, an action, the catalog: `/T` is the author of a
comment and the name of a field, `/Contents` the text of a comment and the content of a page), and
writes the result anew: one revision, one classic cross-reference table, objects numbered from 1,
nothing that nothing uses, every stream with its filters undone and Flate alone put on (the data of
an image codec stays as it is; a JPEG loses its thumbnails, application segments and comments and keeps only the bare JFIF header, Adobe's header and an ICC profile whose header is one, kept for the colours it gives), the content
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
  writes, shared by the in-app check and the verifier, so that both read a file alike. It is a
  closed world: every dictionary of the file, in an object or inside one, must be one that a role
  of the profile enters and holds to a list of keys (a font, a page, an annotation, or one of the
  dictionaries above, found by its place). What a role entered is tied to its place (the object
  and the keys and indices down to it): an equal dictionary elsewhere in the file does not count
  for it. A dictionary that no role enters is refused, whatever it holds, and the scrub cuts those
  it can place to their lists. Dictionaries in content streams are part of it: the only one content
  may have is the property list of `BDC` or `DP`, held to the list of its kind as above.
- **In CI.** The redaction corpus runs through the chain on Linux, Windows and macOS in the mode
  `scrub` (next to `passthrough`), and the outputs are judged on Linux by the verifier
  (`redaction-verify` with `scrubbed`, exit 0), `qpdf --check`, pdfminer.six and Poppler's
  `pdftotext` (see [scripts/redaction-corpus/README.md](../scripts/redaction-corpus/README.md)).
- **Tests.** Each kind is removed in a file in the clear, with compressed streams, with an older
  revision and with object streams; ordinary documents of LibreOffice, Chromium, ReportLab,
  Ghostscript, Cairo, TeX and others are inside the profile once scrubbed; and the fuzz target
  `scrub` holds the rewrite to the profile, to the check and to giving the same bytes a second time
  (see [fuzzing.md](fuzzing.md)).

## Making pages flat

**Turn into images** in the page tools (the picked pages) makes each page an image of itself as it
is shown, and nothing else. The box asks for the resolution (100, 150 or 300 dpi; 150 to begin
with) and for colour or shades of grey, and says what goes: the text of the page (it can no longer
be selected, copied or searched), its links, comments and form fields, and what a hidden layer drew
on it. Undo cannot bring the pages back (the steps before are gone, as after removing hidden data),
and the result says what went with them.

How it is done (`crates/engine/src/flatten.rs`):

1. PDFium draws each page as it is shown, with its annotations and form fields. The bitmap is asked
   for in BGRA with PDFium's reversal of the byte order turned off, and read as BGRA: the order is
   set, never taken from a default (the pre-study found red and blue swapped where it was not). A
   page too big for the limit of a drawing (`MAX_RENDER_PIXELS`, `MAX_RENDER_SIDE`) is drawn at the
   highest lower resolution that fits, never below 72 dpi; a page too big even then is refused,
   and no page is changed. The redaction of pages (next) gives boxes to burn: each is filled into
   the pixels, over every pixel whose square meets the box grown by 1 pt, and one pixel more (for
   the smoothing of a reader that draws the image). Each page is compressed (Flate) as soon as it
   is drawn, a row at a time, so the samples of many pages are never held at once. Before anything
   is drawn, the memory the work takes is counted (the samples of every page at worst, the biggest
   drawing, six times the document for PDFium's open document and the copies the rewrite and the
   check work with, and the self-check's biggest image and page drawing) against a budget of 2 GiB,
   below the engine's 3 GiB;
   while the pages are drawn, the images held so far are counted again. Over the budget, the
   flatten is refused (fewer pages at once, or a lower resolution) and nothing changes.
2. The document is written out and written again by the scrub's writer (one full rewrite, see
   above), with the places of every scrub and those the document is held to. Each flat page gets
   one image (eight bits a sample, RGB or grey, Flate) as its content and its resources, drawn on
   its visible box so that it shows upright once the page's rotation is applied; the page keeps
   its boxes, its rotation and its `/UserUnit`, and nothing else of its own (no annotation, no
   bead, no tag, no group, no action). The annotations that only flat pages list go, and so does
   every field whose widgets were all on them, with its value; a field that a page which stays
   also shows keeps its value there. Every owner of resources keeps only what its own content
   names (each its own copy, so a dictionary the pages shared no longer carries what only a flat
   page used): every page that stays, every form, tiling pattern and appearance, and every Type 3
   font (by its glyphs, also one written in place in another dictionary; a glyph that cannot be
   read refuses the flatten). The default resources of the form (`/DR`, of the form and of any
   field that has its own) keep only the fonts that the default appearances (`/DA`) of the form,
   of the fields that stay and of the annotations that stay name, and nothing else. Every node of
   the page tree loses its resources, found through `/Parent` and through the lists of kids from
   the catalog (pages that stay get what they inherited written onto them), and the resources of
   any other dictionary keep none of their resources (no content is read with them). Content
   whose use of its resources cannot be read for sure refuses the flatten. When the document has a
   structure tree, the whole tree and `/MarkInfo` go (its alternative and actual texts may describe
   a flat page, also when no element names a page), and the result says so. A form left without
   fields goes. What belongs to the whole document (document properties, XMP metadata, bookmark
   titles, named destinations) stays: Remove hidden data takes it out, and the box of the flatten
   says so. When the scrub that comes with the flatten cannot make something outside the pages
   checkable, nothing changes and the message says to remove hidden data first, then make the
   pages flat.
   What a flat page drew must not stay, by whatever way (`gate::shared`, a closed world): every
   object the flat page reaches in the file (its content, the resources it uses and everything
   they lead to at any depth and by any key: forms, images and their soft and stencil masks,
   patterns, shadings, the soft-mask groups of graphics states, the glyphs of Type 3 fonts and
   what they draw; its annotations and everything they lead to, button icons and every appearance
   state among them) that would still be written is held to who keeps it. Pages that stay (the
   same content stream, as a spread split into two pages by their crop boxes; the same form,
   image, pattern or font of Type 3; shown or not) and annotations that stay (hidden or not,
   listed by a page or found only in the form's fields, named by their `/P`) refuse the flatten,
   and the answer `FlattenShared` names their pages: nothing changes, and the box offers to make
   those pages flat too, or to remove those annotations with the pages
   (`FlattenSpec::drop_shared`). Anything else that keeps it (a bookmark, a named destination, a
   node of the form, the catalog, a widget on no page) refuses the flatten plainly
   (`flatten_shared_document`): remove hidden data first. Not counted: fonts that are not Type 3
   (every page that writes in one shares it) and what only they name, the dictionary of a Type 3
   font (its glyphs count), dictionaries of parameters (graphics states, soft masks, groups; what
   they lead to counts), colour spaces, the layers a drawing belongs to, `/ProcSet`, the beads of
   article threads, and the keys that lead up or back (`/Parent`, an annotation's `/P`, `/IRT`).
   A resource that a flat page names but does not draw is not counted either.
3. Before anything is written, a last check that does not lean on those rules (`scrub/gate.rs`):
   every object the flat pages reached in the file (their content, their own and inherited
   resources, the annotations that went with them, everything else they named, never going on
   through a page, a node of the page tree or the catalog) is looked for in what is about to be
   written. One that is written although nothing that stays uses it (reached from the catalog,
   where a dictionary of resources leads on only through what its owner's content names, and the
   default resources of the form only through the fonts a default appearance names) refuses the
   whole write. The fuzz target of the scrub holds the rules to this check: on every input, the
   check finds nothing to refuse.
4. Before the result takes the place of the document, each flat page must hold exactly one object,
   an image of the size drawn, no text and no annotation (as PDFium reads it), and the self-check of
   the result (the scrub, and the burned boxes as regions) must be clean. Anything else, and
   nothing changes.

Every later save of the document is scrubbed and checked, as after removing hidden data. The line
under the toolbar says which pages were turned into images and what went from them (their text,
drawings, images, comments, links and form fields, and the tags when they went), and that every
save also removes the kinds every scrub removes.

A document protected by a password cannot be made flat in place (the scrub cannot write it). The
page tool offers a flat copy instead: a new document made of the images of all its pages and
nothing of the old file, which has no password. The person agrees to that first, as to a copy of
pages without the password. The copy keeps each page's boxes, rotation and `/UserUnit` (read out
of the document as PDFium writes it in the engine; numbers are never encrypted). A page whose
`/UserUnit` is not a plain number from 0.01 to 75 000 refuses the copy (`flatten_user_unit`). It opens as a new
tab with no file of its own, named "(flat copy)": Save asks for a name, and a save to the
protected file without a name chosen is refused (`EnginePool::make_untitled`), so the copy never
replaces the protected file unasked. The protected file is left as it is on the disk; the tab
it was open in becomes the copy's.

It is checked by the engine's tests (no secret of a flat page in any layer of the file, red and blue
where they were in colour and in grey, the page drawn before and after the same within a tolerance
when it is turned or cropped, a giant page drawn at a lower resolution and one too big refused, the
burned boxes clean for the whole self-check with their regions, a result that does not pass its
check refused with nothing changed, the flat copy of an encrypted document), and in CI by the run of
the redaction corpus in the mode `flatten`: every page of every case is made flat with the regions
of the case burned in, after the scrub, and the verifier must give exit 0 with every needle and
region of the case.

## Redacting regions

**Redact** in the toolbar turns on the marking of regions: drag over what is to go. Everything a
region touches that is not a line of text or a picture it can take part of (see "Only the marked
letters" and "Keeping the rest of pictures" below), and everything a region touches when that
choice is off, is removed whole: a run of text (the whole line or block
PDFium keeps as one object, not only the words under the mark), an image (a scanned page is one
image, so it goes whole with the words on it), a drawing, a shading, a group of content (a form
object, with everything it draws), and every comment, link, attachment and form field whose box
meets the region, with its popup and every state of its look (also hidden ones, and those without a
look, which a reader would draw from their text). A filled black box covers each region. **Redact
all** in the search bar marks every hit.

### Only the marked letters

With **Only what lies under the marks** (on by default), a line of text keeps what the mark does not
touch:
of a run of text the engine can split, only the glyphs whose letters a region meets go (a letter's
tight or loose box meeting the region grown by a point; a ligature goes whole when one of its letters
is marked). The preview outlines exactly those glyphs. What stays of the run is made again as new text
objects at the exact place of its first glyph, with the run's font, size, matrix, render mode and
colours, its original codes and the place of every other glyph, so kerning, the spacing of letters
and words, horizontal scaling and rise stay where they were. The new objects carry no marked content.

The engine reads the codes of a run from the content PDFium writes for it, and pairs them with the
glyphs of the page by what PDFium reads for each code. After the change it reads every new object
back (the same letters, each glyph within 0.02 point of where it was) and draws the page: nothing may
look different outside the regions and the glyphs that go. A run that fails is split again by words,
then glyph by glyph; if that fails too, the run goes whole, as without the choice. Any other check of
the page that fails once runs of it are split (the page drawn inside the regions after the change
shows ink of a kept glyph, say a thick outline) takes the split runs of the page whole too, and a
plan with such marks that still does not apply is worked out again with whole objects: a page is
refused, or made flat, only when whole objects fail as well.

The kept part after a cut starts exactly where it was, so the width of the letters that went, with
any kerning inside them, stays in the file, and a short or known name may be guessed from it (see
the known limits). Letter-spaced text reads letter by letter in other readers after a split.

Only runs drawn horizontally on the page itself, not used as a clip, in a simple font that is not
Type 3 or a composite font with `Identity-H`, and in no script whose letters a reader shapes or puts in
order (Arabic, Hebrew and the other right-to-left scripts, Thai, Lao, the Indic scripts and others)
are split, with their fill and stroke colours in DeviceGray or DeviceRGB (the new objects are written
in RGB, so text in a spot colour, DeviceN, CMYK, an ICC-based or indexed colour space or a pattern
goes whole). Text drawn with a blend mode other than Normal or a soft mask goes whole, and so does
the text of a page whose graphics states set overprint: the new objects would draw without them.
Turned, skewed, mirrored or vertical text, Type 3 fonts, text inside a group of content
(a form object), clipping text, those scripts and fonts whose codes cannot be read go whole, and so
do two runs drawn over each other (fake bold, a shadow) when one of them goes whole. A region of
whole objects that overlaps one of only the marked letters makes the joined region one of whole
objects.

**Preview** shows, before anything changes, what goes beyond the marks (outlined on the pages), and
what cannot be done:

- A page that draws in a hidden layer (a layer that is off when the document opens, also through
  a membership dictionary with a policy or a visibility expression; one that cannot be evaluated
  counts as hidden), fills shapes with a pattern that draws an image, has more than 500
  annotations or more than 40,000 characters, holds something whose place cannot be read, would
  look different outside the marks once the objects are taken out (PDFium cannot write some
  content back as it was), can draw with a Type 3 font whose glyphs paint outside the boxes they
  declare or cannot be measured (PDFium places such a glyph by its box, so a mark over its ink would
  meet nothing and a box would only cover it; a glyph is measured by everything it paints, clips and
  soft masks left out, and may lie outside its box by at most a hundredth of the box along that axis
  and at most half a point at the largest size the page draws it at; a font set by a graphics state
  counts too), takes text made of pieces of several text objects
  drawn over each other, out of order on one visual line, or turned different ways (other readers
  may join what stays in
  another order), or still shows something inside a mark once everything the mark meets is gone
  (drawn with every object made opaque black ink, so that white, transparent or blended ink counts;
  a thin mark is drawn finer, up to 64 pixels a point, until at least four pixels across and up are
  left to look at, and a mark too thin even then, under about a point, counts as showing something)
  is refused. Ticking **Turn pages that cannot be redacted into images** makes those pages flat
  instead, with the regions burned into the image.
- A marked form field that is also shown elsewhere (another widget of the same field) is refused.
  Ticking **Empty shared form fields everywhere** empties its value and the looks of its other
  widgets.
- When the same content is still shown elsewhere (a logo or a form object drawn on other pages, the
  same text elsewhere), the preview names those pages: only the marked places go. **Mark the same
  on page N** marks those places in one click. Only what a reader sees counts: the same words as a
  whole (not inside a longer word), drawn, visible: the page drawn without the copy differs from
  the page drawn with it inside the box of each of its letters (so not invisible text, white on
  white, transparent, clipped away, in a layer that is off, under something opaque or off the
  page, whatever else is inked in its box), and by enough to stand out: a pixel counts only where
  the copy changes its luminance by at least 15 % (a grey of 0.96 on white does not). A copy nobody
  can see is no reason to stop looking
  for the text, so the check then finds it and the plan does not apply. Text that is still shown
  elsewhere is still looked for everywhere outside the content of the pages (the document's data
  and metadata, bookmarks, comments, form fields, names, tags and attached files).
- A comment's replies and review states go with it.
- A document that holds redaction marks of another program that were never applied (`/Redact`
  annotations, by reference or written in place in a page's list of annotations, which only mark
  what is to go: what lies under them is still in the file) is
  refused until a choice is made: **Apply them as marks** (each marked box is redacted with the
  plan, and the marks go) or **Remove them** (the marks go, what lay under them stays). They are
  never applied without that choice.
- When the tags of the document (its structure tree, which screen readers use) hold what goes (a
  text of the tree names it, or the element of something that goes has an alternative, actual or
  expansion text that says what it is), the whole tree goes with it, with `/MarkInfo` and the marks
  in the content, as when pages are made flat. Removing only a part of the tree would leave the rest
  to describe what was there. The preview and the bar say so, and so does the line after Redact.

**Redact** applies exactly what the preview showed, after a yes. It cannot be undone: the history
of the document is emptied (a step back would bring the content back). The document is then saved
to a new file only ("name (redacted).pdf" is offered); the original is never written over.

How it is done: the engine works the whole redaction out on a copy of the document. It takes the
objects off each marked page with PDFium, checks that exactly those went (and that the page looks
the same outside the regions and what went), draws the boxes, and writes the copy out. The scrub's
writer then rewrites it in one revision: the annotations and fields go, the resources of every page
are cut to what its content still uses (so an image or a font only a removed object drew goes from
the file), and the places every scrub takes out go too. A reference that named no object in the
document must still name none: if a new object would take its number, nothing is redacted. The
result is checked by the self-check with what was under the regions (the text, the hashes of the
images, what the comments said, the values of the fields; a long text is looked for in overlapping
pieces), the regions (also drawn without the box and with everything else made opaque black ink,
so that something the box only covers is found, and not called clean on a page that draws with a
Type 3 font whose glyphs cannot be trusted) and the scrub, and only a
clean result can be applied. Every later save of the document is checked the same way.

Encrypted documents cannot be redacted; make a flat copy instead (see "Making pages flat").


### Keeping the rest of pictures

The same choice, **Only what lies under the marks**, keeps the rest of pictures: a picture drawn on
the page keeps everything outside the regions, and only its pixels under them go. Drawings,
shadings, comments and everything else a region touches still go whole.

- A pixel goes when the square it covers on the page, through the picture's own placement (turned,
  mirrored or slanted, whatever its angle), meets the region grown by one point.
- A picture that holds the whole region (no edge of it inside) keeps its place: the pixels that go
  take the colour of the box, and the picture is written again on its own, without loss (8 bits a
  sample, Flate). Under the box it is then one colour, as a page background is.
- A picture that a region runs off, or one with a mask (a soft mask, a stencil mask or a colour key
  mask, which can hold a shape of its own), is cut instead: the pixels that go are the box, in the
  picture's own grid, of every pixel the regions meet, and what is left becomes up to four new
  pictures around it, each placed where those pixels were. No picture then lies under the region at
  all, and the mask goes with the pixels it shaped.
- The new pictures are read back before the page is touched: every pixel that stays must read back
  as it was (its colour, and its transparency for a masked picture), every pixel that goes as the
  colour of the box. Anything else, and the picture goes whole. A masked picture must draw the
  colours of its samples wherever it is not fully transparent (a soft mask with `/Matte` does not),
  or it goes whole.
- The page is drawn before and after: outside the regions and the pixels that go nothing may look
  different, but for what placing each piece on the pixels by itself does (an edge of a sample or of
  a piece moved by up to a pixel). A picture whose rest looks different (drawn through a transfer
  function, with `/Interpolate`, with a stencil mask finer than its samples) goes whole on another
  round of the work, as a run of text is split more finely; any other check of the page that fails
  takes the pictures kept in part whole too before the page is refused, and a plan that still does
  not apply is worked out with whole objects. The pieces of a picture without a mask overlap by a
  row, so that a turned picture shows no seam where they meet.
- The preview outlines the box of the pixels that go, and the line under the bar says how many
  pictures lose a part.
- A picture goes whole as before when it cannot be changed in part: a stencil mask, an inline
  image, a picture inside a form object or a pattern, one in a layer, with alternates or a
  `/Decode` array, one drawn with transparency of its own or through a clip that is not a rectangle
  holding the whole picture (the new picture has none of those), or one of more than 24 million
  pixels.
- A picture also drawn elsewhere keeps its other placements: only the marked one changes, and the
  preview names the pages that still show the picture, as for whole objects.
- The old picture leaves the page, and with it its data, filters, masks, alternates and thumbnails,
  unless another placement still draws it. The check looks for it by the hash of its data as stored
  and by the hash of its samples (its data with every filter undone that is not a picture codec), so
  that it is found stored again in another way, and so for its soft mask and its stencil mask. A
  mask that another picture still draws with stays, and the preview names that picture's page.
- A region less than about a point across is refused as too small to look under. A page whose
  regions take more different texts and pictures than one check looks for (256: many small
  pictures under one mark, say) is refused for that, and can be made flat.
- A mark that runs off the page counts for the part on the page as a reader shows it (the crop box
  within the media box): the box is drawn there, the check looks there, and a page made flat burns
  it there. What the whole mark meets still goes, also off the page. A page with no media box of
  four numbers with an area, or with a crop box that does not meet it, is refused (readers show it
  each their own way, so a mark has no one place there), and the check and the verifier cannot
  check a region on it.
- The check of the result holds a picture under a region to what the independent verifier holds it
  to: every pixel under the region has the colour of the box, and the picture lies there only as a
  page background does (it holds the whole region, with no clip that cuts into it), or not at all.
