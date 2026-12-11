//! `nu_plugin_sieve`: ranked search over code and docs, for agents.
//!
//! ```nu
//! sieve 'queue priority'              # the 5 best files under the current directory
//! sieve readConfig src -n 3 -l 1      # 3 files under src/, 1 line each
//! sieve 'trail camera scoring' -t md  # Markdown only
//! sieve 'session resume' --table      # structured, for pipelines
//! ```
//!
//! An agent searching with grep gets every matching line in file order and
//! pays for each in tokens. `sieve` returns the few files most likely to
//! answer, ranked by BM25F, each with its best lines, as text ready to read.
//!
//! The plugin is a narrow capability: it reads files under one directory and
//! nothing else. No network, no other programs, no writes. See `walk` for
//! what it refuses to read.

use std::path::Path;

use nu_plugin::{EngineInterface, EvaluatedCall, Plugin, SimplePluginCommand};
use nu_protocol::{
    Category, Example, LabeledError, Signature, Span, SyntaxShape, Type, Value, record,
};
use rayon::prelude::*;

pub mod format;
pub mod ranking;
pub mod score;
pub mod snippet;
pub mod tokenize;
pub mod walk;

use format::{Types, is_generated};
pub use ranking::{Doc, Hit, Line, rank};
use ranking::{Ranker, fold_similar};
use score::Params;
use walk::{Filter, Limits};

// ── search, independent of nu ───────────────────────────────────────────────

/// What to return, how much to read, and what to skip.
#[derive(Debug, Clone)]
pub struct Options {
    pub top: usize,
    pub lines: usize,
    /// Longest line text returned, in characters; a longer line is cut to a
    /// window around its matches.
    pub max_line_chars: usize,
    pub params: Params,
    pub limits: Limits,
    pub filter: Filter,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            top: 5,
            lines: 3,
            max_line_chars: 160,
            params: Params::default(),
            limits: Limits::default(),
            filter: Filter::default(),
        }
    }
}

/// The result of a search: the top files, how many matched in all, and what
/// was skipped as data.
#[derive(Debug, Clone)]
pub struct Found {
    /// The best files, best first.
    pub hits: Vec<Hit>,
    /// Files that matched any query term, shown or not.
    pub matched: usize,
    /// Data files passed over by a default search, by kind.
    pub skipped: Vec<(String, usize)>,
}

impl Found {
    /// One line telling an agent how much it has seen, so it can stop or ask
    /// for more (`max_top` is the most `-n` allows; `max_paths`, if given, is
    /// the most it allows for paths alone):
    ///
    /// `5 of 1752 files matched; 1st scores 18.3, 5th scores 6.0; -n 50 for more`
    ///
    /// When nothing matched, it says which data files went unsearched, if
    /// any, since the answer may be in one of them.
    pub fn note(&self, max_top: usize, max_paths: Option<usize>) -> Option<String> {
        let (shown, matched) = (self.hits.len(), self.matched);
        if matched == 0 {
            return self.skipped_note();
        }
        let mut note = format!("{shown} of {matched} files matched");
        if let (Some(first), Some(last)) = (self.hits.first(), self.hits.last())
            && shown < matched
        {
            let (first, last) = (first.score, last.score);
            if shown == 1 {
                note += &format!("; 1st scores {first:.1}");
            } else {
                note += &format!(
                    "; 1st scores {first:.1}, {} scores {last:.1}",
                    ordinal(shown)
                );
            }
            if shown < max_top {
                note += &format!("; -n {} for more", matched.min(max_top));
            } else if let Some(paths) = max_paths {
                note += &format!(
                    "; {max_top} is the most with lines: -l 0 -n {} lists paths only, or narrow the query",
                    matched.min(paths)
                );
            } else {
                note += &format!(
                    "; {max_top} is the most per call, so narrow the query or search a subdirectory"
                );
            }
        }
        Some(note)
    }

