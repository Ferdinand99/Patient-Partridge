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
//! A property list written in place (`/Span <</ActualText (..)>> BDC`, `/OC <</Type /OCG ..>> BDC`)
//! is a dictionary of the file like any other: whatever stays of marked content, each one is cut
//! to the keys of its kind ([`shape_properties`], the shapes of `partridge_pdftext::shapes`: a layer
//! for `/OC`, the property list of an artifact for `/Artifact`, and otherwise a property list as
//! resources hold them), and the canonical profile refuses one that holds anything else.
//!
//! The operators are found with the tokenizer that the profile and the self-check use
//! (`partridge_pdftext::content`), so the three agree on where an inline image ends.

use std::ops::Range;

use partridge_pdftext::content::{for_each_op, Operand};
use partridge_pdftext::pdfobj::{parse, Obj};
use partridge_pdftext::shapes;
use partridge_pdftext::strings::{parse_hex, parse_literal};

use super::write::{put_name, put_real, put_string};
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

/// A value of a property list written in place again; `None` for a reference (content has no
/// objects to refer to: the profile refuses one, and the scrub does not guess what it meant).
fn put_plain(out: &mut Vec<u8>, v: &Obj) -> Option<()> {
    match v {
        Obj::Null => out.extend_from_slice(b"null"),
        Obj::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Obj::Int(i) => out.extend_from_slice(i.to_string().as_bytes()),
        Obj::Real(r) => put_real(out, *r),
        Obj::Name(n) => put_name(out, n),
        Obj::Str(s) => put_string(out, s),
        Obj::Array(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                put_plain(out, x)?;
            }
            out.push(b']');
        }
        Obj::Dict(d) => {
            out.extend_from_slice(b"<<");
            for (k, x) in d {
                put_name(out, k);
                out.push(b' ');
                put_plain(out, x)?;
            }
            out.extend_from_slice(b">>");
        }
        Obj::Ref(_) => return None,
    }
    Some(())
}

/// `data` with every property list written in place (the dictionary operand of `BDC` and `DP`)
/// cut to the keys of its kind ([`shapes::marked_content`]). Returns the content and how many
/// property lists lost a key. A property list that is cut to nothing stays as an empty
/// dictionary, so the operator and the marked content it opens stay as they were; one that cannot
/// be read, or that holds a reference, is left as it is for the profile to refuse.
pub fn shape_properties(data: &[u8]) -> (Vec<u8>, u32) {
    let mut edits: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
    for_each_op(data, &mut |op| {
        if !matches!(op.name, b"BDC" | b"DP") {
            return;
        }
        let (Some(Operand::Name(tag)), Some(Operand::Dict(r))) = (op.args.first(), op.args.get(1))
        else {
            return;
        };
        let Some((d, end)) = parse(data, r.start) else {
            return;
        };
        if end != r.end || !d.is_dict() {
            return;
        }
        let mut dropped = 0;
        let fitted = shapes::fit(
            &d,
            shapes::marked_content(tag, &d),
            &|_| Obj::Null,
            &mut dropped,
        );
        if dropped == 0 {
            return;
        }
        let mut text = Vec::new();
        if put_plain(&mut text, &fitted.unwrap_or(Obj::Dict(Vec::new()))).is_some() {
            edits.push((r.clone(), text));
        }
    });
    if edits.is_empty() {
        return (data.to_vec(), 0);
    }
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0;
    let mut n = 0u32;
    for (r, text) in edits {
        if r.start < at || r.end > data.len() {
            continue;
        }
        out.extend_from_slice(&data[at..r.start]);
        out.extend_from_slice(&text);
        at = r.end;
        n += 1;
    }
    out.extend_from_slice(&data[at..]);
    (out, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_lists_in_place_keep_only_the_keys_of_their_kind() {
        let data = b"/Span << /ActualText (Hello) /AcmeNote (SecretSpanKey) >> BDC (a) Tj EMC \
/Acme << /AcmeNote (SecretDPKey) >> DP \
/OC << /Type /OCG /Name (Layer) /AcmeNote (SecretInlineLayer) >> BDC (b) Tj EMC \
/Artifact << /Type /Pagination /Subtype /Header /Acme 1 >> BDC EMC \
/P << /MCID 0 >> BDC EMC";
        let (out, n) = shape_properties(data);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(n, 4, "{text}");
        assert!(
            !text.contains("Secret") && !text.contains("/Acme 1"),
            "{text}"
        );
        assert!(text.contains("/Span <</ActualText (Hello)>> BDC"), "{text}");
        assert!(text.contains("/Acme <<>> DP"), "{text}");
        assert!(
            text.contains("/OC <</Type /OCG/Name (Layer)>> BDC (b) Tj EMC"),
            "{text}"
        );
        assert!(
            text.contains("/Artifact <</Type /Pagination/Subtype /Header>> BDC"),
            "{text}"
        );
        assert!(text.ends_with("/P << /MCID 0 >> BDC EMC"), "{text}");
        assert!(!partridge_pdftext::content::has_bad_operand(
            text.as_bytes()
        ));
        // What fits stays byte for byte, so a second pass changes nothing.
        let (again, n) = shape_properties(text.as_bytes());
        assert_eq!((again, n), (text.into_bytes(), 0));
        // A reference under a key off the list goes with the key; one that stays is left for the
        // profile to refuse (content has no objects to refer to).
        let (out, n) = shape_properties(b"/P << /X 5 0 R /Acme 1 >> BDC EMC");
        assert_eq!((out.as_slice(), n), (&b"/P <<>> BDC EMC"[..], 1));
        let kept = b"/OC << /Type /OCMD /OCGs 5 0 R /Acme 1 >> BDC EMC";
        let (out, n) = shape_properties(kept);
        assert_eq!((out.as_slice(), n), (&kept[..], 0));
    }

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
