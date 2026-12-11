//! The messages of redaction for the fuzz targets: valid messages built from fuzzer bytes, the caps
//! as assertions, and the input of the `selfcheck` target.

use arbitrary::{Result, Unstructured};
use partridge_protocol::{
    Applied, CheckRegion, CheckSpec, Finding, FlattenReport, FlattenShared, FlattenSpec, ItemKind,
    Mark, MarkKind, Needle, NeedleKind, PageRefusal, Place, PlanItem, PlanSpec, RedactPlan,
    RedactRequest, RedactResponse, Refusal, ScrubReport, ScrubSet, Unchecked, Verdict,
    FLATTEN_DPIS, IMAGE_HASH_LEN, MAX_BURN, MAX_CHECK_REGIONS, MAX_FINDINGS, MAX_FLATTEN_PAGES,
    MAX_MARKS, MAX_NEEDLES, MAX_NEEDLE_LEN, MAX_PLAN_ITEMS, MAX_REPORT_PAGES,
};

use crate::chance;

fn arb_needle(u: &mut Unstructured) -> Result<Needle> {
    let kind = *u.choose(&NeedleKind::ALL)?;
    let bytes = if kind == NeedleKind::ImageSha256 {
        u.bytes(IMAGE_HASH_LEN)?.to_vec()
    } else {
        // Text of one to the longest number of bytes; never blank, so that it is a needle.
        let len = if chance(u, 10)? {
            MAX_NEEDLE_LEN
        } else {
            u.int_in_range(1..=40usize)?
        };
        let mut text = String::new();
        while text.len() < len {
            let c = match u.int_in_range(0..=3u8)? {
                0 => '\u{e6}',
                1 => ' ',
                _ => char::from(u.int_in_range(b'a'..=b'z')?),
            };
            if text.len() + c.len_utf8() > len {
                break;
            }
            text.push(c);
        }
        if text.trim().is_empty() {
            text = "x".into();
        }
        text.into_bytes()
    };
    Ok(Needle { kind, bytes })
}

fn coordinate(u: &mut Unstructured) -> Result<f32> {
    Ok(u.int_in_range(-20_000i32..=20_000)? as f32 / 4.0)
}

fn arb_region(u: &mut Unstructured) -> Result<CheckRegion> {
    let x0 = coordinate(u)?;
    let y0 = coordinate(u)?;
    let w = u.int_in_range(1..=4000u16)? as f32 / 4.0;
    let h = u.int_in_range(1..=4000u16)? as f32 / 4.0;
    Ok(CheckRegion {
        page: u.int_in_range(0..=10u32)?,
        rect: [x0, y0, x0 + w, y0 + h],
        fill: [u.arbitrary()?, u.arbitrary()?, u.arbitrary()?],
    })
}

/// A spec the protocol carries whole: at least one thing to look for, inside every cap, now and
/// then with the most needles or regions.
pub fn arb_check_spec(u: &mut Unstructured) -> Result<CheckSpec> {
    let scrub =
        ScrubSet::from_bits(u.arbitrary::<u32>()? & ScrubSet::ALL.bits()).unwrap_or(ScrubSet::NONE);
    let needles = if chance(u, 20)? {
        MAX_NEEDLES
    } else {
        u.int_in_range(0..=4usize)?
    };
    let regions = if chance(u, 20)? {
        MAX_CHECK_REGIONS
    } else {
        u.int_in_range(0..=3usize)?
    };
    let mut spec = CheckSpec {
        scrub,
        needles: (0..needles).map(|_| arb_needle(u)).collect::<Result<_>>()?,
        regions: (0..regions).map(|_| arb_region(u)).collect::<Result<_>>()?,
    };
    if spec.is_empty() {
        spec.needles.push(Needle::text(NeedleKind::Text, "x"));
    }
    Ok(spec)
}

pub fn arb_scrub_set(u: &mut Unstructured) -> Result<ScrubSet> {
    Ok(ScrubSet::from_bits(u.arbitrary::<u32>()? & ScrubSet::ALL.bits()).unwrap_or(ScrubSet::NONE))
}