    fn skipped_note(&self) -> Option<String> {
        let (first, _) = self.skipped.first()?;
        let kinds: Vec<String> = self
            .skipped
            .iter()
            .take(4)
            .map(|(kind, n)| format!("{n} {kind}"))
            .collect();
        let more = if self.skipped.len() > 4 { ", …" } else { "" };
        Some(format!(
            "no files matched; data files were not searched ({}{more}): -t {first} to search them",
            kinds.join(", ")
        ))
    }
}

/// `1st`, `2nd`, `3rd`, `4th`, … `11th`, `21st`.
fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// Search the files under `root` for `query`: the best `opts.top` files, each
/// with up to `opts.lines` best lines. Errors are messages for the caller.
pub fn search(root: &Path, query: &str, opts: &Options) -> Result<Found, String> {
    let root = walk::check_root(root)?;
    let ranker = Ranker::new(query, opts.params)
        .ok_or_else(|| format!("no searchable words in query {query:?}"))?;
    let walk = walk::files(&root, &opts.limits, &opts.filter)?;
    if walk.truncated {
        return Err(format!(
            "more than {} files under {}; search a subdirectory, or narrow with --type or --exclude",
            opts.limits.max_files,
            root.display()
        ));
    }
    let max = opts.limits.max_file_bytes;
    // pass one, on every core; `collect` keeps the walk's order
    let counted = walk
        .files
        .par_iter()
        .filter_map(|f| {
            let text = walk::read_text(&f.abs, max)?;
            (!is_generated(&text)).then(|| (f.rel.clone(), ranker.count(&f.rel, &text)))
        })
        .collect();
    // with lines, rank some spare files to stand in for copies that fold
    let spare = if opts.lines > 0 { 2 * opts.top } else { 0 };
    let ranked = ranker.rank(counted, opts.top + spare);
    // pass two: re-read only the top files to pick their lines (paths are
    // relative to the root, or to a file root's directory)
    let base = if root.is_file() {
        root.parent().unwrap_or(&root)
    } else {
        &root
    };
    let read = |rel: &str| walk::read_text(&base.join(rel), max);
    let hits = fold_similar(ranked.hits(read, opts.lines, opts.max_line_chars), opts.top);
    let mut skipped: Vec<(String, usize)> = walk.skipped.into_iter().collect();
    skipped.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(Found {
        hits,
        matched: ranked.matched,
        skipped,
    })
}

/// Hits as text for reading: each file's path and score, then its lines
/// indented as `N: text`, or `N (in name): text` when the line sits inside
/// a definition or a Markdown section, then any similar files.
///
/// ```text
/// lib/gate.ml 14.2
///   88 (in verdict): deny reason ...
/// ```
pub fn render(hits: &[Hit]) -> String {
    hits.iter()
        .map(|hit| {
            let head = format!("{} {:.1}", hit.path, hit.score);
            let lines = hit.lines.iter().map(|l| match &l.within {
                Some(within) => format!("\n  {} (in {within}): {}", l.number, l.text),
                None => format!("\n  {}: {}", l.number, l.text),
            });
            // a copy beside the file is named by its file name alone
            let dir = hit.path.rsplit_once('/').map_or("", |(d, _)| d);
            let similar = (!hit.similar.is_empty()).then(|| {
                let names: Vec<&str> = hit.similar.iter().map(|p| beside(p, dir)).collect();
                format!("\n  (similar lines in {})", names.join(", "))
            });
            std::iter::once(head)
                .chain(lines)
                .chain(similar)
                .collect::<String>()
                + "\n"
        })
        .collect()
}

/// `path`'s file name if it sits directly in `dir`, else all of `path`.
///
/// (A closure could not return a borrow of its argument here: closures have
/// no syntax to tie their output's lifetime to their input's. A function's
/// signature can.)
fn beside<'a>(path: &'a str, dir: &str) -> &'a str {
    match path.rsplit_once('/') {
        Some((d, name)) if d == dir => name,
        _ => path,
    }
}

// ── the nu plugin ───────────────────────────────────────────────────────────

/// The most files per call with lines, and with paths alone (`-l 0`, about
/// ten tokens a file, for listing every file that matches).
const MAX_TOP: i64 = 50;
const MAX_PATHS: i64 = 500;
const MAX_LINES: i64 = 20;

pub struct SievePlugin;

