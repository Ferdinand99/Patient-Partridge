//! The region check reads the file through its own parser ([`crate::pdfobj`]) of a copy that qpdf
//! wrote, and Poppler and PDFium draw a copy that this parser built. So the parser must not decide
//! what they see: before the regions are checked, its view of the file is held against qpdf's and
//! Poppler's, and where they differ, or where it could not read something, the regions are "could
//! not check".
//!
//! - Every object that qpdf lists in the copy (`qpdf --show-xref`) is an object that the parser
//!   read, at the offset where qpdf put it, and the parser read no object that qpdf does not list.
//!   An object that the parser could not read (nested too deep, say) is a problem.
//! - Every stream of the copy ends where its `/Length` says, at an `endstream` keyword.
//! - The page tree was read in full, and Poppler (`pdfinfo`) counts as many pages as the parser,
//!   with the same media box on each, in the same order.
//! - The file has one revision: a region is checked on the pages of the last one, and the content
//!   of an earlier revision is a cut of the file away (more than one `startxref`, `%%EOF` or
//!   cross-reference section, or a `/Prev`).

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

use crate::carve;
use crate::layers::Ctx;
use crate::pdfobj::{Doc, Entry, Obj};
use crate::profile::exact_numbers;
use crate::search::find_all;
use crate::tools;
use crate::{Report, Result};

/// Adds a problem for everything in which the parser's view of `bytes` (the plain copy) differs
/// from qpdf's and Poppler's.
pub fn check(
    ctx: &Ctx,
    bytes: &[u8],
    doc: &Doc,
    pages: &[(&Entry, Obj)],
    rep: &mut Report,
) -> Result<()> {
    revisions(ctx, rep);
    if let Some((n, _)) = doc.unparsed.first() {
        rep.problem(format!(
            "images: the check could not read {} object(s) of the file (such as object {n}: nested too deep, or not well formed), and qpdf and the viewers may read them, so the regions were not checked against all of the file",
            doc.unparsed.len()
        ));
    }
    if let Some(why) = doc.page_problem() {
        rep.problem(format!(
            "images: the page tree could not be read in full ({why}), so the pages that the regions name may not be the pages that a viewer shows"
        ));
    }
    let doubts: Vec<(usize, String)> = carve::find_streams(bytes)
        .into_iter()
        .filter_map(|s| s.doubt.map(|d| (s.body.start, d)))
        .collect();
    if let Some((at, why)) = doubts.first() {
        rep.problem(format!(
            "images: {} stream(s) of the copy that qpdf wrote do not end where their /Length says (the first, at byte {at}: {why}), so what the check read may not be what the viewers read",
            doubts.len()
        ));
    }
    xref(bytes, doc, rep)?;
    poppler_pages(ctx, doc, pages, rep)?;
    Ok(())
}

/// More than one revision: the regions are checked in the last one only, and an earlier one is a
/// cut of the file away.
fn revisions(ctx: &Ctx, rep: &mut Report) {
    let mut why: Vec<String> = Vec::new();
    for marker in ["%%EOF", "startxref"] {
        let n = find_all(ctx.data, marker.as_bytes()).len();
        if n > 1 {
            why.push(format!("{n} {marker} markers"));
        }
    }
    let raw = Doc::scan(ctx.data);
    let xref_streams = raw
        .entries()
        .filter(|e| e.value.get("Type").and_then(Obj::name) == Some("XRef"))
        .count();
    // A file with a classic trailer that one `startxref` points at has its cross-reference there:
    // a cross-reference stream beside it is an object left from the file that was read (PDFium
    // keeps it when it writes a file again), not a revision. The canonical profile reads it to
    // the end (see `canon`).
    let xrefs = if raw.trailers().is_empty() {
        xref_streams
    } else {
        raw.trailers().len()
    };
    if xrefs > 1 {
        why.push(format!("{xrefs} trailers or cross-reference streams"));
    }
    let prev = raw.trailers().iter().any(|t| t.get("Prev").is_some())
        || raw.entries().any(|e| {
            e.value.get("Type").and_then(Obj::name) == Some("XRef") && e.value.get("Prev").is_some()
        });
    if prev {
        why.push("a /Prev entry".to_owned());
    }
    if !why.is_empty() {
        rep.problem(format!(
            "images: the file has more than one revision ({}), and the regions are checked on the pages of the last one only, so what an earlier revision draws under them was not checked",
            why.join(", ")
        ));
    }
}

