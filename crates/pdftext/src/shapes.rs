//! The keys a scrubbed file may keep in the dictionaries no reader draws from and that other
//! programs fill with what they like: the viewer preferences, optional content (its groups,
//! membership dictionaries, configurations and their usage), the marked-content information of
//! the catalog, and the border dictionaries of annotations. Each is a list of the keys of the
//! specification with the shape of their values, followed down to the last level. The scrub keeps
//! what fits ([`fit`]) and drops the rest; the canonical profile refuses what does not fit
//! ([`misfits`]), so that the self-check and the verifier see a scrub that lets something through.

use crate::pdfobj::Obj;

/// The shape a value must have.
#[derive(Debug)]
pub enum Shape {
    Bool,
    /// An integer or a real number.
    Num,
    Int,
    /// A text string.
    Str,
    Name,
    /// A name of a list.
    NameIn(&'static [&'static str]),
    /// A string that is one of the words of a list (where a writer puts a name of the list as a
    /// string: LibreOffice writes the tab order of a page `/Tabs (S)`); it holds no other text.
    StrIn(&'static [&'static str]),
    /// A reference to an object (checked where that object is checked).
    Ref,
    /// An optional content group or membership dictionary, in place or by a reference: held to
    /// [`OCMD`] when its `/Type` is `/OCMD`, and to [`OCG`] otherwise (a dictionary of no type in
    /// that place is a group to PDFium and pdf.js).
    Layer,
    /// An array of values of a shape.
    ArrayOf(&'static Shape),
    /// One of several shapes.
    OneOf(&'static [Shape]),
    /// A dictionary of a list of keys.
    Dict(&'static Schema),
    /// Names, numbers, references, `null` and arrays of them (no strings, no dictionaries).
    Plain,
    /// An array of numbers written in place, of one of the lengths of the list (of any length when
    /// the list is empty): a colour, a rectangle.
    Nums(&'static [usize]),
    /// A dictionary of keys of any name, each with a value of a shape (a map, such as the named
    /// destinations or the role map of the structure).
    Map(&'static Shape),
    /// A dictionary in place or by a reference, whose shape is picked by what it holds (its `/Type`,
    /// say). In place it is held to that shape where it is; a reference is not followed here: the
    /// object it names is held to that shape as an object of its own (see [`objects`]), which is how
    /// chains and trees of objects (outline items, beads, structure elements) are read without
    /// going deep.
    Obj(fn(&Obj) -> &'static Shape),
    /// A value that the role that reads it checks (an action, XMP metadata): taken here as it is
    /// and handed to that role (see [`Checked::roles`]).
    Role,
}

/// The keys of a dictionary and the shapes of their values.
#[derive(Debug)]
pub struct Schema {
    pub name: &'static str,
    pub keys: &'static [(&'static str, Shape)],
}

impl Schema {
    pub fn shape(&self, key: &str) -> Option<&'static Shape> {
        self.keys.iter().find(|(k, _)| *k == key).map(|(_, s)| s)
    }
}

const ON_OFF: Shape = Shape::NameIn(&["ON", "OFF"]);
const BOXES: Shape = Shape::NameIn(&["MediaBox", "CropBox", "BleedBox", "TrimBox", "ArtBox"]);
const REFS: Shape = Shape::ArrayOf(&Shape::Layer);
const INTENT_NAMES: Shape = Shape::NameIn(&["View", "Design", "All"]);
const INTENT: Shape = Shape::OneOf(&[INTENT_NAMES, Shape::ArrayOf(&INTENT_NAMES)]);

/// The viewer preferences of the catalog.
pub static VIEWER_PREFERENCES: Schema = Schema {
    name: "viewer preferences",
    keys: &[
        // Not of the specification, but written by Chromium and others: the name of its kind.
        ("Type", Shape::NameIn(&["ViewerPreferences"])),
        ("HideToolbar", Shape::Bool),
        ("HideMenubar", Shape::Bool),
        ("HideWindowUI", Shape::Bool),
        ("FitWindow", Shape::Bool),
        ("CenterWindow", Shape::Bool),
        ("DisplayDocTitle", Shape::Bool),
        (
            "NonFullScreenPageMode",
            Shape::NameIn(&["UseNone", "UseOutlines", "UseThumbs", "UseOC"]),
        ),
        ("Direction", Shape::NameIn(&["L2R", "R2L"])),
        ("ViewArea", BOXES),
        ("ViewClip", BOXES),
        ("PrintArea", BOXES),
        ("PrintClip", BOXES),
        ("PrintScaling", Shape::NameIn(&["None", "AppDefault"])),
        (
            "Duplex",
            Shape::NameIn(&["Simplex", "DuplexFlipShortEdge", "DuplexFlipLongEdge"]),
        ),
        ("PickTrayByPDFSize", Shape::Bool),
        ("PrintPageRange", Shape::ArrayOf(&Shape::Int)),
        ("NumCopies", Shape::Int),
        ("Enforce", Shape::ArrayOf(&Shape::NameIn(&["PrintScaling"]))),
    ],
};

/// The marked-content information of the catalog.
pub static MARK_INFO: Schema = Schema {
    name: "mark information",
    keys: &[
        ("Type", Shape::NameIn(&["MarkInfo"])),
        ("Marked", Shape::Bool),
        ("UserProperties", Shape::Bool),
        ("Suspects", Shape::Bool),
    ],
};

/// The optional content of the catalog.
pub static OC_PROPERTIES: Schema = Schema {
    name: "optional content properties",
    keys: &[
        ("OCGs", REFS),
        ("D", Shape::Dict(&OC_CONFIG)),
        ("Configs", Shape::ArrayOf(&Shape::Dict(&OC_CONFIG))),
    ],
};

/// A configuration of optional content (without `/Creator`, the program that made it).
pub static OC_CONFIG: Schema = Schema {
    name: "optional content configuration",
    keys: &[
        ("Name", Shape::Str),
        ("BaseState", Shape::NameIn(&["ON", "OFF", "Unchanged"])),
        ("ON", REFS),
        ("OFF", REFS),
        ("Intent", INTENT),
        ("AS", Shape::ArrayOf(&Shape::Dict(&OC_AUTO_STATE))),
        ("Order", Shape::ArrayOf(&ORDER_ITEM)),
        ("ListMode", Shape::NameIn(&["AllPages", "VisiblePages"])),
        ("RBGroups", Shape::ArrayOf(&REFS)),
        ("Locked", REFS),
    ],
};

/// An entry of the order of the groups: a group, the label of a list, or a list.
pub static ORDER_ITEM: Shape =
    Shape::OneOf(&[Shape::Layer, Shape::Str, Shape::ArrayOf(&ORDER_ITEM)]);

/// An entry of the visibility expression of a membership dictionary.
pub static VE_ITEM: Shape = Shape::OneOf(&[
    Shape::NameIn(&["And", "Or", "Not"]),
    Shape::Layer,
    Shape::ArrayOf(&VE_ITEM),
]);

/// A usage application of a configuration.
pub static OC_AUTO_STATE: Schema = Schema {
    name: "optional content usage application",
    keys: &[
        ("Event", Shape::NameIn(&["View", "Print", "Export"])),
        ("OCGs", REFS),
        (
            "Category",
            Shape::ArrayOf(&Shape::NameIn(&[
                "Zoom",
                "Print",
                "Export",
                "Language",
                "User",
                "View",
                "PageElement",
            ])),
        ),
    ],
};

/// An optional content group.
pub static OCG: Schema = Schema {
    name: "optional content group",
    keys: &[
        ("Type", Shape::NameIn(&["OCG"])),
        ("Name", Shape::Str),
        ("Intent", INTENT),
        ("Usage", Shape::Dict(&OC_USAGE)),
    ],
};

/// The usage of a group (without `/CreatorInfo` and `/User`, which name programs and people).
pub static OC_USAGE: Schema = Schema {
    name: "optional content usage",
    keys: &[
        (
            "Language",
            Shape::Dict(&Schema {
                name: "language usage",
                keys: &[("Lang", Shape::Str), ("Preferred", ON_OFF)],
            }),
        ),
        (
            "Export",
            Shape::Dict(&Schema {
                name: "export usage",
                keys: &[("ExportState", ON_OFF)],
            }),
        ),
        (
            "Zoom",
            Shape::Dict(&Schema {
                name: "zoom usage",
                keys: &[("min", Shape::Num), ("max", Shape::Num)],
            }),
        ),
        (
            "Print",
            Shape::Dict(&Schema {
                name: "print usage",
                keys: &[
                    (
                        "Subtype",
                        Shape::NameIn(&["Trapping", "PrintersMarks", "Watermark"]),
                    ),
                    ("PrintState", ON_OFF),
                ],
            }),
        ),
        (
            "View",
            Shape::Dict(&Schema {
                name: "view usage",
                keys: &[("ViewState", ON_OFF)],
            }),
        ),
        (
            "PageElement",
            Shape::Dict(&Schema {
                name: "page element usage",
                keys: &[("Subtype", Shape::NameIn(&["HF", "FG", "BG", "L"]))],
            }),
        ),
    ],
};

/// An optional content membership dictionary.
pub static OCMD: Schema = Schema {
    name: "optional content membership dictionary",
    keys: &[
        ("Type", Shape::NameIn(&["OCMD"])),
        ("OCGs", Shape::OneOf(&[Shape::Layer, REFS])),
        ("P", Shape::NameIn(&["AllOn", "AnyOn", "AnyOff", "AllOff"])),
        ("VE", Shape::ArrayOf(&VE_ITEM)),
    ],
};

/// The border style of an annotation.
pub static BORDER_STYLE: Schema = Schema {
    name: "border style",
    keys: &[
        ("W", Shape::Num),
        ("S", Shape::NameIn(&["S", "D", "B", "I", "U"])),
        ("D", Shape::ArrayOf(&Shape::Num)),
    ],
};

/// The border effect of an annotation.
pub static BORDER_EFFECT: Schema = Schema {
    name: "border effect",
    keys: &[("S", Shape::NameIn(&["S", "C"])), ("I", Shape::Num)],
};

/// The transition of a page in a presentation. The scrub takes it out (see [`PAGE_PRIVATE`]); the
/// profile, which other saves meet too, holds it to these keys.
pub static TRANSITION: Schema = Schema {
    name: "transition",
    keys: &[
        ("Type", Shape::NameIn(&["Trans"])),
        (
            "S",
            Shape::NameIn(&[
                "Split", "Blinds", "Box", "Wipe", "Dissolve", "Glitter", "R", "Fly", "Push",
                "Cover", "Uncover", "Fade",
            ]),
        ),
        ("D", Shape::Num),
        ("Dm", Shape::NameIn(&["H", "V"])),
        ("M", Shape::NameIn(&["I", "O"])),
        ("Di", Shape::OneOf(&[Shape::Num, Shape::NameIn(&["None"])])),
        ("SS", Shape::Num),
        ("B", Shape::Bool),
    ],
};

/// The keys of a page that hold the data of other programs (geospatial viewports and their
/// measures and point data, colours of the boxes for prepress, transitions of a presentation),
/// and of an annotation (its measure): no reader draws from them, and a scrubbed file has none.
pub const PAGE_PRIVATE: [&str; 3] = ["VP", "BoxColorInfo", "Trans"];
pub const ANNOT_PRIVATE: [&str; 1] = ["Measure"];

const NUMS: Shape = Shape::Nums(&[]);
/// The tab orders of a page: rows, columns, structure, annotations, widgets.
const TABS: &[&str] = &["R", "C", "S", "A", "W"];
const RECT: Shape = Shape::Nums(&[4]);
const NAMES: Shape = Shape::OneOf(&[Shape::Name, Shape::ArrayOf(&Shape::Name)]);

/// The keys of a page whose values are plain (no dictionary, nothing a role reads), with their
/// shapes: what a writer could put text in that no reader takes for text. A value that does not
/// fit is cut by the scrub and refused by the profile. (The keys of a page that hold dictionaries
/// or streams are read in their roles.)
pub static PAGE_VALUES: Schema = Schema {
    name: "page",
    keys: &[
        ("LastModified", Shape::Str),
        ("MediaBox", RECT),
        ("CropBox", RECT),
        ("BleedBox", RECT),
        ("TrimBox", RECT),
        ("ArtBox", RECT),
        ("Rotate", Shape::Num),
        ("Dur", Shape::Num),
        ("StructParents", Shape::Num),
        ("ID", Shape::Str),
        ("PZ", Shape::Num),
        (
            "Tabs",
            Shape::OneOf(&[Shape::NameIn(TABS), Shape::StrIn(TABS)]),
        ),
        ("TemplateInstantiated", Shape::Name),
        ("UserUnit", Shape::Num),
    ],
};

/// The keys of an annotation whose values are plain, with their shapes (see [`PAGE_VALUES`]). A
/// colour (`/C`, `/IC`) is an array of 0, 1, 3 or 4 numbers.
pub static ANNOT_VALUES: Schema = Schema {
    name: "annotation",
    keys: &[
        ("Type", Shape::NameIn(&["Annot"])),
        ("Rect", RECT),
        ("Contents", Shape::Str),
        ("NM", Shape::Str),
        ("M", Shape::Str),
        ("F", Shape::Num),
        ("AS", Shape::Name),
        ("Border", Shape::ArrayOf(&Shape::OneOf(&[Shape::Num, NUMS]))),
        ("C", Shape::Nums(&[0, 1, 3, 4])),
        ("IC", Shape::Nums(&[0, 1, 3, 4])),
        ("StructParent", Shape::Num),
        ("CA", Shape::Num),
        ("ca", Shape::Num),
        ("T", Shape::Str),
        ("RC", Shape::OneOf(&[Shape::Str, Shape::Ref])),
        ("CreationDate", Shape::Str),
        ("Subj", Shape::Str),
        ("RT", Shape::NameIn(&["R", "Group"])),
        ("IT", Shape::Name),
        ("QuadPoints", NUMS),
        ("InkList", Shape::ArrayOf(&NUMS)),
        ("Vertices", NUMS),
        ("L", NUMS),
        ("LE", NAMES),
        ("DA", Shape::Str),
        ("DS", Shape::Str),
        ("Q", Shape::Num),
        ("RD", NUMS),
        ("H", Shape::NameIn(&["N", "I", "O", "P", "T"])),
        ("Open", Shape::Bool),
        ("Name", Shape::Name),
        ("State", Shape::Str),
        ("StateModel", Shape::Str),
        ("CL", NUMS),
        ("LL", Shape::Num),
        ("LLE", Shape::Num),
        ("LLO", Shape::Num),
        ("Cap", Shape::Bool),
        ("CP", Shape::Name),
        ("CO", NUMS),
        ("Path", Shape::ArrayOf(&NUMS)),
        ("BM", NAMES),
        ("Lang", Shape::Str),
        ("Rotate", Shape::Num),
    ],
};

/// The keys of a form field whose values are plain, with their shapes (see [`PAGE_VALUES`]); the
/// values (`/V`, `/DV`, `/RV`) are read where their kind is known.
pub static FIELD_VALUES: Schema = Schema {
    name: "form field",
    keys: &[
        ("FT", Shape::NameIn(&["Btn", "Tx", "Ch", "Sig"])),
        ("T", Shape::Str),
        ("TU", Shape::Str),
        ("TM", Shape::Str),
        ("Ff", Shape::Num),
        ("DA", Shape::Str),
        ("Q", Shape::Num),
        ("DS", Shape::Str),
        ("TI", Shape::Num),
        ("I", NUMS),
        ("MaxLen", Shape::Num),
        (
            "Opt",
            Shape::ArrayOf(&Shape::OneOf(&[Shape::Str, Shape::ArrayOf(&Shape::Str)])),
        ),
    ],
};

// --- The dictionaries that the closed world of the profile reaches by their place ----------------
//
// Every dictionary a file keeps must be one that a role holds to a list of keys: the canonical
// profile refuses any other (its closed world), and the scrub cuts these to their lists. The
// dictionaries below are those that hold no drawing and that a reader finds by where they are
// named: from the catalog, the pages and the trailer ([`catalog_roots`], [`page_roots`],
// [`trailer_roots`]), or by the key that names them in any dictionary ([`keyed_roots`]).

const VERSIONS: Shape = Shape::NameIn(&[
    "1.0", "1.1", "1.2", "1.3", "1.4", "1.5", "1.6", "1.7", "2.0",
]);

/// A developer extension of the catalog.
pub static DEVELOPER_EXTENSION: Schema = Schema {
    name: "developer extension",
    keys: &[
        ("Type", Shape::NameIn(&["DeveloperExtensions"])),
        ("BaseVersion", VERSIONS),
        ("ExtensionLevel", Shape::Int),
        ("ExtensionRevision", Shape::Str),
        ("URL", Shape::Str),
    ],
};

/// The developer extensions of the catalog: for each prefix one extension, or (PDF 2.0) a list.
pub static EXTENSIONS: Shape = Shape::Map(&Shape::OneOf(&[
    Shape::Dict(&DEVELOPER_EXTENSION),
    Shape::ArrayOf(&Shape::Dict(&DEVELOPER_EXTENSION)),
]));

/// A value of the document information (and of the information of an article thread): text, and
/// `/Trapped` as a name or (older writers) a boolean. The specification lets a writer add keys of
/// its own with text values.
pub static INFO: Shape = Shape::Map(&Shape::OneOf(&[
    Shape::Str,
    Shape::NameIn(&["True", "False", "Unknown"]),
    Shape::Bool,
]));

fn info(_: &Obj) -> &'static Shape {
    &INFO
}

/// A destination: explicit (a page and a view) or named (a name or a string).
const DEST: Shape = Shape::OneOf(&[Shape::Plain, Shape::Str]);

/// A destination dictionary (the value of a named destination that holds its destination in `/D`).
pub static DEST_DICT: Schema = Schema {
    name: "destination dictionary",
    keys: &[("D", Shape::Plain), ("SD", Shape::Plain)],
};

static DEST_DICT_SHAPE: Shape = Shape::Dict(&DEST_DICT);

fn dest_dict(_: &Obj) -> &'static Shape {
    &DEST_DICT_SHAPE
}

