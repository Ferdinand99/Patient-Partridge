//! One test for each way the bytes and structure layers find what must be gone (and each way they
//! give up). Each test is built so that its way is the only one that can find the needle: a
//! change that turns one way off turns its test red (see the mutation notes of the self-check).

use super::*;
use partridge_testkit as kit;

const SECRET: &str = "Ola Nordmann";

/// The layers without the canonical profile: the files of these tests are built by hand to put
/// one thing in one place, and most are outside the profile. The profile has tests of its own
/// (below, and in `partridge_pdftext::canon`).
fn scan(file: &[u8], spec: &CheckSpec) -> Verdict {
    super::scan_layers(file, spec)
}

/// A PDF with these objects (numbered from 1) and a classic cross-reference table. Object 1 is the
/// catalog, which the caller writes.
fn pdf(objects: &[Vec<u8>], trailer: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R{trailer} >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream");
    out
}

/// A file of one page whose content is `content`, plus `extra` objects from number 4 on.
fn page_with(content: Vec<u8>, extra: &[Vec<u8>], trailer: &str) -> Vec<u8> {
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_vec(),
        content,
    ];
    objects.extend_from_slice(extra);
    pdf(&objects, trailer)
}

fn plain_page() -> Vec<u8> {
    stream("", b"0 0 m 10 10 l S")
}

fn text_spec() -> CheckSpec {
    CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, SECRET)],
        ..CheckSpec::default()
    }
}

fn places(v: &Verdict) -> Vec<Place> {
    match v {
        Verdict::Found(f) => f.iter().map(|f| f.place).collect(),
        _ => Vec::new(),
    }
}

fn only(v: Verdict, place: Place) {
    assert_eq!(places(&v), vec![place], "{v:?}");
}

/// An attached file (a stream nothing draws or reads as content) with these filters and data.
fn attached(filter: &str, data: &[u8]) -> Vec<u8> {
    page_with(
        plain_page(),
        &[stream(&format!("/Type /EmbeddedFile {filter}"), data)],
        "",
    )
}

fn utf16le(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
}

#[test]
fn a_file_without_the_needle_is_clean() {
    assert_eq!(
        scan(&page_with(plain_page(), &[], ""), &text_spec()),
        Verdict::Clean
    );
}

#[test]
fn a_spec_of_nothing_is_never_clean() {
    assert_eq!(
        scan(&page_with(plain_page(), &[], ""), &CheckSpec::default()),
        Verdict::CouldNotCheck(Unchecked::BadStructure)
    );
}

// ---- bytes ---------------------------------------------------------------------------------------

#[test]
fn the_raw_bytes_are_searched() {
    // Only in bytes after the end of the file: no object, stream or string holds them.
    let mut file = page_with(plain_page(), &[], "");
    file.extend_from_slice(format!("% {SECRET}\n").as_bytes());
    only(scan(&file, &text_spec()), Place::Bytes);
}

#[test]
fn the_raw_bytes_are_searched_in_utf_16() {
    let mut file = page_with(plain_page(), &[], "");
    file.extend_from_slice(&utf16le(SECRET));
    only(scan(&file, &text_spec()), Place::Bytes);
}

#[test]
fn the_bytes_of_a_picture_are_searched() {
    // A JPEG behind Flate whose comment segment holds the name: the bytes of the picture, once
    // the filters ahead of DCT are undone.
    let mut jpeg = b"\xff\xd8\xff\xfe\x00\x0e".to_vec();
    jpeg.extend_from_slice(SECRET.as_bytes());
    jpeg.extend_from_slice(b"\xff\xd9");
    let file = page_with(
        plain_page(),
        &[stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter [/FlateDecode /DCTDecode]",
            &kit::flate(&jpeg),
        )],
        "",
    );
    only(scan(&file, &text_spec()), Place::Stream);
}

#[test]
fn decoded_stream_data_is_searched() {
    // UTF-16 in a compressed attachment: not in the raw bytes, not a string of any syntax.
    let file = attached("/Filter /FlateDecode", &kit::flate(&utf16le(SECRET)));
    only(scan(&file, &text_spec()), Place::Stream);
}

#[test]
fn each_filter_is_undone() {
    let data = utf16le(SECRET);
    let lzw = lzw_encode(&data);
    let rl = {
        let mut out = Vec::new();
        for chunk in data.chunks(100) {
            out.push((chunk.len() - 1) as u8);
            out.extend_from_slice(chunk);
        }
        out.push(128);
        out
    };
    // A PNG predictor (Up) on rows of four bytes.
    let png = {
        let mut out = Vec::new();
        let mut prior = [0u8; 4];
        for row in data.chunks(4) {
            let mut row4 = [0u8; 4];
            row4[..row.len()].copy_from_slice(row);
            out.push(2);
            for i in 0..4 {
                out.push(row4[i].wrapping_sub(prior[i]));
            }
            prior = row4;
        }
        kit::flate(&out)
    };
    for (what, filter, encoded) in [
        ("flate", "/Filter /FlateDecode", kit::flate(&data)),
        ("hex", "/Filter /ASCIIHexDecode", kit::ascii_hex(&data)),
        ("85", "/Filter /ASCII85Decode", kit::ascii_85(&data)),
        ("lzw", "/Filter /LZWDecode", lzw),
        ("run length", "/Filter /RunLengthDecode", rl),
        (
            "png predictor",
            "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 4 >>",
            png,
        ),
        (
            "chain",
            "/Filter [/ASCIIHexDecode /FlateDecode]",
            kit::ascii_hex(&kit::flate(&data)),
        ),
    ] {
        // (The hex digits of the hex filter are the needle as hex text, which the raw search finds
        // too; the decoded data must be found as well.)
        let file = attached(filter, &encoded);
        assert!(
            places(&scan(&file, &text_spec())).contains(&Place::Stream),
            "{what}"
        );
    }
}

/// LZW with 9-bit codes only (no table entries past 511), which is enough for a short text.
fn lzw_encode(data: &[u8]) -> Vec<u8> {
    let mut codes: Vec<u16> = vec![256];
    codes.extend(data.iter().map(|b| u16::from(*b)));
    codes.push(257);
    // Every literal adds an entry to the decoder's table; clear before it needs 10 bits.
    let mut out_codes = Vec::new();
    let mut since_clear = 0;
    for c in codes {
        if c < 256 {
            if since_clear >= 250 {
                out_codes.push(256);
                since_clear = 0;
            }
            since_clear += 1;
        }
        out_codes.push(c);
    }
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for c in out_codes {
        acc = (acc << 9) | u32::from(c);
        bits += 9;
        while bits >= 8 {
            out.push((acc >> (bits - 8)) as u8);
            bits -= 8;
            acc &= (1 << bits) - 1;
        }
    }
    if bits > 0 {
        out.push((acc << (8 - bits)) as u8);
    }
    out
}

