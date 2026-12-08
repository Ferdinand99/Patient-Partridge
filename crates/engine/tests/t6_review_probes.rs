//! Review probes of the flatten (shared resources reached by other ways than a page, structure
//! trees, hostile content on a page that stays), kept as tests.
//!
//! `cargo test -p partridge-engine --test t6_review_probes -- --nocapture` prints what each probe
//! found.
//!
//! Every probe makes page 0 flat (page 1 stays) and asserts the SECURE outcome: either the flatten
//! is refused (fail closed), or nothing the flat page alone drew is anywhere in the saved file (raw
//! bytes, inflated streams, and the self-check's `scan` with the secret as a needle). A failing
//! probe is a finding. The `quality_*` probes assert that a page that stays still draws what it
//! drew before.

mod common;

use common::{ask, engine, error_code, open, page_text, save_all};
use partridge_engine::selfcheck::scan;
use partridge_protocol::{
    CheckSpec, ErrorCode, FlattenReport, FlattenSpec, Needle, NeedleKind, RedactRequest,
    RedactResponse, RequestBody, ResponseBody, Verdict, FLATTEN_DEFAULT_DPI,
};
use partridge_testkit as kit;
use partridge_testkit::scrub::{file, s, v, O};

/// Drawn only by the flat page, through a form XObject of the shared resources.
const FORM_SECRET: &str = "Quokka Tangerine";
/// Drawn only by the flat page, directly in its content stream.
const PAGE_SECRET: &str = "Narwhal Pistachio";
/// The alternative text of a figure drawn only on the flat page.
const ALT_SECRET: &str = "Wombat Saffron";

const HELVETICA: &str =
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";

fn spec0() -> FlattenSpec {
    FlattenSpec {
        pages: vec![0],
        dpi: FLATTEN_DEFAULT_DPI,
        gray: false,
        burn: Vec::new(),
        into_new: false,
        drop_shared: false,
    }
}

enum Outcome {
    Refused(ErrorCode),
    Flat(FlattenReport, Vec<u8>),
}

fn flatten_and_save(raw: &[u8]) -> Outcome {
    let mut guard = engine();
    let e = &mut guard.0;
    let doc = open(e, raw, None).expect("the probe file opens");
    let r = match ask(
        e,
        RequestBody::Redact(RedactRequest::Flatten { doc, spec: spec0() }),
    ) {
        ResponseBody::Redact(RedactResponse::Flattened(r)) => r,
        // Refused, naming the pages that stay and draw what page 0 drew (nothing changed).
        ResponseBody::Redact(RedactResponse::FlattenShared(shared)) => {
            eprintln!("  shared with the pages that stay: {shared:?}");
            let _ = ask(e, RequestBody::Close { doc });
            return Outcome::Refused(ErrorCode::FlattenFailed);
        }
        other => {
            let code = error_code(other);
            let _ = ask(e, RequestBody::Close { doc });
            return Outcome::Refused(code);
        }
    };
    let out = save_all(e, doc);
    let _ = ask(e, RequestBody::Close { doc });
    Outcome::Flat(r, out)
}

/// Where a secret is in a file: raw/inflated bytes, and the self-check's scan.
fn where_is(out: &[u8], secret: &str) -> (bool, Verdict) {
    let spec = CheckSpec {
        needles: vec![Needle::text(NeedleKind::Text, secret)],
        ..CheckSpec::default()
    };
    (kit::text_in_file(out, secret), scan(out, &spec))
}

/// Asserts the secure outcome for `secret` and says what happened.
fn assert_gone(name: &str, raw: &[u8], secret: &str) {
    assert!(
        kit::text_in_file(raw, secret),
        "{name}: the probe's input must hold the secret"
    );
    match flatten_and_save(raw) {
        Outcome::Refused(code) => eprintln!("PROBE {name}: refused ({code:?}) -- fail closed"),
        Outcome::Flat(r, out) => {
            let (bytes, verdict) = where_is(&out, secret);
            eprintln!(
                "PROBE {name}: flattened (structure={}), secret in bytes={bytes}, scan={verdict:?}",
                r.structure
            );
            assert!(
                !bytes && verdict == Verdict::Clean,
                "{name}: LEAK - what only the flat page drew is still in the saved file (bytes={bytes}, scan={verdict:?})"
            );
        }
    }
}