/// The value of a named destination: an explicit destination, or a dictionary that holds one.
pub static DEST_VALUE: Shape = Shape::OneOf(&[Shape::Obj(dest_dict), Shape::Plain]);

/// The named destinations of the catalog (`/Dests`, PDF 1.1).
pub static DESTS: Shape = Shape::Map(&DEST_VALUE);

/// A node of the name tree of the named destinations.
pub static DEST_TREE: Schema = Schema {
    name: "node of the name tree of destinations",
    keys: &[
        ("Kids", Shape::ArrayOf(&Shape::Obj(dest_tree))),
        (
            "Names",
            Shape::ArrayOf(&Shape::OneOf(&[
                Shape::Str,
                Shape::Obj(dest_dict),
                Shape::Plain,
            ])),
        ),
        ("Limits", Shape::ArrayOf(&Shape::Str)),
    ],
};

static DEST_TREE_SHAPE: Shape = Shape::Dict(&DEST_TREE);

fn dest_tree(_: &Obj) -> &'static Shape {
    &DEST_TREE_SHAPE
}

/// The root of the outline (the bookmarks).
pub static OUTLINES: Schema = Schema {
    name: "outline",
    keys: &[
        ("Type", Shape::NameIn(&["Outlines"])),
        ("First", Shape::Obj(outline_item)),
        ("Last", Shape::Ref),
        ("Count", Shape::Int),
    ],
};

