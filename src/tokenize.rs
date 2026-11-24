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
//!
//! Every token is then lightly stemmed (`stem`), so `truncate`, `truncated`
//! and `truncation` all become `truncat`. Stems are only compared, never
//! shown.

/// Lowercase, stemmed search tokens of `text`: every identifier, plus its
/// parts when it is compound. One-character parts are dropped (the `a` of
/// `aValue`).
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
    out.push(stem(&word.to_lowercase()));
    let parts = split_identifier(word);
    if parts.len() > 1 {
        for part in parts {
            if part.chars().count() > 1 {
                out.push(stem(&part.to_lowercase()));
            }
        }
    }
}

/// A light English stemmer for inflections, in the spirit of Porter's first
/// steps but much smaller. It maps word families to one stem:
///
/// - plurals: `classes` → `class`, `denies` → `deny`, `files` → `file`
/// - endings: `denied` → `deny`, `matching`/`matched` → `match`,
///   `truncation` → `truncat`, `running` → `run`
/// - a final `e`: `file` → `fil`, `truncate` → `truncat`, so the bare word
///   meets its inflections
///
/// It leaves alone short words (≤ 3 letters) and anything that is not plain
/// lowercase ASCII letters (`bm25`, `count_files`), and it does not join
/// derived words (`denial` stays apart from `deny`). Over-stemming is mostly
/// harmless here: query and code are stemmed alike, and lines are shown as
/// written.
pub fn stem(word: &str) -> String {
    if word.len() <= 3 || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return word.to_string();
    }
    let mut w = word.to_string();

    // 1. plurals
    if let Some(base) = w.strip_suffix("sses") {
        w = format!("{base}ss");
    } else if let Some(base) = w.strip_suffix("ies").filter(|b| b.len() >= 2) {
        w = format!("{base}y");
    } else if let Some(base) = w.strip_suffix('s')
        && base.len() >= 3
        && !base.ends_with(['s', 'u', 'i'])
    {
        // not `class`, `status`, `analysis`
        w = base.to_string();
    }

    // 2. verb and noun endings: (suffix, replacement, shortest stem left)
    let endings = [
        ("ied", "y", 2),
        ("ing", "", 3),
        ("ion", "", 4),
        ("ed", "", 3),
    ];
    for (suffix, replacement, min_stem) in endings {
        if let Some(base) = w.strip_suffix(suffix) {
            if base.len() >= min_stem {
                w = format!("{base}{replacement}");
                if replacement.is_empty() {
                    undouble(&mut w); // running → runn → run
                }
            }
            break;
        }
    }

    // 3. a final e
    if w.len() > 3 && w.ends_with('e') {
        w.pop();
    }
    w
}

/// Drop one of a doubled final consonant, except `l`, `s`, `z` (`fill`,
/// `pass`, `buzz` keep theirs).
fn undouble(w: &mut String) {
    let b = w.as_bytes();
    let n = b.len();
    if n >= 2 && b[n - 1] == b[n - 2] && !b"aeioulsz".contains(&b[n - 1]) {
        w.pop();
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
        // the whole identifier is not stemmed (it has `_`); its parts are
        assert_eq!(tokens("count_files"), ["count_files", "count", "fil"]);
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
        assert_eq!(tokens("aValue"), ["avalu", "valu"]);
    }

    #[test]
    fn hyphenated_nu_names_split_into_words() {
        assert_eq!(tokens("count-files"), ["count", "fil"]);
    }

    #[test]
    fn word_families_share_a_stem() {
        let families: &[&[&str]] = &[
            &[
                "truncate",
                "truncated",
                "truncates",
                "truncating",
                "truncation",
            ],
            &["deny", "denies", "denied"],
            &["match", "matches", "matched", "matching"],
            &["file", "files", "filed"],
            &["run", "runs", "running"],
            &["session", "sessions"],
            &["class", "classes"],
            &["type", "types", "typed"],
            &["name", "names", "named", "naming"],
            &["stop", "stops", "stopped", "stopping"],
        ];
        for family in families {
            let stems: Vec<String> = family.iter().map(|w| stem(w)).collect();
            assert!(
                stems.iter().all(|s| s == &stems[0]),
                "{family:?} → {stems:?}"
            );
        }
    }

    #[test]
    fn stemming_leaves_some_words_alone() {
        for w in [
            "str",
            "bm25",
            "count_files",
            "status",
            "analysis",
            "pass",
            "thing",
            "bring",
        ] {
            assert_eq!(stem(w), w, "{w}");
        }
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
