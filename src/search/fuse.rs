//! Mixing ranked lists with reciprocal rank fusion: a file gets `1 / (K + rank)` from
//! every list it is in, so lists with different score scales can be added up.

use std::collections::HashMap;

pub const K: f64 = 60.0;

/// Fused order of the paths in `lists` (each best first), best first. Ties keep the
/// order of first appearance.
pub fn rrf(lists: &[Vec<String>]) -> Vec<(String, f64)> {
    let mut score: HashMap<&str, (f64, usize)> = HashMap::new();
    let mut seen = 0;
    for list in lists {
        for (rank, path) in list.iter().enumerate() {
            let e = score.entry(path.as_str()).or_insert_with(|| {
                seen += 1;
                (0.0, seen)
            });
            e.0 += 1.0 / (K + rank as f64 + 1.0);
        }
    }
    let mut out: Vec<(&str, (f64, usize))> = score.into_iter().collect();
    out.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0).then(a.1 .1.cmp(&b.1 .1)));
    out.into_iter()
        .map(|(p, (s, _))| (p.to_string(), s))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn files_in_both_lists_rise() {
        let r = rrf(&[l(&["a", "b", "c"]), l(&["c", "d"])]);
        let order: Vec<&str> = r.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(order, ["c", "a", "b", "d"]);
        assert!((r[0].1 - (1.0 / 63.0 + 1.0 / 61.0)).abs() < 1e-12);
        assert!((r[1].1 - 1.0 / 61.0).abs() < 1e-12);
    }

    #[test]
    fn ties_keep_first_appearance_and_empty_is_empty() {
        let r = rrf(&[l(&["x"]), l(&["y"])]);
        assert_eq!(r[0].0, "x");
        assert_eq!(r[1].0, "y");
        assert!(rrf(&[]).is_empty());
        assert_eq!(rrf(&[l(&["a", "b"])]).len(), 2);
    }
}
