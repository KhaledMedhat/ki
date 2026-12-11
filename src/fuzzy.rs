//! Quick-open matching: case-insensitive subsequence, file name preferred over path.

/// Returns (score, matched byte positions in `path`) or None. Lower score is better.
pub fn score(query: &str, path: &str) -> Option<(u32, Vec<usize>)> {
    if query.is_empty() {
        return Some((path.len() as u32, vec![]));
    }
    let name_start = path.rfind(['/', '\\']).map_or(0, |i| i + 1);
    // Try the file name first, then the whole path with a penalty.
    if let Some(pos) = subsequence(query, &path[name_start..]) {
        let pos: Vec<usize> = pos.into_iter().map(|p| p + name_start).collect();
        return Some((spread(&pos) + path.len() as u32 / 8, pos));
    }
    subsequence(query, path).map(|pos| (1000 + spread(&pos), pos))
}

fn subsequence(query: &str, hay: &str) -> Option<Vec<usize>> {
    let mut pos = Vec::new();
    let mut chars = hay.char_indices();
    for q in query.chars().flat_map(char::to_lowercase) {
        loop {
            let (i, c) = chars.next()?;
            if c.to_lowercase().eq(std::iter::once(q)) {
                pos.push(i);
                break;
            }
        }
    }
    Some(pos)
}

/// Distance between the first and last match: contiguous matches score best.
fn spread(pos: &[usize]) -> u32 {
    (pos.last().unwrap_or(&0) - pos.first().unwrap_or(&0)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_name_matches_first() {
        let (a, pa) = score("th", "src/theme.rs").unwrap();
        let (b, _) = score("th", "src/tooth.rs").unwrap();
        let (c, _) = score("srcth", "src/theme.rs").unwrap();
        assert_eq!(pa, vec![4, 5]);
        assert!(a < b, "contiguous name match beats a spread one");
        assert!(c >= 1000, "path-only match is penalised");
        assert!(score("zz", "src/theme.rs").is_none());
        assert_eq!(score("TH", "src/Theme.rs").unwrap().1, vec![4, 5]);
    }
}