/// An item of the outline (a bookmark).
pub static OUTLINE_ITEM: Schema = Schema {
    name: "outline item",
    keys: &[
        ("Title", Shape::Str),
        ("Parent", Shape::Ref),
        ("Prev", Shape::Ref),
        ("Next", Shape::Obj(outline_item)),
        ("First", Shape::Obj(outline_item)),
        ("Last", Shape::Ref),
        ("Count", Shape::Int),
        ("Dest", DEST),
        ("A", Shape::Role),
        ("SE", Shape::Ref),
        ("C", Shape::ArrayOf(&Shape::Num)),
        ("F", Shape::Int),
    ],
};

static OUTLINES_SHAPE: Shape = Shape::Dict(&OUTLINES);
static OUTLINE_ITEM_SHAPE: Shape = Shape::Dict(&OUTLINE_ITEM);

fn outlines(_: &Obj) -> &'static Shape {
    &OUTLINES_SHAPE
}

fn outline_item(_: &Obj) -> &'static Shape {
    &OUTLINE_ITEM_SHAPE
}

/// An article thread.
pub static THREAD: Schema = Schema {
    name: "article thread",
    keys: &[
        ("Type", Shape::NameIn(&["Thread"])),
        ("F", Shape::Obj(bead)),
        ("I", Shape::Dict(&THREAD_INFO)),
        ("Metadata", Shape::Role),
    ],
};

/// The information of an article thread: the keys of the document information that the
/// specification gives (a thread's information is shown by no reader, so no key of a writer's own
/// stays).
pub static THREAD_INFO: Schema = Schema {
    name: "thread information",
    keys: &[
        ("Title", Shape::Str),
        ("Author", Shape::Str),
        ("Subject", Shape::Str),
        ("Keywords", Shape::Str),
        ("Creator", Shape::Str),
        ("Producer", Shape::Str),
        ("CreationDate", Shape::Str),
        ("ModDate", Shape::Str),
    ],
};

/// A bead of an article thread.
pub static BEAD: Schema = Schema {
    name: "bead",
    keys: &[
        ("Type", Shape::NameIn(&["Bead"])),
        ("T", Shape::Ref),
        ("N", Shape::Obj(bead)),
        ("V", Shape::Ref),
        ("P", Shape::Ref),
        ("R", Shape::ArrayOf(&Shape::Num)),
    ],
};

static THREAD_SHAPE: Shape = Shape::Dict(&THREAD);
static BEAD_SHAPE: Shape = Shape::Dict(&BEAD);

fn thread(_: &Obj) -> &'static Shape {
    &THREAD_SHAPE
}

/// Whether `shape` is the one an article thread is given by its place (named by the catalog's
/// `/Threads`): the dictionary whose `/I` is the thread's information.
pub fn is_thread(shape: &Shape) -> bool {
    std::ptr::eq(shape, &THREAD_SHAPE)
}

fn bead(_: &Obj) -> &'static Shape {
    &BEAD_SHAPE
}

/// A page label.
pub static PAGE_LABEL: Schema = Schema {
    name: "page label",
    keys: &[
        ("Type", Shape::NameIn(&["PageLabel"])),
        ("S", Shape::NameIn(&["D", "R", "r", "A", "a"])),
        ("P", Shape::Str),
        ("St", Shape::Int),
    ],
};

/// A node of the number tree of the page labels.
pub static PAGE_LABEL_TREE: Schema = Schema {
    name: "node of the number tree of page labels",
    keys: &[
        ("Kids", Shape::ArrayOf(&Shape::Obj(page_label_tree))),
        (
            "Nums",
            Shape::ArrayOf(&Shape::OneOf(&[Shape::Int, Shape::Obj(page_label)])),
        ),
        ("Limits", Shape::ArrayOf(&Shape::Int)),
    ],
};

static PAGE_LABEL_SHAPE: Shape = Shape::Dict(&PAGE_LABEL);
static PAGE_LABEL_TREE_SHAPE: Shape = Shape::Dict(&PAGE_LABEL_TREE);

fn page_label(_: &Obj) -> &'static Shape {
    &PAGE_LABEL_SHAPE
}

fn page_label_tree(_: &Obj) -> &'static Shape {
    &PAGE_LABEL_TREE_SHAPE
}

/// A navigation node of a presentation (`/PresSteps` of a page).
pub static NAV_NODE: Schema = Schema {
    name: "navigation node",
    keys: &[
        ("Type", Shape::NameIn(&["NavNode"])),
        ("NA", Shape::Role),
        ("PA", Shape::Role),
        ("Next", Shape::Obj(nav_node)),
        ("Prev", Shape::Ref),
        ("Dur", Shape::Num),
    ],
};

static NAV_NODE_SHAPE: Shape = Shape::Dict(&NAV_NODE);

fn nav_node(_: &Obj) -> &'static Shape {
    &NAV_NODE_SHAPE
}

/// The lock of a signature field (`/Lock`): the fields that signing it locks.
pub static SIG_FIELD_LOCK: Schema = Schema {
    name: "signature field lock",
    keys: &[
        ("Type", Shape::NameIn(&["SigFieldLock"])),
        ("Action", Shape::NameIn(&["All", "Include", "Exclude"])),
        ("Fields", Shape::ArrayOf(&Shape::Str)),
        ("P", Shape::Int),
    ],
};

/// The certificate constraints of a seed value.
pub static SV_CERT: Schema = Schema {
    name: "certificate seed value",
    keys: &[
        ("Type", Shape::NameIn(&["SVCert"])),
        ("Ff", Shape::Int),
        ("Subject", Shape::ArrayOf(&Shape::Str)),
        ("SubjectDN", Shape::ArrayOf(&Shape::Map(&Shape::Str))),
        ("KeyUsage", Shape::ArrayOf(&Shape::Str)),
        ("Issuer", Shape::ArrayOf(&Shape::Str)),
        ("OID", Shape::ArrayOf(&Shape::Str)),
        ("URL", Shape::Str),
        ("URLType", Shape::Name),
        ("SignaturePolicyOID", Shape::Str),
        ("SignaturePolicyHashValue", Shape::Str),
        ("SignaturePolicyHashAlgorithm", Shape::Name),
        ("SignaturePolicyCommitmentType", Shape::ArrayOf(&Shape::Str)),
    ],
};

