//! The layers that read bytes and tool output: raw, qdf, carve, decode, text, images and fonts.
//! The structure layer has its own file.

use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use tempfile::NamedTempFile;

use crate::carve::{self, Carved, Visitor};
use crate::pdfobj::{Doc, Entry, Obj};
use crate::roles::{self, Kind};
use crate::search::{find_all, BufHit, NeedleSet};
use crate::textdec::{self, Resolver};
use crate::tools;
use crate::{Hit, Layer, NeedleKind, Options, Report, Result, Spec, Subject};

pub struct Ctx<'a> {
    pub path: &'a Path,
    pub data: &'a [u8],
    pub spec: &'a Spec,
    pub opts: &'a Options,
    pub set: &'a NeedleSet,
    /// The user password, in a file that qpdf reads.
    pub password: Option<NamedTempFile>,
    /// The copy of the file that qpdf normalised, or why there is none.
    pub qdf: OnceCell<std::result::Result<Vec<u8>, String>>,
    /// The same with the content streams left as they were written, and the first warning of qpdf
    /// when it had to repair something to write it (exit status 3).
    pub plain: OnceCell<std::result::Result<PlainCopy, String>>,
    /// The revisions of an encrypted file, decrypted.
    pub revisions: OnceCell<Revisions>,
}

/// The copy that qpdf normalised with the content left as it was written, and the first warning
/// of qpdf when it had to repair the file to write it (exit status 3).
pub type PlainCopy = (Vec<u8>, Option<String>);

/// The revisions of an encrypted file, each decrypted by qpdf as a whole (strings outside streams
/// too). `copies` is `None` for a file that is not encrypted: the byte layers read it as it is.
pub struct Revisions {
    pub copies: Option<Vec<(String, Vec<u8>)>>,
    /// What stopped some revision from being read.
    pub problems: Vec<String>,
}

impl Ctx<'_> {
    pub fn on(&self, layer: Layer) -> bool {
        self.opts.layers.contains(&layer)
    }

    /// Runs qpdf with the password of the file, if there is one.
    pub fn qpdf(&self, args: &[&OsStr]) -> Result<tools::Output> {
        let mut all: Vec<OsString> = Vec::new();
        if let Some(f) = &self.password {
            let mut a = OsString::from("--password-file=");
            a.push(f.path());
            all.push(a);
        }
        all.extend(args.iter().map(|a| (*a).to_owned()));
        let refs: Vec<&OsStr> = all.iter().map(OsString::as_os_str).collect();
        tools::qpdf(&refs)
    }

    /// The arguments that give a Poppler tool the password.
    pub fn poppler_password(&self) -> Vec<OsString> {
        match &self.opts.password {
            Some(p) => vec![OsString::from("-upw"), OsString::from(p)],
            None => Vec::new(),
        }
    }

    /// The same copy with the content streams as the producer wrote them (`--normalize-content=n`).
    /// qpdf reads an inline image in its own way when it normalises content, and where it thinks
    /// the data ends can differ from where a viewer finds the end; the region check reads the
    /// content as it was written.
    pub fn plain_copy(&self) -> &std::result::Result<PlainCopy, String> {
        self.plain.get_or_init(|| {
            let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
            let out = dir.path().join("plain.pdf");
            let r = self
                .qpdf(&[
                    OsStr::new("--qdf"),
                    OsStr::new("--normalize-content=n"),
                    OsStr::new("--object-streams=disable"),
                    OsStr::new("--stream-data=uncompress"),
                    self.path.as_os_str(),
                    out.as_os_str(),
                ])
                .map_err(|e| e.0)?;
            match std::fs::read(&out) {
                Ok(b) if r.status == 0 => Ok((b, None)),
                Ok(b) if r.status == 3 => Ok((b, Some(first_line(&r.stderr).trim().to_owned()))),
                _ => Err(format!(
                    "qpdf could not normalise the file (exit {}): {}",
                    r.status,
                    first_line(&r.stderr)
                )),
            }
        })
    }

    /// `qpdf --qdf` of the file: object streams opened, streams uncompressed, encryption removed.
    pub fn qdf_copy(&self) -> &std::result::Result<Vec<u8>, String> {
        self.qdf.get_or_init(|| {
            let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
            let out = dir.path().join("normalised.pdf");
            let r = self
                .qpdf(&[
                    OsStr::new("--qdf"),
                    OsStr::new("--object-streams=disable"),
                    OsStr::new("--stream-data=uncompress"),
                    self.path.as_os_str(),
                    out.as_os_str(),
                ])
                .map_err(|e| e.0)?;
            // 0 is success and 3 is success with warnings.
            match std::fs::read(&out) {
                Ok(b) if r.status == 0 || r.status == 3 => Ok(b),
                _ => Err(format!(
                    "qpdf could not normalise the file (exit {}): {}",
                    r.status,
                    first_line(&r.stderr)
                )),
            }
        })
    }
}

pub fn push(rep: &mut Report, layer: Layer, h: &BufHit, location: String) {
    rep.hits.push(Hit {
        layer,
        subject: Subject::Needle(h.needle),
        offset: Some(h.offset),
        location,
        form: Some(h.form),
    });
}

