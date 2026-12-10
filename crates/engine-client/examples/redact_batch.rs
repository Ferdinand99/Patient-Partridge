//! Runs the redaction corpus (`partridge_testkit::redact`) through the whole chain of the app: each
//! file is opened by the real engine in its sandbox, redacted, and saved with the save path of the
//! app (a new file, checked by a second sandboxed engine, put in place in one step). The saved file
//! and the spec of what must be gone from it are written for the redaction verifier, which judges
//! them on Linux (`scripts/redaction-corpus/check.py`).
//!
//! ```text
//! redact_batch --mode passthrough|scrub|flatten|redact [--kind partial|objects] --engine PATH --pdfium-dir DIR --out DIR [--only TEXT]
//! ```
//!
//! - `--mode`: what the chain does between opening and saving (below).
//! - `--kind`: in the mode `redact`, the kind of the marks: `partial` (the default) or `objects`
//!   (whole objects, as the window marks with "Only the marked letters" off). `run.txt` names it.
//! - `--engine`: the engine program (`target/debug/partridge-engine`, built first).
//! - `--pdfium-dir`: the folder with the PDFium library (`vendor/pdfium/<platform>`).
//! - `--out`: where the results go: `<name>.pdf` (the saved file), `<name>.json` (the spec),
//!   `<name>.keep.tsv` (texts that must stay, when the case has any), `inputs/<name>.pdf` (what
//!   went in), `results.tsv` (one line per case: name, class, mode,
//!   status, detail, self-check) and `run.txt` (the platform, the mode, the engine and its sandbox).
//!
//! Every saved file is then opened by a fresh sandboxed engine and given to the engine's own
//! self-check (`Redact(Check)`) with the marks of the case. Its verdict goes into the last column:
//! `clean`, `found` and the places, `unchecked` and the reason, or `failed` and the error. The
//! corpus check holds it against the verifier (the differential rule: the self-check never says
//! clean where the verifier finds a leak). In passthrough the file is saved as it is and checked
//! after, because the self-check of the save (`save_as_checked`) would rightly refuse to write it.
//! - `--only`: only the cases whose name contains the text.
//!
//! The status of a case is `saved`, `refused` (the chain declined the file; the detail says why)
//! or `failed` (an error on the way). The program fails when the engine has no sandbox or when no
//! case could be run; whether each result is right is for the check, not for this program.
//!
//! # Modes
//!
//! - `passthrough`: the file is opened and saved as it is, with nothing taken out. Every hiding
//!   place of the corpus therefore still holds its secret in the saved file, and the verifier must
//!   find it where it is (the column `finding` of `scripts/redaction-corpus/manifest.tsv`). This
//!   is the one run that shows that the verifier sees each hiding place, so CI keeps it after the
//!   redaction engine exists.
//! - `scrub`: the hidden data of the document is removed before the save (`Redact(Scrub)` with the
//!   places of the verifier's `scrubbed` and the defaults of the dialog), and the file is saved the
//!   way the app saves it then: with its self-check against the scrub (`save_as_checked`). The spec
//!   is the scrub and the needles of the document data (`Marks::scrub_marks`); the outputs are
//!   held to the column `scrub` of the manifest. A file the engine refuses to scrub (encrypted, or
//!   holding what the check cannot read) is `refused`. CI runs this mode next to passthrough.
//! - `flatten`: every page is made flat (`Redact(Flatten)` at 150 dpi in colour, with the regions of
//!   the case burned into the images; only the pages a case names in `Marks::flatten_pages`), then the hidden data is removed as in `scrub`, and the file
//!   is saved with its self-check against every mark of the case and the scrub
//!   (`Marks::flatten_marks`). The outputs are held to the column `flatten` of the manifest: the
//!   verifier must give exit 0 with the needles and the regions. A file the engine refuses to
//!   scrub or to make flat is `refused`.
//! - `redact`: the regions of the case are redacted with marks of kind `Partial` (of a run of text
//!   the engine can split, only the glyphs a region meets; of an image, only its samples under the
//!   region; everything else it meets goes whole),
//!   or with `--kind objects` of kind `Objects` (whatever a region meets goes whole):
//!   `Redact(Plan)` with every region of the case in user space (and its `redact_regions`), the
//!   pages it refuses made flat, shared fields emptied and redaction marks of other programs
//!   applied, then `Redact(Apply)`. The hidden data is removed as in `scrub` when the case marks
//!   document data, and the file is saved with its self-check against every mark of the case
//!   (`save_as_checked`). A plan that does not apply is `refused` with its refusals and its
//!   verdict. The outputs are held to the column `redact` of the manifest. CI runs this mode with
//!   each kind of mark next to the passthrough run.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use partridge_engine_client::{
    describe_findings, describe_unchecked, sandbox_in_force, ClientError, EngineConfig, EnginePool,
    FlattenSpec, Mark, MarkKind, PlanSpec, SandboxPolicy, SaveOptions, ScrubSet, Verdict,
    FLATTEN_DEFAULT_DPI,
};
use partridge_testkit::redact::{redaction_cases, Case, Marks};