#[test]
fn an_unknown_filter_could_not_be_checked() {
    for filter in [
        "/Filter /JBIG2Decode",
        "/Filter /JPXDecode",
        "/Filter /Crypt",
        "/Filter /Foo",
    ] {
        let file = attached(filter, b"data");
        assert_eq!(
            scan(&file, &text_spec()),
            Verdict::CouldNotCheck(Unchecked::UnknownFilter),
            "{filter}"
        );
    }
}

#[test]
fn a_stream_that_does_not_decode_could_not_be_checked() {
    let file = attached("/Filter /FlateDecode", b"not zlib at all");
    assert_eq!(
        scan(&file, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::BadStream)
    );
}

#[test]
fn a_stream_that_belongs_to_no_object_could_not_be_checked() {
    let mut file = page_with(plain_page(), &[], "");
    let hidden = b"<< /Filter /FlateDecode >> stream\n";
    let at = file.len() - 6;
    let mut tail = hidden.to_vec();
    tail.extend_from_slice(&kit::flate(SECRET.as_bytes()));
    tail.extend_from_slice(b"\nendstream\n");
    file.splice(at..at, tail);
    assert_eq!(
        scan(&file, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::BadStream)
    );
}

#[test]
fn an_object_that_cannot_be_read_could_not_be_checked() {
    let file = page_with(plain_page(), &[b"<< /A (open".to_vec()], "");
    assert_eq!(
        scan(&file, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::BadStructure)
    );
}

// ---- structure ---------------------------------------------------------------------------------

#[test]
fn strings_are_searched_with_their_escapes_undone() {
    // `\157` is o: the raw bytes do not hold the needle.
    let file = page_with(
        plain_page(),
        &[b"<< /Title (Ola N\\157rdmann) >>".to_vec()],
        "",
    );
    only(scan(&file, &text_spec()), Place::String);
}

#[test]
fn utf_16_strings_with_a_language_code_are_searched() {
    let mut hex = String::from("<FEFF004F006C0061001B006E0062001B0020004E006F00720064");
    hex.push_str("006D0061006E006E>");
    let file = page_with(
        plain_page(),
        &[format!("<< /Title {hex} >>").into_bytes()],
        "",
    );
    only(scan(&file, &text_spec()), Place::String);
}

#[test]
fn addresses_are_searched_with_their_escapes_undone() {
    let file = page_with(
        plain_page(),
        &[b"<< /S /URI /URI (mailto:Ola%20Nordmann) >>".to_vec()],
        "",
    );
    only(scan(&file, &text_spec()), Place::String);
    // A `+` for the space with no escape beside it, and an escape of an escape of an escape (both
    // found by the verifier's review files as engine input, K2).
    for uri in ["?q=Ola+Nordmann", "?n=Ola%252520Nordmann"] {
        let file = page_with(
            plain_page(),
            &[format!("<< /S /URI /URI (https://example.invalid/{uri}) >>").into_bytes()],
            "",
        );
        only(scan(&file, &text_spec()), Place::String);
    }
}

#[test]
fn strings_are_searched_as_latin_1_too() {
    // Byte 0x81 is a mark in PDFDocEncoding and an invisible control in Latin-1 (K2).
    let file = page_with(
        plain_page(),
        &[b"<< /Title (Ola Nord\x81mann) >>".to_vec()],
        "",
    );
    only(scan(&file, &text_spec()), Place::String);
}

#[test]
fn names_are_searched() {
    let file = page_with(plain_page(), &[b"<< /AS /Ola#20Nordmann >>".to_vec()], "");
    only(scan(&file, &text_spec()), Place::Name);
}

#[test]
fn keys_are_searched() {
    let file = page_with(
        plain_page(),
        &[b"<< /AP << /N << /Ola#20Nordmann 5 0 R >> >> >>".to_vec()],
        "",
    );
    only(scan(&file, &text_spec()), Place::Name);
}

#[test]
fn the_objects_of_an_object_stream_are_read() {
    let objects = b"5 0 << /Title (Ola N\\157rdmann) >>";
    let file = page_with(
        plain_page(),
        &[stream(
            "/Type /ObjStm /N 1 /First 4 /Filter /FlateDecode",
            &kit::flate(objects),
        )],
        "",
    );
    only(scan(&file, &text_spec()), Place::String);
}

#[test]
fn the_strings_of_content_are_searched() {
    // In a stream that no page draws (so that only the reading of its strings sees it, and not the
    // reading through fonts).
    let file = attached(
        "/Filter /FlateDecode",
        &kit::flate(b"BT /F1 12 Tf (Ola N\\157rdmann) Tj ET"),
    );
    only(scan(&file, &text_spec()), Place::Stream);
}

#[test]
fn the_pieces_of_content_are_joined() {
    let file = attached(
        "/Filter /FlateDecode",
        &kit::flate(b"BT /F1 12 Tf [(Ol) -20 (a No) 30 (rd)] TJ (mann) Tj ET"),
    );
    only(scan(&file, &text_spec()), Place::Stream);
}

#[test]
fn xml_is_read_with_its_references_undone() {
    let xmp = b"<?xpacket begin=''?><x:xmpmeta><dc:creator>O&#108;a <b/>Nordmann</dc:creator></x:xmpmeta>";
    let file = page_with(
        plain_page(),
        &[stream(
            "/Type /Metadata /Subtype /XML /Filter /FlateDecode",
            &kit::flate(xmp),
        )],
        "",
    );
    only(scan(&file, &text_spec()), Place::Stream);
}

#[test]
fn a_file_inside_a_stream_is_read() {
    // An attached PDF whose page content is compressed: only reading the inner file finds it.
    let inner = page_with(
        stream(
            "/Filter /FlateDecode",
            &kit::flate(b"BT (Ola N\\157rdmann) Tj ET"),
        ),
        &[],
        "",
    );
    let file = attached("/Filter /FlateDecode", &kit::flate(&inner));
    // The check's own reader finds the string, and the reader through fonts reads the inner
    // file's text as well.
    let v = scan(&file, &text_spec());
    assert!(places(&v).contains(&Place::Stream), "{v:?}");
    assert!(places(&v).contains(&Place::FontText), "{v:?}");
}

