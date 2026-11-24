//! BM25F scoring, after Sourcegraph's "Keeping it boring (and relevant) with
//! BM25F" (Zoekt `index/score.go`).
//!
//! Plain BM25 scores a document `d` for query terms `t`:
//!
//! ```text
//! score(d) = Σ_t idf(t) · tf·(k1+1) / (tf + k1·(1 − b + b·len(d)/avg_len))
//! idf(t)   = ln(1 + (N − df(t) + 0.5) / (df(t) + 0.5))
//! ```
//!
//! `tf` saturates (500 mentions are not 100× better than 5), `b` favours
//! short documents, `idf` favours rare terms. The BM25F twist for code: a
//! match in the file's path or in a definition's name counts `boost` times
//! instead of once, as if those words were repeated. That rewards
//! `ExtractTar`'s definition and `vscode/CHANGELOG.md` without breaking
//! saturation the way summing separate per-field scores would.
//!
//! Scoring runs twice: over whole files to rank them, then over each line of
//! a top file (line length standing in for file length) to pick the lines to
//! show.

use crate::tokenize::{symbols, tokens};

/// BM25F knobs. Defaults are the textbook `k1`/`b` and Sourcegraph's boost
/// (they report the ranking is not sensitive to its exact value).
#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub k1: f64,
    /// Length normalisation for files.
    pub b: f64,
    /// Weight of a match in the path or a definition's name.
    pub boost: f64,
    /// Length normalisation for lines. Lower than `b`: with the full `b`, a
    /// two-word line like `registry. *)` beats a line naming every query term
    /// just by being short.
    pub line_b: f64,
    /// Lines scoring under this fraction of their file's best line are not
    /// shown, so a file with one strong line does not pad out with weak ones.
    pub line_floor: f64,
    /// Score multiplier for test files (see `ranking::is_test_path`), unless
    /// the query is about tests.
    pub test_weight: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            k1: 1.2,
            b: 0.75,
            boost: 5.0,
            line_b: 0.3,
            line_floor: 0.5,
            test_weight: 0.5,
        }
    }
}

/// The distinct tokens of a query, in order.
#[derive(Debug, Clone)]
pub struct Query {
    pub terms: Vec<String>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let mut terms: Vec<String> = Vec::new();
        for t in tokens(text) {
            if !terms.contains(&t) {
                terms.push(t);
            }
        }
        Query { terms }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    fn index(&self, token: &str) -> Option<usize> {
        self.terms.iter().position(|t| t == token)
    }
}

/// A document's length in tokens and its (boosted) frequency of each query
/// term, indexed like `Query::terms`. Only query terms are counted: that is
/// all scoring needs, so memory stays small however big the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Counts {
    pub len: f64,
    pub tf: Vec<f64>,
}

impl Counts {
    fn new(query: &Query) -> Self {
        Counts {
            len: 0.0,
            tf: vec![0.0; query.terms.len()],
        }
    }

    /// Whether any query term occurs.
    pub fn matched(&self) -> bool {
        self.tf.iter().any(|&f| f > 0.0)
    }

    fn add_tokens(&mut self, query: &Query, text: &str, weight: f64) {
        for t in tokens(text) {
            self.len += 1.0;
            if let Some(i) = query.index(&t) {
                self.tf[i] += weight;
            }
        }
    }

    /// Definition names on a line count `boost` in total: once as ordinary
    /// text (already added) plus `boost − 1` here. They add no length.
    fn add_symbols(&mut self, query: &Query, line: &str, boost: f64) {
        for name in symbols(line) {
            for t in tokens(name) {
                if let Some(i) = query.index(&t) {
                    self.tf[i] += boost - 1.0;
                }
            }
        }
    }
}

/// Counts for one line of text.
pub fn count_line(query: &Query, line: &str, params: &Params) -> Counts {
    let mut c = Counts::new(query);
    c.add_tokens(query, line, 1.0);
    c.add_symbols(query, line, params.boost);
    c
}

