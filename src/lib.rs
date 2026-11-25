//! `nu_plugin_sieve`: ranked code search for agents.
//!
//! ```nu
//! sieve 'queue priority'            # top 5 files under the current directory
//! sieve readConfig src -n 3 -l 2    # 3 files under src/, 2 lines each
//! ```
//!
//! An agent searching with grep gets every matching line in file order and
//! pays for each in tokens. `sieve` returns the few files most likely to
//! answer, ranked by BM25F (`score`), each with its best lines.
//!
//! The plugin is a narrow capability: it reads files under one directory and
//! nothing else. No network, no other programs, no writes. See `walk` for
//! what it refuses to read.

use std::path::Path;

use nu_plugin::{EngineInterface, EvaluatedCall, Plugin, SimplePluginCommand};
use nu_protocol::{
    Category, Example, LabeledError, Signature, Span, SyntaxShape, Type, Value, record,
};

pub mod ranking;
pub mod score;
pub mod tokenize;
pub mod walk;

use ranking::Ranker;
pub use ranking::{Doc, Hit, Line, rank};
use score::Params;
use walk::Limits;

// ── search, independent of nu ───────────────────────────────────────────────

/// What to return and how much to read.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub top: usize,
    pub lines: usize,
    pub params: Params,
    pub limits: Limits,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            top: 5,
            lines: 3,
            params: Params::default(),
            limits: Limits::default(),
        }
    }
}

/// The result of a search: the top files and how many matched in all.
#[derive(Debug, Clone)]
pub struct Found {
    /// The best files, best first.
    pub hits: Vec<Hit>,
    /// Files that matched any query term, shown or not.
    pub matched: usize,
}

impl Found {
    /// One line telling an agent how much it has seen, so it can stop or ask
    /// for more (`max_top` is the most `-n` allows):
    ///
    /// `5 of 1752 files matched; 1st scores 18.3, 5th scores 6.0; -n 50 for more`
    ///
    /// `None` when nothing matched: the empty table says so.
    pub fn note(&self, max_top: usize) -> Option<String> {
        let (shown, matched) = (self.hits.len(), self.matched);
        if matched == 0 {
            return None;
        }
        let mut note = format!("{shown} of {matched} files matched");
        if shown < matched {
            let first = self.hits[0].score;
            let last = self.hits[shown - 1].score;
            if shown == 1 {
                note += &format!("; 1st scores {first:.1}");
            } else {
                note += &format!("; 1st scores {first:.1}, {} scores {last:.1}", ordinal(shown));
            }
            if shown < max_top {
                note += &format!("; -n {} for more", matched.min(max_top));
            } else {
                note += &format!("; {max_top} is the most per call, so narrow the query or search a subdirectory");
            }
        }
        Some(note)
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
    let mut ranker = Ranker::new(query, opts.params)
        .ok_or_else(|| format!("no searchable words in query {query:?}"))?;
    let walk = walk::files(&root, &opts.limits);
    if walk.truncated {
        return Err(format!(
            "more than {} files under {}; search a subdirectory",
            opts.limits.max_files,
            root.display()
        ));
    }
    let max = opts.limits.max_file_bytes;
    for f in &walk.files {
        if let Some(text) = walk::read_text(&f.abs, max) {
            ranker.add(&f.rel, &text);
        }
    }
    let ranked = ranker.finish(opts.top);
    let hits = ranked
        .files
        .iter()
        .map(|(rel, score)| {
            // pass two: re-read only the top files to pick their lines
            let text = walk::read_text(&root.join(rel), max).unwrap_or_default();
            Hit {
                path: rel.clone(),
                score: *score,
                lines: ranked.lines(&text, opts.lines),
            }
        })
        .collect();
    Ok(Found {
        hits,
        matched: ranked.matched,
    })
}

// ── the nu plugin ───────────────────────────────────────────────────────────

const MAX_TOP: i64 = 50;
const MAX_LINES: i64 = 20;
/// Longest line text returned, in characters; longer lines end in `…`.
const MAX_LINE_CHARS: usize = 160;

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

    fn description(&self) -> &str {
        "Ranked code search (BM25F): table<path, score, lines>; pipe to `to yaml` to read the lines."
    }