pub fn run(ctx: &Ctx, rep: &mut Report) -> Result<()> {
    let has_text = !ctx.set.is_empty();
    let has_images = ctx
        .spec
        .needles
        .iter()
        .any(|n| n.kind == NeedleKind::ImageSha256)
        || !ctx.spec.regions.is_empty();
    let has_rules = !ctx.spec.forbidden_keys.is_empty()
        || ctx.spec.single_revision
        || !ctx.spec.scrubbed_places.is_empty();
    // A layer that has nothing to look for did not run, and is not named as run.
    let applies = |l: Layer| match l {
        Layer::Raw | Layer::Qdf | Layer::Carve | Layer::Decode | Layer::Text | Layer::Fonts => {
            has_text
        }
        Layer::Structure => has_text || has_rules,
        Layer::Images => has_images,
    };
    rep.layers_run = Layer::ALL
        .into_iter()
        .filter(|l| ctx.on(*l) && applies(*l))
        .collect();
    if rep.layers_run.is_empty() {
        rep.problems.push(
            "nothing was checked: none of the selected layers has anything to look for in this spec"
                .into(),
        );
        return Ok(());
    }
    // A region is judged by the images layer (the samples of the images and the x-ray render). A
    // run without that layer has not checked the regions of the spec.
    if !ctx.spec.regions.is_empty() && !ctx.on(Layer::Images) {
        rep.problems.push(
            "the spec names redaction regions and the images layer was not selected, so the regions were not checked"
                .into(),
        );
    }
    let ran = |l: Layer| rep.layers_run.contains(&l);
    let (do_raw, do_qdf, do_text, do_structure, do_images) = (
        ran(Layer::Raw),
        ran(Layer::Qdf),
        ran(Layer::Text),
        ran(Layer::Structure),
        ran(Layer::Images),
    );
    let do_pass =
        ran(Layer::Carve) || ran(Layer::Decode) || ran(Layer::Images) || ran(Layer::Fonts);
    // Where a stream ends is the first thing that every reading of the file depends on. A stream
    // whose /Length does not end at `endstream` is read by each reader in its own way.
    let doubts: Vec<(usize, String)> = carve::find_streams(ctx.data)
        .into_iter()
        .filter_map(|s| s.doubt.map(|d| (s.body.start, d)))
        .collect();
    if let Some((at, why)) = doubts.first() {
        rep.problem(format!(
            "{} stream(s) of the file do not end where their /Length says (the first, at byte {at}: {why}), and readers search for the end in their own ways, so what the check read may not be what a reader reads",
            doubts.len()
        ));
    }
    // Exit status 0 is only for a file in the shape that the redaction engine writes: what the
    // check does not understand in full is "could not check" (see `canon`).
    crate::canon::check(ctx.data, rep);
    if do_raw {
        raw(ctx, rep);
    }
    if do_qdf {
        qdf(ctx, rep);
    }
    if do_pass {
        carve_pass(ctx, rep);
    }
    if do_text {
        text(ctx, rep)?;
    }
    if do_images {
        pdfimages(ctx, rep)?;
        if !ctx.spec.regions.is_empty() {
            match ctx.plain_copy() {
                Ok((bytes, warning)) => {
                    // qpdf repaired the file to read it: the pages, objects and streams it gives
                    // are its repair, and a viewer may repair it in another way (a page tree
                    // that Poppler reads otherwise, say).
                    if let Some(w) = warning {
                        rep.problem(format!(
                            "images: qpdf had to repair the file to read it ({w}), and a viewer may read it in another way, so the pages that the regions were checked on may not be the pages that a viewer shows"
                        ));
                    }
                    crate::regions::check(ctx, bytes, rep)?;
                }
                Err(why) => rep.problems.push(format!(
                    "images: the regions were not checked, because {why}"
                )),
            }
        }
    }
    if do_structure {
        crate::structure::run(ctx, rep)?;
    }
    rep.hits
        .sort_by_key(|h| (h.layer, h.subject_key(), h.offset));
    Ok(())
}

impl Hit {
    fn subject_key(&self) -> String {
        match &self.subject {
            Subject::Needle(i) => format!("n{i:06}"),
            Subject::Rule(r) => format!("r{r}"),
        }
    }
}

/// The file as written. Streams that have a filter are left to the carve layer: they are
/// compressed, and a scan for strings in them would only find noise.
fn raw(ctx: &Ctx, rep: &mut Report) {
    let masks: Vec<(usize, usize)> = carve::find_streams(ctx.data)
        .iter()
        .filter(|s| s.has_filter())
        .map(|s| (s.body.start, s.body.end))
        .collect();
    for h in ctx.set.search(ctx.data, &masks) {
        push(rep, Layer::Raw, &h, "file bytes".into());
    }
    for h in ctx.set.search_split(ctx.data) {
        push(rep, Layer::Raw, &h, "file bytes, text object".into());
    }
}

/// A copy normalised by qpdf: no object streams, every stream decompressed. qpdf also decrypts
/// a file whose user password is empty (or given), which the other byte layers cannot.
fn qdf(ctx: &Ctx, rep: &mut Report) {
    let bytes = match ctx.qdf_copy() {
        Ok(b) => b,
        Err(why) => {
            rep.problems.push(format!("qdf: {why}"));
            return;
        }
    };
    let bytes = &without_qdf_comments(bytes);
    for h in ctx.set.search(bytes, &[]) {
        push(rep, Layer::Qdf, &h, "qpdf-normalised copy".into());
    }
    for h in ctx.set.search_split(bytes) {
        push(
            rep,
            Layer::Qdf,
            &h,
            "qpdf-normalised copy, text object".into(),
        );
    }
    // An encrypted file keeps its old revisions encrypted, and the copy above is the last one.
    // Each revision is decrypted as a whole, so the strings outside streams (an old /Info, an old
    // annotation text, a field value) are searched too.
    if let Some(copies) = &revisions(ctx, rep).copies {
        for (label, bytes) in copies {
            let bytes = &without_qdf_comments(bytes);
            for h in ctx.set.search(bytes, &[]) {
                push(rep, Layer::Qdf, &h, format!("{label}qpdf-normalised"));
            }
            for h in ctx.set.search_split(bytes) {
                push(
                    rep,
                    Layer::Qdf,
                    &h,
                    format!("{label}qpdf-normalised, text object"),
                );
            }
        }
    }
}

/// A QDF copy with the comment lines qpdf writes itself between objects blanked out (made spaces,
/// so that offsets stay): `%% Original object ID: n g`, `%% Page n` and `%% Contents for page n`,
/// each on a line of its own right before the line `n g obj` of an object (other such comments
/// between them). Their words are qpdf's, not the file's. Nothing inside the data of a stream is
/// blanked, whatever it looks like: a stream runs from its `stream` line for the `/Length` its
/// dictionary gives (when it is a number), else to the next `endstream` line.
pub(crate) fn without_qdf_comments(b: &[u8]) -> Vec<u8> {
    let mut out = b.to_vec();
    let lines = line_spans(b);
    let mut candidates: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    // The text of the object being read, for its `/Length`.
    let mut object_start: Option<usize> = None;
    while i < lines.len() {
        let (s, e) = lines[i];
        let line = &b[s..e];
        if line == b"stream" {
            candidates.clear();
            let data = if e < b.len() { e + 1 } else { e };
            let length = object_start.and_then(|o| direct_length(&b[o..s]));
            // Skip the lines of the data.
            let end = match length {
                Some(n) if data + n <= b.len() => data + n,
                _ => {
                    let mut k = i + 1;
                    while k < lines.len() && &b[lines[k].0..lines[k].1] != b"endstream" {
                        k += 1;
                    }
                    lines.get(k).map_or(b.len(), |l| l.0)
                }
            };
            i += 1;
            while i < lines.len() && lines[i].0 < end {
                i += 1;
            }
            continue;
        }
        if is_object_line(line) {
            for (cs, ce) in candidates.drain(..) {
                out[cs..ce].fill(b' ');
            }
            object_start = Some(s);
        } else if is_qdf_comment(line) {
            candidates.push((s, e));
        } else if !line.iter().all(u8::is_ascii_whitespace) {
            candidates.clear();
        }
        i += 1;
    }
    out
}

