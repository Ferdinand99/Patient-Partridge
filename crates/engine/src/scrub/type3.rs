//! Type 3 glyphs whose box cannot be trusted. PDFium places the glyph of a Type 3 font by the box
//! its procedure declares with `d1` (only a glyph without a box, `d0`, is measured by what it
//! draws). A glyph that paints outside that box gives its text object bounds that do not hold what
//! it draws: a mark over the ink meets no object, so the ink would be covered by the box and stay
//! in the file. So every Type 3 font a page can draw with (in its resources and in those of what it
//! draws, at any depth, a font a graphics state sets included) has each of its glyphs measured by
//! what its procedure paints (paths, with the width of their strokes, images, and forms by what
//! they paint), in glyph space; a glyph that paints outside the box it declares, or that cannot be
//! measured (text inside a glyph, a shading, an operand a strict reader refuses, a stream that
//! cannot be read, more glyphs than are looked at), makes the page one whose bounds cannot be
//! trusted. A redaction refuses such a marked page (it can be made flat), and the self-check does
//! not call a region on it clean.
//!
//! What a glyph paints is measured with every clip and soft mask left out: the opaque x-ray behind
//! this rule cannot take them away (PDFium has no call for it), while another reader, or the
//! verifier, may draw the page without them. A form inside a glyph is measured by what it paints,
//! not by its box.
//!
//! The slack: ink may lie outside the declared box by at most a hundredth of the box along that
//! axis (the rounding of the numbers a producer writes), and by at most [`SLACK_POINTS`] on the
//! page at the largest size the page draws the font at, whichever is smaller. The size is read
//! from the content of the page (`Tf`, a graphics state's `/Font`, `Tz`, `Tm`, `cm`, forms,
//! tiling patterns and soft masks, at any depth). A font whose size cannot be told (written in
//! place in the resources, used where the walk does not reach, or a page whose content cannot be
//! read in full) gets no slack at all.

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
/// How far ink may lie outside the box a glyph declares, as a share of the box along that axis
/// (the rounding of the numbers a producer writes).
const SLACK: f64 = 0.01;
/// How far ink may lie outside the box a glyph declares on the page, in points, at the largest
/// size the page draws the font at (the x-ray takes out what lies within a point of a region, so
/// ink this close to the box of a glyph the mark does not meet stays out of the region).
pub(crate) const SLACK_POINTS: f64 = 0.5;
/// How deep forms nest inside a glyph before it is taken as unreadable.
const MAX_GLYPH_FORMS: usize = 8;
/// The most operators read for one glyph, its forms included; more cannot be measured.
const MAX_GLYPH_OPS: usize = 1_000_000;
/// The most operators read in the content of one page (its forms, patterns and soft masks
/// included) to find the sizes of its Type 3 fonts; past it, no font of the page gets a slack.
const MAX_PAGE_OPS: usize = 10_000_000;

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
    let mut judged: HashMap<(u32, [u64; 2]), bool> = HashMap::new();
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
pub(super) fn page_resources(g: &Graph, page: u32) -> Obj {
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

/// How many points of the page one unit of glyph space spans along each axis (`[x, y]`), at the
/// largest size a page draws a font at; infinite when it cannot be told (no slack then).
type Reach = [f64; 2];

const UNKNOWN: Reach = [f64::INFINITY, f64::INFINITY];

/// Whether every Type 3 font the page `page` (its object) can draw with has glyphs that can be
/// trusted. `judged` holds the fonts (by object and reach) judged already, `glyphs` the glyphs
/// measured.
fn page_trusted(
    g: &Graph,
    page: u32,
    decode: &dyn Fn(u32) -> Option<Vec<u8>>,
    judged: &mut HashMap<(u32, [u64; 2]), bool>,
    glyphs: &mut usize,
) -> bool {
    let mut fonts: Vec<(Option<u32>, Obj)> = Vec::new();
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
            fonts.push((number, d.clone()));
        }
        for key in ["XObject", "Pattern", "Font", "ExtGState"] {
            match g.get(d, key) {
                Obj::Dict(entries) => {
                    todo.extend(entries.iter().map(|(_, x)| (x.clone(), depth + 1)));
                }
                // The font a graphics state sets: `[font size]`.
                Obj::Array(items) if key == "Font" => {
                    todo.extend(items.iter().map(|x| (x.clone(), depth + 1)));
                }
                _ => {}
            }
        }
        for key in ["Resources", "SMask", "G"] {
            if let Some(x) = d.get(key) {
                todo.push((x.clone(), depth + 1));
            }
        }
    }
    if fonts.is_empty() {
        return true;
    }
    let reaches = sizes(g, page, decode);
    for (number, font) in fonts {
        let reach = match (number, &reaches) {
            (Some(n), Some(r)) => r.get(&n).copied().unwrap_or(UNKNOWN),
            _ => UNKNOWN,
        };
        let key = number.map(|n| (n, [reach[0].to_bits(), reach[1].to_bits()]));
        let fine = match key.and_then(|k| judged.get(&k).copied()) {
            Some(fine) => fine,
            None => {
                let fine = font_trusted(g, &font, decode, glyphs, reach);
                if let Some(k) = key {
                    judged.insert(k, fine);
                }
                fine
            }
        };
        if !fine {
            return false;
        }
    }
    true
}