impl Plugin for SievePlugin {
    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").into()
    }

    fn commands(&self) -> Vec<Box<dyn nu_plugin::PluginCommand<Plugin = Self>>> {
        vec![Box::new(Sieve)]
    }
}

pub struct Sieve;

impl SimplePluginCommand for Sieve {
    type Plugin = SievePlugin;

    fn name(&self) -> &str {
        "sieve"
    }

    // op shows agents this line and nothing more, so it carries the usage.
    fn description(&self) -> &str {
        "Ranked search of code and docs, better than grep for finding where something is: \
         `sieve 'a few words or identifiers' [dir]` prints the 5 most relevant files with \
         their best lines (`-n` files, `-l` lines, `-t md,py` only these types, \
         `-x glob` skip). Quoted text and dotted names (\"already exists\", skraak.duckdb) \
         must match literally; `-l 0 -n 500` lists every matching path."
    }

    fn extra_description(&self) -> &str {
        "Files are ranked by BM25F: rare words count more than common ones, and \
         matches in the file path, a definition's name or a Markdown heading count \
         most. Compound names match their parts (readConfigURL matches 'read config'), \
         words match their inflections (denied matches deny), and function words \
         (the, of, how) are ignored. Double-quoted text and names joined by . :: or / \
         (os.path, std::fs) must appear literally, ignoring case, for a file to match. Each file comes with its best lines as \
         'N: text', a long line cut around its matches. Tests and vendored or \
         archived code rank lower unless the query mentions tests.\n\n\
         Skipped: dot-files, gitignored files, anything listed in a .sieveignore, \
         binary, generated and >1 MiB files, key-like names, and data (csv, tsv, \
         jsonl, log, html, xml, svg, lockfiles, minified) unless asked for with \
         --type. Refuses to search inside dot-directories. Read-only, no network.\n\n\
         One line on stderr says how many files matched beyond those shown."
    }

    fn signature(&self) -> Signature {
        let one_or_many = SyntaxShape::OneOf(vec![
            SyntaxShape::String,
            SyntaxShape::List(Box::new(SyntaxShape::String)),
        ]);
        Signature::build(self.name())
            .input_output_types(vec![
                (Type::Nothing, Type::String),
                (Type::Nothing, Type::table()),
            ])
            .required(
                "query",
                SyntaxShape::String,
                "Words or identifiers to look for.",
            )
            .optional(
                "path",
                SyntaxShape::Filepath,
                "Directory to search (default: current), or one file to find its best lines.",
            )
            .named(
                "top",
                SyntaxShape::Int,
                "Files to return, 1-50 (default 5); up to 500 with -l 0.",
                Some('n'),
            )
            .named(
                "lines",
                SyntaxShape::Int,
                "Best lines per file, 0-20 (default 3).",
                Some('l'),
            )
            .named(
                "type",
                one_or_many.clone(),
                "Only these file types: extensions ('md', 'rs,go') or groups ('code', 'docs'). \
                 Also brings back data types skipped by default ('csv').",
                Some('t'),
            )
            .named(
                "exclude",
                one_or_many,
                "Skip paths matching these gitignore-style globs ('attic', '*_test.go').",
                Some('x'),
            )
            .switch(
                "table",
                "Return table<path, score, lines: table<line, within, text>, similar: list<path>> instead of text.",
                None,
            )
            .category(Category::Custom("sieve".into()))
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![
            Example {
                example: "sieve 'queue priority'",
                description: "The five files most about queue priority, with their best lines",
                result: None,
            },
            Example {
                example: "sieve readConfig src -n 3 -l 1",
                description: "Three files under src/, one line each",
                result: None,
            },
            Example {
                example: "sieve 'trail camera scoring' -t md -x attic",
                description: "Markdown only, skipping any attic directory",
                result: None,
            },
            Example {
                example: "sieve 'retry backoff' lib/transport.ml -l 8",
                description: "The eight best lines of one file",
                result: None,
            },
            Example {
                example: "sieve 'session resume' -l 0 --table | get path",
                description: "Just the paths, as a list",
                result: None,
            },
        ]
    }