/// A flatten the protocol carries: a resolution of the list, pages each once (none for a new
/// document), boxes on those pages, grey boxes in grey; now and then the most pages or boxes.
pub fn arb_flatten_spec(u: &mut Unstructured) -> Result<FlattenSpec> {
    let into_new = chance(u, 5)?;
    let gray = u.arbitrary()?;
    let pages: Vec<u32> = if into_new {
        Vec::new()
    } else if chance(u, 30)? {
        (0..MAX_FLATTEN_PAGES as u32).collect()
    } else {
        let n = u.int_in_range(1..=4u32)?;
        let start = u.int_in_range(0..=10u32)?;
        (start..start + n).collect()
    };
    let boxes = if chance(u, 30)? {
        MAX_BURN
    } else {
        u.int_in_range(0..=3usize)?
    };
    let mut burn = Vec::with_capacity(boxes);
    for _ in 0..boxes {
        let mut r = arb_region(u)?;
        if !into_new {
            r.page = *u.choose(&pages)?;
        }
        if gray {
            r.fill = [r.fill[0]; 3];
        }
        burn.push(r);
    }
    Ok(FlattenSpec {
        pages,
        dpi: *u.choose(&FLATTEN_DPIS)?,
        gray,
        burn,
        into_new,
        drop_shared: u.arbitrary()?,
    })
}

/// A plan in the shape the protocol carries: marks that are boxes, now and then the most.
pub fn arb_plan_spec(u: &mut Unstructured) -> Result<PlanSpec> {
    let n = if chance(u, 30)? {
        MAX_MARKS
    } else {
        u.int_in_range(1..=4usize)?
    };
    let mut marks = Vec::with_capacity(n);
    for _ in 0..n {
        let x: f32 = f32::from(u.int_in_range(-1000i16..=1000)?);
        let y: f32 = f32::from(u.int_in_range(-1000i16..=1000)?);
        let w: f32 = f32::from(u.int_in_range(1u16..=500)?);
        let h: f32 = f32::from(u.int_in_range(1u16..=500)?);
        marks.push(Mark {
            page: u.int_in_range(0..=3)?,
            rect: [x, y, x + w, y + h],
            kind: if u.arbitrary()? {
                MarkKind::Partial
            } else {
                MarkKind::Objects
            },
            drawn: u.arbitrary()?,
        });
    }
    Ok(PlanSpec {
        marks,
        fill: [u.arbitrary()?, u.arbitrary()?, u.arbitrary()?],
        flatten_refused: u.arbitrary()?,
        clear_shared_fields: u.arbitrary()?,
        foreign: match u.int_in_range(0..=2u8)? {
            1 => partridge_protocol::ForeignRedacts::Apply,
            2 => partridge_protocol::ForeignRedacts::Remove,
            _ => partridge_protocol::ForeignRedacts::Keep,
        },
    })
}

pub fn arb_redact_request(u: &mut Unstructured) -> Result<RedactRequest> {
    Ok(match u.int_in_range(0..=5u8)? {
        4 => RedactRequest::Plan {
            doc: u.arbitrary()?,
            spec: arb_plan_spec(u)?,
        },
        5 => RedactRequest::Apply {
            doc: u.arbitrary()?,
            plan: u.arbitrary()?,
        },
        0 => RedactRequest::Check {
            doc: u.arbitrary()?,
            spec: arb_check_spec(u)?,
        },
        1 => RedactRequest::Survey {
            doc: u.arbitrary()?,
        },
        2 => RedactRequest::Scrub {
            doc: u.arbitrary()?,
            set: arb_scrub_set(u)?,
        },
        _ => RedactRequest::Flatten {
            doc: u.arbitrary()?,
            spec: arb_flatten_spec(u)?,
        },
    })
}

