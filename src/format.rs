//! What kind of file a path is, and which of its lines are titles.
//!
//! Two decisions are made from the file name alone:
//!
//! - **Whether to search it by default.** Data (`.csv`, `.jsonl`, logs),
//!   markup that is usually generated (`.html`, `.svg`) and lockfiles are
//!   skipped: they are big, they are rarely the answer, and their words
//!   crowd out the files that are. `--type` brings any of them back.
//! - **How to find its titles.** BM25F scores a file's titles as their own
//!   field, weighted above the body. In code a title is a definition's name
//!   (`pub fn extract_tar` → `extract_tar`); in Markdown it is a heading, or a
//!   front-matter `title:`/`name:`. Other text has none.

use std::collections::HashSet;

use crate::tokenize::words;

/// How a file's lines are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Source code: definitions are titles.
    Code,
    /// Markdown: headings are titles; fenced code is body.
    Markdown,
    /// Anything else readable: no titles.
    Text,
}

/// Extensions of source code (definitions are found in these).
const CODE: &[&str] = &[
    "rs", "go", "ml", "mli", "mll", "mly", "py", "pyi", "jl", "nu", "sh", "bash", "zsh", "fish",
    "c", "h", "cc", "cpp", "hpp", "cxx", "java", "kt", "kts", "scala", "swift", "rb", "lua", "zig",
    "hs", "ex", "exs", "erl", "clj", "el", "lisp", "scm", "rkt", "js", "mjs", "cjs", "jsx", "ts",
    "tsx", "vue", "svelte", "dart", "r", "php", "pl", "cs", "fs", "sql", "proto", "nix", "tf",
    "cmake", "mk", "gd", "v", "vim",
];

/// Extensions of prose.
const DOCS: &[&str] = &["md", "markdown", "mdx", "rst", "txt", "org", "adoc", "tex"];

/// Extensions skipped unless asked for with `--type`: tabular and record
/// data, logs, generated markup, checksums and backups.
const DATA: &[&str] = &[
    "csv", "tsv", "psv", "jsonl", "ndjson", "log", "html", "htm", "xml", "svg", "ipynb", "lock",
    "sum", "map", "bak", "orig", "sha256", "sha1", "md5", "pdb", "out",
];

/// Lockfiles and other generated files whose extension says nothing.
const DATA_NAMES: &[&str] = &[
    "Cargo.lock",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "Manifest.toml",
    "poetry.lock",
    "uv.lock",
    "Gemfile.lock",
    "composer.lock",
    "flake.lock",
    "go.sum",
];

/// The final component of a `/`-separated path.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The lowercased extension of a path, if it has one (`a/B.MD` → `md`;
/// `.bashrc` and `Makefile` have none).
pub fn extension(path: &str) -> Option<String> {
    let name = file_name(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => Some(ext.to_ascii_lowercase()),
        _ => None,
    }
}

/// How to read the file at `path`.
pub fn format(path: &str) -> Format {
    match extension(path).as_deref() {
        Some("md" | "markdown" | "mdx") => Format::Markdown,
        Some(ext) if CODE.contains(&ext) => Format::Code,
        // Makefile, Dockerfile, justfile: code-like, without an extension
        None => Format::Code,
        _ => Format::Text,
    }
}

/// Whether `path` is data that a default search skips: by extension, by
/// lockfile name, or minified (`app.min.js`).
pub fn is_data(path: &str) -> bool {
    let name = file_name(path);
    DATA_NAMES.contains(&name)
        || name.contains(".min.")
        || extension(path).is_some_and(|e| DATA.contains(&e.as_str()))
}

/// Whether the first lines of `text` mark it as generated: Go's
/// `// Code generated ... DO NOT EDIT.` and the `@generated` convention.
pub fn is_generated(text: &str) -> bool {
    text.lines().take(5).any(|l| {
        (l.contains("Code generated") && l.contains("DO NOT EDIT")) || l.contains("@generated")
    })
}

/// Which files to search: by default everything but data; with `--type`,
/// only the given extensions and groups.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Types {
    #[default]
    Default,
    Only(HashSet<String>),
}

