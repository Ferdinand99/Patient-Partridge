//! Reading the text of a content stream the way a viewer does: the strings that `Tj TJ ' "` show
//! are turned into characters through the font that `Tf` selected (a `ToUnicode` map, the encoding
//! of a simple font, `/Differences`). This runs on every content stream of the file, drawn or not:
//! the streams of forms that no page draws, of hidden optional content, of annotations, of objects
//! that nothing refers to, and of old revisions.
//!
//! Where the resources of a stream are not known (an object nothing refers to), every font that
//! has the resource name is tried, and if there is none, every font of the file.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use crate::content::{for_each_op, mul, shown, Matrix, Op, ShownItem, IDENTITY, WORD_SPACE};
use crate::fold;
use crate::fonts::{self, Mapper, Metrics, GAP};
use crate::pdfobj::{Doc, Entry, Obj};

/// A piece of the text of a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Show {
        font: String,
        bytes: Vec<u8>,
    },
    /// A word space, a new line or the end of a text object.
    Sep,
    /// The text position moved (a new text object, `Td`, `TD`, `T*`, `Tm`, `'`, `"`, or a `TJ`
    /// offset that kerns back by more than the run before it is wide): where the next string
    /// starts on the page, after the matrix of the page, and the size of the text. Hundredths of a
    /// point. `dx` and `dy` are the direction in which the text runs on the page (a unit vector, in
    /// thousandths): `(1000, 0)` for text that is not turned.
    Pos {
        x: i64,
        y: i64,
        size: i64,
        dx: i64,
        dy: i64,
    },
    /// The glyphs of the string after this may be drawn in an order that is not known: a font
    /// whose widths are not known (a vertical or non-Identity composite font), with a character
    /// spacing that moves the pen back. Neither the order of the stream nor an estimated order of
    /// the page can be trusted, so the text is "could not check".
    Unordered {
        font: String,
    },
    /// Where the pen is after the string before: the end of the run so far on the page (after the
    /// matrix of the page), in hundredths of a point; `sure`: the widths of the font are known (else
    /// the place is a lower bound).
    Pen {
        x: i64,
        y: i64,
        sure: bool,
    },
}

/// The graphics state that the text position depends on.
#[derive(Clone)]
struct TextState {
    ctm: Matrix,
    font: String,
    size: f64,
    leading: f64,
    /// The horizontal scale (`Tz`), as a factor.
    scale: f64,
    /// `Tc` and `Tw`, in text space.
    char_space: f64,
    word_space: f64,
}

/// What a glyph is at least wide, in em, where the widths of a font are not known (see
/// [`fonts::GLYPH_MIN`]).
const GLYPH_MIN: f64 = fonts::GLYPH_MIN;

/// A `TJ` offset at or below this (a move forward of one em or more) ends a run: it is wider than
/// any word space (pdfTeX and others space words with offsets of 0.1 to 0.5 em), the gap to the
/// next cell of a table row drawn as one `TJ`. (Cutting at every word space would make each word a
/// segment, and any two words on two lines a phrase.)
pub const CELL_GAP: f64 = -1000.0;

fn hundredths(v: f64) -> i64 {
    if v.is_finite() {
        (v * 100.0).round().clamp(-1e15, 1e15) as i64
    } else {
        0
    }
}

fn thousandths(v: f64) -> i64 {
    if v.is_finite() {
        (v * 1000.0).round().clamp(-1e6, 1e6) as i64
    } else {
        0
    }
}

/// The strings that a content stream shows, with the font that was selected for each, and where
/// each run of text starts on the page. The widths of the fonts are not known here: see
/// [`pieces_in`].
pub fn pieces(data: &[u8]) -> Vec<Piece> {
    pieces_with(data, &mut |_| None)
}

/// [`pieces`] of a stream of `doc` (whose object is `entry`), placed with the real advances of its
/// fonts where they are known (`/Widths`, `/W`, `Tc`, `Tw`, `Tz`, the offsets of `TJ`), as
/// Poppler places them: a glyph drawn to the left of the one before starts a run of its own, so
/// that the order of the page is read as well as the order of the stream.
pub fn pieces_in(doc: &Doc, res: &Resolver, entry: Option<&Entry>, data: &[u8]) -> Vec<Piece> {
    let mut cache: HashMap<String, Option<Metrics>> = HashMap::new();
    pieces_with(data, &mut |font| {
        cache
            .entry(font.to_owned())
            .or_insert_with(|| res.metrics_for(doc, entry, font))
            .clone()
    })
}