/// qpdf's list of the objects of the copy against the objects that the parser read.
fn xref(bytes: &[u8], doc: &Doc, rep: &mut Report) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plain.pdf");
    std::fs::write(&path, bytes)?;
    let out = tools::qpdf(&[OsStr::new("--show-xref"), path.as_os_str()])?;
    if out.status != 0 {
        rep.problem(format!(
            "images: qpdf could not list the objects of the copy it wrote (exit {}), so the check cannot tell whether it read all of them",
            out.status
        ));
        return Ok(());
    }
    // `12/0: uncompressed; offset = 3456`
    let mut listed: BTreeMap<u32, Option<usize>> = BTreeMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Some((id, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(num) = id
            .split('/')
            .next()
            .and_then(|n| n.trim().parse::<u32>().ok())
        else {
            continue;
        };
        if rest.contains("free") {
            continue;
        }
        let offset = rest
            .split_once("offset = ")
            .and_then(|(_, o)| o.trim().parse::<usize>().ok());
        listed.insert(num, offset);
    }
    let mut missing: Vec<u32> = Vec::new();
    for (num, offset) in &listed {
        let ok = match (doc.latest(*num), offset) {
            // The parser keeps the offset of the `obj` keyword; qpdf gives the start of `N G obj`.
            (Some(e), Some(o)) => !e.in_objstm && e.pos >= *o && e.pos <= o + 24,
            (Some(e), None) => e.in_objstm,
            (None, _) => false,
        };
        if !ok {
            missing.push(*num);
        }
    }
    let extra: Vec<u32> = doc.nums().filter(|n| !listed.contains_key(n)).collect();
    if !missing.is_empty() || !extra.is_empty() {
        let first = missing.first().or(extra.first()).copied().unwrap_or(0);
        rep.problem(format!(
            "images: the objects that the check read are not the objects that qpdf lists ({} listed by qpdf and not read where qpdf has them, {} read and not listed by qpdf; object {first}, say), so what the check read may not be what the viewers read",
            missing.len(),
            extra.len()
        ));
    }
    Ok(())
}

/// The media box of a page, inherited, in order (low corner first).
fn media_box(doc: &Doc, page: &Entry) -> Option<[f64; 4]> {
    let mut cur = &page.value;
    for _ in 0..40 {
        if let Some(b) = cur.get("MediaBox") {
            let v = exact_numbers(doc.resolve(b), doc, 4)?;
            return Some([
                v[0].min(v[2]),
                v[1].min(v[3]),
                v[0].max(v[2]),
                v[1].max(v[3]),
            ]);
        }
        cur = doc.resolve(cur.get("Parent")?);
    }
    None
}

/// Poppler's pages (`pdfinfo -box`) against the parser's: the count, and the media box of each,
/// in order.
fn poppler_pages(ctx: &Ctx, doc: &Doc, pages: &[(&Entry, Obj)], rep: &mut Report) -> Result<()> {
    let last = pages.len().max(1).to_string();
    let mut args: Vec<OsString> = vec![
        OsString::from("-f"),
        OsString::from("1"),
        OsString::from("-l"),
        OsString::from(&last),
        OsString::from("-box"),
    ];
    args.extend(ctx.poppler_password());
    args.push(ctx.path.as_os_str().to_owned());
    let refs: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
    let out = tools::pdfinfo(&refs)?;
    if out.status != 0 {
        rep.problem(format!(
            "images: pdfinfo could not read the pages of the file (exit {}): {}",
            out.status,
            out.stderr
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
        ));
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let count = text
        .lines()
        .find_map(|l| l.strip_prefix("Pages:"))
        .and_then(|v| v.trim().parse::<usize>().ok());
    if count != Some(pages.len()) {
        rep.problem(format!(
            "images: Poppler counts {} page(s) and the check reads {}, so the pages that the regions name may not be the pages that a viewer shows",
            count.map_or_else(|| "no".to_owned(), |c| c.to_string()),
            pages.len()
        ));
        return Ok(());
    }
    // `Page    3 MediaBox:     0.00     0.00   612.00   792.00`
    let mut boxes: BTreeMap<usize, [f64; 4]> = BTreeMap::new();
    for l in text.lines() {
        let Some(rest) = l.strip_prefix("Page") else {
            continue;
        };
        let Some((n, b)) = rest.split_once("MediaBox:") else {
            continue;
        };
        let (Ok(n), v) = (
            n.trim().parse::<usize>(),
            b.split_whitespace()
                .filter_map(|x| x.parse::<f64>().ok())
                .collect::<Vec<f64>>(),
        ) else {
            continue;
        };
        if let [a, b, c, d] = v[..] {
            boxes.insert(n, [a.min(c), b.min(d), a.max(c), b.max(d)]);
        }
    }
    for (i, (page, _)) in pages.iter().enumerate() {
        let ours = media_box(doc, page);
        let theirs = boxes.get(&(i + 1));
        let same = match (ours, theirs) {
            (Some(a), Some(b)) => a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 0.01),
            _ => false,
        };
        if !same {
            rep.problem(format!(
                "images: page {} has another media box for Poppler than for the check ({:?} and {:?}), so the pages that the regions name may not be the pages that a viewer shows",
                i + 1,
                theirs,
                ours
            ));
            break;
        }
    }
    Ok(())
}