/// The `[start, end)` of every line of `b` (without its end of line; `\r\n`, `\n` or `\r`).
fn line_spans(b: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut s = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\n' || b[i] == b'\r' {
            out.push((s, i));
            if b[i] == b'\r' && b.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
            s = i + 1;
        }
        i += 1;
    }
    if s < b.len() {
        out.push((s, b.len()));
    }
    out
}

/// `n g obj`.
fn is_object_line(line: &[u8]) -> bool {
    let parts: Vec<&[u8]> = line.split(|c| *c == b' ').collect();
    parts.len() == 3
        && parts[2] == b"obj"
        && parts[..2]
            .iter()
            .all(|p| !p.is_empty() && p.iter().all(u8::is_ascii_digit))
}

/// One of the comments qpdf writes before an object of a QDF file.
fn is_qdf_comment(line: &[u8]) -> bool {
    let number = |p: &[u8]| !p.is_empty() && p.iter().all(u8::is_ascii_digit);
    if let Some(rest) = line.strip_prefix(b"%% Original object ID: ") {
        let parts: Vec<&[u8]> = rest.split(|c| *c == b' ').collect();
        return parts.len() == 2 && parts.iter().all(|p| number(p));
    }
    if let Some(rest) = line.strip_prefix(b"%% Page ") {
        return number(rest);
    }
    if let Some(rest) = line.strip_prefix(b"%% Contents for page ") {
        return number(rest);
    }
    false
}

/// The `/Length` of a stream dictionary when it is a number (not a reference).
fn direct_length(dict: &[u8]) -> Option<usize> {
    let at = (0..dict.len().saturating_sub(7)).rev().find(|&i| {
        &dict[i..i + 7] == b"/Length" && dict.get(i + 7).is_some_and(u8::is_ascii_whitespace)
    })?;
    let rest = &dict[at + 7..];
    let rest = &rest[rest.iter().position(|c| !c.is_ascii_whitespace())?..];
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let after = &rest[digits..];
    let after = after
        .iter()
        .position(|c| !c.is_ascii_whitespace())
        .map(|k| &after[k..])
        .unwrap_or(&[]);
    // `n 0 R` is a reference.
    if after.first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()
}

fn first_line(s: &str) -> &str {
    s.lines().find(|l| !l.trim().is_empty()).unwrap_or("")
}

// ---------------------------------------------------------------------------------------------
// Encrypted files. The bytes of an encrypted stream are noise, so the carve and decode layers read
// copies that qpdf decrypts: one for the file, and one for each earlier revision (the file cut
// after each `%%EOF`). Objects that nothing refers to stay in the copies.

/// The decrypted copies, made once. `copies` is `None` when the file is not encrypted.
fn revisions<'c>(ctx: &'c Ctx, rep: &mut Report) -> &'c Revisions {
    let r = ctx.revisions.get_or_init(|| {
        let mut r = Report::default();
        let copies = decrypted_copies(ctx, &mut r);
        Revisions {
            copies,
            problems: r.problems,
        }
    });
    for p in &r.problems {
        rep.problem(p.clone());
    }
    r
}

/// `None` when the file is not encrypted (it is carved as it is), else the decrypted copies.
fn decrypted_copies(ctx: &Ctx, rep: &mut Report) -> Option<Vec<(String, Vec<u8>)>> {
    let enc = match ctx.qpdf(&[OsStr::new("--show-encryption"), ctx.path.as_os_str()]) {
        Ok(o) => o,
        Err(e) => {
            rep.problems.push(format!("revisions: {e}"));
            return Some(Vec::new());
        }
    };
    let out = String::from_utf8_lossy(&enc.stdout).into_owned();
    if enc.status != 0 && enc.status != 3 {
        rep.problems.push(format!(
            "revisions: qpdf could not open the file to see whether it is encrypted (exit {}): {}",
            enc.status,
            first_line(&enc.stderr)
        ));
        return Some(Vec::new());
    }
    if out.contains("File is not encrypted") {
        return None;
    }
    let dir = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => {
            rep.problems.push(format!("revisions: {e}"));
            return Some(Vec::new());
        }
    };
    let mut ends: Vec<usize> = find_all(ctx.data, b"%%EOF")
        .into_iter()
        .map(|p| p + 5)
        .collect();
    match ends.last_mut() {
        // Only white space after the last %%EOF: the file is that revision.
        Some(last)
            if ctx.data[*last..]
                .iter()
                .all(|b| crate::strings::is_space(*b)) =>
        {
            *last = ctx.data.len();
        }
        _ => ends.push(ctx.data.len()),
    }
    ends.dedup();
    let mut copies = Vec::new();
    let total = ends.len();
    for (i, end) in ends.iter().enumerate() {
        let (label, what) = if i + 1 == total {
            ("decrypted copy: ".to_owned(), "last revision".to_owned())
        } else {
            (
                format!("decrypted copy of revision {}: ", i + 1),
                format!("revision {}", i + 1),
            )
        };
        let input = dir.path().join(format!("rev{i}.pdf"));
        let output = dir.path().join(format!("rev{i}-out.pdf"));
        if std::fs::write(&input, &ctx.data[..*end]).is_err() {
            rep.problems
                .push("revisions: cannot write a temporary file".into());
            continue;
        }
        let r = ctx.qpdf(&[
            OsStr::new("--qdf"),
            OsStr::new("--object-streams=disable"),
            OsStr::new("--preserve-unreferenced"),
            input.as_os_str(),
            output.as_os_str(),
        ]);
        match r {
            Ok(r) if (r.status == 0 || r.status == 3) && output.exists() => {
                if let Ok(b) = std::fs::read(&output) {
                    copies.push((label, b));
                }
            }
            Ok(r) => rep.problems.push(format!(
                "revisions: qpdf could not decrypt the file for the {} (exit {}): {}. It was not checked.",
                what,
                r.status,
                first_line(&r.stderr)
            )),
            Err(e) => rep.problems.push(format!("revisions: {e}")),
        }
    }
    // A stream that qpdf does not reach cannot be decrypted without its object number. An object
    // stream is reached when some object of the cross-reference table is stored in it.
    let mut reached: BTreeSet<u32> = BTreeSet::new();
    for (_, b) in &copies {
        for p in find_all(b, b"%% Original object ID: ") {
            let rest = &b[p + 23..];
            let end = rest
                .iter()
                .position(|c| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            if let Some(n) = std::str::from_utf8(&rest[..end])
                .ok()
                .and_then(|s| s.parse().ok())
            {
                reached.insert(n);
            }
        }
    }
    let streams = carve::find_streams(ctx.data);
    let is_objstm =
        |s: &carve::Stream| carve::name_value(&s.dict, "/Type").is_some_and(|t| t == "ObjStm");
    let mut objstm_reached: BTreeSet<u32> = BTreeSet::new();
    let mut xref_listed = true;
    if streams.iter().any(is_objstm) {
        for i in 0..ends.len() {
            let input = dir.path().join(format!("rev{i}.pdf"));
            match ctx.qpdf(&[OsStr::new("--show-xref"), input.as_os_str()]) {
                Ok(r) if r.status == 0 || r.status == 3 => {
                    for line in String::from_utf8_lossy(&r.stdout).lines() {
                        if let Some((_, rest)) = line.split_once("; stream = ") {
                            let digits: String =
                                rest.chars().take_while(char::is_ascii_digit).collect();
                            if let Ok(n) = digits.parse() {
                                objstm_reached.insert(n);
                            }
                        }
                    }
                }
                _ => xref_listed = false,
            }
        }
        if !xref_listed {
            rep.problems.push(
                "revisions: qpdf could not list which object streams the cross-reference tables use, so the object streams of this encrypted file were not checked"
                    .into(),
            );
        }
    }
    let lost: Vec<u32> = streams
        .iter()
        .filter(|s| {
            let ty = carve::name_value(&s.dict, "/Type");
            ty.as_deref() != Some("XRef")
        })
        .filter_map(|s| {
            let n = s.obj?.0;
            let gone = if is_objstm(s) {
                xref_listed && !objstm_reached.contains(&n)
            } else {
                !reached.contains(&n)
            };
            gone.then_some(n)
        })
        .collect();
    if !lost.is_empty() && !copies.is_empty() {
        rep.problems.push(format!(
            "revisions: the file is encrypted and {} stream object(s) (such as {}) are not reached through any cross-reference table, so they cannot be decrypted and were not checked",
            lost.len(),
            lost[0]
        ));
    }
    Some(copies)
}