impl Types {
    /// Parse `--type` values. Each may hold several, split on `,` or spaces,
    /// with or without a leading `.` or `*.`: `md`, `.py`, `rs,go`. The
    /// groups `code` and `docs` stand for every code or prose extension, and
    /// a few language names stand for their extensions (`rust` → `rs`).
    pub fn parse<S: AsRef<str>>(specs: &[S]) -> Self {
        let names: Vec<String> = specs
            .iter()
            .flat_map(|s| {
                s.as_ref()
                    .split([',', ' '])
                    .map(|t| {
                        t.trim()
                            .trim_start_matches('*')
                            .trim_start_matches('.')
                            .to_ascii_lowercase()
                    })
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
            })
            .collect();
        if names.is_empty() {
            return Types::Default;
        }
        Types::Only(names.iter().flat_map(|n| expand_type(n)).collect())
    }

    /// Whether a file at `path` is searched.
    pub fn admits(&self, path: &str) -> bool {
        match self {
            Types::Default => !is_data(path),
            Types::Only(exts) => extension(path).is_some_and(|e| exts.contains(&e)),
        }
    }
}

/// The extensions a `--type` name stands for.
fn expand_type(name: &str) -> Vec<String> {
    let group: &[&str] = match name {
        "code" => CODE,
        "docs" | "doc" | "prose" | "text" => DOCS,
        "markdown" => &["md", "markdown", "mdx"],
        "rust" => &["rs"],
        "golang" => &["go"],
        "ocaml" => &["ml", "mli", "mll", "mly"],
        "python" => &["py", "pyi"],
        "julia" => &["jl"],
        "nushell" => &["nu"],
        "shell" => &["sh", "bash", "zsh"],
        "javascript" => &["js", "mjs", "cjs", "jsx"],
        "typescript" => &["ts", "tsx"],
        "yaml" => &["yaml", "yml"],
        other => return vec![other.to_string()],
    };
    group.iter().map(|e| e.to_string()).collect()
}

// ── reading lines ───────────────────────────────────────────────────────────

/// What kind of title a line holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleKind {
    /// A definition's name in code (`fn rank` → `rank`).
    Definition,
    /// A Markdown heading or front-matter title.
    Heading,
    /// The opening comment or docstring of a code file.
    Summary,
}

/// A title found on a line: the text to score, and its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Title<'a> {
    pub text: &'a str,
    pub kind: TitleKind,
}

/// One line, read for scoring and showing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineInfo<'a> {
    pub text: &'a str,
    /// The title on this line, if any.
    pub title: Option<Title<'a>>,
    /// The definition or section this line sits in: the nearest enclosing
    /// definition in code (by indentation), the nearest heading above it in
    /// Markdown.
    pub within: Option<&'a str>,
    /// A code line that only imports (`use`, `import`, `open`): it names
    /// things without saying anything about them.
    pub import: bool,
}

/// The lines of `text`, each with its title, scope and kind, read as `format`.
pub fn read_lines(format: Format, text: &str) -> impl Iterator<Item = LineInfo<'_>> {
    text.lines()
        .scan(Reader::new(format), |reader, line| Some(reader.read(line)))
}

/// Reads a file line by line, carrying what it needs to know about the lines
/// before: in Markdown, whether we are in a code fence or front matter, and
/// the last heading; in code, whether the file's opening comment has been
/// seen, and the definitions that enclose the current line.
#[derive(Debug, Clone)]
struct Reader<'a> {
    format: Format,
    line: usize,
    fence: Option<String>,
    front_matter: bool,
    /// Code: past the first line of content (so no summary is looked for).
    past_header: bool,
    /// Code: the first content line opened a docstring and said nothing.
    doc_opened: bool,
    /// Enclosing definitions as `(indent, name)`, outermost first; in
    /// Markdown, just the last heading.
    scopes: Vec<(usize, &'a str)>,
    /// Code: inside a multi-line import (`use std::{`, `import (`).
    in_import: bool,
}