/// The seed value of a signature field (`/SV`): what a signature made in it must be.
pub static SEED_VALUE: Schema = Schema {
    name: "seed value",
    keys: &[
        ("Type", Shape::NameIn(&["SV"])),
        ("Ff", Shape::Int),
        ("Filter", Shape::Name),
        ("SubFilter", Shape::ArrayOf(&Shape::Name)),
        (
            "DigestMethod",
            Shape::ArrayOf(&Shape::NameIn(&[
                "SHA1",
                "SHA256",
                "SHA384",
                "SHA512",
                "RIPEMD160",
            ])),
        ),
        ("V", Shape::Num),
        ("Cert", Shape::Dict(&SV_CERT)),
        ("Reasons", Shape::ArrayOf(&Shape::Str)),
        (
            "MDP",
            Shape::Dict(&Schema {
                name: "modification seed value",
                keys: &[("P", Shape::Int)],
            }),
        ),
        (
            "TimeStamp",
            Shape::Dict(&Schema {
                name: "time stamp seed value",
                keys: &[("URL", Shape::Str), ("Ff", Shape::Int)],
            }),
        ),
        ("LegalAttestation", Shape::ArrayOf(&Shape::Str)),
        ("AddRevInfo", Shape::Bool),
        (
            "LockDocument",
            Shape::OneOf(&[Shape::NameIn(&["true", "false", "auto"]), Shape::Bool]),
        ),
        ("AppearanceFilter", Shape::Str),
    ],
};

/// A signature reference (`/Reference` of a signature): what the signature covers.
pub static SIGNATURE_REFERENCE: Schema = Schema {
    name: "signature reference",
    keys: &[
        ("Type", Shape::NameIn(&["SigRef"])),
        (
            "TransformMethod",
            Shape::NameIn(&["DocMDP", "UR", "FieldMDP", "Identity"]),
        ),
        (
            "TransformParams",
            Shape::Dict(&Schema {
                name: "transform parameters",
                keys: &[
                    ("Type", Shape::NameIn(&["TransformParams"])),
                    ("P", Shape::OneOf(&[Shape::Int, Shape::Bool])),
                    ("V", Shape::NameIn(&["1.2"])),
                    ("Action", Shape::NameIn(&["All", "Include", "Exclude"])),
                    ("Fields", Shape::ArrayOf(&Shape::Str)),
                    ("Document", Shape::ArrayOf(&Shape::Name)),
                    ("Msg", Shape::Str),
                    ("Annots", Shape::ArrayOf(&Shape::Name)),
                    ("Form", Shape::ArrayOf(&Shape::Name)),
                    ("Signature", Shape::ArrayOf(&Shape::Name)),
                    ("EF", Shape::ArrayOf(&Shape::Name)),
                ],
            }),
        ),
        ("Data", Shape::Ref),
        (
            "DigestMethod",
            Shape::NameIn(&["MD5", "SHA1", "SHA256", "SHA384", "SHA512", "RIPEMD160"]),
        ),
    ],
};

/// The data of a program in the build properties of a signature.
pub static BUILD_DATA: Schema = Schema {
    name: "build data of a signature",
    keys: &[
        ("Name", Shape::Name),
        ("Date", Shape::Str),
        ("R", Shape::Num),
        ("PreRelease", Shape::Bool),
        ("OS", Shape::ArrayOf(&Shape::Name)),
        ("NonEFontNoWarn", Shape::Bool),
        ("TrustedMode", Shape::Bool),
        ("V", Shape::Num),
        ("REx", Shape::Str),
    ],
};

/// The build properties of a signature: the programs that made it.
pub static PROP_BUILD: Schema = Schema {
    name: "build properties of a signature",
    keys: &[
        ("Filter", Shape::Dict(&BUILD_DATA)),
        ("PubSec", Shape::Dict(&BUILD_DATA)),
        ("App", Shape::Dict(&BUILD_DATA)),
        ("SigQ", Shape::Dict(&BUILD_DATA)),
    ],
};

/// A signature (the value of a signature field): the signature, who and when, what it covers and
/// the programs that made it.
pub static SIGNATURE: Schema = Schema {
    name: "signature",
    keys: &[
        ("Type", Shape::NameIn(&["Sig", "DocTimeStamp"])),
        ("Filter", Shape::Name),
        ("SubFilter", Shape::Name),
        ("Contents", Shape::Str),
        (
            "Cert",
            Shape::OneOf(&[Shape::Str, Shape::ArrayOf(&Shape::Str)]),
        ),
        ("ByteRange", Shape::ArrayOf(&Shape::Int)),
        (
            "Reference",
            Shape::ArrayOf(&Shape::Dict(&SIGNATURE_REFERENCE)),
        ),
        ("Changes", Shape::ArrayOf(&Shape::Int)),
        ("Name", Shape::Str),
        ("M", Shape::Str),
        ("Location", Shape::Str),
        ("Reason", Shape::Str),
        ("ContactInfo", Shape::Str),
        ("R", Shape::Int),
        ("V", Shape::Int),
        ("Prop_Build", Shape::Dict(&PROP_BUILD)),
        ("Prop_AuthTime", Shape::Int),
        (
            "Prop_AuthType",
            Shape::NameIn(&["PIN", "Password", "Fingerprint"]),
        ),
    ],
};

/// A file specification (of a go-to-remote or a submit-form action): which file, never its data
/// (embedded files, related files and collection items are attached files, which go).
pub static FILE_SPEC: Schema = Schema {
    name: "file specification",
    keys: &[
        ("Type", Shape::NameIn(&["Filespec", "F"])),
        ("FS", Shape::NameIn(&["URL"])),
        ("F", Shape::Str),
        ("UF", Shape::Str),
        ("DOS", Shape::Str),
        ("Mac", Shape::Str),
        ("Unix", Shape::Str),
        ("ID", Shape::ArrayOf(&Shape::Str)),
        ("V", Shape::Bool),
        ("Desc", Shape::Str),
    ],
};

/// A file specification: a string, or a dictionary.
pub static FILE_SPEC_VALUE: Shape = Shape::OneOf(&[Shape::Str, Shape::Dict(&FILE_SPEC)]);

/// The character collection of a CID font or a character map.
pub static CID_SYSTEM_INFO: Schema = Schema {
    name: "character collection",
    keys: &[
        ("Registry", Shape::Str),
        ("Ordering", Shape::Str),
        ("Supplement", Shape::Int),
    ],
};

/// The character collection of a character map: one, or (older maps) a list.
pub static CID_SYSTEM_INFOS: Shape = Shape::OneOf(&[
    Shape::Dict(&CID_SYSTEM_INFO),
    Shape::ArrayOf(&Shape::Dict(&CID_SYSTEM_INFO)),
]);

/// The style of a font descriptor.
pub static FONT_STYLE: Schema = Schema {
    name: "font style",
    keys: &[("Panose", Shape::Str)],
};

// The logical structure.

const STRUCT_KID: Shape = Shape::OneOf(&[Shape::Int, Shape::Obj(struct_kid)]);
const STRUCT_KIDS: Shape = Shape::OneOf(&[STRUCT_KID, Shape::ArrayOf(&STRUCT_KID)]);
const ATTRIBUTE: Shape = Shape::OneOf(&[Shape::Obj(attribute), Shape::Int]);
const ATTRIBUTES: Shape = Shape::OneOf(&[Shape::Obj(attribute), Shape::ArrayOf(&ATTRIBUTE)]);

/// The root of the structure tree.
pub static STRUCT_TREE_ROOT: Schema = Schema {
    name: "structure tree root",
    keys: &[
        ("Type", Shape::NameIn(&["StructTreeRoot"])),
        ("K", STRUCT_KIDS),
        ("IDTree", Shape::Obj(id_tree)),
        ("ParentTree", Shape::Obj(parent_tree)),
        ("ParentTreeNextKey", Shape::Int),
        ("RoleMap", Shape::Map(&Shape::Name)),
        ("ClassMap", Shape::Map(&ATTRIBUTES)),
    ],
};

/// An element of the structure.
pub static STRUCT_ELEM: Schema = Schema {
    name: "structure element",
    keys: &[
        ("Type", Shape::NameIn(&["StructElem"])),
        ("S", Shape::Name),
        ("P", Shape::Ref),
        ("ID", Shape::Str),
        ("Pg", Shape::Ref),
        ("K", STRUCT_KIDS),
        ("A", ATTRIBUTES),
        (
            "C",
            Shape::OneOf(&[
                Shape::Name,
                Shape::ArrayOf(&Shape::OneOf(&[Shape::Name, Shape::Int])),
            ]),
        ),
        ("R", Shape::Int),
        ("T", Shape::Str),
        ("Lang", Shape::Str),
        ("Alt", Shape::Str),
        ("E", Shape::Str),
        ("ActualText", Shape::Str),
    ],
};