/// Counts for a whole file: path tokens weighted `boost`, every line as in
/// `count_line`.
pub fn count_file(query: &Query, path: &str, text: &str, params: &Params) -> Counts {
    let mut c = Counts::new(query);
    c.add_tokens(query, path, params.boost);
    for line in text.lines() {
        c.add_tokens(query, line, 1.0);
        c.add_symbols(query, line, params.boost);
    }
    c
}

/// Collection statistics: document count, total length, and document
/// frequency of each query term. Every document is added, matching or not,
/// since `N` and `avg_len` describe the whole collection.
#[derive(Debug, Clone)]
pub struct Corpus {
    pub docs: usize,
    pub total_len: f64,
    pub df: Vec<usize>,
}

impl Corpus {
    pub fn new(query: &Query) -> Self {
        Corpus {
            docs: 0,
            total_len: 0.0,
            df: vec![0; query.terms.len()],
        }
    }

    pub fn add(&mut self, c: &Counts) {
        self.docs += 1;
        self.total_len += c.len;
        for (df, &tf) in self.df.iter_mut().zip(&c.tf) {
            if tf > 0.0 {
                *df += 1;
            }
        }
    }

    pub fn avg_len(&self) -> f64 {
        if self.docs == 0 {
            0.0
        } else {
            self.total_len / self.docs as f64
        }
    }

    /// Lucene's non-negative idf for each query term.
    pub fn idf(&self) -> Vec<f64> {
        let n = self.docs as f64;
        self.df
            .iter()
            .map(|&df| {
                let df = df as f64;
                (1.0 + (n - df + 0.5) / (df + 0.5)).ln()
            })
            .collect()
    }
}

/// The BM25 score of `c` given per-term `idf` and the collection's average
/// length.
pub fn bm25(c: &Counts, idf: &[f64], avg_len: f64, params: &Params) -> f64 {
    let Params { k1, b, .. } = *params;
    let norm = if avg_len > 0.0 { c.len / avg_len } else { 1.0 };
    c.tf.iter()
        .zip(idf)
        .filter(|&(&tf, _)| tf > 0.0)
        .map(|(&tf, &idf)| idf * tf * (k1 + 1.0) / (tf + k1 * (1.0 - b + b * norm)))
        .sum()
}