#[test]
fn an_encrypted_file_could_not_be_checked() {
    let file = page_with(
        plain_page(),
        &[b"<< /Filter /Standard /V 1 /R 2 >>".to_vec()],
        " /Encrypt 5 0 R",
    );
    assert_eq!(
        scan(&file, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::Encrypted)
    );
    // The testkit's protected file too.
    assert!(!scan(&kit::encrypted_pdf("", 1), &text_spec()).is_clean());
}

// ---- images ------------------------------------------------------------------------------------

fn image_spec(data: &[u8]) -> CheckSpec {
    CheckSpec {
        needles: vec![Needle {
            kind: NeedleKind::ImageSha256,
            bytes: ring::digest::digest(&ring::digest::SHA256, data)
                .as_ref()
                .to_vec(),
        }],
        ..CheckSpec::default()
    }
}

#[test]
fn an_image_is_found_by_the_hash_of_its_samples_and_of_its_data() {
    let samples: Vec<u8> = (0..64).collect();
    let packed = kit::flate(&samples);
    let file = page_with(
        plain_page(),
        &[stream(
            "/Subtype /Image /Width 8 /Height 8 /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /FlateDecode",
            &packed,
        )],
        "",
    );
    only(scan(&file, &image_spec(&samples)), Place::Image);
    only(scan(&file, &image_spec(&packed)), Place::Image);
    assert_eq!(scan(&file, &image_spec(b"other")), Verdict::Clean);
}

#[test]
fn an_inline_image_is_found_by_its_hash() {
    let samples: Vec<u8> = (100..116).collect();
    let mut content = b"q 10 0 0 10 0 0 cm BI /W 4 /H 4 /BPC 8 /CS /G ID ".to_vec();
    content.extend_from_slice(&samples);
    content.extend_from_slice(b"\nEI Q");
    let file = page_with(
        stream("/Filter /FlateDecode", &kit::flate(&content)),
        &[],
        "",
    );
    only(scan(&file, &image_spec(&samples)), Place::Image);
}

#[test]
fn a_picture_that_is_not_the_needle_could_not_be_checked() {
    // The samples of a JPEG are not decoded here: with an image to look for, a JPEG that is not
    // it by its stored bytes may still be it by its samples.
    let file = page_with(
        plain_page(),
        &[stream(
            "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /DCTDecode",
            b"\xff\xd8\xff\xd9",
        )],
        "",
    );
    assert_eq!(
        scan(&file, &image_spec(b"samples")),
        Verdict::CouldNotCheck(Unchecked::Image)
    );
    only(scan(&file, &image_spec(b"\xff\xd8\xff\xd9")), Place::Image);
}

// ---- the scrub ---------------------------------------------------------------------------------

fn scrub(set: ScrubSet) -> CheckSpec {
    CheckSpec {
        scrub: set,
        ..CheckSpec::default()
    }
}

#[test]
fn every_place_of_the_scrub_is_checked() {
    for (dict, set) in [
        ("<< /Metadata 3 0 R >>", ScrubSet::METADATA),
        (
            "<< /Outlines << /Count 1 /First 3 0 R >> >>",
            ScrubSet::OUTLINES,
        ),
        ("<< /StructTreeRoot << /K 3 0 R >> >>", ScrubSet::STRUCTURE),
        ("<< /Thumb 3 0 R >>", ScrubSet::THUMBNAILS),
        (
            "<< /PieceInfo << /App << /Private 3 0 R >> >> >>",
            ScrubSet::PIECE_INFO,
        ),
        (
            "<< /EmbeddedFiles << /Names [(a) 3 0 R] >> >>",
            ScrubSet::ATTACHMENTS,
        ),
        ("<< /AF [3 0 R] >>", ScrubSet::ATTACHMENTS),
        (
            "<< /JavaScript << /Names [(a) 3 0 R] >> >>",
            ScrubSet::SCRIPTS,
        ),
        ("<< /S /JavaScript /JS (app.alert(1)) >>", ScrubSet::SCRIPTS),
        ("<< /AA << /O 3 0 R >> >>", ScrubSet::SCRIPTS),
        ("<< /OpenAction [3 0 R /Fit] >>", ScrubSet::SCRIPTS),
        ("<< /RC (<p>x</p>) >>", ScrubSet::RICH_TEXT),
        ("<< /FT /Tx /T (a) /V (x) >>", ScrubSet::FIELD_VALUES),
        ("<< /FT /Tx /T (a) /DV (x) >>", ScrubSet::FIELD_VALUES),
        // Protocol 15.
        (
            "<< /Dests << /Names [(a) [3 0 R /Fit]] >> >>",
            ScrubSet::DESTINATIONS,
        ),
        (
            "<< /PageLabels << /Nums [0 << /P (x) >>] >> >>",
            ScrubSet::PAGE_LABELS,
        ),
        ("<< /Threads [3 0 R] >>", ScrubSet::THREADS),
        ("<< /Type /Page /B [3 0 R] >>", ScrubSet::THREADS),
        ("<< /S /Thread /D 3 0 R >>", ScrubSet::THREADS),
        (
            "<< /Type /Annot /Subtype /Text /Rect [0 0 1 1] /T (Kari) >>",
            ScrubSet::ANNOT_AUTHORS,
        ),
        (
            "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] /M (D:2026) >>",
            ScrubSet::ANNOT_AUTHORS,
        ),
        (
            "<< /Type /Annot /Subtype /Text /Rect [0 0 1 1] /Contents (x) >>",
            ScrubSet::ANNOT_CONTENTS,
        ),
        (
            "<< /Type /Annot /Subtype /Text /Rect [0 0 1 1] /Subj (x) >>",
            ScrubSet::ANNOT_CONTENTS,
        ),
        (
            "<< /Type /Annot /Subtype /Square /Rect [0 0 1 1] /Popup 3 0 R >>",
            ScrubSet::POPUPS,
        ),
        (
            "<< /Type /Annot /Subtype /Popup /Rect [0 0 1 1] >>",
            ScrubSet::POPUPS,
        ),
        ("<< /AcroForm << /Fields [3 0 R] >> >>", ScrubSet::FORM),
        (
            "<< /Type /Annot /Subtype /Widget /Rect [0 0 1 1] >>",
            ScrubSet::FORM,
        ),
        ("<< /FT /Sig /T (s) >>", ScrubSet::SIGNATURES),
        ("<< /SigFlags 3 >>", ScrubSet::SIGNATURES),
        (
            "<< /Type /Annot /Subtype /Screen /Rect [0 0 1 1] >>",
            ScrubSet::MEDIA,
        ),
        ("<< /S /Rendition /OP 0 >>", ScrubSet::MEDIA),
        ("<< /3DD 3 0 R >>", ScrubSet::MEDIA),
    ] {
        let file = page_with(plain_page(), &[dict.as_bytes().to_vec()], "");
        only(scan(&file, &scrub(set)), Place::Scrub);
        // Another part of the scrub does not look at it.
        // (The whole form finds every field, so it is left out for the fields.)
        let other = ScrubSet::ALL.without(ScrubSet::FORM);
        let others =
            ScrubSet::from_bits(other.bits() & !set.bits() & !ScrubSet::ONE_REVISION.bits())
                .unwrap();
        assert_eq!(scan(&file, &scrub(others)), Verdict::Clean, "{dict}");
    }
}

