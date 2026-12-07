//! The engine on Windows starts in an AppContainer with a locked-down token. The system's loader
//! loads the libraries a program imports with helper threads that may not open a library file, so
//! every library the engine imports has to be one the system maps without opening a file (the
//! system's list of known libraries, or the libraries that stand for them; see
//! `.cargo/config.toml`).
//!
//! This test reads the import tables of the built program and holds it to that list: a new
//! dependency (or a new use of one, such as the system's random source through `bcrypt.dll`) that
//! imports another library fails here instead of as an engine that does not start in the sandbox.

#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};

/// The libraries the engine imports (the list that is known to start in the sandbox every time).
/// `bcryptprimitives.dll` is not in the registry's list of known libraries; it is mapped as a
/// known library because `kernel32.dll` and the standard library load it already (its
/// `ProcessPrng` is the system's random source).
const ALLOWED: &[&str] = &[
    "kernel32.dll",
    "ws2_32.dll",
    "advapi32.dll",
    "api-ms-win-core-synch-l1-2-0.dll",
    "user32.dll",
    "ntdll.dll",
    "bcryptprimitives.dll",
];

/// What PDFium, which the engine loads when it starts, may import besides: `gdi32.dll` is a known
/// library.
const PDFIUM_ALLOWED: &[&str] = &["gdi32.dll"];

fn u16_at(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}

fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

/// The names of the libraries in the import table (`delay` false) or the delay-load table.
fn imported(bytes: &[u8], delay: bool) -> Vec<String> {
    let pe = u32_at(bytes, 0x3c);
    assert_eq!(&bytes[pe..pe + 4], b"PE\0\0");
    let sections = u16_at(bytes, pe + 6);
    let optional_size = u16_at(bytes, pe + 20);
    let optional = pe + 24;
    let directories = optional
        + if u16_at(bytes, optional) == 0x20b {
            112
        } else {
            96
        };
    let table = |index: usize| u32_at(bytes, directories + index * 8);
    let section_table = optional + optional_size;
    let to_file = |rva: usize| -> usize {
        for n in 0..sections {
            let s = section_table + n * 40;
            let (size, address, raw) = (
                u32_at(bytes, s + 8),
                u32_at(bytes, s + 12),
                u32_at(bytes, s + 20),
            );
            if rva >= address && rva < address + size.max(1) {
                return rva - address + raw;
            }
        }
        panic!("address {rva:#x} is in no section");
    };
    let name = |rva: usize| -> String {
        let start = to_file(rva);
        let end = start + bytes[start..].iter().position(|&b| b == 0).unwrap();
        String::from_utf8_lossy(&bytes[start..end]).to_ascii_lowercase()
    };
    let (rva, entry, name_at) = if delay { (13, 32, 4) } else { (1, 20, 12) };
    let first = table(rva);
    let mut names = Vec::new();
    if first != 0 {
        let mut at = to_file(first);
        while u32_at(bytes, at + name_at) != 0 {
            names.push(name(u32_at(bytes, at + name_at)));
            at += entry;
        }
    }
    names
}

/// The libraries a program imports (at start and on first use) that are not on `allowed`.
fn outside(bytes: &[u8], allowed: &[&[&str]]) -> Vec<String> {
    imported(bytes, false)
        .into_iter()
        .chain(imported(bytes, true))
        .filter(|l| !allowed.iter().any(|a| a.contains(&l.as_str())))
        .collect()
}

#[test]
fn the_engine_imports_only_libraries_the_system_maps_without_a_file() {
    let bytes = fs::read(env!("CARGO_BIN_EXE_partridge-engine")).unwrap();
    assert!(
        !imported(&bytes, false).is_empty(),
        "no import table was found"
    );
    let bad = outside(&bytes, &[ALLOWED]);
    assert!(
        bad.is_empty(),
        "the engine imports {bad:?}; in its sandbox it may fail to load them"
    );
}

/// PDFium is loaded when the engine starts, from the folder the app ships it in: what it imports
/// is loaded then too.
#[test]
fn pdfium_imports_only_libraries_the_system_maps_without_a_file() {
    fn find(dir: &Path, depth: usize) -> Option<PathBuf> {
        if depth > 4 {
            return None;
        }
        for entry in fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = find(&path, depth + 1) {
                    return Some(found);
                }
            } else if path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("pdfium.dll"))
            {
                return Some(path);
            }
        }
        None
    }
    let vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/pdfium");
    let Some(library) = find(&vendor, 0) else {
        panic!("no pdfium.dll under {}", vendor.display());
    };
    let bytes = fs::read(&library).unwrap();
    assert!(
        !imported(&bytes, false).is_empty(),
        "no import table was found"
    );
    let bad = outside(&bytes, &[ALLOWED, PDFIUM_ALLOWED]);
    assert!(
        bad.is_empty(),
        "PDFium imports {bad:?}; in the engine's sandbox it may fail to load them"
    );
}

/// The reading of the tables finds what a program of the system imports, on first use too: a
/// library that is not on the list would fail the tests above.
#[test]
fn a_library_off_the_list_is_found_also_when_it_is_loaded_on_first_use() {
    let system =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
            .join("System32");
    let mut checked = 0;
    for program in ["notepad.exe", "cmd.exe", "explorer.exe", "mmc.exe"] {
        let Ok(bytes) = fs::read(system.join(program)) else {
            continue;
        };
        let delayed = imported(&bytes, true);
        if delayed.is_empty() {
            continue;
        }
        assert!(
            !outside(&bytes, &[ALLOWED]).is_empty(),
            "{program} imports only listed libraries: {delayed:?}"
        );
        assert!(
            delayed.iter().any(|l| !ALLOWED.contains(&l.as_str())),
            "{program}: {delayed:?}"
        );
        checked += 1;
    }
    assert!(
        checked > 0,
        "no program of the system with libraries loaded on first use"
    );
}