/// The engine's self-check of the saved file `output` against the marks of the case, in a fresh
/// engine, as one word and its details for the last column of `results.tsv`.
fn self_check(pool: &EnginePool, marks: &Marks, output: &Path) -> String {
    let (handle, _) = match pool.open(&output.to_string_lossy(), None) {
        Ok(opened) => opened,
        Err(e) => return format!("failed open: {}", error_text(&e)),
    };
    let verdict = pool.self_check(handle, marks.check_spec());
    pool.close(handle);
    match verdict {
        Ok(Verdict::Clean) => "clean".into(),
        Ok(Verdict::Found(findings)) => format!("found {}", describe_findings(&findings)),
        Ok(Verdict::CouldNotCheck(why)) => format!("unchecked {}", describe_unchecked(why)),
        Err(e) => format!("failed {}", error_text(&e)),
    }
    .replace(['\t', '\n', '\r'], " ")
}

/// What the chain does between opening the file and saving it. See the module documentation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Passthrough,
    Scrub,
    Flatten,
    /// With the kind of the marks.
    Redact(MarkKind),
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Passthrough => "passthrough",
            Mode::Scrub => "scrub",
            Mode::Flatten => "flatten",
            Mode::Redact(_) => "redact",
        }
    }

    /// What must be gone from the saved file in this mode.
    fn marks(self, case: &Case) -> Marks {
        match self {
            Mode::Scrub => case.marks.scrub_marks(),
            Mode::Flatten => case.marks.flatten_marks(),
            Mode::Passthrough => case.marks.clone(),
            Mode::Redact(_) => case.marks.redact_marks(),
        }
    }
}

/// What the scrub mode takes out: the places of the verifier's `scrubbed` and the defaults of the
/// dialog.
fn scrub_set() -> ScrubSet {
    ScrubSet::SCRUBBED.union(ScrubSet::DEFAULT)
}

/// Why the chain did not save a case.
enum Outcome {
    /// The engine declined the file (the scrub, and later the redaction request).
    Refused(String),
    Failed(String),
}

