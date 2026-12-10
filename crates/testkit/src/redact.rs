//! The redaction corpus: PDF files with a secret in each place where a PDF can keep one, and the
//! marks that a person would make to redact it, written byte by byte (no PDF library).
//!
//! Each [`Case`] is an input for the redaction chain (`crates/engine-client/examples/redact_batch.rs`):
//! the file, and the [`Marks`] (the texts and regions that must be gone, and whether the document
//! data is scrubbed). The marks are written as the spec of the redaction verifier
//! (`tools/redaction-verify`, see [`Marks::spec_json`]), which judges the saved file.
//!
//! There are two classes:
//!
//! - [`Class::Own`]: the app's own test files (the documents of this kit), each with a mark over a
//!   blank corner of a page and a text that is not in the file. The chain must give a file the
//!   verifier can check and finds clean; "could not check" is a failure.
//! - [`Class::Corpus`]: the hiding places, from the spike of the redaction work and the hard cases
//!   of its review: text in every form a page can draw it (one run, kerning, glyph codes, a Type 3
//!   font, turned, vertical CJK, Arabic, invisible OCR text, white, clipped, in a hidden layer, in a
//!   form drawn more than once), annotations and fields (contents, rich text, pop-ups, link
//!   addresses, values and defaults, options, other appearance states, a field with no
//!   appearance), document data (Info, XMP on the catalog and on an image, `PieceInfo`,
//!   thumbnails, bookmarks, attachments and their descriptions, the structure tree, named
//!   destinations), the file structure (an old revision, objects that nothing uses, object
//!   streams, a linearization dictionary, encryption) and images (two colours, a soft mask, a
//!   stencil, an inline image, JPEG, CCITT, a mirrored and an upside-down placement, an image in a
//!   form and in a pattern), on pages that are turned, cropped, scaled by `/UserUnit` or very
//!   large.
//!
//! Most cases come in two [`Variant`]s, with streams as they are and compressed; some also with
//! object streams and with an incremental update after them (an older revision of the file).
//!
//! What the chain must give for each case is in `scripts/redaction-corpus/manifest.tsv`, not
//! here: the expectations change as the redaction engine is built, the corpus does not.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::flate;

/// The secret of most cases: a name.
pub const NAME: &str = "Ola Nordmann";
/// A second secret, where a case has two (a value and a default, a file and its description).
pub const NUMBER: &str = "Kari 4471 2298";
/// The secret of the CJK cases (a Japanese name).
pub const CJK_NAME: &str = "山田太郎";
/// The secret of the Arabic case, in reading order (a name).
pub const ARABIC_NAME: &str = "محمد علي";
/// The fill colour of every region of the corpus.
pub const FILL: [u8; 3] = [0, 0, 0];

/// Which class a case belongs to (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Own,
    Corpus,
}

impl Class {
    pub fn name(self) -> &'static str {
        match self {
            Class::Own => "own",
            Class::Corpus => "corpus",
        }
    }
}

/// How the objects of a case are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// Streams as they are, one cross-reference table.
    Plain,
    /// Streams compressed with Flate.
    Compressed,
    /// Compressed streams, the other objects in an object stream, a cross-reference stream.
    ObjectStreams,
    /// The plain file with an incremental update after it, so that the file has an older
    /// revision (the update adds a document information dictionary).
    Updated,
}

impl Variant {
    pub fn name(self) -> &'static str {
        match self {
            Variant::Plain => "plain",
            Variant::Compressed => "compressed",
            Variant::ObjectStreams => "objstm",
            Variant::Updated => "updated",
        }
    }
}

/// A rectangle of a page, in its default user space, that is redacted, and the colour it is filled
/// with.
#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    /// From 1.
    pub page: u32,
    pub rect: [f64; 4],
    pub fill: [u8; 3],
}

/// What a person marks for redaction in a case, and what must therefore be gone from the saved file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Marks {
    pub text: Vec<String>,
    pub metadata: Vec<String>,
    pub fields: Vec<String>,
    pub bookmarks: Vec<String>,
    pub attachments: Vec<String>,
    /// SHA-256 (hex) of images that must be gone: their samples, or their data as stored.
    pub image_sha256: Vec<String>,
    pub regions: Vec<Region>,
    /// The document data is scrubbed too (Info, XMP, private data, thumbnails, attachments...).
    pub scrub: bool,
    /// More places of the scrub than those of the verifier's `scrubbed` (names of the engine's
    /// places, protocol 15): the self-check looks at all of them, the verifier at those it knows
    /// by name (`scrubbed_places`).
    pub scrub_places: Vec<&'static str>,
    /// Texts that must still be on a page after the redaction (page from 1, text): what was not
    /// marked and must not be taken away with what was. Not part of the verifier's spec; the
    /// corpus check reads them (`<name>.keep.tsv`, see [`Marks::keep_tsv`]).
    pub keep: Vec<(u32, String)>,
    /// Images (SHA-256 of their samples) that must stay in the file: drawn where they were not
    /// marked.
    pub keep_images: Vec<String>,
    /// The pages (from 0) that the mode flatten of the chain makes flat; empty for every page.
    pub flatten_pages: Vec<u32>,
    /// Regions that only the mode redact marks: over a hiding place a page draws that no search of
    /// its text finds (an appearance, glyphs PDFium reads in another order), or anywhere on a page
    /// whose hiding place is not drawn (an unused font or form), so that the redaction of whole
    /// objects is put to them (see [`Marks::redact_marks`]).
    pub redact_regions: Vec<Region>,
}

/// The box of the stamp of the appearance cases, with a point around it.
const STAMP: [f64; 4] = [70.0, 198.0, 254.0, 226.0];
/// Around the letters of `text-tj-reversed`.
const REVERSED: [f64; 4] = [250.0, 290.0, 400.0, 320.0];
/// A place on the page where nothing is drawn.
const ANYWHERE: [f64; 4] = [480.0, 60.0, 560.0, 120.0];

impl Marks {
    fn text(mut self, s: &str) -> Marks {
        self.text.push(s.to_owned());
        self
    }

    fn region(mut self, page: u32, rect: [f64; 4]) -> Marks {
        self.regions.push(Region {
            page,
            rect,
            fill: FILL,
        });
        self
    }

    /// A region of [`Marks::redact_regions`] on page `page` (from 1).
    fn redact_region(mut self, page: u32, rect: [f64; 4]) -> Marks {
        self.redact_regions.push(Region {
            page,
            rect,
            fill: FILL,
        });
        self
    }

    /// What the mode redact marks and checks: the regions and those of [`Marks::redact_regions`].
    pub fn redact_marks(&self) -> Marks {
        let mut m = self.clone();
        m.regions.extend(self.redact_regions.iter().cloned());
        m
    }

    fn scrub(mut self) -> Marks {
        self.scrub = true;
        self
    }

    fn image(mut self, data: &[u8]) -> Marks {
        self.image_sha256.push(sha256_hex(data));
        self
    }

    fn keep(mut self, page: u32, text: &str) -> Marks {
        assert!(
            !text.trim().is_empty(),
            "a text that must stay is not empty"
        );
        self.keep.push((page, text.to_owned()));
        self
    }

    /// An image (the SHA-256 of its samples) that was not marked everywhere and must stay where it
    /// was not marked.
    fn keep_image(mut self, samples: &[u8]) -> Marks {
        self.keep_images.push(sha256_hex(samples));
        self
    }

    /// What must stay, one line each: a page, a tab and a text, or `image`, a tab and the SHA-256
    /// of an image's samples. Empty when nothing must.
    pub fn keep_tsv(&self) -> String {
        let texts = self
            .keep
            .iter()
            .map(|(page, text)| format!("{page}\t{text}\n"));
        let images = self.keep_images.iter().map(|hex| format!("image\t{hex}\n"));
        texts.chain(images).collect()
    }

    /// What a run of the scrub alone (no redaction of the pages) must have taken out: the needles of
    /// the document data (metadata, bookmarks, attachments), every place of the scrub, and what
    /// must stay. Text, field values, images and regions are left to the redaction.
    pub fn scrub_marks(&self) -> Marks {
        Marks {
            metadata: self.metadata.clone(),
            bookmarks: self.bookmarks.clone(),
            attachments: self.attachments.clone(),
            scrub: true,
            // The defaults of the dialog beyond the verifier's set, and multimedia (always).
            scrub_places: vec!["destinations", "page_labels", "threads", "media"],
            keep: self.keep.clone(),
            keep_images: self.keep_images.clone(),
            ..Marks::default()
        }
    }

    /// What the flatten mode of the chain must take out: every needle and region of the case (its
    /// regions are burned into the images) and the scrub of the scrub mode. Nothing must stay: a
    /// page made flat keeps no text and no image of its own.
    pub fn flatten_marks(&self) -> Marks {
        let scrubbed = self.scrub_marks();
        Marks {
            scrub: true,
            scrub_places: scrubbed.scrub_places,
            keep: Vec::new(),
            keep_images: Vec::new(),
            ..self.clone()
        }
    }

    /// The marks as the spec of the engine's self-check: the same needles by kind, the regions
    /// (pages from 0) with their fill, and the whole scrub when the document data is scrubbed.
    pub fn check_spec(&self) -> partridge_protocol::CheckSpec {
        use partridge_protocol::{CheckRegion, CheckSpec, Needle, NeedleKind, ScrubSet};
        let mut needles = Vec::new();
        for (kind, values) in [
            (NeedleKind::Text, &self.text),
            (NeedleKind::Metadata, &self.metadata),
            (NeedleKind::Field, &self.fields),
            (NeedleKind::Bookmark, &self.bookmarks),
            (NeedleKind::Attachment, &self.attachments),
        ] {
            needles.extend(values.iter().map(|v| Needle::text(kind, v)));
        }
        for hex in &self.image_sha256 {
            let bytes = (0..hex.len() / 2)
                .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("a hex digest"))
                .collect();
            needles.push(Needle {
                kind: NeedleKind::ImageSha256,
                bytes,
            });
        }
        let places = self
            .scrub_places
            .iter()
            .filter_map(|p| ScrubSet::from_name(p))
            .fold(ScrubSet::NONE, ScrubSet::union);
        CheckSpec {
            scrub: if self.scrub {
                ScrubSet::SCRUBBED.union(places)
            } else {
                places
            },
            needles,
            regions: self
                .regions
                .iter()
                .map(|r| CheckRegion {
                    page: r.page - 1,
                    rect: r.rect.map(|v| v as f32),
                    fill: r.fill,
                })
                .collect(),
        }
    }

    /// The marks as a spec of the redaction verifier (`redaction-verify --spec`): the needles by
    /// kind, the regions with their fill colour, and `scrubbed`.
    pub fn spec_json(&self) -> String {
        let mut out = String::from("{");
        let mut first = true;
        let mut list = |out: &mut String, key: &str, values: &[String]| {
            if values.is_empty() {
                return;
            }
            if !first {
                out.push_str(", ");
            }
            first = false;
            let _ = write!(out, "\"{key}\": [");
            for (i, v) in values.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&json_string(v));
            }
            out.push(']');
        };
        list(&mut out, "text", &self.text);
        list(&mut out, "metadata", &self.metadata);
        list(&mut out, "fields", &self.fields);
        list(&mut out, "bookmarks", &self.bookmarks);
        list(&mut out, "attachments", &self.attachments);
        list(&mut out, "image_sha256", &self.image_sha256);
        let mut parts: Vec<String> = Vec::new();
        if !self.regions.is_empty() {
            let regions: Vec<String> = self
                .regions
                .iter()
                .map(|r| {
                    format!(
                        "{{\"page\": {}, \"rect\": [{}, {}, {}, {}], \"fill\": \"#{:02x}{:02x}{:02x}\"}}",
                        r.page,
                        num(r.rect[0]),
                        num(r.rect[1]),
                        num(r.rect[2]),
                        num(r.rect[3]),
                        r.fill[0],
                        r.fill[1],
                        r.fill[2]
                    )
                })
                .collect();
            parts.push(format!("\"regions\": [{}]", regions.join(", ")));
        }
        if self.scrub {
            parts.push("\"scrubbed\": true".into());
        }
        // The places the verifier checks by what a dictionary is.
        let known = [
            "annot_authors",
            "annot_contents",
            "popups",
            "form",
            "signatures",
            "media",
        ];
        let places: Vec<String> = self
            .scrub_places
            .iter()
            .filter(|p| known.contains(p))
            .map(|p| format!("\"{p}\""))
            .collect();
        if !places.is_empty() {
            parts.push(format!("\"scrubbed_places\": [{}]", places.join(", ")));
        }
        for p in parts {
            if out.len() > 1 {
                out.push_str(", ");
            }
            out.push_str(&p);
        }
        out.push('}');
        out
    }
}

/// One input of the redaction chain.
#[derive(Debug, Clone)]
pub struct Case {
    /// `<hiding place>.<variant>`, also the file name (with `.pdf`).
    pub name: String,
    pub class: Class,
    /// The hiding place, in a few words.
    pub what: &'static str,
    pub pdf: Vec<u8>,
    pub marks: Marks,
}

/// Every case: the app's own files first, then the hiding places.
pub fn redaction_cases() -> Vec<Case> {
    let mut all = own_cases();
    all.extend(corpus_cases());
    all
}

/// The app's own test files, each with a mark over a blank corner and a text it does not hold.
pub fn own_cases() -> Vec<Case> {
    // The bottom left corner of these pages is blank: the demo content starts at 36 points.
    let corner = |marks: Marks| {
        let mut m = marks.text("Partridge absent phrase");
        m.regions.push(Region {
            page: 1,
            rect: [4.0, 4.0, 28.0, 28.0],
            fill: [255, 255, 255],
        });
        m
    };
    let own = |name: &str, what: &'static str, pdf: Vec<u8>| Case {
        name: format!("own-{name}"),
        class: Class::Own,
        what,
        pdf,
        marks: corner(Marks::default()),
    };
    vec![
        own(
            "simple",
            "three plain pages of text (simple_pdf)",
            crate::simple_pdf(3),
        ),
        own(
            "mixed-sizes",
            "pages of other sizes (mixed_size_pdf)",
            crate::mixed_size_pdf(),
        ),
        own(
            "turned",
            "turned and cropped pages (turned_pdf)",
            crate::turned_pdf(),
        ),
        own(
            "fonts",
            "the standard fonts (fonts_pdf)",
            crate::fonts_pdf(),
        ),
        own("rtl", "right-to-left text (rtl_pdf)", crate::rtl_pdf()),
        own(
            "forms",
            "a form with every kind of field (forms_pdf)",
            crate::forms_pdf(),
        ),
        own(
            "annotated",
            "annotations of the reader (annotated_pdf)",
            crate::annotated_pdf(),
        ),
        own(
            "features",
            "outline, links, an attachment (features_pdf)",
            crate::features_pdf(),
        ),
        own(
            "signed",
            "a signed document (signed_pdf)",
            crate::signed_pdf(),
        ),
    ]
}

/// The hiding places, each in its variants.
pub fn corpus_cases() -> Vec<Case> {
    let mut out = Vec::new();
    for place in places() {
        for &variant in place.variants {
            let mut doc = (place.build)();
            out.push(Case {
                name: format!("{}.{}", place.name, variant.name()),
                class: Class::Corpus,
                what: place.what,
                pdf: doc.write(variant),
                marks: std::mem::take(&mut doc.marks),
            });
        }
    }
    out
}

// --- The hiding places ---------------------------------------------------------------------------

const TWO: &[Variant] = &[Variant::Plain, Variant::Compressed];
const ALL: &[Variant] = &[
    Variant::Plain,
    Variant::Compressed,
    Variant::ObjectStreams,
    Variant::Updated,
];
const ONE: &[Variant] = &[Variant::Plain];

struct Place {
    name: &'static str,
    what: &'static str,
    variants: &'static [Variant],
    build: fn() -> Doc,
}