// ---------------------------------------------------------------------------------------------
// The pass over the streams: carve, decode, images (hashes) and fonts.

fn carve_pass(ctx: &Ctx, rep: &mut Report) {
    let revs = revisions(ctx, rep);
    let image_needles: Vec<(usize, &str)> = ctx
        .spec
        .needles
        .iter()
        .enumerate()
        .filter(|(_, n)| n.kind == NeedleKind::ImageSha256)
        .map(|(i, n)| (i, n.value.as_str()))
        .collect();
    let mut pass = Pass {
        ctx,
        rep,
        image_needles,
        prefix: String::new(),
        resolvers: Vec::new(),
        drawn: Vec::new(),
        roles: Vec::new(),
    };
    match &revs.copies {
        None => carve::carve(ctx.data, &mut pass),
        Some(copies) => {
            for (label, bytes) in copies {
                pass.prefix.clone_from(label);
                carve::carve(bytes, &mut pass);
            }
        }
    }
}

struct Pass<'c, 'r> {
    ctx: &'c Ctx<'c>,
    rep: &'r mut Report,
    image_needles: Vec<(usize, &'c str)>,
    /// Said first in the place of a hit: which copy of the file the stream is in.
    prefix: String,
    resolvers: Vec<Resolver>,
    /// The characters that the streams of the current buffer draw.
    drawn: Vec<BTreeSet<char>>,
    /// What the structure of the current buffer says its streams are.
    roles: Vec<roles::Roles>,
}

impl Pass<'_, '_> {
    fn place(&self, c: &Carved) -> String {
        format!("{}stream {}", self.prefix, c.describe())
    }

    /// The inline images of a stream (`BI` ... `ID` data `EI`): their data as stored and with
    /// their filters undone are compared with the image needles like the data of an image stream.
    /// `pdfimages`, the other way an image is hashed, writes a gray inline image as RGB (and has
    /// been seen one sample off), so without this an image needle would miss an inline image.
    fn inline_images(&mut self, doc: &Doc, data: &[u8], place: &str, offset: usize) {
        let mut images: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        crate::content::for_each_op(data, &mut |op| {
            if let Some((dict, image)) = op.inline {
                images.push((dict.to_vec(), image.to_vec()));
            }
        });
        for (n, (dict, image)) in images.iter().enumerate() {
            let text = [b"<< ".as_slice(), dict, b" >>"].concat();
            // The filters and their parameters (`/F`, `/DP` and the long names), as for a stream.
            let spec = match crate::pdfobj::parse(&text, 0) {
                Some((d @ Obj::Dict(_), _)) => carve::FilterSpec::from_obj(&d, doc),
                _ => carve::FilterSpec {
                    unreadable: true,
                    ..carve::FilterSpec::default()
                },
            };
            let decoded = carve::decode_spec(image, &spec);
            let stored = crate::sha256_hex(image);
            let undone = (decoded.problem.is_none() && decoded.stopped_at.is_none())
                .then(|| crate::sha256_hex(&decoded.data));
            if undone.is_none() && !self.image_needles.is_empty() {
                self.rep.problem(format!(
                    "images: inline image {} of {place} could not be decoded, so its samples were not compared with the image hashes",
                    n + 1
                ));
            }
            for (i, want) in &self.image_needles {
                let how = if *want == stored {
                    "as stored"
                } else if undone.as_deref() == Some(*want) {
                    "with filters undone"
                } else {
                    continue;
                };
                self.rep.hits.push(Hit {
                    layer: Layer::Images,
                    subject: Subject::Needle(*i),
                    offset: Some(offset),
                    location: format!("inline image {} of {place} {how}", n + 1),
                    form: None,
                });
            }
        }
    }

