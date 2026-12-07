//! The structure layer: the objects of the document as qpdf reads them (`qpdf --json`), with
//! strings, names and dictionary keys decoded. This finds what the byte layers cannot match
//! because the bytes are written another way: a name with `#2D` for `-`, a string in
//! PDFDocEncoding or UTF-16 with any escape. It also checks the rules of the spec: forbidden
//! keys (`/Metadata`, `/Thumb`, ..) and the number of revisions, and it reads the XMP packets.

use std::collections::BTreeSet;
use std::ffi::OsStr;

use partridge_pdftext::classify::{self, DictView};
use partridge_pdftext::form;
use partridge_pdftext::pdfobj::Obj;
use serde_json::{Map, Value};

use crate::layers::{push, Ctx};
use crate::search::find_all;
use crate::{Hit, Layer, Report, Result, Subject};

/// Keys whose value is rich text (XHTML) or a style string.
const RICH_KEYS: [&str; 3] = ["/RC", "/RV", "/DS"];

pub fn run(ctx: &Ctx, rep: &mut Report) -> Result<()> {
    if ctx.opts.check_valid {
        check(ctx, rep)?;
    }
    if ctx.spec.single_revision {
        revisions(ctx, rep);
    }
    let out = ctx.qpdf(&[
        OsStr::new("--json=2"),
        OsStr::new("--json-key=qpdf"),
        OsStr::new("--json-stream-data=none"),
        ctx.path.as_os_str(),
    ])?;
    if out.status != 0 && out.status != 3 {
        rep.problems.push(format!(
            "structure: qpdf could not read the structure (exit {}): {}",
            out.status,
            out.stderr.lines().next().unwrap_or("")
        ));
        return Ok(());
    }
    let doc: Value = match serde_json::from_slice(&out.stdout) {
        Ok(v) => v,
        Err(e) => {
            rep.problems
                .push(format!("structure: the qpdf JSON cannot be read: {e}"));
            return Ok(());
        }
    };
    let Some(objects) = doc.get("qpdf").and_then(Value::as_array).and_then(|a| {
        a.iter()
            .filter_map(Value::as_object)
            .find(|m| m.contains_key("trailer") || m.keys().any(|k| k.starts_with("obj:")))
    }) else {
        rep.problems
            .push("structure: the qpdf JSON has no objects".into());
        return Ok(());
    };
    let doc = form_doc(objects);
    let tree = form::Form::read(&doc);
    let mut w = Walk {
        ctx,
        objects,
        form_nodes: tree.numbers().collect(),
        metadata: BTreeSet::new(),
        rich: BTreeSet::new(),
        hits: Vec::new(),
    };
    for (key, entry) in objects {
        let (label, value) = if key == "trailer" {
            ("trailer".to_owned(), entry.get("value"))
        } else if let Some(id) = key.strip_prefix("obj:") {
            let id = id.strip_suffix(" R").unwrap_or(id);
            let v = entry
                .get("value")
                .or_else(|| entry.get("stream").and_then(|s| s.get("dict")));
            (format!("object {id}"), v)
        } else {
            continue;
        };
        if let Some(v) = value {
            w.walk(v, &label);
        }
    }
    form_places(ctx, objects, &mut w.hits);
    let metadata = std::mem::take(&mut w.metadata);
    let rich = std::mem::take(&mut w.rich);
    rep.hits.append(&mut w.hits);
    for id in rich {
        rich_stream(ctx, rep, &id)?;
    }
    for id in metadata {
        xmp(ctx, rep, &id)?;
    }
    Ok(())
}

struct Walk<'a> {
    ctx: &'a Ctx<'a>,
    objects: &'a Map<String, Value>,
    /// The nodes of the field tree (see `partridge_pdftext::form`): their values are those of
    /// fields wherever they sit.
    form_nodes: BTreeSet<u32>,
    /// Object numbers that a `/Metadata` entry points to.
    metadata: BTreeSet<String>,
    /// Streams that are the value of `/RC`, `/RV` or `/DS`.
    rich: BTreeSet<String>,
    hits: Vec<Hit>,
}

/// A dictionary of qpdf's JSON as the shared classifier reads it: keys `/Name`, name values
/// `/Name`.
struct Json<'a>(&'a Map<String, Value>);

impl DictView for Json<'_> {
    fn name_of(&self, key: &str) -> Option<&[u8]> {
        self.0
            .get(&format!("/{key}"))
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix('/'))
            .map(str::as_bytes)
    }

    fn has(&self, key: &str) -> bool {
        self.0.get(&format!("/{key}")).is_some_and(|v| !v.is_null())
    }
}

