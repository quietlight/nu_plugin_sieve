//! BM25F scoring over three fields: a file's path, its titles (definition
//! names, Markdown headings) and its body.
//!
//! Plain BM25 scores a document `d` for query terms `t`:
//!
//! ```text
//! score(d) = Σ_t idf(t) · tf·(k1+1) / (tf + k1·(1 − b + b·len(d)/avg_len))
//! idf(t)   = ln(1 + (N − df(t) + 0.5) / (df(t) + 0.5))
//! ```
//!
//! `tf` saturates (500 mentions are not 100× better than 5), `b` favours
//! short documents, `idf` favours rare terms.
//!
//! BM25F (Robertson & Zaragoza, "The Probabilistic Relevance Framework")
//! first folds the fields into one pseudo-frequency, normalising each field
//! by its *own* length, then saturates once:
//!
//! ```text
//! tf'(t, d) = Σ_f weight_f · tf_f(t, d) / (1 − b_f + b_f·len_f(d)/avg_len_f)
//! score(d)  = Σ_t idf(t) · tf'·(k1+1) / (tf' + k1)
//! ```
//!
//! So a long design document whose path or heading names the query is not
//! penalised for its body's length, and a match in the path or a definition
//! counts several times a match in the body without breaking saturation the
//! way summing per-field scores would. Sourcegraph's "Keeping it boring (and
//! relevant) with BM25F" makes the case for code search.
//!
//! Scoring runs twice: over whole files to rank them, then over each line of
//! a top file (line length standing in for file length) to pick the lines to
//! show.

use std::borrow::Cow;

use crate::format::{Format, LineInfo, TitleKind, read_lines};
use crate::tokenize::{stem, tokens, word_tokens, words};

/// The fields of a document, in the order of `Counts`' arrays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Path = 0,
    Title = 1,
    Body = 2,
}

pub const FIELDS: usize = 3;

/// How much one field counts, and how much its length matters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldParams {
    /// A match here counts `weight` body matches.
    pub weight: f64,
    /// Length normalisation, 0 (none) to 1 (full).
    pub b: f64,
}

impl FieldParams {
    pub const fn new(weight: f64, b: f64) -> Self {
        FieldParams { weight, b }
    }
}

/// BM25F knobs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    pub k1: f64,
    /// Indexed by `Field`.
    pub fields: [FieldParams; FIELDS],
    /// Length normalisation of a line's body when choosing lines. Lower than
    /// the file's: with full normalisation, a two-word line like
    /// `registry. *)` beats a line naming every query term just by being
    /// short.
    pub line_b: f64,
    /// Lines scoring under this fraction of their file's best line are not
    /// shown, so a file with one strong line does not pad out with weak ones.
    pub line_floor: f64,
    /// Score multiplier for tests and vendored or archived code (see
    /// `ranking::is_secondary_path`), unless the query is about tests.
    pub secondary_weight: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            k1: 1.2,
            // Path and titles count three body matches each. The ranking is
            // not sensitive to the exact weights; what matters is that each
            // field is normalised by its own length. Titles are normalised
            // only lightly, so a file of fifty definitions is not penalised
            // for the fifty when one of them is the answer.
            fields: [
                FieldParams::new(3.0, 0.5),  // path
                FieldParams::new(3.0, 0.25), // titles
                FieldParams::new(1.0, 0.75), // body
            ],
            line_b: 0.3,
            line_floor: 0.5,
            secondary_weight: 0.5,
        }
    }
}

/// The commonest function words, dropped from a query that has other words:
/// in "where is the session resumed" only `session` and `resumed` carry
/// meaning, and the rest would match nearly every line of prose. Rarer ones
/// (`onto`, `must`) are left to idf: when they match, they often match the
/// very phrase being looked for. Words that often name things
/// in code (`each`, `all`, `not`, `match`, `find`) are kept; `where` is
/// dropped, as agents ask "where is ..." far more than they search for nu's
/// or SQL's `where`.
const STOPWORDS: &[&str] = &[
    "a",
    "an",
    "the",
    "of",
    "to",
    "in",
    "on",
    "at",
    "by",
    "for",
    "from",
    "with",
    "as",
    "and",
    "or",
    "is",
    "are",
    "was",
    "were",
    "be",
    "been",
    "do",
    "does",
    "how",
    "what",
    "when",
    "which",
    "who",
    "why",
    "that",
    "this",
    "these",
    "those",
    "it",
    "its",
    "there",
    "should",
    "would",
    "could",
    "can",
    "will",
    "i",
    "we",
    "you",
    "they",
    "my",
    "our",
    "your",
    "their",
    "where",
    "implemented",
];