fn pieces_with(data: &[u8], metrics: &mut dyn FnMut(&str) -> Option<Metrics>) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut gs = TextState {
        ctm: IDENTITY,
        font: String::new(),
        size: 0.0,
        leading: 0.0,
        scale: 1.0,
        char_space: 0.0,
        word_space: 0.0,
    };
    let mut stack: Vec<TextState> = Vec::new();
    let (mut tm, mut tlm) = (IDENTITY, IDENTITY);
    // How far the position has moved along the line since the matrix was set (estimated, in text
    // space), and how wide the run since the last position is at least.
    let (mut adv, mut run) = (0.0f64, 0.0f64);
    let at = |tm: &Matrix, adv: f64, gs: &TextState| -> Piece {
        let m = mul(&mul(&[1.0, 0.0, 0.0, 1.0, adv, 0.0], tm), &gs.ctm);
        let scale = (m[0] * m[3] - m[1] * m[2]).abs().sqrt();
        let len = m[0].hypot(m[1]);
        let (dx, dy) = if len > 1e-9 {
            (m[0] / len, m[1] / len)
        } else {
            (1.0, 0.0)
        };
        Piece::Pos {
            x: hundredths(m[4]),
            y: hundredths(m[5]),
            size: hundredths(gs.size.abs() * scale),
            dx: thousandths(dx),
            dy: thousandths(dy),
        }
    };
    let pen = |tm: &Matrix, adv: f64, gs: &TextState, sure: bool| -> Piece {
        let m = mul(&mul(&[1.0, 0.0, 0.0, 1.0, adv, 0.0], tm), &gs.ctm);
        Piece::Pen {
            x: hundredths(m[4]),
            y: hundredths(m[5]),
            sure,
        }
    };
    for_each_op(data, &mut |op: &Op| match op.name {
        b"q" => stack.push(gs.clone()),
        b"Q" => {
            if let Some(s) = stack.pop() {
                gs = s;
            }
        }
        b"cm" => {
            let n = op.nums();
            if n.len() == 6 {
                gs.ctm = mul(&[n[0], n[1], n[2], n[3], n[4], n[5]], &gs.ctm);
            }
        }
        b"Tf" => {
            if let Some(n) = op.name_arg() {
                gs.font = n.iter().map(|b| char::from(*b)).collect();
            }
            if let Some(s) = op.nums().last() {
                gs.size = *s;
            }
        }
        b"TL" => {
            if let Some(l) = op.nums().last() {
                gs.leading = *l;
            }
        }
        b"Tz" => {
            if let Some(z) = op.nums().last() {
                gs.scale = *z / 100.0;
            }
        }
        b"Tc" => {
            if let Some(c) = op.nums().last() {
                gs.char_space = *c;
            }
        }
        b"Tw" => {
            if let Some(w) = op.nums().last() {
                gs.word_space = *w;
            }
        }
        b"BT" => {
            tm = IDENTITY;
            tlm = IDENTITY;
            (adv, run) = (0.0, 0.0);
            out.push(Piece::Sep);
            out.push(at(&tm, adv, &gs));
        }
        b"ET" => out.push(Piece::Sep),
        b"Tm" => {
            let n = op.nums();
            if n.len() == 6 {
                tlm = [n[0], n[1], n[2], n[3], n[4], n[5]];
                tm = tlm;
            }
            (adv, run) = (0.0, 0.0);
            out.push(Piece::Sep);
            out.push(at(&tm, adv, &gs));
        }
        b"Td" | b"TD" | b"T*" => {
            let n = op.nums();
            let (tx, ty) = match op.name {
                b"T*" => (0.0, -gs.leading),
                _ if n.len() == 2 => (n[0], n[1]),
                _ => (0.0, 0.0),
            };
            if op.name == b"TD" {
                gs.leading = -ty;
            }
            tlm = mul(&[1.0, 0.0, 0.0, 1.0, tx, ty], &tlm);
            tm = tlm;
            (adv, run) = (0.0, 0.0);
            out.push(Piece::Sep);
            out.push(at(&tm, adv, &gs));
        }
        _ => {
            if let Some(items) = shown(op) {
                // `"` sets the word and the character spacing; `'` and `"` move to the next line
                // first.
                if op.name == b"\"" {
                    let n = op.nums();
                    if n.len() >= 2 {
                        gs.word_space = n[0];
                        gs.char_space = n[1];
                    }
                }
                if matches!(op.name, b"'" | b"\"") {
                    tlm = mul(&[1.0, 0.0, 0.0, 1.0, 0.0, -gs.leading], &tlm);
                    tm = tlm;
                    (adv, run) = (0.0, 0.0);
                    out.push(Piece::Sep);
                    out.push(at(&tm, adv, &gs));
                }
                out.push(Piece::Sep);
                let unit = gs.size.abs() * gs.scale;
                let font_metrics = metrics(&gs.font);
                for it in items {
                    match it {
                        ShownItem::Str(bytes) => match &font_metrics {
                            Some(m) => {
                                let glyphs = m.glyphs(&bytes);
                                let advances: Vec<f64> = glyphs
                                    .iter()
                                    .map(|g| {
                                        let word = if m.simple && g.len == 1 && g.code == 32 {
                                            gs.word_space
                                        } else {
                                            0.0
                                        };
                                        (g.advance * gs.size + gs.char_space + word) * gs.scale
                                    })
                                    .collect();
                                if advances.iter().all(|a| *a * gs.size.signum() >= 0.0) {
                                    let total: f64 = advances.iter().sum();
                                    adv += total;
                                    run += total * gs.size.signum();
                                    out.push(Piece::Show {
                                        font: gs.font.clone(),
                                        bytes,
                                    });
                                    out.push(pen(&tm, adv, &gs, !m.estimated()));
                                } else {
                                    // The pen moves back inside the string: each glyph is a run
                                    // of its own, at its own place.
                                    let mut pos = 0;
                                    for (g, a) in glyphs.iter().zip(&advances) {
                                        out.push(Piece::Sep);
                                        out.push(at(&tm, adv, &gs));
                                        out.push(Piece::Show {
                                            font: gs.font.clone(),
                                            bytes: bytes[pos..pos + g.len].to_vec(),
                                        });
                                        adv += a;
                                        pos += g.len;
                                        out.push(pen(&tm, adv, &gs, !m.estimated()));
                                    }
                                    // What comes next starts where the pen is now, which may
                                    // be far to the left of the last glyph: a run of its own.
                                    out.push(Piece::Sep);
                                    out.push(at(&tm, adv, &gs));
                                    run = 0.0;
                                }
                            }
                            None => {
                                // The widths and the code lengths are not known, so the place
                                // of each glyph is not known either. Anything that may move
                                // the pen back or turn the order of the glyphs around leaves
                                // no order that can be trusted: a negative character spacing,
                                // a negative (or zero) horizontal scale, a negative word
                                // spacing on a byte 32 (which may be a one-byte code 32,
                                // the code `Tw` widens), and a kern back (below).
                                let back = gs.char_space * gs.size.signum() < 0.0
                                    || gs.scale <= 0.0
                                    || gs.word_space * gs.size.signum() < 0.0
                                        && bytes.contains(&b' ');
                                if back {
                                    out.push(Piece::Unordered {
                                        font: gs.font.clone(),
                                    });
                                }
                                let n = bytes.len() as f64;
                                adv += n * (GLYPH_MIN * gs.size + gs.char_space) * gs.scale;
                                run += n * GLYPH_MIN * unit;
                                out.push(Piece::Show {
                                    font: gs.font.clone(),
                                    bytes,
                                });
                                out.push(pen(&tm, adv, &gs, false));
                            }
                        },
                        ShownItem::Kern(k) => {
                            if k <= WORD_SPACE {
                                out.push(Piece::Sep);
                            }
                            // A move forward of a cell's width or more (a table row drawn as one
                            // `TJ`, its big kerns jumping to the next cell): what follows is a run
                            // of its own, so that a phrase may run from the end of one cell to the
                            // start of a cell on another line.
                            if k <= CELL_GAP && gs.scale > 0.0 {
                                adv -= k / 1000.0 * gs.size * gs.scale;
                                out.push(Piece::Sep);
                                out.push(at(&tm, adv, &gs));
                                run = 0.0;
                                continue;
                            }
                            // A positive offset moves the text position back. Back by more than
                            // the run so far is wide: what follows is drawn before it, to the
                            // left, and is a run of its own.
                            let back = k / 1000.0 * gs.size * gs.scale;
                            if font_metrics.is_none() && back * gs.size.signum() > 0.0 {
                                // A kern back in a font whose widths are not known: whether
                                // it puts the next glyph left of the last one is not known.
                                out.push(Piece::Unordered {
                                    font: gs.font.clone(),
                                });
                            }
                            adv -= back;
                            if back * gs.size.signum() > run {
                                out.push(Piece::Sep);
                                out.push(at(&tm, adv, &gs));
                                run = 0.0;
                            } else {
                                run = (run - back * gs.size.signum()).max(0.0);
                            }
                        }
                    }
                }
            }
        }
    });
    out
}

/// A run of text that starts at one place on the page.
struct Group {
    x: i64,
    y: i64,
    size: i64,
    /// The direction of the text on the page (thousandths of a unit vector).
    dir: (i64, i64),
    /// Where the run ends (where the pen is after its last string), when the widths of its fonts
    /// are known.
    end: Option<(i64, i64)>,
    text: Vec<char>,
    /// `starts[i]`: `text[i]` is the first character of a glyph (or a space). As long as `text`, or
    /// empty (every character a glyph of its own).
    starts: Vec<bool>,
}

impl Group {
    /// The place of the group, without its text.
    fn place(&self) -> Group {
        Group {
            x: self.x,
            y: self.y,
            size: self.size,
            dir: self.dir,
            end: self.end,
            text: Vec::new(),
            starts: Vec::new(),
        }
    }
}

fn push_space(text: &mut Vec<char>) {
    if text.last().is_some_and(|c| *c != ' ') {
        text.push(' ');
    }
}

/// [`push_space`] with the starts of the glyphs kept alongside.
fn push_space_marked(text: &mut Vec<char>, starts: &mut Vec<bool>) {
    starts.resize(text.len(), true);
    if text.last().is_some_and(|c| *c != ' ') {
        text.push(' ');
        starts.push(true);
    }
}

/// What a reading does to a text (with the starts of its glyphs): the text as it is, its
/// right-to-left stretches turned around, its spacing accents joined to a letter.
type Post<'a> = &'a dyn Fn(&[char], &[bool]) -> Vec<char>;

