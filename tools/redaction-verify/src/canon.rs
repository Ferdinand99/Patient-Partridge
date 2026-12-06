//! The canonical profile: the only files that can be clean. The check itself lives in the crate
//! that the verifier shares with the engine's self-check (`partridge_pdftext::canon`), so that both
//! judges hold a file to the same profile.

use crate::Report;

/// Checks that `buf` is inside the canonical profile, and adds a problem for each way it is not.
pub fn check(buf: &[u8], rep: &mut Report) {
    for p in partridge_pdftext::canon::problems(buf) {
        rep.problem(p);
    }
}