/// The distinct tokens of a query, in order, without stopwords (unless it is
/// all stopwords), each with a weight.
///
/// Each query word carries the weight of one word in all. A plain word is a
/// term of weight 1. A compound one (`env_vars`, `OsString`) is several terms:
/// the whole identifier, weighted ½, and its parts, sharing the other ½.
/// Without this, a line that repeats `env_vars` would match three terms
/// (`env_vars`, `env`, `var`) and beat a line that says "environment
/// variables to strings", which matches three of the other query words.
///
/// A query may also hold literal phrases, which a file must contain (in its
/// text or path, ignoring case) to match at all: double-quoted text
/// (`"already exists"`), and names joined by `.`, `::` or `/`
/// (`skraak.duckdb`, `std::fs`, `exp61/PLAN.md`), which are nearly always
/// meant literally. Their words are terms as well, so ranking is unchanged;
/// the phrases only decide which files are in.
#[derive(Debug, Clone)]
pub struct Query {
    pub terms: Vec<String>,
    /// Indexed like `terms`.
    pub weights: Vec<f64>,
    /// Lowercased literal strings every matching file contains.
    pub phrases: Vec<String>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let is_stop = |w: &&str| STOPWORDS.contains(&w.to_lowercase().as_str());
        let kept: Vec<&str> = words(text).filter(|w| !is_stop(w)).collect();
        let kept = if kept.is_empty() {
            words(text).collect()
        } else {
            kept
        };
        let weighted = kept.into_iter().flat_map(|word| {
            let tokens: Vec<String> = word_tokens(word).map(Cow::into_owned).collect();
            let parts = tokens.len() - 1;
            tokens
                .into_iter()
                .enumerate()
                .map(move |(i, t)| match (parts, i) {
                    (0, _) => (t, 1.0),
                    (_, 0) => (t, 0.5),
                    _ => (t, 0.5 / parts as f64),
                })
        });
        let (terms, weights) = weighted.fold((Vec::new(), Vec::new()), merge_term);
        // other spellings (`env` for `environment`) join at half weight
        let spelled: Vec<(String, f64)> = terms
            .iter()
            .zip(&weights)
            .flat_map(|(t, &w)| {
                spellings(t)
                    .into_iter()
                    .map(move |a| (a, w * SPELLING_WEIGHT))
            })
            .collect();
        let (terms, weights) = spelled.into_iter().fold((terms, weights), merge_term);
        Query {
            terms,
            weights,
            phrases: phrases(text),
        }
    }

    /// Whether every phrase occurs in one of `texts`, ignoring case. True
    /// when there are no phrases.
    pub fn phrases_in(&self, texts: &[&str]) -> bool {
        if self.phrases.is_empty() {
            return true;
        }
        let lower: Vec<String> = texts.iter().map(|t| t.to_lowercase()).collect();
        self.phrases
            .iter()
            .all(|p| lower.iter().any(|t| t.contains(p.as_str())))
    }

    /// The weight of each term in a score: its idf times its query weight.
    pub fn term_weights(&self, idf: &[f64]) -> Vec<f64> {
        idf.iter().zip(&self.weights).map(|(i, w)| i * w).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// The index of `token` among the terms. A linear scan: queries have a
    /// handful of terms, and this beats hashing every token of every file.
    pub fn index(&self, token: &str) -> Option<usize> {
        self.terms.iter().position(|t| t == token)
    }

    /// Whether the query is about tests, so tests should not be demoted.
    pub fn about_tests(&self) -> bool {
        self.terms.iter().any(|t| t == "test" || t == "spec")
    }
}

/// Add a weighted term to `(terms, weights)`, summing the weights of a
/// repeated term; first-seen order is kept. A step for `fold`.
fn merge_term(
    (mut terms, mut weights): (Vec<String>, Vec<f64>),
    (t, w): (String, f64),
) -> (Vec<String>, Vec<f64>) {
    match terms.iter().position(|x| *x == t) {
        Some(i) => weights[i] += w,
        None => {
            terms.push(t);
            weights.push(w);
        }
    }
    (terms, weights)
}