    fn run(
        &self,
        _plugin: &SievePlugin,
        engine: &EngineInterface,
        call: &EvaluatedCall,
        _input: &Value,
    ) -> Result<Value, LabeledError> {
        let span = call.head;
        let query: String = call.req(0)?;
        let lines = bounded(call, "lines", 3, 0, MAX_LINES)?;
        let max_top = if lines == 0 { MAX_PATHS } else { MAX_TOP };
        let opts = Options {
            top: bounded(call, "top", 5, 1, max_top)?,
            lines,
            filter: Filter {
                types: Types::parse(&strings(call, "type")?),
                exclude: strings(call, "exclude")?,
            },
            ..Options::default()
        };
        // nu's current directory is only needed for a relative or missing path
        let root = match call.opt::<String>(1)? {
            Some(p) if Path::new(&p).is_absolute() => p.into(),
            Some(p) => Path::new(&engine.get_current_dir()?).join(p),
            None => engine.get_current_dir()?.into(),
        };
        let found = search(&root, &query, &opts)
            .map_err(|msg| LabeledError::new(msg).with_label("sieve", span))?;
        // On stderr, so the result stays clean for pipelines while an agent
        // (whose tool returns stdout and stderr together) still sees it.
        let max_paths = (lines > 0).then_some(MAX_PATHS as usize);
        if let Some(note) = found.note(max_top as usize, max_paths) {
            eprintln!("sieve: {note}");
        }
        if call.has_flag("table")? {
            let with_lines = opts.lines > 0;
            let rows = found
                .hits
                .iter()
                .map(|h| hit_value(h, with_lines, span))
                .collect();
            Ok(Value::list(rows, span))
        } else {
            Ok(Value::string(render(&found.hits), span))
        }
    }
}

/// An integer flag's value, or `default`, checked against `lo..=hi`.
fn bounded(
    call: &EvaluatedCall,
    flag: &str,
    default: i64,
    lo: i64,
    hi: i64,
) -> Result<usize, LabeledError> {
    let n: i64 = call.get_flag(flag)?.unwrap_or(default);
    if !(lo..=hi).contains(&n) {
        let mut msg = format!("--{flag} must be {lo}-{hi}, got {n}");
        if flag == "top" && n > hi {
            msg += if hi == MAX_TOP {
                "; with -l 0 (paths only) up to 500, or narrow the query"
            } else {
                "; narrow the query or search a subdirectory"
            };
        }
        return Err(LabeledError::new(msg).with_label("out of range", call.head));
    }
    Ok(n as usize)
}

/// A flag given as one string or a list of strings, as a list (empty if
/// absent).
fn strings(call: &EvaluatedCall, flag: &str) -> Result<Vec<String>, LabeledError> {
    let Some(value) = call.get_flag::<Value>(flag)? else {
        return Ok(Vec::new());
    };
    match value {
        Value::List { vals, .. } => vals
            .into_iter()
            .map(|v| v.into_string().map_err(LabeledError::from))
            .collect(),
        v => Ok(vec![v.into_string()?]),
    }
}