/// The base: page 0 (made flat) draws form `/FmS` (31) of the shared resources 30, which shows
/// [`FORM_SECRET`]; page 1 (stays) shows "Kept page" in `/F1`. `page1_res` is page 1's
/// `/Resources` value, `catalog`/`page0`/`page1` are added to those dictionaries, `pages_node` to
/// the root of the page tree, `parent` is each page's `/Parent` entry (or empty).
#[allow(clippy::too_many_arguments)]
fn doc(
    catalog: &str,
    pages_node: &str,
    parent: &str,
    page0: &str,
    page1: &str,
    page1_res: &str,
    page1_content: &[u8],
    extra: &[(u32, O)],
) -> Vec<u8> {
    let mut objs = vec![
        (1, v(&format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>"))),
        (
            2,
            v(&format!(
                "<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2{pages_node} >>"
            )),
        ),
        (3, v(HELVETICA)),
        (
            4,
            v(&format!(
                "<< /Type /Page {parent} /MediaBox [0 0 400 400] /Resources 30 0 R /Contents 5 0 R{page0} >>"
            )),
        ),
        (5, s("", b"q 1 0 0 1 50 200 cm /FmS Do Q")),
        (
            6,
            v(&format!(
                "<< /Type /Page {parent} /MediaBox [0 0 400 400] /Resources {page1_res} /Contents 7 0 R{page1} >>"
            )),
        ),
        (7, s("", page1_content)),
        (
            30,
            v("<< /Font << /F1 3 0 R >> /XObject << /FmS 31 0 R >> >>"),
        ),
        (
            31,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 50] /Resources << /Font << /F1 3 0 R >> >>",
                format!("BT /F1 14 Tf 5 20 Td ({FORM_SECRET}) Tj ET").as_bytes(),
            ),
        ),
    ];
    objs.extend(extra.iter().cloned());
    file(&objs, "", false, &[])
}

const KEPT: &[u8] = b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET";

/// A text field on page 1 (24) with its appearance (25).
fn kept_field(dr: &str) -> Vec<(u32, O)> {
    vec![
        (
            24,
            v(&format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (other) /V (Stays) /Rect [40 200 240 220] /P 6 0 R /AP << /N 25 0 R >>{dr} >>")),
        ),
        (
            25,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 200 20] /Resources << /Font << /F1 3 0 R >> >>",
                b"/Tx BMC BT /F1 10 Tf 2 5 Td (Stays) Tj ET EMC",
            ),
        ),
    ]
}

// ---------------------------------------------------------------------------------------------
// Controls: what the PR already handles (expected to pass).

#[test]
fn control_shared_resources_between_pages_are_cut() {
    let raw = doc("", "", "/Parent 2 0 R", "", "", "30 0 R", KEPT, &[]);
    assert_gone("control-shared", &raw, FORM_SECRET);
}

#[test]
fn control_indirect_type3_font_resources_are_cut() {
    // Page 1 uses a Type 3 font (an object of its own) whose resources are the shared ones.
    let raw = doc(
        "",
        "",
        "/Parent 2 0 R",
        "",
        "",
        "<< /Font << /F1 3 0 R /T3 41 0 R >> >>",
        b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET BT /T3 12 Tf 72 200 Td (a) Tj ET",
        &[
            (
                41,
                v("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 40 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources 30 0 R >>"),
            ),
            (40, s("", b"100 0 0 0 100 100 d1 0 0 100 100 re f")),
        ],
    );
    assert_gone("control-type3-indirect", &raw, FORM_SECRET);
}

// ---------------------------------------------------------------------------------------------
// Leak probes (security focus 1).

