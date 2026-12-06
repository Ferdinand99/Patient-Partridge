//! The form in which two texts are compared, the same for the verifier and the engine's self-check
//! (so that the two judges fold alike): invisible characters out, NFKC, case folded, white space
//! and the hyphens inside words taken out; and the search of a decoded text with gaps (codes a font
//! cannot map) as wildcards, and the text of markup.

use unicode_normalization::UnicodeNormalization;

use crate::fonts::GAP;

/// All white space folded to one space, and the ends trimmed.
pub fn fold_space(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The text in NFKC form: ligatures and compatibility forms become plain letters, and a letter
/// with a combining mark becomes one character, so that NFC and NFD forms compare equal.
pub fn norm(text: &str) -> String {
    text.nfkc().collect()
}

/// White space: what separates words.
pub fn is_blank(c: char) -> bool {
    c.is_whitespace()
}

/// Characters that a reader does not show, which can sit inside a word without changing what is
/// seen: the format characters of Unicode (category Cf: the soft hyphen, zero-width space and
/// joiners, bidirectional marks, the word joiner, the byte order mark, invisible operators, tags),
/// variation selectors, the other default-ignorable code points, and the control characters other
/// than white space (C0 except tab, line feed, vertical tab, form feed and carriage return; DEL; C1
/// except next line), the escape character that opens and closes a language code of a PDF text
/// string among them. They are taken out of the needle and of every text before the two are
/// compared.
pub fn is_invisible(c: char) -> bool {
    matches!(
        c as u32,
        0x00..=0x08
            | 0x0E..=0x1F
            | 0x7F..=0x84
            | 0x86..=0x9F
            | 0xAD
            | 0x34F
            | 0x600..=0x605
            | 0x61C
            | 0x6DD
            | 0x70F
            | 0x890..=0x891
            | 0x8E2
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

/// Full case folding of one character, as far as it differs from lower case for text that has
/// been through NFKC: `ß` is `ss`, a final sigma is a sigma.
fn fold_case(c: char, out: &mut String) {
    match c {
        '\u{DF}' | '\u{1E9E}' => out.push_str("ss"),
        '\u{3C2}' => out.push('\u{3C3}'),
        _ => out.extend(c.to_lowercase()),
    }
}

/// The form in which texts are compared: invisible characters taken out, NFKC, case folded, and
/// then decomposed, so that a letter with a combining mark next to the phrase cannot hide it
/// (two texts that are equal under NFKC and case folding have equal keys). The same function is
/// applied to the needle and to every text that is searched.
pub fn key(text: &str) -> String {
    let visible: String = text.chars().filter(|c| !is_invisible(*c)).collect();
    let mut folded = String::with_capacity(visible.len());
    for c in visible.nfkc() {
        fold_case(c, &mut folded);
    }
    folded.nfkd().filter(|c| !is_invisible(*c)).collect()
}

/// The key, with all white space folded to one space.
pub fn fold_norm(text: &str) -> String {
    fold_space(&key(text))
}

/// The key, with all white space taken out, and the hyphens that join two letters or digits (a
/// word broken with a hyphen, a soft hyphen drawn as the hyphen glyph, as WinAnsiEncoding draws
/// its code 255 octal).
pub fn strip_norm(text: &str) -> String {
    strip_key(&key(text))
}

/// [`strip_norm`] of a secret (a needle): the same result, but every buffer on the way is sized
/// once for the worst case (NFKC and case folding make a text at most 18 times as long) and
/// overwritten with zeros before it is let go of, so that no copy of the secret stays behind in
/// freed memory from here. (The buffers inside the normalisation iterators are out of reach.)
/// The caller wipes the result.
pub fn strip_norm_secret(text: &str) -> String {
    let room = text.len().saturating_mul(18).saturating_add(16);
    let mut visible = String::with_capacity(text.len());
    visible.extend(text.chars().filter(|c| !is_invisible(*c)));
    let mut folded = String::with_capacity(room);
    for c in visible.nfkc() {
        fold_case(c, &mut folded);
    }
    wipe_string(visible);
    let mut chars: Vec<char> = Vec::with_capacity(room);
    chars.extend(folded.nfkd().filter(|c| !is_invisible(*c) && !is_blank(*c)));
    wipe_string(folded);
    let mut out = String::with_capacity(chars.len().saturating_mul(4));
    for (i, c) in chars.iter().enumerate() {
        let joins = matches!(c, '-' | '\u{2010}')
            && i > 0
            && chars[i - 1].is_alphanumeric()
            && chars.get(i + 1).is_some_and(|n| n.is_alphanumeric());
        if !joins {
            out.push(*c);
        }
    }
    wipe_chars(chars);
    out
}

/// Overwrites a string with zeros, then lets it go.
pub fn wipe_string(s: String) {
    let mut b = s.into_bytes();
    b.fill(0);
    std::hint::black_box(&b);
}

/// Overwrites characters with zeros, then lets them go.
pub fn wipe_chars(mut c: Vec<char>) {
    c.fill('\0');
    std::hint::black_box(&c);
}

/// [`strip_norm`] of a text that is a key already.
pub fn strip_key(k: &str) -> String {
    let chars: Vec<char> = k.chars().filter(|c| !is_blank(*c)).collect();
    let mut out = String::with_capacity(chars.len());
    for (i, c) in chars.iter().enumerate() {
        let joins = matches!(c, '-' | '\u{2010}')
            && i > 0
            && chars[i - 1].is_alphanumeric()
            && chars.get(i + 1).is_some_and(|n| n.is_alphanumeric());
        if !joins {
            out.push(*c);
        }
    }
    out
}

/// A text string of PDF may carry a language code between two escape characters (ISO 32000-1,
/// 7.9.2.2), which readers drop. The forms of `text` to search: as it is (the escape characters
/// are invisible to [`key`]) and, when it has escapes, with each escaped span taken out.
pub fn lang_variants(text: &str) -> Vec<String> {
    let mut out = vec![text.to_owned()];
    if text.contains('\u{1B}') {
        let mut dropped = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(p) = rest.find('\u{1B}') {
            dropped.push_str(&rest[..p]);
            let after = &rest[p + 1..];
            match after.find('\u{1B}') {
                Some(q) => rest = &after[q + 1..],
                None => rest = after,
            }
        }
        dropped.push_str(rest);
        out.push(dropped);
    }
    out
}

/// The text with every hyphen that is followed by a space (a line break) taken out together with
/// the space.
pub fn dehyphenate(text: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == '-' && text.get(i + 1) == Some(&' ') && !out.is_empty() {
            i += 2;
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    out
}

/// Offsets where `pat` is in `hay`; a [`GAP`] in `hay` stands for any one
/// character. At least half of the characters of `pat` must be matched by real characters, so
/// that text of which the font tells nothing is not a match for everything.
pub fn find_wild(hay: &[char], pat: &[char]) -> Vec<usize> {
    let mut out = Vec::new();
    if pat.is_empty() || hay.len() < pat.len() {
        return out;
    }
    for i in 0..=hay.len() - pat.len() {
        let mut real = 0usize;
        let mut ok = true;
        for (h, p) in hay[i..i + pat.len()].iter().zip(pat) {
            if h == p {
                real += 1;
            } else if *h != GAP {
                ok = false;
                break;
            }
        }
        if ok && real * 2 >= pat.len() && real > 0 {
            out.push(i);
            if out.len() >= 16 {
                break;
            }
        }
    }
    out
}

/// How many characters one code that a font cannot map may stand for, at most: a ligature such as
/// "ffi" is one code and three characters, a code that draws nothing is none, and a glyph name may
/// stand for up to eight characters in Poppler (`A_B_C...`, `uniXXXXYYYY...`).
pub const GAP_SPAN: usize = 8;

/// A run of text as a reader reads it (a cell, or a line of a column), and where a reader goes on
/// after it ends: the indices of the spans that follow it in reading order (see [`reading_order`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    pub chars: Vec<char>,
    pub next: Vec<usize>,
}

/// A run or a line of text read through fonts, folded as the needles are (a [`GAP`] for a code the
/// font cannot map), where it is (`at`: a number of its own among the segments searched together;
/// the readings of one run share it), the segments a reader goes on with after it ends (`next`:
/// their `at`), and whether it ended with a hyphen before it was folded (a word broken at the end
/// of a line).
///
/// A segment may be kept in part only ([`Segment::trim`]): its start and its end, which is all a
/// search over breaks reads of a segment that is too long to be the middle of a needle.
#[derive(Debug, Clone, Default)]
pub struct Segment {
    pub chars: Vec<char>,
    pub at: usize,
    pub next: Vec<usize>,
    pub hyphen: bool,
    /// The segment was trimmed: `chars` is its start (`chars[..head]`) and its end
    /// (`chars[head..]`), which are not next to each other in the text.
    long: bool,
    head: usize,
}

impl Segment {
    /// The segment of `raw` (a run or line as the font reader gives it) at `at`, followed by the
    /// segments `next`, folded with `fold`: a hyphen at its end is noted and taken off.
    pub fn of(
        raw: &[char],
        at: usize,
        next: &[usize],
        fold: &dyn Fn(&[char]) -> Vec<char>,
    ) -> Segment {
        let last = raw.iter().rev().find(|c| !c.is_whitespace());
        let hyphen = matches!(last, Some('-' | '\u{2010}' | '\u{2011}' | '\u{AD}'));
        let mut chars = fold(raw);
        while chars
            .last()
            .is_some_and(|c| matches!(c, '-' | '\u{2010}' | '\u{2011}' | '\u{AD}'))
        {
            chars.pop();
        }
        Segment {
            chars,
            at,
            next: next.to_vec(),
            hyphen,
            long: false,
            head: 0,
        }
    }

    /// Moves the segment and the places it links to by `by`, so that the segments of several texts
    /// can be searched together.
    pub fn shift(&mut self, by: usize) {
        self.at += by;
        self.next.iter_mut().for_each(|n| *n += by);
    }

    /// Keeps only what a search over breaks for needles of at most `p` characters reads: the
    /// start of the segment up to its `p`-th character that is not a [`GAP`], and its end from
    /// the `p`-th such character from the end. (A head or a tail of such a needle holds fewer than
    /// `p` characters that are not gaps, so it lies inside those parts; a segment that long is
    /// never the middle of a needle.) The segment is left whole when the two parts would meet.
    pub fn trim(&mut self, p: usize) {
        let p = p.max(1);
        let real = self.chars.iter().filter(|c| **c != GAP).count();
        if self.long || real <= 2 * p + 2 {
            return;
        }
        let head_end = nth_real(self.chars.iter(), p).map_or(self.chars.len(), |i| i + 1);
        let tail_start = self.chars.len()
            - nth_real(self.chars.iter().rev(), p).map_or(self.chars.len(), |i| i + 1);
        let mut kept = Vec::with_capacity(head_end + self.chars.len() - tail_start);
        kept.extend_from_slice(&self.chars[..head_end]);
        kept.extend_from_slice(&self.chars[tail_start..]);
        self.chars = kept;
        self.head = head_end;
        self.long = true;
    }

    /// The start of the segment (all of it, or the kept start of a trimmed one).
    fn start(&self) -> &[char] {
        if self.long {
            &self.chars[..self.head]
        } else {
            &self.chars
        }
    }

    /// The end of the segment (all of it, or the kept end of a trimmed one).
    fn end(&self) -> &[char] {
        if self.long {
            &self.chars[self.head..]
        } else {
            &self.chars
        }
    }
}

/// The places among `segments` where a reader stops: segments that no segment of theirs is followed
/// by (the end of the text in reading order: the bottom of the last column, a lone run), and the
/// places where a reader starts: segments that follow none (the top of the first column). Their
/// `at`, each once, in order.
pub fn ends_and_starts(segments: &[Segment]) -> (Vec<usize>, Vec<usize>) {
    let places: std::collections::BTreeSet<usize> = segments.iter().map(|s| s.at).collect();
    let mut linked: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let mut followed: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    for s in segments {
        for n in &s.next {
            if places.contains(n) && *n != s.at {
                linked.insert(s.at);
                followed.insert(*n);
            }
        }
    }
    let ends = places
        .iter()
        .copied()
        .filter(|a| !linked.contains(a))
        .collect();
    let starts = places
        .iter()
        .copied()
        .filter(|a| !followed.contains(a))
        .collect();
    (ends, starts)
}

/// Where a run of text is drawn, for [`reading_order`]: the number of its line (lines numbered from
/// the top of the page), and where it starts and ends along the line, with the size of its text (an
/// em), in the same units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub line: usize,
    pub from: f64,
    pub to: f64,
    pub em: f64,
}

/// How many lines down the next line of a column is looked for (past an empty cell, a short gap in a
/// column); further down, the column has ended.
const COLUMN_LOOKAHEAD: usize = 64;

/// The order in which a reader reads runs of text (cells, the lines of a column): for each run, the
/// runs that may follow it (indices into `spots`). Runs are cut where the text jumps forward by an em
/// or more, so a run is a cell of a table or a line of a column.
///
/// - A run is followed by the next line of its column: the runs of the nearest line below it that
///   overlap it along the line.
/// - The bottom of a column (a run with no line of its column below it) is followed by the top of
///   the next column: the topmost runs of the nearest column to the right, at the line of the bottom
///   or above it. (The column of a run is the runs above it, line by line, that start or end within
///   an em of it; its edges are the farthest start and end among them.)
/// - So is a bottom whose runs below are none of its column: a footer, a merged total row or a
///   caption under the columns, that reaches into the next column or neither starts nor ends within
///   an em of the edges of the column. The bottom keeps its link to that line and gains the top of
///   the next column, as a reader reads the columns first and the line under them after.
///
/// A line end is never joined to the start of a line of another column or of a line further down,
/// so that words that a reader never reads together (a first name in one row of a table and a
/// surname in another, the end of one line and the start of one far below) are not read as a phrase.
pub fn reading_order(spots: &[Spot]) -> Vec<Vec<usize>> {
    let n = spots.len();
    let mut next: Vec<Vec<usize>> = vec![Vec::new(); n];
    if n < 2 {
        return next;
    }
    let ok = |v: f64| if v.is_finite() { v } else { 0.0 };
    let from = |i: usize| ok(spots[i].from);
    let to = |i: usize| ok(spots[i].to).max(from(i));
    let em = |i: usize| ok(spots[i].em).abs();
    // The lines from the top, each with its runs.
    let mut by_line: std::collections::BTreeMap<usize, Vec<usize>> =
        std::collections::BTreeMap::new();
    for (i, s) in spots.iter().enumerate() {
        by_line.entry(s.line).or_default().push(i);
    }
    let lines: Vec<Vec<usize>> = by_line.into_values().collect();
    let mut line_of = vec![0usize; n];
    for (l, runs) in lines.iter().enumerate() {
        for &i in runs {
            line_of[i] = l;
        }
    }
    let overlap = |a: usize, b: usize| from(a) <= to(b) && from(b) <= to(a);
    // The next line of each column.
    let mut prev: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..n {
        for runs in lines.iter().skip(line_of[i] + 1).take(COLUMN_LOOKAHEAD) {
            let below: Vec<usize> = runs.iter().copied().filter(|&j| overlap(i, j)).collect();
            if !below.is_empty() {
                for &j in &below {
                    prev[j].push(i);
                }
                next[i] = below;
                break;
            }
        }
    }
    // The edges of the column of each run, from the top down.
    let same = |a: usize, b: usize| {
        let e = em(a).max(em(b));
        (from(a) - from(b)).abs() <= e || (to(a) - to(b)).abs() <= e
    };
    let mut edge: Vec<f64> = (0..n).map(to).collect();
    let mut left: Vec<f64> = (0..n).map(from).collect();
    for runs in &lines {
        for &i in runs {
            for &p in &prev[i] {
                if same(p, i) {
                    edge[i] = edge[i].max(edge[p]);
                    left[i] = left[i].min(left[p]);
                }
            }
        }
    }
    // A run below `s` that starts or ends within an em of the edges of its column, and does not
    // reach `end` (the start of the next column, where there is one): it is of the column.
    let of_column = |s: usize, j: usize, end: f64| {
        let e = em(s).max(em(j));
        ((from(j) - left[s]).abs() <= e || (to(j) - edge[s]).abs() <= e) && to(j) < end
    };
    // The bottom of each column, followed by the top of the next column.
    let mut by_from: Vec<usize> = (0..n).collect();
    by_from.sort_by(|a, b| from(*a).total_cmp(&from(*b)).then(a.cmp(b)));
    let froms: Vec<f64> = by_from.iter().map(|i| from(*i)).collect();
    let mut jumps: Vec<(usize, Vec<usize>)> = Vec::new();
    for s in 0..n {
        // A run of the column that stays within its right edge cannot reach the next column.
        let within = edge[s] + em(s);
        if next[s]
            .iter()
            .any(|&j| to(j) <= within && of_column(s, j, f64::INFINITY))
        {
            continue;
        }
        let right = edge[s];
        let first = froms.partition_point(|f| *f <= right);
        let mut nearest: Option<f64> = None;
        let mut tops: Vec<usize> = Vec::new();
        for &t in &by_from[first..] {
            if nearest.is_some_and(|f| from(t) > f + em(t).max(em(s))) {
                break;
            }
            let top = line_of[t] <= line_of[s] && prev[t].iter().all(|p| from(*p) <= right);
            if top {
                nearest.get_or_insert(from(t));
                tops.push(t);
            }
        }
        let Some(start) = nearest else {
            continue;
        };
        if !next[s].iter().any(|&j| of_column(s, j, start)) {
            jumps.push((s, tops));
        }
    }
    for (s, tops) in jumps {
        next[s].extend(tops);
    }
    next
}

/// The index (in the order of `it`) of the `n`-th character that is not a [`GAP`].
fn nth_real<'a>(it: impl Iterator<Item = &'a char>, n: usize) -> Option<usize> {
    let mut seen = 0;
    for (i, c) in it.enumerate() {
        if *c != GAP {
            seen += 1;
            if seen == n {
                return Some(i);
            }
        }
    }
    None
}

/// Characters of scripts that are written without spaces between words: a line may break between
/// any two of them.
pub fn written_without_spaces(c: char) -> bool {
    matches!(
        c as u32,
        0x0E00..=0x0EFF
            | 0x1000..=0x109F
            | 0x1780..=0x17FF
            | 0x2E80..=0x2FDF
            | 0x3040..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFF9F
            | 0x20000..=0x3FFFF
    )
}

/// A word that a producer may break anywhere when it is wider than a line or a cell, without a
/// hyphen: one with a digit or a punctuation mark in it (an e-mail address, a web address, an
/// account or case number).
pub fn breaks_anywhere(word: &str) -> bool {
    key(word)
        .chars()
        .any(|c| c.is_numeric() || c.is_ascii_punctuation())
}

/// The places where a line or a column may cut a needle, as numbers of its folded characters
/// before the cut: after each of its words (the words folded one by one with `fold`), anywhere
/// inside a word with a digit or a punctuation mark ([`breaks_anywhere`]), and between any two
/// characters of a needle in a script written without spaces. When the folded words do not add up
/// to the folded needle, every place. (A cut joins only parts that a reader reads one after the
/// other: see [`split_over`].)
pub fn cuts(text: &str, folded_len: usize, fold: &dyn Fn(&str) -> usize) -> Vec<usize> {
    if text.chars().any(written_without_spaces) {
        return (1..folded_len).collect();
    }
    let mut out = Vec::new();
    let mut at = 0usize;
    for word in text.split_whitespace() {
        let len = fold(word);
        if breaks_anywhere(word) {
            out.extend(at + 1..at + len);
        }
        at += len;
        out.push(at);
    }
    if at != folded_len {
        return (1..folded_len).collect();
    }
    out.retain(|k| *k > 0 && *k < folded_len);
    out.dedup();
    out
}

/// A set of states `0..=p` of the matcher of a needle of `p` characters: state `j` is "the first
/// `j` characters of the needle are matched".
#[derive(Clone, PartialEq, Eq)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(p: usize) -> Bits {
        Bits(vec![0; p / 64 + 1])
    }

    fn set(&mut self, i: usize) {
        self.0[i / 64] |= 1 << (i % 64);
    }

    fn get(&self, i: usize) -> bool {
        self.0[i / 64] >> (i % 64) & 1 == 1
    }

    fn is_empty(&self) -> bool {
        self.0.iter().all(|w| *w == 0)
    }

    fn or_shifted(&mut self, other: &Bits, by: usize) {
        let (words, bits) = (by / 64, by % 64);
        for i in (words..self.0.len()).rev() {
            let lo = other.0[i - words];
            let mut v = lo << bits;
            if bits > 0 && i > words {
                v |= other.0[i - words - 1] >> (64 - bits);
            }
            self.0[i] |= v;
        }
    }

    fn and(&mut self, other: &Bits) {
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a &= *b;
        }
    }

    /// Adds the states of `other`; whether that added any.
    fn or(&mut self, other: &Bits) -> bool {
        let mut grew = false;
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            grew |= *b & !*a != 0;
            *a |= *b;
        }
        grew
    }

    fn unset(&mut self, i: usize) {
        self.0[i / 64] &= !(1 << (i % 64));
    }

    fn clear(&mut self) {
        self.0.iter_mut().for_each(|w| *w = 0);
    }
}