fn places() -> Vec<Place> {
    macro_rules! place {
        ($name:literal, $what:literal, $variants:expr, $build:expr) => {
            Place {
                name: $name,
                what: $what,
                variants: $variants,
                build: $build,
            }
        };
    }
    vec![
        // Text on the page.
        place!("text-run", "the name as one run of Helvetica text", ALL, text_run),
        place!("text-inside-run", "the name inside a longer run, with text before and after it", TWO, text_inside_run),
        place!("text-kerned", "the name in pieces of a TJ array with kerning", TWO, text_kerned),
        place!("text-reordered", "the name drawn letter by letter from the right", TWO, text_reordered),
        place!("text-glyph-codes", "the name in two-byte glyph codes of a subset Type0 font with ToUnicode", TWO, text_glyph_codes),
        place!("text-actualtext", "the name in /ActualText of marked content over the glyphs", TWO, text_actualtext),
        place!("text-ocr-invisible", "a scanned page: an image and the name as invisible OCR text (render mode 3)", TWO, text_ocr_invisible),
        place!("text-white", "the name in white text", TWO, text_white),
        place!("text-clipped", "the name clipped away by W, so no viewer shows it", TWO, text_clipped),
        place!("text-turned-90", "the name turned 90 degrees", TWO, text_turned_90),
        place!("text-turned-45", "the name turned 45 degrees", TWO, text_turned_45),
        place!("text-type3", "the name in a Type 3 font", TWO, text_type3),
        place!("text-cjk-horizontal", "a Japanese name in horizontal glyph codes (Identity-H)", TWO, text_cjk_horizontal),
        place!("text-cjk-vertical", "a Japanese name in vertical glyph codes (Identity-V)", TWO, text_cjk_vertical),
        place!("text-arabic", "an Arabic name, glyphs in visual order", TWO, text_arabic),
        place!("text-embedded-font", "the name in an embedded TrueType font that has every glyph", TWO, text_embedded_font),
        place!("text-hidden-layer", "the name in an optional content group that is off", TWO, text_hidden_layer),
        place!("form-once", "the name in a form XObject drawn once", TWO, form_once),
        place!("form-reused", "a form with the name drawn twice on page 1 and once on page 2; only one placement marked, the others must stay", ALL, form_reused),
        place!("text-ligature", "the name starts with a ligature glyph (one code for two letters) right after kept text in the same run", TWO, text_ligature),
        place!("form-bbox-clipped", "the name in a form whose /BBox clips it away", TWO, form_bbox_clipped),
        place!("type3-shared", "a Type 3 font used on two pages, the name on page 1", TWO, type3_shared),
        // Pages and coordinates.
        place!("page-rotate", "the name on a page with /Rotate 90", TWO, page_rotate),
        place!("page-cropbox", "the name on a page whose CropBox does not start at zero", TWO, page_cropbox),
        place!("page-userunit", "the name on a page with /UserUnit 2", TWO, page_userunit),
        place!("page-giant", "the name on a page of 14 400 by 14 400 points", ONE, page_giant),
        // Annotations and fields.
        place!("annot-freetext", "a FreeText annotation with the name in /Contents and its appearance", ALL, annot_freetext),
        place!("annot-note-popup", "a note with the name in /Contents and /RC, and its pop-up", ALL, annot_note_popup),
        place!("annot-link-uri", "a link whose address holds the name", ALL, annot_link_uri),
        place!("annot-other-state", "a stamp whose down appearance (/D) draws the name", ALL, annot_other_state),
        place!("field-text", "a text field with the name in /V, a number in /DV, and its appearance", ALL, field_text),
        place!("field-no-appearance", "a text field with the name in /V and no appearance", ALL, field_no_appearance),
        place!("field-choice-options", "a combo box with the name in /Opt", ALL, field_choice_options),
        place!("field-checkbox", "a check box whose on state and value are the name", TWO, field_checkbox),
        place!("field-radio", "radio buttons whose states and options are the name", TWO, field_radio),
        place!("field-pushbutton", "a push button whose caption (/MK /CA) and appearance are the name", TWO, field_pushbutton),
        place!("field-signature", "a signature field whose value names the signer", TWO, field_signature),
        place!("field-tooltip", "a text field whose tooltip (/TU) is the name", TWO, field_tooltip),
        place!("field-javascript", "a text field whose JavaScript action holds the name", TWO, field_javascript),
        place!("annot-freetext-no-appearance", "a FreeText annotation with the name in /Contents and no appearance", TWO, annot_freetext_no_appearance),
        place!("annot-file-attachment", "a file attachment annotation whose file and description hold the name", TWO, annot_file_attachment),
        place!("annot-highlight", "a highlight over the name, with the name in its /Contents", TWO, annot_highlight),
        place!("annot-redact", "an unapplied redaction annotation of another program, with the name as /OverlayText", TWO, annot_redact),
        // Document data.
        place!("doc-info", "the name in the Info dictionary (in the updated variant only in the Info of the older revision)", ALL, doc_info),
        place!("doc-info-two-revisions", "the name in the Info dictionary of an older revision and of the current one", ONE, doc_info_two_revisions),
        place!("doc-xmp", "the name in the XMP of the catalog", ALL, doc_xmp),
        place!("image-xmp", "the name in the XMP of an image", TWO, image_xmp),
        place!("doc-pieceinfo", "the name in /PieceInfo, private data of an application", ALL, doc_pieceinfo),
        place!("page-thumbnail", "a thumbnail of a page that shows the name", TWO, page_thumbnail),
        place!("doc-bookmark", "the name as the title of a bookmark", ALL, doc_bookmark),
        place!("doc-attachment", "an attached file that holds the name, and its description", ALL, doc_attachment),
        place!("doc-structure", "the name in /Alt and /ActualText of the structure tree", ALL, doc_structure),
        place!("doc-named-dest", "the name as a named destination", ALL, doc_named_dest),
        // File structure.
        place!("old-revision", "the name only in an older revision of the page content", ONE, old_revision),
        place!("orphan-object", "the name in an object that nothing refers to", TWO, orphan_object),
        place!("orphan-in-update", "the name in an object that an incremental update adds and nothing uses", ONE, orphan_in_update),
        place!("linearized-damaged", "the name in a file that starts with a linearization dictionary whose hint tables are missing (damaged on purpose)", ONE, linearized),
        place!("encrypted", "a title in the clear XMP of a file protected with an empty user password", ONE, encrypted),
        // Images.
        place!("flatten-shared-resources", "two pages that share their resources; an image and the name only on the first, which the mode flatten makes flat alone", ONE, flatten_shared_resources),
        place!("image-two-colours", "an RGB image whose left half is the secret, marked over that half", ALL, image_two_colours),
        place!("image-soft-mask", "a flat image whose soft mask holds a shape", TWO, image_soft_mask),
        place!("image-stencil", "a stencil mask with a shape", TWO, image_stencil),
        place!("image-inline", "an inline image with a shape", TWO, image_inline),
        place!("image-jpeg", "a JPEG picture", TWO, image_jpeg),
        place!("image-ccitt", "a 1-bit CCITT image with a black block", TWO, image_ccitt),
        place!("image-mirrored", "an image drawn mirrored and upside down", TWO, image_mirrored),
        place!("image-in-form", "an image inside a form XObject", TWO, image_in_form),
        place!("image-in-pattern", "an image inside a tiling pattern", TWO, image_in_pattern),
        place!("image-reused", "an image drawn twice on page 1 and once on page 2; only one placement marked", TWO, image_reused),
        place!("image-jpx", "a JPEG 2000 image with a black square", TWO, image_jpx),
        place!("image-jbig2", "a JBIG2 image (generic region, MMR) with a black square", TWO, image_jbig2),
        // Partial redaction of images (only the samples under a region go): turned pictures, a
        // region over the edge of one, and the kinds of samples that are written again.
        place!("image-turned", "an image drawn a quarter turn and one drawn turned 30 degrees, each marked inside", TWO, image_turned),
        place!("image-edge", "an image whose right part a region covers, running off its edge", TWO, image_edge),
        place!("image-16bit", "a 16-bit RGB image marked inside", TWO, image_16bit),
        place!("image-indexed", "an indexed image marked inside", TWO, image_indexed),
        place!("image-cmyk", "a CMYK image marked inside", TWO, image_cmyk),
        // The places the first self-check did not read (the probes of its review); each also a
        // case for the differential rule (the self-check is never clean where the verifier gives 1).
        place!("image-jpeg-comment", "a JPEG behind Flate whose comment segment holds the name", ONE, image_jpeg_comment),
        place!("annot-rich-text-tags", "a note whose /RC splits the name with tags, and no /Contents", TWO, annot_rich_text_tags),
        place!("font-differences-unused", "a font the page lists and does not use, whose /Differences glyph names spell the name", TWO, font_differences_unused),
        place!("annot-appearance-glyph-codes", "a stamp whose appearance draws the name in glyph codes of a subset font (codes in glyph order)", TWO, annot_appearance_glyph_codes),
        // The places of the second review: appearances whose text only a reading through fonts
        // that cuts codes as the font does finds.
        place!("annot-appearance-without-subtype", "a stamp whose appearance stream has no /Subtype /Form, in glyph codes of a subset font", TWO, annot_appearance_without_subtype),
        place!("annot-appearance-simple-font-map", "a stamp in a simple font whose ToUnicode map declares two-byte codes (its one-byte entries spell the name)", TWO, annot_appearance_simple_font_map),
        place!("annot-appearance-identity-map", "a stamp in Identity-H whose ToUnicode map declares one-byte codes (its two-byte entries spell the name)", TWO, annot_appearance_identity_map),
        // The places of the third review: a ToUnicode map read together with the encoding, code
        // by code, and letters drawn right to left.
        place!("annot-appearance-partial-map", "a stamp in Helvetica whose ToUnicode map has the first letter only (the rest come from WinAnsi)", TWO, annot_appearance_partial_map),
        place!("annot-appearance-empty-map-entries", "a stamp whose ToUnicode map gives every other code an empty destination (PDFium reads those from WinAnsi)", TWO, annot_appearance_empty_map_entries),
        place!("text-tj-reversed", "the letters of the name in reverse order in one TJ, each kerned back past the one before", TWO, text_tj_reversed),
        place!("form-winansi-undrawn", "a form the page lists and does not draw, with a WinAnsi apostrophe in the name", TWO, form_winansi_undrawn),
        place!("field-widget-without-ft", "a widget with a name and a value and no /FT or /Parent", TWO, field_widget_without_ft),
        place!("doc-xfa-reference", "XFA data whose name has a character reference between its words", ONE, doc_xfa_reference),
        place!("filter-parms-by-reference", "XMP whose /DecodeParms (a PNG predictor) is a reference", ONE, filter_parms_by_reference),
        place!("text-compatibility", "the name in full-width letters and a phrase in mathematical letters in the document data", TWO, text_compatibility),
        place!("doc-launch-attachment", "a Launch action and a file attachment annotation, the document data scrubbed", ONE, doc_launch_attachment),
        // The partial redaction of text: words taken out of their runs, the rest of each run
        // kept where it was (the word redactions of the verifier's review sets, made by the engine).
        place!("text-partial-words", "five lines, each with a word taken out of the middle of its run by a region of the word's box; the words before and after stay", TWO, text_partial_words),
        place!("text-partial-words-wide", "the five lines, each region a point larger than its word", TWO, text_partial_words_wide),
        place!("text-partial-backgrounds", "a word taken out of a run over a white page, a rule through the row, a shaded cell and a grid below", TWO, text_partial_backgrounds),
        place!("text-partial-spacing", "a word taken out of runs with kerning, character spacing, word spacing, horizontal scaling and rise", TWO, text_partial_spacing),
    ]
}

// --- The partial redaction of text ---------------------------------------------------------------

/// The lines of the word redactions (before, the word, after) and the needle of each word.
const PARTIAL_LINES: [(&str, &str, &str, &str); 5] = [
    ("Contact: Ola ", "Nordmann,", " Storgata 1", "Nordmann"),
    ("Mail til ", "Nordmann", " i dag", "Nordmann"),
    ("Navn: ", "Kari", " og mer", "Kari"),
    ("Konto 1234 ", "5678", " 90", "5678"),
    ("Til ", "Kari Nordmann", ", Oslo", "Kari Nordmann"),
];

/// The five lines of [`PARTIAL_LINES`] (Helvetica 11, from y 600 down), each word marked by its
/// box grown by `margin` points, the words before and after kept.
fn partial_words(margin: f64) -> Doc {
    let size = 11.0;
    let mut content = String::new();
    let mut marks = Marks::default();
    for (i, (before, word, after, needle)) in PARTIAL_LINES.iter().enumerate() {
        let y = 600.0 - 40.0 * i as f64;
        content.push_str(&line(72.0, y, size, &format!("{before}{word}{after}")));
        let x = 72.0 + helvetica_width(before, size);
        let r = [
            x - margin,
            y - 0.21 * size - margin,
            x + helvetica_width(word, size) + margin,
            y + 0.72 * size + margin,
        ];
        if !marks.text.iter().any(|t| t == needle) {
            marks = marks.text(needle);
        }
        marks = marks
            .region(1, r)
            .keep(1, before.trim())
            .keep(1, after.trim_start_matches([',', ' ']).trim());
    }
    let mut d = Doc::new();
    d.page(&content, "", "");
    d.marks = marks;
    d
}

fn text_partial_words() -> Doc {
    partial_words(0.0)
}

fn text_partial_words_wide() -> Doc {
    partial_words(1.0)
}

fn text_partial_backgrounds() -> Doc {
    let size = 11.0;
    let (before, word, after) = ("Contact: Ola ", "Nordmann", " Storgata 1");
    let text = format!("{before}{word}{after}");
    // A background drawn before the text of each line (y of the baseline).
    let backgrounds: [fn(f64) -> String; 5] = [
        |_| String::new(),
        |y| format!("1 g 60 {} 440 30 re f 0 g\n", num(y - 10.0)),
        |y| format!("0.5 w 0 G 60 {} m 500 {} l S\n", num(y + 4.0), num(y + 4.0)),
        |y| format!("0.9 g 60 {} 440 28 re f 0 g\n", num(y - 9.0)),
        |y| {
            format!(
                "0.5 w 0 G 60 {a} m 500 {a} l S 60 {b} m 500 {b} l S\n",
                a = num(y - 6.0),
                b = num(y - 14.0)
            )
        },
    ];
    let mut content = String::new();
    let mut marks = Marks::default().text(word);
    for (i, bg) in backgrounds.iter().enumerate() {
        let y = 600.0 - 50.0 * i as f64;
        content.push_str(&bg(y));
        content.push_str(&line(72.0, y, size, &text));
        let x = 72.0 + helvetica_width(before, size);
        marks = marks.region(
            1,
            [
                x,
                y - 0.21 * size,
                x + helvetica_width(word, size),
                y + 0.72 * size,
            ],
        );
    }
    let mut d = Doc::new();
    d.page(&content, "", "");
    d.marks = marks.keep(1, "Contact: Ola").keep(1, "Storgata 1");
    d
}

fn text_partial_spacing() -> Doc {
    let size = 11.0;
    let (before, word, after) = ("Contact: Ola ", "Nordmann", " Storgata 1");
    // Where the word starts and ends on a line of `before`, `word` and `after` drawn from 72 with
    // character spacing `tc`, word spacing `tw` and horizontal scaling `tz` (percent), and a kern
    // of `kern` thousandths before the word and none inside it.
    let span = |tc: f64, tw: f64, tz: f64, kern: f64| -> (f64, f64) {
        let width = |s: &str| -> f64 {
            s.chars()
                .map(|c| {
                    helvetica_width(&c.to_string(), size) + tc + if c == ' ' { tw } else { 0.0 }
                })
                .sum::<f64>()
                * tz
                / 100.0
        };
        let x = 72.0 + width(before) - kern * size / 1000.0 * tz / 100.0;
        (x, x + width(word))
    };
    let lines: [(String, (f64, f64), f64); 5] = [
        (
            "BT /F1 11 Tf 72 600 Td [(Contact: Ola ) -150 (Nord) 0 (mann) 90 ( Storgata 1)] TJ ET\n"
                .to_string(),
            span(0.0, 0.0, 100.0, -150.0),
            0.0,
        ),
        (
            format!("BT /F1 11 Tf 72 550 Td 0 Tw 100 Tz 0 Ts 1.5 Tc ({before}{word}{after}) Tj ET\n"),
            span(1.5, 0.0, 100.0, 0.0),
            0.0,
        ),
        (
            format!("BT /F1 11 Tf 72 500 Td 0 Tc 100 Tz 0 Ts 8 Tw ({before}{word}{after}) Tj ET\n"),
            span(0.0, 8.0, 100.0, 0.0),
            0.0,
        ),
        (
            format!("BT /F1 11 Tf 72 450 Td 0 Tc 0 Tw 0 Ts 130 Tz ({before}{word}{after}) Tj ET\n"),
            span(0.0, 0.0, 130.0, 0.0),
            0.0,
        ),
        (
            format!("BT /F1 11 Tf 72 400 Td 0 Tc 0 Tw 100 Tz 4 Ts ({before}{word}{after}) Tj ET\n"),
            span(0.0, 0.0, 100.0, 0.0),
            4.0,
        ),
    ];
    let mut content = String::new();
    let mut marks = Marks::default().text(word);
    for (i, (text, (x0, x1), rise)) in lines.iter().enumerate() {
        content.push_str(text);
        let y = 600.0 - 50.0 * i as f64 + rise;
        marks = marks.region(1, [*x0, y - 0.21 * size, *x1, y + 0.72 * size]);
    }
    let mut d = Doc::new();
    d.page(&content, "", "");
    d.marks = marks.keep(1, "Contact: Ola").keep(1, "Storgata 1");
    d
}

// --- The documents -------------------------------------------------------------------------------

/// The text of the line above the secret, and the one below it, that must stay.
const ABOVE: &str = "Quarterly report";
const BELOW: &str = "Kept line";

/// A page with a line above and below, and `middle` drawn between them (at y 700).
fn three_lines(middle: &str) -> String {
    format!(
        "{}{middle}{}",
        line(72.0, 740.0, 12.0, ABOVE),
        line(72.0, 660.0, 12.0, BELOW)
    )
}

fn text_run() -> Doc {
    let mut d = Doc::new();
    d.page(&three_lines(&line(72.0, 700.0, 12.0, NAME)), "", "");
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME));
    d
}

fn text_inside_run() -> Doc {
    let before = "Name: ";
    let whole = format!("{before}{NAME}, see below");
    let mut d = Doc::new();
    d.page(&three_lines(&line(72.0, 700.0, 12.0, &whole)), "", "");
    let x = 72.0 + helvetica_width(before, 12.0);
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(x, 700.0, 12.0, NAME));
    d
}

fn text_kerned() -> Doc {
    let content =
        three_lines("BT /F1 12 Tf 72 700 Td [(Ola) -250 ( Nor) 120 (dm) -40 (ann)] TJ ET\n");
    let mut d = Doc::new();
    d.page(&content, "", "");
    let w = helvetica_width(NAME, 12.0) + (250.0 - 120.0 + 40.0) * 12.0 / 1000.0;
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 696.0, 72.0 + w + 2.0, 712.0]);
    d
}

fn text_reordered() -> Doc {
    // Each letter at its place, drawn from the last to the first.
    let mut middle = String::new();
    let mut x = 72.0;
    let mut places = Vec::new();
    for c in NAME.chars() {
        places.push((x, c));
        x += helvetica_width(&c.to_string(), 12.0);
    }
    for (x, c) in places.iter().rev() {
        middle.push_str(&line(*x, 700.0, 12.0, &c.to_string()));
    }
    let mut d = Doc::new();
    d.page(&three_lines(&middle), "", "");
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME));
    d
}

fn text_glyph_codes() -> Doc {
    let mut d = Doc::new();
    let font = d.type0("ABCDEF+DejaVuSans", NAME, false);
    let content = three_lines(&format!(
        "BT /F2 12 Tf 72 700 Td {} Tj ET\n",
        cid_codes(NAME, NAME)
    ));
    d.page(&content, &format!("/F2 {font} 0 R"), "");
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 696.0, 72.0 + 0.6 * 12.0 * 12.0 + 2.0, 712.0]);
    d
}