/// The interactive form's default resources are the very dictionary the pages share: `/DR` is not
/// an owner whose content is read, so it is never cut.
#[test]
fn probe_acroform_dr_shares_the_page_resources() {
    let raw = doc(
        " /AcroForm << /Fields [24 0 R] /DR 30 0 R /DA (/F1 10 Tf 0 g) >>",
        "",
        "/Parent 2 0 R",
        "",
        " /Annots [24 0 R]",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT,
        &kept_field(""),
    );
    assert_gone("acroform-dr", &raw, FORM_SECRET);
}

/// The same through a field's own `/DR`.
#[test]
fn probe_field_dr_shares_the_page_resources() {
    let raw = doc(
        " /AcroForm << /Fields [24 0 R] /DA (/F1 10 Tf 0 g) >>",
        "",
        "/Parent 2 0 R",
        "",
        " /Annots [24 0 R]",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT,
        &kept_field(" /DR 30 0 R"),
    );
    assert_gone("field-dr", &raw, FORM_SECRET);
}

/// A Type 3 font written in place in the font dictionary of the page that stays, with the shared
/// resources: `pruned_resources(None, ..)` is `None` for a dictionary in place, and `read_usage`
/// only walks top-level objects, so its resources are written whole.
#[test]
fn probe_type3_font_in_place_keeps_the_shared_resources() {
    let raw = doc(
        "",
        "",
        "/Parent 2 0 R",
        "",
        "",
        "<< /Font << /F1 3 0 R /T3 << /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /a 40 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [100] /Resources 30 0 R >> >> >>",
        b"BT /F1 12 Tf 72 300 Td (Kept page) Tj ET BT /T3 12 Tf 72 200 Td (a) Tj ET",
        &[(40, s("", b"100 0 0 0 100 100 d1 0 0 100 100 re f"))],
    );
    assert_gone("type3-in-place", &raw, FORM_SECRET);
}

/// The root of the page tree has `/Resources` (the shared ones), but the pages do not name it as
/// their `/Parent`: the tree nodes that lose their resources are found only through `/Parent`.
#[test]
fn probe_page_tree_node_not_on_a_parent_chain_keeps_its_resources() {
    let raw = doc(
        "",
        " /Resources 30 0 R",
        "",
        "",
        "",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT,
        &[],
    );
    assert_gone("tree-node-no-parent", &raw, FORM_SECRET);
}

/// As above, with the pages under an intermediate node (8) that has no `/Parent` of its own: the
/// root (2) is listed in no chain.
#[test]
fn probe_root_above_a_node_without_parent_keeps_its_resources() {
    let objs = vec![
        (1, v("<< /Type /Catalog /Pages 2 0 R >>")),
        (
            2,
            v("<< /Type /Pages /Kids [8 0 R] /Count 2 /Resources 30 0 R >>"),
        ),
        (8, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
        (3, v(HELVETICA)),
        (
            4,
            v("<< /Type /Page /Parent 8 0 R /MediaBox [0 0 400 400] /Resources 30 0 R /Contents 5 0 R >>"),
        ),
        (5, s("", b"q 1 0 0 1 50 200 cm /FmS Do Q")),
        (
            6,
            v("<< /Type /Page /Parent 8 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>"),
        ),
        (7, s("", KEPT)),
        (
            30,
            v("<< /Font << /F1 3 0 R >> /XObject << /FmS 31 0 R >> >>"),
        ),
        (
            31,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 300 50] /Resources << /Font << /F1 3 0 R >> >>",
                format!("BT /F1 14 Tf 5 20 Td ({FORM_SECRET}) Tj ET").as_bytes(),
            ),
        ),
    ];
    let raw = file(&objs, "", false, &[]);
    assert_gone("root-above-orphan-node", &raw, FORM_SECRET);
}