/// A marked-content reference of the structure.
pub static MCR: Schema = Schema {
    name: "marked-content reference",
    keys: &[
        ("Type", Shape::NameIn(&["MCR"])),
        ("Pg", Shape::Ref),
        ("Stm", Shape::Ref),
        ("StmOwn", Shape::Ref),
        ("MCID", Shape::Int),
    ],
};

/// An object reference of the structure.
pub static OBJR: Schema = Schema {
    name: "object reference",
    keys: &[
        ("Type", Shape::NameIn(&["OBJR"])),
        ("Pg", Shape::Ref),
        ("Obj", Shape::Ref),
    ],
};

/// A node of the number tree from marked content to the structure (`/ParentTree`).
pub static PARENT_TREE: Schema = Schema {
    name: "node of the parent tree",
    keys: &[
        // Chromium writes this type on the root of the tree.
        ("Type", Shape::NameIn(&["ParentTree"])),
        ("Kids", Shape::ArrayOf(&Shape::Obj(parent_tree))),
        ("Nums", Shape::ArrayOf(&Shape::Plain)),
        ("Limits", Shape::ArrayOf(&Shape::Int)),
    ],
};

/// A node of the name tree of the identifiers of structure elements (`/IDTree`).
pub static ID_TREE: Schema = Schema {
    name: "node of the tree of structure identifiers",
    keys: &[
        ("Kids", Shape::ArrayOf(&Shape::Obj(id_tree))),
        (
            "Names",
            Shape::ArrayOf(&Shape::OneOf(&[Shape::Str, Shape::Ref])),
        ),
        ("Limits", Shape::ArrayOf(&Shape::Str)),
    ],
};

/// The standard attributes of layout (their values are names, numbers and arrays of them).
pub static LAYOUT_ATTRIBUTES: Schema = Schema {
    name: "layout attributes",
    keys: &[
        ("O", Shape::NameIn(&["Layout"])),
        ("Placement", Shape::Plain),
        ("WritingMode", Shape::Plain),
        ("BackgroundColor", Shape::Plain),
        ("BorderColor", Shape::Plain),
        ("BorderStyle", Shape::Plain),
        ("BorderThickness", Shape::Plain),
        ("Padding", Shape::Plain),
        ("Color", Shape::Plain),
        ("SpaceBefore", Shape::Plain),
        ("SpaceAfter", Shape::Plain),
        ("StartIndent", Shape::Plain),
        ("EndIndent", Shape::Plain),
        ("TextIndent", Shape::Plain),
        ("TextAlign", Shape::Plain),
        ("BBox", Shape::Plain),
        ("Width", Shape::Plain),
        ("Height", Shape::Plain),
        ("BlockAlign", Shape::Plain),
        ("InlineAlign", Shape::Plain),
        ("TBorderStyle", Shape::Plain),
        ("TPadding", Shape::Plain),
        ("BaselineShift", Shape::Plain),
        ("LineHeight", Shape::Plain),
        ("TextDecorationColor", Shape::Plain),
        ("TextDecorationThickness", Shape::Plain),
        ("TextDecorationType", Shape::Plain),
        ("TextPosition", Shape::Plain),
        ("RubyAlign", Shape::Plain),
        ("RubyPosition", Shape::Plain),
        ("GlyphOrientationVertical", Shape::Plain),
        ("ColumnCount", Shape::Plain),
        ("ColumnGap", Shape::Plain),
        ("ColumnWidths", Shape::Plain),
    ],
};

/// The standard attributes of lists.
pub static LIST_ATTRIBUTES: Schema = Schema {
    name: "list attributes",
    keys: &[
        ("O", Shape::NameIn(&["List"])),
        ("ListNumbering", Shape::Name),
        ("ContinuedList", Shape::Bool),
        ("ContinuedFrom", Shape::Str),
    ],
};

/// The standard attributes of form fields in the structure.
pub static PRINT_FIELD_ATTRIBUTES: Schema = Schema {
    name: "print field attributes",
    keys: &[
        ("O", Shape::NameIn(&["PrintField"])),
        ("Role", Shape::Name),
        ("checked", Shape::Name),
        ("Checked", Shape::Name),
        ("Desc", Shape::Str),
    ],
};

/// The standard attributes of tables.
pub static TABLE_ATTRIBUTES: Schema = Schema {
    name: "table attributes",
    keys: &[
        ("O", Shape::NameIn(&["Table"])),
        ("RowSpan", Shape::Int),
        ("ColSpan", Shape::Int),
        ("Headers", Shape::ArrayOf(&Shape::Str)),
        ("Scope", Shape::Name),
        ("Summary", Shape::Str),
        ("Short", Shape::Str),
    ],
};

/// Attributes of any other kind (`/O`: the user properties, and those of XML, HTML, CSS and other
/// formats, whose keys are whatever that format names): no list holds them, so none stays.
pub static OTHER_ATTRIBUTES: Schema = Schema {
    name: "attributes of a kind outside the standard ones",
    keys: &[],
};

static STRUCT_TREE_ROOT_SHAPE: Shape = Shape::Dict(&STRUCT_TREE_ROOT);
static STRUCT_ELEM_SHAPE: Shape = Shape::Dict(&STRUCT_ELEM);
static MCR_SHAPE: Shape = Shape::Dict(&MCR);
static OBJR_SHAPE: Shape = Shape::Dict(&OBJR);
static PARENT_TREE_SHAPE: Shape = Shape::Dict(&PARENT_TREE);
static ID_TREE_SHAPE: Shape = Shape::Dict(&ID_TREE);
static LAYOUT_ATTRIBUTES_SHAPE: Shape = Shape::Dict(&LAYOUT_ATTRIBUTES);
static LIST_ATTRIBUTES_SHAPE: Shape = Shape::Dict(&LIST_ATTRIBUTES);
static PRINT_FIELD_ATTRIBUTES_SHAPE: Shape = Shape::Dict(&PRINT_FIELD_ATTRIBUTES);
static TABLE_ATTRIBUTES_SHAPE: Shape = Shape::Dict(&TABLE_ATTRIBUTES);
static OTHER_ATTRIBUTES_SHAPE: Shape = Shape::Dict(&OTHER_ATTRIBUTES);

fn struct_tree_root(_: &Obj) -> &'static Shape {
    &STRUCT_TREE_ROOT_SHAPE
}

/// A kid of a structure element, by its type: a marked-content reference, an object reference, or
/// an element.
fn struct_kid(d: &Obj) -> &'static Shape {
    match d.get("Type").and_then(Obj::name) {
        Some("MCR") => &MCR_SHAPE,
        Some("OBJR") => &OBJR_SHAPE,
        _ => &STRUCT_ELEM_SHAPE,
    }
}

fn attribute(d: &Obj) -> &'static Shape {
    match d.get("O").and_then(Obj::name) {
        Some("Layout") => &LAYOUT_ATTRIBUTES_SHAPE,
        Some("List") => &LIST_ATTRIBUTES_SHAPE,
        Some("PrintField") => &PRINT_FIELD_ATTRIBUTES_SHAPE,
        Some("Table") => &TABLE_ATTRIBUTES_SHAPE,
        _ => &OTHER_ATTRIBUTES_SHAPE,
    }
}

fn parent_tree(_: &Obj) -> &'static Shape {
    &PARENT_TREE_SHAPE
}

fn id_tree(_: &Obj) -> &'static Shape {
    &ID_TREE_SHAPE
}

/// A list of marked-content properties (an entry of `/Properties` of resources): a layer when its
/// `/Type` says so, and otherwise the keys a property list of the structure or of a layer has
/// (`BDC /OC` takes an entry of no type for a group).
pub static PROPERTY_LIST: Schema = Schema {
    name: "marked-content property list",
    keys: &[
        ("Name", Shape::Str),
        ("Intent", INTENT),
        ("Usage", Shape::Dict(&OC_USAGE)),
        ("MCID", Shape::Int),
        ("ActualText", Shape::Str),
        ("Alt", Shape::Str),
        ("E", Shape::Str),
        ("Lang", Shape::Str),
    ],
};

/// The types of an artifact (marked content that is no real content: a running header, a page
/// number, a background).
const ARTIFACT_TYPES: &[&str] = &["Pagination", "Layout", "Page", "Background", "Inline"];

