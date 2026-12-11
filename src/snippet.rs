//! Cutting a long line down to the part worth reading.
//!
//! Markdown paragraphs, table rows and minified code put hundreds of
//! characters on one line. Cutting at the start often drops the very words
//! that made the line match, so the window is placed where it holds the most
//! distinct query terms.

use std::collections::HashSet;

use crate::score::Query;
use crate::tokenize::{word_spans, word_tokens};

/// `line` with its whitespace squeezed to single spaces, cut to about `max`
/// characters around its query matches. A cut is marked with `…` at that
/// end.
pub fn snippet(line: &str, query: &Query, max: usize) -> String {
    // runs of spaces (alignment, text from PDFs) cost tokens and say nothing
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = line.as_str();
    // byte offset of each character, so cuts land on char boundaries
    let starts: Vec<usize> = line.char_indices().map(|(i, _)| i).collect();
    if starts.len() <= max {
        return line.to_string();
    }
    let char_at = |byte: usize| starts.partition_point(|&b| b < byte);
    // (char position, terms matched) of each matching word
    let hits: Vec<(usize, Vec<usize>)> = word_spans(line)
        .filter_map(|(at, word)| {
            let terms: Vec<usize> = word_tokens(word).filter_map(|t| query.index(&t)).collect();
            (!terms.is_empty()).then(|| (char_at(at), terms))
        })
        .collect();
    let distinct_in = |from: usize| {
        hits.iter()
            .filter(|(pos, _)| (from..from + max).contains(pos))
            .flat_map(|(_, terms)| terms)
            .collect::<HashSet<_>>()
            .len()
    };
    // start a little before a match, so the line reads in; prefer the window
    // with the most distinct terms, then the earliest
    let lead = max / 5;
    let start = hits
        .iter()
        .map(|&(pos, _)| pos.saturating_sub(lead).min(starts.len() - max))
        .max_by_key(|&from| (distinct_in(from), std::cmp::Reverse(from)))
        .unwrap_or(0);
    let end = start + max;
    let byte = |c: usize| starts.get(c).copied().unwrap_or(line.len());
    let (from, to) = (byte(start), byte(end));
    let text = snap_to_words(&line[from..to], start > 0, end < starts.len());
    let open = if start > 0 { "…" } else { "" };
    let close = if end < starts.len() { "…" } else { "" };
    format!("{open}{text}{close}")
}

/// `window` without the broken words at its cut ends, unless that would
/// lose more than a few characters (a long URL, a run of CJK).
fn snap_to_words(window: &str, cut_start: bool, cut_end: bool) -> &str {
    const SLACK: usize = 16;
    let mut w = window;
    if cut_start && let Some(i) = w[..w.len().min(SLACK)].find(' ') {
        w = &w[i..];
    }
    if cut_end && let Some(i) = w.rfind(' ').filter(|&i| w.len() - i <= SLACK) {
        w = &w[..i];
    }
    w.trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_lines_are_whole() {
        let q = Query::new("x");
        assert_eq!(snippet("  short line  ", &q, 20), "short line");
        assert_eq!(
            snippet("Hash:       info.hash,", &q, 40),
            "Hash: info.hash,"
        );
    }

    #[test]
    fn long_lines_keep_the_match() {
        let q = Query::new("needle");
        let line = format!("{} needle {}", "hay ".repeat(50), "straw ".repeat(50));
        let s = snippet(&line, &q, 40);
        assert!(s.contains("needle"), "{s}");
        assert!(s.starts_with("…hay "), "{s}");
        assert!(s.ends_with("straw…"), "{s}");
        assert!(s.chars().count() <= 42, "{s}");
    }

    #[test]
    fn the_window_with_most_terms_wins() {
        let q = Query::new("alpha beta");
        let line = format!("alpha {} alpha beta {}", "x ".repeat(60), "y ".repeat(60));
        let s = snippet(&line, &q, 30);
        assert!(s.contains("alpha beta"), "{s}");
    }

    #[test]
    fn no_match_cuts_at_the_start() {
        let q = Query::new("absent");
        let s = snippet(&"kōwhai ".repeat(20), &q, 10);
        assert_eq!(s, "kōwhai…");
    }
}