/// A structure tree that names no page (no `/Pg`, no `/StructParents`), whose marked-content
/// reference has `/Stm` = the flat page's old content stream: the tree is not taken as describing
/// the flat page, and `/Stm` keeps the old content stream reachable.
#[test]
fn probe_structure_mcr_stm_keeps_the_old_content_stream() {
    let objs = vec![
        (
            1,
            v("<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 50 0 R /MarkInfo << /Marked true >> >>"),
        ),
        (2, v("<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>")),
        (3, v(HELVETICA)),
        (
            4,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>"),
        ),
        (
            5,
            s(
                "",
                format!("/P << /MCID 0 >> BDC BT /F1 14 Tf 72 300 Td ({PAGE_SECRET}) Tj ET EMC")
                    .as_bytes(),
            ),
        ),
        (
            6,
            v("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>"),
        ),
        (7, s("", KEPT)),
        (50, v("<< /Type /StructTreeRoot /K [51 0 R] >>")),
        (
            51,
            v("<< /Type /StructElem /S /P /P 50 0 R /K [<< /Type /MCR /Stm 5 0 R /MCID 0 >>] >>"),
        ),
    ];
    let raw = file(&objs, "", false, &[]);
    assert_gone("struct-mcr-stm", &raw, PAGE_SECRET);
}

/// A structure element without `/Pg` whose object reference names the form only the flat page
/// draws (and whose `/Alt` describes it).
#[test]
fn probe_structure_objr_keeps_the_form_of_the_flat_page() {
    let raw = doc(
        " /StructTreeRoot 50 0 R /MarkInfo << /Marked true >>",
        "",
        "/Parent 2 0 R",
        "",
        "",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT,
        &[
            (50, v("<< /Type /StructTreeRoot /K [51 0 R] >>")),
            (
                51,
                v(&format!("<< /Type /StructElem /S /Figure /P 50 0 R /Alt ({ALT_SECRET}) /K [<< /Type /OBJR /Obj 31 0 R >>] >>")),
            ),
        ],
    );
    assert_gone("struct-objr-form", &raw, FORM_SECRET);
}

/// Same tree: the alternative text of the figure that was on the flat page.
#[test]
/// (Marked content by MCID, no `/Pg` anywhere, no `/StructParents` on the page: a tree that names no
/// page by any link, so the "describes a flat page" rule cannot see it.)
fn probe_structure_without_pg_keeps_the_alt_text_of_the_flat_page() {
    let raw = doc(
        " /StructTreeRoot 50 0 R /MarkInfo << /Marked true >>",
        "",
        "/Parent 2 0 R",
        "",
        "",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT,
        &[
            (50, v("<< /Type /StructTreeRoot /K [51 0 R] >>")),
            (
                51,
                v(&format!(
                    "<< /Type /StructElem /S /Figure /P 50 0 R /Alt ({ALT_SECRET}) /K 0 >>"
                )),
            ),
        ],
    );
    assert_gone("struct-alt-no-pg", &raw, ALT_SECRET);
}

// ---------------------------------------------------------------------------------------------
// Quality: what a page that stays draws (resource pruning must not cut what it uses).

/// What the page that stays shows after the flatten, or `None` when the flatten was refused.
fn kept_text_after(raw: &[u8]) -> Option<String> {
    match flatten_and_save(raw) {
        Outcome::Refused(code) => {
            eprintln!("  refused ({code:?})");
            None
        }
        Outcome::Flat(_, out) => {
            let mut guard = engine();
            let e = &mut guard.0;
            let doc = open(e, &out, None).unwrap();
            let t = page_text(e, doc, 1).0;
            let _ = ask(e, RequestBody::Close { doc });
            Some(t)
        }
    }
}