/// The property list of an artifact (`/Artifact <<..>> BDC`): its kind, where it sits and what it
/// is attached to, with the keys of the structure's property lists.
pub static ARTIFACT_PROPERTIES: Schema = Schema {
    name: "property list of an artifact",
    keys: &[
        ("Type", Shape::NameIn(ARTIFACT_TYPES)),
        ("BBox", Shape::ArrayOf(&Shape::Num)),
        (
            "Attached",
            Shape::ArrayOf(&Shape::NameIn(&["Top", "Bottom", "Left", "Right"])),
        ),
        (
            "Subtype",
            Shape::NameIn(&[
                "Header",
                "Footer",
                "Watermark",
                "PageNum",
                "Bates",
                "LineNum",
                "Redaction",
            ]),
        ),
        ("MCID", Shape::Int),
        ("ActualText", Shape::Str),
        ("Alt", Shape::Str),
        ("E", Shape::Str),
        ("Lang", Shape::Str),
    ],
};

static PROPERTY_LIST_SHAPE: Shape = Shape::Dict(&PROPERTY_LIST);
static ARTIFACT_SHAPE: Shape = Shape::Dict(&ARTIFACT_PROPERTIES);
static OCG_SHAPE: Shape = Shape::Dict(&OCG);
static OCMD_SHAPE: Shape = Shape::Dict(&OCMD);

fn property_list(d: &Obj) -> &'static Shape {
    match d.get("Type").and_then(Obj::name) {
        Some("OCG") => &OCG_SHAPE,
        Some("OCMD") => &OCMD_SHAPE,
        Some(t) if ARTIFACT_TYPES.contains(&t) => &ARTIFACT_SHAPE,
        _ => &PROPERTY_LIST_SHAPE,
    }
}

/// The shape of a property list written in place in content, after the tag of its `BDC` or `DP`:
/// for `/OC`, a layer (a group or a membership dictionary, as [`Shape::Layer`] reads it); for
/// `/Artifact`, the property list of an artifact; otherwise as an entry of `/Properties` of
/// resources is read.
pub fn marked_content(tag: &[u8], d: &Obj) -> &'static Shape {
    match tag {
        b"OC" => &Shape::Layer,
        b"Artifact" if !matches!(d.get("Type").and_then(Obj::name), Some("OCG" | "OCMD")) => {
            &ARTIFACT_SHAPE
        }
        _ => property_list(d),
    }
}

/// The marked-content properties of resources.
pub static PROPERTIES: Shape = Shape::Map(&Shape::Obj(property_list));

/// The keys of the catalog that name dictionaries held to the lists here, with their shapes.
pub static CATALOG_PARTS: [(&str, &Shape); 6] = [
    ("Extensions", &EXTENSIONS),
    ("Outlines", &Shape::Obj(outlines)),
    ("Threads", &Shape::ArrayOf(&Shape::Obj(thread))),
    ("PageLabels", &Shape::Obj(page_label_tree)),
    ("Dests", &DESTS),
    ("StructTreeRoot", &Shape::Obj(struct_tree_root)),
];

/// The keys of a page that name dictionaries held to the lists here.
pub static PAGE_PARTS: [(&str, &Shape); 2] = [
    ("B", &Shape::ArrayOf(&Shape::Obj(bead))),
    ("PresSteps", &Shape::Obj(nav_node)),
];

/// The values of the catalog (`catalog`, read with `resolve`) that hold dictionaries of the lists
/// here, with their shapes: those of [`CATALOG_PARTS`], and the tree of named destinations of the
/// name dictionary.
pub fn catalog_roots<'r>(
    catalog: &'r Obj,
    resolve: &dyn Fn(&'r Obj) -> &'r Obj,
    out: &mut Vec<(&'r Obj, &'static Shape)>,
) {
    for (k, shape) in CATALOG_PARTS.iter() {
        if let Some(x) = catalog.get(k) {
            out.push((x, *shape));
        }
    }
    if let Some(names) = catalog.get("Names") {
        if let Some(t) = resolve(names).get("Dests") {
            out.push((t, &DEST_TREE_ROOT));
        }
    }
}

static DEST_TREE_ROOT: Shape = Shape::Obj(dest_tree);

/// The values of a page that hold dictionaries of the lists here (see [`PAGE_PARTS`]).
pub fn page_roots<'r>(page: &'r Obj, out: &mut Vec<(&'r Obj, &'static Shape)>) {
    for (k, shape) in PAGE_PARTS.iter() {
        if let Some(x) = page.get(k) {
            out.push((x, *shape));
        }
    }
}

/// The document information that the trailer names.
pub fn trailer_roots<'r>(trailer: &'r Obj, out: &mut Vec<(&'r Obj, &'static Shape)>) {
    if let Some(x) = trailer.get("Info") {
        out.push((x, &INFO_ROOT));
    }
}

static INFO_ROOT: Shape = Shape::Obj(info);

/// The values of any dictionary in `v` that hold dictionaries of the lists here by the key that
/// names them: the lock and the seed value of a signature field, the file specification of a
/// go-to-remote or submit-form action, and the marked-content properties of resources.
pub fn keyed_roots<'r>(v: &'r Obj, out: &mut Vec<(&'r Obj, &'static Shape)>) {
    keyed_roots_at(v, out, 0);
}

fn keyed_roots_at<'r>(v: &'r Obj, out: &mut Vec<(&'r Obj, &'static Shape)>, depth: usize) {
    if depth > 64 {
        return;
    }
    match v {
        Obj::Dict(entries) => {
            for (k, x) in entries {
                if let Some(shape) = keyed_shape(k, v) {
                    out.push((x, shape));
                }
                keyed_roots_at(x, out, depth + 1);
            }
        }
        Obj::Array(a) => a.iter().for_each(|x| keyed_roots_at(x, out, depth + 1)),
        _ => {}
    }
}

/// The shape of the value of `key` in the dictionary `dict`, when it is one of those
/// [`keyed_roots`] finds.
pub fn keyed_shape(key: &str, dict: &Obj) -> Option<&'static Shape> {
    let action = dict.get("S").and_then(Obj::name);
    match key {
        "Lock" => Some(&LOCK_SHAPE),
        "SV" => Some(&SEED_VALUE_SHAPE),
        "F" if matches!(action, Some("GoToR" | "SubmitForm")) => Some(&FILE_SPEC_VALUE),
        "Properties" => Some(&PROPERTIES),
        // The signature of a signature field.
        "V" if dict.get("FT").and_then(Obj::name) == Some("Sig") => Some(&SIGNATURE_SHAPE),
        _ => None,
    }
}

static SIGNATURE_SHAPE: Shape = Shape::Dict(&SIGNATURE);

static LOCK_SHAPE: Shape = Shape::Dict(&SIG_FIELD_LOCK);
static SEED_VALUE_SHAPE: Shape = Shape::Dict(&SEED_VALUE);

/// The schema of a layer dictionary (see [`Shape::Layer`]).
pub fn layer_schema(d: &Obj) -> &'static Schema {
    match d.get("Type").and_then(Obj::name) {
        Some("OCMD") => &OCMD,
        _ => &OCG,
    }
}

/// The objects that `v`, read as `shape`, names as layer dictionaries (see [`Shape::Layer`]):
/// the scrub cuts those objects to the schema of a layer wherever they are written.
pub fn layer_refs(v: &Obj, shape: &Shape, resolve: &dyn Fn(&Obj) -> Obj, out: &mut Vec<u32>) {
    layer_refs_at(v, shape, resolve, out, 0);
}

fn layer_refs_at(
    v: &Obj,
    shape: &Shape,
    resolve: &dyn Fn(&Obj) -> Obj,
    out: &mut Vec<u32>,
    depth: usize,
) {
    if depth > 32 {
        return;
    }
    match (shape, v) {
        (Shape::Layer, Obj::Ref(n)) => out.push(*n),
        (Shape::Layer, Obj::Dict(_)) => {
            layer_refs_at(v, &Shape::Dict(layer_schema(v)), resolve, out, depth + 1)
        }
        (Shape::OneOf(shapes), _) => {
            for s in shapes.iter() {
                let mut d = 0;
                if fit_at(v, s, resolve, &mut d, depth + 1).is_some() && d == 0 {
                    return layer_refs_at(v, s, resolve, out, depth + 1);
                }
            }
        }
        (_, Obj::Ref(_)) if !matches!(shape, Shape::Ref | Shape::Plain) => {
            let target = resolve(v);
            if !matches!(target, Obj::Ref(_)) {
                layer_refs_at(&target, shape, resolve, out, depth + 1);
            }
        }
        (Shape::ArrayOf(inner), Obj::Array(a)) => {
            for x in a {
                layer_refs_at(x, inner, resolve, out, depth + 1);
            }
        }
        (Shape::Dict(schema), Obj::Dict(entries)) => {
            for (k, x) in entries {
                if let Some(s) = schema.shape(k) {
                    layer_refs_at(x, s, resolve, out, depth + 1);
                }
            }
        }
        _ => {}
    }
}

/// The schema of a dictionary by its type, for one that is an object of its own.
pub fn schema_of_type(d: &Obj) -> Option<&'static Schema> {
    match d.get("Type").and_then(Obj::name) {
        Some("OCG") => Some(&OCG),
        Some("OCMD") => Some(&OCMD),
        _ => None,
    }
}