fn text_actualtext() -> Doc {
    // The glyphs show a ligature-like stand-in; /ActualText says what they are.
    let content = three_lines(&format!(
        "/Span << /ActualText {} >> BDC BT /F1 12 Tf 72 700 Td (O. N.) Tj ET EMC\n",
        utf16_hex(NAME)
    ));
    let mut d = Doc::new();
    d.page(&content, "", "");
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, "O. N."));
    d
}

fn text_ocr_invisible() -> Doc {
    let mut d = Doc::new();
    // A "scan": a gray image over the page, with a darker band where the name is.
    let (w, h) = (61usize, 79usize);
    let mut samples = vec![235u8; w * h];
    for row in 9..11 {
        for col in 7..17 {
            samples[row * w + col] = 40;
        }
    }
    let im = d.image(w, h, 1, &samples, "");
    let scan = samples.clone();
    let content =
        format!("q 612 0 0 792 0 0 cm /Scan Do Q\nBT 3 Tr /F1 12 Tf 72 700 Td ({NAME}) Tj ET\n");
    d.page(&content, "", &format!("/XObject << /Scan {im} 0 R >>"));
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME))
        .image(&scan);
    d
}

fn text_white() -> Doc {
    let mut d = Doc::new();
    let content = three_lines(&format!("1 g {}0 g\n", line(72.0, 700.0, 12.0, NAME)));
    d.page(&content, "", "");
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME));
    d
}

fn text_clipped() -> Doc {
    let mut d = Doc::new();
    let content = three_lines(&format!(
        "q 500 500 10 10 re W n {}Q\n",
        line(72.0, 700.0, 12.0, NAME)
    ));
    d.page(&content, "", "");
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME));
    d
}

fn text_turned_90() -> Doc {
    let mut d = Doc::new();
    let content = three_lines(&format!(
        "BT /F1 12 Tf 0 1 -1 0 300 400 Tm ({NAME}) Tj ET\n"
    ));
    d.page(&content, "", "");
    let w = helvetica_width(NAME, 12.0);
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [300.0 - 12.0, 398.0, 300.0 + 4.0, 400.0 + w + 2.0]);
    d
}

fn text_turned_45() -> Doc {
    let mut d = Doc::new();
    let c = std::f64::consts::FRAC_1_SQRT_2;
    let content = three_lines(&format!(
        "BT /F1 12 Tf {c:.6} {c:.6} {:.6} {c:.6} 200 300 Tm ({NAME}) Tj ET\n",
        -c
    ));
    d.page(&content, "", "");
    let w = helvetica_width(NAME, 12.0);
    // The bounds of the turned box (advance by -3 .. 12 points up).
    let corners = [(0.0, -3.0), (w, -3.0), (0.0, 12.0), (w, 12.0)];
    let xs: Vec<f64> = corners.iter().map(|(u, v)| 200.0 + c * u - c * v).collect();
    let ys: Vec<f64> = corners.iter().map(|(u, v)| 300.0 + c * u + c * v).collect();
    let min = |v: &[f64]| v.iter().cloned().fold(f64::MAX, f64::min);
    let max = |v: &[f64]| v.iter().cloned().fold(f64::MIN, f64::max);
    d.marks = Marks::default().text(NAME).region(
        1,
        [
            min(&xs) - 2.0,
            min(&ys) - 2.0,
            max(&xs) + 2.0,
            max(&ys) + 2.0,
        ],
    );
    d
}

/// A Type 3 font whose glyphs are boxes, for the letters of `NAME` (codes from 65 on, in the order
/// the letters first appear).
fn type3_font(d: &mut Doc) -> u32 {
    let letters = distinct(NAME);
    let mut procs = String::new();
    let mut names = String::new();
    let mut widths = String::new();
    for c in &letters {
        let glyph = glyph_name(*c);
        let proc_ = if *c == ' ' {
            "300 0 d0\n".to_string()
        } else {
            "600 0 0 0 560 700 d1\n40 0 480 700 re f\n".to_string()
        };
        let n = d.stream("", proc_.as_bytes());
        let _ = write!(procs, "/{glyph} {n} 0 R ");
        let _ = write!(names, "/{glyph} ");
        widths.push_str(if *c == ' ' { "300 " } else { "600 " });
    }
    d.dict(&format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 600 700] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << {procs}>> /Encoding << /Type /Encoding /Differences [65 {names}] >> \
         /FirstChar 65 /LastChar {} /Widths [{widths}] /Resources << >> >>",
        64 + letters.len()
    ))
}

/// `NAME` in the codes of [`type3_font`], as a literal string.
fn type3_codes(text: &str) -> String {
    let letters = distinct(NAME);
    let mut s = String::from("(");
    for c in text.chars() {
        let i = letters
            .iter()
            .position(|x| *x == c)
            .expect("letter of the font");
        s.push((b'A' + i as u8) as char);
    }
    s.push(')');
    s
}

fn text_type3() -> Doc {
    let mut d = Doc::new();
    let f = type3_font(&mut d);
    let content = three_lines(&format!(
        "BT /T3 12 Tf 72 700 Td {} Tj ET\n",
        type3_codes(NAME)
    ));
    d.page(&content, &format!("/T3 {f} 0 R"), "");
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 697.0, 72.0 + 11.0 * 7.2 + 3.6 + 2.0, 711.0]);
    d
}

fn text_cjk_horizontal() -> Doc {
    let mut d = Doc::new();
    let font = d.type0("GHIJKL+NotoSansCJK", CJK_NAME, false);
    let content = three_lines(&format!(
        "BT /F2 16 Tf 72 700 Td {} Tj ET\n",
        cid_codes(CJK_NAME, CJK_NAME)
    ));
    d.page(&content, &format!("/F2 {font} 0 R"), "");
    d.marks = Marks::default()
        .text(CJK_NAME)
        .region(1, [70.0, 694.0, 72.0 + 4.0 * 0.6 * 16.0 + 2.0, 716.0]);
    d
}

fn text_cjk_vertical() -> Doc {
    let mut d = Doc::new();
    let font = d.type0("GHIJKL+NotoSansCJK", CJK_NAME, true);
    let content = three_lines(&format!(
        "BT /F2 16 Tf 400 600 Td {} Tj ET\n",
        cid_codes(CJK_NAME, CJK_NAME)
    ));
    d.page(&content, &format!("/F2 {font} 0 R"), "");
    // Vertical writing goes down from the origin, one em per glyph, centred on it.
    d.marks = Marks::default()
        .text(CJK_NAME)
        .region(1, [388.0, 600.0 - 4.0 * 16.0 - 4.0, 412.0, 604.0]);
    d
}

fn text_arabic() -> Doc {
    let mut d = Doc::new();
    let font = d.type0("MNOPQR+NotoNaskhArabic", ARABIC_NAME, false);
    let visual: String = ARABIC_NAME.chars().rev().collect();
    let content = three_lines(&format!(
        "BT /F2 14 Tf 72 700 Td {} Tj ET\n",
        cid_codes(ARABIC_NAME, &visual)
    ));
    d.page(&content, &format!("/F2 {font} 0 R"), "");
    let n = ARABIC_NAME.chars().count() as f64;
    d.marks = Marks::default()
        .text(ARABIC_NAME)
        .region(1, [70.0, 695.0, 72.0 + n * 0.6 * 14.0 + 2.0, 714.0]);
    d
}

/// One of the signature fonts of the app, which has every glyph of a Latin alphabet.
const EMBEDDED_TTF: &[u8] = include_bytes!("../../../assets/fonts/signature/Allura-Regular.ttf");

fn text_embedded_font() -> Doc {
    let mut d = Doc::new();
    let program = d.stream(&format!("/Length1 {}", EMBEDDED_TTF.len()), EMBEDDED_TTF);
    let descriptor = d.dict(&format!(
        "<< /Type /FontDescriptor /FontName /ABCDEF+Allura-Regular /Flags 32 \
         /FontBBox [-200 -300 1200 900] /ItalicAngle 0 /Ascent 900 /Descent -300 /CapHeight 700 \
         /StemV 80 /FontFile2 {program} 0 R >>"
    ));
    let widths = vec!["500"; 95].join(" ");
    let font = d.dict(&format!(
        "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Allura-Regular /FirstChar 32 \
         /LastChar 126 /Widths [{widths}] /Encoding /WinAnsiEncoding /FontDescriptor {descriptor} 0 R >>"
    ));
    let content = three_lines(&format!("BT /F3 14 Tf 72 700 Td ({NAME}) Tj ET\n"));
    d.page(&content, &format!("/F3 {font} 0 R"), "");
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 694.0, 72.0 + 12.0 * 7.0 + 2.0, 714.0]);
    d
}

fn text_hidden_layer() -> Doc {
    let mut d = Doc::new();
    let ocg = d.dict("<< /Type /OCG /Name (Draft notes) >>");
    let content = three_lines(&format!(
        "/OC /oc1 BDC {}EMC\n",
        line(72.0, 700.0, 12.0, NAME)
    ));
    d.page(&content, "", &format!("/Properties << /oc1 {ocg} 0 R >>"));
    d.catalog_extra = format!(
        " /OCProperties << /OCGs [{ocg} 0 R] /D << /Order [{ocg} 0 R] /OFF [{ocg} 0 R] >> >>"
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME));
    d
}

/// A form XObject that draws `content` with Helvetica as `/F1`, with a box of the whole page.
fn form(d: &mut Doc, content: &str, bbox: &str) -> u32 {
    let helv = d.helvetica();
    d.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [{bbox}] /Resources << /Font << /F1 {helv} 0 R >> >>"
        ),
        content.as_bytes(),
    )
}

fn form_once() -> Doc {
    let mut d = Doc::new();
    let fm = form(&mut d, &line(0.0, 0.0, 12.0, NAME), "0 -4 200 14");
    d.page(
        &three_lines("q 1 0 0 1 72 700 cm /Fm1 Do Q\n"),
        "",
        &format!("/XObject << /Fm1 {fm} 0 R >>"),
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME));
    d
}

fn form_reused() -> Doc {
    let mut d = Doc::new();
    let fm = form(&mut d, &line(0.0, 0.0, 12.0, NAME), "0 -4 200 14");
    let xo = format!("/XObject << /Fm1 {fm} 0 R >>");
    d.page(
        &three_lines("q 1 0 0 1 72 700 cm /Fm1 Do Q\nq 1 0 0 1 72 500 cm /Fm1 Do Q\n"),
        "",
        &xo,
    );
    d.page(&three_lines("q 1 0 0 1 72 700 cm /Fm1 Do Q\n"), "", &xo);
    // Only the first placement on page 1 is marked. The engine must take the name out of that
    // placement alone (a copy of the form for it) and leave the others: the name is no needle
    // of the whole file, the region says what must go, and the other placements must stay.
    d.marks = Marks::default()
        .region(1, text_box(72.0, 700.0, 12.0, NAME))
        .keep(1, NAME)
        .keep(2, NAME);
    d
}

fn form_bbox_clipped() -> Doc {
    let mut d = Doc::new();
    // The box is far from the text: no viewer draws it, text extraction may still read it.
    let fm = form(&mut d, &line(0.0, 0.0, 12.0, NAME), "300 300 310 310");
    d.page(
        &three_lines("q 1 0 0 1 72 700 cm /Fm1 Do Q\n"),
        "",
        &format!("/XObject << /Fm1 {fm} 0 R >>"),
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME));
    d
}

fn type3_shared() -> Doc {
    let mut d = Doc::new();
    let f = type3_font(&mut d);
    let res = format!("/T3 {f} 0 R");
    d.page(
        &three_lines(&format!(
            "BT /T3 12 Tf 72 700 Td {} Tj ET\n",
            type3_codes(NAME)
        )),
        &res,
        "",
    );
    d.page(
        &three_lines(&format!(
            "BT /T3 12 Tf 72 700 Td {} Tj ET\n",
            type3_codes("Ola")
        )),
        &res,
        "",
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 697.0, 72.0 + 11.0 * 7.2 + 3.6 + 2.0, 711.0]);
    d
}

fn page_rotate() -> Doc {
    let mut d = Doc::new();
    d.page_with(
        "[0 0 612 792]",
        &three_lines(&line(72.0, 700.0, 12.0, NAME)),
        "",
        "",
        " /Rotate 90",
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME));
    d
}

fn page_cropbox() -> Doc {
    let mut d = Doc::new();
    d.page_with(
        "[0 0 612 792]",
        &format!(
            "{}{}",
            line(150.0, 600.0, 12.0, NAME),
            line(150.0, 560.0, 12.0, BELOW)
        ),
        "",
        "",
        " /CropBox [100 100 512 692]",
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(150.0, 600.0, 12.0, NAME));
    d
}

fn page_userunit() -> Doc {
    let mut d = Doc::new();
    d.page_with(
        "[0 0 306 396]",
        &format!(
            "{}{}",
            line(36.0, 350.0, 12.0, NAME),
            line(36.0, 320.0, 12.0, BELOW)
        ),
        "",
        "",
        " /UserUnit 2",
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(36.0, 350.0, 12.0, NAME));
    d
}

fn page_giant() -> Doc {
    let mut d = Doc::new();
    d.page_with(
        "[0 0 14400 14400]",
        &format!(
            "{}{}",
            line(14000.0, 14000.0, 48.0, NAME),
            line(72.0, 72.0, 48.0, BELOW)
        ),
        "",
        "",
        "",
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(14000.0, 14000.0, 48.0, NAME));
    d
}

/// An appearance stream of `w` x `h` that draws `text` with Helvetica as `/Helv`.
fn appearance(d: &mut Doc, w: f64, h: f64, text: &str) -> u32 {
    let helv = d.helvetica();
    let content = format!("/Tx BMC BT /Helv 12 Tf 2 5 Td {} Tj ET EMC\n", lit(text));
    d.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 {} {}] /Resources << /Font << /Helv {helv} 0 R >> >>",
            num(w),
            num(h)
        ),
        content.as_bytes(),
    )
}

fn annot_freetext() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let ap = appearance(&mut d, 180.0, 24.0, NAME);
    let annot = d.dict(&format!(
        "<< /Type /Annot /Subtype /FreeText /Rect [72 600 252 624] /P {page} 0 R /Contents {} \
         /DA (/Helv 12 Tf 0 g) /F 4 /AP << /N {ap} 0 R >> >>",
        lit(NAME)
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{annot} 0 R]"),
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 598.0, 254.0, 626.0]);
    d
}

fn annot_note_popup() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let note = d.reserve();
    let popup = d.dict(&format!(
        "<< /Type /Annot /Subtype /Popup /Rect [300 500 500 600] /Parent {note} 0 R /Open false /F 28 >>"
    ));
    let rc = format!(
        "<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>{NAME}</p></body>"
    );
    d.set(
        note,
        Body::Dict(format!(
            "<< /Type /Annot /Subtype /Text /Rect [72 600 92 620] /P {page} 0 R /Contents {} /RC {} \
             /T (Reviewer) /Name /Comment /F 4 /Popup {popup} 0 R >>",
            utf16_hex(NAME),
            lit(&rc)
        )),
    );
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{note} 0 R {popup} 0 R]"),
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 598.0, 94.0, 622.0]);
    d
}

fn annot_link_uri() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let link = d.dict(&format!(
        "<< /Type /Annot /Subtype /Link /Rect [72 696 160 712] /P {page} 0 R /Border [0 0 0] \
         /A << /S /URI /URI (https://example.invalid/people/Ola%20Nordmann) >> >>"
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(&line(72.0, 700.0, 12.0, "Profile")),
        "",
        "",
        &format!(" /Annots [{link} 0 R]"),
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 694.0, 162.0, 714.0]);
    d
}

fn annot_other_state() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let normal = d.stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 180 24]",
        b"0.9 g 0 0 180 24 re f\n",
    );
    let down = appearance(&mut d, 180.0, 24.0, NAME);
    let stamp = d.dict(&format!(
        "<< /Type /Annot /Subtype /Stamp /Rect [72 600 252 624] /P {page} 0 R /Name /Draft /F 4 \
         /AP << /N {normal} 0 R /D {down} 0 R >> >>"
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{stamp} 0 R]"),
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 598.0, 254.0, 626.0]);
    d
}

/// A text field (a merged field and widget) on the page `page`.
fn text_field(d: &mut Doc, page: u32, value: &str, default: Option<&str>, ap: bool) -> u32 {
    let helv = d.helvetica();
    let appearance = if ap {
        let n = appearance(d, 180.0, 22.0, value);
        format!(" /AP << /N {n} 0 R >>")
    } else {
        String::new()
    };
    let dv = default
        .map(|v| format!(" /DV {}", lit(v)))
        .unwrap_or_default();
    let field = d.dict(&format!(
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (holder) /V {}{dv} /Rect [72 600 252 622] \
         /P {page} 0 R /F 4 /DA (/Helv 12 Tf 0 g){appearance} >>",
        lit(value)
    ));
    let need = if ap { "" } else { " /NeedAppearances true" };
    d.catalog_extra = format!(
        " /AcroForm << /Fields [{field} 0 R] /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv {helv} 0 R >> >>{need} >>"
    );
    field
}

fn field_text() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let field = text_field(&mut d, page, NAME, Some(NUMBER), true);
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{field} 0 R]"),
    );
    let mut m = Marks::default().region(1, [70.0, 598.0, 254.0, 624.0]);
    m.fields = vec![NAME.into(), NUMBER.into()];
    d.marks = m;
    d
}

fn field_no_appearance() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let field = text_field(&mut d, page, NAME, None, false);
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{field} 0 R]"),
    );
    let mut m = Marks::default().region(1, [70.0, 598.0, 254.0, 624.0]);
    m.fields = vec![NAME.into()];
    d.marks = m;
    d
}

