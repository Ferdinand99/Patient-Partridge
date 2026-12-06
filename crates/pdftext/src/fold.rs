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

/// How many characters one code that a font cannot map may stand for, at most (a ligature such as
/// "ffi" is one code and three characters; a code that draws nothing is none).
pub const GAP_SPAN: usize = 3;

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
}
