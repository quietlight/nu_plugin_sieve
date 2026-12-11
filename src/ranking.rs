//! Ranking files, in two passes.
//!
//! BM25 needs collection statistics (how many files contain each term, the
//! average field lengths) before any file can be scored. So pass one counts
//! every file (`Ranker::count`, which can run on many threads: it only reads
//! the ranker), and `Ranker::rank` folds those counts into a `Corpus` and
//! scores them. Only the small per-file `Counts` are kept, not the text; the
//! caller re-reads just the top files for pass two, `Ranked::lines`.

use crate::format::format;
use std::collections::HashMap;

use crate::score::{
    Corpus, Counts, Params, Query, best_lines, bm25f, count_file, line_corpus, sameness,
};
use crate::snippet::snippet;

/// Scores files for one query.
#[derive(Debug, Clone)]
pub struct Ranker {
    query: Query,
    params: Params,
}

impl Ranker {
    /// `None` when the query has no searchable words (e.g. only punctuation).
    pub fn new(query: &str, params: Params) -> Option<Self> {
        let query = Query::new(query);
        (!query.is_empty()).then_some(Ranker { query, params })
    }

    /// Pass one for a file: its counts of the query's terms.
    pub fn count(&self, path: &str, text: &str) -> Counts {
        count_file(&self.query, path, text, format(path))
    }

    /// Score every counted file and keep the best `top`. All files shape the
    /// statistics; only matching ones are scored. Tests and vendored or
    /// archived code count `secondary_weight` as much, unless the query is
    /// about tests. Equal scores keep the order files came in (`sort_by` is
    /// stable).
    pub fn rank(self, counted: Vec<(String, Counts)>, top: usize) -> Ranked {
        let corpus = counted
            .iter()
            .map(|(_, c)| c)
            .fold(Corpus::new(&self.query), Corpus::with_doc);
        let weights = self.query.term_weights(&corpus.idf());
        let avg = corpus.avg_len();
        let demote = !self.query.about_tests();
        let mut files: Vec<(String, f64)> = counted
            .into_iter()
            .filter(|(_, c)| c.matched())
            .map(|(path, c)| {
                let score = bm25f(&c, &weights, &avg, &self.params);
                let weight = if demote && is_secondary_path(&path) {
                    self.params.secondary_weight
                } else {
                    1.0
                };
                (path, score * weight)
            })
            .collect();
        files.sort_by(|a, b| b.1.total_cmp(&a.1));
        let matched = files.len();
        files.truncate(top);
        Ranked {
            ranker: self,
            weights,
            docs: corpus.docs,
            files,
            matched,
        }
    }
}

/// Whether `path` (relative, `/`-separated) is a test, or vendored, archived
/// or deprecated code: under a directory like `tests/`, `vendor/` or
/// `attic/`, or named `test_*`, `*_test`, `*_spec`, `*.test.*`, `*.spec.*`.
///
/// Tests repeat the words of the code they test, often more densely, so
/// without this a question about the code finds its tests first; old copies
/// of code repeat it exactly. Sourcegraph down-ranks them the same way
/// ("file category" signals).
pub fn is_secondary_path(path: &str) -> bool {
    const DIRS: &[&str] = &[
        "test",
        "tests",
        "spec",
        "specs",
        "__tests__",
        "testdata",
        "fixtures",
        "vendor",
        "third_party",
        "node_modules",
        "attic",
        "archive",
        "archived",
        "deprecated",
    ];
    let lower = path.to_lowercase();
    let (dirs, file) = lower.rsplit_once('/').unwrap_or(("", &lower));
    let stem = file.split('.').next().unwrap_or("");
    dirs.split('/').any(|d| DIRS.contains(&d))
        || stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_spec")
        || file.contains(".test.")
        || file.contains(".spec.")
}

/// Pass two: the top files, and what is needed to score their lines.
#[derive(Debug, Clone)]
pub struct Ranked {
    ranker: Ranker,
    /// Each term's idf times its query weight, for scoring lines.
    weights: Vec<f64>,
    /// How many files the statistics came from.
    docs: usize,
    /// `(path, score)`, best first.
    pub files: Vec<(String, f64)>,
    /// How many files matched any query term, before the cut to `top`.
    pub matched: usize,
}

impl Ranked {
    /// The `n` best lines of the top file at `path`, whose contents are
    /// `text`, each cut to `max_chars` around its matches.
    pub fn lines(&self, path: &str, text: &str, n: usize, max_chars: usize) -> Vec<Line> {
        let Ranker { query, params } = &self.ranker;
        let format = format(path);
        // one file says nothing about which terms are rare; its lines do
        let line_weights;
        let weights = if self.docs == 1 {
            line_weights = query.term_weights(&line_corpus(query, text, format).idf());
            &line_weights
        } else {
            &self.weights
        };
        let all: Vec<&str> = text.lines().collect();
        best_lines(query, text, format, weights, params, n)
            .into_iter()
            .map(|l| Line {
                number: l.number,
                text: snippet(all[l.number - 1], query, max_chars),
                score: l.score,
                within: l.within.map(|w| clip(w, MAX_WITHIN_CHARS)),
            })
            .collect()
    }

    /// The query as searched for: its terms after stopwords and stemming.
    pub fn query(&self) -> &Query {
        &self.ranker.query
    }