fn field_choice_options() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let helv = d.helvetica();
    let ap = appearance(&mut d, 180.0, 22.0, "Someone else");
    let field = d.dict(&format!(
        "<< /Type /Annot /Subtype /Widget /FT /Ch /Ff 131072 /T (person) /Opt [{} (Someone else)] \
         /V (Someone else) /Rect [72 600 252 622] /P {page} 0 R /F 4 /DA (/Helv 12 Tf 0 g) \
         /AP << /N {ap} 0 R >> >>",
        lit(NAME)
    ));
    d.catalog_extra = format!(
        " /AcroForm << /Fields [{field} 0 R] /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv {helv} 0 R >> >> >>"
    );
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{field} 0 R]"),
    );
    let mut m = Marks::default().region(1, [70.0, 598.0, 254.0, 624.0]);
    m.fields = vec![NAME.into()];
    d.marks = m;
    d
}

/// A page with the plain three lines and nothing in the middle.
fn plain_page(d: &mut Doc) -> u32 {
    d.page(&three_lines(""), "", "")
}

fn doc_info() -> Doc {
    let mut d = Doc::new();
    plain_page(&mut d);
    d.info = Some(format!(
        "<< /Title (Report about {NAME}) /Author {} /Subject (Case 2291) /Keywords ({NAME}; {NUMBER}) \
         /Producer (Partridge corpus) >>",
        utf16_hex(NAME)
    ));
    let mut m = Marks::default().scrub();
    m.metadata = vec![NAME.into(), NUMBER.into()];
    d.marks = m;
    d
}

fn xmp(creator: &str) -> String {
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
<rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\
<dc:creator><rdf:Seq><rdf:li>{creator}</rdf:li></rdf:Seq></dc:creator>\
</rdf:Description></rdf:RDF></x:xmpmeta>\n<?xpacket end=\"w\"?>"
    )
}

fn doc_xmp() -> Doc {
    let mut d = Doc::new();
    plain_page(&mut d);
    let meta = d.stream("/Type /Metadata /Subtype /XML", xmp(NAME).as_bytes());
    d.catalog_extra = format!(" /Metadata {meta} 0 R");
    let mut m = Marks::default().scrub();
    m.metadata = vec![NAME.into()];
    d.marks = m;
    d
}

fn image_xmp() -> Doc {
    let mut d = Doc::new();
    let meta = d.stream("/Type /Metadata /Subtype /XML", xmp(NAME).as_bytes());
    let im = d.image(8, 8, 1, &[128u8; 64], &format!(" /Metadata {meta} 0 R"));
    d.page(
        &three_lines("q 100 0 0 100 300 400 cm /Im1 Do Q\n"),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    let mut m = Marks::default().scrub();
    m.metadata = vec![NAME.into()];
    d.marks = m;
    d
}

fn doc_pieceinfo() -> Doc {
    let mut d = Doc::new();
    let private = d.stream(
        "",
        format!("%AI private data\n/Creator ({NAME}) def\n").as_bytes(),
    );
    d.page_with(
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(
            " /PieceInfo << /Illustrator << /LastModified (D:20261201120000Z) /Private << /Owner {} /Data {private} 0 R >> >> >> /LastModified (D:20261201120000Z)",
            lit(NAME)
        ),
    );
    let mut m = Marks::default().scrub();
    m.metadata = vec![NAME.into()];
    d.marks = m;
    d
}

fn page_thumbnail() -> Doc {
    let mut d = Doc::new();
    // A thumbnail of the page, with a dark band where the name is drawn.
    let (w, h) = (31usize, 40usize);
    let mut samples = vec![255u8; w * h * 3];
    for row in 4..6 {
        for col in 3..9 {
            for k in 0..3 {
                samples[(row * w + col) * 3 + k] = 0;
            }
        }
    }
    let thumb = d.image(w, h, 3, &samples, "");
    d.page_with(
        "[0 0 612 792]",
        &three_lines(&line(72.0, 700.0, 12.0, NAME)),
        "",
        "",
        &format!(" /Thumb {thumb} 0 R"),
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME))
        .image(&samples)
        .scrub();
    d
}

fn doc_bookmark() -> Doc {
    let mut d = Doc::new();
    let page = plain_page(&mut d);
    let outlines = d.reserve();
    let item = d.dict(&format!(
        "<< /Title {} /Parent {outlines} 0 R /Dest [{page} 0 R /XYZ 0 792 0] >>",
        utf16_hex(NAME)
    ));
    d.set(
        outlines,
        Body::Dict(format!(
            "<< /Type /Outlines /First {item} 0 R /Last {item} 0 R /Count 1 >>"
        )),
    );
    d.catalog_extra = format!(" /Outlines {outlines} 0 R /PageMode /UseOutlines");
    let mut m = Marks::default().scrub();
    m.bookmarks = vec![NAME.into()];
    d.marks = m;
    d
}

fn doc_attachment() -> Doc {
    let mut d = Doc::new();
    plain_page(&mut d);
    let body = format!("Notes about {NAME}, number {NUMBER}.\n");
    let ef = d.stream(
        &format!(
            "/Type /EmbeddedFile /Subtype /text#2Fplain /Params << /Size {} >>",
            body.len()
        ),
        body.as_bytes(),
    );
    let spec = d.dict(&format!(
        "<< /Type /Filespec /F (notes.txt) /UF (notes.txt) /Desc {} /EF << /F {ef} 0 R >> >>",
        lit(&format!("Background on {NUMBER}"))
    ));
    d.catalog_extra = format!(" /Names << /EmbeddedFiles << /Names [(notes.txt) {spec} 0 R] >> >>");
    let mut m = Marks::default().scrub();
    m.attachments = vec![NAME.into(), NUMBER.into()];
    d.marks = m;
    d
}

fn doc_structure() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let root = d.reserve();
    let elem = d.dict(&format!(
        "<< /Type /StructElem /S /Figure /P {root} 0 R /Pg {page} 0 R /K 0 /Alt {} /ActualText {} >>",
        lit(&format!("Photo of {NAME}")),
        utf16_hex(NAME)
    ));
    d.set(
        root,
        Body::Dict(format!(
            "<< /Type /StructTreeRoot /K [{elem} 0 R] /ParentTree << /Nums [0 [{elem} 0 R]] >> /ParentTreeNextKey 1 >>"
        )),
    );
    let content = three_lines("/Figure << /MCID 0 >> BDC 0.5 g 300 400 100 100 re f 0 g EMC\n");
    d.page_at(page, "[0 0 612 792]", &content, "", "", " /StructParents 0");
    d.catalog_extra = format!(" /StructTreeRoot {root} 0 R /MarkInfo << /Marked true >>");
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [298.0, 398.0, 402.0, 502.0]);
    d
}

fn doc_named_dest() -> Doc {
    let mut d = Doc::new();
    let page = plain_page(&mut d);
    d.catalog_extra = format!(
        " /Names << /Dests << /Names [{} [{page} 0 R /XYZ 0 792 0]] >> >>",
        lit(NAME)
    );
    d.marks = Marks::default().text(NAME).scrub();
    d
}

fn old_revision() -> Doc {
    let mut d = Doc::new();
    d.page(&three_lines(&line(72.0, 700.0, 12.0, NAME)), "", "");
    // The update replaces the content of the page (the first object made by `page`).
    let content = d.first_content.expect("a page");
    d.updates.push(vec![(
        content,
        Body::Stream {
            dict: String::new(),
            data: three_lines(&line(72.0, 700.0, 12.0, "Nothing here")).into_bytes(),
            raw: false,
        },
    )]);
    d.marks = Marks::default().text(NAME);
    d
}

fn orphan_object() -> Doc {
    let mut d = Doc::new();
    plain_page(&mut d);
    d.stream(
        "",
        format!("BT /F1 12 Tf 72 700 Td ({NAME}) Tj ET\n").as_bytes(),
    );
    d.dict(&format!("<< /Note {} >>", lit(NAME)));
    d.marks = Marks::default().text(NAME);
    d
}

fn orphan_in_update() -> Doc {
    let mut d = Doc::new();
    plain_page(&mut d);
    let n = d.next;
    d.updates.push(vec![(
        n,
        Body::Stream {
            dict: String::new(),
            data: format!("BT /F1 12 Tf 72 700 Td ({NAME}) Tj ET\n").into_bytes(),
            raw: false,
        },
    )]);
    d.marks = Marks::default().text(NAME);
    d
}

fn linearized() -> Doc {
    let mut d = Doc::new();
    d.page(&three_lines(&line(72.0, 700.0, 12.0, NAME)), "", "");
    d.linearized = true;
    d.marks = Marks::default()
        .text(NAME)
        .region(1, text_box(72.0, 700.0, 12.0, NAME));
    d
}

fn encrypted() -> Doc {
    let mut d = Doc::new();
    // The kit's protected file (RC4, empty user password) with an XMP stream that it keeps in the
    // clear (`/EncryptMetadata false`); the secret is the title in the XMP.
    d.verbatim = Some(crate::encrypted_xmp_pdf("", true));
    let mut m = Marks::default().region(1, [4.0, 4.0, 28.0, 28.0]).scrub();
    m.metadata = vec![crate::XMP_CATALOG_TITLE.into()];
    d.marks = m;
    d
}

// Images.

fn two_colour_samples() -> Vec<u8> {
    // 100 x 50 RGB: the left half one colour (the secret), the right half another.
    let mut s = Vec::with_capacity(100 * 50 * 3);
    for _row in 0..50 {
        for col in 0..100 {
            s.extend_from_slice(if col < 50 {
                &[10, 20, 30]
            } else {
                &[200, 100, 50]
            });
        }
    }
    s
}

/// Two pages with one dictionary of resources between them: the first draws the name and an image
/// that the second does not use. The mode flatten makes the first page flat alone: the image must
/// go from the file although the page that stays names the same resources.
fn flatten_shared_resources() -> Doc {
    let mut d = Doc::new();
    let helv = d.helvetica();
    let im = d.image(100, 50, 3, &two_colour_samples(), "");
    let shared = d.dict(&format!(
        "<< /Font << /F1 {helv} 0 R >> /XObject << /Im1 {im} 0 R >> >>"
    ));
    for content in [
        three_lines(&format!(
            "{}q 200 0 0 100 72 400 cm /Im1 Do Q
",
            line(72.0, 700.0, 12.0, NAME)
        )),
        three_lines(""),
    ] {
        let n = d.reserve();
        let c = d.stream("", content.as_bytes());
        d.first_content.get_or_insert(c);
        d.set(
            n,
            Body::Dict(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources {shared} 0 R /Contents {c} 0 R >>"
            )),
        );
        d.pages.push(n);
    }
    d.marks = Marks::default().text(NAME).image(&two_colour_samples());
    d.marks.flatten_pages = vec![0];
    d
}

