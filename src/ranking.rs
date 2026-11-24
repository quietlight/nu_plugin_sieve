//! Ranking files as they stream past.
//!
//! BM25 needs collection statistics (how many files contain each term, the
//! average length) before any file can be scored, so ranking takes two
//! passes. `Ranker` is pass one: feed it every file, and it keeps only the
//! small per-file `Counts` of matching files, not their text. `finish` scores
//! them; the caller then re-reads just the top files for `Ranked::lines`.

use crate::score::{Corpus, Counts, Params, Query, best_lines, bm25, count_file};

/// Pass one: collects statistics over every file added.
pub struct Ranker {
    query: Query,
    params: Params,
    corpus: Corpus,
    matched: Vec<(String, Counts)>,
}

impl Ranker {
    /// `None` when the query has no searchable words (e.g. only punctuation).
    pub fn new(query: &str, params: Params) -> Option<Self> {
        let query = Query::new(query);
        if query.is_empty() {
            return None;
        }
        let corpus = Corpus::new(&query);
        Some(Ranker {
            query,
            params,
            corpus,
            matched: Vec::new(),
        })
    }

    /// Count one file. Every file shapes the statistics; only matching ones
    /// are kept for scoring.
    pub fn add(&mut self, path: &str, text: &str) {
        let counts = count_file(&self.query, path, text, &self.params);
        self.corpus.add(&counts);
        if counts.matched() {
            self.matched.push((path.to_string(), counts));
        }
    }

    /// Score the matching files and keep the best `top`. Equal scores keep
    /// the order files were added in (`sort_by` is stable).
    pub fn finish(self, top: usize) -> Ranked {
        let Ranker {
            query,
            params,
            corpus,
            matched,
        } = self;
        let idf = corpus.idf();
        let avg = corpus.avg_len();
        let mut files: Vec<(String, f64)> = matched
            .into_iter()
            .map(|(path, counts)| {
                let score = bm25(&counts, &idf, avg, &params);
                (path, score)
            })
            .collect();
        files.sort_by(|a, b| b.1.total_cmp(&a.1));
        files.truncate(top);
        Ranked {
            query,
            params,
            idf,
            files,
        }
    }
}

/// Pass two: the top files, and what is needed to score their lines.
pub struct Ranked {
    query: Query,
    params: Params,
    idf: Vec<f64>,
    /// `(path, score)`, best first.
    pub files: Vec<(String, f64)>,
}

impl Ranked {
    /// The `n` best lines of a top file's `text`.
    pub fn lines(&self, text: &str, n: usize) -> Vec<Line> {
        let all: Vec<&str> = text.lines().collect();
        best_lines(&self.query, text, &self.idf, &self.params, n)
            .into_iter()
            .map(|(number, score)| Line {
                number,
                text: all[number - 1].trim().to_string(),
                score,
            })
            .collect()
    }
}

/// A document to rank in memory: its path (scored as a boosted field) and
/// contents.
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

/// A line of a hit: 1-based number, trimmed text, line-level score.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub number: usize,
    pub text: String,
    pub score: f64,
}

/// Rank in-memory `docs`: the `top` best files, each with up to `lines` best
/// lines. Files matching no query term are never returned.
pub fn rank(query: &str, docs: &[Doc], params: &Params, top: usize, lines: usize) -> Vec<Hit> {
    let Some(mut ranker) = Ranker::new(query, *params) else {
        return Vec::new();
    };
    for d in docs {
        ranker.add(&d.path, &d.text);
    }
    let ranked = ranker.finish(top);
    ranked
        .files
        .iter()
        .map(|(path, score)| {
            let text = docs
                .iter()
                .find(|d| &d.path == path)
                .map_or("", |d| d.text.as_str());
            Hit {
                path: path.clone(),
                score: *score,
                lines: ranked.lines(text, lines),
            }
        })
        .collect()
}
