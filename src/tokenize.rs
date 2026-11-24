//! Turning source text into search tokens.
//!
//! Code names things in compound identifiers (`readConfigURL`,
//! `count_files`), while a query names them in words (`read config`). So each
//! identifier yields its whole lowercased self *and* its parts:
//!
//! `readConfigURL` → `readconfigurl`, `read`, `config`, `url`
//!
//! The whole token keeps exact-identifier queries sharp (it is rarer, so BM25
//! weighs it higher); the parts let word queries find it.

/// Lowercase search tokens of `text`: every identifier, plus its parts when it
/// is compound. One-character parts are dropped (the `a` of `aValue`).
pub fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for word in words(text) {
        push_word(word, &mut out);
    }
    out
}

/// Maximal runs of alphanumerics and `_`, with outer underscores trimmed
/// (`__init__` → `init`).
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map(|w| w.trim_matches('_'))
        .filter(|w| !w.is_empty())
}

fn push_word(word: &str, out: &mut Vec<String>) {
    out.push(word.to_lowercase());
    let parts = split_identifier(word);
    if parts.len() > 1 {
        for part in parts {
            if part.chars().count() > 1 {
                out.push(part.to_lowercase());
            }
        }
    }
}

/// Split an identifier on `_` and on case changes:
/// `readConfigURL` → `read`, `Config`, `URL`; `HTTP2Server` → `HTTP2`, `Server`.
pub fn split_identifier(word: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for chunk in word.split('_').filter(|c| !c.is_empty()) {
        split_camel(chunk, &mut parts);
    }
    parts
}

fn split_camel<'a>(s: &'a str, out: &mut Vec<&'a str>) {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut start = 0;
    for i in 1..chars.len() {
        let (pos, c) = chars[i];
        let prev = chars[i - 1].1;
        let next = chars.get(i + 1).map(|&(_, n)| n);
        // aB, 2B, and the B|c in ABc (an acronym ending: URLParser → URL|Parser)
        let boundary = (prev.is_lowercase() && c.is_uppercase())
            || (prev.is_numeric() && c.is_uppercase())
            || (prev.is_uppercase() && c.is_uppercase() && next.is_some_and(char::is_lowercase));
        if boundary {
            out.push(&s[start..pos]);
            start = pos;
        }
    }
    out.push(&s[start..]);
}

/// Words that introduce a definition, across common languages (Rust, OCaml,
/// Python, Go, JS/TS, Nushell, ...).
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
    "alias",
    "extern",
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
    "final",
    "default",
    "override",
    "open",
    "mut",
    "rec",
    "declare",
];

/// Names defined on `line`, by a cheap heuristic: the line starts (after
/// modifiers like `pub`/`export`) with a definer like `fn` or `def`, and the
/// name is the next word that is not a modifier or a `--flag`.
///
/// `pub fn rank(` → `rank`; `export def "sieve files" [` → `sieve`;
/// `// fn not_this` → nothing. Tree-sitter would be exact; this is the
/// boring version, to be replaced only if evals show it matters.
pub fn symbols(line: &str) -> Vec<&str> {
    let mut words = line
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| "\"'`(<{:".contains(c)));
    // skip leading modifiers (`pub(crate)` counts as `pub`)
    let first = words.find(|w| !is_modifier(w));
    if !first.is_some_and(|w| DEFINERS.contains(&w)) {
        return Vec::new();
    }
    words
        .find(|w| !w.is_empty() && !is_modifier(w) && !w.starts_with('-'))
        .map(identifier_prefix)
        .filter(|name| !name.is_empty())
        .into_iter()
        .collect()
}

fn is_modifier(word: &str) -> bool {
    MODIFIERS.contains(&word) || word.starts_with("pub(")
}

/// Leading identifier characters of `word` (`rank(query:` → `rank`); `-` is
/// allowed because Nushell names commands `count-files`.
fn identifier_prefix(word: &str) -> &str {
    let end = word
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(word.len());
    &word[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words_are_lowercased() {
        assert_eq!(tokens("Hello, World!"), ["hello", "world"]);
    }

    #[test]
    fn camel_case_yields_whole_and_parts() {
        assert_eq!(
            tokens("readConfigURL"),
            ["readconfigurl", "read", "config", "url"]
        );
    }

    #[test]
    fn snake_case_yields_whole_and_parts() {
        assert_eq!(tokens("count_files"), ["count_files", "count", "files"]);
    }

    #[test]
    fn acronyms_and_digits_split_sensibly() {
        assert_eq!(split_identifier("URLParser"), ["URL", "Parser"]);
        assert_eq!(split_identifier("HTTP2Server"), ["HTTP2", "Server"]);
        assert_eq!(split_identifier("bm25"), ["bm25"]);
    }

    #[test]
    fn outer_underscores_and_single_letter_parts_drop() {
        assert_eq!(tokens("__init__"), ["init"]);
        assert_eq!(tokens("aValue"), ["avalue", "value"]);
    }

    #[test]
    fn hyphenated_nu_names_split_into_words() {
        assert_eq!(tokens("count-files"), ["count", "files"]);
    }

    #[test]
    fn symbols_found_on_definition_lines() {
        assert_eq!(symbols("pub fn rank(query: &str) {"), ["rank"]);
        assert_eq!(symbols("    pub(crate) struct Corpus {"), ["Corpus"]);
        assert_eq!(symbols("let rec walk dir ="), ["walk"]);
        assert_eq!(
            symbols("export def --env count-files [] {"),
            ["count-files"]
        );
        assert_eq!(symbols("export def \"sieve files\" [] {"), ["sieve"]);
        assert_eq!(symbols("async def fetch(url):"), ["fetch"]);
        assert_eq!(symbols("class QueueItem:"), ["QueueItem"]);
    }

    #[test]
    fn no_symbols_in_ordinary_lines() {
        assert!(symbols("// fn commented_out()").is_empty());
        assert!(symbols("we let the user choose").is_empty());
        assert!(symbols("x = rank(q)").is_empty());
        assert!(symbols("").is_empty());
    }
}