fn image_two_colours() -> Doc {
    let mut d = Doc::new();
    let im = d.image(100, 50, 3, &two_colour_samples(), "");
    d.page(
        &three_lines("q 200 0 0 100 72 400 cm /Im1 Do Q\n"),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    // The left half of the placement (72..172).
    d.marks = Marks::default()
        .region(1, [80.0, 410.0, 164.0, 490.0])
        .image(&two_colour_samples());
    d
}

/// A 32 x 32 gray shape: a cross.
fn cross(on: u8, off: u8) -> Vec<u8> {
    let mut s = vec![off; 32 * 32];
    for i in 0..32 {
        for j in 14..18 {
            s[i * 32 + j] = on;
            s[j * 32 + i] = on;
        }
    }
    s
}

fn image_soft_mask() -> Doc {
    let mut d = Doc::new();
    let mask = d.image(32, 32, 1, &cross(255, 40), "");
    let mask_samples = cross(255, 40);
    let im = d.image(
        32,
        32,
        3,
        &[90u8; 32 * 32 * 3],
        &format!(" /SMask {mask} 0 R"),
    );
    d.page(
        &three_lines("q 128 0 0 128 72 380 cm /Im1 Do Q\n"),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [100.0, 408.0, 172.0, 480.0])
        .image(&mask_samples);
    d
}

/// 1-bit rows of a 16 x 16 shape: a filled square in the middle (bits of 1 are painted).
fn square_bits() -> Vec<u8> {
    let mut out = Vec::new();
    for row in 0..16 {
        let bits: u16 = if (4..12).contains(&row) { 0x0FF0 } else { 0 };
        out.extend_from_slice(&bits.to_be_bytes());
    }
    out
}

fn image_stencil() -> Doc {
    let mut d = Doc::new();
    let mask = d.stream(
        "/Type /XObject /Subtype /Image /Width 16 /Height 16 /ImageMask true /BitsPerComponent 1 /Decode [1 0]",
        &square_bits(),
    );
    d.page(
        &three_lines("q 0.2 0.2 0.6 rg 128 0 0 128 72 380 cm /Mk1 Do Q\n"),
        "",
        &format!("/XObject << /Mk1 {mask} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [100.0, 408.0, 172.0, 480.0])
        .image(&square_bits());
    d
}

fn image_inline() -> Doc {
    let mut d = Doc::new();
    let mut content = three_lines("").into_bytes();
    content.extend_from_slice(b"q 128 0 0 128 72 380 cm BI /W 32 /H 32 /CS /G /BPC 8 ID ");
    content.extend_from_slice(&cross(20, 230));
    content.extend_from_slice(b"\nEI Q\n");
    d.page_bytes("[0 0 612 792]", &content, "", "", "");
    // No image needle: the verifier hashes an inline image only through pdfimages, which writes
    // this gray image as RGB and, in this run, one sample later than the content has it; the
    // region rules see the samples.
    d.marks = Marks::default().region(1, [100.0, 408.0, 172.0, 480.0]);
    d
}

fn image_jpeg() -> Doc {
    let mut d = Doc::new();
    let data = jpeg_48();
    let im = d.raw(
        "/Type /XObject /Subtype /Image /Width 48 /Height 48 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode",
        &data,
    );
    d.page(
        &three_lines("q 144 0 0 144 72 360 cm /Im1 Do Q\n"),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [96.0, 384.0, 192.0, 480.0])
        .image(&data);
    d
}

/// A JPEG behind Flate whose comment segment (COM, right after the start of the image) holds the
/// name: the bytes of the picture, once the filters ahead of DCT are undone.
fn jpeg_with_comment() -> Vec<u8> {
    let jpeg = jpeg_48();
    let text = NAME.as_bytes();
    let mut data = jpeg[..2].to_vec();
    data.extend_from_slice(&[0xFF, 0xFE]);
    data.extend_from_slice(&((text.len() + 2) as u16).to_be_bytes());
    data.extend_from_slice(text);
    data.extend_from_slice(&jpeg[2..]);
    data
}

fn image_jpeg_comment() -> Doc {
    let mut d = Doc::new();
    let data = jpeg_with_comment();
    let im = d.raw(
        "/Type /XObject /Subtype /Image /Width 48 /Height 48 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter [/FlateDecode /DCTDecode]",
        &crate::flate(&data),
    );
    d.page(
        &three_lines("q 144 0 0 144 72 360 cm /Im1 Do Q\n"),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    d.marks = Marks::default().text(NAME);
    d
}

/// A note whose rich text splits the name with tags (as Acrobat writes a change of style inside
/// a word), with no /Contents.
fn annot_rich_text_tags() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let rc = "<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\"><p>Ola <b>Nord</b>mann</p></body>";
    let note = d.dict(&format!(
        "<< /Type /Annot /Subtype /Text /Rect [72 600 92 620] /RC {} /T (Reviewer) /F 4 >>",
        lit(rc)
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{note} 0 R]"),
    );
    d.marks = Marks::default().text(NAME);
    d
}

/// A font the page lists and never uses, whose /Differences glyph names spell the name: what a
/// subset or a rewrite of fonts can leave behind.
fn font_differences_unused() -> Doc {
    let mut d = Doc::new();
    let names: Vec<String> = NAME.chars().map(glyph_name).collect();
    let font = d.dict(&format!(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /Differences [1 /{}] >> >>",
        names.join(" /")
    ));
    d.page(&three_lines(""), &format!("/F7 {font} 0 R"), "");
    d.marks = Marks::default().text(NAME).redact_region(1, ANYWHERE);
    d
}

/// A stamp whose appearance draws the name in two-byte codes of a subset font: the codes are given
/// in the order of the glyphs (the characters sorted), not of the name, and the ToUnicode map lists
/// them so. PDFium's page text does not read appearances.
fn annot_appearance_glyph_codes() -> Doc {
    let mut d = Doc::new();
    let mut glyphs = distinct(NAME);
    glyphs.sort_unstable();
    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let _ = writeln!(cmap, "{} beginbfchar", glyphs.len());
    for (i, c) in glyphs.iter().enumerate() {
        let _ = writeln!(cmap, "<{:04X}> <{:04X}>", i + 1, u32::from(*c));
    }
    cmap.push_str("endbfchar\nendcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    let font = d.type0_with_map("ABCDEF+Subset", &cmap, false);
    let codes = subset_codes();
    let ap = d.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 180 24] /Resources << /Font << /F9 {font} 0 R >> >>"
        ),
        format!("BT /F9 12 Tf 2 6 Td <{codes}> Tj ET\n").as_bytes(),
    );
    let page = d.reserve();
    let stamp = d.dict(&format!(
        "<< /Type /Annot /Subtype /Stamp /Rect [72 200 252 224] /P {page} 0 R /F 4 /AP << /N {ap} 0 R >> >>"
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{stamp} 0 R]"),
    );
    d.marks = Marks::default().text(NAME).redact_region(1, STAMP);
    d
}

/// A ToUnicode map with these code space ranges and character entries (code, destination), in
/// hex.
fn code_space_map(spaces: &[(&str, &str)], chars: &[(String, String)]) -> String {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CMapName /Probe def\n",
    );
    let _ = writeln!(s, "{} begincodespacerange", spaces.len());
    for (lo, hi) in spaces {
        let _ = writeln!(s, "<{lo}> <{hi}>");
    }
    let _ = writeln!(s, "endcodespacerange\n{} beginbfchar", chars.len());
    for (src, dst) in chars {
        let _ = writeln!(s, "<{src}> <{dst}>");
    }
    s.push_str("endbfchar\nendcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s
}

/// A page with a stamp whose appearance (with `ap_dict`) shows `shown` with the font `font`.
fn stamp_page(d: &mut Doc, ap_dict: &str, font: u32, shown: &str) {
    let ap = d.stream(
        &format!("{ap_dict} /BBox [0 0 180 24] /Resources << /Font << /F9 {font} 0 R >> >>"),
        format!("BT /F9 12 Tf 2 6 Td <{shown}> Tj ET\n").as_bytes(),
    );
    let page = d.reserve();
    let stamp = d.dict(&format!(
        "<< /Type /Annot /Subtype /Stamp /Rect [72 200 252 224] /P {page} 0 R /F 4 /AP << /N {ap} 0 R >> >>"
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{stamp} 0 R]"),
    );
    d.marks = Marks::default().text(NAME).redact_region(1, STAMP);
}

/// A stamp whose appearance stream says no `/Subtype /Form`: a viewer draws it all the same.
fn annot_appearance_without_subtype() -> Doc {
    let mut d = Doc::new();
    let mut glyphs = distinct(NAME);
    glyphs.sort_unstable();
    let chars: Vec<(String, String)> = glyphs
        .iter()
        .enumerate()
        .map(|(i, c)| (format!("{:04X}", i + 1), format!("{:04X}", u32::from(*c))))
        .collect();
    let font = d.type0_with_map(
        "ABCDEF+Subset",
        &code_space_map(&[("0000", "FFFF")], &chars),
        false,
    );
    stamp_page(&mut d, "/Type /XObject", font, &subset_codes());
    d
}

/// The one-byte codes of the name, 1 to 12.
fn one_byte_codes() -> Vec<u8> {
    (1..=NAME.chars().count() as u8).collect()
}

/// A stamp in a simple TrueType font (one-byte codes) whose ToUnicode map declares a two-byte code
/// space: its one-byte entries spell the name, its two-byte entries for the same bytes read in
/// pairs spell "x".
fn annot_appearance_simple_font_map() -> Doc {
    let mut d = Doc::new();
    let codes = one_byte_codes();
    let mut chars: Vec<(String, String)> = NAME
        .chars()
        .zip(&codes)
        .map(|(c, code)| (format!("{code:02X}"), format!("{:04X}", u32::from(c))))
        .collect();
    // In the order of the characters, so that the map itself does not spell the name.
    chars.sort_by(|a, b| a.1.cmp(&b.1));
    for pair in codes.chunks(2) {
        chars.push((format!("{:02X}{:02X}", pair[0], pair[1]), "0078".into()));
    }
    let map = d.stream("", code_space_map(&[("0000", "FFFF")], &chars).as_bytes());
    let font = d.dict(&format!(
        "<< /Type /Font /Subtype /TrueType /BaseFont /Arial /FirstChar 1 /LastChar 12 \
         /Widths [600 600 600 600 600 600 600 600 600 600 600 600] /ToUnicode {map} 0 R >>"
    ));
    let shown: String = codes.iter().map(|b| format!("{b:02X}")).collect();
    stamp_page(&mut d, "/Type /XObject /Subtype /Form", font, &shown);
    d
}

/// The two-byte codes of the name, 0101 on.
fn two_byte_codes() -> Vec<u16> {
    (0..NAME.chars().count() as u16)
        .map(|i| 0x0101 + i)
        .collect()
}

/// A stamp in an Identity-H font (two-byte codes) whose ToUnicode map declares a one-byte code
/// space: its two-byte entries spell the name, its one-byte entries spell "x".
fn annot_appearance_identity_map() -> Doc {
    let mut d = Doc::new();
    let codes = two_byte_codes();
    let mut chars: Vec<(String, String)> = NAME
        .chars()
        .zip(&codes)
        .map(|(c, code)| (format!("{code:04X}"), format!("{:04X}", u32::from(c))))
        .collect();
    chars.sort_by(|a, b| a.1.cmp(&b.1));
    for b in [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 0x0A, 0x0B, 0x0C] {
        chars.push((format!("{b:02X}"), "0078".into()));
    }
    let font = d.type0_with_map(
        "ABCDEF+Subset",
        &code_space_map(&[("00", "FF")], &chars),
        false,
    );
    let shown: String = codes.iter().map(|c| format!("{c:04X}")).collect();
    stamp_page(&mut d, "/Type /XObject /Subtype /Form", font, &shown);
    d
}

/// The bytes of the name with its first letter as code 01 (the rest are WinAnsi letters).
fn first_letter_coded() -> Vec<u8> {
    let mut bytes = vec![0x01u8];
    bytes.extend_from_slice(&NAME.as_bytes()[1..]);
    bytes
}

/// A one-byte ToUnicode map with these entries (code, destination; an empty destination is
/// written `<>`).
fn one_byte_map(chars: &[(u8, String)]) -> String {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CMapName /Probe def\n\
         1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
    );
    let _ = writeln!(s, "{} beginbfchar", chars.len());
    for (code, dst) in chars {
        let _ = writeln!(s, "<{code:02X}> <{dst}>");
    }
    s.push_str("endbfchar\nendcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s
}

/// Helvetica with WinAnsi and this ToUnicode map.
fn helvetica_with_map(d: &mut Doc, map: &str) -> u32 {
    let map = d.stream("", map.as_bytes());
    d.dict(&format!(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode {map} 0 R >>"
    ))
}

/// A stamp whose ToUnicode map has the first letter only: readers take the other codes from the
/// encoding, code by code.
fn annot_appearance_partial_map() -> Doc {
    let mut d = Doc::new();
    let font = helvetica_with_map(&mut d, &one_byte_map(&[(1, "004F".into())]));
    let shown: String = first_letter_coded()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    stamp_page(&mut d, "/Type /XObject /Subtype /Form", font, &shown);
    d
}

/// As [`annot_appearance_partial_map`], and the map gives every other code an empty destination:
/// PDFium reads those codes from the encoding.
fn annot_appearance_empty_map_entries() -> Doc {
    let mut d = Doc::new();
    let mut chars = vec![(1u8, "004F".to_owned())];
    for b in &NAME.as_bytes()[1..] {
        if !chars.iter().any(|(c, _)| c == b) {
            chars.push((*b, String::new()));
        }
    }
    let font = helvetica_with_map(&mut d, &one_byte_map(&chars));
    let shown: String = first_letter_coded()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    stamp_page(&mut d, "/Type /XObject /Subtype /Form", font, &shown);
    d
}

/// The TJ of [`text_tj_reversed`]: the letters of the name in reverse order, each kerned back
/// past the one before.
fn reversed_tj() -> String {
    let items: Vec<String> = NAME
        .chars()
        .filter(|c| *c != ' ')
        .rev()
        .map(|c| format!("<{:02X}>", u32::from(c)))
        .collect();
    format!("[{}] TJ", items.join(" 400 "))
}

/// The letters of the name in reverse order in one TJ, with narrow glyphs (/Widths 200) and a kern
/// back of 400 each: every letter is drawn to the left of the one before, so the line reads the
/// name from the left.
fn text_tj_reversed() -> Doc {
    let mut d = Doc::new();
    let widths = vec!["200"; 91].join(" ");
    let font = d.dict(&format!(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 122 /Widths [{widths}] >>"
    ));
    d.page(
        &three_lines(&format!("BT /F7 14 Tf 300 300 Td {} ET\n", reversed_tj())),
        &format!("/F7 {font} 0 R"),
        "",
    );
    d.marks = Marks::default().text(NAME).redact_region(1, REVERSED);
    d
}

/// The codes of the name in a font whose glyphs are its characters, sorted.
fn subset_codes() -> String {
    let mut glyphs = distinct(NAME);
    glyphs.sort_unstable();
    NAME.chars()
        .map(|c| {
            format!(
                "{:04X}",
                glyphs.iter().position(|g| *g == c).unwrap_or(0) + 1
            )
        })
        .collect()
}

/// The name with a curly apostrophe (WinAnsi code 222 octal) in a form XObject that the page lists
/// and never draws.
fn form_winansi_undrawn() -> Doc {
    let mut d = Doc::new();
    let helv = d.helvetica();
    let form = d.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 {helv} 0 R >> >>"
        ),
        b"BT /F1 12 Tf 2 6 Td (Ola O\\222Brien) Tj ET\n",
    );
    d.page(
        &three_lines(""),
        "",
        &format!("/XObject << /Fx {form} 0 R >>"),
    );
    d.marks = Marks::default()
        .text("Ola O\u{2019}Brien")
        .redact_region(1, ANYWHERE);
    d
}

/// A widget with a name and a value that has no /FT and no /Parent (a field and its widget at the
/// top of the form), with the field values scrubbed.
fn field_widget_without_ft() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let widget = d.dict(&format!(
        "<< /Type /Annot /Subtype /Widget /T (holder) /V {} /Rect [72 600 252 622] /P {page} 0 R /F 4 >>",
        lit(NAME)
    ));
    d.catalog_extra = format!(" /AcroForm << /Fields [{widget} 0 R] >>");
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{widget} 0 R]"),
    );
    let mut m = Marks::default().scrub();
    m.fields = vec![NAME.into()];
    d.marks = m;
    d
}

/// XFA data (the datasets packet of a form) whose name has a character reference between its
/// words.
fn doc_xfa_reference() -> Doc {
    let mut d = Doc::new();
    let xml = "<?xml version=\"1.0\"?><xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data><form><name>Ola&#32;Nordmann</name></form></xfa:data></xfa:datasets>";
    let data = d.stream("", xml.as_bytes());
    d.catalog_extra = format!(" /AcroForm << /Fields [] /XFA [(datasets) {data} 0 R] >>");
    plain_page(&mut d);
    d.marks = Marks {
        fields: vec![NAME.into()],
        ..Marks::default()
    };
    d
}

/// XMP compressed with Flate and a PNG predictor (Sub), whose /DecodeParms is a reference.
fn filter_parms_by_reference() -> Doc {
    let mut d = Doc::new();
    let row = 4usize;
    let mut plain = xmp(NAME).into_bytes();
    while !plain.len().is_multiple_of(row) {
        plain.push(b' ');
    }
    let mut predicted = Vec::with_capacity(plain.len() / row * (row + 1));
    for chunk in plain.chunks(row) {
        predicted.push(1u8);
        for i in 0..row {
            let left = if i == 0 { 0 } else { chunk[i - 1] };
            predicted.push(chunk[i].wrapping_sub(left));
        }
    }
    let parms = d.dict(&format!("<< /Predictor 12 /Columns {row} >>"));
    let meta = d.raw(
        &format!("/Type /Metadata /Subtype /XML /Filter /FlateDecode /DecodeParms {parms} 0 R"),
        &crate::flate(&predicted),
    );
    d.catalog_extra = format!(" /Metadata {meta} 0 R");
    plain_page(&mut d);
    d.marks = Marks {
        metadata: vec![NAME.into()],
        ..Marks::default()
    };
    d
}

/// The name in the document title in full-width letters, and a second phrase in the subject in
/// mathematical sans-serif letters: compatibility forms that NFKC folds to the plain letters.
fn text_compatibility() -> Doc {
    let mut d = Doc::new();
    plain_page(&mut d);
    let wide = wide_name();
    d.info = Some(format!(
        "<< /Title {} /Subject {} >>",
        utf16_hex(&wide),
        utf16_hex(&math_sans("Staff list"))
    ));
    d.marks = Marks {
        metadata: vec![NAME.into(), "Staff list".into()],
        ..Marks::default()
    };
    d
}

/// A text in mathematical sans-serif letters (from U+1D5A0).
fn math_sans(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'A'..='Z' => char::from_u32(0x1D5A0 + (u32::from(c) - u32::from('A'))).unwrap_or(c),
            'a'..='z' => char::from_u32(0x1D5BA + (u32::from(c) - u32::from('a'))).unwrap_or(c),
            c => c,
        })
        .collect()
}

/// The name in full-width letters, with an ideographic space.
fn wide_name() -> String {
    NAME.chars()
        .map(|c| match c {
            '!'..='~' => char::from_u32(u32::from(c) - 0x21 + 0xFF01).unwrap_or(c),
            ' ' => '\u{3000}',
            c => c,
        })
        .collect()
}

/// A link whose action launches a program and a file attachment annotation, with the document
/// data scrubbed: both are places a scrub empties.
fn doc_launch_attachment() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let file = d.stream("/Type /EmbeddedFile", b"a note\n");
    let link = d.dict(&format!(
        "<< /Type /Annot /Subtype /Link /Rect [72 500 200 520] /P {page} 0 R /A << /S /Launch /F (cmd.exe) >> >>"
    ));
    let attach = d.dict(&format!(
        "<< /Type /Annot /Subtype /FileAttachment /Rect [72 540 92 560] /P {page} 0 R /F 4 /FS << /Type /Filespec /F (note.txt) /EF << /F {file} 0 R >> >> >>"
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{link} 0 R {attach} 0 R]"),
    );
    d.marks = Marks::default().scrub();
    d
}

/// A baseline JPEG of 48 x 48 gray samples: a checkerboard of flat 8 x 8 blocks.
fn jpeg_48() -> Vec<u8> {
    jpeg::gray_blocks(6, 6, |bx, by| if (bx + by) % 2 == 0 { 40 } else { 210 })
}

/// A 16 x 16 CCITT image (Group 3, one-dimensional, `/K 0`) with a black square of 8 x 8 in the
/// middle (rows and columns 4 to 11). White is a 0 bit after decoding (`/BlackIs1 false`), so the
/// image is `DeviceGray`, 1 bit.
fn ccitt_square() -> Vec<u8> {
    let mut bits = String::new();
    for row in 0..16 {
        if (4..12).contains(&row) {
            // white 4, black 8, white 4
            bits.push_str("1011");
            bits.push_str("000101");
            bits.push_str("1011");
        } else {
            // white 16
            bits.push_str("101010");
        }
    }
    while !bits.len().is_multiple_of(8) {
        bits.push('0');
    }
    bits.as_bytes()
        .chunks(8)
        .map(|c| c.iter().fold(0u8, |acc, b| (acc << 1) | (b - b'0')))
        .collect()
}

fn image_ccitt() -> Doc {
    let mut d = Doc::new();
    let im = d.raw(
        "/Type /XObject /Subtype /Image /Width 16 /Height 16 /ColorSpace /DeviceGray /BitsPerComponent 1 \
         /Filter /CCITTFaxDecode /DecodeParms << /K 0 /Columns 16 /Rows 16 >>",
        &ccitt_square(),
    );
    d.page(
        &three_lines("q 128 0 0 128 72 380 cm /Im1 Do Q\n"),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [100.0, 408.0, 172.0, 480.0])
        .image(&ccitt_square());
    d
}

fn image_mirrored() -> Doc {
    let mut d = Doc::new();
    let im = d.image(100, 50, 3, &two_colour_samples(), "");
    // Mirrored: the left half of the image lands on the right half of the placement (172..272).
    // Upside down and mirrored: the same, lower on the page.
    d.page(
        &three_lines("q -200 0 0 100 272 400 cm /Im1 Do Q\nq -200 0 0 -100 272 300 cm /Im1 Do Q\n"),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [180.0, 410.0, 264.0, 490.0])
        .region(1, [180.0, 210.0, 264.0, 290.0])
        .image(&two_colour_samples());
    d
}

fn image_in_form() -> Doc {
    let mut d = Doc::new();
    let im = d.image(32, 32, 1, &cross(20, 230), "");
    let fm = d.stream(
        &format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /Im1 {im} 0 R >> >>"
        ),
        b"q 1 0 0 1 0 0 cm /Im1 Do Q\n",
    );
    d.page(
        &three_lines("q 128 0 0 128 72 380 cm /Fm1 Do Q\n"),
        "",
        &format!("/XObject << /Fm1 {fm} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [100.0, 408.0, 172.0, 480.0])
        .image(&cross(20, 230));
    d
}

fn image_in_pattern() -> Doc {
    let mut d = Doc::new();
    let im = d.image(32, 32, 1, &cross(20, 230), "");
    let pattern = d.stream(
        &format!(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 64 64] /XStep 64 /YStep 64 \
             /Resources << /XObject << /Im1 {im} 0 R >> >>"
        ),
        b"q 64 0 0 64 0 0 cm /Im1 Do Q\n",
    );
    d.page(
        &three_lines("q /Pattern cs /P1 scn 72 380 128 128 re f Q\n"),
        "",
        &format!("/Pattern << /P1 {pattern} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [100.0, 408.0, 172.0, 480.0])
        .image(&cross(20, 230));
    d
}

// --- Added after the review of the first corpus ---------------------------------------------------

/// The code of the ligature glyph `Fi` in [`text_ligature`].
const LIGATURE: u16 = 0x0F01;

fn text_ligature() -> Doc {
    // "Name: " and the secret "Fiona Nordmann" in one run; the secret starts with one glyph for the
    // two letters `Fi`. A split of the run that counts letters where it should count glyphs (or
    // the other way round) is one off at the edge of the secret.
    let before = "Name: ";
    let rest = "ona Nordmann";
    let font_text = format!("{before}{rest}");
    let mut d = Doc::new();
    let cmap = to_unicode(&font_text, &[(LIGATURE, "Fi")]);
    let font = d.type0_with_map("STUVWX+DejaVuSans", &cmap, false);
    let mut codes = cid_codes(&font_text, before);
    codes.pop();
    let _ = write!(codes, "{LIGATURE:04X}");
    codes.push_str(&cid_codes(&font_text, rest)[1..]);
    let content = three_lines(&format!("BT /F2 12 Tf 72 700 Td {codes} Tj ET\n"));
    d.page(&content, &format!("/F2 {font} 0 R"), "");
    // Every glyph advances 600 thousandths (the font's /DW): 6 glyphs before, 13 in the secret.
    let x0 = 72.0 + 6.0 * 7.2;
    d.marks = Marks::default()
        .text("Fiona Nordmann")
        .region(1, [x0 - 1.0, 696.0, x0 + 13.0 * 7.2 + 2.0, 712.0])
        .keep(1, "Name:");
    d
}

/// A widget whose `/AP` normal appearance has the states `on` (drawing `text`) and `/Off`.
fn states(d: &mut Doc, on: &str, text: &str) -> String {
    let drawn = appearance(d, 16.0, 16.0, text);
    let off = d.stream("/Type /XObject /Subtype /Form /BBox [0 0 16 16]", b"");
    format!("/AP << /N << /{on} {drawn} 0 R /Off {off} 0 R >> >>")
}

/// The name as a PDF name (the space written `#20`).
const NAME_AS_NAME: &str = "Ola#20Nordmann";

fn acroform(d: &mut Doc, fields: &str) {
    let helv = d.helvetica();
    d.catalog_extra = format!(
        " /AcroForm << /Fields [{fields}] /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv {helv} 0 R >> >> >>"
    );
}

fn field_marks(rect: [f64; 4]) -> Marks {
    let mut m = Marks::default().region(1, rect);
    m.fields = vec![NAME.into()];
    m
}

fn field_checkbox() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let ap = states(&mut d, NAME_AS_NAME, "X");
    let field = d.dict(&format!(
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /V /{NAME_AS_NAME} /AS /{NAME_AS_NAME} \
         /Rect [72 600 88 616] /P {page} 0 R /F 4 {ap} >>"
    ));
    acroform(&mut d, &format!("{field} 0 R"));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{field} 0 R]"),
    );
    d.marks = field_marks([70.0, 598.0, 90.0, 618.0]);
    d
}