/// A value of qpdf's JSON as a value of the shared reader (names `/N`, references `5 0 R`,
/// strings `u:` or `b:`).
fn to_obj(v: &Value, depth: usize) -> Obj {
    if depth > 64 {
        return Obj::Null;
    }
    match v {
        Value::Null => Obj::Null,
        Value::Bool(b) => Obj::Bool(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Obj::Int(i),
            None => Obj::Real(n.as_f64().unwrap_or(0.0)),
        },
        Value::String(s) => {
            if let Some(name) = s.strip_prefix('/') {
                Obj::Name(name.to_owned())
            } else if let Some(n) = reference(s)
                .and_then(|r| r.split(' ').next())
                .and_then(|n| n.parse().ok())
            {
                Obj::Ref(n)
            } else {
                Obj::Str(s.as_bytes().to_vec())
            }
        }
        Value::Array(a) => Obj::Array(a.iter().map(|x| to_obj(x, depth + 1)).collect()),
        Value::Object(m) => Obj::Dict(
            m.iter()
                .map(|(k, x)| (k.trim_start_matches('/').to_owned(), to_obj(x, depth + 1)))
                .collect(),
        ),
    }
}

/// The places "form" and "signatures" read as the field tree, with the reader the engine's scrub
/// and self-check share (see `partridge_pdftext::form`): a dictionary is a node of the tree by
/// where it sits as well as by its keys, and a signature when any reading of the tree makes it
/// one.
fn form_places(ctx: &Ctx, objects: &Map<String, Value>, hits: &mut Vec<Hit>) {
    let wanted = |p: &str| ctx.spec.scrubbed_places.iter().any(|x| x == p);
    if !wanted("form") && !wanted("signatures") {
        return;
    }
    let doc = form_doc(objects);
    let tree = form::Form::read(&doc);
    let mut numbers: Vec<u32> = tree.numbers().collect();
    numbers.sort_unstable();
    form_hits(&tree, numbers, hits, &wanted);
}

/// The objects of qpdf's JSON as the shared reader of the form reads them.
fn form_doc(objects: &Map<String, Value>) -> form::Objects {
    let mut doc = form::Objects::default();
    for (key, entry) in objects {
        if key == "trailer" {
            if let Some(Obj::Ref(n)) = entry
                .get("value")
                .map(|v| to_obj(v, 0))
                .and_then(|t| t.get("Root").cloned())
            {
                doc.catalogs.push(n);
            }
            continue;
        }
        let Some(n) = key
            .strip_prefix("obj:")
            .and_then(|id| id.split(' ').next())
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let v = entry
            .get("value")
            .or_else(|| entry.get("stream").and_then(|s| s.get("dict")));
        if let Some(v) = v {
            doc.objs.insert(n, to_obj(v, 0));
        }
    }
    doc
}

fn form_hits(
    tree: &form::Form,
    numbers: Vec<u32>,
    hits: &mut Vec<Hit>,
    wanted: &dyn Fn(&str) -> bool,
) {
    for n in numbers {
        let Some(node) = tree.node(n) else { continue };
        for (place, hit) in [("form", true), ("signatures", node.is_signature())] {
            if hit && wanted(place) {
                hits.push(Hit {
                    layer: Layer::Structure,
                    subject: Subject::Rule(format!(
                        "the scrubbed place {place} holds object {n}, a node of the field tree"
                    )),
                    offset: None,
                    location: format!("object {n}"),
                    form: None,
                });
            }
        }
    }
    if !tree.complete() && (wanted("form") || wanted("signatures")) {
        hits.push(Hit {
            layer: Layer::Structure,
            subject: Subject::Rule("the field tree is too large to read whole".to_owned()),
            offset: None,
            location: "the form".to_owned(),
            form: None,
        });
    }
}