/// The text of the groups `idx` joined with a space, through `post`.
fn joined(groups: &[&Group], idx: &[usize], post: Post) -> Vec<char> {
    let (mut text, mut starts) = (Vec::new(), Vec::new());
    for &i in idx {
        push_space_marked(&mut text, &mut starts);
        let g = groups[i];
        text.extend(g.text.iter().copied());
        starts.extend((0..g.text.len()).map(|j| g.starts.get(j).copied().unwrap_or(true)));
    }
    post(&text, &starts)
}

/// The text as it is.
fn as_is(text: &[char], _: &[bool]) -> Vec<char> {
    text.to_vec()
}

/// The runs of text in the order a reader sees them, line by line: by line from the top (runs whose
/// starts are less than a third of a line apart are on one line), and by position along the line.
/// Runs that are turned the same way have lines of their own, along their own direction, so that
/// text that is turned is read along its own lines. The groups of one direction come in the order
/// of the first run of each.
fn lines(groups: &[Group]) -> Vec<Vec<usize>> {
    let mut buckets: Vec<((i64, i64), Vec<usize>)> = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        // Directions within a tenth of a unit are the same.
        let key = (
            (g.dir.0 + 50).div_euclid(100),
            (g.dir.1 + 50).div_euclid(100),
        );
        match buckets.iter_mut().find(|b| b.0 == key) {
            Some(b) => b.1.push(i),
            None => buckets.push((key, vec![i])),
        }
    }
    let mut order = Vec::with_capacity(groups.len());
    for (_, members) in &buckets {
        let (dx, dy) = match groups[members[0]].dir {
            (0, 0) => (1000, 0),
            d => d,
        };
        // Along the line, and across it (from the top for text that is not turned), in the same
        // units as the positions times a thousand.
        let along = |g: &Group| g.x * dx + g.y * dy;
        let across = |g: &Group| g.x * dy - g.y * dx;
        let mut idx = members.clone();
        idx.sort_by(|a, b| {
            across(&groups[*a])
                .cmp(&across(&groups[*b]))
                .then(along(&groups[*a]).cmp(&along(&groups[*b])))
        });
        let mut lines: Vec<Vec<usize>> = Vec::new();
        for i in idx {
            match lines.last_mut() {
                Some(line) => {
                    let first = &groups[line[0]];
                    let tolerance = (first.size.max(groups[i].size) / 3).max(100) * 1000;
                    if (across(first) - across(&groups[i])).abs() <= tolerance {
                        line.push(i);
                    } else {
                        lines.push(vec![i]);
                    }
                }
                None => lines.push(vec![i]),
            }
        }
        for line in &mut lines {
            line.sort_by_key(|i| (along(&groups[*i]), *i));
        }
        order.extend(lines);
    }
    order
}

/// The cells of the page and the lines of its columns, in the order a reader reads them: the runs
/// of each line joined where the gap between them is less than an em (the words of a line), cut
/// where it is an em or more (the cells of a table row, the columns of a page). Each with the
/// cells that follow it in reading order (see [`fold::reading_order`]): where a line or a column
/// ends, a reader goes on with the next line of the column, or the top of the next column, so a
/// phrase may run from the end of one of these to the start of the next (see
/// [`crate::fold::split_over`]).
fn segments(groups: &[Group], post: Post) -> Vec<fold::Span> {
    let live: Vec<&Group> = groups
        .iter()
        .filter(|g| g.text.iter().any(|c| *c != ' '))
        .collect();
    let owned: Vec<Group> = live.iter().map(|g| g.place()).collect();
    let mut chunks: Vec<(Vec<usize>, fold::Spot)> = Vec::new();
    for (n, line) in lines(&owned).into_iter().enumerate() {
        let (dx, dy) = match owned[line[0]].dir {
            (0, 0) => (1000.0, 0.0),
            (x, y) => (x as f64, y as f64),
        };
        // Along the line, in hundredths of a point.
        let along = |x: i64, y: i64| (x as f64 * dx + y as f64 * dy) / 1000.0;
        let start = |i: usize| along(owned[i].x, owned[i].y);
        // Where the pen ends; where the widths of a font are not known, a glyph is taken to be
        // half an em wide.
        let end = |i: usize| {
            let glyphs = live[i].text.iter().filter(|c| **c != ' ').count();
            let guess = start(i) + glyphs as f64 * owned[i].size.abs() as f64 / 2.0;
            owned[i]
                .end
                .map_or(guess, |(x, y)| along(x, y))
                .max(start(i))
        };
        let mut chunk: Vec<usize> = Vec::new();
        let mut spot = fold::Spot {
            line: n,
            from: 0.0,
            to: 0.0,
            em: 0.0,
        };
        for &i in &line {
            let em = owned[i].size.abs() as f64;
            if let Some(&last) = chunk.last() {
                let gap = start(i) - end(last);
                if gap >= em.max(owned[last].size.abs() as f64) && em > 0.0 {
                    chunks.push((std::mem::take(&mut chunk), spot));
                }
            }
            if chunk.is_empty() {
                spot.from = start(i);
                spot.to = end(i);
                spot.em = em;
            }
            spot.to = spot.to.max(end(i));
            spot.em = spot.em.max(em);
            chunk.push(i);
        }
        if !chunk.is_empty() {
            chunks.push((chunk, spot));
        }
    }
    let spots: Vec<fold::Spot> = chunks.iter().map(|(_, s)| *s).collect();
    fold::reading_order(&spots)
        .into_iter()
        .zip(&chunks)
        .map(|(next, (idx, _))| fold::Span {
            chars: joined(&live, idx, post),
            next,
        })
        .collect()
}

/// The runs of text in reading order, joined with a space, each line through `post`. For the
/// reading as it is (`base`), `None` when that is the order of the stream (the search of the stream
/// order has read it already); another reading turns each line on its own, so its lines are always
/// given.
fn ordered_text(groups: &[Group], post: Post, base: bool) -> Option<Vec<char>> {
    let live: Vec<&Group> = groups
        .iter()
        .filter(|g| g.text.iter().any(|c| *c != ' '))
        .collect();
    if base && live.len() < 2 {
        return None;
    }
    let owned: Vec<Group> = live.iter().map(|g| g.place()).collect();
    let lines = lines(&owned);
    if base && lines.concat().iter().enumerate().all(|(i, o)| i == *o) {
        return None;
    }
    let mut text: Vec<char> = Vec::new();
    for line in &lines {
        push_space(&mut text);
        text.extend(joined(&live, line, post));
    }
    Some(text)
}

/// Which fonts a content stream may use, found in the objects of one buffer.
pub struct Resolver {
    /// Resource name -> font values (references or dictionaries), from every `/Font` resource
    /// dictionary of the buffer.
    by_name: HashMap<String, Vec<Obj>>,
    /// Stream object number -> the `/Font` dictionaries of the resources that reach it (pages that
    /// draw it, resources whose `/XObject` entry names it).
    owner_fonts: HashMap<u32, Vec<Obj>>,
    all_fonts: Vec<u32>,
    cache: RefCell<HashMap<u32, Rc<Vec<Mapper>>>>,
}

fn is_font_dict(d: &Obj) -> bool {
    d.get("Type").and_then(Obj::name) == Some("Font")
        || matches!(
            d.get("Subtype").and_then(Obj::name),
            Some("Type0" | "Type1" | "TrueType" | "Type3" | "MMType1")
        ) && d.get("BaseFont").is_some()
}

