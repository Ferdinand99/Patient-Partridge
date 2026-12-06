//! Runs the redaction corpus (`partridge_testkit::redact`) through the whole chain of the app: each
//! file is opened by the real engine in its sandbox, redacted, and saved with the save path of the
//! app (a new file, checked by a second sandboxed engine, put in place in one step). The saved file
//! and the spec of what must be gone from it are written for the redaction verifier, which judges
//! them on Linux (`scripts/redaction-corpus/check.py`).
//!
//! ```text
//! redact_batch --engine PATH --pdfium-dir DIR --out DIR [--only TEXT]
//! ```
//!
//! - `--engine`: the engine program (`target/debug/partridge-engine`, built first).
//! - `--pdfium-dir`: the folder with the PDFium library (`vendor/pdfium/<platform>`).
//! - `--out`: where the results go: `<name>.pdf` (the saved file), `<name>.json` (the spec),
//!   `<name>.keep.tsv` (texts that must stay, when the case has any), `inputs/<name>.pdf` (what
//!   went in), `results.tsv` (one line per case: name, class, mode,
//!   status, detail) and `run.txt` (the platform, the mode, the engine and its sandbox).
//! - `--only`: only the cases whose name contains the text.
//!
//! The status of a case is `saved`, `refused` (the chain declined the file; the detail says why)
//! or `failed` (an error on the way). The program fails when the engine has no sandbox or when no
//! case could be run; whether each result is right is for the check, not for this program.
//!
//! # No redaction engine yet
//!
//! The redaction itself is built by later steps. Until then the chain runs in the mode
//! `passthrough`: the file is opened and saved as it is, with nothing taken out. Every hiding place
//! of the corpus therefore still holds its secret in the saved file, and the verifier must say so
//! (exit 1, or 2 with a reason); a clean verdict on one of them would be a hole in the chain of
//! checks. When the engine can redact, [`redact`] sends the marks to it, the mode becomes `redact`,
//! and the expectations of `scripts/redaction-corpus/manifest.tsv` move to that mode. Nothing else
//! here changes.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use partridge_engine_client::{
    sandbox_in_force, ClientError, EngineConfig, EnginePool, SandboxPolicy, SaveOptions,
};
use partridge_testkit::redact::{redaction_cases, Case, Marks};

/// What the chain does between opening the file and saving it. See the module documentation.
const MODE: &str = "passthrough";

/// Why the chain did not save a case.
enum Outcome {
    /// The engine declined the file. Only the redaction request can say so, and there is none yet.
    #[allow(dead_code)]
    Refused(String),
    Failed(String),
}

/// Redacts the open document `handle` by `marks`. There is no redaction engine yet: the document is
/// left as it is, so the save that follows writes the file as PDFium reads it (a full rewrite with
/// nothing taken out). The later steps put the request to the engine here, and return
/// `Outcome::Refused` for a file the engine declines (an encrypted one, say).
fn redact(_pool: &EnginePool, _handle: u64, _marks: &Marks) -> Result<(), Outcome> {
    Ok(())
}

struct Args {
    engine: PathBuf,
    pdfium: PathBuf,
    out: PathBuf,
    only: Option<String>,
}

fn args() -> Result<Args, String> {
    let mut engine = None;
    let mut pdfium = None;
    let mut out = None;
    let mut only = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--engine" => engine = Some(PathBuf::from(value()?)),
            "--pdfium-dir" => pdfium = Some(PathBuf::from(value()?)),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--only" => only = Some(value()?),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Args {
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
    pool: &EnginePool,
    case: &Case,
    input: &Path,
    output: &Path,
) -> (Result<(), Outcome>, Option<String>) {
    let (handle, _pages) = match pool.open(&input.to_string_lossy(), None) {
        Ok(opened) => opened,
        Err(e) => {
            return (
                Err(Outcome::Failed(format!("open: {}", error_text(&e)))),
                None,
            )
        }
    };
    let sandbox = pool.info(handle).ok().map(|i| i.sandbox);
    let result = redact(pool, handle, &case.marks).and_then(|()| {
        // A redaction writes the file again, which breaks any signature it has: the app asks the
        // person first, and the corpus has said yes (a signed file of the kit, a signature field).
        let options = SaveOptions {
            allow_signed: true,
            ..SaveOptions::default()
        };
        pool.save_as(handle, output, options)
            .map(|_| ())
            .map_err(|e| Outcome::Failed(format!("save: {}", error_text(&e))))
    });
    pool.close(handle);
    (result, sandbox)
}

fn main() -> ExitCode {
    let args = match args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("redact_batch: {e}");
            eprintln!("usage: redact_batch --engine PATH --pdfium-dir DIR --out DIR [--only TEXT]");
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
        let written = fs::write(&input, &case.pdf)
            .and_then(|()| fs::write(&spec, case.marks.spec_json()))
            .and_then(|()| match case.marks.keep_tsv() {
                k if k.is_empty() => Ok(()),
                k => fs::write(&keep, k),
            });
        if let Err(e) = written {
            eprintln!("redact_batch: {}: {e}", case.name);
            return ExitCode::FAILURE;
        }
        let (result, sandbox) = run_case(&pool, &case, &input, &output);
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
        if status != "saved" {
            // No stale output of an earlier run may pass for this one.
            let _ = fs::remove_file(&output);
        }
        println!("{:<44} {status} {detail}", case.name);
        let _ = writeln!(
            results,
            "{}\t{}\t{MODE}\t{status}\t{detail}",
            case.name,
            case.class.name()
        );
        ran += 1;
    }
    let run = format!(
        "platform\t{}-{}\nmode\t{MODE}\nsandbox\t{}\ncases\t{ran}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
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