#[test]
fn an_empty_place_of_the_scrub_is_fine_and_a_value_outside_a_field_is_not_a_field_value() {
    for dict in [
        "<< /Metadata null >>",
        "<< /AF [] >>",
        "<< /PieceInfo << >> >>",
        "<< /RC () >>",
        "<< /Thumb 93 0 R >>",
        "<< /Type /Sig /V 2 >>",
    ] {
        let file = page_with(plain_page(), &[dict.as_bytes().to_vec()], "");
        let all_but_revision =
            ScrubSet::from_bits(ScrubSet::ALL.bits() & !ScrubSet::ONE_REVISION.bits()).unwrap();
        assert_eq!(
            scan(&file, &scrub(all_but_revision)),
            Verdict::Clean,
            "{dict}"
        );
    }
}

#[test]
fn the_info_dictionary_is_checked_in_the_trailer() {
    let full = page_with(
        plain_page(),
        &[b"<< /Author (x) >>".to_vec()],
        " /Info 5 0 R",
    );
    only(scan(&full, &scrub(ScrubSet::INFO)), Place::Scrub);
    let empty = page_with(plain_page(), &[b"<< >>".to_vec()], " /Info 5 0 R");
    assert_eq!(scan(&empty, &scrub(ScrubSet::INFO)), Verdict::Clean);
}

#[test]
fn more_than_one_revision_is_found() {
    let one = page_with(plain_page(), &[], "");
    assert_eq!(scan(&one, &scrub(ScrubSet::ONE_REVISION)), Verdict::Clean);
    // An update after it: a second table, trailer, startxref and end.
    let mut two = one.clone();
    let at = two.len();
    two.extend_from_slice(
        format!("xref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 5 /Root 1 0 R /Prev 9 >>\nstartxref\n{at}\n%%EOF\n").as_bytes(),
    );
    only(scan(&two, &scrub(ScrubSet::ONE_REVISION)), Place::Revision);
    // A `/Prev` alone.
    let prev = page_with(plain_page(), &[], " /Prev 9");
    only(scan(&prev, &scrub(ScrubSet::ONE_REVISION)), Place::Revision);
}

#[test]
fn a_finding_wins_over_a_part_that_could_not_be_read() {
    let file = page_with(
        plain_page(),
        &[
            b"<< /Title (Ola Nordmann) >>".to_vec(),
            stream("/Type /EmbeddedFile /Filter /JBIG2Decode", b"x"),
        ],
        "",
    );
    assert!(matches!(scan(&file, &text_spec()), Verdict::Found(_)));
}

#[test]
fn a_needle_in_a_file_is_never_called_clean_whatever_surrounds_it() {
    // The invariant of the fuzz target, on a few shapes.
    for file in [
        SECRET.as_bytes().to_vec(),
        format!("%PDF-1.7\n1 0 obj ({SECRET}").into_bytes(),
        format!("garbage {SECRET} stream\n").into_bytes(),
        page_with(plain_page(), &[SECRET.as_bytes().to_vec()], ""),
    ] {
        assert!(!scan(&file, &text_spec()).is_clean());
    }
}

#[test]
fn a_string_of_content_in_utf_16_is_read_as_such() {
    // A string with a byte order mark, as hex and as a literal string of octal escapes: only the
    // reading of each string finds it. The joined text of a stream is read as PDFDocEncoding, which
    // does find UTF-16 of Latin letters (their high bytes are zeros, which folding drops), so the
    // needle is Japanese.
    let name = "\u{5c71}\u{7530}\u{592a}\u{90ce}";
    let spec = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, name)],
        ..CheckSpec::default()
    };
    let units: Vec<u8> = [0xFE, 0xFF]
        .into_iter()
        .chain(name.encode_utf16().flat_map(|u| u.to_be_bytes()))
        .collect();
    let hex: String = units
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    let octal: String = units.iter().map(|b| format!("\\{b:03o}")).collect();
    for shown in [format!("<{hex}>"), format!("({octal})")] {
        let file = attached(
            "/Filter /FlateDecode",
            &kit::flate(format!("BT /F1 12 Tf {shown} Tj ET").as_bytes()),
        );
        only(scan(&file, &spec), Place::Stream);
    }
}

// The fixes of the review of the self-check, one test each. The probes of that review, run through
// the whole check, are in tests/selfcheck_probes.rs.

fn could_not_check(v: &Verdict) -> bool {
    matches!(v, Verdict::CouldNotCheck(_))
}

#[test]
fn a_scrubbed_place_in_an_object_stream_is_read() {
    // The Info dictionary is object 6, inside the object stream 5: it holds a title, so the scrub
    // of the document data finds it.
    let objects = b"6 0 << /Title (x) >>";
    let file = page_with(
        plain_page(),
        &[stream(
            "/Type /ObjStm /N 1 /First 4 /Filter /FlateDecode",
            &kit::flate(objects),
        )],
        " /Info 6 0 R",
    );
    only(scan(&file, &scrub(ScrubSet::INFO)), Place::Scrub);
    // An empty Info there is fine.
    let empty = page_with(
        plain_page(),
        &[stream(
            "/Type /ObjStm /N 1 /First 4 /Filter /FlateDecode",
            &kit::flate(b"6 0 << >>"),
        )],
        " /Info 6 0 R",
    );
    assert_eq!(scan(&empty, &scrub(ScrubSet::INFO)), Verdict::Clean);
}