fn numbers(v: &Obj, lens: &[usize]) -> bool {
    matches!(v, Obj::Array(a)
        if (lens.is_empty() || lens.contains(&a.len()))
            && a.iter().all(|x| matches!(x, Obj::Int(_) | Obj::Real(_))))
}

fn plain(v: &Obj, depth: usize) -> bool {
    match v {
        Obj::Null | Obj::Bool(_) | Obj::Int(_) | Obj::Real(_) | Obj::Name(_) | Obj::Ref(_) => true,
        Obj::Array(a) => depth < 32 && a.iter().all(|x| plain(x, depth + 1)),
        Obj::Str(_) | Obj::Dict(_) => false,
    }
}

/// `v` cut to `shape`: `None` when it does not have it, and otherwise the value with every key
/// that is not on its list (at any level) left out. A reference is kept as it is (the object it
/// names is kept where a reference is asked for (and in plain values); anywhere else the value it
/// names is read with `resolve` and written in its place. `dropped` counts what was left out.
pub fn fit(
    v: &Obj,
    shape: &Shape,
    resolve: &dyn Fn(&Obj) -> Obj,
    dropped: &mut usize,
) -> Option<Obj> {
    fit_at(v, shape, resolve, dropped, 0)
}

fn fit_at(
    v: &Obj,
    shape: &Shape,
    resolve: &dyn Fn(&Obj) -> Obj,
    dropped: &mut usize,
    depth: usize,
) -> Option<Obj> {
    if depth > 32 {
        *dropped += 1;
        return None;
    }
    if let Obj::Ref(_) = v {
        if !matches!(
            shape,
            Shape::Ref
                | Shape::Plain
                | Shape::OneOf(_)
                | Shape::Layer
                | Shape::Obj(_)
                | Shape::Role
        ) {
            let target = resolve(v);
            if matches!(target, Obj::Ref(_)) {
                *dropped += 1;
                return None;
            }
            return fit_at(&target, shape, resolve, dropped, depth + 1);
        }
    }
    let out = match (shape, v) {
        (Shape::Bool, Obj::Bool(_)) => Some(v.clone()),
        (Shape::Num, Obj::Int(_) | Obj::Real(_)) => Some(v.clone()),
        (Shape::Int, Obj::Int(_)) => Some(v.clone()),
        (Shape::Str, Obj::Str(_)) => Some(v.clone()),
        (Shape::Name, Obj::Name(_)) => Some(v.clone()),
        (Shape::NameIn(list), Obj::Name(n)) if list.contains(&n.as_str()) => Some(v.clone()),
        (Shape::StrIn(list), Obj::Str(s)) if list.iter().any(|w| w.as_bytes() == s.as_slice()) => {
            Some(v.clone())
        }
        (Shape::Ref | Shape::Layer | Shape::Obj(_), Obj::Ref(_)) | (Shape::Role, _) => {
            Some(v.clone())
        }
        (Shape::Obj(pick), Obj::Dict(_)) => fit_at(v, pick(v), resolve, dropped, depth + 1),
        (Shape::Map(inner), Obj::Dict(entries)) => Some(Obj::Dict(
            entries
                .iter()
                .filter_map(|(k, x)| {
                    fit_at(x, inner, resolve, dropped, depth + 1).map(|x| (k.clone(), x))
                })
                .collect(),
        )),
        (Shape::Layer, Obj::Dict(entries)) => {
            Some(fit_dict(entries, layer_schema(v), resolve, dropped, depth))
        }
        (Shape::ArrayOf(inner), Obj::Array(a)) => Some(Obj::Array(
            a.iter()
                .filter_map(|x| fit_at(x, inner, resolve, dropped, depth + 1))
                .collect(),
        )),
        (Shape::OneOf(shapes), _) => {
            let mut best = None;
            for s in shapes.iter() {
                let mut d = 0;
                if let Some(x) = fit_at(v, s, resolve, &mut d, depth + 1) {
                    if d == 0 {
                        return Some(x);
                    }
                    best = best.or(Some((x, d)));
                }
            }
            best.map(|(x, d)| {
                *dropped += d;
                x
            })
        }
        (Shape::Dict(schema), Obj::Dict(entries)) => {
            Some(fit_dict(entries, schema, resolve, dropped, depth))
        }
        (Shape::Plain, _) if plain(v, 0) => Some(v.clone()),
        (Shape::Nums(lens), _) if numbers(v, lens) => Some(v.clone()),
        _ => None,
    };
    if out.is_none() {
        *dropped += 1;
    }
    out
}

fn fit_dict(
    entries: &[(String, Obj)],
    schema: &Schema,
    resolve: &dyn Fn(&Obj) -> Obj,
    dropped: &mut usize,
    depth: usize,
) -> Obj {
    let mut keep = Vec::with_capacity(entries.len());
    for (k, x) in entries {
        match schema.shape(k) {
            Some(s) => {
                if let Some(x) = fit_at(x, s, resolve, dropped, depth + 1) {
                    keep.push((k.clone(), x));
                }
            }
            None => *dropped += 1,
        }
    }
    Obj::Dict(keep)
}

/// A dictionary cut to its list of keys (see [`fit`]).
pub fn fit_dictionary(
    d: &Obj,
    schema: &Schema,
    resolve: &dyn Fn(&Obj) -> Obj,
    dropped: &mut usize,
) -> Obj {
    match d {
        Obj::Dict(entries) => fit_dict(entries, schema, resolve, dropped, 0),
        other => other.clone(),
    }
}

/// What a check of shapes went through ([`misfits_seen`]): the dictionaries it held to a list of
/// keys (in place, and those that a reference names where a dictionary is asked for), and the
/// values it left to the roles that read them ([`Shape::Role`]), by their keys. The canonical
/// profile takes the dictionaries for entered (see its closed world) and checks the values in their
/// roles.
#[derive(Debug, Default)]
pub struct Checked {
    pub dicts: Vec<Place>,
    pub roles: Vec<(String, Obj, Place)>,
}

/// One step down into a value: the entry of a key, or an item of an array.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Seg {
    Key(String),
    Index(usize),
}

/// What a place starts from: the value the caller handed to the check (by its address, which the
/// caller maps to where that value is in the file), or the object that a reference names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Base {
    At(usize),
    Object(u32),
}

/// Where a value that a check went through is: its base and the steps down to it. The canonical
/// profile ties what a role entered to this place, not to what the value holds, so that an equal
/// dictionary elsewhere in the file is not taken for entered.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub base: Base,
    pub path: Vec<Seg>,
}

impl Place {
    /// The place of the value `v` itself, which the caller can map back by its address.
    pub fn of(v: &Obj) -> Place {
        Place {
            base: Base::At(v as *const Obj as usize),
            path: Vec::new(),
        }
    }

    fn down(&self, s: Seg) -> Place {
        let mut path = self.path.clone();
        path.push(s);
        Place {
            base: self.base,
            path,
        }
    }
}

/// What of `v` does not have `shape`, in words, with `resolve` to follow references to
/// dictionaries (a reference where a value of a simple shape is asked for is read too).
pub fn misfits(v: &Obj, shape: &Shape, resolve: &dyn Fn(&Obj) -> Obj, at: &str) -> Vec<String> {
    misfits_seen(v, shape, resolve, at, &mut Checked::default())
}

/// [`misfits`], with what the check went through added to `seen`.
pub fn misfits_seen(
    v: &Obj,
    shape: &Shape,
    resolve: &dyn Fn(&Obj) -> Obj,
    at: &str,
    seen: &mut Checked,
) -> Vec<String> {
    let mut out = Vec::new();
    misfits_at(v, shape, resolve, at, &Place::of(v), &mut out, seen, 0);
    out
}

