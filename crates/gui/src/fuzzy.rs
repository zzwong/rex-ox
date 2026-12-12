//! Matching typed text against names, for the palette, its pickers and the
//! sidebar filter. The session picker matches substrings instead.
//!
//! The query's characters must appear in order. Matches at the start of a
//! word, and runs of consecutive characters, score higher, so "nt" finds
//! "New Tab" before "Rename Tab".

/// A match: its score, higher is better, and the matched character indices.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub score: i32,
    pub positions: Vec<usize>,
}

pub fn score(query: &str, candidate: &str) -> Option<Match> {
    // Each character lowercases to one, on both sides, so positions stay
    // character indices into the candidate.
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let query: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).map(fold).collect();
    if query.is_empty() {
        return Some(Match { score: 0, positions: Vec::new() });
    }
    let chars: Vec<char> = candidate.chars().collect();
    let lower: Vec<char> = chars.iter().map(|&c| fold(c)).collect();
    let starts_word = |i: usize| {
        i == 0 || {
            let (prev, here) = (chars[i - 1], chars[i]);
            !prev.is_alphanumeric() || (prev.is_lowercase() && here.is_uppercase())
        }
    };

    // Greedy from each possible first position, keeping the best; names
    // are short, so this stays cheap.
    let mut best: Option<Match> = None;
    for start in (0..lower.len()).filter(|&i| lower[i] == query[0]) {
        let mut positions = vec![start];
        let mut i = start + 1;
        for &q in &query[1..] {
            // Prefer the next word start holding q, then any q.
            let rest = i..lower.len();
            let at = rest.clone().find(|&j| lower[j] == q && starts_word(j)).filter(|&j| {
                // Don't skip past an adjacent match to reach a word start.
                !(lower.get(i) == Some(&q) && j > i)
            });
            let Some(j) = at.or_else(|| rest.clone().find(|&j| lower[j] == q)) else {
                positions.clear();
                break;
            };
            positions.push(j);
            i = j + 1;
        }
        if positions.is_empty() {
            continue;
        }
        let mut score = 0;
        for (k, &p) in positions.iter().enumerate() {
            score += 10;
            if starts_word(p) {
                score += 12;
            }
            if k > 0 && p == positions[k - 1] + 1 {
                score += 14;
            }
        }
        // Earlier and tighter matches beat later, scattered ones.
        score -= positions[0] as i32;
        score -= (positions[positions.len() - 1] - positions[0]) as i32 / 2;
        if best.as_ref().is_none_or(|b| score > b.score) {
            best = Some(Match { score, positions });
        }
    }
    best
}

/// Indices of `candidates` that match, best first; ties keep their order.
pub fn rank<'a>(query: &str, candidates: impl IntoIterator<Item = &'a str>) -> Vec<(usize, Match)> {
    let mut hits: Vec<(usize, Match)> =
        candidates.into_iter().enumerate().filter_map(|(i, c)| score(query, c).map(|m| (i, m))).collect();
    hits.sort_by(|a, b| b.1.score.cmp(&a.1.score).then(a.0.cmp(&b.0)));
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_must_appear_in_order() {
        assert!(score("tab", "New Tab").is_some());
        assert!(score("bat", "New Tab").is_none());
        assert_eq!(score("", "anything").unwrap().score, 0);
    }

    #[test]
    fn word_starts_beat_letters_inside_words() {
        let ranked = rank("nt", ["Rename Tab", "New Tab", "Print"]);
        assert_eq!(ranked[0].0, 1);
        assert_eq!(ranked[0].1.positions, vec![0, 4]);
    }

    #[test]
    fn a_run_of_letters_beats_a_scattered_match() {
        let ranked = rank("spl", ["Split Right", "Send Pane Left"]);
        assert_eq!(ranked[0].0, 0);
    }

    #[test]
    fn case_does_not_matter_and_spaces_are_ignored() {
        assert!(score("SPLIT r", "split right").is_some());
    }
}
