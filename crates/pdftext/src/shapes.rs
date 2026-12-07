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
            Shape::Ref | Shape::Plain | Shape::OneOf(_) | Shape::Layer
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
        (Shape::Ref | Shape::Layer, Obj::Ref(_)) => Some(v.clone()),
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

/// What of `v` does not have `shape`, in words, with `resolve` to follow references to
/// dictionaries (a reference where a value of a simple shape is asked for is read too).
pub fn misfits(v: &Obj, shape: &Shape, resolve: &dyn Fn(&Obj) -> Obj, at: &str) -> Vec<String> {
    let mut out = Vec::new();
    misfits_at(v, shape, resolve, at, &mut out, 0);
    out
}

fn misfits_at(
    v: &Obj,
    shape: &Shape,
    resolve: &dyn Fn(&Obj) -> Obj,
    at: &str,
    out: &mut Vec<String>,
    depth: usize,
) {
    if depth > 32 {
        out.push(format!("{at} is nested too deep"));
        return;
    }
    if let (Obj::Ref(_), Shape::Ref | Shape::Plain) = (v, shape) {
        return;
    }
    let resolved;
    let v = if let (Obj::Ref(_), false) = (v, matches!(shape, Shape::OneOf(_))) {
        // A layer by a reference is checked here, as the dictionary it names (a reference to
        // anything else is not a layer).
        resolved = resolve(v);
        &resolved
    } else {
        v
    };
    let ok = match (shape, v) {
        (Shape::Bool, Obj::Bool(_))
        | (Shape::Num, Obj::Int(_) | Obj::Real(_))
        | (Shape::Int, Obj::Int(_))
        | (Shape::Str, Obj::Str(_))
        | (Shape::Name, Obj::Name(_)) => true,
        (Shape::NameIn(list), Obj::Name(n)) => list.contains(&n.as_str()),
        (Shape::Layer, Obj::Dict(_)) => {
            misfits_at(
                v,
                &Shape::Dict(layer_schema(v)),
                resolve,
                at,
                out,
                depth + 1,
            );
            true
        }
        (Shape::ArrayOf(inner), Obj::Array(a)) => {
            for x in a {
                misfits_at(x, inner, resolve, at, out, depth + 1);
            }
            true
        }
        (Shape::OneOf(shapes), _) => shapes.iter().any(|s| {
            let mut o = Vec::new();
            misfits_at(v, s, resolve, at, &mut o, depth + 1);
            o.is_empty()
        }),
        (Shape::Dict(schema), Obj::Dict(entries)) => {
            for (k, x) in entries {
                match schema.shape(k) {
                    Some(s) => misfits_at(x, s, resolve, &format!("{at} /{k}"), out, depth + 1),
                    None => out.push(format!(
                        "{at} has the key /{k}, which is not one the {} has",
                        schema.name
                    )),
                }
            }
            true
        }
        (Shape::Plain, _) => plain(v, 0),
        _ => false,
    };
    if !ok {
        out.push(format!(
            "{at} is not of the shape the specification gives it"
        ));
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
