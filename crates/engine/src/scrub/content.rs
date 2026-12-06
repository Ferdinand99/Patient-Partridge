//! Content streams, cleaned: comments taken out, and with the tags of the structure (marked
//! content) taken out too when the scrub asks for it.
//!
//! A comment is a `%` outside strings and outside the data of inline images, up to the end of its
//! line, exactly as the canonical profile finds one (`partridge_pdftext::canon`): readers skip
//! comments, and a scan of the bytes may not, so the engine writes none. The comment is dropped and
//! the end of the line stays, so the tokens on both sides stay apart.
//!
//! The marked content of the structure is `BMC`, `BDC`, `EMC`, `MP` and `DP` with their operands:
//! they draw nothing, and their properties can hold text (`/ActualText`, `/Alt`, `/E`). One kind
//! stays: `/OC ... BDC` and the `EMC` that ends it, which put content into an optional content
//! group. Taking that one out would show a hidden layer. An `EMC` that ends nothing in the stream
//! is left as it was, so that nothing changes how a reader pairs the operators.
//!
//! The operators are found with the tokenizer that the profile and the self-check use
//! (`partridge_pdftext::content`), so the three agree on where an inline image ends.

use std::ops::Range;

use partridge_pdftext::content::{for_each_op, Operand};
use partridge_pdftext::strings::{parse_hex, parse_literal};

use super::ScrubError;

/// The places of the data of the inline images of `data`, in order.
fn inline_data(data: &[u8]) -> Vec<Range<usize>> {
    let base = data.as_ptr() as usize;
    let mut out = Vec::new();
    for_each_op(data, &mut |op| {
        if let Some((_, image)) = op.inline {
            let s = (image.as_ptr() as usize).saturating_sub(base);
            out.push(s..s + image.len());
        }
    });
    out
}

/// `data` without its comments.
pub fn strip_comments(data: &[u8]) -> Result<Vec<u8>, ScrubError> {
    if !data.contains(&b'%') {
        return Ok(data.to_vec());
    }
    let inline = inline_data(data);
    let mut out = Vec::with_capacity(data.len());
    let mut next = 0;
    let mut i = 0;
    while i < data.len() {
        while next < inline.len() && inline[next].end <= i {
            next += 1;
        }
        if let Some(r) = inline.get(next).filter(|r| r.start <= i) {
            out.extend_from_slice(&data[i..r.end]);
            i = r.end;
            continue;
        }
        let from = i;
        match data[i] {
            b'(' => {
                let (_, end, _) = parse_literal(data, i).ok_or(ScrubError::Unreadable(
                    "a string in content that does not end",
                ))?;
                i = end;
            }
            b'<' if data.get(i + 1) == Some(&b'<') => i += 2,
            b'<' => {
                let (_, end) = parse_hex(data, i).ok_or(ScrubError::Unreadable(
                    "a hex string in content that does not end",
                ))?;
                i = end;
            }
            b'%' => {
                while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                    i += 1;
                }
                if i == data.len() || out.last().is_some_and(|b| !b.is_ascii_whitespace()) {
                    // A comment at the very end, or one right after a token: a space keeps the
                    // token apart from whatever follows the stream (the next stream of a page).
                    out.push(b' ');
                }
                continue;
            }
            _ => i += 1,
        }
        out.extend_from_slice(&data[from..i]);
    }
    Ok(out)
}

/// `data` (without comments) with its marked content taken out, but for `/OC ... BDC` and the
/// `EMC` that ends it. Returns the content and how many marked sequences and points were taken out.
pub fn strip_marks(data: &[u8]) -> (Vec<u8>, u32) {
    let base = data.as_ptr() as usize;
    let mut cut: Vec<Range<usize>> = Vec::new();
    // For each open `BMC`/`BDC`: whether it stays.
    let mut open: Vec<bool> = Vec::new();
    let mut removed = 0u32;
    for_each_op(data, &mut |op| {
        let end = (op.name.as_ptr() as usize - base) + op.name.len();
        let range = op.offset..end;
        match op.name {
            b"BDC" => {
                let oc = matches!(op.args.first(), Some(Operand::Name(n)) if n == b"OC");
                open.push(oc);
                if !oc {
                    cut.push(range);
                    removed += 1;
                }
            }
            b"BMC" => {
                open.push(false);
                cut.push(range);
                removed += 1;
            }
            // An EMC that ends an optional content group, or nothing that this stream began, stays.
            b"EMC" => {
                if open.pop() == Some(false) {
                    cut.push(range);
                }
            }
            b"MP" | b"DP" => {
                cut.push(range);
                removed += 1;
            }
            _ => {}
        }
    });
    if cut.is_empty() {
        return (data.to_vec(), 0);
    }
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0;
    for r in cut {
        if r.start < at || r.end > data.len() {
            continue;
        }
        out.extend_from_slice(&data[at..r.start]);
        out.push(b' ');
        at = r.end;
    }
    out.extend_from_slice(&data[at..]);
    (out, removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_go_and_strings_and_inline_images_stay() {
        let data = b"q % a comment\n1 0 0 1 0 0 cm (a % in a string) Tj <41> Tj%end\nQ";
        let out = strip_comments(data).unwrap();
        assert_eq!(
            out,
            b"q \n1 0 0 1 0 0 cm (a % in a string) Tj <41> Tj \nQ".to_vec()
        );
        let image = b"BI /W 1 /H 1 /BPC 8 /CS /G ID %\nEI Q % c";
        let out = strip_comments(image).unwrap();
        assert!(
            out.starts_with(b"BI /W 1 /H 1 /BPC 8 /CS /G ID %\nEI Q"),
            "{out:?}"
        );
        assert!(!out[31..].contains(&b'%'));
        // A string that does not end: the content cannot be read, nothing is guessed.
        assert!(strip_comments(b"(open % and never closed").is_err());
    }

    #[test]
    fn marked_content_goes_but_optional_content_stays() {
        let data = b"/P <</MCID 0 /ActualText (secret)>> BDC (a) Tj EMC /OC /oc1 BDC /Span BMC (b) Tj EMC EMC /X MP /Y <<>> DP";
        let (out, n) = strip_marks(data);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(n, 4);
        assert!(!text.contains("secret") && !text.contains("MCID") && !text.contains("Span"));
        assert!(text.contains("/OC /oc1 BDC"));
        // One EMC for the group, the rest gone.
        assert_eq!(text.matches("EMC").count(), 1);
        assert!(text.contains("(a) Tj") && text.contains("(b) Tj"));
        // An EMC that ends nothing begun in the stream stays.
        let (out, _) = strip_marks(b"(x) Tj EMC");
        assert_eq!(out, b"(x) Tj EMC".to_vec());
    }
}