impl<'a> Reader<'a> {
    fn new(format: Format) -> Self {
        Reader {
            format,
            line: 0,
            fence: None,
            front_matter: false,
            past_header: false,
            doc_opened: false,
            scopes: Vec::new(),
            in_import: false,
        }
    }

    fn read(&mut self, line: &'a str) -> LineInfo<'a> {
        self.line += 1;
        let (title, within, import) = match self.format {
            Format::Code => {
                let within = self.code_scope(line);
                let title = self.code(line);
                if let Some(Title {
                    text,
                    kind: TitleKind::Definition,
                }) = title
                {
                    self.scopes.push((indent(line), text));
                }
                (title, within, self.import(line))
            }
            Format::Markdown => {
                let title = self.markdown(line);
                let within = self.scopes.last().map(|&(_, h)| h);
                if let Some(Title { text, .. }) = title.filter(|_| self.line_is_heading(line)) {
                    self.scopes = vec![(0, text)];
                }
                (title, within, false)
            }
            Format::Text => (None, None, false),
        };
        LineInfo {
            text: line,
            title,
            within,
            import,
        }
    }

    /// The definition enclosing a code line: definitions indented as deep or
    /// deeper than a non-blank line have ended by it.
    fn code_scope(&mut self, line: &str) -> Option<&'a str> {
        if !line.trim().is_empty() && !continues_header(line) {
            let at = indent(line);
            while self.scopes.last().is_some_and(|&(i, _)| i >= at) {
                self.scopes.pop();
            }
        }
        self.scopes.last().map(|&(_, name)| name)
    }

    /// Whether a code line imports, carrying on through a bracketed list
    /// (`use std::{`, `import (`, `from x import (`) to its closing line.
    fn import(&mut self, line: &str) -> bool {
        let t = line.trim();
        if self.in_import {
            self.in_import = !(t.starts_with('}') || t.starts_with(')'));
            return true;
        }
        let import = is_import(line);
        self.in_import = import && (t.ends_with('{') || t.ends_with('('));
        import
    }

    fn line_is_heading(&self, line: &str) -> bool {
        !self.front_matter && heading(line).is_some()
    }