fn field_radio() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let parent = d.reserve();
    let ap1 = states(&mut d, NAME_AS_NAME, "O");
    let ap2 = states(&mut d, "Kari", "O");
    let first = d.dict(&format!(
        "<< /Type /Annot /Subtype /Widget /Parent {parent} 0 R /AS /{NAME_AS_NAME} \
         /Rect [72 600 88 616] /P {page} 0 R /F 4 {ap1} >>"
    ));
    let second = d.dict(&format!(
        "<< /Type /Annot /Subtype /Widget /Parent {parent} 0 R /AS /Off \
         /Rect [300 600 316 616] /P {page} 0 R /F 4 {ap2} >>"
    ));
    d.set(
        parent,
        Body::Dict(format!(
            "<< /FT /Btn /Ff 49152 /T (person) /V /{NAME_AS_NAME} /Kids [{first} 0 R {second} 0 R] >>"
        )),
    );
    acroform(&mut d, &format!("{parent} 0 R"));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{first} 0 R {second} 0 R]"),
    );
    d.marks = field_marks([70.0, 598.0, 90.0, 618.0]);
    d
}

fn field_pushbutton() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let ap = appearance(&mut d, 180.0, 22.0, NAME);
    let field = d.dict(&format!(
        "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (open) /MK << /CA {} >> \
         /Rect [72 600 252 622] /P {page} 0 R /F 4 /DA (/Helv 12 Tf 0 g) /AP << /N {ap} 0 R >> >>",
        lit(NAME)
    ));
    acroform(&mut d, &format!("{field} 0 R"));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{field} 0 R]"),
    );
    d.marks = field_marks([70.0, 598.0, 254.0, 624.0]);
    d
}

fn field_signature() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let ap = appearance(&mut d, 180.0, 22.0, NAME);
    let sig = d.dict(&format!(
        "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /Name {} \
         /Reason (Approved) /M (D:20261201120000Z) /ByteRange [0 0 0 0] /Contents <00000000> >>",
        lit(NAME)
    ));
    let field = d.dict(&format!(
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (signature) /V {sig} 0 R \
         /Rect [72 600 252 622] /P {page} 0 R /F 4 /AP << /N {ap} 0 R >> >>"
    ));
    acroform(&mut d, &format!("{field} 0 R"));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{field} 0 R]"),
    );
    d.marks = field_marks([70.0, 598.0, 254.0, 624.0]);
    d
}

fn field_tooltip() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let ap = appearance(&mut d, 180.0, 22.0, "");
    let field = d.dict(&format!(
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (holder) /TU {} /V () \
         /Rect [72 600 252 622] /P {page} 0 R /F 4 /DA (/Helv 12 Tf 0 g) /AP << /N {ap} 0 R >> >>",
        lit(NAME)
    ));
    acroform(&mut d, &format!("{field} 0 R"));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{field} 0 R]"),
    );
    d.marks = field_marks([70.0, 598.0, 254.0, 624.0]);
    d
}

fn field_javascript() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let ap = appearance(&mut d, 180.0, 22.0, "");
    let field = d.dict(&format!(
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (holder) /V () \
         /AA << /K << /S /JavaScript /JS {} >> >> \
         /Rect [72 600 252 622] /P {page} 0 R /F 4 /DA (/Helv 12 Tf 0 g) /AP << /N {ap} 0 R >> >>",
        lit(&format!("app.alert('{NAME}');"))
    ));
    acroform(&mut d, &format!("{field} 0 R"));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{field} 0 R]"),
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 598.0, 254.0, 624.0]);
    d
}

fn annot_freetext_no_appearance() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let annot = d.dict(&format!(
        "<< /Type /Annot /Subtype /FreeText /Rect [72 600 252 624] /P {page} 0 R /Contents {} \
         /DA (/Helv 12 Tf 0 g) /F 4 >>",
        lit(NAME)
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{annot} 0 R]"),
    );
    d.marks = Marks::default()
        .text(NAME)
        .region(1, [70.0, 598.0, 254.0, 626.0]);
    d
}

fn annot_file_attachment() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let body = format!("Notes about {NAME}, number {NUMBER}.\n");
    let ef = d.stream(
        &format!(
            "/Type /EmbeddedFile /Subtype /text#2Fplain /Params << /Size {} >>",
            body.len()
        ),
        body.as_bytes(),
    );
    let annot = d.dict(&format!(
        "<< /Type /Annot /Subtype /FileAttachment /Rect [72 600 92 620] /P {page} 0 R /Name /PushPin \
         /Contents (Notes) /F 4 /FS << /Type /Filespec /F (notes.txt) /UF (notes.txt) /Desc {} \
         /EF << /F {ef} 0 R >> >> >>",
        lit(&format!("Background on {NUMBER}"))
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(""),
        "",
        "",
        &format!(" /Annots [{annot} 0 R]"),
    );
    let mut m = Marks::default().region(1, [70.0, 598.0, 94.0, 622.0]);
    m.attachments = vec![NAME.into(), NUMBER.into()];
    d.marks = m;
    d
}

/// `/QuadPoints` of a rectangle (upper left, upper right, lower left, lower right).
fn quad(r: [f64; 4]) -> String {
    let [x0, y0, x1, y1] = r;
    [x0, y1, x1, y1, x0, y0, x1, y0]
        .iter()
        .map(|v| num(*v))
        .collect::<Vec<_>>()
        .join(" ")
}

fn annot_highlight() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let r = text_box(72.0, 700.0, 12.0, NAME);
    let annot = d.dict(&format!(
        "<< /Type /Annot /Subtype /Highlight /Rect [{} {} {} {}] /QuadPoints [{}] /C [1 1 0] \
         /P {page} 0 R /Contents {} /T (Reviewer) /F 4 >>",
        num(r[0]),
        num(r[1]),
        num(r[2]),
        num(r[3]),
        quad(r),
        lit(&format!("Check {NAME}"))
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(&line(72.0, 700.0, 12.0, NAME)),
        "",
        "",
        &format!(" /Annots [{annot} 0 R]"),
    );
    d.marks = Marks::default().text(NAME).region(1, r);
    d
}

fn annot_redact() -> Doc {
    let mut d = Doc::new();
    let page = d.reserve();
    let r = [70.0, 694.0, 200.0, 714.0];
    let annot = d.dict(&format!(
        "<< /Type /Annot /Subtype /Redact /Rect [70 694 200 714] /QuadPoints [{}] /IC [0 0 0] \
         /OverlayText {} /Contents {} /P {page} 0 R /F 4 >>",
        quad(r),
        lit(NAME),
        lit(&format!("Remove {NAME}"))
    ));
    d.page_at(
        page,
        "[0 0 612 792]",
        &three_lines(&line(72.0, 700.0, 12.0, "Profile 2291")),
        "",
        "",
        &format!(" /Annots [{annot} 0 R]"),
    );
    d.marks = Marks::default().text(NAME).region(1, r);
    d
}

fn doc_info_two_revisions() -> Doc {
    let mut d = Doc::new();
    plain_page(&mut d);
    let info = d.dict(&format!(
        "<< /Title (Report about {NAME}) /Producer (Partridge corpus) >>"
    ));
    d.info_object = Some(info);
    d.updates.push(vec![(
        info,
        Body::Dict(format!(
            "<< /Title (Report about {NAME}) /Producer (Partridge corpus) /ModDate (D:20261201120000Z) >>"
        )),
    )]);
    let mut m = Marks::default().scrub();
    m.metadata = vec![NAME.into()];
    d.marks = m;
    d
}

fn image_reused() -> Doc {
    let mut d = Doc::new();
    let im = d.image(32, 32, 1, &cross(20, 230), "");
    let xo = format!("/XObject << /Im1 {im} 0 R >>");
    d.page(
        &three_lines("q 128 0 0 128 72 380 cm /Im1 Do Q\nq 128 0 0 128 300 380 cm /Im1 Do Q\n"),
        "",
        &xo,
    );
    d.page(&three_lines("q 128 0 0 128 72 380 cm /Im1 Do Q\n"), "", &xo);
    // Only the first placement is marked: the image is no needle of the whole file, and the other
    // placements must stay, so the image itself stays in the file (the marked placement gets a
    // copy of its own).
    d.marks = Marks::default()
        .region(1, [100.0, 408.0, 172.0, 480.0])
        .keep_image(&cross(20, 230));
    d
}

/// A 16 x 16 gray JPEG 2000 file (JP2, lossless, 5/3 wavelet) of a black square of 8 x 8 on white:
/// made once with OpenJPEG 2.5.0 (`opj_compress -i square.pgm -o square.jp2 -n 2`, from the PGM
/// that [`square_gray`] describes) and kept as hex here. Its comment marker names the encoder.
const JPX_SQUARE: &str = "0000000c6a5020200d0a870a00000014667479706a703220000000006a7032200000002d6a703268000000166968647200000010000000100001070700000000000f636f6c7201000000000011000000f86a703263ff4fff510029000000000010000000100000000000000000000000100000001000000000000000000001070101ff52000c00000001000104040001ff5c00074040484850ff640025000143726561746564206279204f70656e4a5045472076657273696f6e20322e352e30ff90000a0000000000830001ff93df81d0192c0938235e26ab4a1c75276b90a300494f37fa9e04df3390c9a7560e1fd6ed2bb7560e16bae5b974eabe41954346d14e74da592c7e9b0039b3cfc04e7e0270fb424019e4a3c49dd8d94e87f6fa2e1b0bf8df444cea20dd13031869bd3df8cfb421f66712952a7c2f15f31680142b6c50e7ffd9";

/// The samples the JPX and JBIG2 images hold: 16 x 16, a black square in rows and columns 4 to 11.
pub fn square_gray() -> Vec<u8> {
    (0..16)
        .flat_map(|r| {
            (0..16).map(move |c| {
                if (4..12).contains(&r) && (4..12).contains(&c) {
                    0
                } else {
                    255
                }
            })
        })
        .collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

fn image_jpx() -> Doc {
    let mut d = Doc::new();
    let data = unhex(JPX_SQUARE);
    let im = d.raw(
        "/Type /XObject /Subtype /Image /Width 16 /Height 16 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /JPXDecode",
        &data,
    );
    d.page(
        &three_lines("q 128 0 0 128 72 380 cm /Im1 Do Q\n"),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [100.0, 408.0, 172.0, 480.0])
        .image(&data);
    d
}

/// The same square as a JBIG2 stream as PDF embeds it (no file header): a page information
/// segment and an immediate generic region coded with MMR (the two-dimensional code of fax Group
/// 4); PDF leaves out the file header and the end-of-page and end-of-file segments. Checked with
/// `jbig2dec --embedded`. Written here by hand: rows 0 to 3 and 13 to 15 are white (`V0`),
/// row 4 starts the square (horizontal mode: 4 white, 8 black, then `V0`), rows 5 to 11 repeat the
/// row above (`V0 V0 V0`), row 12 ends it (pass mode, `V0`), then the end of the block.
fn jbig2_square() -> Vec<u8> {
    let mut bits = String::new();
    for row in 0..16 {
        bits.push_str(
            match row {
                4 => "001".to_owned() + "1011" + "000101" + "1",
                5..=11 => "111".to_owned(),
                12 => "0001".to_owned() + "1",
                _ => "1".to_owned(),
            }
            .as_str(),
        );
    }
    bits.push_str("000000000001000000000001");
    while !bits.len().is_multiple_of(8) {
        bits.push('0');
    }
    let mmr: Vec<u8> = bits
        .as_bytes()
        .chunks(8)
        .map(|c| c.iter().fold(0u8, |acc, b| (acc << 1) | (b - b'0')))
        .collect();
    let segment = |number: u32, kind: u8, data: &[u8]| {
        let mut s = number.to_be_bytes().to_vec();
        s.push(kind);
        s.push(0); // no segment referred to
        s.push(1); // page 1
        s.extend_from_slice(&(data.len() as u32).to_be_bytes());
        s.extend_from_slice(data);
        s
    };
    let mut page = Vec::new();
    page.extend_from_slice(&16u32.to_be_bytes());
    page.extend_from_slice(&16u32.to_be_bytes());
    page.extend_from_slice(&[0; 8]); // no resolution
    page.push(0); // flags: default pixel 0
    page.extend_from_slice(&[0, 0]); // no striping
    let mut region = Vec::new();
    region.extend_from_slice(&16u32.to_be_bytes());
    region.extend_from_slice(&16u32.to_be_bytes());
    region.extend_from_slice(&[0; 8]); // at 0, 0
    region.push(0); // combination: OR
    region.push(1); // MMR
    region.extend_from_slice(&mmr);
    let mut out = segment(0, 48, &page);
    out.extend(segment(1, 38, &region));
    out
}

fn image_jbig2() -> Doc {
    let mut d = Doc::new();
    let data = jbig2_square();
    let im = d.raw(
        "/Type /XObject /Subtype /Image /Width 16 /Height 16 /ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /JBIG2Decode",
        &data,
    );
    d.page(
        &three_lines("q 128 0 0 128 72 380 cm /Im1 Do Q\n"),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [100.0, 408.0, 172.0, 480.0])
        .image(&data);
    d
}

/// RGB samples of `w` by `h` where each sample tells its place (red its column, green its row).
fn placed_samples(w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            out.extend_from_slice(&[(x * 7 % 251) as u8, (y * 11 % 251) as u8, 77]);
        }
    }
    out
}

fn image_turned() -> Doc {
    let mut d = Doc::new();
    let samples = placed_samples(30, 24);
    let im = d.image(30, 24, 3, &samples, "");
    // A quarter turn: x 100..220, y 300..450. Turned 30 degrees, about (350, 300).
    d.page(
        &three_lines(
            "q 0 150 -120 0 220 300 cm /Im1 Do Q
q 129.9 75 -60 103.92 350 300 cm /Im1 Do Q
",
        ),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [130.0, 350.0, 190.0, 400.0])
        .region(1, [360.0, 360.0, 400.0, 390.0])
        .image(&samples);
    d
}

fn image_edge() -> Doc {
    let mut d = Doc::new();
    let samples = placed_samples(40, 20);
    let im = d.image(40, 20, 3, &samples, "");
    d.page(
        &three_lines(
            "q 200 0 0 100 72 400 cm /Im1 Do Q
",
        ),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    // Over the right part of the placement (72..272) and past it.
    d.marks = Marks::default()
        .region(1, [220.0, 420.0, 320.0, 470.0])
        .image(&samples);
    d
}

/// A one-image page with the image (`entries` and `data`) on 128 x 128 points at (72, 380), and a
/// region inside it.
fn one_image(entries: &str, w: usize, h: usize, data: &[u8]) -> Doc {
    let mut d = Doc::new();
    let im = d.stream(
        &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} {entries}"),
        data,
    );
    d.page(
        &three_lines(
            "q 128 0 0 128 72 380 cm /Im1 Do Q
",
        ),
        "",
        &format!("/XObject << /Im1 {im} 0 R >>"),
    );
    d.marks = Marks::default()
        .region(1, [100.0, 408.0, 172.0, 480.0])
        .image(data);
    d
}

fn image_16bit() -> Doc {
    let data: Vec<u8> = placed_samples(20, 20)
        .iter()
        .flat_map(|v| [*v, v.wrapping_mul(3)])
        .collect();
    one_image("/ColorSpace /DeviceRGB /BitsPerComponent 16", 20, 20, &data)
}

fn image_indexed() -> Doc {
    let data: Vec<u8> = (0..20 * 20).map(|i| (i % 4) as u8).collect();
    one_image(
        "/ColorSpace [/Indexed /DeviceRGB 3 <FF000000FF000000FFFFFF00>] /BitsPerComponent 8",
        20,
        20,
        &data,
    )
}

fn image_cmyk() -> Doc {
    let data: Vec<u8> = (0..20 * 20)
        .flat_map(|i: usize| [(i % 200) as u8, (i * 3 % 256) as u8, 30, (i / 3 % 60) as u8])
        .collect();
    one_image("/ColorSpace /DeviceCMYK /BitsPerComponent 8", 20, 20, &data)
}

