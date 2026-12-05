//! Writes a generated PDF with the given number of pages: `make-pdf <pages> <output.pdf>`.
//! Used by the measurement script to get a large test document without storing one in the repo.
//! `make-pdf features <output.pdf>` writes the small document with an outline, links and text to
//! search (see `features_pdf`).
//! `make-pdf redaction-corpus <folder>` writes the inputs of the redaction corpus (see
//! `partridge_testkit::redact`) into the folder: `<name>.pdf`, the verifier spec of its marks
//! `<name>.json`, and `cases.tsv` (name, class, what it hides).

use std::path::Path;

fn write(path: &Path, bytes: &[u8]) {
    if let Err(e) = std::fs::write(path, bytes) {
        eprintln!("could not write {}: {e}", path.display());
        std::process::exit(1);
    }
}

fn corpus(dir: &Path) {
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("could not make {}: {e}", dir.display());
        std::process::exit(1);
    }
    let mut list = String::new();
    for case in partridge_testkit::redact::redaction_cases() {
        write(&dir.join(format!("{}.pdf", case.name)), &case.pdf);
        write(
            &dir.join(format!("{}.json", case.name)),
            case.marks.spec_json().as_bytes(),
        );
        list.push_str(&format!(
            "{}\t{}\t{}\n",
            case.name,
            case.class.name(),
            case.what
        ));
    }
    write(&dir.join("cases.tsv"), list.as_bytes());
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "redaction-corpus") {
        match args.get(1) {
            Some(dir) => corpus(Path::new(dir)),
            None => {
                eprintln!("usage: make-pdf redaction-corpus <folder>");
                std::process::exit(2);
            }
        }
        return;
    }
    let features = args.first().is_some_and(|a| a == "features");
    let (Some(pages), Some(out)) = (
        if features {
            Some(0)
        } else {
            args.first().and_then(|p| p.parse::<usize>().ok())
        },
        args.get(1),
    ) else {
        eprintln!(
            "usage: make-pdf <pages> <output.pdf>  or  make-pdf features <output.pdf>  or  \
             make-pdf redaction-corpus <folder>"
        );
        std::process::exit(2);
    };
    let bytes = if features {
        partridge_testkit::features_pdf()
    } else {
        partridge_testkit::simple_pdf(pages)
    };
    write(Path::new(out), &bytes);
}