/// The places of the scrub (see [`crate::SCRUB_PLACES`]) that a dictionary is, or that its key
/// `key` belongs to.
fn scrub_places(m: &Map<String, Value>, key: Option<&str>) -> Vec<&'static str> {
    let d = Json(m);
    let sub = classify::annotation_subtype(&d);
    let annot = sub.is_some();
    let widget = sub == Some("Widget");
    let mut out = Vec::new();
    match key {
        None => {
            match sub {
                Some("Popup") => out.push("popups"),
                Some("FreeText") => out.push("annot_contents"),
                Some("Sound" | "Movie" | "Screen" | "RichMedia" | "3D") => out.push("media"),
                _ => {}
            }
            if classify::is_field(&d) {
                out.push("form");
            }
            if d.name_of("FT") == Some(b"Sig") {
                out.push("signatures");
            }
            match classify::action_type(&d) {
                Some("Sound" | "Movie" | "Rendition" | "GoTo3DView" | "RichMediaExecute") => {
                    out.push("media")
                }
                Some(a) if classify::FIELD_ACTIONS.contains(&a) => out.push("form"),
                _ => {}
            }
        }
        Some(k) => out.extend(match k {
            "/T" | "/CreationDate" if annot && !widget => Some("annot_authors"),
            "/M" if annot => Some("annot_authors"),
            "/Contents" if annot => Some("annot_contents"),
            "/Subj" | "/RC" if annot && !widget => Some("annot_contents"),
            "/Popup" if annot => Some("popups"),
            "/AcroForm" => Some("form"),
            "/SigFlags" => Some("signatures"),
            "/3DD" | "/3DA" | "/RichMediaContent" | "/RichMediaSettings" => Some("media"),
            _ => None,
        }),
    }
    out
}

/// `5 0 R` as a string value of the JSON.
fn reference(s: &str) -> Option<&str> {
    let t = s.strip_suffix(" R")?;
    let (num, gen) = t.split_once(' ')?;
    (num.bytes().all(|b| b.is_ascii_digit())
        && !num.is_empty()
        && gen.bytes().all(|b| b.is_ascii_digit())
        && !gen.is_empty())
    .then_some(t)
}