/// SHA-256 of `data`, in lowercase hexadecimal (the form of the verifier's image needles).
pub fn sha256_hex(data: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// --- The writer ----------------------------------------------------------------------------------

/// The body of an object.
#[derive(Debug, Clone)]
enum Body {
    Dict(String),
    /// A stream: its dictionary without `/Length`, and its data. `raw` data already has the
    /// filter its dictionary names and is never compressed again.
    Stream {
        dict: String,
        data: Vec<u8>,
        raw: bool,
    },
}

/// A document being made: object 1 is the catalog, 2 the page tree.
struct Doc {
    objs: BTreeMap<u32, Body>,
    next: u32,
    pages: Vec<u32>,
    helvetica: Option<u32>,
    font_program: Option<u32>,
    catalog_extra: String,
    info: Option<String>,
    /// An object of the document that is the Info dictionary (instead of `info`).
    info_object: Option<u32>,
    /// The content stream of the first page.
    first_content: Option<u32>,
    /// Incremental updates written after the file, each a list of objects.
    updates: Vec<Vec<(u32, Body)>>,
    /// Start the file with a linearization parameter dictionary.
    linearized: bool,
    /// A whole file made elsewhere, written as it is.
    verbatim: Option<Vec<u8>>,
    marks: Marks,
}

impl Doc {
    fn new() -> Doc {
        Doc {
            objs: BTreeMap::new(),
            next: 3,
            pages: Vec::new(),
            helvetica: None,
            font_program: None,
            catalog_extra: String::new(),
            info: None,
            info_object: None,
            first_content: None,
            updates: Vec::new(),
            linearized: false,
            verbatim: None,
            marks: Marks::default(),
        }
    }

    fn reserve(&mut self) -> u32 {
        let n = self.next;
        self.next += 1;
        n
    }

    fn set(&mut self, n: u32, body: Body) {
        self.objs.insert(n, body);
    }

    fn dict(&mut self, s: &str) -> u32 {
        let n = self.reserve();
        self.set(n, Body::Dict(s.to_owned()));
        n
    }

    fn stream(&mut self, dict: &str, data: &[u8]) -> u32 {
        let n = self.reserve();
        self.set(
            n,
            Body::Stream {
                dict: dict.to_owned(),
                data: data.to_vec(),
                raw: false,
            },
        );
        n
    }

    fn raw(&mut self, dict: &str, data: &[u8]) -> u32 {
        let n = self.reserve();
        self.set(
            n,
            Body::Stream {
                dict: dict.to_owned(),
                data: data.to_vec(),
                raw: true,
            },
        );
        n
    }

    /// An image XObject of 8-bit samples, gray (`comps` 1) or RGB (3), with `extra` keys.
    fn image(&mut self, w: usize, h: usize, comps: usize, samples: &[u8], extra: &str) -> u32 {
        let cs = if comps == 1 {
            "/DeviceGray"
        } else {
            "/DeviceRGB"
        };
        self.stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace {cs} /BitsPerComponent 8{extra}"
            ),
            samples,
        )
    }

    fn helvetica(&mut self) -> u32 {
        if let Some(n) = self.helvetica {
            return n;
        }
        let n = self.dict(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        );
        self.helvetica = Some(n);
        n
    }

    /// A Type0 font for the characters of `text`, with two-byte codes (see [`cid_codes`]), a
    /// `ToUnicode` map, and no program (the viewer picks a font).
    fn type0(&mut self, base: &str, text: &str, vertical: bool) -> u32 {
        self.type0_with_map(base, &to_unicode(text, &[]), vertical)
    }

    /// As [`Doc::type0`], with the `ToUnicode` map given.
    ///
    /// The font carries a program, so that every reader can draw the page (a reader that has to
    /// find a font of its own for glyph codes refuses, and the verifier could not check the page):
    /// the signature font of the app ([`EMBEDDED_TTF`], SIL Open Font License 1.1). Its glyphs are
    /// not the letters the codes stand for; the codes reach the text through `ToUnicode`, which is
    /// all the hiding places of these cases need.
    fn type0_with_map(&mut self, base: &str, cmap: &str, vertical: bool) -> u32 {
        let map = self.stream("", cmap.as_bytes());
        let program = self.font_program();
        let descriptor = self.dict(&format!(
            "<< /Type /FontDescriptor /FontName /{base} /Flags 4 /FontBBox [-100 -200 1000 900] \
             /ItalicAngle 0 /Ascent 880 /Descent -120 /CapHeight 700 /StemV 80 /FontFile2 {program} 0 R >>"
        ));
        let cid = self.dict(&format!(
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{base} \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
             /FontDescriptor {descriptor} 0 R /DW 600 /CIDToGIDMap /Identity >>"
        ));
        let enc = if vertical { "Identity-V" } else { "Identity-H" };
        self.dict(&format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /{base} /Encoding /{enc} \
             /DescendantFonts [{cid} 0 R] /ToUnicode {map} 0 R >>"
        ))
    }

    /// The stream of [`EMBEDDED_TTF`], made once per document.
    fn font_program(&mut self) -> u32 {
        if let Some(n) = self.font_program {
            return n;
        }
        let n = self.stream(&format!("/Length1 {}", EMBEDDED_TTF.len()), EMBEDDED_TTF);
        self.font_program = Some(n);
        n
    }

    /// A Letter page with `content`, Helvetica as `/F1`, more fonts and resources.
    fn page(&mut self, content: &str, fonts: &str, resources: &str) -> u32 {
        self.page_with("[0 0 612 792]", content, fonts, resources, "")
    }

    fn page_with(
        &mut self,
        media: &str,
        content: &str,
        fonts: &str,
        resources: &str,
        extra: &str,
    ) -> u32 {
        let n = self.reserve();
        self.page_at(n, media, content, fonts, resources, extra)
    }

    fn page_at(
        &mut self,
        n: u32,
        media: &str,
        content: &str,
        fonts: &str,
        resources: &str,
        extra: &str,
    ) -> u32 {
        self.page_bytes_at(n, media, content.as_bytes(), fonts, resources, extra)
    }

    fn page_bytes(
        &mut self,
        media: &str,
        content: &[u8],
        fonts: &str,
        resources: &str,
        extra: &str,
    ) -> u32 {
        let n = self.reserve();
        self.page_bytes_at(n, media, content, fonts, resources, extra)
    }

    fn page_bytes_at(
        &mut self,
        n: u32,
        media: &str,
        content: &[u8],
        fonts: &str,
        resources: &str,
        extra: &str,
    ) -> u32 {
        let helv = self.helvetica();
        let c = self.stream("", content);
        self.first_content.get_or_insert(c);
        self.set(
            n,
            Body::Dict(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox {media} /Resources << /Font << /F1 {helv} 0 R {fonts}>> {resources} >> /Contents {c} 0 R{extra} >>"
            )),
        );
        self.pages.push(n);
        n
    }

    /// All objects, with the catalog and the page tree.
    fn all(&self) -> BTreeMap<u32, Body> {
        let mut objs = self.objs.clone();
        objs.insert(
            1,
            Body::Dict(format!(
                "<< /Type /Catalog /Pages 2 0 R{} >>",
                self.catalog_extra
            )),
        );
        let kids: Vec<String> = self.pages.iter().map(|p| format!("{p} 0 R")).collect();
        objs.insert(
            2,
            Body::Dict(format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                kids.join(" "),
                self.pages.len()
            )),
        );
        objs
    }

    fn write(&self, variant: Variant) -> Vec<u8> {
        if let Some(bytes) = &self.verbatim {
            return bytes.clone();
        }
        let mut objs = self.all();
        let compress = variant != Variant::Plain && variant != Variant::Updated;
        let mut size = objs.keys().max().copied().unwrap_or(2) + 1;
        let info = self.info_object.or_else(|| {
            self.info.as_ref().map(|i| {
                let n = size;
                size += 1;
                objs.insert(n, Body::Dict(i.clone()));
                n
            })
        });
        let info_key = info.map(|n| format!(" /Info {n} 0 R")).unwrap_or_default();
        let mut file = if variant == Variant::ObjectStreams {
            write_with_object_stream(&objs, size, &info_key)
        } else if self.linearized {
            write_linearized(&objs, size, &info_key)
        } else {
            write_classic(&objs, compress, size, &info_key)
        };
        for update in &self.updates {
            file = append_update(file, update, compress, &info_key);
        }
        if variant == Variant::Updated {
            let n = file.size;
            let info = Body::Dict(
                "<< /Producer (Partridge corpus) /ModDate (D:20261201120000Z) >>".into(),
            );
            file = append_update(file, &[(n, info)], false, &format!(" /Info {n} 0 R"));
        }
        file.bytes
    }
}

/// A file being written: the bytes, where its last cross-reference section is, and `/Size`.
struct Written {
    bytes: Vec<u8>,
    xref: usize,
    size: u32,
    /// The last section is a cross-reference stream.
    stream: bool,
}

fn body_bytes(body: &Body, compress: bool) -> Vec<u8> {
    match body {
        Body::Dict(s) => s.as_bytes().to_vec(),
        Body::Stream { dict, data, raw } => {
            let (data, dict) = if compress && !*raw {
                (flate(data), format!("{dict} /Filter /FlateDecode"))
            } else {
                (data.clone(), dict.clone())
            };
            let mut out =
                format!("<< {} /Length {} >>\nstream\n", dict.trim(), data.len()).into_bytes();
            out.extend_from_slice(&data);
            out.extend_from_slice(b"\nendstream");
            out
        }
    }
}

fn header() -> Vec<u8> {
    b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec()
}

fn push_obj(out: &mut Vec<u8>, n: u32, body: &[u8]) -> usize {
    let at = out.len();
    out.extend_from_slice(format!("{n} 0 obj\n").as_bytes());
    out.extend_from_slice(body);
    out.extend_from_slice(b"\nendobj\n");
    at
}

/// A cross-reference table of `offsets` (object number to offset), in subsections of runs.
fn xref_table(offsets: &BTreeMap<u32, usize>, with_zero: bool) -> String {
    let mut s = String::from("xref\n");
    let mut entries: Vec<(u32, Option<usize>)> =
        offsets.iter().map(|(n, o)| (*n, Some(*o))).collect();
    if with_zero {
        entries.insert(0, (0, None));
    }
    let mut i = 0;
    while i < entries.len() {
        let start = entries[i].0;
        let mut j = i;
        while j + 1 < entries.len() && entries[j + 1].0 == entries[j].0 + 1 {
            j += 1;
        }
        let _ = writeln!(s, "{start} {}", j - i + 1);
        for (_, off) in &entries[i..=j] {
            match off {
                Some(o) => {
                    let _ = writeln!(s, "{o:010} 00000 n ");
                }
                None => s.push_str("0000000000 65535 f \n"),
            }
        }
        i = j + 1;
    }
    s
}

fn write_classic(objs: &BTreeMap<u32, Body>, compress: bool, size: u32, info: &str) -> Written {
    let mut out = header();
    let mut offsets = BTreeMap::new();
    for (n, body) in objs {
        let at = push_obj(&mut out, *n, &body_bytes(body, compress));
        offsets.insert(*n, at);
    }
    // Every number from 1 below `size` is in use, or the table gets a free entry for it.
    let xref = out.len();
    let mut table = String::from("xref\n");
    let _ = writeln!(table, "0 {size}");
    table.push_str("0000000000 65535 f \n");
    for n in 1..size {
        match offsets.get(&n) {
            Some(o) => {
                let _ = writeln!(table, "{o:010} 00000 n ");
            }
            None => table.push_str("0000000000 00001 f \n"),
        }
    }
    out.extend_from_slice(table.as_bytes());
    out.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R{info} >>\nstartxref\n{xref}\n%%EOF\n")
            .as_bytes(),
    );
    Written {
        bytes: out,
        xref,
        size,
        stream: false,
    }
}

/// The file with a linearization dictionary as its first object (object `size`), whose `/L` is the
/// length of the file. The hint tables are not written: readers that check them fall back to
/// reading the file as it is.
fn write_linearized(objs: &BTreeMap<u32, Body>, size: u32, info: &str) -> Written {
    let lin = size;
    let size = size + 1;
    let first_page = match objs.get(&2) {
        Some(Body::Dict(s)) => s
            .split("/Kids [")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(3),
        _ => 3,
    };
    let make = |length: usize| {
        let mut out = header();
        let mut offsets = BTreeMap::new();
        let dict =
            format!("<< /Linearized 1 /L {length:010} /H [0 0] /O {first_page} /E 0 /N 1 /T 0 >>");
        offsets.insert(lin, push_obj(&mut out, lin, dict.as_bytes()));
        for (n, body) in objs {
            offsets.insert(*n, push_obj(&mut out, *n, &body_bytes(body, false)));
        }
        let xref = out.len();
        out.extend_from_slice(xref_table(&offsets, true).as_bytes());
        out.extend_from_slice(
            format!("trailer\n<< /Size {size} /Root 1 0 R{info} >>\nstartxref\n{xref}\n%%EOF\n")
                .as_bytes(),
        );
        (out, xref)
    };
    let (first, _) = make(0);
    let (bytes, xref) = make(first.len());
    Written {
        bytes,
        xref,
        size,
        stream: false,
    }
}

/// Big-endian bytes of a cross-reference stream entry with the widths `[1 4 2]`.
fn xref_entry(kind: u8, a: u32, b: u16) -> [u8; 7] {
    let mut e = [0u8; 7];
    e[0] = kind;
    e[1..5].copy_from_slice(&a.to_be_bytes());
    e[5..7].copy_from_slice(&b.to_be_bytes());
    e
}

fn write_with_object_stream(objs: &BTreeMap<u32, Body>, size: u32, info: &str) -> Written {
    let objstm = size;
    let xref_n = size + 1;
    let size = size + 2;
    // Every dictionary goes into the object stream; streams stay outside it.
    let mut index = String::new();
    let mut data = Vec::new();
    let mut packed: Vec<u32> = Vec::new();
    for (n, body) in objs {
        if let Body::Dict(s) = body {
            let _ = write!(index, "{n} {} ", data.len());
            data.extend_from_slice(s.as_bytes());
            data.push(b'\n');
            packed.push(*n);
        }
    }
    let first = index.len();
    let mut stm = index.into_bytes();
    stm.extend_from_slice(&data);
    let mut out = header();
    let mut entries: BTreeMap<u32, [u8; 7]> = BTreeMap::new();
    for (n, body) in objs {
        if matches!(body, Body::Stream { .. }) {
            let at = push_obj(&mut out, *n, &body_bytes(body, true));
            entries.insert(*n, xref_entry(1, at as u32, 0));
        }
    }
    for (i, n) in packed.iter().enumerate() {
        entries.insert(*n, xref_entry(2, objstm, i as u16));
    }
    let stm_body = Body::Stream {
        dict: format!("/Type /ObjStm /N {} /First {first}", packed.len()),
        data: stm,
        raw: false,
    };
    let at = push_obj(&mut out, objstm, &body_bytes(&stm_body, true));
    entries.insert(objstm, xref_entry(1, at as u32, 0));
    let xref = out.len();
    entries.insert(xref_n, xref_entry(1, xref as u32, 0));
    let mut table = xref_entry(0, 0, 0xFFFF).to_vec();
    for n in 1..size {
        table.extend_from_slice(&entries.get(&n).copied().unwrap_or(xref_entry(0, 0, 1)));
    }
    let xref_body = Body::Stream {
        dict: format!("/Type /XRef /Size {size} /W [1 4 2] /Root 1 0 R{info}"),
        data: table,
        raw: false,
    };
    push_obj(&mut out, xref_n, &body_bytes(&xref_body, true));
    out.extend_from_slice(format!("startxref\n{xref}\n%%EOF\n").as_bytes());
    Written {
        bytes: out,
        xref,
        size,
        stream: true,
    }
}

/// Appends an incremental update with `objs` (new or replaced objects) to `file`. The update is a
/// cross-reference stream when the file ends with one, a table otherwise.
fn append_update(file: Written, objs: &[(u32, Body)], compress: bool, info: &str) -> Written {
    let mut out = file.bytes;
    let size = objs
        .iter()
        .map(|(n, _)| n + 1)
        .max()
        .unwrap_or(0)
        .max(file.size);
    let mut offsets = BTreeMap::new();
    for (n, body) in objs {
        offsets.insert(*n, push_obj(&mut out, *n, &body_bytes(body, compress)));
    }
    let xref = out.len();
    if file.stream {
        let xref_n = size;
        let size = size + 1;
        let mut index = String::new();
        let mut table = Vec::new();
        offsets.insert(xref_n, xref);
        for (n, at) in &offsets {
            let _ = write!(index, "{n} 1 ");
            table.extend_from_slice(&xref_entry(1, *at as u32, 0));
        }
        let body = Body::Stream {
            dict: format!(
                "/Type /XRef /Size {size} /W [1 4 2] /Index [{}] /Root 1 0 R{info} /Prev {}",
                index.trim(),
                file.xref
            ),
            data: table,
            raw: false,
        };
        push_obj(&mut out, xref_n, &body_bytes(&body, true));
        out.extend_from_slice(format!("startxref\n{xref}\n%%EOF\n").as_bytes());
        Written {
            bytes: out,
            xref,
            size,
            stream: true,
        }
    } else {
        out.extend_from_slice(xref_table(&offsets, false).as_bytes());
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {size} /Root 1 0 R{info} /Prev {} >>\nstartxref\n{xref}\n%%EOF\n",
                file.xref
            )
            .as_bytes(),
        );
        Written {
            bytes: out,
            xref,
            size,
            stream: false,
        }
    }
}

// --- Small helpers -------------------------------------------------------------------------------

/// The widths of Helvetica (WinAnsi codes 32 to 126), in thousandths of the size.
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, // 32-47
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, // 48-63
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, // 64-79
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, // 80-95
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, // 96-111
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584, // 112-126
];

/// The advance of `text` in Helvetica at `size` points (ASCII only; other characters count as an
/// em).
pub fn helvetica_width(text: &str, size: f64) -> f64 {
    text.chars()
        .map(|c| match c as u32 {
            32..=126 => f64::from(HELVETICA[c as usize - 32]),
            _ => 1000.0,
        })
        .sum::<f64>()
        * size
        / 1000.0
}

/// The box that `text` in Helvetica at `size`, drawn from (`x`, `y`), covers: the advance across
/// and from the descent to above the ascent, with two points around it.
pub fn text_box(x: f64, y: f64, size: f64, text: &str) -> [f64; 4] {
    [
        x - 2.0,
        y - 0.3 * size,
        x + helvetica_width(text, size) + 2.0,
        y + 0.95 * size,
    ]
}

/// A line of Helvetica (`/F1`) text.
fn line(x: f64, y: f64, size: f64, text: &str) -> String {
    format!(
        "BT /F1 {} Tf {} {} Td {} Tj ET\n",
        num(size),
        num(x),
        num(y),
        lit(text)
    )
}

/// A number as PDF and JSON write it: no exponent, no needless zeros.
fn num(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".into()
    } else {
        s.to_owned()
    }
}

