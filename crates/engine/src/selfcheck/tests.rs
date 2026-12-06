//! One test for each way the bytes and structure layers find what must be gone (and each way they
//! give up). Each test is built so that its way is the only one that can find the needle: a
//! change that turns one way off turns its test red (see the mutation notes of the self-check).

use super::*;
use partridge_testkit as kit;

const SECRET: &str = "Ola Nordmann";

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
    // Only in the stored bytes of a JPEG: no layer decodes a picture or reads it as text.
    let mut jpeg = b"\xff\xd8\xff\xfe\x00\x10".to_vec();
    jpeg.extend_from_slice(SECRET.as_bytes());
    jpeg.extend_from_slice(b"\xff\xd9");
    let file = page_with(
        plain_page(),
        &[stream(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /DCTDecode",
            &jpeg,
        )],
        "",
    );
    only(scan(&file, &text_spec()), Place::Bytes);
}

#[test]
fn the_raw_bytes_are_searched_in_utf_16() {
    let mut data = b"\xff\xd8".to_vec();
    data.extend_from_slice(&utf16le(SECRET));
    let file = page_with(
        plain_page(),
        &[stream(
            "/Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /DCTDecode",
            &data,
        )],
        "",
    );
    only(scan(&file, &text_spec()), Place::Bytes);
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
    let content = stream(
        "/Filter /FlateDecode",
        &kit::flate(b"BT /F1 12 Tf (Ola N\\157rdmann) Tj ET"),
    );
    only(
        scan(&page_with(content, &[], ""), &text_spec()),
        Place::Stream,
    );
}

#[test]
fn the_pieces_of_content_are_joined() {
    let content = stream(
        "/Filter /FlateDecode",
        &kit::flate(b"BT /F1 12 Tf [(Ol) -20 (a No) 30 (rd)] TJ (mann) Tj ET"),
    );
    only(
        scan(&page_with(content, &[], ""), &text_spec()),
        Place::Stream,
    );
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
    only(scan(&file, &text_spec()), Place::Stream);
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
    ] {
        let file = page_with(plain_page(), &[dict.as_bytes().to_vec()], "");
        only(scan(&file, &scrub(set)), Place::Scrub);
        // Another part of the scrub does not look at it.
        let other = ScrubSet::ALL;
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
        let content = stream(
            "/Filter /FlateDecode",
            &kit::flate(format!("BT /F1 12 Tf {shown} Tj ET").as_bytes()),
        );
        only(scan(&page_with(content, &[], ""), &spec), Place::Stream);
    }
}