#[test]
fn a_reference_into_an_object_stream_that_cannot_be_read_is_not_empty() {
    // The object stream does not decode: what object 6 holds is not known, so the scrub cannot call
    // the Info empty.
    let file = page_with(
        plain_page(),
        &[stream(
            "/Type /ObjStm /N 1 /First 4 /Filter /FlateDecode",
            b"not zlib data",
        )],
        " /Info 6 0 R",
    );
    // The stream that does not decode stops the check, and the Info counts as not empty: a finding
    // wins over a stop.
    only(scan(&file, &scrub(ScrubSet::INFO)), Place::Scrub);
}

#[test]
fn every_copy_of_an_object_number_is_checked() {
    // Object 5 (the Info) twice: the copy the table names holds a title, a later copy (after the
    // end of the file) is empty. Neither copy is picked: the one that holds something counts.
    let mut file = page_with(
        plain_page(),
        &[b"<< /Title (x) >>".to_vec()],
        " /Info 5 0 R",
    );
    file.extend_from_slice(b"5 0 obj\n<< >>\nendobj\n");
    only(scan(&file, &scrub(ScrubSet::INFO)), Place::Scrub);
    // And the other way round.
    let mut file = page_with(plain_page(), &[b"<< >>".to_vec()], " /Info 5 0 R");
    file.extend_from_slice(b"5 0 obj\n<< /Title (x) >>\nendobj\n");
    only(scan(&file, &scrub(ScrubSet::INFO)), Place::Scrub);
}

#[test]
fn filter_parameters_given_by_reference_are_resolved() {
    // Flate with a PNG predictor (Up on every row) whose /DecodeParms is object 6: only undoing the
    // predictor shows the needle.
    let row = 4;
    let mut plain = SECRET.as_bytes().to_vec();
    while !plain.len().is_multiple_of(row) {
        plain.push(b' ');
    }
    let mut predicted = Vec::new();
    let mut previous = vec![0u8; row];
    for chunk in plain.chunks(row) {
        predicted.push(2u8);
        predicted.extend(chunk.iter().zip(&previous).map(|(b, p)| b.wrapping_sub(*p)));
        previous = chunk.to_vec();
    }
    let file = page_with(
        plain_page(),
        &[
            stream(
                "/Type /EmbeddedFile /Filter /FlateDecode /DecodeParms 6 0 R",
                &kit::flate(&predicted),
            ),
            format!("<< /Predictor 12 /Columns {row} >>").into_bytes(),
        ],
        "",
    );
    assert!(places(&scan(&file, &text_spec())).contains(&Place::Stream));
    // An entry of the parameters given by reference is resolved too (object 7 is the predictor).
    let file = page_with(
        plain_page(),
        &[
            stream(
                "/Type /EmbeddedFile /Filter /FlateDecode /DecodeParms << /Predictor 7 0 R /Columns 4 >>",
                &kit::flate(&predicted),
            ),
            b"<< >>".to_vec(),
            b"12".to_vec(),
        ],
        "",
    );
    assert!(places(&scan(&file, &text_spec())).contains(&Place::Stream));
}

#[test]
fn an_object_header_glued_to_endobj_is_read() {
    // `endobj6 0 obj`: the object after it still holds the needle (escaped, so only its string
    // finds it), and the check must read it or give up.
    let mut file = page_with(plain_page(), &[], "");
    file.extend_from_slice(
        b"5 0 obj\n<< >>\nendobj6 0 obj\n<< /Title (Ola N\\157rdmann) >>\nendobj\n",
    );
    let v = scan(&file, &text_spec());
    assert!(
        places(&v).contains(&Place::String) || could_not_check(&v),
        "{v:?}"
    );
}

#[test]
fn a_length_that_swallows_the_next_object_could_not_be_checked() {
    // Stream 5's /Length runs over object 6 up to object 6's own endstream.
    let inner = stream(
        "/Type /EmbeddedFile /Filter /FlateDecode",
        &kit::flate(SECRET.as_bytes()),
    );
    let mut body = b"x".to_vec();
    body.extend_from_slice(b"\nendstream\nendobj\n6 0 obj\n");
    body.extend_from_slice(&inner[..inner.len() - b"\nendstream".len()]);
    let file = page_with(plain_page(), &[stream("/Type /EmbeddedFile", &body)], "");
    assert_eq!(
        scan(&file, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::BadStream)
    );
}

#[test]
fn data_after_the_end_of_compressed_data_could_not_be_checked() {
    let mut data = kit::flate(b"nothing here");
    data.extend_from_slice(b"more data that no reader looks at");
    let file = attached("/Filter /FlateDecode", &data);
    assert_eq!(
        scan(&file, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::BadStream)
    );
}

#[test]
fn rich_text_is_read_with_its_tags_out() {
    let file = page_with(
        plain_page(),
        &[b"<< /Type /Annot /Subtype /Text /RC (<p>Ola <b>Nord</b>mann</p>) >>".to_vec()],
        "",
    );
    only(scan(&file, &text_spec()), Place::String);
}

#[test]
fn xfa_and_utf_16_xml_are_read_with_their_markup_out() {
    let xfa = b"<?xml version=\"1.0\"?><xfa:datasets><name>Ola&#32;Nordmann</name></xfa:datasets>";
    let file = page_with(plain_page(), &[stream("", xfa)], "");
    assert!(places(&scan(&file, &text_spec())).contains(&Place::Stream));
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend(utf16le(
        "<x:xmpmeta><dc:creator>Ola <b/>Nordmann</dc:creator></x:xmpmeta>",
    ));
    let file = page_with(
        plain_page(),
        &[stream("/Type /Metadata /Subtype /XML", &utf16)],
        "",
    );
    assert!(places(&scan(&file, &text_spec())).contains(&Place::Stream));
}

#[test]
fn the_scrub_also_covers_launch_actions_attachment_annotations_and_widgets() {
    // The name of a field is not the author of a comment, and a widget's /T stays for the authors.
    let field = page_with(
        plain_page(),
        &[b"<< /Type /Annot /Subtype /Widget /Rect [0 0 1 1] /FT /Tx /T (name) >>".to_vec()],
        "",
    );
    assert_eq!(
        scan(&field, &scrub(ScrubSet::ANNOT_AUTHORS)),
        Verdict::Clean
    );
    for (dict, set) in [
        ("<< /S /Launch /F (cmd.exe) >>", ScrubSet::SCRIPTS),
        (
            "<< /Type /Annot /Subtype /FileAttachment /Contents () >>",
            ScrubSet::ATTACHMENTS,
        ),
        ("<< /Subtype /Widget /V (x) >>", ScrubSet::FIELD_VALUES),
        ("<< /T (a) /V (x) >>", ScrubSet::FIELD_VALUES),
    ] {
        let file = page_with(plain_page(), &[dict.as_bytes().to_vec()], "");
        only(scan(&file, &scrub(set)), Place::Scrub);
    }
}

