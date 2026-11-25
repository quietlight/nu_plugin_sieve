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

    /// Score the matching files and keep the best `top`. Test files count
    /// `test_weight` as much, unless the query is about tests. Equal scores
    /// keep the order files were added in (`sort_by` is stable).
    pub fn finish(self, top: usize) -> Ranked {
        let Ranker {
            query,
            params,
            corpus,
            matched,
        } = self;
        let idf = corpus.idf();
        let avg = corpus.avg_len();
        let about_tests = query.terms.iter().any(|t| t == "test" || t == "spec");
        let mut files: Vec<(String, f64)> = matched
            .into_iter()
            .map(|(path, counts)| {
                let mut score = bm25(&counts, &idf, avg, &params);
                if !about_tests && is_test_path(&path) {
                    score *= params.test_weight;
                }
                (path, score)
            })
            .collect();
        files.sort_by(|a, b| b.1.total_cmp(&a.1));
        let matched = files.len();
        files.truncate(top);
        Ranked {
            query,
            params,
            idf,
            files,
            matched,
        }
    }
}

/// Whether `path` (relative, `/`-separated) looks like a test: under a
/// `test`/`tests`/`spec`/`__tests__`/`testdata`/`fixtures` directory, or named
/// `test_*`, `*_test`, `*_spec`, `*.test.*`, `*.spec.*`.
///
/// Tests repeat the words of the code they test, often more densely, so
/// without this a question about the code finds its tests first. Sourcegraph
/// down-ranks them the same way ("file category" signals).
pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    let mut parts: Vec<&str> = lower.split('/').collect();
    let file = parts.pop().unwrap_or("");
    const DIRS: &[&str] = &[
        "test",
        "tests",
        "spec",
        "specs",
        "__tests__",
        "testdata",
        "fixtures",
    ];
    let stem = file.split('.').next().unwrap_or("");
    parts.iter().any(|d| DIRS.contains(d))
        || stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_spec")
        || file.contains(".test.")
        || file.contains(".spec.")
}

/// Pass two: the top files, and what is needed to score their lines.
pub struct Ranked {
    query: Query,
    params: Params,
    idf: Vec<f64>,
    /// `(path, score)`, best first.
    pub files: Vec<(String, f64)>,
    /// How many files matched any query term, before the cut to `top`.
    pub matched: usize,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_paths_are_recognised() {
        for p in [
            "test/test_gate.ml",
            "tests/search.rs",
            "pkg/walk_test.go",
            "test_util.py",
            "src/__tests__/app.js",
            "web/app.test.ts",
            "spec/models/user_spec.rb",
            "test/expect/expect_run_json.ml",
        ] {
            assert!(is_test_path(p), "{p}");
        }
        for p in [
            "src/lib.rs",
            "lib/gate.ml",
            "latest.md",
            "contest/main.rs",
            "testing.md",
        ] {
            assert!(!is_test_path(p), "{p}");
        }
    }
}