    /// A definition's name, or the summary that opens the file: its first
    /// comment or docstring line, after any shebang (`"""Move every label to
    /// ..."""`, `// Package walk finds ...`, `(** Gate rules *)`). Scripts
    /// and modules often say what they are for there and nowhere else.
    fn code(&mut self, line: &'a str) -> Option<Title<'a>> {
        let definition = |text| Title {
            text,
            kind: TitleKind::Definition,
        };
        let summary = |text| Title {
            text,
            kind: TitleKind::Summary,
        };
        if self.past_header {
            return symbol(line).map(definition);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("#!") {
            return None;
        }
        if self.doc_opened {
            // the line after a bare `"""` or `/**`
            self.past_header = true;
            return Some(strip_closers(trimmed))
                .filter(|s| !s.is_empty())
                .map(summary);
        }
        match comment_text(trimmed) {
            Some("") => {
                self.doc_opened = true;
                None
            }
            Some(text) => {
                self.past_header = true;
                Some(summary(text))
            }
            None => {
                self.past_header = true;
                symbol(line).map(definition)
            }
        }
    }

    fn markdown(&mut self, line: &'a str) -> Option<Title<'a>> {
        let heading_title = |text| Title {
            text,
            kind: TitleKind::Heading,
        };
        let trimmed = line.trim();
        // YAML front matter: `---` on line 1 up to the next `---`
        if self.line == 1 && trimmed == "---" {
            self.front_matter = true;
            return None;
        }
        if self.front_matter {
            if trimmed == "---" {
                self.front_matter = false;
                return None;
            }
            return ["title:", "name:"]
                .iter()
                .find_map(|key| trimmed.strip_prefix(key))
                .map(|v| heading_title(v.trim().trim_matches(['"', '\''])));
        }
        // fenced code: a fence closes with the same marker it opened with
        let marker: String = trimmed
            .chars()
            .take_while(|&c| c == '`' || c == '~')
            .collect();
        if marker.len() >= 3 {
            match &self.fence {
                None => self.fence = Some(marker),
                Some(open) if marker.starts_with(open.as_str()) && trimmed == marker => {
                    self.fence = None
                }
                Some(_) => {}
            }
            return None;
        }
        if self.fence.is_some() {
            return None;
        }
        heading(line).map(heading_title)
    }
}

/// Whether a line closes a definition's multi-line parameter list rather
/// than the definition: `) -> Result<Value> {`, `}, hash string) error {`,
/// `) -> int:`. It sits at the definition's indentation without ending it.
fn continues_header(line: &str) -> bool {
    let t = line.trim();
    t.starts_with(')')
        || (t.starts_with('}') && t.len() > 1 && t.ends_with('{') && !t.contains("else"))
}

/// Leading whitespace, in characters.
fn indent(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).count()
}

/// Whether a code line only imports or includes something.
pub fn is_import(line: &str) -> bool {
    const IMPORTS: &[&str] = &[
        "use ",
        "pub use ",
        "import ",
        "from ",
        "open ",
        "include ",
        "#include",
        "require ",
        "require(",
        "using ",
        "extern crate ",
        "package ",
        "export use ",
    ];
    let trimmed = line.trim_start();
    IMPORTS.iter().any(|i| trimmed.starts_with(i))
}

/// Comment openers, longest first so `///` is not read as `//` + `/`.
const COMMENT_OPENERS: &[&str] = &[
    "\"\"\"", "'''", "//!", "///", "/**", "(**", "//", "/*", "(*", "--", ";;", "#", "\"",
];

/// The text of a comment or docstring line without its markers, or `None` if
/// the line is not one. Rust attributes (`#[...]`, `#![...]`) are not
/// comments.
fn comment_text(line: &str) -> Option<&str> {
    if line.starts_with("#[") || line.starts_with("#!") {
        return None;
    }
    let rest = COMMENT_OPENERS.iter().find_map(|o| line.strip_prefix(o))?;
    Some(strip_closers(
        rest.trim_start_matches(['#', '/', '-', '!', '*']).trim(),
    ))
}

/// `text` without a trailing comment or docstring closer.
fn strip_closers(text: &str) -> &str {
    ["\"\"\"", "'''", "*/", "*)", "\""]
        .iter()
        .find_map(|c| text.strip_suffix(c))
        .unwrap_or(text)
        .trim()
}

/// The text of an ATX heading (`## Results ##` → `Results`), indented at
/// most three spaces.
fn heading(line: &str) -> Option<&str> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let rest = line[indent..].strip_prefix('#')?;
    if indent > 3 {
        return None;
    }
    let level = 1 + rest.len() - rest.trim_start_matches('#').len();
    let text = rest.trim_start_matches('#');
    let ok = level <= 6 && (text.is_empty() || text.starts_with([' ', '\t']));
    ok.then(|| text.trim().trim_end_matches('#').trim_end())
}

/// Words that introduce a definition, across common languages (Rust, OCaml,
/// Python, Go, Julia, JS/TS, Nushell, ...).
const DEFINERS: &[&str] = &[
    "fn",
    "def",
    "let",
    "const",
    "static",
    "type",
    "struct",
    "enum",
    "trait",
    "impl",
    "mod",
    "class",
    "interface",
    "module",
    "val",
    "func",
    "function",
    "var",
    "macro",
    "macro_rules",
    "alias",
    "extern",
    "external",
    "exception",
];

/// Words that may sit before a definer or between it and the name.
const MODIFIERS: &[&str] = &[
    "pub",
    "export",
    "async",
    "unsafe",
    "public",
    "private",
    "protected",
    "abstract",
    "mutable",
    "final",
    "default",
    "override",
    "open",
    "mut",
    "rec",
    "declare",
];

/// What SQL can `create` (`CREATE TABLE IF NOT EXISTS recordings (` →
/// `recordings`).
const SQL_KINDS: &[&str] = &[
    "table",
    "view",
    "index",
    "function",
    "procedure",
    "trigger",
    "type",
    "schema",
    "sequence",
];
const SQL_SKIP: &[&str] = &[
    "or",
    "replace",
    "temp",
    "temporary",
    "unique",
    "materialized",
    "if",
    "not",
    "exists",
];

/// The name defined on a code `line`, by a cheap heuristic: the line starts
/// (after modifiers like `pub`/`export`) with a definer like `fn` or `def`,
/// and the name is the next word that is not a modifier, a definer or a
/// `--flag`. A Go method's receiver is skipped.
///
/// `pub fn rank(` → `rank`; `export def "sieve files" [` → `sieve files`;
/// `func (s *Store) Get(` → `Get`; `// fn not_this` → nothing. Tree-sitter
/// would be exact; this is the boring version.
pub fn symbol(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let first = line.split_whitespace().next()?;
    if first.eq_ignore_ascii_case("create") {
        return sql_name(line);
    }
    let mut rest = line;
    let mut definer: Option<&str> = None;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return None;
        }
        // a Go receiver `(s *Store)` or Rust generics `<T: Ord>` before the name
        if definer.is_some()
            && let Some(after) = skip_group(rest, '(', ')').or_else(|| skip_group(rest, '<', '>'))
        {
            rest = after;
            continue;
        }
        let word_end = rest
            .find(|c: char| c.is_whitespace() || c == '<')
            .unwrap_or(rest.len());
        let word = &rest[..word_end];
        let bare = word.trim_end_matches('!');
        if is_modifier(bare) || (definer.is_some() && word.starts_with('-')) {
            rest = &rest[word_end..];
        } else if DEFINERS.contains(&bare) {
            definer = Some(bare);
            rest = &rest[word_end..];
        } else if definer == Some("impl") {
            // `impl Display for Thing` defines Thing's methods
            let ty = rest.split_once(" for ").map_or(rest, |(_, ty)| ty);
            return name_at(ty.trim_start());
        } else if definer.is_some() {
            return name_at(rest);
        } else {
            return None;
        }
    }
}