impl Resolver {
    pub fn new(doc: &Doc) -> Resolver {
        let mut r = Resolver {
            by_name: HashMap::new(),
            owner_fonts: HashMap::new(),
            all_fonts: Vec::new(),
            cache: RefCell::new(HashMap::new()),
        };
        for e in doc.entries() {
            if is_font_dict(&e.value) && !r.all_fonts.contains(&e.num) {
                r.all_fonts.push(e.num);
            }
            r.collect_names(doc, &e.value, 0);
            let res = e
                .value
                .get("Resources")
                .cloned()
                .or_else(|| inherited(doc, e));
            if let Some(res) = res {
                let rd = doc.resolve(&res);
                let fonts = doc.dget(rd, "Font").clone();
                if fonts.is_dict() {
                    let mut targets: Vec<u32> = Vec::new();
                    match e.value.get("Contents") {
                        Some(Obj::Ref(n)) => targets.push(*n),
                        Some(Obj::Array(a)) => targets.extend(a.iter().filter_map(|x| match x {
                            Obj::Ref(n) => Some(*n),
                            _ => None,
                        })),
                        _ => {}
                    }
                    for (_, v) in doc.dget(rd, "XObject").entries() {
                        if let Obj::Ref(n) = v {
                            targets.push(*n);
                        }
                    }
                    for t in targets {
                        r.owner_fonts.entry(t).or_default().push(fonts.clone());
                    }
                }
            }
        }
        r
    }