    fn extra_description(&self) -> &str {
        "Give the words or identifiers you are looking for ('queue priority', \
         'readConfig'). Files under the directory are ranked by BM25F: rare words \
         count more than common ones, short files more than long ones, and \
         matches in the file path or a definition's name count most. Each file \
         comes with its best lines as 'N: text'. Compound names match their \
         parts (readConfigURL matches 'read config'). Skips dot-files, gitignored, \
         binary and >1 MiB files and key-like names; refuses to search inside \
         dot-directories. Read-only, no network."
    }

    fn signature(&self) -> Signature {
        Signature::build(self.name())
            .input_output_type(Type::Nothing, Type::table())
            .required(
                "query",
                SyntaxShape::String,
                "Words or identifiers to look for.",
            )
            .optional(
                "path",
                SyntaxShape::Filepath,
                "Directory to search (default: current).",
            )
            .named(
                "top",
                SyntaxShape::Int,
                "Files to return, 1-50 (default 5).",
                Some('n'),
            )
            .named(
                "lines",
                SyntaxShape::Int,
                "Best lines per file, 0-20 (default 3).",
                Some('l'),
            )
            .category(Category::Custom("sieve".into()))
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![
            Example {
                example: "sieve 'queue priority' | to yaml",
                description: "The five files most about queue priority, with their best lines",
                result: None,
            },
            Example {
                example: "sieve readConfig src -n 3 -l 1",
                description: "Three files under src/, one line each",
                result: None,
            },
            Example {
                example: "sieve 'session resume' -l 0 | get path",
                description: "Just the paths",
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
        let opts = Options {
            top: bounded(call, "top", 5, 1, MAX_TOP)?,
            lines: bounded(call, "lines", 3, 0, MAX_LINES)?,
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
        // On stderr, so the result stays a plain table for pipelines while an
        // agent (whose tool returns stdout and stderr together) still sees it.
        if let Some(note) = found.note(MAX_TOP as usize) {
            eprintln!("sieve: {note}");
        }
        let with_lines = opts.lines > 0;
        Ok(Value::list(
            found
                .hits
                .iter()
                .map(|h| hit_value(h, with_lines, span))
                .collect(),
            span,
        ))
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
            msg += "; to see past the top 50, narrow the query or search a subdirectory";
        }
        return Err(LabeledError::new(msg).with_label("out of range", call.head));
    }
    Ok(n as usize)
}

/// A hit as a nu record: `{path, score, lines}`, or `{path, score}` when no
/// lines were asked for (`-l 0`), so an empty column costs no tokens.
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
                Value::string(
                    format!("{}: {}", l.number, clip(&l.text, MAX_LINE_CHARS)),
                    span,
                )
            })
            .collect();
        rec.push("lines", Value::list(lines, span));
    }
    Value::record(rec, span)
}

/// `text` cut to at most `max` characters, ending in `…` if cut.
fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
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
            })
            .collect();
        Found { hits, matched }
    }

    #[test]
    fn note_says_how_much_was_seen() {
        assert_eq!(found(&[], 0).note(50), None);
        assert_eq!(found(&[9.0, 4.0, 1.0], 3).note(50).unwrap(), "3 of 3 files matched");
        assert_eq!(
            found(&[18.34, 9.0, 8.0, 7.0, 6.04], 1752).note(50).unwrap(),
            "5 of 1752 files matched; 1st scores 18.3, 5th scores 6.0; -n 50 for more"
        );
        assert_eq!(
            found(&[18.34, 6.04], 12).note(50).unwrap(),
            "2 of 12 files matched; 1st scores 18.3, 2nd scores 6.0; -n 12 for more"
        );
        assert_eq!(
            found(&[5.0], 4).note(50).unwrap(),
            "1 of 4 files matched; 1st scores 5.0; -n 4 for more"
        );
        assert_eq!(
            found(&[5.0, 4.0], 9).note(2).unwrap(),
            "2 of 9 files matched; 1st scores 5.0, 2nd scores 4.0; 2 is the most per call, so narrow the query or search a subdirectory"
        );
    }

    #[test]
    fn ordinals() {
        let got: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 50].map(ordinal).into();
        assert_eq!(got, ["1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "50th"]);
    }

    #[test]
    fn clip_cuts_on_char_boundaries() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("kōwhai tree", 6), "kōwhai…");
        assert_eq!(clip("", 3), "");
    }
}
