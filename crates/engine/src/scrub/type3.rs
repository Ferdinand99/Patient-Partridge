//! Type 3 glyphs whose box cannot be trusted. PDFium places the glyph of a Type 3 font by the box
//! its procedure declares with `d1` (only a glyph without a box, `d0`, is measured by what it
//! draws). A glyph that paints outside that box gives its text object bounds that do not hold what
//! it draws: a mark over the ink meets no object, so the ink would be covered by the box and stay
//! in the file. So every Type 3 font a page can draw with (in its resources and in those of what it
//! draws, at any depth) has each of its glyphs measured by what its procedure paints (paths, with
//! the width of their strokes, images, forms by their box), in glyph space; a glyph that paints
//! outside the box it declares, or that cannot be measured (text inside a glyph, a shading, an
//! operand a strict reader refuses, a stream that cannot be read, more glyphs than are looked at),
//! makes the page one whose bounds cannot be trusted. A redaction refuses such a marked page (it
//! can be made flat), and the self-check does not call a region on it clean.

use std::collections::{HashMap, HashSet};

use partridge_pdftext::content::{self, Matrix, IDENTITY};
use partridge_pdftext::pdfobj::Obj;

use super::keys::Graph;

/// How deep resources are followed from a page.
const MAX_DEPTH: usize = 16;
/// The most objects looked at for one page; a page that needs more cannot be trusted.
const MAX_WORK: usize = 100_000;
/// The most glyphs measured for one call; past it, a page cannot be trusted.
const MAX_GLYPHS: usize = 50_000;
/// How deep `q` nests in a glyph before it is taken as unreadable.
const MAX_SAVES: usize = 64;
/// How far ink may lie outside the box a glyph declares, as a share of the box's longer side (the
/// rounding of the numbers a producer writes).
const SLACK: f64 = 0.01;

/// The pages of `pages` (from 0) that draw with a Type 3 font whose glyphs cannot be trusted (see
/// the module). `decode` gives the data of a stream with its filters undone.
pub(crate) fn untrusted_pages(
    g: &Graph,
    pages: &[u32],
    decode: &dyn Fn(u32) -> Option<Vec<u8>>,
) -> Vec<u32> {
    #[cfg(debug_assertions)]
    if TRUST.with(std::cell::Cell::get) {
        return Vec::new();
    }
    let all = g.pages();
    let mut judged: HashMap<u32, bool> = HashMap::new();
    let mut glyphs = 0usize;
    let mut out = Vec::new();
    for &p in pages {
        let Some(&n) = all.get(p as usize) else {
            continue;
        };
        if !page_trusted(g, n, decode, &mut judged, &mut glyphs) {
            out.push(p);
        }
    }
    out
}