/// A report in the shape the protocol carries: places in order, each once, each with something;
/// now and then the most pages.
pub fn arb_scrub_report(u: &mut Unstructured) -> Result<ScrubReport> {
    let mut report = ScrubReport::default();
    for place in ScrubSet::PLACES {
        if u.arbitrary()? {
            report.add(place, u.int_in_range(1..=u32::MAX)?);
        }
    }
    report.hidden_layers = u.arbitrary()?;
    let pages = if chance(u, 20)? {
        MAX_REPORT_PAGES
    } else {
        u.int_in_range(0..=4usize)?
    };
    report.hidden_pages = (0..pages).map(|_| u.arbitrary()).collect::<Result<_>>()?;
    report.hidden_pages_total = u.int_in_range(pages as u32..=u32::MAX)?;
    Ok(report)
}

pub fn arb_verdict(u: &mut Unstructured) -> Result<Verdict> {
    Ok(match u.int_in_range(0..=2u8)? {
        0 => Verdict::Clean,
        1 => {
            let n = if chance(u, 20)? {
                MAX_FINDINGS
            } else {
                u.int_in_range(1..=5usize)?
            };
            let mut findings = Vec::with_capacity(n);
            for _ in 0..n {
                findings.push(Finding {
                    place: *u.choose(&Place::ALL)?,
                    needle: if u.arbitrary()? {
                        Some(*u.choose(&NeedleKind::ALL)?)
                    } else {
                        None
                    },
                    count: u.int_in_range(1..=u32::MAX)?,
                });
            }
            Verdict::Found(findings)
        }
        _ => Verdict::CouldNotCheck(*u.choose(&Unchecked::ALL)?),
    })
}