/// A hit as a nu record: `{path, score, lines: [{line, within, text}],
/// similar: [path]}`, or
/// `{path, score}` when no lines were asked for (`-l 0`), so an empty column
/// costs no tokens.
fn hit_value(hit: &Hit, with_lines: bool, span: Span) -> Value {
    let mut rec = record! {
        "path" => Value::string(&hit.path, span),
        "score" => Value::float((hit.score * 100.0).round() / 100.0, span),
    };
    if with_lines {
        let lines = hit
            .lines
            .iter()
            .map(|l| {
                let within = l
                    .within
                    .as_ref()
                    .map_or(Value::nothing(span), |w| Value::string(w, span));
                Value::record(
                    record! {
                        "line" => Value::int(l.number as i64, span),
                        "within" => within,
                        "text" => Value::string(&l.text, span),
                    },
                    span,
                )
            })
            .collect();
        rec.push("lines", Value::list(lines, span));
        let similar = hit.similar.iter().map(|p| Value::string(p, span)).collect();
        rec.push("similar", Value::list(similar, span));
    }
    Value::record(rec, span)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(scores: &[f64], matched: usize) -> Found {
        let hits = scores
            .iter()
            .map(|&score| Hit {
                path: "f".into(),
                score,
                lines: vec![],
                similar: vec![],
            })
            .collect();
        Found {
            hits,
            matched,
            skipped: vec![],
        }
    }

    #[test]
    fn note_says_how_much_was_seen() {
        assert_eq!(found(&[], 0).note(50, None), None);
        assert_eq!(
            found(&[], 7).note(50, None).unwrap(),
            "0 of 7 files matched"
        );
        assert_eq!(
            found(&[9.0, 4.0, 1.0], 3).note(50, None).unwrap(),
            "3 of 3 files matched"
        );
        assert_eq!(
            found(&[18.34, 9.0, 8.0, 7.0, 6.04], 1752)
                .note(50, None)
                .unwrap(),
            "5 of 1752 files matched; 1st scores 18.3, 5th scores 6.0; -n 50 for more"
        );
        assert_eq!(
            found(&[18.34, 6.04], 12).note(50, None).unwrap(),
            "2 of 12 files matched; 1st scores 18.3, 2nd scores 6.0; -n 12 for more"
        );
        assert_eq!(
            found(&[5.0], 4).note(50, None).unwrap(),
            "1 of 4 files matched; 1st scores 5.0; -n 4 for more"
        );
        assert_eq!(
            found(&[5.0, 4.0], 9).note(2, None).unwrap(),
            "2 of 9 files matched; 1st scores 5.0, 2nd scores 4.0; 2 is the most per call, so narrow the query or search a subdirectory"
        );
        assert_eq!(
            found(&[5.0, 4.0], 900).note(2, Some(500)).unwrap(),
            "2 of 900 files matched; 1st scores 5.0, 2nd scores 4.0; 2 is the most with lines: -l 0 -n 500 lists paths only, or narrow the query"
        );
    }

    #[test]
    fn note_names_skipped_data_when_nothing_matched() {
        let mut f = found(&[], 0);
        f.skipped = vec![("csv".into(), 313), ("jsonl".into(), 91)];
        assert_eq!(
            f.note(50, None).unwrap(),
            "no files matched; data files were not searched (313 csv, 91 jsonl): -t csv to search them"
        );
    }

    #[test]
    fn ordinals() {
        let got: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 50].map(ordinal).into();
        assert_eq!(
            got,
            [
                "1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "50th"
            ]
        );
    }

    fn hit(path: &str, score: f64, lines: &[(usize, &str)]) -> Hit {
        Hit {
            path: path.into(),
            score,
            lines: lines
                .iter()
                .map(|&(number, text)| Line {
                    number,
                    text: text.into(),
                    score: 1.0,
                    within: None,
                })
                .collect(),
            similar: vec![],
        }
    }

    #[test]
    fn render_lists_files_and_lines() {
        let hits = [
            hit(
                "lib/gate.ml",
                14.23,
                &[(88, "let deny reason ="), (12, "(* deny *)")],
            ),
            hit("README.md", 3.0, &[]),
        ];
        assert_eq!(
            render(&hits),
            "lib/gate.ml 14.2\n  88: let deny reason =\n  12: (* deny *)\nREADME.md 3.0\n"
        );
        assert_eq!(render(&[]), "");
    }

    #[test]
    fn render_lists_similar_files() {
        let mut first = hit("train.jl", 9.0, &[(13, "blob = take!(buf)")]);
        first.similar = vec!["attic/train_v2.jl".into(), "runs/s2.jl".into()];
        assert_eq!(
            render(&[first]),
            "train.jl 9.0\n  13: blob = take!(buf)\n  (similar lines in attic/train_v2.jl, runs/s2.jl)\n"
        );
        // beside the file, by name alone
        let mut first = hit("prov/calls_s1.md", 9.0, &[(5, "accuracy 78%")]);
        first.similar = vec!["prov/calls_s2.md".into(), "other/calls_s3.md".into()];
        assert!(render(&[first]).contains("(similar lines in calls_s2.md, other/calls_s3.md)"));
    }
}