/// A form without `/Resources` on the page that stays (PDF 1.1: it uses the page's): the page's
/// content names only the form, so the font the form uses is cut from the page.
#[test]
fn quality_form_without_resources_on_a_kept_page_still_draws() {
    let raw = doc(
        "",
        "",
        "/Parent 2 0 R",
        "",
        "",
        "<< /Font << /F1 3 0 R >> /XObject << /FmK 33 0 R >> >>",
        b"q /FmK Do Q",
        &[(
            33,
            s(
                "/Type /XObject /Subtype /Form /BBox [0 0 400 400]",
                b"BT /F1 14 Tf 72 300 Td (Kept form text) Tj ET",
            ),
        )],
    );
    // Before: PDFium shows the form's text on page 1.
    {
        let mut guard = engine();
        let e = &mut guard.0;
        let d = open(e, &raw, None).unwrap();
        let t = page_text(e, d, 1).0;
        let _ = ask(e, RequestBody::Close { doc: d });
        eprintln!("PROBE quality-form-no-res: before = {t:?}");
    }
    if let Some(t) = kept_text_after(&raw) {
        eprintln!("PROBE quality-form-no-res: after = {t:?}");
        assert!(
            t.contains("Kept form text"),
            "the page that stays lost the text of its form: {t:?}"
        );
    }
}

/// A name written with a `#xx` escape in the content of the page that stays (`/F#31` is `/F1`).
#[test]
fn quality_escaped_name_in_kept_content_keeps_its_font() {
    let raw = doc(
        "",
        "",
        "/Parent 2 0 R",
        "",
        "",
        "30 0 R",
        b"BT /F#31 12 Tf 72 300 Td (Kept page) Tj ET",
        &[],
    );
    if let Some(t) = kept_text_after(&raw) {
        eprintln!("PROBE quality-escaped-name: after = {t:?}");
        assert!(t.contains("Kept page"), "{t:?}");
    }
}

// ---------------------------------------------------------------------------------------------
// Robustness of the resource-use reader (security focus 4): hostile content on the page that
// stays must give a clean result or a refusal, never a panic and never a written file whose page
// lost what it uses.

#[test]
fn probe_hostile_kept_content_is_refused_or_handled() {
    hostile(vec![
        (
            "inline image without EI",
            b"BI /W 1 /H 1 /CS /G /BPC 8 ID \x00\x00\x00".to_vec(),
        ),
        (
            "operand refused (1+2)",
            b"BT /F1 1+2 Tf (Kept page) Tj ET".to_vec(),
        ),
        (
            "unterminated string",
            b"BT /F1 12 Tf (Kept page Tj ET".to_vec(),
        ),
        (
            "unterminated dict in BDC",
            b"/P << /MCID 0 BDC EMC".to_vec(),
        ),
        (
            "huge number",
            b"BT /F1 99999999999999999999999999 Tf (Kept page) Tj ET".to_vec(),
        ),
        ("name of 70000 bytes", {
            let mut c = b"/".to_vec();
            c.extend(std::iter::repeat_n(b'A', 70_000));
            c.extend_from_slice(b" Do");
            c
        }),
        (
            "NUL and high bytes",
            b"\x00\xff\xfe /F1 12 Tf \x80\x81 Do".to_vec(),
        ),
        ("Do without operand", b"Do Tf gs sh scn".to_vec()),
        (
            "comment hides a name",
            b"% /FmS Do\nBT /F1 12 Tf 72 300 Td (Kept page) Tj ET".to_vec(),
        ),
        (
            "compat section",
            b"BX /FmS Do EX BT /F1 12 Tf 72 300 Td (Kept page) Tj ET".to_vec(),
        ),
    ]);
}

/// Run on its own: a stack overflow aborts the test binary.
#[test]
fn probe_hostile_deeply_nested_kept_content() {
    let deep = format!("{}{}", "[".repeat(5000), "]".repeat(5000));
    let deeper = format!("{}{}", "<<".repeat(5000), ">>".repeat(5000));
    hostile(vec![
        ("deeply nested arrays", deep.into_bytes()),
        ("deeply nested dicts", deeper.into_bytes()),
    ]);
}