/// The reach (see [`Reach`]) of each Type 3 font (by object) that the content of the page `page`
/// shows text with, the largest of its uses. `None` when the content cannot be read in full.
fn sizes(
    g: &Graph,
    page: u32,
    decode: &dyn Fn(u32) -> Option<Vec<u8>>,
) -> Option<HashMap<u32, Reach>> {
    let mut data = Vec::new();
    match g.objs[&page].value.get("Contents") {
        None | Some(Obj::Null) => {}
        Some(Obj::Ref(n)) if g.is_stream(*n) => data = decode(*n)?,
        Some(c) => {
            for part in g.resolve(c).array()? {
                let Obj::Ref(n) = part else { return None };
                data.extend_from_slice(&decode(*n)?);
                data.push(b'\n');
            }
        }
    }
    let mut walk = Uses {
        g,
        decode,
        reach: HashMap::new(),
        ops: 0,
        whole: true,
        memo: HashSet::new(),
    };
    let start = Text {
        ctm: IDENTITY,
        font: None,
        size: 0.0,
        scale: 1.0,
    };
    walk.stream(&data, &page_resources(g, page), start, 0);
    walk.whole.then_some(walk.reach)
}

/// The state of the content that the size of a glyph on the page depends on.
#[derive(Clone, Copy)]
struct Text {
    ctm: Matrix,
    /// The font selected (its object), when it is one written by reference.
    font: Option<u32>,
    size: f64,
    /// `Tz`, as a factor.
    scale: f64,
}

/// A stream walked, with the state it was walked in: its object, the matrix (without its move), the
/// font, the size and `Tz`.
type Walked = (u32, [u64; 4], Option<u32>, u64, u64);

/// The walk of a page's content that finds the sizes of its Type 3 fonts.
struct Uses<'a> {
    g: &'a Graph,
    decode: &'a dyn Fn(u32) -> Option<Vec<u8>>,
    reach: HashMap<u32, Reach>,
    ops: usize,
    /// Every part of the content was read.
    whole: bool,
    /// The streams walked already, with the state they were walked in.
    memo: HashSet<Walked>,
}

impl Uses<'_> {
    /// Walks the stream `n` (a form, a pattern, a soft mask's group) in the state `t`, once for
    /// each state.
    fn object(&mut self, n: u32, resources: &Obj, t: Text, depth: usize) {
        let key = (
            n,
            [
                t.ctm[0].to_bits(),
                t.ctm[1].to_bits(),
                t.ctm[2].to_bits(),
                t.ctm[3].to_bits(),
            ],
            t.font,
            t.size.to_bits(),
            t.scale.to_bits(),
        );
        if !self.memo.insert(key) {
            return;
        }
        if depth > MAX_DEPTH {
            self.whole = false;
            return;
        }
        let Some(data) = (self.decode)(n) else {
            self.whole = false;
            return;
        };
        self.stream(&data, resources, t, depth);
    }

    /// Walks the content `data` with the resources `resources`, starting in the state `t`.
    fn stream(&mut self, data: &[u8], resources: &Obj, start: Text, depth: usize) {
        let g = self.g;
        let resources = g.resolve(resources).clone();
        // The tiling patterns of the resources, in the space of this content.
        if let Obj::Dict(patterns) = g.get(&resources, "Pattern") {
            for (_, p) in patterns {
                let Obj::Ref(n) = p else { continue };
                let d = g.resolve(p);
                if g.get(d, "PatternType").int() != Some(1) || !g.is_stream(*n) {
                    continue;
                }
                let Some(m) = matrix(g, d) else {
                    self.whole = false;
                    continue;
                };
                let t = Text {
                    ctm: content::mul(&m, &start.ctm),
                    font: None,
                    size: 0.0,
                    scale: 1.0,
                };
                let res = g.get(d, "Resources").clone();
                self.object(*n, &res, t, depth + 1);
            }
        }
        let mut t = start;
        let mut saved: Vec<Text> = Vec::new();
        let mut tm = IDENTITY;
        content::for_each_op(data, &mut |op| {
            if !self.whole {
                return;
            }
            self.ops += 1;
            if op.bad || op.inline_unsure || self.ops > MAX_PAGE_OPS {
                self.whole = false;
                return;
            }
            let n = op.nums();
            match op.name {
                b"q" => saved.push(t),
                b"Q" => {
                    if let Some(s) = saved.pop() {
                        t = s;
                    }
                }
                b"cm" if n.len() == 6 => {
                    t.ctm = content::mul(&[n[0], n[1], n[2], n[3], n[4], n[5]], &t.ctm);
                }
                b"BT" => tm = IDENTITY,
                b"Tm" if n.len() == 6 => tm = [n[0], n[1], n[2], n[3], n[4], n[5]],
                b"Tz" => {
                    if let Some(z) = n.last() {
                        t.scale = *z / 100.0;
                    }
                }
                b"Tf" => {
                    t.font = op.name_arg().and_then(|name| {
                        let name = std::str::from_utf8(name).ok()?;
                        match g.get(&resources, "Font").get(name) {
                            Some(Obj::Ref(f)) => Some(*f),
                            _ => None,
                        }
                    });
                    if let Some(s) = n.last() {
                        t.size = *s;
                    }
                }
                b"gs" => {
                    let Some(name) = op.name_arg().and_then(|x| std::str::from_utf8(x).ok()) else {
                        return;
                    };
                    let gs = g.get(g.get(&resources, "ExtGState"), name);
                    if let Some(items) = g.get(gs, "Font").array() {
                        t.font = match items.first() {
                            Some(Obj::Ref(f)) => Some(*f),
                            _ => None,
                        };
                        if let Some(s) = items.get(1).and_then(|s| g.resolve(s).num()) {
                            t.size = s;
                        }
                    }
                    // A soft mask's group is drawn in the space the graphics state is set in.
                    let mask = g.get(gs, "SMask");
                    if let Some(group @ Obj::Ref(form)) = mask.get("G") {
                        let res = g.get(g.resolve(group), "Resources").clone();
                        let res = if res == Obj::Null {
                            resources.clone()
                        } else {
                            res
                        };
                        let inner = Text {
                            font: None,
                            size: 0.0,
                            scale: 1.0,
                            ..t
                        };
                        self.object(*form, &res, inner, depth + 1);
                    }
                }
                b"Tj" | b"TJ" | b"'" | b"\"" => self.shown(&t, &tm),
                b"Do" => {
                    let Some(name) = op.name_arg().and_then(|x| std::str::from_utf8(x).ok()) else {
                        return;
                    };
                    let Some(entry @ Obj::Ref(x)) = g.get(&resources, "XObject").get(name) else {
                        return;
                    };
                    let d = g.resolve(entry);
                    if g.get(d, "Subtype").name() != Some("Form") {
                        return;
                    }
                    let Some(m) = matrix(g, d) else {
                        self.whole = false;
                        return;
                    };
                    let res = g.get(d, "Resources").clone();
                    let res = if res == Obj::Null {
                        resources.clone()
                    } else {
                        res
                    };
                    let inner = Text {
                        ctm: content::mul(&m, &t.ctm),
                        ..t
                    };
                    self.object(*x, &res, inner, depth + 1);
                }
                _ => {}
            }
        });
    }

    /// Text shown in the state `t` with the text matrix `tm`: the reach of its font, if it is a
    /// Type 3 font.
    fn shown(&mut self, t: &Text, tm: &Matrix) {
        let Some(f) = t.font else { return };
        let Some(font) = self.g.objs.get(&f).map(|l| &l.value) else {
            return;
        };
        if self.g.get(font, "Subtype").name() != Some("Type3") {
            return;
        }
        let reach = match matrix_of(self.g, font, "FontMatrix") {
            Some(fm) => {
                let size: Matrix = [t.size * t.scale, 0.0, 0.0, t.size, 0.0, 0.0];
                let m = content::mul(&content::mul(&fm, &size), &content::mul(tm, &t.ctm));
                let r = [m[0].hypot(m[1]), m[2].hypot(m[3])];
                if r.iter().all(|v| v.is_finite()) {
                    r
                } else {
                    UNKNOWN
                }
            }
            None => UNKNOWN,
        };
        let e = self.reach.entry(f).or_insert([0.0, 0.0]);
        e[0] = e[0].max(reach[0]);
        e[1] = e[1].max(reach[1]);
    }
}