#[cfg(debug_assertions)]
thread_local! {
    static TRUST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test builds only: on this thread, every Type 3 glyph is trusted (`true`) or measured again
/// (`false`), so that the tests can reach what stands behind this rule (the x-ray).
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn trust_type3_for_tests(trust: bool) {
    TRUST.with(|t| t.set(trust));
}

/// The resources of a page (its own, or those of the nearest node above it).
fn page_resources(g: &Graph, page: u32) -> Obj {
    let mut cur = &g.objs[&page].value;
    let mut seen = HashSet::new();
    for _ in 0..MAX_DEPTH {
        if let Some(r) = cur.get("Resources") {
            return r.clone();
        }
        match cur.get("Parent") {
            Some(Obj::Ref(n)) if seen.insert(*n) => match g.objs.get(n) {
                Some(l) => cur = &l.value,
                None => break,
            },
            _ => break,
        }
    }
    Obj::Null
}

/// Whether every Type 3 font the page `page` (its object) can draw with has glyphs that can be
/// trusted. `judged` holds the fonts (by object) judged already, `glyphs` the glyphs measured.
fn page_trusted(
    g: &Graph,
    page: u32,
    decode: &dyn Fn(u32) -> Option<Vec<u8>>,
    judged: &mut HashMap<u32, bool>,
    glyphs: &mut usize,
) -> bool {
    let mut todo: Vec<(Obj, usize)> = vec![(page_resources(g, page), 0)];
    let mut visited: HashSet<u32> = HashSet::new();
    let mut work = 0usize;
    while let Some((v, depth)) = todo.pop() {
        work += 1;
        if depth > MAX_DEPTH || work > MAX_WORK {
            return false;
        }
        let number = match v {
            Obj::Ref(n) => {
                if !visited.insert(n) {
                    continue;
                }
                Some(n)
            }
            _ => None,
        };
        let d = g.resolve(&v);
        match d {
            Obj::Array(items) => {
                todo.extend(items.iter().map(|x| (x.clone(), depth + 1)));
                continue;
            }
            Obj::Dict(_) => {}
            _ => continue,
        }
        if g.get(d, "Subtype").name() == Some("Type3") {
            let fine = match number.and_then(|n| judged.get(&n).copied()) {
                Some(fine) => fine,
                None => {
                    let fine = font_trusted(g, d, decode, glyphs);
                    if let Some(n) = number {
                        judged.insert(n, fine);
                    }
                    fine
                }
            };
            if !fine {
                return false;
            }
        }
        for key in ["XObject", "Pattern", "Font", "ExtGState"] {
            if let Obj::Dict(entries) = g.get(d, key) {
                todo.extend(entries.iter().map(|(_, x)| (x.clone(), depth + 1)));
            }
        }
        for key in ["Resources", "SMask", "G"] {
            if let Some(x) = d.get(key) {
                todo.push((x.clone(), depth + 1));
            }
        }
    }
    true
}

/// Whether every glyph of the Type 3 font `font` paints inside the box it declares.
fn font_trusted(
    g: &Graph,
    font: &Obj,
    decode: &dyn Fn(u32) -> Option<Vec<u8>>,
    glyphs: &mut usize,
) -> bool {
    let procs = match g.get(font, "CharProcs") {
        Obj::Dict(entries) => entries,
        // No glyphs: it draws nothing.
        Obj::Null => return true,
        _ => return false,
    };
    let resources = g.get(font, "Resources");
    for (_, proc_) in procs {
        *glyphs += 1;
        if *glyphs > MAX_GLYPHS {
            return false;
        }
        let Obj::Ref(n) = proc_ else {
            return false;
        };
        let Some(data) = decode(*n) else {
            return false;
        };
        if !glyph_trusted(g, &data, resources) {
            return false;
        }
    }
    true
}

/// The state of a glyph's procedure that its measure needs.
#[derive(Clone, Copy)]
struct State {
    ctm: Matrix,
    width: f64,
    miter: f64,
    join: i64,
}

/// A box `[x0, y0, x1, y1]` grown to hold `b`.
fn join(a: Option<[f64; 4]>, b: [f64; 4]) -> Option<[f64; 4]> {
    Some(match a {
        None => b,
        Some(a) => [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ],
    })
}

/// The box of the point `(x, y)` through `m`.
fn point(m: &Matrix, x: f64, y: f64) -> [f64; 4] {
    let (px, py) = content::apply(m, x, y);
    [px, py, px, py]
}

/// The box of `[x0, y0, x1, y1]` through `m`.
fn through(m: &Matrix, r: [f64; 4]) -> [f64; 4] {
    let mut out: Option<[f64; 4]> = None;
    for (x, y) in [(r[0], r[1]), (r[2], r[1]), (r[0], r[3]), (r[2], r[3])] {
        out = join(out, point(m, x, y));
    }
    out.unwrap_or(r)
}

/// The box of a cubic Bézier curve from `p0` to `p3` with the control points `p1` and `p2`: its
/// ends and the points where it turns along each axis.
fn cubic_box(p0: (f64, f64), p1: (f64, f64), p2: (f64, f64), p3: (f64, f64)) -> [f64; 4] {
    let mut out = [
        p0.0.min(p3.0),
        p0.1.min(p3.1),
        p0.0.max(p3.0),
        p0.1.max(p3.1),
    ];
    let at = |t: f64, a: f64, b: f64, c: f64, d: f64| {
        let u = 1.0 - t;
        u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
    };
    for axis in 0..2 {
        let pick = |p: (f64, f64)| if axis == 0 { p.0 } else { p.1 };
        let (a, b, c, d) = (pick(p0), pick(p1), pick(p2), pick(p3));
        // The derivative over 3: (d0 - 2 d1 + d2) t^2 + 2 (d1 - d0) t + d0.
        let (d0, d1, d2) = (b - a, c - b, d - c);
        let qa = d0 - 2.0 * d1 + d2;
        let qb = 2.0 * (d1 - d0);
        let qc = d0;
        let mut ts = Vec::with_capacity(2);
        if qa.abs() < 1e-12 {
            if qb.abs() > 1e-12 {
                ts.push(-qc / qb);
            }
        } else {
            let disc = qb * qb - 4.0 * qa * qc;
            if disc >= 0.0 {
                let r = disc.sqrt();
                ts.push((-qb + r) / (2.0 * qa));
                ts.push((-qb - r) / (2.0 * qa));
            }
        }
        for t in ts {
            if t > 0.0 && t < 1.0 {
                let v = at(t, a, b, c, d);
                out[axis] = out[axis].min(v);
                out[axis + 2] = out[axis + 2].max(v);
            }
        }
    }
    out
}

/// The numbers of a box (four numbers) of a dictionary, ordered.
fn rect(g: &Graph, d: &Obj, key: &str) -> Option<[f64; 4]> {
    let a = g.get(d, key).array()?;
    if a.len() != 4 {
        return None;
    }
    let mut v = [0f64; 4];
    for (i, x) in a.iter().enumerate() {
        v[i] = g.resolve(x).num().filter(|n| n.is_finite())?;
    }
    Some([
        v[0].min(v[2]),
        v[1].min(v[3]),
        v[0].max(v[2]),
        v[1].max(v[3]),
    ])
}

/// Whether the glyph procedure `data` (with the font's `resources`) paints inside the box it
/// declares (or declares none): see the module.
fn glyph_trusted(g: &Graph, data: &[u8], resources: &Obj) -> bool {
    match measure(g, data, resources) {
        Some((Some(declared), Some(ink))) => {
            let slack = SLACK * (declared[2] - declared[0]).max(declared[3] - declared[1]);
            ink[0] >= declared[0] - slack
                && ink[1] >= declared[1] - slack
                && ink[2] <= declared[2] + slack
                && ink[3] <= declared[3] + slack
        }
        Some(_) => true,
        None => false,
    }
}

/// The box a glyph procedure declares (`d1` with a box that has an inside; PDFium measures any
/// other glyph by what it draws) and the box of what it paints, in glyph space. `None` when it
/// cannot be measured.
#[allow(clippy::type_complexity)]
fn measure(
    g: &Graph,
    data: &[u8],
    resources: &Obj,
) -> Option<(Option<[f64; 4]>, Option<[f64; 4]>)> {
    let mut state = State {
        ctm: IDENTITY,
        width: 1.0,
        miter: 10.0,
        join: 0,
    };
    let mut saved: Vec<State> = Vec::new();
    let mut path: Option<[f64; 4]> = None;
    // The current point of the path and where its subpath started, in glyph space.
    let mut current: Option<(f64, f64)> = None;
    let mut start: Option<(f64, f64)> = None;
    let mut ink: Option<[f64; 4]> = None;
    let mut declared: Option<[f64; 4]> = None;
    let mut described = false;
    let mut bad = false;
    content::for_each_op(data, &mut |op| {
        if bad {
            return;
        }
        if op.bad || op.inline_unsure {
            bad = true;
            return;
        }
        let n = op.nums();
        let num = |i: usize| n.get(i).copied().filter(|v| v.is_finite());
        match op.name {
            b"d0" | b"d1" => {
                if described {
                    bad = true;
                    return;
                }
                described = true;
                if op.name == b"d1" {
                    match (num(2), num(3), num(4), num(5)) {
                        (Some(x0), Some(y0), Some(x1), Some(y1)) => {
                            if x1 > x0 && y1 > y0 {
                                declared = Some([x0, y0, x1, y1]);
                            }
                        }
                        _ => bad = true,
                    }
                }
            }
            b"q" => {
                if saved.len() >= MAX_SAVES {
                    bad = true;
                } else {
                    saved.push(state);
                }
            }
            b"Q" => {
                if let Some(s) = saved.pop() {
                    state = s;
                }
            }
            b"cm" => match (num(0), num(1), num(2), num(3), num(4), num(5)) {
                (Some(a), Some(b), Some(c), Some(d), Some(e), Some(f)) => {
                    state.ctm = content::mul(&[a, b, c, d, e, f], &state.ctm);
                }
                _ => bad = true,
            },
            b"w" => match num(0) {
                Some(w) => state.width = w.abs(),
                None => bad = true,
            },
            b"M" => match num(0) {
                Some(m) => state.miter = m.abs(),
                None => bad = true,
            },
            b"j" => match num(0) {
                Some(j) => state.join = j as i64,
                None => bad = true,
            },
            b"gs" => {
                let gs = op
                    .name_arg()
                    .and_then(|name| std::str::from_utf8(name).ok())
                    .map(|name| g.get(g.get(resources, "ExtGState"), name));
                match gs {
                    Some(d @ Obj::Dict(_)) => {
                        match g.get(d, "LW") {
                            Obj::Null => {}
                            w => match w.num().filter(|v| v.is_finite()) {
                                Some(w) => state.width = w.abs(),
                                None => bad = true,
                            },
                        }
                        match g.get(d, "ML") {
                            Obj::Null => {}
                            m => match m.num().filter(|v| v.is_finite()) {
                                Some(m) => state.miter = m.abs(),
                                None => bad = true,
                            },
                        }
                        if let Some(j) = g.get(d, "LJ").int() {
                            state.join = j;
                        }
                    }
                    _ => bad = true,
                }
            }
            b"m" | b"l" => match (num(0), num(1)) {
                (Some(x), Some(y)) => {
                    let p = content::apply(&state.ctm, x, y);
                    path = join(path, [p.0, p.1, p.0, p.1]);
                    if op.name == b"m" {
                        start = Some(p);
                    }
                    current = Some(p);
                }
                _ => bad = true,
            },
            b"c" | b"v" | b"y" => {
                let want = if op.name == b"c" { 6 } else { 4 };
                if n.len() < want || n.iter().any(|v| !v.is_finite()) {
                    bad = true;
                    return;
                }
                let pts: Vec<(f64, f64)> = (0..want)
                    .step_by(2)
                    .map(|k| content::apply(&state.ctm, n[k], n[k + 1]))
                    .collect();
                let from = current.unwrap_or(pts[0]);
                let (c1, c2, to) = match op.name {
                    b"c" => (pts[0], pts[1], pts[2]),
                    b"v" => (from, pts[0], pts[1]),
                    _ => (pts[0], pts[1], pts[1]),
                };
                path = join(path, cubic_box(from, c1, c2, to));
                current = Some(to);
            }
            b"re" => match (num(0), num(1), num(2), num(3)) {
                (Some(x), Some(y), Some(w), Some(h)) => {
                    path = join(path, through(&state.ctm, [x, y, x + w, y + h]));
                    let p = content::apply(&state.ctm, x, y);
                    start = Some(p);
                    current = Some(p);
                }
                _ => bad = true,
            },
            b"h" => current = start,
            b"W" | b"W*" => {}
            b"n" => path = None,
            b"f" | b"F" | b"f*" => {
                if let Some(p) = path.take() {
                    ink = join(ink, p);
                }
            }
            b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                if let Some(p) = path.take() {
                    // Half the width of the line, through the matrix at its longest, and as far
                    // as a mitred join or a square cap may reach.
                    let [a, b, c, d, ..] = state.ctm;
                    let stretch = (a * a + b * b + c * c + d * d).sqrt();
                    let reach = if state.join == 0 {
                        state.miter.max(std::f64::consts::SQRT_2)
                    } else {
                        std::f64::consts::SQRT_2
                    };
                    let e = state.width / 2.0 * reach * stretch;
                    ink = join(ink, [p[0] - e, p[1] - e, p[2] + e, p[3] + e]);
                }
            }
            b"BI" => {
                if op.inline.is_some() {
                    ink = join(ink, through(&state.ctm, [0.0, 0.0, 1.0, 1.0]));
                } else {
                    bad = true;
                }
            }
            b"Do" => {
                let x = op
                    .name_arg()
                    .and_then(|name| std::str::from_utf8(name).ok())
                    .map(|name| g.get(g.get(resources, "XObject"), name));
                match x {
                    Some(d @ Obj::Dict(_)) => match g.get(d, "Subtype").name() {
                        Some("Image") => {
                            ink = join(ink, through(&state.ctm, [0.0, 0.0, 1.0, 1.0]));
                        }
                        // A form draws inside its box (it clips to it).
                        Some("Form") => {
                            let m = match g.get(d, "Matrix").array() {
                                None => Some(IDENTITY),
                                Some(a) if a.len() == 6 => {
                                    let v: Option<Vec<f64>> = a
                                        .iter()
                                        .map(|x| g.resolve(x).num().filter(|v| v.is_finite()))
                                        .collect();
                                    v.map(|v| [v[0], v[1], v[2], v[3], v[4], v[5]])
                                }
                                Some(_) => None,
                            };
                            match (m, rect(g, d, "BBox")) {
                                (Some(m), Some(b)) => {
                                    ink = join(ink, through(&content::mul(&m, &state.ctm), b));
                                }
                                _ => bad = true,
                            }
                        }
                        _ => bad = true,
                    },
                    _ => bad = true,
                }
            }
            // What a glyph's box cannot be told for: text, a shading, a marked-content point of
            // no paint aside.
            b"Tj" | b"TJ" | b"'" | b"\"" | b"sh" | b"PS" => bad = true,
            _ => {}
        }
    });
    if bad {
        return None;
    }
    if ink.is_some_and(|b| b.iter().any(|v| !v.is_finite())) {
        return None;
    }
    Some((declared, ink))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The trust of one glyph procedure, with a form `/X` (box 0..50, moved by 10), a form `/Y`
    /// with a matrix of four numbers and an image `/I` in the font's resources, and the graphics
    /// states `/W` (line width 40) and `/T` (width 1, round joins, mitre limit 1).
    fn trusted(proc_: &str) -> bool {
        use partridge_testkit::scrub::{file, v};
        let objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources 4 0 R >>"),
            ),
            (
                4,
                v("<< /XObject << /X << /Subtype /Form /BBox [0 0 50 50] /Matrix [1 0 0 1 10 10] >> /Y << /Subtype /Form /BBox [0 0 50 50] /Matrix [1 0 0 1] >> /I << /Subtype /Image >> >> /ExtGState << /W << /LW 40 >> /T << /LW 1 /LJ 1 /ML 1 >> >> >>"),
            ),
        ];
        let raw = file(&objs, "", false, &[]);
        let src = super::super::read::read(&raw).unwrap();
        let g = Graph::load(&src).unwrap();
        let res = g.objs[&4].value.clone();
        glyph_trusted(&g, proc_.as_bytes(), &res)
    }

    #[test]
    fn a_glyph_is_trusted_when_it_paints_inside_the_box_it_declares() {
        // Inside, at the edge, and within the slack of a hundredth of the box.
        assert!(trusted("100 0 0 0 100 100 d1 0 0 100 100 re f"));
        assert!(trusted("100 0 0 0 100 100 d1 10 10 m 90 90 l 10 90 l f"));
        assert!(trusted("100 0 0 0 100 100 d1 -0.5 0 100.9 100 re f"));
        assert!(!trusted("100 0 0 0 100 100 d1 -1.5 0 100 100 re f"));
        // Outside the box: by a path, a curve's control point, after a move of the matrix, by an
        // image, a form's box or the width of a stroke.
        assert!(!trusted("100 0 0 0 100 100 d1 1000 1000 500 500 re f"));
        assert!(!trusted(
            "100 0 0 0 100 100 d1 0 0 m 50 200 50 200 100 0 c f"
        ));
        // A curve whose control points lie outside the box but which turns inside it.
        assert!(trusted(
            "100 0 0 0 100 100 d1 0 50 m 0 110 100 110 100 50 c f"
        ));
        assert!(!trusted(
            "100 0 0 0 100 100 d1 0 50 m 0 150 100 150 100 50 c f"
        ));
        assert!(trusted("100 0 0 0 100 100 d1 0 50 m 0 110 100 50 v f"));
        assert!(trusted("100 0 0 0 100 100 d1 0 50 m 100 110 100 50 y f"));
        assert!(!trusted(
            "100 0 0 0 100 100 d1 1 0 0 1 60 0 cm 0 0 50 50 re f"
        ));
        assert!(trusted(
            "100 0 0 0 100 100 d1 q 1 0 0 1 60 0 cm Q 0 0 50 50 re f"
        ));
        assert!(trusted("100 0 0 0 100 100 d1 q 100 0 0 100 0 0 cm /I Do Q"));
        assert!(!trusted(
            "100 0 0 0 100 100 d1 q 200 0 0 100 0 0 cm /I Do Q"
        ));
        assert!(!trusted(
            "100 0 0 0 100 100 d1 q 200 0 0 100 0 0 cm BI /W 1 /H 1 /BPC 8 /CS /G ID x EI Q"
        ));
        assert!(trusted(
            "100 0 0 0 100 100 d1 q 50 0 0 50 0 0 cm BI /W 1 /H 1 /BPC 8 /CS /G ID x EI Q"
        ));
        assert!(trusted("100 0 0 0 100 100 d1 /X Do"));
        assert!(!trusted("100 0 0 0 100 100 d1 1 0 0 1 50 0 cm /X Do"));
        // A stroke reaches half its width (round joins), or as far as a mitre may (the limit, 10).
        assert!(trusted("100 0 0 0 100 100 d1 1 j 2 w 10 10 m 90 10 l S"));
        assert!(!trusted("100 0 0 0 100 100 d1 1 j 20 w 10 10 m 90 10 l S"));
        assert!(!trusted("100 0 0 0 100 100 d1 2 w 10 10 m 90 10 l S"));
        assert!(trusted("100 0 0 0 100 100 d1 0.1 w 10 10 m 90 10 l S"));
        assert!(!trusted("100 0 0 0 100 100 d1 /W gs 10 10 m 90 10 l S"));
        // A path that is never painted, or only clips, paints nothing.
        assert!(trusted(
            "100 0 0 0 100 100 d1 0 0 900 900 re W n 0 0 10 10 re f"
        ));
        // No box (`d0`), or a box with no inside: PDFium measures what it draws.
        assert!(trusted("100 0 d0 1000 1000 500 500 re f"));
        assert!(trusted("100 0 0 0 0 0 d1 1000 1000 500 500 re f"));
        assert!(trusted("100 0 100 100 0 0 d1 1000 1000 500 500 re f"));
        // Nothing painted.
        assert!(trusted("100 0 0 0 100 100 d1"));
    }

    #[test]
    fn the_box_of_a_curve_is_its_ends_and_where_it_turns() {
        // Against the curve sampled finely: the box holds every point, and no more than a hair.
        let curves = [
            ((0.0, 50.0), (0.0, 110.0), (100.0, 110.0), (100.0, 50.0)),
            ((0.0, 0.0), (-30.0, 80.0), (130.0, -40.0), (100.0, 100.0)),
            ((10.0, 10.0), (10.0, 10.0), (90.0, 90.0), (90.0, 90.0)),
            ((0.0, 0.0), (50.0, 0.0), (50.0, 0.0), (100.0, 0.0)),
            ((5.0, 5.0), (200.0, -50.0), (-100.0, 150.0), (40.0, 30.0)),
        ];
        for (p0, p1, p2, p3) in curves {
            let b = cubic_box(p0, p1, p2, p3);
            let mut want = [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ];
            for k in 0..=10_000 {
                let t = k as f64 / 10_000.0;
                let u = 1.0 - t;
                let at = |a: f64, b: f64, c: f64, d: f64| {
                    u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
                };
                let (x, y) = (at(p0.0, p1.0, p2.0, p3.0), at(p0.1, p1.1, p2.1, p3.1));
                want = [
                    want[0].min(x),
                    want[1].min(y),
                    want[2].max(x),
                    want[3].max(y),
                ];
            }
            for i in 0..4 {
                assert!(
                    (b[i] - want[i]).abs() < 1e-3,
                    "{p0:?} {p1:?} {p2:?} {p3:?}: {b:?} {want:?}"
                );
            }
        }
    }

    #[test]
    fn the_box_a_glyph_declares_and_its_slack_are_where_it_says() {
        // A box away from the origin: a hundredth of its side (1) is let through, more is not.
        assert!(trusted("100 0 50 50 150 150 d1 49.5 50 100 100 re f"));
        assert!(!trusted("100 0 50 50 150 150 d1 48.5 50 100 100 re f"));
        assert!(trusted("100 0 50 50 150 150 d1 50 50 100.5 100.5 re f"));
        assert!(!trusted("100 0 50 50 150 150 d1 50 50 101.5 100 re f"));
        assert!(!trusted("100 0 50 50 150 150 d1 50 48.5 100 100 re f"));
        assert!(!trusted("100 0 50 50 150 150 d1 50 50 100 101.5 re f"));
        // A box with no width or no height (only one of them): PDFium measures the glyph itself.
        assert!(trusted("100 0 0 0 100 0 d1 1000 1000 500 500 re f"));
        assert!(trusted("100 0 0 0 0 100 d1 1000 1000 500 500 re f"));
        // A glyph without procedures draws nothing.
        use partridge_testkit::scrub::{file, v};
        let raw = file(
            &[
                (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
                (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
                (
                    3,
                    v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources << /Font << /T3 4 0 R >> >> >>"),
                ),
                (4, v("<< /Type /Font /Subtype /Type3 /FontMatrix [0.01 0 0 0.01 0 0] >>")),
            ],
            "",
            false,
            &[],
        );
        assert!(untrusted(&raw, &[0]).is_empty());
    }

    #[test]
    fn strokes_reach_by_their_width_join_and_matrix() {
        // The mitre limit of `M` and of a graphics state, and round joins.
        assert!(trusted("100 0 0 0 100 100 d1 1 M 3 w 10 10 m 90 10 l S"));
        assert!(trusted("100 0 0 0 100 100 d1 /T gs 10 10 m 90 10 l S"));
        // Through a matrix that doubles: the reach doubles too.
        assert!(trusted(
            "100 0 0 0 100 100 d1 2 0 0 2 0 0 cm 1 j 2 w 10 10 m 40 10 l S"
        ));
        assert!(!trusted(
            "100 0 0 0 100 100 d1 2 0 0 2 0 0 cm 1 j 2 w 10 1 m 40 1 l S"
        ));
        // A curve of four numbers is no `c`; a form whose matrix is not six numbers.
        assert!(!trusted("100 0 0 0 100 100 d1 0 0 m 10 10 20 20 c f"));
        assert!(!trusted("100 0 0 0 100 100 d1 /Y Do"));
    }

    #[test]
    fn a_glyph_that_cannot_be_measured_is_not_trusted() {
        for proc_ in [
            // Text, a shading, a name that is no XObject of the font, an image of no kind.
            "100 0 0 0 100 100 d1 BT /F1 10 Tf (a) Tj ET",
            "100 0 d0 BT /F1 10 Tf [(a)] TJ ET",
            "100 0 0 0 100 100 d1 /Sh sh",
            "100 0 0 0 100 100 d1 /Y Do",
            "100 0 0 0 100 100 d1 /Z gs",
            // Two declarations, a box of too few numbers, an operand a strict reader refuses.
            "100 0 d0 100 0 0 0 100 100 d1",
            "100 0 0 0 100 d1",
            "100 0 0 0 100 100 d1 0 0 1+0 10 re f",
            "100 0 0 0 100 100 d1 0 0 m 1 l f",
        ] {
            assert!(!trusted(proc_), "{proc_}");
        }
        // Saves nested too deep.
        assert!(!trusted(&format!(
            "100 0 0 0 100 100 d1 {}",
            "q ".repeat(MAX_SAVES + 1)
        )));
        assert!(trusted(&format!(
            "100 0 0 0 100 100 d1 {}",
            "q ".repeat(MAX_SAVES)
        )));
    }

    /// A document whose page 1 draws a form that uses the Type 3 font with the glyph `proc_`, and
    /// whose page 2 has the font only in a pattern of its resources.
    fn doc(proc_: &str) -> Vec<u8> {
        use partridge_testkit::scrub::{file, s, v};
        let objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /Resources << >> >>")),
            (3, v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources << /XObject << /Fm 10 0 R >> >> >>")),
            (4, v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources << /Pattern << /P 12 0 R >> >> >>")),
            (5, v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>")),
            (10, s("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /Font << /T3 11 0 R >> >>", b"BT /T3 1 Tf (a) Tj ET")),
            (11, v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 13 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] >>")),
            (12, s("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Resources << /Font << /T3 11 0 R >> >>", b"")),
            (13, s("", proc_.as_bytes())),
        ];
        file(&objs, "", false, &[])
    }

    fn untrusted(raw: &[u8], pages: &[u32]) -> Vec<u32> {
        let src = super::super::read::read(raw).unwrap();
        let g = Graph::load(&src).unwrap();
        let decode = |n: u32| -> Option<Vec<u8>> {
            let (data, rest) = super::super::write::decoded(&src, &g, n).ok()?;
            rest.is_empty().then_some(data)
        };
        untrusted_pages(&g, pages, &decode)
    }

    /// A page that draws a chain of `n` forms, the last with the font whose glyph is `proc_`; the
    /// first form also names itself (a loop).
    fn chain(n: u32, proc_: &str) -> Vec<u8> {
        use partridge_testkit::scrub::{file, s, v};
        let mut objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources << /XObject << /F 100 0 R >> >> >>"),
            ),
            (4, v("<< /Type /Font /Subtype /Type3 /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 5 0 R >> >>")),
            (5, s("", proc_.as_bytes())),
        ];
        for k in 0..n {
            let more = if k + 1 < n {
                format!("/XObject << /F {} 0 R /Self 100 0 R >>", 101 + k)
            } else {
                "/Font << /T3 4 0 R >>".to_string()
            };
            objs.push((
                100 + k,
                s(
                    &format!(
                        "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << {more} >>"
                    ),
                    b"",
                ),
            ));
        }
        file(&objs, "", false, &[])
    }

    #[test]
    fn resources_are_followed_through_loops_and_as_deep_as_the_limit() {
        let honest = "100 0 0 0 100 100 d1 0 0 100 100 re f";
        let liar = "100 0 0 0 100 100 d1 1000 1000 500 500 re f";
        // A loop is read once.
        assert!(untrusted(&chain(3, honest), &[0]).is_empty());
        assert_eq!(untrusted(&chain(3, liar), &[0]), vec![0]);
        // The font as deep as is followed, and one form deeper (a page that cannot be read in full).
        assert!(untrusted(&chain(6, honest), &[0]).is_empty());
        assert_eq!(untrusted(&chain(9, honest), &[0]), vec![0]);
    }

    #[test]
    fn the_fonts_a_page_can_draw_with_are_found_at_any_depth() {
        let liar = doc("100 0 0 0 100 100 d1 1000 1000 500 500 re f");
        assert_eq!(untrusted(&liar, &[0, 1, 2]), vec![0, 1]);
        assert_eq!(untrusted(&liar, &[2]), Vec::<u32>::new());
        assert_eq!(untrusted(&liar, &[7]), Vec::<u32>::new());
        let honest = doc("100 0 0 0 100 100 d1 0 0 100 100 re f");
        assert!(untrusted(&honest, &[0, 1, 2]).is_empty());
        // A glyph whose stream cannot be read.
        let broken = doc("100 0 0 0 100 100 d1 0 0 m 1 l f");
        assert_eq!(untrusted(&broken, &[0]), vec![0]);
        #[cfg(debug_assertions)]
        {
            trust_type3_for_tests(true);
            assert!(untrusted(&liar, &[0, 1]).is_empty());
            trust_type3_for_tests(false);
            assert_eq!(untrusted(&liar, &[0, 1]), vec![0, 1]);
        }
    }
}
