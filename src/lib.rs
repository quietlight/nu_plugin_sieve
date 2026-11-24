//! `nu_plugin_sieve`: ranked code search for agents.
//!
//! An agent searching a codebase with grep gets every matching line, in file
//! order, and pays for all of them in tokens. `sieve` returns the few files
//! most likely to answer the query, ranked by BM25F, each with its
//! best-matching lines.
//!
//! This step is the ranking core only: `tokenize` (code-aware tokens and
//! definition detection) and `score` (BM25F over files and lines). The nu
//! plugin and directory walking come next.

pub mod score;
pub mod tokenize;

use score::{Corpus, Params, Query, best_lines, bm25, count_file};

/// A document to rank: its path (scored as a boosted field) and contents.
#[derive(Debug, Clone)]
pub struct Doc {
    pub path: String,
    pub text: String,
}

/// One ranked file with its best lines.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub path: String,
    pub score: f64,
    pub lines: Vec<Line>,
}

/// A line of a hit: 1-based number, text (trimmed), and its line-level score.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub number: usize,
    pub text: String,
    pub score: f64,
}

/// Rank `docs` against `query`: the `top` best files, each with up to `lines`
/// best lines. Files matching no query term are never returned. Ties keep
/// input order, so callers walking in a stable order get stable output.
pub fn rank(query: &str, docs: &[Doc], params: &Params, top: usize, lines: usize) -> Vec<Hit> {
    let query = Query::new(query);
    if query.is_empty() {
        return Vec::new();
    }
    let counts: Vec<_> = docs
        .iter()
        .map(|d| count_file(&query, &d.path, &d.text, params))
        .collect();
    let mut corpus = Corpus::new(&query);
    counts.iter().for_each(|c| corpus.add(c));
    let idf = corpus.idf();
    let avg = corpus.avg_len();

    let mut scored: Vec<(usize, f64)> = counts
        .iter()
        .enumerate()
        .filter(|(_, c)| c.matched())
        .map(|(i, c)| (i, bm25(c, &idf, avg, params)))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    scored.truncate(top);

    scored
        .into_iter()
        .map(|(i, score)| {
            let doc = &docs[i];
            let text_lines: Vec<&str> = doc.text.lines().collect();
            let lines = best_lines(&query, &doc.text, &idf, params, lines)
                .into_iter()
                .map(|(number, score)| Line {
                    number,
                    text: text_lines[number - 1].trim().to_string(),
                    score,
                })
                .collect();
            Hit {
                path: doc.path.clone(),
                score,
                lines,
            }
        })
        .collect()
}