/// The matcher of a needle: a set of states moved character by character. A character of the
/// text matches the needle's character; a [`GAP`] (a code a font cannot map) may stand for none
/// to [`GAP_SPAN`] characters of it (`wild`), or for none (as it is).
struct Matcher {
    p: usize,
    masks: std::collections::HashMap<char, Bits>,
    /// The states `0..=p`, to cut off what moves past the end.
    all: Bits,
}

impl Matcher {
    fn new(pat: &[char]) -> Matcher {
        let p = pat.len();
        let mut masks: std::collections::HashMap<char, Bits> = std::collections::HashMap::new();
        for (j, c) in pat.iter().enumerate() {
            masks.entry(*c).or_insert_with(|| Bits::new(p)).set(j);
        }
        let mut all = Bits::new(p);
        (0..=p).for_each(|i| all.set(i));
        Matcher { p, masks, all }
    }

    fn step(&self, state: &Bits, c: char, wild: bool) -> Bits {
        let mut next = Bits::new(self.p);
        if c == GAP {
            if wild {
                for by in 0..=GAP_SPAN {
                    next.or_shifted(state, by);
                }
            }
        } else if let Some(mask) = self.masks.get(&c) {
            let mut on = state.clone();
            on.and(mask);
            next.or_shifted(&on, 1);
        }
        next.and(&self.all);
        next
    }