fn hostile(cases: Vec<(&str, Vec<u8>)>) {
    for (name, content) in cases {
        let raw = doc("", "", "/Parent 2 0 R", "", "", "30 0 R", &content, &[]);
        let r = std::panic::catch_unwind(|| flatten_and_save(&raw));
        match r {
            Err(_) => panic!("{name}: the flatten panicked"),
            Ok(Outcome::Refused(code)) => eprintln!("PROBE hostile {name}: refused {code:?}"),
            Ok(Outcome::Flat(_, out)) => {
                let (bytes, verdict) = where_is(&out, FORM_SECRET);
                eprintln!("PROBE hostile {name}: flattened; secret bytes={bytes} scan={verdict:?}");
                // A page that names `/FmS` itself keeps it legitimately (it draws it).
                let names_it = String::from_utf8_lossy(&content).contains("/FmS Do")
                    && !name.starts_with("comment");
                if !names_it {
                    assert!(!bytes, "{name}: the form only the flat page drew stayed");
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Diagnostics: why the scrub alone refuses a probe file (the canonical profile's words).

fn why_refused(name: &str, raw: &[u8]) {
    match partridge_engine::scrub::apply(raw, &partridge_protocol::ScrubSet::REQUIRED) {
        Ok(_) => eprintln!("DIAG {name}: the scrub alone accepts it"),
        Err(e) => eprintln!("DIAG {name}: {e:?}"),
    }
}

#[test]
fn diag_why_the_structure_probes_are_refused() {
    let objr = doc(
        " /StructTreeRoot 50 0 R /MarkInfo << /Marked true >>",
        "",
        "/Parent 2 0 R",
        "",
        "",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT,
        &[
            (50, v("<< /Type /StructTreeRoot /K [51 0 R] >>")),
            (
                51,
                v(&format!("<< /Type /StructElem /S /Figure /P 50 0 R /Alt ({ALT_SECRET}) /K [<< /Type /OBJR /Obj 31 0 R >>] >>")),
            ),
        ],
    );
    why_refused("struct-objr", &objr);
    let plain = doc(
        " /StructTreeRoot 50 0 R /MarkInfo << /Marked true >>",
        "",
        "/Parent 2 0 R",
        "",
        "",
        "<< /Font << /F1 3 0 R >> >>",
        KEPT,
        &[
            (50, v("<< /Type /StructTreeRoot /K [51 0 R] >>")),
            (
                51,
                v(&format!(
                    "<< /Type /StructElem /S /Figure /P 50 0 R /Alt ({ALT_SECRET}) >>"
                )),
            ),
        ],
    );
    why_refused("struct-alt-only", &plain);
}

fn why_flat_refused(name: &str, raw: &[u8]) {
    let page = partridge_engine::scrub::FlatPage::new(
        0,
        2,
        1,
        false,
        &[255, 0, 0, 0, 0, 255],
        [400.0, 0.0, 0.0, 400.0, 0.0, 0.0],
    );
    match partridge_engine::scrub::apply_flat(
        raw,
        partridge_protocol::ScrubSet::REQUIRED,
        &[page],
        None,
        &mut |_| {},
    ) {
        Ok((out, _, drops)) => eprintln!(
            "DIAG-FLAT {name}: accepted (structure={}), secret alt={} form={}",
            drops.structure,
            kit::text_in_file(&out, ALT_SECRET),
            kit::text_in_file(&out, FORM_SECRET)
        ),
        Err(e) => eprintln!("DIAG-FLAT {name}: {e:?}"),
    }
}

#[test]
fn diag_why_the_structure_probes_are_refused_when_flat() {
    for (name, k) in [
        ("objr", "/K [<< /Type /OBJR /Obj 31 0 R >>]"),
        ("alt-only", ""),
        ("mcid-int", "/K 0"),
    ] {
        let raw = doc(
            " /StructTreeRoot 50 0 R /MarkInfo << /Marked true >>",
            "",
            "/Parent 2 0 R",
            "",
            "",
            "<< /Font << /F1 3 0 R >> >>",
            KEPT,
            &[
                (50, v("<< /Type /StructTreeRoot /K [51 0 R] >>")),
                (
                    51,
                    v(&format!(
                        "<< /Type /StructElem /S /Figure /P 50 0 R /Alt ({ALT_SECRET}) {k} >>"
                    )),
                ),
            ],
        );
        why_flat_refused(name, &raw);
    }
}