/// The `/Matrix` of a form or a pattern (the identity when it has none); `None` when it is not six
/// numbers.
fn matrix(g: &Graph, d: &Obj) -> Option<Matrix> {
    match g.get(d, "Matrix") {
        Obj::Null => Some(IDENTITY),
        _ => matrix_of(g, d, "Matrix"),
    }
}

/// The six numbers of the matrix under `key` of `d`.
fn matrix_of(g: &Graph, d: &Obj, key: &str) -> Option<Matrix> {
    let a = g.get(d, key).array()?;
    if a.len() != 6 {
        return None;
    }
    let mut m = [0f64; 6];
    for (i, x) in a.iter().enumerate() {
        m[i] = g.resolve(x).num().filter(|v| v.is_finite())?;
    }
    Some(m)
}

/// Whether every glyph of the Type 3 font `font` paints inside the box it declares, with the
/// slack the font's `reach` on the page allows.
fn font_trusted(
    g: &Graph,
    font: &Obj,
    decode: &dyn Fn(u32) -> Option<Vec<u8>>,
    glyphs: &mut usize,
    reach: Reach,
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
        if !glyph_trusted(g, &data, resources, decode, reach) {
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

/// The slack (in glyph units) of a box `side` units long along an axis where one unit spans
/// `reach` points on the page: a hundredth of the side, and at most [`SLACK_POINTS`] on the page.
fn slack(side: f64, reach: f64) -> f64 {
    let by_points = if reach > 0.0 {
        SLACK_POINTS / reach
    } else {
        f64::INFINITY
    };
    (SLACK * side).min(by_points)
}

/// Whether the glyph procedure `data` (with the font's `resources`) paints inside the box it
/// declares (or declares none), with the slack its `reach` allows: see the module.
fn glyph_trusted(
    g: &Graph,
    data: &[u8],
    resources: &Obj,
    decode: &dyn Fn(u32) -> Option<Vec<u8>>,
    reach: Reach,
) -> bool {
    match measure(g, data, resources, decode) {
        Some((Some(declared), Some(ink))) => {
            let sx = slack(declared[2] - declared[0], reach[0]);
            let sy = slack(declared[3] - declared[1], reach[1]);
            ink[0] >= declared[0] - sx
                && ink[1] >= declared[1] - sy
                && ink[2] <= declared[2] + sx
                && ink[3] <= declared[3] + sy
        }
        Some(_) => true,
        None => false,
    }
}

/// The box a glyph procedure declares (`d1` with a box that has an inside; PDFium measures any
/// other glyph by what it draws) and the box of what it paints, in glyph space, clips and soft
/// masks left out. `None` when it cannot be measured.
#[allow(clippy::type_complexity)]
fn measure(
    g: &Graph,
    data: &[u8],
    resources: &Obj,
    decode: &dyn Fn(u32) -> Option<Vec<u8>>,
) -> Option<(Option<[f64; 4]>, Option<[f64; 4]>)> {
    let mut m = Measure {
        g,
        decode,
        ink: None,
        declared: None,
        described: false,
        ops: 0,
    };
    let state = State {
        ctm: IDENTITY,
        width: 1.0,
        miter: 10.0,
        join: 0,
    };
    if !m.paint(data, resources, state, 0) {
        return None;
    }
    if m.ink.is_some_and(|b| b.iter().any(|v| !v.is_finite())) {
        return None;
    }
    Some((m.declared, m.ink))
}

/// The measure of one glyph: what it declares and what it paints so far.
struct Measure<'a> {
    g: &'a Graph,
    decode: &'a dyn Fn(u32) -> Option<Vec<u8>>,
    ink: Option<[f64; 4]>,
    declared: Option<[f64; 4]>,
    described: bool,
    ops: usize,
}

impl Measure<'_> {
    /// Reads the content `data` (the glyph's procedure at `depth` 0, else a form inside it) with
    /// `resources`, starting in `start`; `false` when it cannot be measured.
    fn paint(&mut self, data: &[u8], resources: &Obj, start: State, depth: usize) -> bool {
        let g = self.g;
        let mut state = start;
        let mut saved: Vec<State> = Vec::new();
        let mut path: Option<[f64; 4]> = None;
        // The current point of the path and where its subpath started, in glyph space.
        let mut current: Option<(f64, f64)> = None;
        let mut begin: Option<(f64, f64)> = None;
        let mut bad = false;
        content::for_each_op(data, &mut |op| {
            if bad {
                return;
            }
            self.ops += 1;
            if op.bad || op.inline_unsure || self.ops > MAX_GLYPH_OPS {
                bad = true;
                return;
            }
            let n = op.nums();
            let num = |i: usize| n.get(i).copied().filter(|v| v.is_finite());
            match op.name {
                b"d0" | b"d1" => {
                    // Only the glyph's own procedure declares, and only once.
                    if self.described || depth > 0 {
                        bad = true;
                        return;
                    }
                    self.described = true;
                    if op.name == b"d1" {
                        match (num(2), num(3), num(4), num(5)) {
                            (Some(x0), Some(y0), Some(x1), Some(y1)) => {
                                if x1 > x0 && y1 > y0 {
                                    self.declared = Some([x0, y0, x1, y1]);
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
                            begin = Some(p);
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
                        begin = Some(p);
                        current = Some(p);
                    }
                    _ => bad = true,
                },
                b"h" => current = begin,
                // A clip does not narrow what is measured (see the module).
                b"W" | b"W*" => {}
                b"n" => path = None,
                b"f" | b"F" | b"f*" => {
                    if let Some(p) = path.take() {
                        self.ink = join(self.ink, p);
                    }
                }
                b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                    if let Some(p) = path.take() {
                        // Half the width of the line, through the matrix at its longest, and as
                        // far as a mitred join or a square cap may reach.
                        let [a, b, c, d, ..] = state.ctm;
                        let stretch = (a * a + b * b + c * c + d * d).sqrt();
                        let reach = if state.join == 0 {
                            state.miter.max(std::f64::consts::SQRT_2)
                        } else {
                            std::f64::consts::SQRT_2
                        };
                        let e = state.width / 2.0 * reach * stretch;
                        self.ink = join(self.ink, [p[0] - e, p[1] - e, p[2] + e, p[3] + e]);
                    }
                }
                b"BI" => {
                    if op.inline.is_some() {
                        self.ink = join(self.ink, through(&state.ctm, [0.0, 0.0, 1.0, 1.0]));
                    } else {
                        bad = true;
                    }
                }
                b"Do" => {
                    let entry = op
                        .name_arg()
                        .and_then(|name| std::str::from_utf8(name).ok())
                        .and_then(|name| g.get(resources, "XObject").get(name));
                    let d = entry.map(|e| g.resolve(e));
                    match (entry, d) {
                        (Some(_), Some(d @ Obj::Dict(_)))
                            if g.get(d, "Subtype").name() == Some("Image") =>
                        {
                            self.ink = join(self.ink, through(&state.ctm, [0.0, 0.0, 1.0, 1.0]));
                        }
                        // A form is measured by what it paints, its box (a clip) left out.
                        (Some(Obj::Ref(x)), Some(d @ Obj::Dict(_)))
                            if g.get(d, "Subtype").name() == Some("Form") =>
                        {
                            let Some(m) = matrix(g, d) else {
                                bad = true;
                                return;
                            };
                            if depth >= MAX_GLYPH_FORMS || !g.is_stream(*x) {
                                bad = true;
                                return;
                            }
                            let Some(inner) = (self.decode)(*x) else {
                                bad = true;
                                return;
                            };
                            let own = g.get(d, "Resources");
                            let res = if *own == Obj::Null { resources } else { own };
                            let at = State {
                                ctm: content::mul(&m, &state.ctm),
                                ..state
                            };
                            if !self.paint(&inner, res, at, depth + 1) {
                                bad = true;
                            }
                        }
                        _ => bad = true,
                    }
                }
                // What a glyph's box cannot be told for: text, a shading, a marked-content point
                // of no paint aside.
                b"Tj" | b"TJ" | b"'" | b"\"" | b"sh" | b"PS" => bad = true,
                _ => {}
            }
        });
        !bad
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The trust of one glyph procedure at the reach of a font of 1 pt drawn with a matrix of a
    /// hundredth (so the slack is a hundredth of the box): see [`trusted_at`].
    fn trusted(proc_: &str) -> bool {
        trusted_at(proc_, [0.01, 0.01])
    }

    /// The trust and the measure of one glyph procedure at `reach`, with a form `/X` (box 0..50, moved by 10), a
    /// form `/Y` with a matrix of four numbers, a form `/Z` whose box is small but which paints
    /// 0..500 (clipped by its box and by a clip of its own), a form `/N` that draws `/X`, a form
    /// `/D` that declares a box, and an image `/I` in the font's resources, and the graphics states
    /// `/W` (line width 40) and `/T` (width 1, round joins, mitre limit 1).
    #[allow(clippy::type_complexity)]
    fn evaluated(
        proc_: &str,
        reach: Reach,
    ) -> (bool, Option<(Option<[f64; 4]>, Option<[f64; 4]>)>) {
        use partridge_testkit::scrub::{file, s, v};
        let objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Resources 4 0 R >>"),
            ),
            (
                4,
                v("<< /XObject << /X 5 0 R /Y 6 0 R /Z 7 0 R /N 8 0 R /D 9 0 R /P 10 0 R /S 11 0 R /R 12 0 R /I << /Subtype /Image >> >> /ExtGState << /W << /LW 40 >> /T << /LW 1 /LJ 1 /ML 1 >> >> >>"),
            ),
            (
                5,
                s("/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Matrix [1 0 0 1 10 10]", b"0 0 50 50 re f"),
            ),
            (
                6,
                s("/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Matrix [1 0 0 1]", b"0 0 50 50 re f"),
            ),
            (
                7,
                s("/Type /XObject /Subtype /Form /BBox [0 0 10 10]", b"0 0 10 10 re W n 0 0 500 500 re f"),
            ),
            (
                8,
                s("/Type /XObject /Subtype /Form /BBox [0 0 10 10] /Resources << /XObject << /X 5 0 R >> >>", b"/X Do"),
            ),
            (
                9,
                s("/Type /XObject /Subtype /Form /BBox [0 0 10 10]", b"100 0 0 0 100 100 d1"),
            ),
            // A PostScript XObject, a form that draws itself, a form without resources (it reads
            // the glyph's: `/X`).
            (10, s("/Type /XObject /Subtype /PS", b"")),
            (
                11,
                s("/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << /XObject << /S 11 0 R >> >>", b"/S Do"),
            ),
            (12, s("/Type /XObject /Subtype /Form /BBox [0 0 1 1]", b"/X Do")),
        ];
        let raw = file(&objs, "", false, &[]);
        let src = super::super::read::read(&raw).unwrap();
        let g = Graph::load(&src).unwrap();
        let decode = |n: u32| -> Option<Vec<u8>> {
            let (data, rest) = super::super::write::decoded(&src, &g, n).ok()?;
            rest.is_empty().then_some(data)
        };
        let res = g.objs[&4].value.clone();
        (
            glyph_trusted(&g, proc_.as_bytes(), &res, &decode, reach),
            measure(&g, proc_.as_bytes(), &res, &decode),
        )
    }

    /// The trust of one glyph procedure at `reach`: see [`evaluated`].
    fn trusted_at(proc_: &str, reach: Reach) -> bool {
        evaluated(proc_, reach).0
    }

    /// The box a glyph procedure paints (see [`evaluated`]); `None` when it cannot be measured.
    fn ink(proc_: &str) -> Option<[f64; 4]> {
        evaluated(proc_, UNKNOWN).1.and_then(|m| m.1)
    }

    #[test]
    fn the_measure_of_strokes_curves_forms_and_bad_operands_is_exact() {
        // A stroke through a matrix with every number set: half the width, times the square root
        // of 2 (round joins), times the matrix's stretch (its four numbers squared and added).
        let b = ink("100 0 0 0 100 100 d1 3 1 1 3 0 0 cm 1 j 2 w 10 1.5 m 20 1.5 l S").unwrap();
        let e = std::f64::consts::SQRT_2 * (9.0f64 + 1.0 + 1.0 + 9.0).sqrt();
        let (x0, y0): (f64, f64) = (3.0 * 10.0 + 1.5, 10.0 + 3.0 * 1.5);
        let (x1, y1): (f64, f64) = (3.0 * 20.0 + 1.5, 20.0 + 3.0 * 1.5);
        let want = [
            x0.min(x1) - e,
            y0.min(y1) - e,
            x0.max(x1) + e,
            y0.max(y1) + e,
        ];
        for k in 0..4 {
            assert!((b[k] - want[k]).abs() < 1e-9, "{b:?} {want:?}");
        }
        // `h` goes back to where the subpath started (`m`), and `v` starts its curve there.
        assert!(trusted(
            "100 0 0 0 70 70 d1 0 0 m 50 50 l h 100 100 50 50 v f"
        ));
        assert!(!trusted("100 0 0 0 100 100 d1 0 50 m 0 200 100 50 v f"));
        // `v` is not `y`: from (0, 0) with the control point (100, 0) to (50, 100), the curve whose
        // first control point is its start reaches x = 64 (at t = 0.8); read as `y` (the second
        // control point at its end) it would reach only 62.5.
        let b = ink("100 0 0 0 100 100 d1 0 0 m 100 0 50 100 v f").unwrap();
        assert!((b[2] - 64.0).abs() < 1e-9, "{b:?}");
        let b = ink("100 0 0 0 100 100 d1 0 0 m 100 0 50 100 50 100 c f").unwrap();
        assert!((b[2] - 62.5).abs() < 1e-9, "{b:?}");
        // An operand a strict reader refuses, or an inline image of doubtful end, in an operator
        // the measure does not otherwise read.
        assert!(!trusted("100 0 0 0 100 100 d1 1+0 0 Td 0 0 10 10 re f"));
        assert!(
            ink("100 0 0 0 100 100 d1 0 0 10 10 re f BI /W 1 /H 1 /BPC 8 /CS /G ID x").is_none()
        );
        // A form may declare no box, even when the glyph itself declares none.
        assert!(!trusted("/D Do"));
        // A PostScript XObject, a form that draws itself (as deep as forms are followed), and a
        // form without resources, which reads the glyph's.
        assert!(!trusted("100 0 0 0 100 100 d1 /P Do"));
        assert!(!trusted("100 0 0 0 100 100 d1 /S Do"));
        assert!(trusted("100 0 0 0 100 100 d1 /R Do"));
        assert_eq!(
            ink("100 0 0 0 100 100 d1 /R Do"),
            Some([10.0, 10.0, 60.0, 60.0])
        );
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
    fn the_slack_is_taken_on_each_side_along_its_own_axis() {
        // Below the box: a fill or a stroke 2 % below is refused, 0.5 % below is trusted.
        assert!(trusted("100 0 0 0 100 100 d1 0 -0.5 100 100.5 re f"));
        assert!(!trusted("100 0 0 0 100 100 d1 0 -2 100 102 re f"));
        assert!(!trusted("100 0 0 0 100 100 d1 0 -2 100 50 re f"));
        assert!(trusted("100 0 0 0 100 100 d1 1 j 0.5 w 10 0 m 90 0 l S"));
        assert!(!trusted("100 0 0 0 100 100 d1 1 j 2 w 10 0 m 90 0 l S"));
        assert!(!trusted("100 0 0 0 100 100 d1 1 j 2 w 10 100 m 90 100 l S"));
        assert!(!trusted("100 0 0 0 100 100 d1 1 j 2 w 0 10 m 0 90 l S"));
        assert!(!trusted("100 0 0 0 100 100 d1 1 j 2 w 100 10 m 100 90 l S"));
        // A box away from the origin: just inside the slack at the bottom, and just outside.
        assert!(trusted("100 0 50 50 150 150 d1 50 49.5 100 100 re f"));
        assert!(!trusted("100 0 50 50 150 150 d1 50 48.9 100 100 re f"));
        // A wide, thin box lends nothing of its long side to its short side: 50,000 x 100 units
        // has 500 across and 1 up and down (drawn small, so that half a point is more).
        let small = [0.0001, 0.0001];
        let wide = |ink: &str| trusted_at(&format!("50000 0 0 0 50000 100 d1 {ink} re f"), small);
        assert!(wide("0 0 50400 100"));
        assert!(!wide("0 0 50600 100"));
        assert!(wide("0 -0.9 100 100.9"));
        assert!(!wide("0 0 100 101.5"));
        assert!(!wide("0 -1.5 100 100"));
        assert!(!wide("1000 300 4000 280"));
        // The same box for a tall, narrow glyph.
        let tall = |ink: &str| trusted_at(&format!("100 0 0 0 100 50000 d1 {ink} re f"), small);
        assert!(tall("0 0 100 50400"));
        assert!(!tall("0 0 101.5 100"));
        assert!(!tall("-1.5 0 100 100"));
    }

    #[test]
    fn the_slack_is_at_most_half_a_point_on_the_page() {
        // One unit is a point on the page: a hundredth of the box (1) is more than half a point,
        // so half a point (0.5 units) is the slack, on every side.
        let at = |ink: &str| trusted_at(&format!("100 0 0 0 100 100 d1 {ink} re f"), [1.0, 1.0]);
        assert!(at("-0.4 -0.4 100.8 100.8"));
        assert!(!at("-0.6 0 100.6 100"));
        assert!(!at("0 -0.6 100 100.6"));
        assert!(!at("0 0 100.6 100"));
        assert!(!at("0 0 100 100.6"));
        // Each axis by its own reach: wide on the page across, narrow up.
        let x = |ink: &str| trusted_at(&format!("100 0 0 0 100 100 d1 {ink} re f"), [10.0, 0.01]);
        assert!(x("0 -0.9 100.04 100.9"));
        assert!(!x("0 0 100.06 100"));
        // A size that cannot be told: no slack at all; a size of nothing: the hundredth.
        let unknown = |ink: &str| trusted_at(&format!("100 0 0 0 100 100 d1 {ink} re f"), UNKNOWN);
        assert!(unknown("0 0 100 100"));
        assert!(!unknown("0 0 100.01 100"));
        assert!(!unknown("0 -0.01 100 100"));
        assert!(trusted_at(
            "100 0 0 0 100 100 d1 0 0 100.9 100 re f",
            [0.0, 0.0]
        ));
        assert_eq!(slack(100.0, 0.0), 1.0);
        assert_eq!(slack(100.0, 1.0), 0.5);
        assert_eq!(slack(100.0, 0.1), 1.0);
    }

    #[test]
    fn a_form_inside_a_glyph_is_measured_by_what_it_paints() {
        // Its box is a clip, and clips are left out: a form that paints past its box is outside.
        assert!(!trusted("100 0 0 0 100 100 d1 /Z Do"));
        assert!(trusted("100 0 0 0 100 100 d1 0.1 0 0 0.1 0 0 cm /Z Do"));
        // A form inside a form, with its own resources.
        assert!(trusted("100 0 0 0 100 100 d1 /N Do"));
        assert!(!trusted("100 0 0 0 100 100 d1 1 0 0 1 50 0 cm /N Do"));
        // A form may not declare a box.
        assert!(!trusted("100 0 0 0 100 100 d1 /D Do"));
        // A clip of the glyph itself does not narrow what it paints either.
        assert!(!trusted(
            "100 0 0 0 100 100 d1 0 0 100 100 re W n 0 0 500 500 re f"
        ));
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

    /// References to objects the file does not have (found by the fuzzing of `redact_apply`: a
    /// glyph procedure that is not there panicked in the decoding of streams).
    #[test]
    fn objects_the_file_does_not_have_are_not_read() {
        use partridge_testkit::scrub::{file, s, v};
        let page = |procs: &str| {
            file(
                &[
                    (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
                    (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
                    (
                        3,
                        v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Contents [6 0 R 99 0 R] /Resources << /Font << /T3 4 0 R >> /ExtGState << /GM << /SMask << /S /Luminosity /G 98 0 R >> >> >> >> >>"),
                    ),
                    (
                        4,
                        v(&format!("<< /Type /Font /Subtype /Type3 /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << {procs} >> >>")),
                    ),
                    (5, s("", b"100 0 0 0 100 100 d1 0 0 100 100 re f")),
                    (6, s("", b"q /GM gs Q BT /T3 1 Tf (a) Tj ET")),
                ],
                "",
                false,
                &[],
            )
        };
        // A part of the content and a soft mask's group that are not there: the size cannot be
        // told (no slack), and the glyph that paints inside its box is trusted.
        assert!(untrusted(&page("/a 5 0 R"), &[0]).is_empty());
        // A glyph procedure that is not there cannot be measured: the page cannot be trusted.
        assert_eq!(untrusted(&page("/a 5 0 R /b 97 0 R"), &[0]), vec![0]);
    }

    /// A page that draws `content` with `/Resources` `res`, where the Type 3 font is object 20
    /// (FontMatrix a thousandth, one glyph `proc_`); objects 22.. are graphics states, a form, a
    /// pattern and a soft mask's group that draw with the font.
    fn sized(content: &str, res: &str, proc_: &str) -> Vec<u8> {
        sized_with(content, res, proc_, "/Contents 5 0 R")
    }

    /// [`sized`], with the page's `/Contents` entry `contents`.
    fn sized_with(content: &str, res: &str, proc_: &str, contents: &str) -> Vec<u8> {
        use partridge_testkit::scrub::{file, s, v};
        let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 21 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] >>";
        let objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << {res} >> {contents} >>")),
            ),
            (5, s("", content.as_bytes())),
            (20, v(font)),
            (21, s("", proc_.as_bytes())),
            (22, v("<< /Type /ExtGState /Font [20 0 R 200] >>")),
            (23, v("<< /Type /ExtGState /SMask << /S /Luminosity /G 26 0 R >> >>")),
            (
                24,
                s("/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Matrix [2 0 0 2 0 0] /Resources << /Font << /T3 20 0 R >> >>", b"BT /T3 100 Tf (a) Tj ET"),
            ),
            (
                25,
                s("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Matrix [2 0 0 2 0 0] /Resources << /Font << /T3 20 0 R >> >>", b"BT /T3 100 Tf (a) Tj ET"),
            ),
            (
                26,
                s("/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Group << /S /Transparency >> /Resources << /Font << /T3 20 0 R >> >>", b"BT /T3 200 Tf (a) Tj ET"),
            ),
            (27, v(font)),
            // The same at 100 pt (and the identity): a use the walk must find to give the slack.
            (28, v("<< /Type /ExtGState /Font [20 0 R 100] >>")),
            (
                29,
                s("/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Resources << /Font << /T3 20 0 R >> >>", b"BT /T3 100 Tf (a) Tj ET"),
            ),
            (
                30,
                s("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources << /Font << /T3 20 0 R >> >>", b"BT /T3 100 Tf (a) Tj ET"),
            ),
            (31, v("<< /Type /ExtGState /SMask << /S /Luminosity /G 32 0 R >> >>")),
            (
                32,
                s("/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Group << /S /Transparency >>", b"BT /T3 100 Tf (a) Tj ET"),
            ),
            // A form without resources of its own (it reads the page's).
            (
                33,
                s("/Type /XObject /Subtype /Form /BBox [0 0 400 400]", b"BT /T3 100 Tf (a) Tj ET"),
            ),
            // A soft mask's group that shows text with no font of its own.
            (34, v("<< /Type /ExtGState /SMask << /S /Luminosity /G 35 0 R >> >>")),
            (
                35,
                s("/Type /XObject /Subtype /Form /BBox [0 0 400 400] /Group << /S /Transparency >>", b"BT (a) Tj ET"),
            ),
            // The contents as an array written by reference, and a pattern that is no stream.
            (36, v("[5 0 R]")),
            (37, v("<< /PatternType 1 >>")),
            // A shading pattern.
            (38, v("<< /PatternType 2 /Shading << /ShadingType 2 >> >>")),
        ];
        file(&objs, "", false, &[])
    }

    /// A page that draws a chain of `n` forms (objects 100..), each drawing the next, the last
    /// showing the glyph at 100 pt. The forms have no resources of their own: every name is in the
    /// page's resources, so the walk of the resources stays shallow while the content nests.
    fn chained(n: u32, proc_: &str) -> Vec<u8> {
        use partridge_testkit::scrub::{file, s, v};
        let names: Vec<String> = (0..n).map(|k| format!("/F{k} {} 0 R", 100 + k)).collect();
        let mut objs = vec![
            (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
            (2, v("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")),
            (
                3,
                v(&format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /T3 20 0 R >> /XObject << {} >> >> /Contents 5 0 R >>", names.join(" "))),
            ),
            (5, s("", b"/F0 Do")),
            (20, v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 21 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] >>")),
            (21, s("", proc_.as_bytes())),
        ];
        for k in 0..n {
            let data = if k + 1 < n {
                format!("/F{} Do", k + 1)
            } else {
                "BT /T3 100 Tf (a) Tj ET".to_string()
            };
            objs.push((
                100 + k,
                s(
                    "/Type /XObject /Subtype /Form /BBox [0 0 400 400]",
                    data.as_bytes(),
                ),
            ));
        }
        file(&objs, "", false, &[])
    }

    #[test]
    fn every_use_the_walk_follows_gives_the_font_its_size() {
        // 4 units out at 100 pt is within half a point: trusted only when the walk finds the use.
        let up = "1000 0 0 0 1000 1000 d1 0 0 1000 1004 re f";
        let across = "1000 0 0 0 1000 1000 d1 0 0 1004 1000 re f";
        let font = "/Font << /T3 20 0 R >>";
        let judge = |content: &str, res: &str, proc_: &str| {
            untrusted(&sized(content, res, proc_), &[0]).is_empty()
        };
        // A text object starts with the identity matrix again.
        assert!(judge(
            "BT 2 0 0 2 0 0 Tm ET BT /T3 100 Tf (a) Tj ET",
            font,
            up
        ));
        // A form, a tiling pattern, a soft mask's group, a graphics state's font, at 100 pt.
        assert!(judge("/Fm Do", "/XObject << /Fm 29 0 R >>", up));
        assert!(judge("", "/Pattern << /P 30 0 R >>", up));
        assert!(judge(
            "q /GM gs Q",
            "/ExtGState << /GM 31 0 R >> /Font << /T3 20 0 R >>",
            up
        ));
        assert!(judge(
            "q /GF gs BT (a) Tj ET Q",
            "/ExtGState << /GF 28 0 R >>",
            up
        ));
        // A form without resources reads those it is drawn with (the group of `/GM` above has
        // none either).
        assert!(judge(
            "/Fm Do",
            "/XObject << /Fm 33 0 R >> /Font << /T3 20 0 R >>",
            up
        ));
        // The font of a soft mask's group is its own: the 200 pt set outside does not reach it.
        assert!(judge(
            "BT /T3 100 Tf (a) Tj ET /T3 200 Tf 300 Tz q /GN gs Q",
            "/ExtGState << /GN 34 0 R >> /Font << /T3 20 0 R >>",
            up
        ));
        // A graphics state's font replaces the one set before.
        assert!(!judge(
            "BT /T3 100 Tf (a) Tj ET q /GF gs BT (a) Tj ET Q",
            &format!("{font} /ExtGState << /GF 22 0 R >>"),
            up
        ));
        // `Tz` is a percentage: 50 halves the width (at 200 pt, a unit across is 0.1 pt).
        assert!(judge("BT /T3 200 Tf 50 Tz (a) Tj ET", font, across));
        assert!(!judge("BT /T3 200 Tf 50 Tz (a) Tj ET", font, up));
        // A matrix of too few numbers is left out, as a reader leaves it out.
        assert!(judge("BT /T3 100 Tf 2 0 0 2 Tm (a) Tj ET", font, up));
        assert!(judge("2 0 0 2 cm BT /T3 100 Tf (a) Tj ET", font, up));
        // An operand a strict reader refuses: the content cannot be read in full.
        assert!(!judge("BT /T3 100 Tf 1+0 0 Td (a) Tj ET", font, up));
        // Contents written as an array by reference; a pattern that is no stream and a shading
        // pattern are passed over.
        let raw = sized_with("BT /T3 100 Tf (a) Tj ET", font, up, "/Contents 36 0 R");
        assert!(untrusted(&raw, &[0]).is_empty());
        assert!(judge(
            "BT /T3 100 Tf (a) Tj ET",
            "/Font << /T3 20 0 R >> /Pattern << /P 37 0 R /S 38 0 R >>",
            up
        ));
        // Forms as deep as the walk follows, and one deeper (no size can be told).
        assert!(untrusted(&chained(16, up), &[0]).is_empty());
        assert!(!untrusted(&chained(17, up), &[0]).is_empty());
    }

    #[test]
    fn the_size_of_a_type3_font_is_read_from_where_the_page_draws_it() {
        // The glyph paints 4 units above its box of 1,000 (a hundredth is 10): at 100 pt a unit is
        // 0.1 pt and half a point is 5 units (trusted); at 200 pt it is 2.5 units (not).
        let up = "1000 0 0 0 1000 1000 d1 0 0 1000 1004 re f";
        let across = "1000 0 0 0 1000 1000 d1 0 0 1004 1000 re f";
        let font = "/Font << /T3 20 0 R >>";
        let judge = |content: &str, res: &str, proc_: &str| {
            untrusted(&sized(content, res, proc_), &[0]).is_empty()
        };
        assert!(judge("BT /T3 100 Tf (a) Tj ET", font, up));
        assert!(!judge("BT /T3 200 Tf (a) Tj ET", font, up));
        assert!(!judge(
            "BT /T3 100 Tf [(a) 10 (a)] TJ /T3 200 Tf (a) ' ET",
            font,
            up
        ));
        // The text matrix and the matrix of the page grow it; a matrix set back by `Q` does not.
        assert!(!judge("BT /T3 100 Tf 2 0 0 2 0 0 Tm (a) Tj ET", font, up));
        assert!(!judge("2 0 0 2 0 0 cm BT /T3 100 Tf (a) Tj ET", font, up));
        assert!(judge(
            "q 2 0 0 2 0 0 cm Q BT /T3 100 Tf (a) Tj ET",
            font,
            up
        ));
        assert!(judge(
            "q BT /T3 200 Tf ET Q BT /T3 100 Tf (a) Tj ET",
            font,
            up
        ));
        // `Tz` stretches across only.
        assert!(judge("BT /T3 100 Tf 200 Tz (a) Tj ET", font, up));
        assert!(!judge("BT /T3 100 Tf 200 Tz (a) Tj ET", font, across));
        assert!(judge("BT /T3 100 Tf (a) Tj ET", font, across));
        // A graphics state's /Font (200 pt).
        assert!(!judge(
            "q /GF gs BT (a) Tj ET Q",
            &format!("{font} /ExtGState << /GF 22 0 R >>"),
            up
        ));
        assert!(!judge(
            "q /GF gs BT (a) Tj ET Q",
            "/ExtGState << /GF 22 0 R >>",
            up
        ));
        // A form drawn at twice the size, a tiling pattern at twice the size, a soft mask's group.
        assert!(!judge("/Fm Do", "/XObject << /Fm 24 0 R >>", up));
        assert!(!judge("", "/Pattern << /P 25 0 R >>", up));
        assert!(!judge("q /GM gs Q", "/ExtGState << /GM 23 0 R >>", up));
        // A font the page does not draw with has no size that can be told: no slack.
        assert!(!judge("", font, up));
        assert!(judge(
            "",
            font,
            "1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f"
        ));
        // Nor a font written in place, or a page whose content cannot be read.
        assert!(!judge("BT /T3 100 Tf (a) Tj ET", "/Font << /T3 << /Subtype /Type3 /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 21 0 R >> >> >>", up));
        assert!(!judge("BT /T3 100 Tf (a) Tj ( ET", font, up));
        // A size of nothing: the hundredth alone.
        assert!(judge("BT /T3 0 Tf (a) Tj ET", font, up));
        // Two fonts with the same glyphs are each judged at their own size.
        let two = "/Font << /T3 20 0 R /T4 27 0 R >>";
        assert!(!judge("BT /T3 100 Tf (a) Tj /T4 200 Tf (a) Tj ET", two, up));
        assert!(judge("BT /T3 100 Tf (a) Tj /T4 100 Tf (a) Tj ET", two, up));
    }
}