impl Walk<'_> {
    fn walk(&mut self, v: &Value, path: &str) {
        match v {
            Value::Object(m) => {
                let node = path
                    .strip_prefix("object ")
                    .and_then(|id| id.split(' ').next())
                    .and_then(|n| n.parse::<u32>().ok())
                    .is_some_and(|n| self.form_nodes.contains(&n));
                let is_field = node
                    || classify::is_field(&Json(m))
                    || m.contains_key("/FT")
                    || m.get("/Subtype").and_then(Value::as_str) == Some("u:/Widget")
                    || m.get("/Subtype").and_then(Value::as_str) == Some("/Widget")
                    || (m.contains_key("/T") && m.contains_key("/Parent"));
                for place in scrub_places(m, None) {
                    if self.ctx.spec.scrubbed_places.iter().any(|p| p == place) {
                        self.hits.push(Hit {
                            layer: Layer::Structure,
                            subject: Subject::Rule(format!(
                                "the scrubbed place {place} holds this dictionary"
                            )),
                            offset: None,
                            location: path.to_owned(),
                            form: None,
                        });
                    }
                }
                for (k, val) in m {
                    let here = format!("{path} {k}");
                    for place in scrub_places(m, Some(k.as_str())) {
                        if self.ctx.spec.scrubbed_places.iter().any(|p| p == place)
                            && !self.is_empty(val, 0)
                        {
                            self.hits.push(Hit {
                                layer: Layer::Structure,
                                subject: Subject::Rule(format!(
                                    "{k} of the scrubbed place {place} is present and not empty"
                                )),
                                offset: None,
                                location: here.clone(),
                                form: None,
                            });
                        }
                    }
                    if let Some(n) = k.strip_prefix("n:/") {
                        self.name_bytes(n, &format!("{here} (key)"));
                    } else {
                        let name = k.strip_prefix('/').unwrap_or(k);
                        self.text(name, &format!("{here} (key)"));
                    }
                    if RICH_KEYS.contains(&k.as_str()) {
                        self.rich_value(val, &here);
                    }
                    if k == "/Differences" {
                        self.differences(val, &here);
                    }
                    // `/V` and `/DV` mean something else outside the form fields (the version of
                    // the encryption dictionary, for one).
                    let field_only = k == "/V" || k == "/DV";
                    if self.ctx.spec.forbidden_keys.iter().any(|f| f == k)
                        && (is_field || !field_only)
                        && !self.is_empty(val, 0)
                    {
                        self.hits.push(Hit {
                            layer: Layer::Structure,
                            subject: Subject::Rule(format!("{k} is present and not empty")),
                            offset: None,
                            location: here.clone(),
                            form: None,
                        });
                    }
                    if k == "/Metadata" {
                        if let Some(r) = val.as_str().and_then(reference) {
                            self.metadata.insert(r.to_owned());
                        }
                    }
                    self.walk(val, &here);
                }
            }
            Value::Array(a) => {
                for (i, val) in a.iter().enumerate() {
                    self.walk(val, &format!("{path}[{i}]"));
                }
            }
            Value::String(s) => {
                if let Some(t) = s.strip_prefix("u:") {
                    self.text(t, path);
                } else if let Some(h) = s.strip_prefix("b:") {
                    self.binary(&unhex(h), path);
                } else if let Some(n) = s.strip_prefix("n:/") {
                    self.name_bytes(n, &format!("{path} (name)"));
                } else if let Some(n) = s.strip_prefix('/') {
                    self.text(n, &format!("{path} (name)"));
                }
            }
            _ => {}
        }
    }

    /// A name that is not UTF-8 (qpdf writes it as `n:/..`): `#xx` escapes are bytes. It is
    /// searched as bytes (Latin-1 and UTF-8 forms of the needle).
    fn name_bytes(&mut self, escaped: &str, location: &str) {
        let raw = escaped.as_bytes();
        let mut bytes = Vec::with_capacity(raw.len());
        let mut j = 0;
        while j < raw.len() {
            if raw[j] == b'#' && j + 2 < raw.len() {
                if let Some(v) = std::str::from_utf8(&raw[j + 1..j + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                {
                    bytes.push(v);
                    j += 3;
                    continue;
                }
            }
            bytes.push(raw[j]);
            j += 1;
        }
        self.binary(&bytes, location);
    }

    /// Rich text or XML: searched with the markup taken out and the entities decoded.
    fn markup(&mut self, value: &str, location: &str) {
        for h in self.ctx.set.search_markup(value) {
            self.hits.push(Hit {
                layer: Layer::Structure,
                subject: Subject::Needle(h.needle),
                offset: Some(h.offset),
                location: format!("{location} (markup taken out)"),
                form: Some(h.form),
            });
        }
    }

    /// The value of `/RC`, `/RV` or `/DS`: a string, or a stream that is shown later.
    fn rich_value(&mut self, val: &Value, here: &str) {
        match val {
            Value::String(s) => {
                if let Some(t) = s.strip_prefix("u:") {
                    self.markup(t, here);
                } else if let Some(h) = s.strip_prefix("b:") {
                    self.markup(&String::from_utf8_lossy(&unhex(h)), here);
                } else if let Some(r) = reference(s) {
                    self.rich.insert(r.to_owned());
                }
            }
            Value::Array(a) => a.iter().for_each(|x| self.rich_value(x, here)),
            _ => {}
        }
    }

    fn text(&mut self, value: &str, location: &str) {
        for h in self.ctx.set.search_value(value) {
            self.hits.push(Hit {
                layer: Layer::Structure,
                subject: Subject::Needle(h.needle),
                offset: Some(h.offset),
                location: location.to_owned(),
                form: Some(h.form),
            });
        }
    }

    /// A string or name that is not text to qpdf: searched as bytes, and as text in each encoding
    /// a reader may take it in (PDFDocEncoding or Latin-1, UTF-8, UTF-16), so that the
    /// normalisation of [`crate::search::key`] applies to it too.
    fn binary(&mut self, value: &[u8], location: &str) {
        for h in self.ctx.set.search_value_bytes(value) {
            self.hits.push(Hit {
                layer: Layer::Structure,
                subject: Subject::Needle(h.needle),
                offset: Some(h.offset),
                location: location.to_owned(),
                form: Some(h.form),
            });
        }
        for t in crate::search::text_forms(value) {
            self.text(&t, location);
        }
    }

    /// A `/Differences` array: the characters that its glyph names stand for, in order, are a
    /// text that a font could show (a font that nothing draws with still names them).
    fn differences(&mut self, val: &Value, here: &str) {
        let Value::Array(a) = val else { return };
        let text: String = a
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|s| s.strip_prefix('/').or_else(|| s.strip_prefix("n:/")))
            .filter_map(crate::fonts::glyph_chars)
            .flatten()
            .collect();
        if !text.is_empty() {
            self.text(&text, &format!("{here} (the glyph names, read as text)"));
        }
    }

    /// Whether a value holds nothing: null, an empty string, array or dictionary, or a
    /// reference to such a value. A stream is never empty.
    fn is_empty(&self, v: &Value, depth: usize) -> bool {
        if depth > 8 {
            return false;
        }
        match v {
            Value::Null => true,
            Value::String(s) => {
                if let Some(t) = s.strip_prefix("u:") {
                    t.is_empty()
                } else if let Some(h) = s.strip_prefix("b:") {
                    h.is_empty()
                } else if let Some(r) = reference(s) {
                    match self.objects.get(&format!("obj:{r} R")) {
                        Some(e) => match e.get("value") {
                            Some(inner) => self.is_empty(inner, depth + 1),
                            None => false,
                        },
                        None => true,
                    }
                } else {
                    false
                }
            }
            Value::Array(a) => a.iter().all(|x| self.is_empty(x, depth + 1)),
            Value::Object(m) => m.values().all(|x| self.is_empty(x, depth + 1)),
            Value::Bool(_) | Value::Number(_) => false,
        }
    }
}