/// `(text)`, with the escapes a literal string needs (ASCII text).
fn lit(s: &str) -> String {
    let mut out = String::from("(");
    for c in s.chars() {
        if matches!(c, '(' | ')' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push(')');
    out
}

/// `<FEFF...>`: the text as UTF-16BE with a byte order mark.
fn utf16_hex(s: &str) -> String {
    let mut out = String::from("<FEFF");
    for u in s.encode_utf16() {
        let _ = write!(out, "{u:04X}");
    }
    out.push('>');
    out
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The characters of `text`, each once, in the order they first appear.
fn distinct(text: &str) -> Vec<char> {
    let mut seen = Vec::new();
    for c in text.chars() {
        if !seen.contains(&c) {
            seen.push(c);
        }
    }
    seen
}

/// The glyph code of `c` in a font made for `font_text`: 0x0101 and up, in steps of 7, so that the
/// codes are never the bytes of the text.
fn cid_code(font_text: &str, c: char) -> u16 {
    let i = distinct(font_text)
        .iter()
        .position(|x| *x == c)
        .expect("character of the font");
    0x0101 + (i as u16) * 7
}

/// `<0101...>`: the codes that show `shown` with the font made for `font_text`.
fn cid_codes(font_text: &str, shown: &str) -> String {
    let mut s = String::from("<");
    for c in shown.chars() {
        let _ = write!(s, "{:04X}", cid_code(font_text, c));
    }
    s.push('>');
    s
}

/// The `ToUnicode` map of a font made for `font_text`, and `extra` codes, each with the text it
/// stands for (a ligature: one code, two letters).
fn to_unicode(font_text: &str, extra: &[(u16, &str)]) -> String {
    let chars = distinct(font_text);
    let mut out = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let _ = writeln!(out, "{} beginbfchar", chars.len() + extra.len());
    for c in &chars {
        let units: String = c
            .encode_utf16(&mut [0; 2])
            .iter()
            .map(|u| format!("{u:04X}"))
            .collect();
        let _ = writeln!(out, "<{:04X}> <{units}>", cid_code(font_text, *c));
    }
    for (code, text) in extra {
        let units: String = text.encode_utf16().map(|u| format!("{u:04X}")).collect();
        let _ = writeln!(out, "<{code:04X}> <{units}>");
    }
    out.push_str("endbfchar\nendcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    out
}

/// The glyph name of a letter for the Type 3 font.
fn glyph_name(c: char) -> String {
    if c == ' ' {
        "space".into()
    } else {
        c.to_string()
    }
}

/// A baseline JPEG encoder for flat 8 x 8 blocks of gray: every block has one value, so only the
/// DC coefficient is coded. Enough for test pictures; written here so that the kit needs no
/// encoder.
mod jpeg {
    /// The standard luminance table of quantisation, all ones (no loss for a flat block).
    const DC_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
    const DC_VALUES: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    const AC_BITS: [u8; 16] = [0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    /// The only AC symbol: end of block (0x00), with the one code of length 2 ("00").
    const AC_VALUES: [u8; 1] = [0x00];

    struct Bits {
        out: Vec<u8>,
        acc: u32,
        n: u32,
    }

    impl Bits {
        fn put(&mut self, code: u32, len: u32) {
            for i in (0..len).rev() {
                self.acc = (self.acc << 1) | ((code >> i) & 1);
                self.n += 1;
                if self.n == 8 {
                    let b = self.acc as u8;
                    self.out.push(b);
                    if b == 0xFF {
                        self.out.push(0);
                    }
                    self.acc = 0;
                    self.n = 0;
                }
            }
        }

        fn finish(mut self) -> Vec<u8> {
            while self.n != 0 {
                self.put(1, 1);
            }
            self.out
        }
    }

    /// The canonical Huffman codes of a table: (code, length) for each value in order.
    fn codes(bits: &[u8; 16]) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        let mut code = 0u32;
        for (i, &count) in bits.iter().enumerate() {
            for _ in 0..count {
                out.push((code, i as u32 + 1));
                code += 1;
            }
            code <<= 1;
        }
        out
    }

    /// A gray JPEG of `bw` x `bh` blocks of 8 x 8, block (x, y) with the value `value(x, y)`.
    pub fn gray_blocks(bw: usize, bh: usize, value: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        // Quantisation table 0: all ones.
        out.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, 0x00]);
        out.extend_from_slice(&[1u8; 64]);
        // Frame: 8 bits, height, width, one component (id 1, 1x1, table 0).
        let (w, h) = ((bw * 8) as u16, (bh * 8) as u16);
        out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x0B, 0x08]);
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&[0x01, 0x01, 0x11, 0x00]);
        // Huffman tables: DC 0 and AC 0.
        let dht = |class: u8, bits: &[u8; 16], values: &[u8]| {
            let mut t = vec![0xFF, 0xC4];
            t.extend_from_slice(&((3 + 16 + values.len()) as u16).to_be_bytes());
            t.push(class << 4);
            t.extend_from_slice(bits);
            t.extend_from_slice(values);
            t
        };
        out.extend(dht(0, &DC_BITS, &DC_VALUES));
        out.extend(dht(1, &AC_BITS, &AC_VALUES));
        // Scan of the one component.
        out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
        let dc = codes(&DC_BITS);
        let ac = codes(&AC_BITS);
        let mut bits = Bits {
            out: Vec::new(),
            acc: 0,
            n: 0,
        };
        let mut previous = 0i32;
        for by in 0..bh {
            for bx in 0..bw {
                // A flat block of value v has the DC coefficient 8 * (v - 128).
                let coefficient = 8 * (i32::from(value(bx, by)) - 128);
                let diff = coefficient - previous;
                previous = coefficient;
                let magnitude = diff.unsigned_abs();
                let size = 32 - magnitude.leading_zeros();
                let (code, len) = dc[size as usize];
                bits.put(code, len);
                if size > 0 {
                    let extra = if diff < 0 {
                        (diff - 1) as u32 & ((1 << size) - 1)
                    } else {
                        diff as u32
                    };
                    bits.put(extra, size);
                }
                let (code, len) = ac[0];
                bits.put(code, len);
            }
        }
        out.extend(bits.finish());
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offsets_hold(pdf: &[u8]) -> Result<usize, String> {
        // Every classic cross-reference entry in use points at `N 0 obj`. The offsets count bytes,
        // so the file is read as bytes (it holds binary data).
        let mut pos = 0;
        let mut checked = 0;
        while let Some(at) = find(pdf, b"\nxref\n", pos) {
            let start = at + 6;
            let mut lines = pdf[start..]
                .split(|b| *b == b'\n')
                .map(|l| String::from_utf8_lossy(l).into_owned());
            while let Some(head) = lines.next() {
                let parts: Vec<&str> = head.split_whitespace().collect();
                let (Some(Ok(first)), Some(Ok(count)), 2) = (
                    parts.first().map(|p| p.parse::<usize>()),
                    parts.get(1).map(|p| p.parse::<usize>()),
                    parts.len(),
                ) else {
                    break;
                };
                for i in 0..count {
                    let entry = lines.next().ok_or("short table")?;
                    if entry.trim_end().ends_with(" n") {
                        let off: usize = entry[..10].parse().map_err(|_| "bad offset")?;
                        let want = format!("{} 0 obj", first + i);
                        if !pdf[off..].starts_with(want.as_bytes()) {
                            return Err(format!("entry {} points at {off}", first + i));
                        }
                        checked += 1;
                    }
                }
            }
            pos = start;
        }
        Ok(checked)
    }

    #[test]
    fn every_case_has_a_unique_name_and_marks() {
        let cases = redaction_cases();
        let mut names: Vec<&str> = cases.iter().map(|c| c.name.as_str()).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "names must be unique");
        for c in &cases {
            let m = &c.marks;
            let any = !m.text.is_empty()
                || !m.metadata.is_empty()
                || !m.fields.is_empty()
                || !m.bookmarks.is_empty()
                || !m.attachments.is_empty()
                || !m.regions.is_empty()
                || m.scrub;
            assert!(any, "{} marks nothing", c.name);
            assert!(c.pdf.starts_with(b"%PDF-"), "{}", c.name);
            assert!(
                c.name
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '.'),
                "{} is not a plain file name",
                c.name
            );
        }
    }

    /// Where `what` is in `hay`, from `from` on. The files hold binary data, so offsets are bytes.
    fn find(hay: &[u8], what: &[u8], from: usize) -> Option<usize> {
        hay.get(from..)?
            .windows(what.len())
            .position(|w| w == what)
            .map(|p| p + from)
    }

    /// The number after `key` in `dict` (ASCII text).
    fn number_after(dict: &str, key: &str) -> Option<usize> {
        let i = dict.find(key)? + key.len();
        dict[i..].split_whitespace().next()?.parse().ok()
    }

    /// Every entry of every cross-reference stream: one in use points at `N 0 obj`, one in an object
    /// stream names a stream that is in use. Returns how many entries were checked.
    fn xref_streams_hold(pdf: &[u8]) -> Result<usize, String> {
        use std::io::Read as _;
        let mut checked = 0;
        let mut from = 0;
        while let Some(at) = find(pdf, b"/Type /XRef", from) {
            from = at + 1;
            let dict_end = find(pdf, b">>\nstream\n", at).ok_or("no stream")?;
            let dict = String::from_utf8_lossy(&pdf[at..dict_end]).into_owned();
            if !dict.contains("/W [1 4 2]") {
                return Err("unexpected /W".into());
            }
            let size = number_after(&dict, "/Size ").ok_or("no /Size")?;
            let length = number_after(&dict, "/Length ").ok_or("no /Length")?;
            let index: Vec<usize> = match dict.find("/Index [") {
                Some(i) => {
                    let rest = &dict[i + 8..];
                    rest[..rest.find(']').ok_or("bad /Index")?]
                        .split_whitespace()
                        .map(|n| n.parse().map_err(|_| "bad /Index".to_string()))
                        .collect::<Result<_, _>>()?
                }
                None => vec![0, size],
            };
            let start = dict_end + b">>\nstream\n".len();
            let mut data = Vec::new();
            flate2::read::ZlibDecoder::new(&pdf[start..start + length])
                .read_to_end(&mut data)
                .map_err(|e| e.to_string())?;
            let mut entries = data.chunks(7);
            for pair in index.chunks(2) {
                for n in pair[0]..pair[0] + pair[1] {
                    let e = entries.next().ok_or("short xref stream")?;
                    let a = u32::from_be_bytes([e[1], e[2], e[3], e[4]]) as usize;
                    match e[0] {
                        1 => {
                            if !pdf[a..].starts_with(format!("{n} 0 obj").as_bytes()) {
                                return Err(format!("entry {n} points at {a}"));
                            }
                            checked += 1;
                        }
                        2 => {
                            let head = format!("\n{a} 0 obj\n<< /Type /ObjStm");
                            if find(pdf, head.as_bytes(), 0).is_none() {
                                return Err(format!(
                                    "entry {n} names {a}, which is no object stream"
                                ));
                            }
                            checked += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(checked)
    }

    #[test]
    fn the_tables_point_at_the_objects() {
        for c in corpus_cases() {
            let tables = offsets_hold(&c.pdf).unwrap_or_else(|e| panic!("{}: {e}", c.name));
            let streams = xref_streams_hold(&c.pdf).unwrap_or_else(|e| panic!("{}: {e}", c.name));
            if c.name.ends_with(".objstm") {
                assert!(streams > 3, "{}: {streams} stream entries checked", c.name);
            } else {
                assert!(tables > 3, "{}: {tables} table entries checked", c.name);
            }
        }
    }

    /// How the secret of a case is written in its plain file, beyond the usual encodings: the
    /// pieces of a kerned run, a letter drawn alone, glyph codes in visual order, a ligature code,
    /// a name with an escaped space.
    fn special_evidence(name: &str) -> Option<Vec<u8>> {
        let place = name.split('.').next().unwrap_or("");
        Some(match place {
            "text-kerned" => b"(Ola) -250 ( Nor)".to_vec(),
            "text-reordered" => b"(n) Tj ET\nBT /F1 12 Tf".to_vec(),
            "text-arabic" => {
                let visual: String = ARABIC_NAME.chars().rev().collect();
                cid_codes(ARABIC_NAME, &visual).into_bytes()
            }
            "text-ligature" => format!("{LIGATURE:04X}").into_bytes(),
            "field-checkbox" | "field-radio" => NAME_AS_NAME.as_bytes().to_vec(),
            "image-jpeg-comment" => crate::flate(&jpeg_with_comment()),
            "annot-rich-text-tags" => b"Ola <b>Nord</b>mann".to_vec(),
            "font-differences-unused" => b"/O /l /a /space /N /o /r /d /m /a /n /n".to_vec(),
            "annot-appearance-glyph-codes" | "annot-appearance-without-subtype" => {
                subset_codes().into_bytes()
            }
            "annot-appearance-simple-font-map" => one_byte_codes()
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<String>()
                .into_bytes(),
            "annot-appearance-partial-map" | "annot-appearance-empty-map-entries" => {
                first_letter_coded()
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<String>()
                    .into_bytes()
            }
            "text-tj-reversed" => reversed_tj().into_bytes(),
            "annot-appearance-identity-map" => two_byte_codes()
                .iter()
                .map(|c| format!("{c:04X}"))
                .collect::<String>()
                .into_bytes(),
            "form-winansi-undrawn" => b"(Ola O\\222Brien)".to_vec(),
            "doc-xfa-reference" => b"Ola&#32;Nordmann".to_vec(),
            "filter-parms-by-reference" => b"/Predictor 12".to_vec(),
            "text-compatibility" => utf16_hex(&wide_name()).into_bytes(),
            _ => return None,
        })
    }

    #[test]
    fn the_secret_is_in_the_plain_files() {
        // In the plain variant the secret is in the bytes as they are, in one of its encodings
        // (literal, UTF-16, glyph codes, ...); this checks that a case really holds what it says.
        let holds = |pdf: &[u8], f: &[u8]| !f.is_empty() && pdf.windows(f.len()).any(|w| w == f);
        for c in corpus_cases().iter().filter(|c| c.name.ends_with(".plain")) {
            if let Some(evidence) = special_evidence(&c.name) {
                assert!(
                    holds(&c.pdf, &evidence),
                    "{} does not hold its secret",
                    c.name
                );
                continue;
            }
            let all: Vec<&String> = c
                .marks
                .text
                .iter()
                .chain(&c.marks.metadata)
                .chain(&c.marks.fields)
                .chain(&c.marks.bookmarks)
                .chain(&c.marks.attachments)
                .collect();
            if all.is_empty() {
                continue;
            }
            let found = all.iter().any(|s| {
                [
                    s.as_bytes().to_vec(),
                    utf16_hex(s).into_bytes(),
                    cid_codes(s, s).into_bytes(),
                    type3_codes_or_empty(s),
                    s.replace(' ', "%20").into_bytes(),
                ]
                .iter()
                .any(|f| holds(&c.pdf, f))
            });
            assert!(found, "{} does not hold its secret", c.name);
        }
    }

    fn type3_codes_or_empty(s: &str) -> Vec<u8> {
        if s.chars().all(|c| distinct(NAME).contains(&c)) {
            type3_codes(s).into_bytes()
        } else {
            Vec::new()
        }
    }

    #[test]
    fn the_image_needles_are_in_the_plain_files() {
        // An image needle is the hash of the samples or of the data as stored; in the plain file
        // the stream holds them as they are (an inline image: its samples in the content).
        for c in corpus_cases().iter().filter(|c| c.name.ends_with(".plain")) {
            for want in &c.marks.image_sha256 {
                // An inline image is in the content, not a stream of its own.
                let found = c.name.starts_with("image-inline")
                    || stream_datas(&c.pdf).iter().any(|d| sha256_hex(d) == *want);
                assert!(found, "{}: no stream with the image of the needle", c.name);
            }
        }
    }

    /// The data of every stream of a file (by `/Length`).
    fn stream_datas(pdf: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut from = 0;
        while let Some(at) = find(pdf, b" >>\nstream\n", from) {
            from = at + 1;
            let Some(l) = pdf[..at].windows(8).rposition(|w| w == b"/Length ") else {
                continue;
            };
            let Some(length) = number_after(&String::from_utf8_lossy(&pdf[l..at]), "/Length ")
            else {
                continue;
            };
            let start = at + b" >>\nstream\n".len();
            if start + length <= pdf.len() {
                out.push(pdf[start..start + length].to_vec());
            }
        }
        out
    }

    #[test]
    fn the_spec_is_json_of_the_marks() {
        let m = Marks::default()
            .text("a \"b\"")
            .region(2, [1.0, 2.5, 3.0, 4.0])
            .scrub();
        assert_eq!(
            m.spec_json(),
            "{\"text\": [\"a \\\"b\\\"\"], \"regions\": [{\"page\": 2, \"rect\": [1, 2.5, 3, 4], \"fill\": \"#000000\"}], \"scrubbed\": true}"
        );
        assert_eq!(Marks::default().spec_json(), "{}");
    }

    #[test]
    fn the_manifest_lists_every_case_once() {
        let manifest = include_str!("../../../scripts/redaction-corpus/manifest.tsv");
        let mut listed: Vec<String> = manifest
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(|l| l.split('\t').next().unwrap_or("").to_owned())
            .collect();
        listed.sort();
        let mut names: Vec<String> = redaction_cases().into_iter().map(|c| c.name).collect();
        names.sort();
        assert_eq!(
            listed, names,
            "scripts/redaction-corpus/manifest.tsv and the corpus differ"
        );
    }

    #[test]
    fn the_jpeg_is_well_formed() {
        let j = jpeg::gray_blocks(2, 1, |x, _| if x == 0 { 0 } else { 255 });
        assert_eq!(&j[..2], &[0xFF, 0xD8]);
        assert_eq!(&j[j.len() - 2..], &[0xFF, 0xD9]);
    }

    #[test]
    fn helvetica_widths_are_the_standard_ones() {
        assert_eq!(helvetica_width("A", 1000.0), 667.0);
        assert_eq!(helvetica_width("i", 1000.0), 222.0);
        assert_eq!(helvetica_width("~", 1000.0), 584.0);
    }
}