    fn collect_names(&mut self, doc: &Doc, v: &Obj, depth: usize) {
        if depth > 6 {
            return;
        }
        match v {
            Obj::Dict(d) => {
                for (k, val) in d {
                    if k == "Font" {
                        let fd = doc.resolve(val);
                        for (name, fv) in fd.entries() {
                            self.by_name
                                .entry(name.clone())
                                .or_default()
                                .push(fv.clone());
                        }
                    }
                    self.collect_names(doc, val, depth + 1);
                }
            }
            Obj::Array(a) => {
                for x in a {
                    self.collect_names(doc, x, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn maps_of(&self, doc: &Doc, font: &Obj) -> Vec<Mapper> {
        match font {
            Obj::Ref(n) => {
                if let Some(c) = self.cache.borrow().get(n) {
                    return c.as_ref().clone();
                }
                let mut maps = Vec::new();
                for e in doc.all(*n) {
                    if e.value.is_dict() {
                        maps.extend(fonts::mappers(doc, &e.value));
                    }
                }
                let rc = Rc::new(maps);
                self.cache.borrow_mut().insert(*n, rc.clone());
                rc.as_ref().clone()
            }
            Obj::Dict(_) => fonts::mappers(doc, font),
            _ => Vec::new(),
        }
    }

    /// The ways to read the strings that a stream shows with the font of resource name `name`, each
    /// with the identity of the font dictionary it reads. Readings with the same identity are
    /// readings of one font (the assumed encoding, read both ways).
    pub fn mappers_for(&self, doc: &Doc, entry: Option<&Entry>, name: &str) -> Vec<(u64, Mapper)> {
        let cands = self.candidates(doc, entry, name);
        let tagged = |objs: &[Obj]| -> Vec<(u64, Mapper)> {
            objs.iter()
                .flat_map(|c| {
                    let id = identity(c);
                    self.maps_of(doc, c).into_iter().map(move |m| (id, m))
                })
                .collect()
        };
        let mut maps = tagged(&cands);
        if maps.is_empty() {
            let all: Vec<Obj> = self.all_fonts.iter().map(|n| Obj::Ref(*n)).collect();
            maps = tagged(&all);
        }
        if maps.is_empty() {
            // No font at all: one unknown font, read three ways.
            maps = vec![
                Mapper::Table(Rc::new(fonts::slots(fonts::table(fonts::Base::Standard)))),
                Mapper::Table(Rc::new(fonts::slots(fonts::table(fonts::Base::WinAnsi)))),
                Mapper::Table(Rc::new(fonts::slots(fonts::table(fonts::Base::MacRoman)))),
            ]
            .into_iter()
            .map(|m| (0, m))
            .collect();
        }
        maps
    }
}

impl Resolver {
    /// The font values a stream may mean by the resource name `name`: those of its own resources
    /// and of the resources that reach it, else every font of that name in the buffer.
    fn candidates(&self, doc: &Doc, entry: Option<&Entry>, name: &str) -> Vec<Obj> {
        let mut dicts: Vec<Obj> = Vec::new();
        if let Some(e) = entry {
            if let Some(res) = e.value.get("Resources") {
                dicts.push(doc.dget(doc.resolve(res), "Font").clone());
            }
            if let Some(o) = self.owner_fonts.get(&e.num) {
                dicts.extend(o.iter().cloned());
            }
        }
        let mut cands: Vec<Obj> = Vec::new();
        for d in &dicts {
            if let Some(v) = doc.resolve(d).get(name) {
                cands.push(v.clone());
            }
        }
        if cands.is_empty() {
            cands = self.by_name.get(name).cloned().unwrap_or_default();
        }
        cands
    }

    /// The metrics of the font of resource name `name`, when every candidate (and every copy of
    /// it) has the same known metrics; otherwise `None` (the advances are then estimated).
    pub fn metrics_for(&self, doc: &Doc, entry: Option<&Entry>, name: &str) -> Option<Metrics> {
        let mut found: Option<Metrics> = None;
        for c in self.candidates(doc, entry, name) {
            let values: Vec<&Obj> = match &c {
                Obj::Ref(n) => doc.all(*n).iter().map(|e| &e.value).collect(),
                other => vec![other],
            };
            if values.is_empty() {
                return None;
            }
            for v in values {
                let m = fonts::metrics(doc, v)?;
                match &found {
                    Some(f) if *f != m => return None,
                    _ => found = Some(m),
                }
            }
        }
        found
    }
}

/// Which font dictionary a candidate is: the object number, or a hash of an inline dictionary.
fn identity(font: &Obj) -> u64 {
    match font {
        Obj::Ref(n) => u64::from(*n) + 1,
        other => {
            let mut h = DefaultHasher::new();
            format!("{other:?}").hash(&mut h);
            h.finish() | 1 << 63
        }
    }
}

/// Resources of a page that has none of its own: those of the nearest parent that has some.
fn inherited(doc: &Doc, e: &Entry) -> Option<Obj> {
    let mut cur = e.value.get("Parent")?;
    for _ in 0..40 {
        let p = doc.resolve(cur);
        if let Some(r) = p.get("Resources") {
            return Some(r.clone());
        }
        cur = p.get("Parent")?;
    }
    None
}

/// The most ways to read one stream that are tried (every combination of the candidate fonts of
/// the names it uses). More than that is "could not check".
const MAX_COMBINATIONS: usize = 256;

/// The most characters that all the ways to read one stream may have together.
const MAX_CHARS: usize = 8_000_000;

/// One way to read the fonts of a stream.
pub struct Variant {
    /// The text in the order of the stream (separators as spaces, unknown characters as GAP).
    pub text: Vec<char>,
    /// The same text with its runs sorted by position on the page (lines from the top, then from
    /// the left). `None` when that is the order of the stream.
    pub ordered: Option<Vec<char>>,
    /// The cells and the lines of the columns of the page, each with the ones that follow it in
    /// reading order (see [`segments`]): a phrase may run from the end of one to the start of the
    /// next (a line or a column break).
    pub segments: Vec<fold::Span>,
    /// The reading has no gap. (A gap is never cleared by another reading: a code that this way of
    /// reading leaves unmapped may hide a phrase, whatever another way says.)
    pub cleared: bool,
}

/// The text of a stream in each way the fonts allow.
pub struct Decoded {
    pub variants: Vec<Variant>,
    /// Why some text could not be read.
    pub problems: Vec<String>,
}

/// Reads the pieces of a stream.
pub fn decode(doc: &Doc, res: &Resolver, entry: Option<&Entry>, pieces: &[Piece]) -> Decoded {
    let mut maps: BTreeMap<&str, Vec<(u64, Mapper)>> = BTreeMap::new();
    for p in pieces {
        if let Piece::Show { font, .. } = p {
            maps.entry(font.as_str())
                .or_insert_with(|| res.mappers_for(doc, entry, font));
        }
    }
    let mut problems = Vec::new();
    for p in pieces {
        if let Piece::Unordered { font } = p {
            let msg = format!(
                "font /{font}: its widths are not known and the character spacing moves the pen back, so the order of its glyphs is not known"
            );
            if !problems.contains(&msg) {
                problems.push(msg);
            }
        }
    }
    let mut usable: Vec<(&str, Vec<(u64, &Mapper)>)> = Vec::new();
    for (name, ms) in &maps {
        for (_, m) in ms {
            if let Some(why) = m.unknown() {
                let msg = format!("font /{name}: {why}");
                if !problems.contains(&msg) {
                    problems.push(msg);
                }
            }
        }
        // Two candidates that read every string of this font alike are one candidate (the
        // Latin encodings agree on all the letters, so most fonts have one).
        let strings: Vec<&[u8]> = pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Show { font, bytes } if font == name => Some(bytes.as_slice()),
                _ => None,
            })
            .collect();
        let mut seen: Vec<u64> = Vec::new();
        let mut distinct: Vec<(u64, &Mapper)> = Vec::new();
        for (id, m) in ms.iter().filter(|(_, m)| m.unknown().is_none()) {
            let mut h = DefaultHasher::new();
            for s in &strings {
                m.decode(s).hash(&mut h);
            }
            if !seen.contains(&h.finish()) {
                seen.push(h.finish());
                distinct.push((*id, m));
            }
        }
        usable.push((name, distinct));
    }
    // Every combination of the candidates of the fonts: with shared resource names in an object
    // that nothing refers to, any font of that name may be the one in use.
    let counts: Vec<usize> = usable.iter().map(|(_, m)| m.len().max(1)).collect();
    let combinations = counts
        .iter()
        .try_fold(1usize, |a, c| a.checked_mul(*c))
        .unwrap_or(usize::MAX);
    // Each way is two texts in memory: in the order of the stream and in reading order.
    let size: usize = pieces
        .iter()
        .map(|p| match p {
            Piece::Show { bytes, .. } => bytes.len() + 1,
            Piece::Sep | Piece::Pos { .. } | Piece::Unordered { .. } | Piece::Pen { .. } => 1,
        })
        .sum();
    let allowed = (MAX_CHARS / 2 / size.max(1)).clamp(1, MAX_COMBINATIONS);
    let n = if combinations > allowed {
        problems.push(format!(
            "its fonts can be read in {} ways, and only {allowed} were tried",
            if combinations == usize::MAX {
                "too many".to_owned()
            } else {
                combinations.to_string()
            }
        ));
        allowed
    } else {
        combinations
    };
    let mut variants: Vec<Variant> = Vec::with_capacity(n);
    for k in 0..n {
        // The candidate of each font in this combination (a number system with one digit per font).
        let mut rest = k;
        let mut pick: HashMap<&str, Option<&Mapper>> = HashMap::new();
        for ((name, ms), c) in usable.iter().zip(&counts) {
            let chosen = ms.get(rest % c);
            pick.insert(*name, chosen.map(|(_, m)| *m));
            rest /= c;
        }
        let (mut text, mut starts): (Vec<char>, Vec<bool>) = (Vec::new(), Vec::new());
        let mut groups = vec![Group {
            x: 0,
            y: 0,
            size: 0,
            dir: (1000, 0),
            end: None,
            text: Vec::new(),
            starts: Vec::new(),
        }];
        let mut gaps = 0usize;
        for p in pieces {
            match p {
                Piece::Sep => {
                    push_space_marked(&mut text, &mut starts);
                    if let Some(g) = groups.last_mut() {
                        push_space_marked(&mut g.text, &mut g.starts);
                    }
                }
                Piece::Pos { x, y, size, dx, dy } => groups.push(Group {
                    x: *x,
                    y: *y,
                    size: *size,
                    dir: (*dx, *dy),
                    end: None,
                    text: Vec::new(),
                    starts: Vec::new(),
                }),
                Piece::Unordered { .. } => {}
                Piece::Pen { x, y, sure } => {
                    if let Some(g) = groups.last_mut() {
                        g.end = sure.then_some((*x, *y));
                    }
                }
                Piece::Show { font, bytes } => {
                    let (mut chars, mut marks) = (Vec::new(), Vec::new());
                    match pick.get(font.as_str()).copied().flatten() {
                        Some(m) => m.decode_into(bytes, &mut chars, &mut marks),
                        None => {
                            chars = vec![GAP; bytes.len()];
                            marks = vec![true; bytes.len()];
                        }
                    }
                    gaps += chars.iter().filter(|c| **c == GAP).count();
                    if let Some(g) = groups.last_mut() {
                        g.starts.resize(g.text.len(), true);
                        g.text.extend(chars.iter().copied());
                        g.starts.extend(marks.iter().copied());
                    }
                    starts.resize(text.len(), true);
                    text.extend(chars);
                    starts.extend(marks);
                }
            }
        }
        // A gap of one reading is never cleared by another reading: the readings of a font are
        // ways the codes may be meant, and a code that this way leaves unmapped may hide a phrase
        // whatever another way says. (A reading without a gap has nothing to clear.)
        let cleared = gaps == 0;
        // Further readings of the same glyphs, which can only find more: right-to-left stretches
        // drawn in visual order, turned to their logical order (each line on its own); spacing
        // accents joined to the letter before, or after, them.
        let rtl = text.iter().any(|c| fold::is_rtl(*c));
        let accents = !fold::accent_readings(&text).is_empty()
            || groups
                .iter()
                .any(|g| !fold::accent_readings(&g.text).is_empty());
        let turned =
            |t: &[char], s: &[bool]| fold::rtl_reversed(t, s).unwrap_or_else(|| t.to_vec());
        let accent = |i: usize| {
            move |t: &[char], _: &[bool]| {
                fold::accent_readings(t)
                    .into_iter()
                    .nth(i)
                    .unwrap_or_else(|| t.to_vec())
            }
        };
        let (before, after) = (accent(0), accent(1));
        let mut extra: Vec<Post> = Vec::new();
        if rtl {
            extra.push(&turned);
        }
        if accents {
            extra.push(&before);
            extra.push(&after);
        }
        let more: Vec<Variant> = extra
            .into_iter()
            .map(|post| Variant {
                text: post(&text, &starts),
                ordered: ordered_text(&groups, post, false),
                segments: segments(&groups, post),
                cleared,
            })
            .collect();
        variants.push(Variant {
            ordered: ordered_text(&groups, &as_is, true),
            segments: segments(&groups, &as_is),
            text,
            cleared,
        });
        variants.extend(more);
    }
    Decoded { variants, problems }
}

/// All characters (not white space, not GAP) of a text, for the font check.
pub fn chars_of(text: &[char]) -> BTreeSet<char> {
    text.iter()
        .copied()
        .filter(|c| !c.is_whitespace() && *c != GAP)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_follow_the_font_and_keep_kerning_spaces() {
        let p = pieces(b"BT /F1 12 Tf [(Ola)-333(Nordmann)] TJ /F2 12 Tf (x) Tj ET");
        let shown: Vec<_> = p
            .iter()
            .filter_map(|x| match x {
                Piece::Show { font, bytes } => {
                    Some(format!("{font}:{}", String::from_utf8_lossy(bytes)))
                }
                Piece::Sep => Some("_".into()),
                Piece::Pos { .. } | Piece::Unordered { .. } | Piece::Pen { .. } => None,
            })
            .collect();
        assert_eq!(
            shown,
            ["_", "_", "F1:Ola", "_", "F1:Nordmann", "_", "F2:x", "_"]
        );
    }

    #[test]
    fn the_text_position_follows_the_matrices() {
        let p = pieces(b"q 2 0 0 2 10 20 cm BT /F1 12 Tf 14 TL 5 6 Td (a) Tj T* (b) Tj ET Q");
        let at: Vec<(i64, i64, i64)> = p
            .iter()
            .filter_map(|x| match x {
                Piece::Pos { x, y, size, .. } => Some((*x, *y, *size)),
                _ => None,
            })
            .collect();
        // BT: the origin of the page matrix; Td: (5, 6) scaled by 2 and moved; T*: 14 lower, which
        // is 28 points on the page.
        assert_eq!(at, [(1000, 2000, 0), (2000, 3200, 2400), (2000, 400, 2400)]);
    }

    #[test]
    fn runs_are_read_in_position_order_when_that_differs_from_the_stream() {
        let groups = |runs: &[(i64, i64, &str)]| -> Vec<Group> {
            runs.iter()
                .map(|(x, y, t)| Group {
                    x: *x * 100,
                    y: *y * 100,
                    size: 1200,
                    dir: (1000, 0),
                    end: None,
                    text: t.chars().collect(),
                    starts: Vec::new(),
                })
                .collect()
        };
        let text =
            |g: &[Group]| ordered_text(g, &as_is, true).map(|t| t.into_iter().collect::<String>());
        // The surname is drawn first, to the right of the first name.
        assert_eq!(
            text(&groups(&[(110, 600, "Nordmann"), (72, 600, "Ola")])),
            Some("Ola Nordmann".to_owned())
        );
        // A run a little above on the same line stays on the line.
        assert_eq!(
            text(&groups(&[(110, 602, "Nordmann"), (72, 600, "Ola")])),
            Some("Ola Nordmann".to_owned())
        );
        // Lines from the top.
        assert_eq!(
            text(&groups(&[(72, 500, "second"), (72, 600, "first")])),
            Some("first second".to_owned())
        );
        // Already in order: nothing new to read.
        assert_eq!(
            text(&groups(&[(72, 600, "Ola"), (110, 600, "Nordmann")])),
            None
        );
    }

    fn starts(data: &[u8]) -> Vec<(i64, i64)> {
        pieces(data)
            .iter()
            .filter_map(|p| match p {
                Piece::Pos { x, y, .. } => Some((*x, *y)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_tj_offset_that_kerns_back_past_the_run_starts_a_new_one() {
        // Nordmann is drawn at 110, and the offset takes the position back by 94 points, which is
        // more than the run is wide: Ola starts to the left of where Nordmann starts.
        let at = starts(b"BT /F1 12 Tf 110 600 Td [(Nordmann) 7834 (Ola)] TJ ET");
        assert_eq!(at.len(), 3);
        assert!(at[2].0 < at[1].0, "{at:?}");
        // A small offset (a kern of a letter pair) starts nothing.
        let at = starts(b"BT /F1 12 Tf 110 600 Td [(Nord) 20 (mann)] TJ ET");
        assert_eq!(at.len(), 2);
        // A move to the right of less than an em (a word space) starts nothing either.
        let at = starts(b"BT /F1 12 Tf 110 600 Td [(Nord) -999 (mann)] TJ ET");
        assert_eq!(at.len(), 2);
    }

    #[test]
    fn a_tj_offset_that_jumps_a_cell_forward_starts_a_run() {
        // A move of an em or more (the gap to the next cell of a table row drawn as one TJ): the
        // next string is a run of its own, to the right, on the same line.
        let at = starts(b"BT /F1 12 Tf 110 600 Td [(Nord) -1000 (mann)] TJ ET");
        assert_eq!(at.len(), 3);
        assert!(at[2].0 >= at[1].0 + 1200, "{at:?}");
        assert_eq!(at[2].1, at[1].1);
        // The cells of a table row are runs of their own, and a name over two rows of the first
        // cell runs from the end of one run to the start of another line.
        let d = decoded(
            &[(
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            )],
            b"BT /F1 12 Tf 72 700 Td [(Navn: Ola) -16000 (Merknad: sokte om stotte)] TJ 0 -14 Td [(Nordmann) -19800 (til ombygging)] TJ ET",
        );
        let segs: Vec<String> = d.variants[0]
            .segments
            .iter()
            .map(|s| s.chars.iter().collect::<String>().trim().to_owned())
            .collect();
        let at = |t: &str| segs.iter().position(|s| s == t);
        let (ola, nordmann) = (at("Navn: Ola").unwrap(), at("Nordmann").unwrap());
        assert_eq!(d.variants[0].segments[ola].next, [nordmann], "{segs:?}");
        // The cell to the right is followed by the cell below it, not by the next row's first.
        let right = at("Merknad: sokte om stotte").unwrap();
        assert_eq!(
            d.variants[0].segments[right].next,
            [at("til ombygging").unwrap()],
            "{segs:?}"
        );
    }

    #[test]
    fn the_words_of_a_line_are_one_segment_and_each_line_is_followed_by_the_next() {
        // Each word placed on its own (as OCR layers and some producers do): the words of a line
        // are one segment, and a line is followed by the line below it, never by a line further
        // down.
        let d = decoded(
            &[(
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            )],
            b"BT /F1 12 Tf 1 0 0 1 72 700 Tm (opened) Tj 1 0 0 1 112 700 Tm (by) Tj 1 0 0 1 128 700 Tm (Ola) Tj 1 0 0 1 72 686 Tm (who) Tj 1 0 0 1 100 686 Tm (came) Tj 1 0 0 1 72 672 Tm (Nordmann) Tj 1 0 0 1 130 672 Tm (read) Tj ET",
        );
        let v = &d.variants[0];
        let segs: Vec<String> = v
            .segments
            .iter()
            .map(|s| s.chars.iter().collect::<String>().trim().to_owned())
            .collect();
        assert_eq!(segs, ["opened by Ola", "who came", "Nordmann read"]);
        assert_eq!(v.segments[0].next, [1]);
        assert_eq!(v.segments[1].next, [2]);
        assert!(v.segments[2].next.is_empty());
    }

    #[test]
    fn right_to_left_text_and_spacing_accents_have_readings_of_their_own() {
        // Arabic in visual order through a ToUnicode map: one reading has it in logical order.
        let arabic = "\u{645}\u{62D}\u{645}\u{62F}";
        let visual: Vec<char> = arabic.chars().rev().collect();
        let mut bf = String::from("4 beginbfchar\n");
        for (i, c) in visual.iter().enumerate() {
            bf.push_str(&format!("<{:02X}> <{:04X}>\n", 0x41 + i, *c as u32));
        }
        bf.push_str("endbfchar");
        let map = format!("1 begincodespacerange <00> <FF> endcodespacerange\n{bf}");
        let objects = [
            (
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 8 0 R >>".to_owned(),
            ),
            (
                8,
                format!("<< /Length {} >>\nstream\n{map}\nendstream", map.len()),
            ),
        ];
        let objects: Vec<(u32, &str)> = objects.iter().map(|(n, b)| (*n, b.as_str())).collect();
        let d = decoded(&objects, b"BT /F1 12 Tf 300 700 Td <41424344> Tj ET");
        let texts: Vec<String> = d
            .variants
            .iter()
            .map(|v| v.text.iter().collect::<String>().trim().to_owned())
            .collect();
        assert!(texts.contains(&arabic.to_owned()), "{texts:?}");
        assert!(
            texts.contains(&visual.iter().collect::<String>()),
            "{texts:?}"
        );
        // A glyph of two characters (a lam-alef ligature) stays whole when the order is turned.
        let map = "1 begincodespacerange <00> <FF> endcodespacerange\n3 beginbfchar\n<41> <062F>\n<42> <06440627>\n<43> <0628>\nendbfchar";
        let objects = [
            (
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode 8 0 R >>".to_owned(),
            ),
            (
                8,
                format!("<< /Length {} >>\nstream\n{map}\nendstream", map.len()),
            ),
        ];
        let objects: Vec<(u32, &str)> = objects.iter().map(|(n, b)| (*n, b.as_str())).collect();
        let d = decoded(&objects, b"BT /F1 12 Tf 300 700 Td <414243> Tj ET");
        let texts: Vec<String> = d
            .variants
            .iter()
            .map(|v| v.text.iter().collect::<String>().trim().to_owned())
            .collect();
        assert!(
            texts.contains(&"\u{628}\u{644}\u{627}\u{62F}".to_owned()),
            "{texts:?}"
        );
        // A grave drawn after the e it sits over: one reading joins it to the e.
        let d = decoded(
            &[(
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            )],
            b"BT /F1 14 Tf 72 700 Td [(Gise) 444.5 (\\140) -111.5 (le Berg)] TJ ET",
        );
        assert!(
            d.variants.iter().any(|v| v
                .text
                .iter()
                .filter(|c| **c != ' ')
                .collect::<String>()
                .contains("Gise\u{300}le")),
            "{:?}",
            d.variants
                .iter()
                .map(|v| v.text.iter().collect::<String>())
                .collect::<Vec<_>>()
        );
        // Plain text has one reading.
        let d = decoded(
            &[(
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            )],
            b"BT /F1 14 Tf 72 700 Td (Ola Nordmann) Tj ET",
        );
        assert_eq!(d.variants.len(), 1);
    }

    #[test]
    fn turned_text_is_sorted_along_its_own_lines() {
        let turned = |x: i64, y: i64, t: &str| Group {
            x: x * 100,
            y: y * 100,
            size: 1200,
            // Text that runs up the page.
            dir: (0, 1000),
            end: None,
            text: t.chars().collect(),
            starts: Vec::new(),
        };
        let groups = [turned(300, 422, "Nordmann"), turned(300, 400, "Ola")];
        assert_eq!(
            ordered_text(&groups, &as_is, true).map(|t| t.into_iter().collect::<String>()),
            Some("Ola Nordmann".to_owned())
        );
        // The same runs as text that is not turned would be read from the top, which is the
        // order of the stream here.
        let flat = |x: i64, y: i64, t: &str| Group {
            dir: (1000, 0),
            end: None,
            ..turned(x, y, t)
        };
        assert_eq!(
            ordered_text(
                &[flat(300, 422, "Nordmann"), flat(300, 400, "Ola")],
                &as_is,
                true
            ),
            None
        );
    }

    #[test]
    fn text_that_is_turned_is_sorted_beside_text_that_is_not() {
        let run = |x: i64, y: i64, dir: (i64, i64), t: &str| Group {
            x: x * 100,
            y: y * 100,
            size: 1200,
            dir,
            end: None,
            text: t.chars().collect(),
            starts: Vec::new(),
        };
        // A line of ordinary text first, then two turned runs that were drawn out of order.
        let groups = [
            run(72, 720, (1000, 0), "Quarterly report"),
            run(300, 422, (0, 1000), "Nordmann"),
            run(300, 400, (0, 1000), "Ola"),
        ];
        assert_eq!(
            ordered_text(&groups, &as_is, true).map(|t| t.into_iter().collect::<String>()),
            Some("Quarterly report Ola Nordmann".to_owned())
        );
    }
    /// The readings of a content stream shown with font /F1 = object 7 of `font`.
    fn read_with(font: &str, content: &[u8]) -> Vec<(String, Option<String>)> {
        let buf = format!(
            "%PDF-1.7\n3 0 obj\n<< /Type /Page /Resources << /Font << /F1 7 0 R >> >> /Contents 4 0 R >>\nendobj\n7 0 obj\n{font}\nendobj\n"
        );
        let doc = Doc::scan(buf.as_bytes());
        let res = Resolver::new(&doc);
        let page = doc.latest(3);
        let p = pieces_in(&doc, &res, page, content);
        decode(&doc, &res, page, &p)
            .variants
            .into_iter()
            .map(|v| {
                (
                    v.text.into_iter().filter(|c| *c != ' ').collect(),
                    v.ordered
                        .map(|o| o.into_iter().filter(|c| *c != ' ').collect()),
                )
            })
            .collect()
    }

    #[test]
    fn glyphs_kerned_back_past_their_real_width_are_read_in_the_order_of_the_page() {
        // The letters of "OlaNordmann" in reverse order, each 0.2 em wide and kerned back 0.4 em:
        // each is drawn to the left of the one before.
        let letters: Vec<String> = "OlaNordmann"
            .chars()
            .rev()
            .map(|c| format!("<{:02X}>", u32::from(c)))
            .collect();
        let content = format!("BT /F1 14 Tf 200 12 Td [{}] TJ ET", letters.join(" 400 "));
        let widths = vec!["200"; 91].join(" ");
        let font = format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 122 /Widths [{widths}] >>"
        );
        let r = read_with(&font, content.as_bytes());
        assert!(
            r.iter().any(|(_, o)| o.as_deref() == Some("OlaNordmann")),
            "{r:?}"
        );
    }

    #[test]
    fn a_negative_character_spacing_that_moves_the_pen_back_is_read_in_the_order_of_the_page() {
        // One string, in reverse, with Tc moving the pen back past each glyph.
        let reversed: String = "OlaNordmann".chars().rev().collect();
        let content = format!("BT /F1 10 Tf -5 Tc 200 12 Td ({reversed}) Tj ET");
        let widths = vec!["200"; 91].join(" ");
        let font = format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 122 /Widths [{widths}] >>"
        );
        let r = read_with(&font, content.as_bytes());
        assert!(
            r.iter().any(|(_, o)| o.as_deref() == Some("OlaNordmann")),
            "{r:?}"
        );
    }

    /// The decoded text of `content` on a page whose /F1 is object 7 of `objects`.
    fn decoded(objects: &[(u32, &str)], content: &[u8]) -> Decoded {
        let mut buf = String::from(
            "%PDF-1.7\n3 0 obj\n<< /Type /Page /Resources << /Font << /F1 7 0 R >> >> /Contents 4 0 R >>\nendobj\n",
        );
        for (n, body) in objects {
            buf.push_str(&format!("{n} 0 obj\n{body}\nendobj\n"));
        }
        let doc = Doc::scan(buf.as_bytes());
        let res = Resolver::new(&doc);
        let page = doc.latest(3);
        let p = pieces_in(&doc, &res, page, content);
        decode(&doc, &res, page, &p)
    }

    #[test]
    fn a_gap_of_one_reading_is_not_cleared_by_another_reading() {
        // A font without an encoding is read with StandardEncoding and with WinAnsiEncoding: code
        // 80 is a letter in WinAnsi only. The Standard reading keeps its gap, unsure.
        let d = decoded(
            &[(7, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")],
            b"BT /F1 12 Tf (Ola\x80) Tj ET",
        );
        assert!(
            d.variants
                .iter()
                .any(|v| v.text.contains(&GAP) && !v.cleared),
            "{:?}",
            d.variants
                .iter()
                .map(|v| (v.text.iter().collect::<String>(), v.cleared))
                .collect::<Vec<_>>()
        );
        assert!(d
            .variants
            .iter()
            .all(|v| v.cleared != v.text.contains(&GAP)));
    }

    #[test]
    fn a_standard_font_whose_character_spacing_moves_the_pen_back_is_read_in_the_order_of_the_page()
    {
        // No /Widths: every glyph is estimated at the minimum width, so a character spacing of
        // minus half an em moves the pen back past each glyph.
        let reversed: String = "OlaNordmann".chars().rev().collect();
        let content = format!("BT /F1 10 Tf -5 Tc 200 12 Td ({reversed}) Tj ET");
        let r = read_with(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            content.as_bytes(),
        );
        assert!(
            r.iter().any(|(_, o)| o.as_deref() == Some("OlaNordmann")),
            "{r:?}"
        );
    }

    #[test]
    fn a_composite_font_without_known_widths_whose_spacing_moves_the_pen_back_is_not_read() {
        let map = "1 begincodespacerange <0000> <FFFF> endcodespacerange\n1 beginbfrange <0000> <00FF> <0000> endbfrange";
        let objects = [
            (
                7,
                "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding /Identity-V /DescendantFonts [8 0 R] /ToUnicode 9 0 R >>".to_owned(),
            ),
            (8, "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /X >>".to_owned()),
            (
                9,
                format!("<< /Length {} >>\nstream\n{map}\nendstream", map.len()),
            ),
        ];
        let objects: Vec<(u32, &str)> = objects.iter().map(|(n, b)| (*n, b.as_str())).collect();
        let d = decoded(&objects, b"BT /F1 10 Tf <004F006C0061> Tj ET");
        assert!(d.problems.is_empty(), "{:?}", d.problems);
        let d = decoded(&objects, b"BT /F1 10 Tf -5 Tc <004F006C0061> Tj ET");
        assert!(
            d.problems.iter().any(|p| p.contains("order of its glyphs")),
            "{:?}",
            d.problems
        );
    }

    const WIDTHS_600: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /FirstChar 32 /LastChar 122 /Widths [600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600 600] >>";

    #[test]
    fn a_string_after_one_whose_pen_moved_back_is_placed_where_the_pen_is() {
        // "Nordmann " ends with a space whose word spacing takes the pen back past "Nordmann":
        // what follows ("Ola"), in a string, a second string of a TJ, or after a character spacing
        // set for the space only, is drawn to the left of "Nordmann" and read first on the page.
        for content in [
            "BT /F1 14 Tf 200 12 Td -110 Tw (Nordmann ) Tj (Ola) Tj ET",
            "BT /F1 14 Tf 200 12 Td -110 Tw [(Nordmann ) (Ola)] TJ ET",
            "BT /F1 14 Tf 200 12 Td (Nordmann) Tj -110 Tc ( ) Tj 0 Tc (Ola) Tj ET",
        ] {
            let r = read_with(WIDTHS_600, content.as_bytes());
            assert!(
                r.iter().any(|(_, o)| o.as_deref() == Some("OlaNordmann")),
                "{content}: {r:?}"
            );
        }
    }

    /// A composite font with an embedded one-byte CMap (codes 00-FF, CID = code): its widths are
    /// not known to the reader. /F1 = object 7.
    fn cmap_font_objects() -> Vec<(u32, String)> {
        let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /P-H def\n1 begincodespacerange\n<00> <FF>\nendcodespacerange\n1 begincidrange\n<00> <FF> 0\nendcidrange\nendcmap CMapName currentdict /CMap defineresource pop end end";
        let map = "1 begincodespacerange <00> <FF> endcodespacerange\n1 beginbfrange <20> <7E> <0020> endbfrange";
        vec![
            (
                7,
                "<< /Type /Font /Subtype /Type0 /BaseFont /X /Encoding 9 0 R /DescendantFonts [8 0 R] /ToUnicode 10 0 R >>".to_owned(),
            ),
            (
                8,
                "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /X /W [32 126 100] >>".to_owned(),
            ),
            (
                9,
                format!("<< /Type /CMap /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
            ),
            (
                10,
                format!("<< /Length {} >>\nstream\n{map}\nendstream", map.len()),
            ),
        ]
    }

    #[test]
    fn a_font_without_known_widths_whose_pen_may_move_back_is_not_read() {
        let owned = cmap_font_objects();
        let objects: Vec<(u32, &str)> = owned.iter().map(|(n, b)| (*n, b.as_str())).collect();
        let unordered = |content: &str| {
            decoded(&objects, content.as_bytes())
                .problems
                .iter()
                .any(|p| p.contains("order of its glyphs"))
        };
        // Nothing moves the pen back: read.
        assert!(!unordered("BT /F1 14 Tf 200 12 Td (Ola Nordmann) Tj ET"));
        assert!(!unordered(
            "BT /F1 14 Tf 200 12 Td 5 Tw (Ola Nordmann) Tj ET"
        ));
        assert!(!unordered(
            "BT /F1 14 Tf 200 12 Td [(Ola) -250 (Nordmann)] TJ ET"
        ));
        // A negative word spacing on a byte 32, a negative horizontal scale, a kern back.
        assert!(unordered(
            "BT /F1 14 Tf 200 12 Td -110 Tw (Nordmann Ola) Tj ET"
        ));
        assert!(unordered(
            "BT /F1 14 Tf 200 12 Td -100 Tz (nnamdroN alO) Tj ET"
        ));
        assert!(unordered(
            "BT /F1 14 Tf 300 12 Td [(n) 200 (n) 200 (a)] TJ ET"
        ));
        // A negative word spacing with no byte 32 in the string does not move it.
        assert!(!unordered(
            "BT /F1 14 Tf 200 12 Td -110 Tw (Nordmann) Tj ET"
        ));
    }

    #[test]
    fn the_runs_and_the_lines_are_kept_for_a_phrase_over_a_column_break() {
        // Two columns; the stream draws the right one first. "Ola" ends the left column, and
        // "Nordmann" starts the right one: far apart in both orders, but the end of one run and
        // the start of another.
        let content = b"BT /F1 12 Tf 1 0 0 1 330 700 Tm (Nordmann went home after) Tj 1 0 0 1 330 686 Tm (the long day at work) Tj 1 0 0 1 72 700 Tm (This is a story about) Tj 1 0 0 1 72 686 Tm (said to be Ola) Tj ET";
        let d = decoded(
            &[(
                7,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
            )],
            content,
        );
        let v = &d.variants[0];
        let text = |c: &[char]| c.iter().collect::<String>();
        assert!(!text(&v.text).replace(' ', "").contains("OlaNordmann"));
        let segs: Vec<String> = v.segments.iter().map(|s| text(&s.chars)).collect();
        let at = |t: &str| segs.iter().position(|s| s.trim() == t).unwrap();
        // The bottom of the left column is followed by the top of the right one, and only by it.
        assert_eq!(
            v.segments[at("said to be Ola")].next,
            [at("Nordmann went home after")],
            "{segs:?}"
        );
        assert_eq!(
            v.segments[at("This is a story about")].next,
            [at("said to be Ola")],
            "{segs:?}"
        );
        assert!(v.segments[at("the long day at work")].next.is_empty());
    }
}