    /// Hits for the top files, given a way to read each one's text.
    pub fn hits(
        &self,
        read: impl Fn(&str) -> Option<String>,
        lines: usize,
        max_chars: usize,
    ) -> Vec<Hit> {
        self.files
            .iter()
            .map(|(path, score)| Hit {
                path: path.clone(),
                score: *score,
                lines: read(path)
                    .map(|text| self.lines(path, &text, lines, max_chars))
                    .unwrap_or_default(),
                similar: Vec::new(),
            })
            .collect()
    }
}

/// The first `top` hits that differ, each with the later hits whose lines
/// are the same but for their digits folded into its `similar`. Only hits
/// showing two lines or more can fold.
pub fn fold_similar(hits: Vec<Hit>, top: usize) -> Vec<Hit> {
    let mut first_with: HashMap<Vec<String>, usize> = HashMap::new();
    hits.into_iter()
        .fold(Vec::new(), |mut kept: Vec<Hit>, hit| {
            let key: Vec<String> = hit.lines.iter().map(|l| sameness(&l.text)).collect();
            match first_with.get(&key) {
                // one shared line is a coincidence; two are a copy
                Some(&i) if key.len() >= 2 => kept[i].similar.push(hit.path),
                _ if kept.len() < top => {
                    first_with.insert(key, kept.len());
                    kept.push(hit);
                }
                _ => {}
            }
            kept
        })
}

/// A document to rank in memory: its path (scored as a field) and contents.
#[derive(Debug, Clone)]
pub struct Doc {
    pub path: String,
    pub text: String,
}

/// One ranked file with its best lines, and the lesser files whose best
/// lines are the same but for their numbers (copies, old versions, reports
/// generated per run), folded into it.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub path: String,
    pub score: f64,
    pub lines: Vec<Line>,
    pub similar: Vec<String>,
}

/// A line of a hit: 1-based number, trimmed text (windowed if long),
/// line-level score, and the definition or section it sits in.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub number: usize,
    pub text: String,
    pub score: f64,
    pub within: Option<String>,
}

/// Longest `within` shown, in characters: a long heading is cut.
const MAX_WITHIN_CHARS: usize = 36;

/// `text` cut to at most about `max` characters, at a word boundary if one
/// is near, ending in `…` if cut.
fn clip(text: &str, max: usize) -> String {
    let Some((end, _)) = text.char_indices().nth(max) else {
        return text.to_string();
    };
    let cut = &text[..end];
    let cut = match cut.rfind(' ') {
        Some(space) if space >= end / 2 => &cut[..space],
        _ => cut,
    };
    format!(
        "{}…",
        cut.trim_end_matches([' ', ',', ';', ':', '(', '—', '-'])
    )
}

/// Rank in-memory `docs`: the `top` best files, each with up to `lines` best
/// lines. Files matching no query term are never returned.
pub fn rank(query: &str, docs: &[Doc], params: &Params, top: usize, lines: usize) -> Vec<Hit> {
    let Some(ranker) = Ranker::new(query, *params) else {
        return Vec::new();
    };
    let counted = docs
        .iter()
        .map(|d| (d.path.clone(), ranker.count(&d.path, &d.text)))
        .collect();
    let ranked = ranker.rank(counted, top);
    let read = |path: &str| docs.iter().find(|d| d.path == path).map(|d| d.text.clone());
    ranked.hits(read, lines, usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(path: &str, line: &str) -> Hit {
        Hit {
            path: path.into(),
            score: 1.0,
            lines: [1, 2]
                .map(|number| Line {
                    number,
                    text: format!("{line} {number}"),
                    score: 1.0,
                    within: None,
                })
                .into(),
            similar: vec![],
        }
    }

    #[test]
    fn copies_fold_into_the_first() {
        let hits = vec![
            hit("a", "accuracy 78.2%"),
            hit("b", "something else"),
            hit("c", "accuracy 80.6%"),
            hit("d", "a third thing"),
            hit("e", "accuracy 88%"),
        ];
        let folded = fold_similar(hits, 2);
        let paths: Vec<&str> = folded.iter().map(|h| h.path.as_str()).collect();
        assert_eq!(paths, ["a", "b"]);
        assert_eq!(folded[0].similar, ["c", "e"]);
    }

    #[test]
    fn clip_prefers_word_boundaries() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(
            clip("Go speed (measured 2026-10-25, go/jpgbench)", 20),
            "Go speed (measured…"
        );
        assert_eq!(clip("kōwhaikōwhaikōwhai", 6), "kōwhai…");
    }

    #[test]
    fn secondary_paths_are_recognised() {
        for p in [
            "test/test_gate.ml",
            "tests/search.rs",
            "pkg/walk_test.go",
            "test_util.py",
            "src/__tests__/app.js",
            "web/app.test.ts",
            "spec/models/user_spec.rb",
            "test/expect/expect_run_json.ml",
            "vendor/github.com/x/y.go",
            "exp38/attic/04_train_v2.jl",
        ] {
            assert!(is_secondary_path(p), "{p}");
        }
        for p in [
            "src/lib.rs",
            "lib/gate.ml",
            "latest.md",
            "contest/main.rs",
            "testing.md",
            "vendored.rs",
        ] {
            assert!(!is_secondary_path(p), "{p}");
        }
    }
}