    /// The `k` such that some end of `text` matches the first `k` characters of the needle.
    fn ends(&self, text: &[char], wild: bool) -> Bits {
        let mut state = Bits::new(self.p);
        for c in text {
            state.set(0);
            state = self.step(&state, *c, wild);
        }
        state
    }

    /// The states reached from `start` by the whole of `text`.
    fn through(&self, start: &Bits, text: &[char], wild: bool) -> Bits {
        let mut state = start.clone();
        for c in text {
            if state.is_empty() {
                break;
            }
            state = self.step(&state, *c, wild);
        }
        state
    }
}

/// How a needle compares with segments of text: (found, possible). Found when the needle runs over
/// breaks between segments in the order a reader reads them: one segment ends with its first `k`
/// characters, whole segments hold the next parts, and a segment starts with the rest, each part a
/// segment that follows the part before it (`next`: the next line of its column, the top of the
/// next column, the next page). Every cut is at a place of `cuts`, or anywhere after a segment that
/// ended with a hyphen. Possible when that holds once each [`GAP`] may stand for none to
/// [`GAP_SPAN`] characters (a code a font cannot map, at a cut or anywhere in a part).
///
/// Only the start and the end of each segment are read (at most `pat.len()` characters that are not
/// gaps), and a segment is the middle of a needle only when it is shorter than the needle, so the
/// work is linear in the number of segments and links for each step of a chain.
pub fn split_over(segments: &[Segment], pat: &[char], cuts: &[usize]) -> (bool, bool) {
    let p = pat.len();
    if p < 2 || segments.len() < 2 {
        return (false, false);
    }
    let fwd = Matcher::new(pat);
    let reversed: Vec<char> = pat.iter().rev().copied().collect();
    let bwd = Matcher::new(&reversed);
    // The places a part may end at: the cuts, or anywhere after a hyphen.
    let (mut at_cut, mut anywhere) = (Bits::new(p), Bits::new(p));
    for k in 1..p {
        anywhere.set(k);
    }
    for k in cuts {
        if (1..p).contains(k) {
            at_cut.set(*k);
        }
    }
    // The places of the segments, and the places each one follows.
    let mut index: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for s in segments {
        let n = index.len();
        index.entry(s.at).or_insert(n);
    }
    let mut prev: Vec<Vec<usize>> = vec![Vec::new(); index.len()];
    for s in segments {
        let a = index[&s.at];
        for t in &s.next {
            if let Some(&b) = index.get(t) {
                if b != a {
                    prev[b].push(a);
                }
            }
        }
    }
    for p in &mut prev {
        p.sort_unstable();
        p.dedup();
    }
    let window = |text: &[char], from_end: bool| -> Vec<char> {
        // The part a head or a tail of the needle can lie in (see `Segment::trim`).
        if from_end {
            let start = nth_real(text.iter().rev(), p).map_or(0, |i| text.len() - 1 - i);
            text[start..].to_vec()
        } else {
            let end = nth_real(text.iter(), p).map_or(text.len(), |i| i + 1);
            text[..end].iter().rev().copied().collect()
        }
    };
    // For each place, the `k` such that a chain of the first `k` characters ends at its end:
    // [as it is, with gaps].
    let mut reach: Vec<[Bits; 2]> = vec![[Bits::new(p), Bits::new(p)]; index.len()];
    // The states that enter a place from the places it follows.
    let entering = |reach: &[[Bits; 2]], a: usize, mode: usize| -> Bits {
        let mut start = Bits::new(p);
        for b in &prev[a] {
            start.or(&reach[*b][mode]);
        }
        start
    };
    // Heads: the end of a segment.
    for s in segments {
        if s.chars.is_empty() || s.next.is_empty() {
            continue;
        }
        let tail = window(s.end(), true);
        let mut exact = fwd.ends(&tail, false);
        let mut wild = if tail.contains(&GAP) {
            fwd.ends(&tail, true)
        } else {
            exact.clone()
        };
        let allowed = if s.hyphen { &anywhere } else { &at_cut };
        exact.and(allowed);
        wild.and(allowed);
        let a = index[&s.at];
        reach[a][0].or(&exact);
        reach[a][1].or(&wild);
    }
    // Middles: whole segments shorter than the needle, chained until nothing new is reached.
    let middles: Vec<(&Segment, usize)> = segments
        .iter()
        .filter(|s| {
            !s.long
                && !s.chars.is_empty()
                && !s.next.is_empty()
                && s.chars.iter().filter(|c| **c != GAP).count() + 2 <= p
        })
        .map(|s| (s, index[&s.at]))
        .filter(|(_, a)| !prev[*a].is_empty())
        .collect();
    loop {
        let mut changed = false;
        for (m, a) in &middles {
            for mode in 0..2 {
                let mut start = entering(&reach, *a, mode);
                start.and(&anywhere);
                if start.is_empty() {
                    continue;
                }
                let mut end = fwd.through(&start, &m.chars, mode == 1);
                end.and(if m.hyphen { &anywhere } else { &at_cut });
                changed |= reach[*a][mode].or(&end);
            }
        }
        if !changed {
            break;
        }
    }
    // Tails: the start of a segment holds the rest of the needle.
    let (mut found, mut possible) = (false, false);
    for s in segments {
        let a = index[&s.at];
        if s.chars.is_empty() || prev[a].is_empty() {
            continue;
        }
        let (into, into_wild) = (entering(&reach, a, 0), entering(&reach, a, 1));
        if into.is_empty() && into_wild.is_empty() {
            continue;
        }
        let head = window(s.start(), false);
        let exact = bwd.ends(&head, false);
        let wild = if head.contains(&GAP) {
            bwd.ends(&head, true)
        } else {
            exact.clone()
        };
        for m in 1..p {
            let k = p - m;
            if exact.get(m) && into.get(k) {
                found = true;
            }
            if wild.get(m) && into_wild.get(k) {
                possible = true;
            }
        }
        if found {
            break;
        }
    }
    (found, possible || found)
}

