//! Finding bytes in bytes.

/// Every offset of `pat` in `hay`.
pub fn find_all(hay: &[u8], pat: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    if pat.is_empty() || hay.len() < pat.len() {
        return out;
    }
    let first = pat[0];
    let last_start = hay.len() - pat.len();
    let mut i = 0;
    while i <= last_start {
        match hay[i..=last_start].iter().position(|&b| b == first) {
            Some(p) => {
                i += p;
                if &hay[i..i + pat.len()] == pat {
                    out.push(i);
                }
                i += 1;
            }
            None => break,
        }
    }
    out
}