    fn decode_data(&mut self, doc: &Doc, entry: Option<&Entry>, data: &[u8], place: &str) {
        if self.ctx.on(Layer::Decode) && crate::content::has_unsure_inline_image(data) {
            self.rep.problem(format!(
                "decode: {place} has an inline image whose end is not certain (no length that fits, and no EI that the content after it confirms), so the text after it may not have been read"
            ));
        }
        if self.ctx.on(Layer::Decode) && crate::content::has_bad_operand(data) {
            self.rep.problem(format!(
                "decode: {place} has an operand that is not a clean PDF token (a number with a stray sign or letter, a name with a bad escape, a string that does not end), or an operator with other operands than the specification gives it (readers differ on those), and a viewer may read it differently, so the text may not have been read as it is drawn"
            ));
        }
        if self.ctx.on(Layer::Decode) {
            // The names of the content (marked-content tags and property names, resource names,
            // `#xx` escapes undone) and the names, keys and strings of its dictionaries (the
            // properties of marked content, such as /ActualText and /Alt), compared as text.
            let mut found: BTreeSet<usize> = BTreeSet::new();
            let mut values: std::collections::BTreeMap<Vec<u8>, &str> =
                std::collections::BTreeMap::new();
            for (what, value) in content_values(data) {
                values.entry(value).or_insert(what);
            }
            for (value, what) in values {
                for t in crate::search::text_forms(&value) {
                    for h in self.ctx.set.search_value(&t) {
                        if found.insert(h.needle) {
                            push(
                                self.rep,
                                Layer::Decode,
                                &h,
                                format!("{place}, {what} in its content"),
                            );
                        }
                    }
                }
            }
        }
        let Some(res) = self.resolvers.last() else {
            return;
        };
        let pieces = textdec::pieces_in(doc, res, entry, data);
        if !pieces
            .iter()
            .any(|p| matches!(p, textdec::Piece::Show { .. }))
        {
            return;
        }
        let dec = textdec::decode(doc, res, entry, &pieces);
        let on = self.ctx.on(Layer::Decode);
        if on {
            for p in &dec.problems {
                self.rep.problem(format!(
                    "decode: text in {place} was not checked, because of its font: {p}"
                ));
            }
        }
        let mut found: BTreeSet<usize> = BTreeSet::new();
        let mut maybe: BTreeSet<usize> = BTreeSet::new();
        for variant in &dec.variants {
            if let Some(d) = self.drawn.last_mut() {
                d.extend(textdec::chars_of(&variant.text));
            }
            if !on {
                continue;
            }
            // The text in the order of the stream, and in the order of the page: a run that was
            // drawn first can be read last.
            let mut texts: Vec<(&[char], &str)> = vec![(&variant.text, "")];
            if let Some(o) = &variant.ordered {
                texts.push((o, " (in the order of the page)"));
            }
            for (text, how) in texts {
                let r = self.ctx.set.search_decoded_wild(text);
                for h in r.hits {
                    found.insert(h.needle);
                    push(
                        self.rep,
                        Layer::Decode,
                        &h,
                        format!("{place}, read through its fonts{how}"),
                    );
                }
                // A code that a font cannot map may hide a phrase. That is "could not check",
                // unless another reading of the same font dictionaries leaves no code unmapped.
                if !variant.cleared {
                    maybe.extend(r.possible);
                }
            }
            // A phrase that runs from the end of one run or line to the start of another (a line
            // or a column break, a word broken with a hyphen): a reader that joins the lines
            // reads it.
            let r = self.ctx.set.search_across_breaks(&variant.segments);
            for h in r.hits {
                found.insert(h.needle);
                push(
                    self.rep,
                    Layer::Decode,
                    &h,
                    format!("{place}, read through its fonts (over a line or a column break)"),
                );
            }
            if !variant.cleared {
                maybe.extend(r.possible);
            }
        }
        if on {
            for i in maybe.difference(&found) {
                self.rep.problem(format!(
                    "decode: text in {place} may hold {} behind codes that its fonts cannot map, so it was not checked for it",
                    self.ctx.spec.label(*i)
                ));
            }
        }
    }
}

impl Visitor for Pass<'_, '_> {
    fn begin(&mut self, doc: &Doc, _within: &str) {
        self.resolvers.push(Resolver::new(doc));
        self.drawn.push(BTreeSet::new());
        self.roles.push(roles::of(doc));
    }

    fn stream(&mut self, c: &Carved) {
        let ctx = self.ctx;
        let place = self.place(c);
        if (ctx.on(Layer::Carve) || ctx.on(Layer::Decode)) && !c.is_image {
            if let Some(p) = &c.decoded.problem {
                self.rep
                    .problem(format!("carve: {place} was not fully decoded: {p}"));
            }
        }
        if ctx.on(Layer::Carve) {
            if c.too_deep {
                self.rep.problem(format!(
                    "carve: {place} holds streams of its own and is nested {} files deep, and the check looks no deeper, so they were not searched",
                    carve::MAX_DEPTH
                ));
            }
            if c.embedded && c.decoded.problem.is_none() && c.decoded.stopped_at.is_none() {
                if let Some(why) = unsearched_attachment(&c.decoded.data) {
                    // A spec that forbids attachments reports this one in the structure layer.
                    if !ctx
                        .spec
                        .forbidden_keys
                        .iter()
                        .any(|k| k.trim_start_matches('/') == "EmbeddedFiles")
                    {
                        self.rep
                            .problem(format!("carve: {place} is an attached file that {why}"));
                    }
                }
            }
            for h in ctx.set.search(&c.decoded.data, &[]) {
                push(self.rep, Layer::Carve, &h, place.clone());
            }
            for h in ctx.set.search_split(&c.decoded.data) {
                push(self.rep, Layer::Carve, &h, format!("{place}, text object"));
            }
        }
        if ctx.on(Layer::Images) && c.is_image && !self.image_needles.is_empty() {
            let stored = crate::sha256_hex(c.raw);
            let decoded = crate::sha256_hex(&c.decoded.data);
            for (i, want) in &self.image_needles {
                let how = if *want == stored {
                    "as stored"
                } else if *want == decoded {
                    "with filters undone"
                } else {
                    continue;
                };
                self.rep.hits.push(Hit {
                    layer: Layer::Images,
                    subject: Subject::Needle(*i),
                    offset: Some(c.body_offset),
                    location: format!("image {}{} {how}", self.prefix, c.describe()),
                    form: None,
                });
            }
        }
        if ctx.on(Layer::Images)
            && !c.is_image
            && !self.image_needles.is_empty()
            && c.decoded.stopped_at.is_none()
        {
            self.inline_images(c.doc, &c.decoded.data, &place, c.body_offset);
        }
        if (ctx.on(Layer::Decode) || ctx.on(Layer::Fonts))
            && !c.is_image
            && c.decoded.stopped_at.is_none()
        {
            let no_roles = roles::Roles::default();
            match roles::classify(c, self.roles.last().unwrap_or(&no_roles)) {
                Kind::Content => self.decode_data(c.doc, c.entry, &c.decoded.data, &place),
                Kind::Other => self.rep.note(format!(
                    "{place} is neither an image, a font nor a content stream: only the byte layers checked it"
                )),
                Kind::Unsure(why) => {
                    if ctx.on(Layer::Decode) {
                        self.rep.problem(format!(
                            "decode: {place} may be a content stream, but {why}, so its text was not checked"
                        ));
                    }
                }
                Kind::Image | Kind::Data => {}
            }
        }
    }