/// How much another spelling of a query word weighs, against the word.
const SPELLING_WEIGHT: f64 = 0.5;

/// Abbreviations common in code, each group spelling one idea. Code says
/// `env`, `cfg` and `repo` where questions say "environment",
/// "configuration" and "repository", and BM25 cannot see they are the same.
/// A query word brings the other spellings in its group as extra terms at
/// half its weight, each with its own idf: `env` counts for much in a repo
/// where it is rare and for little where it is everywhere, and the word
/// asked for keeps its own weight.
///
/// Left out on purpose: abbreviations that are also keywords or everywhere
/// in some language or path (`fn`, `err`, `ctx`, `len`, `val`, `fmt`,
/// `src`, `lib`, `sig`), which would match nearly every line.
const ABBREVIATIONS: &[&[&str]] = &[
    &["env", "environment", "environ"],
    &["var", "variable"],
    &["config", "configuration", "cfg", "conf"],
    &["db", "database"],
    &["dir", "directory"],
    &["msg", "message"],
    &["arg", "argument"],
    &["param", "parameter"],
    &["init", "initialize", "initialise", "initialization"],
    &["num", "number"],
    &["cmd", "command"],
    &["exec", "execute"],
    &["repo", "repository"],
    &["doc", "document", "documentation"],
    &["info", "information"],
    &["spec", "specification"],
    &["req", "request"],
    &["resp", "response"],
    &["tmp", "temporary"],
    &["auth", "authentication", "authenticate"],
    &["addr", "address"],
    &["buf", "buffer"],
    &["char", "character"],
    &["col", "column"],
    &["idx", "index"],
    &["pkg", "package"],
    &["util", "utility"],
    &["prev", "previous"],
    &["ptr", "pointer"],
    &["img", "image"],
    &["pos", "position"],
    &["seq", "sequence"],
    &["opt", "option"],
    &["attr", "attribute"],
    &["desc", "description"],
    &["dest", "destination"],
    &["dict", "dictionary"],
    &["eval", "evaluate", "evaluation"],
    &["max", "maximum"],
    &["min", "minimum"],
    &["proc", "process"],
    &["stats", "statistics"],
    &["calc", "calculate", "calculation"],
    &["del", "delete"],
    &["dup", "duplicate"],
    &["mem", "memory"],
    &["obj", "object"],
    &["perm", "permission"],
    &["sep", "separator"],
    &["ext", "extension"],
    &["tx", "transaction"],
];

/// The other spellings of a (stemmed) term, stemmed, from `ABBREVIATIONS`.
fn spellings(term: &str) -> Vec<String> {
    let stemmed = |w: &&str| stem(w).into_owned();
    ABBREVIATIONS
        .iter()
        .map(|group| group.iter().map(stemmed).collect::<Vec<_>>())
        .filter(|group| group.iter().any(|w| w == term))
        .flatten()
        .filter(|w| w != term)
        .collect()
}