pub fn arb_redact_response(u: &mut Unstructured) -> Result<RedactResponse> {
    Ok(match u.int_in_range(0..=6u8)? {
        0 => RedactResponse::Checked(arb_verdict(u)?),
        5 => {
            let list = |u: &mut Unstructured| -> Result<Vec<u32>> {
                let n = u.int_in_range(0..=4usize)?;
                (0..n).map(|_| u.arbitrary()).collect()
            };
            let n = u.int_in_range(0..=6usize)?;
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                items.push(PlanItem {
                    page: u.arbitrary()?,
                    kind: *u.choose(&ItemKind::ALL)?,
                    rect: [0.0, 0.0, f32::from(u.arbitrary::<u8>()?), 10.0],
                });
            }
            let also_marks: Vec<PlanItem> = items.iter().rev().copied().collect();
            let refusals = (0..u.int_in_range(0..=3usize)?)
                .map(|_| {
                    Ok(PageRefusal {
                        page: u.arbitrary()?,
                        why: *u.choose(&Refusal::ALL)?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let mut spec = arb_check_spec(u)?;
            if spec.is_empty() {
                spec.scrub = ScrubSet::REQUIRED;
            }
            RedactResponse::Planned(Box::new(RedactPlan {
                id: u.arbitrary()?,
                items,
                flattened: list(u)?,
                refusals,
                also_on: list(u)?,
                also_marks,
                structure: u.arbitrary()?,
                verdict: arb_verdict(u)?,
                spec,
            }))
        }
        6 => RedactResponse::Applied(Applied {
            objects: u.arbitrary()?,
            annotations: u.arbitrary()?,
            flattened: u.arbitrary()?,
            structure: u.arbitrary()?,
        }),
        4 => {
            let list = |u: &mut Unstructured| -> Result<Vec<u32>> {
                let n = u.int_in_range(0..=8usize)?;
                (0..n).map(|_| u.arbitrary()).collect()
            };
            RedactResponse::FlattenShared(FlattenShared {
                pages: list(u)?,
                annotation_pages: list(u)?,
            })
        }
        1 => RedactResponse::Surveyed(arb_scrub_report(u)?),
        2 => RedactResponse::Scrubbed(arb_scrub_report(u)?),
        _ => {
            let pages = u.arbitrary()?;
            RedactResponse::Flattened(FlattenReport {
                pages,
                lowered: u.int_in_range(0..=pages)?,
                lowest_dpi: u.arbitrary()?,
                text_pages: u.int_in_range(0..=pages)?,
                links: u.arbitrary()?,
                annotations: u.arbitrary()?,
                fields: u.arbitrary()?,
                structure: u.arbitrary()?,
                scrub: arb_scrub_report(u)?,
            })
        }
    })
}

fn check_report_caps(report: &ScrubReport) {
    assert!(
        report.counts.len() <= ScrubSet::PLACES.len(),
        "{} places",
        report.counts.len()
    );
    assert!(
        report
            .counts
            .windows(2)
            .all(|w| w[0].0.bits() < w[1].0.bits()),
        "places out of order or twice"
    );
    assert!(
        report
            .counts
            .iter()
            .all(|(p, c)| p.name().is_some() && *c > 0),
        "a place that is none, or a count of nothing"
    );
    assert!(
        report.hidden_pages.len() <= MAX_REPORT_PAGES
            && report.hidden_pages.len() as u64 <= u64::from(report.hidden_pages_total),
        "{} pages of {}",
        report.hidden_pages.len(),
        report.hidden_pages_total
    );
}

/// Panics when a request is outside the caps.
pub fn check_redact_request_caps(request: &RedactRequest) {
    match request {
        RedactRequest::Check { spec, .. } => {
            assert!(!spec.is_empty(), "a check of nothing");
            assert!(
                spec.needles.len() <= MAX_NEEDLES,
                "{} needles",
                spec.needles.len()
            );
            assert!(
                spec.regions.len() <= MAX_CHECK_REGIONS,
                "{} regions",
                spec.regions.len()
            );
            for n in &spec.needles {
                assert!(n.is_valid(), "a needle that is not one: {n:?}");
            }
            for r in &spec.regions {
                assert!(
                    r.rect.iter().all(|v| v.is_finite())
                        && r.rect[0] < r.rect[2]
                        && r.rect[1] < r.rect[3],
                    "a region that is not a box"
                );
            }
            assert_eq!(
                ScrubSet::from_bits(spec.scrub.bits()),
                Some(spec.scrub),
                "an unknown part of the scrub"
            );
        }
        RedactRequest::Survey { .. } => {}
        RedactRequest::Scrub { set, .. } => assert_eq!(
            ScrubSet::from_bits(set.bits()),
            Some(*set),
            "an unknown part of the scrub"
        ),
        RedactRequest::Flatten { spec, .. } => {
            assert!(spec.is_valid(), "a flatten that cannot be used: {spec:?}");
            assert!(
                spec.pages.len() <= MAX_FLATTEN_PAGES,
                "{} pages",
                spec.pages.len()
            );
            assert!(spec.burn.len() <= MAX_BURN, "{} boxes", spec.burn.len());
        }
        RedactRequest::Plan { spec, .. } => {
            assert!(spec.is_valid(), "a plan that cannot be used: {spec:?}");
            assert!(spec.marks.len() <= MAX_MARKS, "{} marks", spec.marks.len());
        }
        RedactRequest::Apply { .. } => {}
    }
}

/// Panics when an answer is outside the caps.
pub fn check_redact_response_caps(response: &RedactResponse) {
    match response {
        RedactResponse::Checked(Verdict::Found(findings)) => {
            assert!(!findings.is_empty(), "found nothing");
            assert!(
                findings.len() <= MAX_FINDINGS,
                "{} findings",
                findings.len()
            );
            assert!(
                findings.iter().all(|f| f.count > 0),
                "a finding seen no times"
            );
        }
        RedactResponse::Checked(_) => {}
        RedactResponse::Surveyed(report) | RedactResponse::Scrubbed(report) => {
            check_report_caps(report)
        }
        RedactResponse::Flattened(report) => {
            assert!(
                report.lowered <= report.pages && report.text_pages <= report.pages,
                "more pages lowered or with text than pages"
            );
            check_report_caps(&report.scrub)
        }
        RedactResponse::FlattenShared(shared) => assert!(
            shared.pages.len() <= MAX_FLATTEN_PAGES
                && shared.annotation_pages.len() <= MAX_FLATTEN_PAGES,
            "too many pages"
        ),
        RedactResponse::Planned(plan) => {
            assert!(
                plan.items.len() <= MAX_PLAN_ITEMS,
                "{} items",
                plan.items.len()
            );
            assert!(
                plan.flattened.len() <= MAX_REPORT_PAGES
                    && plan.refusals.len() <= MAX_REPORT_PAGES
                    && plan.also_on.len() <= MAX_REPORT_PAGES,
                "too many pages"
            );
            assert!(plan.also_marks.len() <= MAX_PLAN_ITEMS, "too many places");
            assert!(!plan.spec.is_empty(), "a plan that checks nothing");
            assert!(
                plan.spec.needles.len() <= MAX_NEEDLES,
                "{} needles",
                plan.spec.needles.len()
            );
            if let Verdict::Found(findings) = &plan.verdict {
                assert!(!findings.is_empty() && findings.len() <= MAX_FINDINGS);
            }
        }
        RedactResponse::Applied(_) => {}
    }
}

/// The input of the `selfcheck` target, read from its bytes:
///
/// - byte 0: the number of needles (1 to 4);
/// - per needle a length byte (1 to 64) and that many bytes of text (not UTF-8 is read lossily; a
///   blank one becomes `x`);
/// - a byte that says whether the first needle is planted into the file, and two bytes for where;
/// - four bytes of the scrub (only the known bits count);
/// - the rest is the file.
pub struct SelfcheckInput {
    pub spec: CheckSpec,
    pub file: Vec<u8>,
    /// The bytes of each text needle in UTF-8.
    pub texts: Vec<Vec<u8>>,
}

pub fn selfcheck_input(data: &[u8]) -> Option<SelfcheckInput> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Option<&[u8]> {
        let s = data.get(at..at + n)?;
        at += n;
        Some(s)
    };
    let count = usize::from(*take(1)?.first()? % 4) + 1;
    let mut texts = Vec::with_capacity(count);
    for _ in 0..count {
        let len = usize::from(take(1)?[0] % 64) + 1;
        let raw = take(len)?;
        let mut text = String::from_utf8_lossy(raw).into_owned();
        if text.trim().is_empty() {
            text = "x".into();
        }
        texts.push(text);
    }
    let plant = take(1)?[0] & 1 == 1;
    let where_ = take(2)?;
    let place = usize::from(u16::from_le_bytes([where_[0], where_[1]]));
    let scrub_raw = take(4)?;
    let scrub = ScrubSet::from_bits(
        u32::from_le_bytes([scrub_raw[0], scrub_raw[1], scrub_raw[2], scrub_raw[3]])
            & ScrubSet::ALL.bits(),
    )
    .unwrap_or(ScrubSet::NONE);
    let mut file = data[at..].to_vec();
    if plant {
        let p = place.min(file.len());
        file.splice(p..p, texts[0].bytes());
    }
    Some(SelfcheckInput {
        spec: CheckSpec {
            scrub,
            needles: texts
                .iter()
                .map(|t| Needle::text(NeedleKind::Text, t))
                .collect(),
            regions: Vec::new(),
        },
        texts: texts.into_iter().map(String::into_bytes).collect(),
        file,
    })
}

/// The bytes of a `selfcheck` input with one needle, planted or not, and `file`.
pub fn selfcheck_seed(needle: &str, plant: bool, scrub: ScrubSet, file: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8, needle.len() as u8 - 1];
    out.extend_from_slice(needle.as_bytes());
    out.push(u8::from(plant));
    out.extend_from_slice(&((file.len().min(65_535) / 2) as u16).to_le_bytes());
    out.extend_from_slice(&scrub.bits().to_le_bytes());
    out.extend_from_slice(file);
    out
}
