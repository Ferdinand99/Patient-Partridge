//! Rewriting a file the engine wrote, object by object, for tests that put a quirk of another
//! writer into it.

/// A file the engine wrote (classic cross-reference table, every object in the body), with each
/// object passed through `edit` (its number and its bytes, from `N 0 obj` up to the next object),
/// and the table and `startxref` written anew for the new offsets.
pub fn rebuild(file: &[u8], edit: &dyn Fn(u32, &[u8]) -> Vec<u8>) -> Vec<u8> {
    let find = |hay: &[u8], what: &[u8], from: usize| -> Option<usize> {
        hay[from..]
            .windows(what.len())
            .position(|w| w == what)
            .map(|p| p + from)
    };
    let sx = file
        .windows(9)
        .rposition(|w| w == b"startxref")
        .expect("startxref");
    let digits: String = file[sx + 9..]
        .iter()
        .skip_while(|b| b.is_ascii_whitespace())
        .take_while(|b| b.is_ascii_digit())
        .map(|b| char::from(*b))
        .collect();
    let xref: usize = digits.parse().expect("the offset of the table");
    assert!(file[xref..].starts_with(b"xref"), "a classic table");
    let trailer = find(file, b"trailer", xref).expect("trailer");
    // The entries: "0000000017 00000 n" lines after the subsection header.
    let table = std::str::from_utf8(&file[xref..trailer]).expect("an ASCII table");
    let mut offsets: Vec<(usize, u32)> = Vec::new();
    let mut lines = table.lines().skip(1);
    while let Some(head) = lines.next() {
        let mut h = head.split_whitespace();
        let (Some(first), Some(count)) = (h.next(), h.next()) else {
            continue;
        };
        let (first, count): (u32, u32) = (first.parse().unwrap(), count.parse().unwrap());
        for i in 0..count {
            let entry = lines.next().expect("an entry");
            if entry.trim_end().ends_with('n') {
                offsets.push((entry[..10].parse().unwrap(), first + i));
            }
        }
    }
    offsets.sort();
    let eol: &[u8] = if file[xref + 4] == b'\r' {
        b"\r\n"
    } else {
        b"\n"
    };
    let mut out = file[..offsets[0].0].to_vec();
    let mut new_offsets: Vec<(u32, usize)> = Vec::new();
    for (i, (at, num)) in offsets.iter().enumerate() {
        let end = offsets.get(i + 1).map_or(xref, |o| o.0);
        new_offsets.push((*num, out.len()));
        out.extend(edit(*num, &file[*at..end]));
    }
    new_offsets.sort();
    let size = new_offsets.last().map_or(0, |o| o.0) + 1;
    let new_xref = out.len();
    out.extend_from_slice(b"xref");
    out.extend_from_slice(eol);
    out.extend_from_slice(format!("0 {size}").as_bytes());
    out.extend_from_slice(eol);
    let mut next = 0usize;
    for n in 0..size {
        match new_offsets.get(next) {
            Some((m, off)) if *m == n => {
                out.extend_from_slice(format!("{off:010} 00000 n").as_bytes());
                next += 1;
            }
            _ => out.extend_from_slice(b"0000000000 65535 f"),
        }
        out.extend_from_slice(if eol.len() == 2 { b"\r\n" } else { b" \n" });
    }
    out.extend_from_slice(&file[trailer..sx]);
    out.extend_from_slice(b"startxref");
    out.extend_from_slice(eol);
    out.extend_from_slice(new_xref.to_string().as_bytes());
    out.extend_from_slice(eol);
    out.extend_from_slice(b"%%EOF");
    out.extend_from_slice(eol);
    out
}

/// `bytes` with every `from` replaced by `to`.
pub fn replace(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}