/// `s` after the bracketed group it starts with (`(s *Store) Get` →
/// ` Get`), or `None` if it starts with no such group or the group never
/// closes on this line.
fn skip_group(s: &str, open: char, close: char) -> Option<&str> {
    if !s.starts_with(open) {
        return None;
    }
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(&s[i + c.len_utf8()..]);
            }
        }
    }
    None
}

fn is_modifier(word: &str) -> bool {
    MODIFIERS.contains(&word) || word.starts_with("pub(")
}

/// The name at the start of `s`: a quoted string (Nushell's
/// `def "sieve files"`), or identifier characters (`-` allowed, for Nushell's
/// `count-files`).
fn name_at(s: &str) -> Option<&str> {
    let name = match s.chars().next()? {
        q @ ('"' | '\'' | '`') => s[1..].split(q).next()?,
        _ => {
            let end = s
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-' || c == '.'))
                .unwrap_or(s.len());
            s[..end].trim_end_matches('.')
        }
    };
    (!name.is_empty() && words(name).next().is_some()).then_some(name)
}

/// The object a SQL `CREATE ...` line names.
fn sql_name(line: &str) -> Option<&str> {
    let mut parts = line.split_whitespace().skip(1).peekable();
    while parts
        .peek()
        .is_some_and(|w| SQL_SKIP.contains(&w.to_ascii_lowercase().as_str()))
    {
        parts.next();
    }
    let kind = parts.next()?.to_ascii_lowercase();
    if !SQL_KINDS.contains(&kind.as_str()) {
        return None;
    }
    while parts
        .peek()
        .is_some_and(|w| SQL_SKIP.contains(&w.to_ascii_lowercase().as_str()))
    {
        parts.next();
    }
    let raw = parts.next()?;
    name_at(raw.trim_start_matches(['"', '`', '[']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_by_extension() {
        assert_eq!(format("src/lib.rs"), Format::Code);
        assert_eq!(format("docs/GUIDE.MD"), Format::Markdown);
        assert_eq!(format("Makefile"), Format::Code);
        assert_eq!(format("notes.txt"), Format::Text);
        assert_eq!(format("settings.json"), Format::Text);
    }

    #[test]
    fn data_is_recognised() {
        for p in [
            "a/b.csv",
            "x.jsonl",
            "Cargo.lock",
            "web/app.min.js",
            "run.log",
            "r/report.html",
            "go.sum",
        ] {
            assert!(is_data(p), "{p}");
        }
        for p in [
            "src/lib.rs",
            "README.md",
            "package.json",
            "config.toml",
            "lock.rs",
        ] {
            assert!(!is_data(p), "{p}");
        }
    }

    #[test]
    fn generated_headers() {
        assert!(is_generated(
            "// Code generated by protoc-gen-go. DO NOT EDIT.\npackage x"
        ));
        assert!(is_generated("# @generated by tool\n"));
        assert!(!is_generated("package x\n// hand written"));
    }

    #[test]
    fn types_parse_and_admit() {
        assert_eq!(Types::parse::<&str>(&[]), Types::Default);
        let md = Types::parse(&["md"]);
        assert!(md.admits("a/README.md") && !md.admits("a/b.rs"));
        let several = Types::parse(&["rs, .py", "*.csv"]);
        assert!(several.admits("x.rs") && several.admits("y.py") && several.admits("d.csv"));
        let docs = Types::parse(&["docs"]);
        assert!(docs.admits("a.md") && docs.admits("b.txt") && !docs.admits("c.go"));
        let rust = Types::parse(&["rust"]);
        assert!(rust.admits("lib.rs"));
        assert!(Types::Default.admits("x.rs") && !Types::Default.admits("x.csv"));
    }

    fn titles(format: Format, text: &str) -> Vec<(usize, String)> {
        read_lines(format, text)
            .enumerate()
            .filter_map(|(i, l)| l.title.map(|t| (i + 1, t.text.to_string())))
            .collect()
    }

    fn scopes(format: Format, text: &str) -> Vec<Option<&str>> {
        read_lines(format, text).map(|l| l.within).collect()
    }

    #[test]
    fn code_lines_know_their_definition() {
        let rs = "fn outer() {\n    let x = 1;\n}\nimpl Foo {\n    fn bar(&self) {\n        call();\n\n        more();\n    }\n}\nstatic Z: u8 = 0;\n";
        assert_eq!(
            scopes(Format::Code, rs),
            [
                None,
                Some("outer"),
                None,
                None,
                Some("Foo"),
                Some("bar"),
                Some("bar"),
                Some("bar"),
                Some("Foo"),
                None,
                None
            ]
        );
    }

    #[test]
    fn multi_line_signatures_keep_their_scope() {
        let go = "func Check(ctx context.Context, q interface {\n\tQuery()\n}, hash string) (bool, error) {\n\tbody()\n}\n";
        assert_eq!(
            scopes(Format::Code, go),
            [None, Some("Check"), Some("Check"), Some("Check"), None]
        );
        let rs = "    fn run(\n        &self,\n    ) -> Result<Value> {\n        work();\n    }\n";
        assert_eq!(
            scopes(Format::Code, rs),
            [None, Some("run"), Some("run"), Some("run"), None]
        );
    }

    #[test]
    fn import_blocks_are_imports() {
        let rs = "use std::{\n    ffi::{OsStr, OsString},\n};\nfn main() {}\n";
        let got: Vec<bool> = read_lines(Format::Code, rs).map(|l| l.import).collect();
        assert_eq!(got, [true, true, true, false]);
        let go = "import (\n\t\"fmt\"\n)\nfunc main() {}\n";
        let got: Vec<bool> = read_lines(Format::Code, go).map(|l| l.import).collect();
        assert_eq!(got, [true, true, true, false]);
    }

    #[test]
    fn markdown_lines_know_their_section() {
        let md = "intro\n# Top\ntext\n## Sub\nmore\n";
        assert_eq!(
            scopes(Format::Markdown, md),
            [None, None, Some("Top"), Some("Top"), Some("Sub")]
        );
    }

    #[test]
    fn imports_are_recognised() {
        for l in [
            "use std::ffi::{OsStr, OsString};",
            "import os",
            "from x import y",
            "open Eio",
            "    pub use crate::x;",
        ] {
            assert!(is_import(l), "{l}");
        }
        for l in ["let used = 1;", "fn import_file()", "opener()"] {
            assert!(!is_import(l), "{l}");
        }
    }

    #[test]
    fn markdown_headings_are_titles() {
        let md = "---\nname: bat-id\ndescription: second look\n---\n# Bat ID\n\ntext # not a heading\n## Results ##\n#hashtag\n    # indented code\n";
        assert_eq!(
            titles(Format::Markdown, md),
            [
                (2, "bat-id".into()),
                (5, "Bat ID".into()),
                (8, "Results".into())
            ]
        );
    }

    #[test]
    fn markdown_fences_hide_comments() {
        let md = "# Top\n```python\n# a comment\ndef f(): pass\n```\n## After\n~~~\n# x\n~~~\n";
        assert_eq!(
            titles(Format::Markdown, md),
            [(1, "Top".into()), (6, "After".into())]
        );
    }

    #[test]
    fn a_code_file_opens_with_its_summary() {
        let py = "#!/usr/bin/env python3\n\"\"\"Apply a CSV onto .data files.\n\nMore.\n\"\"\"\nimport os\ndef run(): pass\n";
        assert_eq!(
            titles(Format::Code, py),
            [
                (2, "Apply a CSV onto .data files.".into()),
                (7, "run".into())
            ]
        );
        let bare = "\"\"\"\nBackfill v1 manifests.\n\"\"\"\n";
        assert_eq!(
            titles(Format::Code, bare),
            [(2, "Backfill v1 manifests.".into())]
        );
        let ml = "(** Gate rules for nu scripts. *)\nlet check x = x\n";
        assert_eq!(
            titles(Format::Code, ml),
            [
                (1, "Gate rules for nu scripts.".into()),
                (2, "check".into())
            ]
        );
        let rs = "#![allow(dead_code)]\n//! Ranked search.\nfn main() {}\n";
        assert_eq!(
            titles(Format::Code, rs),
            [(2, "Ranked search.".into()), (3, "main".into())]
        );
        let go = "package walk\n\n// not a summary\nfunc Files() {}\n";
        assert_eq!(titles(Format::Code, go), [(4, "Files".into())]);
    }

    #[test]
    fn text_has_no_titles() {
        assert!(titles(Format::Text, "# not\nfn nope()").is_empty());
        assert!(
            scopes(Format::Text, "fn a() {\n  b\n}")
                .iter()
                .all(Option::is_none)
        );
    }

    #[test]
    fn symbols_found_on_definition_lines() {
        let cases = [
            ("pub fn rank(query: &str) {", "rank"),
            ("    pub(crate) struct Corpus {", "Corpus"),
            ("let rec walk dir =", "walk"),
            ("export def --env count-files [] {", "count-files"),
            ("export def \"sieve files\" [] {", "sieve files"),
            ("async def fetch(url):", "fetch"),
            ("class QueueItem:", "QueueItem"),
            ("pub const fn new() -> Self {", "new"),
            ("func (s *Store) Get(key string) error {", "Get"),
            ("func main() {", "main"),
            ("macro_rules! record {", "record"),
            ("impl Command for DebugEnv {", "DebugEnv"),
            ("impl<T: Ord> Heap<T> {", "Heap"),
            (
                "pub fn parse<S: AsRef<str>>(specs: &[S]) -> Self {",
                "parse",
            ),
            ("mutable struct State", "State"),
            ("function Base.show(io::IO, x)", "Base.show"),
            ("external now : unit -> float = \"x\"", "now"),
            ("CREATE TABLE IF NOT EXISTS recordings (", "recordings"),
            ("create unique index idx_file on file(hash);", "idx_file"),
        ];
        for (line, name) in cases {
            assert_eq!(symbol(line), Some(name), "{line}");
        }
    }

    #[test]
    fn no_symbols_in_ordinary_lines() {
        for line in [
            "// fn commented_out()",
            "we let the user choose",
            "x = rank(q)",
            "",
            "fn",
            "create a new session",
            "let () = main ()",
            "let (a, b) = pair",
        ] {
            assert_eq!(symbol(line), None, "{line}");
        }
    }
}