#[test]
fn a_needle_of_which_nothing_is_left_once_folded_refuses_the_spec() {
    // Hyphens and a soft hyphen: valid text for the protocol, but nothing to compare as text.
    let spec = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, "--\u{AD}")],
        ..CheckSpec::default()
    };
    assert_eq!(
        scan(&page_with(plain_page(), &[], ""), &spec),
        Verdict::CouldNotCheck(Unchecked::BadStructure)
    );
}

#[test]
fn a_text_needle_that_is_not_text_refuses_the_spec() {
    let spec = CheckSpec {
        needles: vec![Needle {
            kind: NeedleKind::Text,
            bytes: vec![0xFF, 0xFE, b'a'],
        }],
        ..CheckSpec::default()
    };
    assert_eq!(
        scan(&page_with(plain_page(), &[], ""), &spec),
        Verdict::CouldNotCheck(Unchecked::BadStructure)
    );
}

/// The cases of the corpus for the places the first self-check did not read through fonts: the
/// bytes and structure layers alone find each.
#[test]
fn text_outside_the_page_text_is_read_through_its_fonts() {
    for (name, place) in [
        ("font-differences-unused.plain", Place::Name),
        ("annot-appearance-glyph-codes.plain", Place::FontText),
        ("form-winansi-undrawn.plain", Place::FontText),
        ("text-compatibility.plain", Place::String),
    ] {
        let case = kit::redact::corpus_cases()
            .into_iter()
            .find(|c| c.name == name)
            .expect("the corpus has the case");
        let v = scan(&case.pdf, &case.marks.check_spec());
        assert!(places(&v).contains(&place), "{name}: {v:?}");
    }
}

#[test]
fn a_literal_string_of_content_that_does_not_end_could_not_be_checked() {
    // What follows the open string cannot be read as content, so it is not called clean.
    let file = page_with(stream("", b"BT (no end to this"), &[], "");
    assert_eq!(
        scan(&file, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::BadStream)
    );
}

#[test]
fn a_font_program_is_never_read_as_content() {
    // A TrueType program (as the structure says: /FontFile2 of a descriptor) whose binary data
    // holds a "(" that does not end, and one that nothing points to (its dictionary says what it
    // is). Read as content, each would be a string that does not end: "could not check". Their
    // bytes are still searched.
    let program = |extra: &[u8]| {
        let mut p = b"\x00\x01\x00\x00\x00\x09cmap(\x81\x02\x03".to_vec();
        p.extend_from_slice(extra);
        p
    };
    let font = b"<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+T /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>".to_vec();
    let desc = b"<< /Type /FontDescriptor /Flags 32 /FontFile2 7 0 R >>".to_vec();
    let content = stream("", b"BT /F1 12 Tf 10 10 Td (Hello) Tj ET");
    for (extra, orphan) in [
        (
            vec![
                font.clone(),
                desc.clone(),
                stream("/Length1 13", &program(b"")),
            ],
            false,
        ),
        (vec![stream("/Length1 13", &program(b""))], true),
    ] {
        let file = page_with(content.clone(), &extra, "");
        assert_eq!(
            scan(&file, &text_spec()),
            Verdict::Clean,
            "orphan: {orphan}"
        );
        // Also when only images are looked for (the text is not read through fonts then).
        assert_eq!(
            scan(&file, &image_spec(b"not in the file")),
            Verdict::Clean,
            "orphan: {orphan}"
        );
    }
    // The needle in the bytes of the program is found.
    let file = page_with(
        content,
        &[
            font,
            desc,
            stream("/Length1 13", &program(SECRET.as_bytes())),
        ],
        "",
    );
    assert!(places(&scan(&file, &text_spec())).contains(&Place::Stream));
}

#[test]
fn a_name_over_a_column_break_is_found() {
    // Two columns, the right one drawn first: "Ola" ends the left column and "Nordmann" starts
    // the right one, far apart in the order of the stream and of the page. The strings are shown
    // one letter at a time, so that the byte layers do not see the words.
    let spaced = |t: &str| -> String {
        let items: Vec<String> = t.chars().map(|c| format!("({c})")).collect();
        format!("[{}] TJ", items.join(" 0 "))
    };
    let content = format!(
        "BT /F1 12 Tf 1 0 0 1 330 700 Tm {} 1 0 0 1 330 686 Tm (the long day) Tj 1 0 0 1 72 700 Tm (This is a story) Tj 1 0 0 1 72 686 Tm {} ET",
        spaced("Nordmann went"),
        spaced("said to be Ola")
    );
    let font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
        .to_vec();
    let file = page_with(
        stream("", content.as_bytes()),
        std::slice::from_ref(&font),
        "",
    );
    only(scan(&file, &text_spec()), Place::FontText);
    // Inside a word, a break without a hyphen is no cut: "Nord" and "mann" alone are clean.
    let content = format!(
        "BT /F1 12 Tf 1 0 0 1 330 700 Tm {} 1 0 0 1 72 686 Tm {} ET",
        spaced("mann went"),
        spaced("said to be Ola Nord")
    );
    let file = page_with(stream("", content.as_bytes()), &[font], "");
    assert_eq!(scan(&file, &text_spec()), Verdict::Clean);
}

/// `t` shown one letter at a time, so that the byte layers do not see the words.
fn spaced(t: &str) -> String {
    let items: Vec<String> = t.chars().map(|c| format!("({c})")).collect();
    format!("[{}] TJ", items.join(" 0 "))
}

const HELVETICA: &[u8] =
    b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

#[test]
fn a_name_over_a_page_break_is_found() {
    // "Ola" ends page 1 and "Nordmann" starts page 2: the streams of a page and of the next are
    // searched together.
    let two_pages = |first: &str, second: &str| {
        pdf(
            &[
                b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
                b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_vec(),
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
                stream("", format!("BT /F1 12 Tf 72 700 Td (This is a story) Tj 0 -14 Td {} ET", spaced(first)).as_bytes()),
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
                stream("", format!("BT /F1 12 Tf 72 700 Td {} ET", spaced(second)).as_bytes()),
                HELVETICA.to_vec(),
            ],
            "",
        )
    };
    only(
        scan(&two_pages("named Ola", "Nordmann went home"), &text_spec()),
        Place::FontText,
    );
    // Without the name over the break: clean.
    assert_eq!(
        scan(&two_pages("named Kari", "Nordmann went home"), &text_spec()),
        Verdict::Clean
    );
}