/// Redacts the open document `handle` by `marks` in `mode`. In passthrough the document is left as
/// it is, so the save that follows writes the file as PDFium reads it (a full rewrite with nothing
/// taken out). The later steps put the request to the engine here for `Mode::Redact`, and return
/// `Outcome::Refused` for a file the engine declines (an encrypted one, say).
fn redact(
    pool: &EnginePool,
    handle: u64,
    pages: usize,
    marks: &Marks,
    mode: Mode,
) -> Result<(), Outcome> {
    let refused = |what: &str, e: ClientError| match e {
        ClientError::Engine { code, message } => {
            Outcome::Refused(format!("{}: {message}", code.name()))
        }
        e => Outcome::Failed(format!("{what}: {}", error_text(&e))),
    };
    match mode {
        Mode::Passthrough => Ok(()),
        Mode::Scrub => pool
            .scrub(handle, scrub_set())
            .map(|_| ())
            .map_err(|e| refused("scrub", e)),
        Mode::Flatten => {
            // Made flat first: the pages' own images and annotations go with them, so a file whose
            // pages hold what the scrub alone refuses (an image in JPEG 2000, an unapplied
            // redaction annotation) can be scrubbed after.
            // Every page, or those the case names (a case about what a page that stays keeps).
            let only = &marks.flatten_pages;
            let spec = FlattenSpec {
                pages: if only.is_empty() {
                    (0..pages as u32).collect()
                } else {
                    only.clone()
                },
                dpi: FLATTEN_DEFAULT_DPI,
                gray: false,
                burn: marks.check_spec().regions,
                into_new: false,
                drop_shared: false,
            };
            if let partridge_engine_client::Flattened::Shared(shared) =
                pool.flatten(handle, spec)
                    .map_err(|e| refused("flatten", e))?
            {
                return Err(Outcome::Refused(format!(
                    "flatten_shared: pages {:?} and annotations on pages {:?} draw what the flat pages drew",
                    shared.pages, shared.annotation_pages
                )));
            }
            pool.scrub(handle, scrub_set())
                .map(|_| ())
                .map_err(|e| refused("scrub", e))
        }
        Mode::Redact(kind) => {
            let spec = marks.check_spec();
            // The regions of the case, and every hit of a search for its texts on every page (as
            // "Redact all hits" marks them in the window).
            let mut all: Vec<Mark> = spec
                .regions
                .iter()
                .map(|r| Mark {
                    page: r.page,
                    rect: r.rect,
                    kind,
                    drawn: false,
                })
                .collect();
            for page in 0..pages as u32 {
                all.extend(hits(pool, handle, page, &marks.text, kind));
            }
            if !all.is_empty() {
                let plan = PlanSpec {
                    marks: all,
                    fill: spec.regions.first().map_or([0, 0, 0], |r| r.fill),
                    flatten_refused: true,
                    clear_shared_fields: true,
                    // Redaction marks another program left are applied, as the window offers.
                    foreign: partridge_protocol::ForeignRedacts::Apply,
                };
                let plan = pool
                    .redact_plan(handle, plan)
                    .map_err(|e| refused("plan", e))?;
                if !plan.applies() {
                    let refusals: Vec<String> = plan
                        .refusals
                        .iter()
                        .map(|r| format!("page {} {}", r.page + 1, r.why.name()))
                        .collect();
                    let verdict = match &plan.verdict {
                        Verdict::Clean => "clean".to_string(),
                        Verdict::Found(f) => format!("found {}", describe_findings(f)),
                        Verdict::CouldNotCheck(why) => {
                            format!("unchecked {}", describe_unchecked(*why))
                        }
                    };
                    return Err(Outcome::Refused(format!(
                        "redact_refused: {} ({verdict})",
                        refusals.join(", ")
                    )));
                }
                pool.redact_apply(handle, plan.id)
                    .map_err(|e| refused("apply", e))?;
            }
            // The hidden data goes too, as in the modes scrub and flatten.
            pool.scrub(handle, scrub_set())
                .map(|_| ())
                .map_err(|e| refused("scrub", e))
        }
    }
}

/// The boxes (on the page as it is drawn) of every hit of a search for `texts` on `page`: one box
/// a line of each hit.
fn hits(pool: &EnginePool, handle: u64, page: u32, texts: &[String], kind: MarkKind) -> Vec<Mark> {
    let mut out = Vec::new();
    let Ok(text) = pool.page_text(handle, page) else {
        return out;
    };
    for t in texts {
        let Ok(found) = pool.search_page(handle, page, t) else {
            continue;
        };
        for m in found {
            let mut line: Option<[f32; 4]> = None;
            for i in m.start..m.start + m.len {
                let Some(r) = text.rects.get(i as usize).copied() else {
                    continue;
                };
                if r == [0.0; 4] {
                    continue;
                }
                line = match line {
                    Some(l) if r[1] < l[3] && l[1] < r[3] => Some([
                        l[0].min(r[0]),
                        l[1].min(r[1]),
                        l[2].max(r[2]),
                        l[3].max(r[3]),
                    ]),
                    Some(l) => {
                        out.push(drawn_mark(page, l, kind));
                        Some(r)
                    }
                    None => Some(r),
                };
            }
            if let Some(l) = line {
                out.push(drawn_mark(page, l, kind));
            }
        }
    }
    out.retain(|m| m.is_valid());
    out
}