#[allow(clippy::too_many_arguments)]
fn misfits_at(
    v: &Obj,
    shape: &Shape,
    resolve: &dyn Fn(&Obj) -> Obj,
    at: &str,
    place: &Place,
    out: &mut Vec<String>,
    seen: &mut Checked,
    depth: usize,
) {
    if depth > 32 {
        out.push(format!("{at} is nested too deep"));
        return;
    }
    if let (Obj::Ref(_), Shape::Ref | Shape::Plain | Shape::Obj(_)) | (_, Shape::Role) = (v, shape)
    {
        return;
    }
    let resolved;
    let named;
    let (v, place) = match (v, matches!(shape, Shape::OneOf(_))) {
        // A layer by a reference is checked here, as the dictionary it names (a reference to
        // anything else is not a layer); what is in it is in that object.
        (Obj::Ref(n), false) => {
            resolved = resolve(v);
            named = Place {
                base: Base::Object(*n),
                path: Vec::new(),
            };
            (&resolved, &named)
        }
        _ => (v, place),
    };
    let ok = match (shape, v) {
        (Shape::Bool, Obj::Bool(_))
        | (Shape::Num, Obj::Int(_) | Obj::Real(_))
        | (Shape::Int, Obj::Int(_))
        | (Shape::Str, Obj::Str(_))
        | (Shape::Name, Obj::Name(_)) => true,
        (Shape::NameIn(list), Obj::Name(n)) => list.contains(&n.as_str()),
        (Shape::StrIn(list), Obj::Str(s)) => list.iter().any(|w| w.as_bytes() == s.as_slice()),
        (Shape::Layer, Obj::Dict(_)) => {
            misfits_at(
                v,
                &Shape::Dict(layer_schema(v)),
                resolve,
                at,
                place,
                out,
                seen,
                depth + 1,
            );
            true
        }
        (Shape::Obj(pick), Obj::Dict(_)) => {
            misfits_at(v, pick(v), resolve, at, place, out, seen, depth + 1);
            true
        }
        (Shape::ArrayOf(inner), Obj::Array(a)) => {
            for (i, x) in a.iter().enumerate() {
                let p = place.down(Seg::Index(i));
                misfits_at(x, inner, resolve, at, &p, out, seen, depth + 1);
            }
            true
        }
        (Shape::OneOf(shapes), _) => shapes.iter().any(|s| {
            let mut o = Vec::new();
            let mut sn = Checked::default();
            misfits_at(v, s, resolve, at, place, &mut o, &mut sn, depth + 1);
            if o.is_empty() {
                seen.dicts.append(&mut sn.dicts);
                seen.roles.append(&mut sn.roles);
            }
            o.is_empty()
        }),
        (Shape::Dict(schema), Obj::Dict(entries)) => {
            seen.dicts.push(place.clone());
            for (k, x) in entries {
                let p = place.down(Seg::Key(k.clone()));
                match schema.shape(k) {
                    Some(Shape::Role) => seen.roles.push((k.clone(), x.clone(), p)),
                    Some(s) => misfits_at(
                        x,
                        s,
                        resolve,
                        &format!("{at} /{k}"),
                        &p,
                        out,
                        seen,
                        depth + 1,
                    ),
                    None => out.push(format!(
                        "{at} has the key /{k}, which is not one the {} has",
                        schema.name
                    )),
                }
            }
            true
        }
        (Shape::Map(inner), Obj::Dict(entries)) => {
            seen.dicts.push(place.clone());
            for (k, x) in entries {
                misfits_at(
                    x,
                    inner,
                    resolve,
                    &format!("{at} /{k}"),
                    &place.down(Seg::Key(k.clone())),
                    out,
                    seen,
                    depth + 1,
                );
            }
            true
        }
        (Shape::Plain, _) => plain(v, 0),
        (Shape::Nums(lens), _) => numbers(v, lens),
        _ => false,
    };
    if !ok {
        out.push(format!(
            "{at} is not of the shape the specification gives it"
        ));
    }
}

/// The objects that references name where a dictionary is asked for in a shape ([`Shape::Obj`]),
/// down from `roots` (a value and the shape it is held to), each once with the shape that its
/// place picks for it. The scrub cuts each of them to that shape, and the canonical profile holds
/// each to it; a chain or a tree of objects is read here one object at a time, however long or
/// deep it is, and a cycle ends where it comes back.
pub fn objects(
    roots: &[(&Obj, &'static Shape)],
    resolve: &dyn Fn(&Obj) -> Obj,
) -> Vec<(u32, &'static Shape)> {
    let mut out: Vec<(u32, &'static Shape)> = Vec::new();
    let mut seen: std::collections::HashSet<(u32, usize)> = std::collections::HashSet::new();
    let mut todo: Vec<(Obj, &'static Shape)> =
        roots.iter().map(|(v, s)| ((*v).clone(), *s)).collect();
    while let Some((v, shape)) = todo.pop() {
        if out.len() > MAX_OBJECTS {
            break;
        }
        named(
            &v,
            shape,
            resolve,
            &mut |n, target, s| {
                if seen.insert((n, s as *const Shape as usize)) {
                    out.push((n, s));
                    todo.push((target, s));
                }
            },
            0,
        );
    }
    out
}

/// The most objects [`objects`] reads: past it the rest is not held to a shape here, so the
/// profile finds them entered by no role.
const MAX_OBJECTS: usize = 1 << 20;

fn named(
    v: &Obj,
    shape: &'static Shape,
    resolve: &dyn Fn(&Obj) -> Obj,
    f: &mut dyn FnMut(u32, Obj, &'static Shape),
    depth: usize,
) {
    if depth > 32 {
        return;
    }
    match (shape, v) {
        (Shape::Obj(pick), Obj::Ref(n)) => {
            let target = resolve(v);
            if target.is_dict() {
                let s = pick(&target);
                f(*n, target, s);
            }
        }
        (Shape::Obj(pick), Obj::Dict(_)) => named(v, pick(v), resolve, f, depth + 1),
        (Shape::Role | Shape::Ref | Shape::Plain | Shape::Layer, _) => {}
        (Shape::OneOf(shapes), _) => {
            if let Some(s) = shapes
                .iter()
                .find(|s| misfits(v, s, resolve, "").is_empty())
            {
                named(v, s, resolve, f, depth + 1);
            }
        }
        (_, Obj::Ref(_)) => {
            let target = resolve(v);
            if !matches!(target, Obj::Ref(_)) {
                named(&target, shape, resolve, f, depth + 1);
            }
        }
        (Shape::ArrayOf(inner), Obj::Array(a)) => {
            for x in a {
                named(x, inner, resolve, f, depth + 1);
            }
        }
        (Shape::Dict(schema), Obj::Dict(entries)) => {
            for (k, x) in entries {
                if let Some(s) = schema.shape(k) {
                    named(x, s, resolve, f, depth + 1);
                }
            }
        }
        (Shape::Map(inner), Obj::Dict(entries)) => {
            for (_, x) in entries {
                named(x, inner, resolve, f, depth + 1);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdfobj::parse;

    fn o(t: &str) -> Obj {
        parse(t.as_bytes(), 0).unwrap().0
    }

    #[test]
    fn keys_and_values_off_the_list_go_at_every_level() {
        let none = |_: &Obj| Obj::Null;
        let mut n = 0;
        let v = o("<< /HideToolbar true /Duplex << /X (secret) >> /Acme (secret) /NumCopies 2 >>");
        let out = fit(&v, &Shape::Dict(&VIEWER_PREFERENCES), &none, &mut n).unwrap();
        assert_eq!(out, o("<< /HideToolbar true /NumCopies 2 >>"));
        assert_eq!(n, 2);
        let mut n = 0;
        let v = o("<< /Type /OCG /Name (L) /Usage << /Export << /ExportState /ON /Acme (s) >> /User << /Name (Kari) >> >> >>");
        let out = fit_dictionary(&v, &OCG, &none, &mut n);
        assert_eq!(
            out,
            o("<< /Type /OCG /Name (L) /Usage << /Export << /ExportState /ON >> >> >>")
        );
        assert_eq!(n, 2);
    }

    #[test]
    fn the_profile_names_what_does_not_fit() {
        let none = |_: &Obj| o("<< /Type /OCG /Name (L) >>");
        let v = o("<< /D << /ON [1 0 R] /AS [<< /Event /View /OCGs [1 0 R] /Acme (s) >>] >> >>");
        let p = misfits(&v, &Shape::Dict(&OC_PROPERTIES), &none, "x");
        assert_eq!(p.len(), 1, "{p:?}");
        let v = o("<< /D << /ON [1 0 R] /Order [1 0 R [(Label) 2 0 R]] >> >>");
        assert!(misfits(&v, &Shape::Dict(&OC_PROPERTIES), &none, "x").is_empty());
        let v = o("<< /D << /Order [1 0 R << /Acme (s) >>] >> >>");
        let p = misfits(&v, &Shape::Dict(&OC_PROPERTIES), &none, "x");
        assert_eq!(p.len(), 1, "{p:?}");
        let v = o("<< /W 1 /S /D /D [3 2] >>");
        assert!(misfits(&v, &Shape::Dict(&BORDER_STYLE), &none, "x").is_empty());
        // A layer by a reference is checked as the dictionary it names.
        let private = |_: &Obj| o("<< /Name (L) /Acme (s) >>");
        let v = o("<< /OCGs [1 0 R] >>");
        let p = misfits(&v, &Shape::Dict(&OC_PROPERTIES), &private, "x");
        assert_eq!(p.len(), 1, "{p:?}");
    }
}