#[test]
fn a_name_over_a_line_break_into_a_form_the_page_draws_is_found() {
    let file = |first: &str| {
        pdf(
            &[
                b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
                b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> /XObject << /X1 5 0 R >> >> >>".to_vec(),
                stream("", format!("BT /F1 12 Tf 72 700 Td {} ET q 1 0 0 1 72 686 cm /X1 Do Q", spaced(first)).as_bytes()),
                stream(
                    "/Type /XObject /Subtype /Form /BBox [0 0 400 20] /Resources << /Font << /F1 6 0 R >> >>",
                    format!("BT /F1 12 Tf 0 0 Td {} ET", spaced("Nordmann went home")).as_bytes(),
                ),
                HELVETICA.to_vec(),
            ],
            "",
        )
    };
    only(scan(&file("said to be Ola"), &text_spec()), Place::FontText);
    assert_eq!(scan(&file("said to be Kari"), &text_spec()), Verdict::Clean);
}

#[test]
fn accents_drawn_as_glyphs_of_their_own_are_read_without_diacritics() {
    // A circumflex (U+02C6, WinAnsi 0x88) drawn after the i it sits over, the letters one at a
    // time: the reading without diacritics of the needle and of the text compares them.
    let content = b"BT /F1 14 Tf 72 700 Td [(B) 0 (e) 0 (n) 0 (o) 0 (i) 277.5 (\\210) 55.5 (t) 0 ( ) 0 (D) 0 (a) 0 (h) 0 (l)] TJ ET";
    let file = pdf(
        &[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream("", content),
            HELVETICA.to_vec(),
        ],
        "",
    );
    let spec = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, "Benoît Dahl")],
        ..CheckSpec::default()
    };
    only(scan(&file, &spec), Place::FontText);
    // The same reading of the needle alone: a needle with a stroke letter is found in text with
    // a spacing accent in it, not in text without one (another name).
    let needles = bytes::Needles::prepare(&CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, "Bjørn Sæther")],
        ..CheckSpec::default()
    })
    .unwrap();
    // With a code the font gives no character (a control code) in the name too: could not
    // check.
    let content = b"BT /F1 14 Tf 72 700 Td [(B) 0 (e) 0 (n) 0 (o) 0 (i) 277.5 (\\210) 55.5 (t) 0 ( ) 0 (\\001) 0 (a) 0 (h) 0 (l)] TJ ET";
    let file = pdf(
        &[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream("", content),
            HELVETICA.to_vec(),
        ],
        "",
    );
    assert_eq!(scan(&file, &spec), Verdict::CouldNotCheck(Unchecked::Font));
    // A needle with a stroke letter, the text with the plain letter and a gap: only the reading
    // without diacritics of both can tell that the name may be there.
    let content = b"BT /F1 14 Tf 72 700 Td [(B) 0 (j) 0 (o) 0 (r) 0 (n) 0 ( ) 0 (D) 0 (a) 0 (h) 0 (l) 0 (b) 0 (e) 0 (\\001) 0 (g)] TJ ET";
    let file = pdf(
        &[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream("", content),
            HELVETICA.to_vec(),
        ],
        "",
    );
    let stroke = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, "Bjørn Dahlberg")],
        ..CheckSpec::default()
    };
    assert_eq!(
        scan(&file, &stroke),
        Verdict::CouldNotCheck(Unchecked::Font)
    );
    let read = |t: &str| bytes::fold_read(&t.chars().collect::<Vec<_>>());
    assert!(needles.find_folded(&bytes::fold("Bjorn Sæther")).is_empty());
    assert!(needles.find_read(&read("Bjorn Sæther"), false).is_empty());
    assert_eq!(
        needles.find_read(&read("Bjo\u{2C6}rn Sæther"), false).len(),
        1
    );
    assert!(needles.find_read(&read("Bjarne Sæther"), false).is_empty());
    // A needle without diacritics, the text with accents drawn as glyphs of their own (TeX draws
    // the accent first): only the reading without diacritics of the text read through its fonts
    // compares them.
    let content =
        b"BT /F1 14 Tf 72 700 Td [(J) 0 (\\264) 0 (er) 0 (\\210) 0 (ome) 0 ( Dahl)] TJ ET";
    let file = pdf(
        &[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
            stream("", content),
            HELVETICA.to_vec(),
        ],
        "",
    );
    let plain = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, "Jerome Dahl")],
        ..CheckSpec::default()
    };
    only(scan(&file, &plain), Place::FontText);
}

#[test]
fn texts_are_compared_in_nfkc() {
    // The needle in mathematical sans-serif letters (compatibility forms that NFKC folds to the
    // plain letters), in a UTF-16 string.
    let math: String = SECRET
        .chars()
        .map(|c| match c {
            'A'..='Z' => char::from_u32(0x1D5A0 + (c as u32 - 'A' as u32)).unwrap(),
            'a'..='z' => char::from_u32(0x1D5BA + (c as u32 - 'a' as u32)).unwrap(),
            c => c,
        })
        .collect();
    let hex: String = [0xFEu8, 0xFF]
        .into_iter()
        .chain(math.encode_utf16().flat_map(|u| u.to_be_bytes()))
        .map(|b| format!("{b:02X}"))
        .collect();
    let file = page_with(
        plain_page(),
        &[format!("<< /Title <{hex}> >>").into_bytes()],
        "",
    );
    only(scan(&file, &text_spec()), Place::String);
}

// ---- the canonical profile --------------------------------------------------------------------