fn drawn_mark(page: u32, rect: [f32; 4], kind: MarkKind) -> Mark {
    Mark {
        page,
        rect,
        kind,
        drawn: true,
    }
}

struct Args {
    mode: Mode,
    engine: PathBuf,
    pdfium: PathBuf,
    out: PathBuf,
    only: Option<String>,
}

fn args() -> Result<Args, String> {
    let mut mode = None;
    let mut engine = None;
    let mut pdfium = None;
    let mut out = None;
    let mut only = None;
    let mut kind = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--engine" => engine = Some(PathBuf::from(value()?)),
            "--pdfium-dir" => pdfium = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--only" => only = Some(value()?),
            "--kind" => {
                kind = Some(match value()?.as_str() {
                    "partial" => MarkKind::Partial,
                    "objects" => MarkKind::Objects,
                    other => return Err(format!("unknown kind {other}")),
                })
            }
            "--mode" => {
                mode = Some(match value()?.as_str() {
                    "passthrough" => Mode::Passthrough,
                    "scrub" => Mode::Scrub,
                    "flatten" => Mode::Flatten,
                    "redact" => Mode::Redact(MarkKind::Partial),
                    other => return Err(format!("unknown mode {other}")),
                })
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let mode = match (mode, kind) {
        (None, _) => return Err("--mode is needed (passthrough, scrub, flatten or redact)".into()),
        (Some(Mode::Redact(_)), Some(k)) => Mode::Redact(k),
        (Some(_), Some(_)) => return Err("--kind is for the mode redact only".into()),
        (Some(m), None) => m,
    };
    Ok(Args {
        mode,
        engine: engine.ok_or("--engine is needed")?,
        pdfium: pdfium.ok_or("--pdfium-dir is needed")?,
        out: out.ok_or("--out is needed")?,
        only,
    })
}

fn error_text(e: &ClientError) -> String {
    // One line, no tabs: it goes into a column of results.tsv.
    format!("{e:?}").replace(['\t', '\n', '\r'], " ")
}

/// Opens, redacts and saves one case. Returns the engine's sandbox when the file was opened.
fn run_case(
    mode: Mode,
    pool: &EnginePool,
    case: &Case,
    input: &Path,
    output: &Path,
) -> (Result<(), Outcome>, Option<String>) {
    let (handle, pages) = match pool.open(&input.to_string_lossy(), None) {
        Ok(opened) => opened,
        Err(e) => {
            return (
                Err(Outcome::Failed(format!("open: {}", error_text(&e)))),
                None,
            )
        }
    };
    let sandbox = pool.info(handle).ok().map(|i| i.sandbox);
    let marks = mode.marks(case);
    let result = redact(pool, handle, pages.len(), &marks, mode).and_then(|()| {
        // A redaction writes the file again, which breaks any signature it has: the app asks the
        // person first, and the corpus has said yes (a signed file of the kit, a signature field).
        let options = SaveOptions {
            allow_signed: true,
            ..SaveOptions::default()
        };
        // After a scrub the app saves with the self-check of the scrub; passthrough saves as it
        // is (the self-check would rightly refuse what the hiding places still hold).
        let saved = match mode {
            Mode::Scrub | Mode::Flatten | Mode::Redact(_) => {
                pool.save_as_checked(handle, output, options, &marks.check_spec())
            }
            Mode::Passthrough => pool.save_as(handle, output, options),
        };
        saved.map(|_| ()).map_err(|e| match e {
            // The self-check of the save found what must be gone: the chain declines the file
            // (nothing is written), which is what it must do for a hiding place no mark reaches.
            partridge_engine_client::ClientError::Save(
                partridge_engine_client::SaveError::RedactionLeft(found),
            ) if matches!(mode, Mode::Redact(_)) => Outcome::Refused(format!(
                "redaction_left: the self-check of the save found {}",
                describe_findings(&found)
            )),
            e => Outcome::Failed(format!("save: {}", error_text(&e))),
        })
    });
    pool.close(handle);
    (result, sandbox)
}

fn main() -> ExitCode {
    let args = match args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("redact_batch: {e}");
            eprintln!(
                "usage: redact_batch --mode passthrough|scrub|flatten|redact [--kind partial|objects] --engine PATH --pdfium-dir DIR --out DIR [--only TEXT]"
            );
            return ExitCode::from(2);
        }
    };
    let inputs = args.out.join("inputs");
    if let Err(e) = fs::create_dir_all(&inputs) {
        eprintln!("redact_batch: {}: {e}", inputs.display());
        return ExitCode::FAILURE;
    }
    let mut config = EngineConfig::new(&args.engine);
    config.args = vec!["--pdfium-dir".into(), args.pdfium.clone().into_os_string()];
    config.sandbox = SandboxPolicy::Required;
    let pool = EnginePool::new(config, 2);

    let mut results = String::new();
    let mut sandboxes: Vec<String> = Vec::new();
    let mut ran = 0usize;
    for case in redaction_cases() {
        if args
            .only
            .as_ref()
            .is_some_and(|o| !case.name.contains(o.as_str()))
        {
            continue;
        }
        let input = inputs.join(format!("{}.pdf", case.name));
        let output = args.out.join(format!("{}.pdf", case.name));
        let spec = args.out.join(format!("{}.json", case.name));
        let keep = args.out.join(format!("{}.keep.tsv", case.name));
        let marks = args.mode.marks(&case);
        let written = fs::write(&input, &case.pdf)
            .and_then(|()| fs::write(&spec, marks.spec_json()))
            .and_then(|()| match marks.keep_tsv() {
                k if k.is_empty() => Ok(()),
                k => fs::write(&keep, k),
            });
        if let Err(e) = written {
            eprintln!("redact_batch: {}: {e}", case.name);
            return ExitCode::FAILURE;
        }
        let (result, sandbox) = run_case(args.mode, &pool, &case, &input, &output);
        if let Some(s) = sandbox {
            if !sandbox_in_force(&s) {
                eprintln!("redact_batch: the engine runs without a sandbox ({s})");
                return ExitCode::FAILURE;
            }
            if !sandboxes.contains(&s) {
                sandboxes.push(s);
            }
        }
        let (status, detail) = match result {
            Ok(()) => ("saved", String::new()),
            Err(Outcome::Refused(why)) => ("refused", why),
            Err(Outcome::Failed(why)) => ("failed", why),
        };
        let checked = if status == "saved" {
            self_check(&pool, &marks, &output)
        } else {
            // No stale output of an earlier run may pass for this one.
            let _ = fs::remove_file(&output);
            String::new()
        };
        println!(
            "{:<44} {status} {detail} {}",
            case.name,
            checked.split(' ').next().unwrap_or("")
        );
        let _ = writeln!(
            results,
            "{}\t{}\t{}\t{status}\t{detail}\t{checked}",
            case.name,
            case.class.name(),
            args.mode.name()
        );
        ran += 1;
    }
    let kind = match args.mode {
        Mode::Redact(MarkKind::Objects) => "kind\tobjects\n",
        Mode::Redact(_) => "kind\tpartial\n",
        _ => "",
    };
    let run = format!(
        "platform\t{}-{}\nmode\t{}\n{kind}sandbox\t{}\ncases\t{ran}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        args.mode.name(),
        sandboxes.join("; ")
    );
    if let Err(e) = fs::write(args.out.join("results.tsv"), results)
        .and_then(|()| fs::write(args.out.join("run.txt"), run))
    {
        eprintln!("redact_batch: {e}");
        return ExitCode::FAILURE;
    }
    if ran == 0 {
        eprintln!("redact_batch: no case was run");
        return ExitCode::FAILURE;
    }
    if sandboxes.is_empty() {
        eprintln!("redact_batch: no file could be opened, so the sandbox was never seen");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