    fn end(&mut self, doc: &Doc, within: &str) {
        let ctx = self.ctx;
        if ctx.on(Layer::Decode) || ctx.on(Layer::Fonts) {
            // A page whose contents are several streams: a text object may run over them.
            let pages: Vec<(u32, Vec<u32>)> = doc
                .entries()
                .filter(|e| e.value.get("Type").and_then(Obj::name) == Some("Page"))
                .filter_map(|e| match doc.dget(&e.value, "Contents") {
                    Obj::Array(a) if a.len() > 1 => Some((
                        e.num,
                        a.iter()
                            .filter_map(|x| match x {
                                Obj::Ref(n) => Some(*n),
                                _ => None,
                            })
                            .collect(),
                    )),
                    _ => None,
                })
                .collect();
            for (num, parts) in pages {
                let mut data = Vec::new();
                for n in parts {
                    if let Some(d) = doc.latest(n).and_then(|e| doc.stream_data(e)) {
                        data.extend_from_slice(&d.data);
                        data.push(b'\n');
                    }
                }
                let entry = doc.latest(num);
                let place = format!(
                    "{}{}the content streams of page object {num}, joined",
                    self.prefix, within
                );
                self.decode_data(doc, entry, &data, &place);
            }
        }
        if ctx.on(Layer::Fonts) {
            self.fonts(doc, within);
        }
        self.resolvers.pop();
        self.drawn.pop();
        self.roles.pop();
    }
}

impl Pass<'_, '_> {
    /// Subset fonts that still map characters of the removed texts, when no remaining content
    /// draws those characters.
    fn fonts(&mut self, doc: &Doc, within: &str) {
        let drawn = self.drawn.last().cloned().unwrap_or_default();
        let texts: Vec<(usize, BTreeSet<char>)> = self
            .ctx
            .spec
            .needles
            .iter()
            .enumerate()
            .filter(|(_, n)| n.kind != NeedleKind::ImageSha256)
            .map(|(i, n)| (i, crate::fonts::char_set(&crate::search::norm(&n.value))))
            .collect();
        for e in doc.entries() {
            let sub = e.value.get("Subtype").and_then(Obj::name);
            if !matches!(sub, Some("Type0" | "Type1" | "TrueType" | "MMType1")) {
                continue;
            }
            if e.value.get("BaseFont").is_none() {
                continue;
            }
            let tr = crate::fonts::traces(doc, &e.value);
            if !tr.subset {
                continue;
            }
            for (i, chars) in &texts {
                let kept: Vec<char> = chars
                    .iter()
                    .copied()
                    .filter(|c| !drawn.contains(c) && tr.chars.contains_key(c))
                    .collect();
                if kept.is_empty() {
                    continue;
                }
                let glyphs = match &tr.cid_set {
                    Some(set) => {
                        let has = kept.iter().any(|c| {
                            tr.chars[c].iter().any(|code| {
                                set.get((*code / 8) as usize)
                                    .is_some_and(|b| b & (0x80 >> (code % 8)) != 0)
                            })
                        });
                        if has {
                            "the glyphs are in /CIDSet"
                        } else {
                            "the glyphs are not in /CIDSet"
                        }
                    }
                    None => "/CIDSet does not say whether the glyphs are in the font program",
                };
                self.rep.hits.push(Hit {
                    layer: Layer::Fonts,
                    subject: Subject::Needle(*i),
                    offset: None,
                    location: format!(
                        "{}{}subset font object {}: ToUnicode or /Differences still map {} of its {} distinct characters and no content draws them; {glyphs}",
                        self.prefix,
                        within,
                        e.num,
                        kept.len(),
                        chars.len()
                    ),
                    form: Some(crate::search::Form {
                        encoding: crate::search::Encoding::Utf8,
                        via: crate::search::Via::Font,
                    }),
                });
            }
        }
    }
}

/// The names of a content stream (operands, also in arrays) and the names, keys and strings of the
/// dictionaries in it, each with what it is. Strings that operators show are read by the decode
/// layer through the fonts and are not listed.
fn content_values(data: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    use crate::content::Operand;
    fn names(a: &Operand, out: &mut Vec<(&'static str, Vec<u8>)>) {
        match a {
            Operand::Name(n) => out.push(("a name", n.clone())),
            Operand::Array(items) => items.iter().for_each(|x| names(x, out)),
            _ => {}
        }
    }
    fn walk(o: &Obj, out: &mut Vec<(&'static str, Vec<u8>)>) {
        match o {
            Obj::Name(n) => out.push(("a name in a dictionary", latin1(n))),
            Obj::Str(s) => out.push(("a string in a dictionary", s.clone())),
            Obj::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Obj::Dict(d) => {
                for (k, v) in d {
                    out.push(("a key of a dictionary", latin1(k)));
                    walk(v, out);
                }
            }
            _ => {}
        }
    }
    fn latin1(s: &str) -> Vec<u8> {
        s.chars().map(|c| c as u32 as u8).collect()
    }
    let mut out = Vec::new();
    let mut inline: Vec<(usize, usize)> = Vec::new();
    let base = data.as_ptr() as usize;
    crate::content::for_each_op(data, &mut |op| {
        op.args.iter().for_each(|a| names(a, &mut out));
        if let Some((dict, image)) = op.inline {
            let s = (image.as_ptr() as usize).saturating_sub(base);
            inline.push((s, s + image.len()));
            let text = [b"<< ".as_slice(), dict, b" >>"].concat();
            if let Some((d, _)) = crate::pdfobj::parse(&text, 0) {
                walk(&d, &mut out);
            }
        }
    });
    // Dictionaries outside strings and the data of inline images (in the order of the stream).
    inline.sort_unstable();
    let mut next = 0;
    let mut i = 0;
    while i < data.len() {
        while next < inline.len() && inline[next].1 <= i {
            next += 1;
        }
        if let Some(r) = inline.get(next).filter(|r| r.0 <= i) {
            i = r.1;
            continue;
        }
        match data[i] {
            b'(' => {
                i = crate::strings::parse_literal(data, i).map_or(i + 1, |(_, e, _)| e);
            }
            b'<' if data.get(i + 1) == Some(&b'<') => match crate::pdfobj::parse(data, i) {
                Some((d, e)) => {
                    walk(&d, &mut out);
                    i = e.max(i + 2);
                }
                None => i += 2,
            },
            b'<' => i = crate::strings::parse_hex(data, i).map_or(i + 1, |(_, e)| e),
            _ => i += 1,
        }
    }
    out
}

/// Why the bytes of an attached file are not searched in full by the byte layers: `None` for a PDF
/// (its streams are carved in turn) and for plain text. Anything else (a zip archive such as a
/// `.docx`, a compressed or binary format, text in UTF-16) may hold the text in a form that no
/// layer undoes. An attached PDF that is encrypted cannot be opened either.
pub fn unsearched_attachment(data: &[u8]) -> Option<String> {
    let head = &data[..data.len().min(1024)];
    if !find_all(head, b"%PDF-").is_empty() {
        return (!find_all(data, b"/Encrypt").is_empty()).then(|| {
            "is an encrypted PDF, whose streams cannot be decrypted without its key, so they were not searched".to_owned()
        });
    }
    let text = std::str::from_utf8(data).is_ok_and(|t| {
        !t.chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x0c'))
    });
    if text {
        return None;
    }
    let kind = if data.starts_with(b"PK\x03\x04") {
        "a zip archive (such as an office document)"
    } else if data.starts_with(b"\x1f\x8b") {
        "gzip data"
    } else if data.starts_with(b"7z\xbc\xaf") || data.starts_with(b"Rar!") {
        "an archive"
    } else {
        "neither a PDF nor plain text"
    };
    Some(format!(
        "is {kind}, which the check does not unpack, so the text in it was not searched"
    ))
}

/// What a reader can copy from the pages, in three reading orders.
fn text(ctx: &Ctx, rep: &mut Report) -> Result<()> {
    for mode in ["", "-raw", "-layout"] {
        let mut args: Vec<OsString> = vec![OsString::from("-enc"), OsString::from("UTF-8")];
        args.extend(ctx.poppler_password());
        if !mode.is_empty() {
            args.push(OsString::from(mode));
        }
        args.push(ctx.path.as_os_str().to_owned());
        args.push(OsString::from("-"));
        let refs: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
        let out = tools::pdftotext(&refs)?;
        let label = if mode.is_empty() {
            "reading order"
        } else {
            mode
        };
        if out.status != 0 {
            rep.problems.push(format!(
                "text: pdftotext {label} failed (exit {}): {}",
                out.status,
                first_line(&out.stderr)
            ));
            continue;
        }
        // Poppler says what it could not read on stderr and still exits with 0.
        if let Some(l) = out.stderr.lines().find(|l| l.contains("Error")) {
            rep.problem(format!("text: pdftotext {label} reported: {}", l.trim()));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        for h in ctx.set.search_text(&text) {
            let page = text.as_bytes()[..h.offset.min(text.len())]
                .iter()
                .filter(|b| **b == 0x0c)
                .count()
                + 1;
            push(
                rep,
                Layer::Text,
                &h,
                format!("pdftotext {label}, page {page}"),
            );
        }
    }
    Ok(())
}

/// Pixels as Poppler draws them: `pdfimages` writes each image of the pages as PNM, so an image
/// that was stored in another colour space or with other filters still has the same hash.
fn pdfimages(ctx: &Ctx, rep: &mut Report) -> Result<()> {
    let wanted: Vec<(usize, &str)> = ctx
        .spec
        .needles
        .iter()
        .enumerate()
        .filter(|(_, n)| n.kind == NeedleKind::ImageSha256)
        .map(|(i, n)| (i, n.value.as_str()))
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let prefix = dir.path().join("img");
    let mut args: Vec<OsString> = ctx.poppler_password();
    args.push(ctx.path.as_os_str().to_owned());
    args.push(prefix.as_os_str().to_owned());
    let refs: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
    let out = tools::pdfimages(&refs)?;
    if out.status != 0 {
        rep.problems.push(format!(
            "images: pdfimages failed (exit {}): {}",
            out.status,
            first_line(&out.stderr)
        ));
        return Ok(());
    }
    let mut names: Vec<_> = std::fs::read_dir(dir.path())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    names.sort();
    for path in names {
        let bytes = std::fs::read(&path)?;
        let Some(payload) = pnm_payload(&bytes) else {
            continue;
        };
        let hash = crate::sha256_hex(payload);
        for (i, want) in &wanted {
            if *want == hash {
                rep.hits.push(Hit {
                    layer: Layer::Images,
                    subject: Subject::Needle(*i),
                    offset: None,
                    location: format!(
                        "image drawn by pdfimages ({})",
                        path.file_name()
                            .map_or(String::new(), |n| n.to_string_lossy().into_owned())
                    ),
                    form: None,
                });
            }
        }
    }
    Ok(())
}

/// The pixel bytes of a binary PNM file (P4, P5, P6).
pub fn pnm_payload(b: &[u8]) -> Option<&[u8]> {
    let mut pos = 0usize;
    let token = |pos: &mut usize| -> Option<&[u8]> {
        loop {
            while *pos < b.len() && b[*pos].is_ascii_whitespace() {
                *pos += 1;
            }
            if b.get(*pos) == Some(&b'#') {
                while *pos < b.len() && b[*pos] != b'\n' {
                    *pos += 1;
                }
            } else {
                break;
            }
        }
        let s = *pos;
        while *pos < b.len() && !b[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        (*pos > s).then(|| &b[s..*pos])
    };
    let magic = token(&mut pos)?;
    let numbers = match magic {
        b"P4" => 2,
        b"P5" | b"P6" => 3,
        _ => return None,
    };
    for _ in 0..numbers {
        token(&mut pos)?;
    }
    // One white-space byte separates the header from the pixels.
    b.get(pos + 1..)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pnm_header_is_skipped() {
        assert_eq!(pnm_payload(b"P6\n2 1\n255\nabcdef"), Some(&b"abcdef"[..]));
        assert_eq!(pnm_payload(b"P5\n# comment\n1 1 255\nx"), Some(&b"x"[..]));
        assert_eq!(pnm_payload(b"P4\n8 1\n\xff"), Some(&b"\xff"[..]));
        assert_eq!(pnm_payload(b"junk"), None);
    }
}

#[cfg(test)]
mod qdf_comment_tests {
    use super::{direct_length, is_object_line, is_qdf_comment, line_spans, without_qdf_comments};

    #[test]
    fn the_pieces_of_the_qdf_reader_read_what_qpdf_writes_and_nothing_else() {
        assert_eq!(
            line_spans(b"a\r\nbc\rd\n\nlast"),
            vec![(0, 1), (3, 5), (6, 7), (8, 8), (9, 13)]
        );
        assert_eq!(line_spans(b"end\n"), vec![(0, 3)]);
        assert!(line_spans(b"").is_empty());
        assert!(is_object_line(b"12 0 obj"));
        for not in [
            &b"12 0 objx"[..],
            b"a 0 obj",
            b"12 x obj",
            b"12  0 obj",
            b" 0 obj",
            b"12 0",
            b"12 0 obj x",
        ] {
            assert!(!is_object_line(not), "{}", String::from_utf8_lossy(not));
        }
        for yes in [
            &b"%% Original object ID: 12 0"[..],
            b"%% Page 3",
            b"%% Contents for page 3",
        ] {
            assert!(is_qdf_comment(yes), "{}", String::from_utf8_lossy(yes));
        }
        for not in [
            &b"%% Original object ID: 12"[..],
            b"%% Original object ID: 12 0 0",
            b"%% Original object ID: 12 x",
            b"%% Original object ID:  0",
            b"%% Page ",
            b"%% Page 3a",
            b"%% Contents for page x",
            b"%% Contents for page ",
            b"% Page 3",
        ] {
            assert!(!is_qdf_comment(not), "{}", String::from_utf8_lossy(not));
        }
        assert_eq!(direct_length(b"<< /Length 25 >>"), Some(25));
        assert_eq!(direct_length(b"<< /Length\n  30>>"), Some(30));
        assert_eq!(direct_length(b"<< /Length1 4 /Length 25 >>"), Some(25));
        assert_eq!(direct_length(b"<< /Length 25 /Length1 4 >>"), Some(25));
        assert_eq!(direct_length(b"<< /Length 6 0 R >>"), None);
        assert_eq!(direct_length(b"<< /Length /X >>"), None);
        assert_eq!(direct_length(b"<< /Length1 4 >>"), None);
        assert_eq!(direct_length(b"<< /Length"), None);
    }

    #[test]
    fn a_stream_that_never_ends_runs_to_the_end_of_the_file() {
        let file = b"3 0 obj\n<< /Length 9 0 R >>\nstream\nabc\n%% Page 2\n9 0 obj";
        assert_eq!(without_qdf_comments(file), file.to_vec());
    }

    #[test]
    fn a_comment_right_after_the_data_of_a_stream_is_read_again() {
        // A stream whose data (by its length) ends where qpdf's comment of the next object
        // starts.
        let file = b"3 0 obj\n<< /Length 2 >>\nstream\nx\n%% Page 2\n9 0 obj\n<< >>\nendobj\n";
        let text = String::from_utf8(without_qdf_comments(file)).unwrap();
        assert!(!text.contains("%% Page 2"), "{text}");
    }

    #[test]
    fn only_the_comments_qpdf_writes_before_an_object_are_blanked() {
        let file = b"%PDF-1.7\n%QDF-1.0\n\n%% Original object ID: 1 0\n1 0 obj\n<< /Type /Catalog >>\nendobj\n\n%% Page 1\n%% Original object ID: 4 0\n4 0 obj\n<< /Type /Page >>\nendobj\n\n%% Contents for page 1\n%% Original object ID: 5 0\n5 0 obj\n<< /Length 6 0 R >>\nstream\n%% Page 1\n%% Original object ID: 7 0\n7 0 obj\nendstream\nendobj\n\n6 0 obj\n44\nendobj\n";
        let out = without_qdf_comments(file);
        assert_eq!(out.len(), file.len());
        let text = String::from_utf8(out).unwrap();
        // Between objects: blanked.
        assert_eq!(text.matches("%% Original object ID").count(), 1);
        assert_eq!(text.matches("%% Contents for page").count(), 0);
        // Inside the data of a stream, the same lines stay, however they look.
        assert!(text.contains("stream\n%% Page 1\n%% Original object ID: 7 0\n7 0 obj\nendstream"));
        // A comment that is not exactly qpdf's, or not right before an object, stays.
        for kept in [
            "%% Page one\n1 0 obj\n",
            "%% Original object ID: 1 0 x\n1 0 obj\n",
            "%% Page 1\nnot an object\n1 0 obj\n",
            "%% Page 1\n",
        ] {
            assert_eq!(
                without_qdf_comments(kept.as_bytes()),
                kept.as_bytes(),
                "{kept:?}"
            );
        }
        // A stream with a /Length that is a number is skipped by its length.
        let direct = b"3 0 obj\n<< /Length 25 >>\nstream\n%% Page 2\n9 0 obj\nendstream\nendobj\n";
        assert_eq!(without_qdf_comments(direct), direct.to_vec());
        let font = b"3 0 obj\n<< /Length1 4 /Length 25 >>\nstream\n%% Page 2\n9 0 obj\nendstream\nendobj\n";
        assert_eq!(without_qdf_comments(font), font.to_vec());
    }

    #[test]
    fn a_stream_is_skipped_by_its_length_when_it_is_a_number_and_else_to_its_end() {
        // Data of 52 bytes that hold a line `endstream` and, after it, what looks like qpdf's
        // comment before an object: all of it is data.
        let data = "x\nendstream\n%% Original object ID: 7 0\n7 0 obj\nmore\n";
        assert_eq!(data.len(), 52);
        let after = "\nendstream\nendobj\n\n%% Original object ID: 9 0\n9 0 obj\n<< >>\nendobj\n";
        let direct = format!("3 0 obj\n<< /Length 52 >>\nstream\n{data}{after}");
        let text = String::from_utf8(without_qdf_comments(direct.as_bytes())).unwrap();
        assert!(text.contains("%% Original object ID: 7 0"), "{text}");
        // The comment of object 9, after the stream, is qpdf's.
        assert!(!text.contains("%% Original object ID: 9 0"), "{text}");
        // A length past the end of the file is not believed: the stream ends at its first
        // `endstream` line, and what comes after it is read again.
        let long = "3 0 obj\n<< /Length 99999 >>\nstream\nx\nendstream\nendobj\n\n%% Page 2\n9 0 obj\n<< >>\nendobj\n";
        let text = String::from_utf8(without_qdf_comments(long.as_bytes())).unwrap();
        assert!(!text.contains("%% Page 2"), "{text}");
    }
}