/// A file in the shape PDFium's full rewrite gives: one page whose content is `content`.
fn canonical(content: &[u8]) -> Vec<u8> {
    let mut stream = format!("<</Length {}>>stream\r\n", content.len()).into_bytes();
    stream.extend_from_slice(content);
    stream.extend_from_slice(b"\r\nendstream");
    let objects: [&[u8]; 4] = [
        b"<</Pages 2 0 R /Type/Catalog>>",
        b"<</Count 1/Kids[ 3 0 R ]/Type/Pages>>",
        b"<</Contents 4 0 R /MediaBox[ 0 0 612 792]/Parent 2 0 R /Resources<<>>/Type/Page>>",
        &stream,
    ];
    let mut out = b"%PDF-1.7\r\n%\xA1\xB3\xC5\xD7\r\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\r\n", i + 1).into_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\r\nendobj\r\n");
    }
    let xref = out.len();
    out.extend_from_slice(b"xref\r\n0 5\r\n0000000000 65535 f\r\n");
    for o in offsets {
        out.extend(format!("{o:010} 00000 n\r\n").into_bytes());
    }
    out.extend(
        format!(
            "trailer\r\n<</Root 1 0 R /Size 5/ID[<01><01>]>>\r\nstartxref\r\n{xref}\r\n%%EOF\r\n"
        )
        .into_bytes(),
    );
    out
}

#[test]
fn a_file_in_the_canonical_profile_can_be_clean() {
    let file = canonical(b"0 g 72 400 50 50 re f");
    assert!(partridge_pdftext::canon::problems(&file).is_empty());
    assert_eq!(super::scan(&file, &text_spec()), Verdict::Clean);
}

#[test]
fn a_file_outside_the_canonical_profile_could_not_be_checked() {
    // The same file with a comment after the end of the file, and with an object nothing uses.
    let mut tail = canonical(b"0 g 72 400 50 50 re f");
    tail.extend_from_slice(b"% a comment\r\n");
    assert_eq!(
        super::scan(&tail, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::Profile)
    );
    let orphan = page_with(plain_page(), &[b"<< /Producer (x) >>".to_vec()], "");
    assert_eq!(
        super::scan(&orphan, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::Profile)
    );
    // A finding still wins.
    let found = page_with(plain_page(), &[b"<< /Title (Ola Nordmann) >>".to_vec()], "");
    assert!(matches!(
        super::scan(&found, &text_spec()),
        Verdict::Found(_)
    ));
}

// ---- the reading through fonts: nothing is passed over in silence ------------------------------

#[test]
fn a_stream_that_shows_strings_and_is_not_content_could_not_be_checked() {
    // Nothing points to it, it shows a string, and most of its words are not operators: it may be
    // content that a reader reads, so its text is not known.
    let file = page_with(
        plain_page(),
        &[stream(
            "",
            b"alpha beta gamma delta epsilon zeta (x) Tj eta theta iota",
        )],
        "",
    );
    assert_eq!(
        scan(&file, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::Font)
    );
}

#[test]
fn a_stream_the_two_readers_do_not_agree_on_could_not_be_checked() {
    // A `stream` keyword with a space before its end of line: the check's own reader takes it as
    // a stream, the reader of fonts does not.
    let mut file = page_with(plain_page(), &[], "");
    let at = file
        .windows(8)
        .position(|w| w == b"stream\nB" || w == b"stream\n0")
        .unwrap();
    file.insert(at + 6, b' ');
    let v = scan(&file, &text_spec());
    assert_eq!(v, Verdict::CouldNotCheck(Unchecked::BadStream));
}

#[test]
fn a_font_whose_codes_cannot_be_read_could_not_be_checked() {
    // A composite font with a predefined CMap whose code lengths are not known.
    // One code: too short to hide the name behind it, so only the font itself is in doubt.
    let content = stream("", b"BT /F1 12 Tf <81> Tj ET");
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_vec(),
        content,
    ];
    objects.push(
        b"<< /Type /Font /Subtype /Type0 /BaseFont /MS-Mincho /Encoding /90ms-RKSJ-H /DescendantFonts [6 0 R] >>"
            .to_vec(),
    );
    objects.push(
        b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /MS-Mincho /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> >>"
            .to_vec(),
    );
    let file = pdf(&objects, "");
    assert_eq!(
        scan(&file, &text_spec()),
        Verdict::CouldNotCheck(Unchecked::Font)
    );
}

#[test]
fn text_shown_elsewhere_is_found_only_outside_the_content_of_the_pages() {
    let spec = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Elsewhere, SECRET)],
        ..CheckSpec::default()
    };
    let text = format!("BT /F1 12 Tf 10 10 Td ({SECRET}) Tj ET");
    let xmp = format!(
        "<?xpacket begin=''?><x:xmpmeta xmlns:x='adobe:ns:meta/'><dc:title>{SECRET}</dc:title></x:xmpmeta><?xpacket end='w'?>"
    );
    // On the page only (its content and its bytes): the copy stays, nothing is found.
    let on_page = page_with(stream("", text.as_bytes()), &[], "");
    assert_eq!(scan(&on_page, &spec), Verdict::Clean);
    // In the metadata, an attached file, a string of an object: found.
    let cases: Vec<Vec<u8>> = vec![
        page_with(
            stream("", b"BT ET"),
            &[stream("/Type /Metadata /Subtype /XML", xmp.as_bytes())],
            "",
        ),
        page_with(
            stream("", b"BT ET"),
            &[stream("/Type /EmbeddedFile", SECRET.as_bytes())],
            "",
        ),
        page_with(
            stream("", b"BT ET"),
            &[format!("<< /Title ({SECRET}) >>").into_bytes()],
            " /Info 5 0 R",
        ),
    ];
    for (i, file) in cases.iter().enumerate() {
        assert!(matches!(scan(file, &spec), Verdict::Found(_)), "case {i}");
    }
    // The syntax of PDF and of XML is no text: a word that is a key or a name (`/Type /Page`) or
    // the name of an XML element.
    let page = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Elsewhere, "Page")],
        ..CheckSpec::default()
    };
    let xmp = "<?xpacket begin=''?><x:xmpmeta xmlns:x='adobe:ns:meta/'><xmpMM:DocumentID>uuid:1</xmpMM:DocumentID></x:xmpmeta><?xpacket end='w'?>";
    let syntax = page_with(
        stream("", b"BT ET"),
        &[
            stream("/Type /Metadata /Subtype /XML", xmp.as_bytes()),
            b"<< /Page /Page /PageMode /UseNone >>".to_vec(),
        ],
        " /Info 6 0 R",
    );
    assert_eq!(scan(&syntax, &page), Verdict::Clean);
    let document = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Elsewhere, "Document")],
        ..CheckSpec::default()
    };
    assert_eq!(scan(&syntax, &document), Verdict::Clean);
    // The same needles as text of the page's content would be found as usual.
    let text_needle = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, "Page")],
        ..CheckSpec::default()
    };
    assert!(matches!(scan(&syntax, &text_needle), Verdict::Found(_)));
}