fn unhex(s: &str) -> Vec<u8> {
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    s.as_bytes()
        .chunks(2)
        .filter_map(|p| Some(nibble(p[0])? << 4 | nibble(*p.get(1)?)?))
        .collect()
}

/// The text of an XML or rich text stream: UTF-8, or UTF-16 with a byte order mark.
fn decode_xml(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks(2)
            .map(|p| u16::from(p[0]) << 8 | u16::from(*p.get(1).unwrap_or(&0)))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .chunks(2)
            .map(|p| u16::from(*p.get(1).unwrap_or(&0)) << 8 | u16::from(p[0]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(b).into_owned()
}

/// A stream that is the value of `/RC`, `/RV` or `/DS`.
fn rich_stream(ctx: &Ctx, rep: &mut Report, id: &str) -> Result<()> {
    let number = id.split(' ').next().unwrap_or(id);
    let out = ctx.qpdf(&[
        OsStr::new(&format!("--show-object={number}")),
        OsStr::new("--filtered-stream-data"),
        ctx.path.as_os_str(),
    ])?;
    if out.status != 0 && out.status != 3 {
        rep.problems.push(format!(
            "structure: qpdf cannot show the rich text stream {id} (exit {})",
            out.status
        ));
        return Ok(());
    }
    for h in ctx.set.search_markup(&decode_xml(&out.stdout)) {
        push(
            rep,
            Layer::Structure,
            &h,
            format!("rich text stream, object {id} (markup taken out)"),
        );
    }
    Ok(())
}

/// The XMP packet that `/Metadata` points to, with its filters undone by qpdf.
fn xmp(ctx: &Ctx, rep: &mut Report, id: &str) -> Result<()> {
    let number = id.split(' ').next().unwrap_or(id);
    let out = ctx.qpdf(&[
        OsStr::new(&format!("--show-object={number}")),
        OsStr::new("--filtered-stream-data"),
        ctx.path.as_os_str(),
    ])?;
    if out.status != 0 && out.status != 3 {
        rep.problems.push(format!(
            "structure: qpdf cannot show the metadata stream {id} (exit {})",
            out.status
        ));
        return Ok(());
    }
    for h in ctx.set.search(&out.stdout, &[]) {
        push(
            rep,
            Layer::Structure,
            &h,
            format!("XMP metadata, object {id}"),
        );
    }
    for h in ctx.set.search_markup(&decode_xml(&out.stdout)) {
        push(
            rep,
            Layer::Structure,
            &h,
            format!("XMP metadata, object {id} (markup taken out)"),
        );
    }
    Ok(())
}

/// `qpdf --check`: the file must be one that other readers accept.
fn check(ctx: &Ctx, rep: &mut Report) -> Result<()> {
    let out = ctx.qpdf(&[OsStr::new("--check"), ctx.path.as_os_str()])?;
    if out.status == 0 {
        return Ok(());
    }
    let text = format!("{}\n{}", out.stderr, String::from_utf8_lossy(&out.stdout));
    let line = text
        .lines()
        .find(|l| l.contains("WARNING") || l.contains("ERROR") || l.contains("error"))
        .or_else(|| text.lines().find(|l| !l.trim().is_empty()))
        .unwrap_or("");
    rep.problems.push(format!(
        "structure: qpdf --check exit {}: {}",
        out.status,
        line.trim()
    ));
    Ok(())
}

/// One `%%EOF` and one `startxref`: no old revision hides behind the last one.
fn revisions(ctx: &Ctx, rep: &mut Report) {
    for marker in ["%%EOF", "startxref"] {
        let at = find_all(ctx.data, marker.as_bytes());
        if at.len() > 1 {
            rep.hits.push(Hit {
                layer: Layer::Structure,
                subject: Subject::Rule(format!(
                    "{} {marker} markers: the file has more than one revision",
                    at.len()
                )),
                offset: Some(at[1]),
                location: "file bytes".into(),
                form: None,
            });
        }
    }
}