// The combining mark of a spacing accent (a glyph of its own that a producer draws over or under a
/// letter, as TeX's OT1 encoding and old producers build accented letters), as Poppler turns an
/// accent over a letter into the combining mark of that letter.
pub fn spacing_accent(c: char) -> Option<char> {
    let m = match c {
        '`' | '\u{2CB}' => '\u{300}',
        '\u{B4}' | '\u{2CA}' => '\u{301}',
        '^' | '\u{2C6}' => '\u{302}',
        '~' | '\u{2DC}' => '\u{303}',
        '\u{AF}' | '\u{2C9}' => '\u{304}',
        '\u{2D8}' => '\u{306}',
        '\u{2D9}' => '\u{307}',
        '\u{A8}' => '\u{308}',
        '\u{2DA}' => '\u{30A}',
        '\u{2DD}' => '\u{30B}',
        '\u{2C7}' => '\u{30C}',
        '\u{B8}' => '\u{327}',
        '\u{2DB}' => '\u{328}',
        _ => return None,
    };
    Some(m)
}

/// A combining mark (the diacritics blocks of Unicode).
pub fn is_mark(c: char) -> bool {
    matches!(
        c as u32,
        0x300..=0x36F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

/// The readings of a text whose accents are drawn as glyphs of their own: each spacing accent (and
/// each combining mark that does not follow a letter) joined as the combining mark to the letter
/// before it, and, in a second reading, to the letter after it (the order of the stream does not
/// say which letter it sits over; TeX draws the accent first). White space between the accent and
/// the letter is taken out. Empty when the text has no such accent.
pub fn accent_readings(text: &[char]) -> Vec<Vec<char>> {
    let stray = |i: usize| -> bool {
        let c = text[i];
        spacing_accent(c).is_some()
            || is_mark(c) && !(i > 0 && (text[i - 1].is_alphanumeric() || is_mark(text[i - 1])))
    };
    if !(0..text.len()).any(stray) {
        return Vec::new();
    }
    let mark = |c: char| spacing_accent(c).unwrap_or(c);
    // Joined to the letter before.
    let mut before: Vec<char> = Vec::with_capacity(text.len());
    for (i, c) in text.iter().enumerate() {
        if stray(i) {
            let mut j = before.len();
            while j > 0 && before[j - 1].is_whitespace() {
                j -= 1;
            }
            if j > 0 && (before[j - 1].is_alphanumeric() || is_mark(before[j - 1])) {
                before.truncate(j);
                before.push(mark(*c));
                continue;
            }
        }
        before.push(*c);
    }
    // Joined to the letter after.
    let mut after: Vec<char> = Vec::with_capacity(text.len());
    let mut pending: Vec<char> = Vec::new();
    let mut skipped: Vec<char> = Vec::new();
    for (i, c) in text.iter().enumerate() {
        if stray(i) {
            pending.push(*c);
            continue;
        }
        if !pending.is_empty() && c.is_whitespace() {
            skipped.push(*c);
            continue;
        }
        if !pending.is_empty() && c.is_alphanumeric() {
            after.push(*c);
            after.extend(pending.drain(..).map(mark));
            skipped.clear();
            continue;
        }
        after.append(&mut pending);
        after.append(&mut skipped);
        after.push(*c);
    }
    after.append(&mut pending);
    after.append(&mut skipped);
    let mut out = vec![before];
    if after != out[0] {
        out.push(after);
    }
    out
}

/// A character of a script written from right to left (Hebrew, Arabic, Syriac, Thaana, N'Ko and
/// the others of those blocks), not a digit or a mark.
pub fn is_rtl(c: char) -> bool {
    let u = c as u32;
    let block = matches!(
        u,
        0x590..=0x8FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF
    );
    block && !c.is_numeric() && !is_mark(c) && !matches!(u, 0x610..=0x61A | 0x64B..=0x65F | 0x670)
}

/// The text with each stretch of right-to-left writing turned around, unit by unit (`starts[i]`:
/// character `i` starts a unit, the characters of one glyph), with the numbers in it kept left to
/// right: the logical order of text drawn in visual order, as Poppler and pdfminer reorder a
/// right-to-left line. A stretch runs from a right-to-left character to the last one before a
/// letter of a left-to-right script. `None` when the text has no right-to-left character.
pub fn rtl_reversed(text: &[char], starts: &[bool]) -> Option<Vec<char>> {
    turn_rtl(text, starts, false)
}

/// [`rtl_reversed`] word by word: each right-to-left word turned around on its own, the words left
/// in place. (A reader that put the words of a line in logical order but kept the glyphs of each
/// word in the order they are drawn, as PDFium does with some producers.)
pub fn rtl_words_reversed(text: &[char], starts: &[bool]) -> Option<Vec<char>> {
    turn_rtl(text, starts, true)
}

fn turn_rtl(text: &[char], starts: &[bool], words: bool) -> Option<Vec<char>> {
    if !text.iter().any(|c| is_rtl(*c)) {
        return None;
    }
    // The units: (from, to) ranges of characters.
    let mut units: Vec<(usize, usize)> = Vec::new();
    for i in 0..text.len() {
        if i == 0 || starts.get(i).copied().unwrap_or(true) || units.is_empty() {
            units.push((i, i + 1));
        } else if let Some(u) = units.last_mut() {
            u.1 = i + 1;
        }
    }
    let kind = |u: &(usize, usize)| -> u8 {
        let cs = &text[u.0..u.1];
        if cs.iter().any(|c| is_rtl(*c)) {
            2
        } else if cs.iter().any(|c| c.is_alphabetic() && !is_mark(*c)) {
            1
        } else {
            0
        }
    };
    let kinds: Vec<u8> = units.iter().map(kind).collect();
    let digit = |u: &(usize, usize)| text[u.0..u.1].iter().all(|c| c.is_numeric());
    let mut order: Vec<usize> = (0..units.len()).collect();
    let mut i = 0;
    while i < units.len() {
        if kinds[i] != 2 {
            i += 1;
            continue;
        }
        // The stretch: up to the last RTL unit before a left-to-right letter.
        let mut last = i;
        let mut j = i + 1;
        while j < units.len()
            && kinds[j] != 1
            && !(words
                && text[units[j].0..units[j].1]
                    .iter()
                    .any(|c| c.is_whitespace()))
        {
            if kinds[j] == 2 {
                last = j;
            }
            j += 1;
        }
        order[i..=last].reverse();
        // Numbers read left to right again.
        let mut a = i;
        while a <= last {
            if digit(&units[order[a]]) {
                let mut b = a;
                while b < last && digit(&units[order[b + 1]]) {
                    b += 1;
                }
                order[a..=b].reverse();
                a = b + 1;
            } else {
                a += 1;
            }
        }
        i = last + 1;
    }
    let mut out = Vec::with_capacity(text.len());
    for u in order {
        out.extend_from_slice(&text[units[u].0..units[u].1]);
    }
    Some(out)
}

/// A letter with a stroke or without its dot, as the letter (diacritics that Unicode does not
/// decompose).
fn unstroked(c: char) -> Option<char> {
    Some(match c {
        'ø' => 'o',
        'Ø' => 'O',
        'ł' => 'l',
        'Ł' => 'L',
        'đ' => 'd',
        'Đ' => 'D',
        'ħ' => 'h',
        'Ħ' => 'H',
        'ı' => 'i',
        'ȷ' => 'j',
        'ŧ' => 't',
        'Ŧ' => 'T',
        'ƀ' => 'b',
        'ɨ' => 'i',
        'ʉ' => 'u',
        'ǥ' => 'g',
        'ƶ' => 'z',
        _ => return None,
    })
}

/// The text with its diacritics taken out: combining marks, spacing accents and the other spacing
/// modifier symbols dropped, and letters with a stroke as the plain letter. Meant for text that is
/// folded already (NFKD), for both the needle and the text: an extra reading, so that an accent a
/// producer drew as a glyph of its own, wherever it sits, cannot hide a name.
pub fn bare(text: &[char]) -> Vec<char> {
    text.iter()
        .filter(|c| {
            !(is_mark(**c)
                || spacing_accent(**c).is_some()
                || matches!(**c as u32, 0x2C2..=0x2DF | 0x2E5..=0x2FF))
        })
        .map(|c| unstroked(*c).unwrap_or(*c))
        .collect()
}

/// Whether [`bare`] changes the text.
pub fn has_diacritics(text: &[char]) -> bool {
    text.iter().any(|c| is_diacritic(*c))
}

/// Whether [`bare`] takes out or changes the character.
pub fn is_diacritic(c: char) -> bool {
    is_mark(c)
        || spacing_accent(c).is_some()
        || matches!(c as u32, 0x2C2..=0x2DF | 0x2E5..=0x2FF)
        || unstroked(c).is_some()
}

/// A character that the reading without diacritics takes out of a text: a combining mark, a
/// spacing accent, a spacing modifier symbol.
fn dropped_mark(c: char) -> bool {
    is_mark(c) || spacing_accent(c).is_some() || matches!(c as u32, 0x2C2..=0x2DF | 0x2E5..=0x2FF)
}

/// Whether `pat` (a needle folded with [`key`], white space out, and read without diacritics:
/// [`bare`]) is in `text` (a text read through fonts, folded with [`key`], white space kept, a code
/// its font cannot map as a [`GAP`]) read without diacritics, where that reading can only be an
/// accent that a producer drew as a glyph of its own:
///
/// - the match is whole tokens: before and after it lies white space, a character that is not a
///   letter or a digit, or the end of the text ("René" is not found in "Irene");
/// - a spacing accent, a combining mark or a spacing modifier lies inside the match, or right
///   before or after it with no white space between ("Hågen" is not found in "Hagen").
///
/// With `wild`, a gap may stand for none to [`GAP_SPAN`] characters of the needle, and for such a
/// mark.
pub fn bare_match(text: &[char], pat: &[char], wild: bool) -> bool {
    let p = pat.len();
    if p == 0 || !text.iter().any(|c| dropped_mark(*c) || wild && *c == GAP) {
        return false;
    }
    /// A character the reading keeps, and what lies around it.
    struct Kept {
        c: char,
        /// A token starts here.
        start: bool,
        /// A token ends here.
        end: bool,
        /// A mark lies between the character kept before and this one.
        mark_before: bool,
        /// Marks lie right before this one.
        attached_before: bool,
        /// Marks lie right after this one.
        attached_after: bool,
        /// The character kept before lies right before this one (no white space between).
        joined: bool,
    }
    let mut kept: Vec<Kept> = Vec::with_capacity(text.len());
    let mut last: Option<char> = None;
    let (mut marks, mut attached, mut adjacent) = (false, false, false);
    for (i, &c) in text.iter().enumerate() {
        // A spacing accent in the folded form is a space and a combining mark: the space is part
        // of the accent.
        if c.is_whitespace() && text.get(i + 1).is_some_and(|n| dropped_mark(*n)) {
            continue;
        }
        if dropped_mark(c) {
            marks = true;
            attached = true;
            if adjacent {
                if let Some(k) = kept.last_mut() {
                    k.attached_after = true;
                }
            }
            continue;
        }
        if adjacent {
            if let Some(k) = kept.last_mut() {
                k.end = !c.is_alphanumeric();
            }
        }
        if c.is_whitespace() {
            (attached, adjacent) = (false, false);
            last = Some(c);
            continue;
        }
        kept.push(Kept {
            c: unstroked(c).unwrap_or(c),
            start: last.is_none_or(|l| !l.is_alphanumeric()),
            end: true,
            mark_before: marks,
            attached_before: attached,
            attached_after: false,
            joined: adjacent,
        });
        (marks, attached, adjacent) = (false, false, true);
        last = Some(c);
    }
    let m = Matcher::new(pat);
    // The states of matches with no mark inside yet, and of those with one.
    let (mut plain, mut marked) = (Bits::new(p), Bits::new(p));
    for k in &kept {
        if !k.joined {
            // A whole match ended at the token before.
            plain.unset(p);
            marked.unset(p);
        }
        if k.mark_before {
            marked.or(&plain);
            plain.clear();
        }
        if k.start {
            if k.attached_before {
                marked.set(0);
            } else {
                plain.set(0);
            }
        }
        if plain.is_empty() && marked.is_empty() {
            continue;
        }
        let stepped = m.step(&plain, k.c, wild);
        marked = m.step(&marked, k.c, wild);
        if wild && k.c == GAP {
            marked.or(&stepped);
            plain.clear();
        } else {
            plain = stepped;
        }
        if k.end && (marked.get(p) || plain.get(p) && k.attached_after) {
            return true;
        }
    }
    false
}

/// Whether `pat` could be in `hay`, if every [`GAP`] stood for 0 to [`GAP_SPAN`]
/// characters of the pattern. It is false when there is no gap. This is what decides between
/// "the text does not hold the phrase" and "the text may hold it, but a font hides it".
pub fn could_match(hay: &[char], pat: &[char]) -> bool {
    if pat.is_empty() {
        return false;
    }
    let p = pat.len();
    // A match that uses a gap lies near it: look at the stretches around the gaps.
    let mut windows: Vec<(usize, usize)> = Vec::new();
    for (g, c) in hay.iter().enumerate() {
        if *c != GAP {
            continue;
        }
        let (lo, hi) = (g.saturating_sub(p), (g + p + 1).min(hay.len()));
        match windows.last_mut() {
            Some(w) if lo <= w.1 => w.1 = w.1.max(hi),
            _ => windows.push((lo, hi)),
        }
    }
    let mut state = vec![false; p + 1];
    let mut next = vec![false; p + 1];
    for (lo, hi) in windows {
        state.iter_mut().for_each(|x| *x = false);
        for &h in &hay[lo..hi] {
            next.iter_mut().for_each(|x| *x = false);
            next[0] = true;
            for j in 0..p {
                if !(state[j] || j == 0) {
                    continue;
                }
                if h == GAP {
                    for k in 0..=GAP_SPAN {
                        if j + k <= p {
                            next[j + k] = true;
                        }
                    }
                } else if pat[j] == h {
                    next[j + 1] = true;
                }
            }
            if next[p] {
                return true;
            }
            std::mem::swap(&mut state, &mut next);
        }
    }
    false
}

/// The text of rich text or XML: tags taken out (replaced by `gap`), entities decoded.
pub fn strip_markup(s: &str, gap: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if let Some(body) = rest.strip_prefix("<![CDATA[") {
            let end = body.find("]]>").unwrap_or(body.len());
            out.push_str(&body[..end]);
            rest = body.get(end + 3..).unwrap_or("");
        } else if c == '<' {
            match rest.find('>') {
                Some(e) => {
                    out.push_str(gap);
                    rest = &rest[e + 1..];
                }
                None => {
                    out.push_str(rest);
                    break;
                }
            }
        } else if c == '&' {
            // A reference runs to its `;` over name characters, however long (XML allows any
            // number of leading zeros in a character reference).
            let name_len: usize = rest[1..]
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '#')
                .map(char::len_utf8)
                .sum();
            let semi = rest[1 + name_len..]
                .starts_with(';')
                .then_some(1 + name_len);
            match semi.and_then(|e| entity(&rest[1..e]).map(|d| (d, e))) {
                Some((d, e)) => {
                    out.push(d);
                    rest = &rest[e + 1..];
                }
                None => {
                    out.push('&');
                    rest = &rest[1..];
                }
            }
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The values of the attributes in the tags of rich text or XML, with entities decoded.
pub fn markup_attributes(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(lt) = rest.find('<') {
        let tag = &rest[lt + 1..];
        let end = tag.find('>').unwrap_or(tag.len());
        let mut body = &tag[..end];
        while let Some(eq) = body.find('=') {
            let after = body[eq + 1..].trim_start();
            let Some(q) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else {
                body = &body[eq + 1..];
                continue;
            };
            let inner = &after[1..];
            let close = inner.find(q).unwrap_or(inner.len());
            let v = strip_markup(&inner[..close], "");
            if !v.is_empty() {
                out.push(v);
            }
            body = inner.get(close + 1..).unwrap_or("");
        }
        rest = tag.get(end + 1..).unwrap_or("");
    }
    out
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{A0}'),
        _ => {
            let n = name.strip_prefix('#')?;
            let v = match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_reference_with_many_leading_zeros_is_undone() {
        assert_eq!(strip_markup("N&#0000000111;rdmann", ""), "Nordmann");
        assert_eq!(strip_markup("a&#x000000000041;b", ""), "aAb");
        // Not a reference: kept as it is.
        assert_eq!(strip_markup("a & b; c &#;", ""), "a & b; c &#;");
    }

    #[test]
    fn the_fold_of_a_secret_is_the_fold_of_a_text() {
        for text in [
            "Ola Nordmann",
            "\u{FF2F}\u{FF4C}\u{FF41} Nord-mann",
            "STRA\u{DF}E \u{FB00}",
            "A\u{30A}se\u{AD}\u{200B} x",
            "\u{1D5AE}\u{1D5C5}",
        ] {
            assert_eq!(strip_norm_secret(text), strip_norm(text), "{text:?}");
        }
    }

    fn fold_raw(raw: &[char]) -> Vec<char> {
        strip_norm(&raw.iter().collect::<String>())
            .chars()
            .collect()
    }

    /// Segments of `texts` with the links given: `(text, the indices that follow it)`.
    fn linked(texts: &[(&str, &[usize])]) -> Vec<Segment> {
        texts
            .iter()
            .enumerate()
            .map(|(at, (t, next))| Segment::of(&t.chars().collect::<Vec<_>>(), at, next, &fold_raw))
            .collect()
    }

    /// Segments of `texts`, each followed by the next one: lines a reader reads one after the
    /// other.
    fn segs(texts: &[&str]) -> Vec<Segment> {
        let next: Vec<Vec<usize>> = (0..texts.len())
            .map(|i| {
                if i + 1 < texts.len() {
                    vec![i + 1]
                } else {
                    vec![]
                }
            })
            .collect();
        let pairs: Vec<(&str, &[usize])> = texts
            .iter()
            .zip(&next)
            .map(|(t, n)| (*t, n.as_slice()))
            .collect();
        linked(&pairs)
    }

    fn needle(text: &str) -> (Vec<char>, Vec<usize>) {
        let folded: Vec<char> = strip_norm(text).chars().collect();
        let c = cuts(text, folded.len(), &|w| strip_norm(w).chars().count());
        (folded, c)
    }

    #[test]
    fn a_needle_cut_by_a_line_break_is_found_between_its_words() {
        let (pat, c) = needle("Ola Nordmann");
        assert_eq!(c, [3]);
        let found = |texts: &[&str]| split_over(&segs(texts), &pat, &c);
        assert_eq!(
            found(&["said to be Ola ", "Nordmann went home"]),
            (true, true)
        );
        // In any order of the stream, as long as a reader reads the one after the other.
        assert_eq!(
            split_over(
                &linked(&[
                    ("Nordmann went home", &[]),
                    ("x", &[]),
                    ("said to be Ola", &[0])
                ]),
                &pat,
                &c
            ),
            (true, true)
        );
        // Not when the reader does not go on from the one to the other: a line far below, a
        // row of a table that another row follows, the line before.
        assert_eq!(
            split_over(
                &linked(&[
                    ("said to be Ola", &[1]),
                    ("x", &[]),
                    ("Nordmann went home", &[])
                ]),
                &pat,
                &c
            ),
            (false, false)
        );
        assert_eq!(
            found(&["Nordmann went home", "said to be Ola"]),
            (false, false)
        );
        // Not at the right ends.
        assert_eq!(found(&["Ola was here", "and Nordmann"]), (false, false));
        // Inside a word, without a hyphen, a break is not a cut.
        assert_eq!(
            found(&["said to be Ola Nord", "mann went home"]),
            (false, false)
        );
        // With a hyphen at the end of the line, any cut.
        assert_eq!(
            found(&["said to be Ola Nord-", "mann went home"]),
            (true, true)
        );
        // A gap may be the missing letter: possible, not found.
        assert_eq!(
            found(&["said to be O\u{FFFD}a", "Nordmann went home"]),
            (false, true)
        );
        // One line is not read over a break of its own.
        let (rev, rc) = needle("Nordmann Ola");
        assert_eq!(
            split_over(&segs(&["Ola Nordmann"]), &rev, &rc),
            (false, false)
        );
        let looped = linked(&[("Ola Nordmann", &[0]), ("x", &[])]);
        assert_eq!(split_over(&looped, &rev, &rc), (false, false));
    }

    #[test]
    fn a_needle_in_a_script_without_spaces_may_be_cut_anywhere() {
        let (pat, c) = needle("山田太郎");
        assert_eq!(c, [1, 2, 3]);
        assert_eq!(
            split_over(&segs(&["山田", "太郎です"]), &pat, &c),
            (true, true)
        );
        // A needle whose words do not fold to its folded form is cut anywhere.
        assert_eq!(cuts("a b", 5, &|_| 1), [1, 2, 3, 4]);
    }

    #[test]
    fn a_word_with_digits_or_punctuation_may_be_cut_anywhere() {
        // An e-mail address, an account number: every place inside the word.
        let (pat, c) = needle("ola.nordmann@example.com");
        assert_eq!(c, (1..pat.len()).collect::<Vec<_>>());
        assert_eq!(
            split_over(
                &segs(&["skriv til ola.nordmann@exam", "ple.com i dag"]),
                &pat,
                &c
            ),
            (true, true)
        );
        let (pat, c) = needle("86011117947");
        assert_eq!(
            split_over(&segs(&["fra konto 8601", "1117947 den 3. mars"]), &pat, &c),
            (true, true)
        );
        // Only between parts a reader reads one after the other.
        assert_eq!(
            split_over(
                &linked(&[("fra konto 8601", &[]), ("1117947 den 3. mars", &[])]),
                &pat,
                &c
            ),
            (false, false)
        );
        // Words of letters only are cut after the word, and inside a word with a digit only.
        let (pat, c) = needle("Ola Nordmann 4711");
        assert_eq!(c, [3, 11, 12, 13, 14]);
        assert_eq!(
            split_over(
                &segs(&["said to be Ola Nordmann 47", "11 went home"]),
                &pat,
                &c
            ),
            (true, true)
        );
        assert_eq!(
            split_over(&segs(&["said to be Ola Nord", "mann 4711"]), &pat, &c),
            (false, false)
        );
        assert!(breaks_anywhere("a.b") && breaks_anywhere("x1") && !breaks_anywhere("Ola"));
    }

    #[test]
    fn a_needle_may_run_over_any_number_of_breaks() {
        let (pat, c) = needle("Ola Nordmann Hansen");
        // Three lines of a narrow cell, drawn line by line across the table: the middle line is
        // a segment of its own, whole, and each line of the cell follows the one above it.
        assert_eq!(
            split_over(
                &linked(&[
                    ("Ola", &[2]),
                    ("Alpha beta gamma", &[3]),
                    ("Nordmann", &[4]),
                    ("delta epsilon", &[5]),
                    ("Hansen", &[]),
                    ("zeta", &[]),
                ]),
                &pat,
                &c
            ),
            (true, true)
        );
        // In any order of the stream.
        assert_eq!(
            split_over(
                &linked(&[
                    ("Hansen went", &[]),
                    ("Nordmann", &[0]),
                    ("said to be Ola", &[1])
                ]),
                &pat,
                &c
            ),
            (true, true)
        );
        // The middle must be the whole segment.
        assert_eq!(
            split_over(
                &segs(&["said to be Ola", "Nordmann x", "Hansen went"]),
                &pat,
                &c
            ),
            (false, false)
        );
        // Each part follows the part before it.
        assert_eq!(
            split_over(
                &linked(&[("Ola", &[1]), ("Nordmann", &[]), ("Hansen", &[])]),
                &pat,
                &c
            ),
            (false, false)
        );
        assert_eq!(
            split_over(
                &linked(&[("Ola", &[2]), ("Nordmann", &[]), ("Hansen", &[1])]),
                &pat,
                &c
            ),
            (false, false)
        );
        // A middle broken with a hyphen may be cut anywhere.
        assert_eq!(
            split_over(&segs(&["said to be Ola", "Nord-", "mann Hansen"]), &pat, &c),
            (true, true)
        );
        // Four parts.
        let (pat4, c4) = needle("Ola Nordmann Hansen Berg");
        assert_eq!(
            split_over(
                &segs(&["x Ola", "Nordmann", "Hansen", "Berg y"]),
                &pat4,
                &c4
            ),
            (true, true)
        );
        // The middles in the opposite order of the stream: one is reached only after the other.
        assert_eq!(
            split_over(
                &linked(&[
                    ("Berg y", &[]),
                    ("Hansen", &[0]),
                    ("Nordmann", &[1]),
                    ("x Ola", &[2])
                ]),
                &pat4,
                &c4
            ),
            (true, true)
        );
    }

    #[test]
    fn a_gap_at_a_cut_may_stand_for_several_characters() {
        let (pat, c) = needle("Bijl Nordmann");
        // "ij" is one glyph the font cannot map: a gap at the end of the head stands for two
        // letters. Possible, never found.
        assert_eq!(
            split_over(
                &segs(&["said to be B\u{FFFD}l", "Nordmann went home"]),
                &pat,
                &c
            ),
            (false, true)
        );
        // At the start of the tail, and in a middle.
        let (pat3, c3) = needle("Ola Nordmann Hansen");
        assert_eq!(
            split_over(&segs(&["x Ola", "\u{FFFD}rdmann", "Hansen y"]), &pat3, &c3),
            (false, true)
        );
        assert_eq!(
            split_over(&segs(&["x Ola", "Nordmann", "\u{FFFD}en y"]), &pat3, &c3),
            (false, true)
        );
        // Nine letters behind one gap: no.
        assert_eq!(
            split_over(
                &segs(&["said to be \u{FFFD}", "Nordmann went home"]),
                &needle("Abcdefghij Nordmann").0,
                &needle("Abcdefghij Nordmann").1
            ),
            (false, false)
        );
    }

    #[test]
    fn a_trimmed_segment_keeps_what_a_search_over_breaks_reads() {
        let (pat, c) = needle("Ola Nordmann");
        let long = format!("{} Ola", "word ".repeat(200));
        let mut s = segs(&[long.as_str(), "Nordmann went home"]);
        let before = split_over(&s, &pat, &c);
        s.iter_mut().for_each(|x| x.trim(pat.len()));
        assert!(s[0].chars.len() < 40, "{}", s[0].chars.len());
        assert_eq!(split_over(&s, &pat, &c), before);
        assert_eq!(before, (true, true));
        // A trimmed segment is never a middle, and its start and end do not join.
        let (pat3, c3) = needle("Ola Nordmann Hansen");
        let mid = format!("Nordmann {} Hansen", "word ".repeat(200));
        let mut t = segs(&["x Ola", mid.as_str(), "y"]);
        t.iter_mut().for_each(|x| x.trim(pat3.len()));
        assert_eq!(split_over(&t, &pat3, &c3), (false, false));
    }

    /// Runs on lines, `(line, from, to)` in points, text of 12 points.
    fn spots(runs: &[(usize, f64, f64)]) -> Vec<Spot> {
        runs.iter()
            .map(|(line, from, to)| Spot {
                line: *line,
                from: *from,
                to: *to,
                em: 12.0,
            })
            .collect()
    }

    #[test]
    fn a_reader_goes_on_with_the_next_line_of_the_column_and_then_the_next_column() {
        // Prose: each line is followed by the line below, and only by it.
        let prose = reading_order(&spots(&[
            (0, 72.0, 300.0),
            (1, 72.0, 280.0),
            (2, 72.0, 310.0),
        ]));
        assert_eq!(prose, [vec![1], vec![2], vec![]]);
        // Two columns with a heading over both: down the left column, then the top of the
        // right one (not the heading, not a line of the right column further down).
        let two = reading_order(&spots(&[
            (0, 150.0, 450.0), // 0: heading
            (1, 72.0, 290.0),  // 1: left
            (1, 320.0, 540.0), // 2: right
            (2, 72.0, 285.0),  // 3: left
            (2, 320.0, 530.0), // 4: right
            (3, 72.0, 120.0),  // 5: left, a short last line
            (3, 320.0, 540.0), // 6: right
        ]));
        assert_eq!(two[0], [1, 2]);
        assert_eq!(two[1], [3]);
        assert_eq!(two[3], [5]);
        assert_eq!(two[5], [2]);
        assert_eq!(two[2], [4]);
        assert_eq!(two[6], Vec::<usize>::new());
        // A table, first name, surname and phone in cells of their own: each cell is followed by
        // the cell below it, the bottom of a column by the top of the next column. A first name
        // is never followed by the surname of another row.
        let table = reading_order(&spots(&[
            (0, 72.0, 90.0),   // 0: Ola
            (0, 192.0, 220.0), // 1: Berg
            (0, 312.0, 370.0), // 2: 22 33 44 55
            (1, 72.0, 95.0),   // 3: Kari
            (1, 192.0, 245.0), // 4: Nordmann
            (1, 312.0, 370.0), // 5: 91 12 34 56
            (2, 72.0, 90.0),   // 6: Per
            (2, 192.0, 230.0), // 7: Hansen
            (2, 312.0, 370.0), // 8: 47 11 22 33
        ]));
        assert_eq!(table[0], [3]);
        assert_eq!(table[3], [6]);
        assert_eq!(table[6], [1]);
        assert_eq!(table[1], [4]);
        assert_eq!(table[7], [2]);
        assert_eq!(table[8], Vec::<usize>::new());
        // A column skips a line where it has no cell.
        let gap = reading_order(&spots(&[
            (0, 72.0, 90.0),
            (1, 200.0, 260.0),
            (2, 72.0, 95.0),
        ]));
        assert_eq!(gap[0], [2]);
        // Two columns with a footer under both: the bottom of the left column keeps the footer
        // and also goes on with the top of the right column; the bottom of the right one keeps
        // the footer only.
        let footer = reading_order(&spots(&[
            (0, 72.0, 240.0),  // 0: left
            (0, 320.0, 480.0), // 1: right
            (1, 72.0, 235.0),  // 2: left, the bottom
            (1, 320.0, 470.0), // 3: right, the bottom
            (2, 150.0, 500.0), // 4: footer
        ]));
        assert_eq!(footer[0], [2]);
        assert_eq!(footer[2], [4, 1]);
        assert_eq!(footer[1], [3]);
        assert_eq!(footer[3], [4]);
        // A table with a merged total row that starts where the first column starts but reaches
        // past it: the bottom of the first column goes on with the total and the second column.
        let total = reading_order(&spots(&[
            (0, 72.0, 130.0),  // 0: Per Hansen
            (0, 250.0, 380.0), // 1: Nordmann-utvalget, leder
            (1, 72.0, 90.0),   // 2: Ola
            (1, 250.0, 330.0), // 3: til ombygging
            (2, 72.0, 330.0),  // 4: Totalt ...
        ]));
        assert_eq!(total[2], [4, 1]);
        assert_eq!(total[3], [4]);
        // A line below that starts or ends at the column's edges, and stays out of the next
        // column, is the column going on: no jump. A line that does neither (centred) is not of
        // the column.
        let more = reading_order(&spots(&[
            (0, 72.0, 240.0),  // 0: left
            (0, 320.0, 480.0), // 1: right
            (1, 72.0, 140.0),  // 2: left, a short line
            (2, 72.0, 240.0),  // 3: left, a full line
            (3, 130.0, 190.0), // 4: centred under the left column
        ]));
        assert_eq!(more[0], [2]);
        assert_eq!(more[2], [3]);
        assert_eq!(more[3], [4, 1]);
        // The edges of a column are carried down: under an indented line, a short line at the
        // column's left edge is still the column going on.
        let indent = reading_order(&spots(&[
            (0, 72.0, 240.0),  // 0: left
            (0, 320.0, 480.0), // 1: right
            (1, 100.0, 240.0), // 2: left, indented
            (2, 72.0, 150.0),  // 3: left, a short line at the left edge
        ]));
        assert_eq!(indent[2], [3]);
        // Where reading stops and starts.
        let segments: Vec<Segment> = table
            .iter()
            .enumerate()
            .map(|(at, next)| Segment::of(&['x'], at, next, &fold_raw))
            .collect();
        assert_eq!(ends_and_starts(&segments), (vec![8], vec![0]));
    }
    #[test]
    fn spacing_accents_are_joined_to_the_letter_before_or_after() {
        let readings = |t: &str| -> Vec<String> {
            accent_readings(&t.chars().collect::<Vec<_>>())
                .into_iter()
                .map(|r| r.into_iter().collect())
                .collect()
        };
        // A grave after the e it sits over (q3a), a circumflex after the i.
        assert!(readings("Gise`le").contains(&"Gise\u{300}le".to_owned()));
        assert!(readings("Benoi\u{2C6}t").contains(&"Benoi\u{302}t".to_owned()));
        // TeX draws the accent first: J´erˆome.
        assert!(readings("J\u{B4}er\u{2C6}ome").contains(&"Je\u{301}ro\u{302}me".to_owned()));
        // A combining mark before its letter, and one after a space.
        assert!(readings("x \u{301}erome").contains(&"x e\u{301}rome".to_owned()));
        assert!(readings("Gise \u{300}le").contains(&"Gise\u{300}le".to_owned()));
        // Under the key, both match the needle.
        let k = |t: &str| strip_norm(t);
        assert!(readings("J\u{B4}er\u{2C6}ome")
            .iter()
            .any(|r| k(r) == k("Jérôme")));
        // Nothing to join: no reading.
        assert!(readings("Gisèle Berg").is_empty());
        assert!(readings("Ge\u{301}rard").is_empty());
    }

    #[test]
    fn right_to_left_text_drawn_in_visual_order_is_read_in_logical_order() {
        let arabic: Vec<char> = "محمد الأحمد".chars().collect();
        let visual: Vec<char> = arabic.iter().rev().copied().collect();
        let all = vec![true; visual.len()];
        assert_eq!(rtl_reversed(&visual, &all), Some(arabic.clone()));
        // A glyph of two characters (a ligature) stays as it is.
        let lam_alef = ['\u{644}', '\u{627}'];
        let visual = ['\u{62F}', lam_alef[0], lam_alef[1], '\u{628}'];
        let starts = [true, true, false, true];
        assert_eq!(
            rtl_reversed(&visual, &starts),
            Some(vec!['\u{628}', lam_alef[0], lam_alef[1], '\u{62F}'])
        );
        // Numbers keep their order, and left-to-right text around it stays in place.
        let t: Vec<char> = "Ref 12 \u{62F}\u{628} 34 \u{627} end".chars().collect();
        let r: String = rtl_reversed(&t, &vec![true; t.len()])
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(r, "Ref 12 \u{627} 34 \u{628}\u{62F} end");
        // No right-to-left letter: nothing.
        assert_eq!(rtl_reversed(&['a', 'b'], &[true, true]), None);
        // Word by word: the words stay where they are, each turned around.
        let words: Vec<char> = "\u{62F}\u{645} \u{62D}\u{628}".chars().collect();
        let r: String = rtl_words_reversed(&words, &vec![true; words.len()])
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(r, "\u{645}\u{62F} \u{628}\u{62D}");
        let r: String = rtl_reversed(&words, &vec![true; words.len()])
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(r, "\u{628}\u{62D} \u{645}\u{62F}");
    }

    #[test]
    fn the_bare_reading_takes_every_diacritic_out() {
        let b = |t: &str| -> String {
            bare(&strip_norm(t).chars().collect::<Vec<_>>())
                .into_iter()
                .collect()
        };
        assert_eq!(b("Jérôme"), "jerome");
        assert_eq!(b("Jer\u{2C6}ome"), "jerome");
        assert_eq!(b("Gise`le"), "gisele");
        assert_eq!(b("Bjørn Sæther"), "bjornsæther");
        assert_eq!(b("Łódź"), "lodz");
        assert!(has_diacritics(&['o', '\u{2C7}']));
        assert!(!has_diacritics(&['o', 'l', 'a']));
    }

    #[test]
    fn the_reading_without_diacritics_needs_whole_tokens_and_a_mark_in_them() {
        let k = |t: &str| -> Vec<char> { key(t).chars().collect() };
        let pat = |t: &str| -> Vec<char> { bare(&strip_norm(t).chars().collect::<Vec<_>>()) };
        let m = |text: &str, needle: &str| bare_match(&k(text), &pat(needle), false);
        // An accent drawn as a glyph of its own, before or after its letter (TeX draws it first),
        // or apart from it.
        assert!(m("by J\u{B4}er\u{2C6}ome Dahl", "Jérôme"));
        assert!(m("Benoi\u{2C6}t Dahl", "Benoît Dahl"));
        assert!(m("Rene\u{B4} was here", "René"));
        assert!(m("Gise ` le", "Gisèle"));
        assert!(m("(Ren\u{301}e)", "René"));
        // The accent before the first letter, as TeX draws it.
        assert!(m("by \u{B4}Emile Zola", "Émile Zola"));
        // A needle without diacritics, the text with a stray accent.
        assert!(m("J\u{B4}erome", "Jerome"));
        // Not inside other words, and not without a mark.
        assert!(!m("Irene and the serene garden, Ire\u{B4}ne", "René"));
        assert!(!m("Kari Hagen was there", "Hågen"));
        assert!(!m("Ha\u{30A}genes", "Hågen"));
        assert!(!m("The principal sent the capital report", "Pål"));
        assert!(!m("Please release the case /BaseFont", "Åse"));
        assert!(!m("Report by Sorensen", "Søren"));
        assert!(!m("Zoe", "Zoë"));
        assert!(!m("Bjorn Dahl", "Bjørn Dahl"));
        // A mark elsewhere in the text is not inside the match.
        assert!(!m("Hagen and Jos\u{B4}e", "Hågen"));
        assert!(!m("Hagen \u{B4}", "Hågen"));
        // With gaps: a gap may stand for letters and for the mark.
        let gap: Vec<char> = k(&format!("Bjorn Dahlbe{GAP}g"));
        assert!(bare_match(&gap, &pat("Bjørn Dahlberg"), true));
        assert!(!bare_match(&gap, &pat("Bjørn Dahlberg"), false));
        assert!(!bare_match(
            &k(&format!("Bjorn Dahlberg {GAP}")),
            &pat("Bjørn Dahlberg"),
            true
        ));
    }

    #[test]
    fn a_gap_may_stand_for_a_glyph_name_of_up_to_eight_characters() {
        let hay: Vec<char> = format!("said to be ola{GAP}n").chars().collect();
        let pat: Vec<char> = "olanordmann".chars().collect();
        // The gap stands for "nordman", seven characters (`n_o_r_d_m_a_n` read by no rule).
        assert!(could_match(&hay, &pat));
        // Nine characters behind one gap: no.
        let hay: Vec<char> = format!("xx ol{GAP}x").chars().collect();
        assert!(!could_match(&hay, &pat));
    }
}