/// The `n` best-scoring lines of `text` as `(line number from 1, score)`,
/// best first (ties: earlier line first). Lines without a query term, or
/// scoring under `line_floor` × the best line, are skipped. `idf` comes from
/// the file-level corpus; lengths are normalised with `line_b` against this
/// file's average non-blank line.
pub fn best_lines(
    query: &Query,
    text: &str,
    idf: &[f64],
    params: &Params,
    n: usize,
) -> Vec<(usize, f64)> {
    let counts: Vec<Counts> = text.lines().map(|l| count_line(query, l, params)).collect();
    let nonblank: Vec<f64> = counts.iter().map(|c| c.len).filter(|&l| l > 0.0).collect();
    if nonblank.is_empty() {
        return Vec::new();
    }
    let avg = nonblank.iter().sum::<f64>() / nonblank.len() as f64;
    // the same knobs, but lines get the gentler length normalisation
    let line_params = Params {
        b: params.line_b,
        ..*params
    };
    let mut scored: Vec<(usize, f64)> = counts
        .iter()
        .enumerate()
        .filter(|(_, c)| c.matched())
        .map(|(i, c)| (i + 1, bm25(c, idf, avg, &line_params)))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    if let Some(&(_, best)) = scored.first() {
        scored.retain(|&(_, s)| s >= params.line_floor * best);
    }
    scored.truncate(n);
    scored
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: Params = Params {
        k1: 1.2,
        b: 0.75,
        boost: 5.0,
        line_b: 0.3,
        line_floor: 0.5,
        test_weight: 0.5,
    };

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn query_terms_are_distinct_and_ordered() {
        assert_eq!(
            Query::new("read readConfig read").terms,
            ["read", "readconfig", "config"]
        );
    }

    #[test]
    fn idf_by_hand() {
        // N = 2, df = 1: ln(1 + 1.5/1.5) = ln 2
        let q = Query::new("tar");
        let mut corpus = Corpus::new(&q);
        corpus.add(&count_file(&q, "", "extract tar", &P));
        corpus.add(&count_file(&q, "", "nothing here", &P));
        assert!(close(corpus.idf()[0], 2f64.ln()));
    }

    #[test]
    fn bm25_by_hand() {
        // tf = 1 at average length: tf·(k1+1)/(tf+k1) = 2.2/2.2 = 1, so score = idf
        let c = Counts {
            len: 10.0,
            tf: vec![1.0],
        };
        assert!(close(bm25(&c, &[2f64.ln()], 10.0, &P), 2f64.ln()));
    }

    #[test]
    fn term_frequency_saturates() {
        let idf = [1.0];
        let s = |tf| {
            bm25(
                &Counts {
                    len: 10.0,
                    tf: vec![tf],
                },
                &idf,
                10.0,
                &P,
            )
        };
        assert!(s(5.0) > s(1.0));
        assert!(s(500.0) < 100.0 * s(5.0));
        assert!(s(500.0) < (P.k1 + 1.0)); // the ceiling is idf·(k1+1)
    }

    #[test]
    fn shorter_document_wins_on_equal_tf() {
        let idf = [1.0];
        let short = bm25(
            &Counts {
                len: 5.0,
                tf: vec![1.0],
            },
            &idf,
            10.0,
            &P,
        );
        let long = bm25(
            &Counts {
                len: 50.0,
                tf: vec![1.0],
            },
            &idf,
            10.0,
            &P,
        );
        assert!(short > long);
    }

    #[test]
    fn path_tokens_are_boosted() {
        let q = Query::new("changelog");
        let c = count_file(&q, "client/vscode/CHANGELOG.md", "release notes", &P);
        assert_eq!(c.tf, [5.0]);
        assert_eq!(c.len, 6.0); // client vscode changelog md release notes
    }

    #[test]
    fn definition_names_are_boosted() {
        let q = Query::new("extract tar");
        let def = count_line(&q, "pub fn ExtractTar(r: Reader) {", &P);
        let call = count_line(&q, "    ExtractTar(r)", &P);
        assert_eq!(def.tf, [5.0, 5.0]);
        assert_eq!(call.tf, [1.0, 1.0]);
    }

    #[test]
    fn unmatched_files_still_shape_the_corpus() {
        let q = Query::new("zebra");
        let mut corpus = Corpus::new(&q);
        corpus.add(&count_file(&q, "", "a zebra", &P));
        corpus.add(&count_file(&q, "", "one two three four five", &P));
        assert_eq!(corpus.docs, 2);
        assert_eq!(corpus.df, [1]);
    }

    #[test]
    fn best_line_has_all_terms() {
        let q = Query::new("read config");
        let text = "fn main() {\n    let x = read();\n    let cfg = readConfig(path);\n    config.apply();\n}";
        let lines = best_lines(&q, text, &[1.0, 1.0], &P, 2);
        assert_eq!(lines[0].0, 3);
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn weak_lines_fall_under_the_floor() {
        let q = Query::new("alpha beta gamma");
        let text = "fn alpha_beta_gamma() {\n    // gamma, and some other words to pad this out\n}";
        let lines = best_lines(&q, text, &[1.0, 1.0, 1.0], &P, 3);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].0, 1);
    }

    #[test]
    fn a_short_line_does_not_win_by_brevity_alone() {
        // "registry. *)" has one term in one word; line 1 has both terms
        let q = Query::new("plugin registry");
        let text =
            "commands from the registry via plugin list, without running plugins\nregistry. *)";
        let lines = best_lines(&q, text, &[1.0, 2.0], &P, 2);
        assert_eq!(lines[0].0, 1);
        // with the file-level b, brevity wins
        let full_b = Params { line_b: P.b, ..P };
        assert_eq!(best_lines(&q, text, &[1.0, 2.0], &full_b, 2)[0].0, 2);
    }

    #[test]
    fn best_lines_of_text_without_matches_is_empty() {
        let q = Query::new("absent");
        assert!(best_lines(&q, "some\ntext", &[1.0], &P, 3).is_empty());
        assert!(best_lines(&q, "", &[1.0], &P, 3).is_empty());
    }
}