/// The literal phrases of a query (see `Query`), lowercased: its
/// double-quoted parts, then its words joined by `.`, `::` or `/`.
fn phrases(text: &str) -> Vec<String> {
    let quoted = text.split('"').skip(1).step_by(2).map(str::trim);
    let joined = text
        .split('"')
        .step_by(2)
        .flat_map(str::split_whitespace)
        .map(|w| w.trim_matches(|c: char| !(c.is_alphanumeric() || c == '_')))
        .filter(|w| is_joined_name(w));
    quoted
        .chain(joined)
        .filter(|p| !p.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// `a.b`, `a::b`, `a/b`: a separator with a word character on each side.
fn is_joined_name(word: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let chars: Vec<char> = word.chars().collect();
    chars
        .windows(3)
        .any(|w| is_word(w[0]) && matches!(w[1], '.' | '/') && is_word(w[2]))
        || word.contains("::")
}

/// A document's length in tokens and its frequency of each query term, per
/// field. Only query terms are counted: that is all scoring needs, so memory
/// stays small however big the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Counts {
    pub len: [f64; FIELDS],
    /// Indexed like `Query::terms`, then by `Field`.
    pub tf: Vec<[f64; FIELDS]>,
    /// Whether the document holds the query's phrases (true if it has none).
    pub phrases: bool,
}

impl Counts {
    pub fn new(query: &Query) -> Self {
        Counts {
            len: [0.0; FIELDS],
            tf: vec![[0.0; FIELDS]; query.terms.len()],
            phrases: true,
        }
    }

    /// Whether the document matches: it holds the query's phrases, and some
    /// query term occurs in some field.
    pub fn matched(&self) -> bool {
        self.phrases && self.tf.iter().flatten().any(|&f| f > 0.0)
    }

    /// How many distinct query terms occur.
    pub fn coverage(&self) -> usize {
        self.tf
            .iter()
            .filter(|t| t.iter().any(|&f| f > 0.0))
            .count()
    }

    /// Count the tokens of `text` into `field`.
    pub fn add(&mut self, query: &Query, field: Field, text: &str) {
        let f = field as usize;
        for t in tokens(text) {
            self.len[f] += 1.0;
            if let Some(i) = query.index(&t) {
                self.tf[i][f] += 1.0;
            }
        }
    }
}

impl Counts {
    /// Count a line as body, and its title (if any) as title.
    fn add_line(&mut self, query: &Query, line: &LineInfo) {
        self.add(query, Field::Body, line.text);
        if let Some(title) = line.title {
            self.add(query, Field::Title, title.text);
        }
    }
}

/// Counts for a whole file: its path, and every line as body, with title
/// lines (as `format` finds them) counted again as titles.
pub fn count_file(query: &Query, path: &str, text: &str, format: Format) -> Counts {
    let mut c = Counts::new(query);
    c.add(query, Field::Path, path);
    for line in read_lines(format, text) {
        c.add_line(query, &line);
    }
    c.phrases = query.phrases_in(&[path, text]);
    c
}

/// Collection statistics: document count, total length of each field, and
/// document frequency of each query term. Every document is added, matching
/// or not, since `N` and the average lengths describe the whole collection.
#[derive(Debug, Clone, PartialEq)]
pub struct Corpus {
    pub docs: usize,
    pub total_len: [f64; FIELDS],
    pub df: Vec<usize>,
}

impl Corpus {
    pub fn new(query: &Query) -> Self {
        Corpus {
            docs: 0,
            total_len: [0.0; FIELDS],
            df: vec![0; query.terms.len()],
        }
    }

    /// This corpus with one more document. By value, so a corpus can be
    /// built with `fold`.
    pub fn with_doc(mut self, c: &Counts) -> Self {
        self.docs += 1;
        for (total, len) in self.total_len.iter_mut().zip(c.len) {
            *total += len;
        }
        for (df, tf) in self.df.iter_mut().zip(&c.tf) {
            if tf.iter().any(|&f| f > 0.0) {
                *df += 1;
            }
        }
        self
    }

    /// The average length of each field (0 for an empty corpus).
    pub fn avg_len(&self) -> [f64; FIELDS] {
        let n = self.docs.max(1) as f64;
        self.total_len.map(|t| t / n)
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

/// Statistics over the lines of one text, each line a document: for idf
/// when a single file is searched, where a corpus of one file would weigh
/// every term alike.
pub fn line_corpus(query: &Query, text: &str, format: Format) -> Corpus {
    read_lines(format, text)
        .map(|line| {
            let mut c = Counts::new(query);
            c.add_line(query, &line);
            c
        })
        .fold(Corpus::new(query), |corpus, c| corpus.with_doc(&c))
}

/// The BM25F score of `c` given each term's weight (its idf, times its
/// weight in the query: `Query::term_weights`) and the collection's average
/// field lengths.
pub fn bm25f(c: &Counts, weights: &[f64], avg_len: &[f64; FIELDS], params: &Params) -> f64 {
    // each field's length normalisation: 1 at average length
    let norm: [f64; FIELDS] = std::array::from_fn(|f| {
        let FieldParams { b, .. } = params.fields[f];
        let ratio = if avg_len[f] > 0.0 {
            c.len[f] / avg_len[f]
        } else {
            1.0
        };
        1.0 - b + b * ratio
    });
    let k1 = params.k1;
    c.tf.iter()
        .zip(weights)
        .map(|(tf, &weight)| {
            let pseudo: f64 = (0..FIELDS)
                .map(|f| params.fields[f].weight * tf[f] / norm[f])
                .sum();
            weight * pseudo * (k1 + 1.0) / (pseudo + k1)
        })
        .sum()
}

/// A line chosen to show: its number (from 1), score, and the definition
/// or section it sits in.
#[derive(Debug, Clone, PartialEq)]
pub struct LineScore<'a> {
    pub number: usize,
    pub score: f64,
    pub within: Option<&'a str>,
}

/// How much an import line counts when choosing lines: `use std::ffi::OsString`
/// names the query's words without saying anything about them.
const IMPORT_WEIGHT: f64 = 0.5;

/// How much a line without the query's phrases counts, when it has some.
const NO_PHRASE_WEIGHT: f64 = 0.5;

/// The `n` best-scoring lines of `text`, best first (ties: earlier line
/// first). Each line is a small document: its body normalised with `line_b`
/// against this file's average non-blank line, plus its title if it has one
/// (a heading, a definition). `weights` come from the file-level corpus.
///
/// Skipped: lines without a query term, lines under `line_floor` × the best
/// line, and lines that repeat a better line but for their digits (table
/// rows, repeated calls).
pub fn best_lines<'a>(
    query: &Query,
    text: &'a str,
    format: Format,
    weights: &[f64],
    params: &Params,
    n: usize,
) -> Vec<LineScore<'a>> {
    let lines: Vec<LineInfo> = read_lines(format, text).collect();
    let counts: Vec<Counts> = lines
        .iter()
        .map(|line| {
            let mut c = Counts::new(query);
            c.add_line(query, line);
            c
        })
        .collect();
    let body = Field::Body as usize;
    let nonblank: Vec<f64> = counts
        .iter()
        .map(|c| c.len[body])
        .filter(|&l| l > 0.0)
        .collect();
    if nonblank.is_empty() {
        return Vec::new();
    }
    let avg_line = nonblank.iter().sum::<f64>() / nonblank.len() as f64;
    // the same weights, but only the body is length-normalised, gently
    let mut line_params = *params;
    for (f, fp) in line_params.fields.iter_mut().enumerate() {
        fp.b = if f == body { params.line_b } else { 0.0 };
    }
    let avg = [1.0, 1.0, avg_line];
    let mut scored: Vec<(usize, f64)> = counts
        .iter()
        .enumerate()
        .filter(|(_, c)| c.matched())
        .map(|(i, c)| {
            let import = if lines[i].import { IMPORT_WEIGHT } else { 1.0 };
            let phrases = if query.phrases_in(&[lines[i].text]) {
                1.0
            } else {
                NO_PHRASE_WEIGHT
            };
            (i, import * phrases * bm25f(c, weights, &avg, &line_params))
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let best = scored.first().map_or(0.0, |&(_, s)| s);
    let mut seen = std::collections::HashSet::new();
    scored
        .into_iter()
        .filter(|&(_, s)| s >= params.line_floor * best)
        .filter(|&(i, _)| seen.insert(sameness(lines[i].text)))
        .take(n)
        .map(|(i, score)| {
            let line = &lines[i];
            // a heading is its own section
            let is_heading = line.title.is_some_and(|t| t.kind == TitleKind::Heading);
            LineScore {
                number: i + 1,
                score,
                within: line.within.filter(|_| !is_heading),
            }
        })
        .collect()
}

/// What two lines must share to count as the same: their words, ignoring
/// digits and case (`| kiwi | 12 | 0% |` and `| kiwi | 3 | 100% |`).
pub fn sameness(line: &str) -> String {
    let letters: String = line.chars().filter(|c| !c.is_ascii_digit()).collect();
    words(&letters)
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> Params {
        Params::default()
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn body(len: f64, tf: f64) -> Counts {
        Counts {
            len: [0.0, 0.0, len],
            tf: vec![[0.0, 0.0, tf]],
            phrases: true,
        }
    }

    #[test]
    fn query_terms_are_distinct_and_ordered() {
        assert_eq!(
            Query::new("read readQueue read").terms,
            ["read", "readqueu", "queu"]
        );
    }

    #[test]
    fn stopwords_leave_the_meaning() {
        assert_eq!(
            Query::new("where is the session resumed").terms,
            ["sess", "resum"]
        );
        // a query of nothing but stopwords is kept whole
        assert_eq!(Query::new("to be or").terms, ["to", "be", "or"]);
        // identifiers are never stopwords, even when made of them
        assert_eq!(Query::new("is_empty").terms, ["is_empty", "is", "empty"]);
    }

    #[test]
    fn a_compound_word_weighs_one_word() {
        let q = Query::new("OsString path");
        assert_eq!(q.terms, ["osstr", "os", "str", "path"]); // stemmed
        assert_eq!(q.weights, [0.5, 0.25, 0.25, 1.0]);
        // a word that is also a part gathers both weights
        let q = Query::new("read readQueue");
        assert_eq!(q.terms, ["read", "readqueu", "queu"]); // stemmed
        assert_eq!(q.weights, [1.25, 0.5, 0.25]);
    }

    #[test]
    fn imports_and_repeats_make_poor_lines() {
        let q = Query::new("OsString env");
        let text = "use std::ffi::{OsStr, OsString};\nfn env_os(e: &Env) -> OsString {\n    let x = 1; // env 12\n    let x = 2; // env 345\n}";
        let all = Params {
            line_floor: 0.0,
            ..p()
        };
        let got: Vec<usize> = best_lines(&q, text, Format::Code, &[1.0, 1.0, 1.0, 1.0], &all, 3)
            .iter()
            .map(|l| l.number)
            .collect();
        assert_eq!(got, [2, 1, 3]);
    }

    #[test]
    fn lines_know_where_they_are() {
        let q = Query::new("needle");
        let text = "# Notes\n## Where\nthe needle is here\n";
        let lines = best_lines(&q, text, Format::Markdown, &[1.0], &p(), 1);
        assert_eq!(lines[0].within, Some("Where"));
        let code = "fn find() {\n    needle();\n}";
        let lines = best_lines(&q, code, Format::Code, &[1.0], &p(), 1);
        assert_eq!(lines[0].within, Some("find"));
    }

    #[test]
    fn abbreviations_join_at_half_weight() {
        let q = Query::new("environment variables");
        assert_eq!(q.terms, ["environment", "variabl", "env", "environ", "var"]);
        assert_eq!(q.weights, [1.0, 1.0, 0.5, 0.5, 0.5]);
        let c = count_file(&q, "crates/env.rs", "let vars = 1;", Format::Code);
        assert!(c.matched());
    }

    #[test]
    fn phrases_are_quoted_or_joined_names() {
        let q = Query::new(r#"write to skraak.duckdb "Already Exists" std::fs e-mail .data"#);
        assert_eq!(q.phrases, ["already exists", "skraak.duckdb", "std::fs"]);
        assert!(Query::new("trail-camera field scoring").phrases.is_empty());
    }

    #[test]
    fn a_file_without_the_phrase_does_not_match() {
        let q = Query::new("skraak.duckdb");
        assert!(count_file(&q, "a.py", "con = connect('SKRAAK.duckdb')", Format::Code).matched());
        assert!(!count_file(&q, "b.py", "skraak writes duckdb files", Format::Code).matched());
        assert!(count_file(&q, "skraak.duckdb.md", "notes on duckdb", Format::Markdown).matched());
    }

    #[test]
    fn a_line_corpus_counts_lines() {
        let q = Query::new("rare common");
        let corpus = line_corpus(&q, "common\ncommon rare\ncommon\n", Format::Text);
        assert_eq!(corpus.docs, 3);
        assert_eq!(corpus.df, [1, 3]);
    }

    #[test]
    fn idf_by_hand() {
        // N = 2, df = 1: ln(1 + 1.5/1.5) = ln 2
        let q = Query::new("tar");
        let corpus = [
            count_file(&q, "", "extract tar", Format::Text),
            count_file(&q, "", "nothing here", Format::Text),
        ]
        .iter()
        .fold(Corpus::new(&q), Corpus::with_doc);
        assert!(close(corpus.idf()[0], 2f64.ln()));
    }

    #[test]
    fn bm25_by_hand() {
        // body tf = 1 at average length: tf·(k1+1)/(tf+k1) = 2.2/2.2 = 1, so score = idf
        let avg = [1.0, 1.0, 10.0];
        assert!(close(
            bm25f(&body(10.0, 1.0), &[2f64.ln()], &avg, &p()),
            2f64.ln()
        ));
    }

    #[test]
    fn term_frequency_saturates() {
        let avg = [1.0, 1.0, 10.0];
        let s = |tf| bm25f(&body(10.0, tf), &[1.0], &avg, &p());
        assert!(s(5.0) > s(1.0));
        assert!(s(500.0) < 100.0 * s(5.0));
        assert!(s(500.0) < (p().k1 + 1.0)); // the ceiling is idf·(k1+1)
    }

    #[test]
    fn shorter_document_wins_on_equal_tf() {
        let avg = [1.0, 1.0, 10.0];
        let short = bm25f(&body(5.0, 1.0), &[1.0], &avg, &p());
        let long = bm25f(&body(50.0, 1.0), &[1.0], &avg, &p());
        assert!(short > long);
    }

    #[test]
    fn path_matches_survive_a_long_body() {
        // the same path match, in a short and a 10× longer file: the body's
        // length does not dilute the path field
        let q = Query::new("experiments");
        let short = count_file(&q, "EXPERIMENTS.md", "x y", Format::Markdown);
        let long = count_file(&q, "EXPERIMENTS.md", &"x y ".repeat(10), Format::Markdown);
        let avg = [1.0, 1.0, 4.0];
        let (s, l) = (
            bm25f(&short, &[1.0], &avg, &p()),
            bm25f(&long, &[1.0], &avg, &p()),
        );
        assert!(close(s, l), "{s} vs {l}");
    }

    #[test]
    fn fields_are_counted_apart() {
        let q = Query::new("changelog");
        let c = count_file(
            &q,
            "client/vscode/CHANGELOG.md",
            "# Changelog\nrelease notes",
            Format::Markdown,
        );
        assert_eq!(c.tf, [[1.0, 1.0, 1.0]]);
        assert_eq!(c.len, [4.0, 1.0, 3.0]); // client vscode changelog md | changelog | changelog release notes
    }

    #[test]
    fn definition_names_are_titles() {
        let q = Query::new("extract tar");
        let def = count_file(&q, "", "pub fn ExtractTar(r: Reader) {", Format::Code);
        let call = count_file(&q, "", "    ExtractTar(r)", Format::Code);
        assert_eq!(def.tf, [[0.0, 1.0, 1.0]; 2]);
        assert_eq!(call.tf, [[0.0, 0.0, 1.0]; 2]);
    }

    #[test]
    fn unmatched_files_still_shape_the_corpus() {
        let q = Query::new("zebra");
        let corpus = [
            count_file(&q, "", "a zebra", Format::Text),
            count_file(&q, "", "one two three four five", Format::Text),
        ]
        .iter()
        .fold(Corpus::new(&q), Corpus::with_doc);
        assert_eq!(corpus.docs, 2);
        assert_eq!(corpus.df, [1]);
    }

    #[test]
    fn best_line_has_all_terms() {
        let q = Query::new("read config");
        let text = "fn main() {\n    let x = read();\n    let cfg = readConfig(path);\n    config.apply();\n}";
        let all = Params {
            line_floor: 0.0,
            ..p()
        };
        let lines = best_lines(&q, text, Format::Code, &[1.0, 1.0], &all, 2);
        assert_eq!(lines[0].number, 3);
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn headings_are_good_lines() {
        let q = Query::new("kaipo schedule");
        let text = "# Kaipo schedule\n\nThe schedule for kaipo is set out below, with the reasons for each block.";
        let lines = best_lines(&q, text, Format::Markdown, &[1.0, 1.0], &p(), 2);
        assert_eq!(lines[0].number, 1);
    }

    #[test]
    fn weak_lines_fall_under_the_floor() {
        let q = Query::new("alpha beta gamma");
        let text = "fn alpha_beta_gamma() {\n    // gamma, and some other words to pad this out\n}";
        let lines = best_lines(&q, text, Format::Code, &[1.0, 1.0, 1.0], &p(), 3);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].number, 1);
    }

    #[test]
    fn a_short_line_does_not_win_by_brevity_alone() {
        // "registry. *)" has one term in one word; line 1 has both terms
        let q = Query::new("plugin registry");
        let text =
            "commands from the registry via plugin list, without running plugins\nregistry. *)";
        let lines = best_lines(&q, text, Format::Text, &[1.0, 2.0], &p(), 2);
        assert_eq!(lines[0].number, 1);
        // with the file-level b, brevity wins
        let full_b = Params {
            line_b: 0.75,
            ..p()
        };
        assert_eq!(
            best_lines(&q, text, Format::Text, &[1.0, 2.0], &full_b, 2)[0].number,
            2
        );
    }

    #[test]
    fn best_lines_of_text_without_matches_is_empty() {
        let q = Query::new("absent");
        assert!(best_lines(&q, "some\ntext", Format::Text, &[1.0], &p(), 3).is_empty());
        assert!(best_lines(&q, "", Format::Text, &[1.0], &p(), 3).is_empty());
    }
}
