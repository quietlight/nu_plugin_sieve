//! Turning text into search tokens.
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
//!
//! Tokens are `Cow<str>`: most words in source text are already lowercase and
//! need no stemming, and those are handed out as borrowed slices of the input
//! with no allocation. Tokenizing is the hot loop of a search (every line of
//! every file), so this matters.

use std::borrow::Cow;
use std::iter;

/// Lowercase, stemmed search tokens of `text`: every identifier, plus its
/// parts when it is compound. One-character parts are dropped (the `a` of
/// `aValue`).
pub fn tokens(text: &str) -> impl Iterator<Item = Cow<'_, str>> {
    words(text).flat_map(word_tokens)
}

/// The tokens of one word (as `words` yields them): the whole word, then its
/// parts if it is compound.
pub fn word_tokens(word: &str) -> impl Iterator<Item = Cow<'_, str>> {
    // a plain word is its own only part; don't count it twice
    let parts = match split_identifier(word) {
        parts if parts.len() > 1 => parts,
        _ => Vec::new(),
    };
    iter::once(normalize(word)).chain(
        parts
            .into_iter()
            .filter(|p| p.chars().nth(1).is_some())
            .map(normalize),
    )
}

/// Maximal runs of alphanumerics and `_`, with outer underscores trimmed
/// (`__init__` → `init`).
pub fn words(text: &str) -> impl Iterator<Item = &str> {
    word_spans(text).map(|(_, w)| w)
}

/// `words`, each with its byte offset in `text`.
///
/// A `scan` over the characters: the state is where the current word began,
/// if we are in one. A sentinel space at the end closes the last word.
pub fn word_spans(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    text.char_indices()
        .chain(iter::once((text.len(), ' ')))
        .scan(None, move |start: &mut Option<usize>, (i, c)| {
            let word = if is_word(c) {
                start.get_or_insert(i);
                None
            } else {
                start.take().map(|s| (s, &text[s..i]))
            };
            Some(word)
        })
        .flatten()
        .filter_map(|(at, w)| {
            let trimmed = w.trim_start_matches('_');
            let at = at + (w.len() - trimmed.len());
            let trimmed = trimmed.trim_end_matches('_');
            (!trimmed.is_empty()).then_some((at, trimmed))
        })
}

/// Lowercased and stemmed, borrowing when nothing changes.
fn normalize(word: &str) -> Cow<'_, str> {
    match lowercase(word) {
        Cow::Borrowed(w) => stem(w),
        Cow::Owned(w) => Cow::Owned(stem(&w).into_owned()),
    }
}

fn lowercase(word: &str) -> Cow<'_, str> {
    if word.chars().any(char::is_uppercase) {
        Cow::Owned(word.to_lowercase())
    } else {
        Cow::Borrowed(word)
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
/// harmless here: query and text are stemmed alike, and lines are shown as
/// written.
pub fn stem(word: &str) -> Cow<'_, str> {
    if word.len() <= 3 || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return Cow::Borrowed(word);
    }
    let w = strip_plural(word);
    let w = strip_ending(w);
    // a final e: `truncate` → `truncat`, to meet `truncat(ed|ion)`
    let len = w.len();
    if len > 3 && w.ends_with('e') {
        shorten(w, len - 1)
    } else {
        w
    }
}

/// `classes` → `class`, `denies` → `deny`, `files` → `file`; not `class`,
/// `status`, `analysis`.
fn strip_plural(word: &str) -> Cow<'_, str> {
    if let Some(base) = word.strip_suffix("sses") {
        Cow::Owned(format!("{base}ss"))
    } else if let Some(base) = word.strip_suffix("ies").filter(|b| b.len() >= 2) {
        Cow::Owned(format!("{base}y"))
    } else if let Some(base) = word.strip_suffix('s')
        && base.len() >= 3
        && !base.ends_with(['s', 'u', 'i'])
    {
        Cow::Borrowed(base)
    } else {
        Cow::Borrowed(word)
    }
}

/// Verb and noun endings, as `(suffix, replacement, shortest stem left)`.
/// Only the first suffix that fits is tried.
const ENDINGS: [(&str, &str, usize); 4] = [
    ("ied", "y", 2),
    ("ing", "", 3),
    ("ion", "", 4),
    ("ed", "", 3),
];

/// `denied` → `deny`, `running` → `run`, `truncation` → `truncat`.
fn strip_ending(w: Cow<'_, str>) -> Cow<'_, str> {
    let Some((base_len, replacement)) = ENDINGS
        .iter()
        .find_map(|&(suffix, rep, min)| Some((w.strip_suffix(suffix)?.len(), rep, min)))
        .filter(|&(base_len, _, min)| base_len >= min)
        .map(|(base_len, rep, _)| (base_len, rep))
    else {
        return w;
    };
    if replacement.is_empty() {
        let len = undoubled_len(&w[..base_len]);
        shorten(w, len)
    } else {
        Cow::Owned(format!("{}{replacement}", &w[..base_len]))
    }
}

/// The first `len` bytes of `w`, keeping it borrowed if it was.
fn shorten(w: Cow<'_, str>, len: usize) -> Cow<'_, str> {
    match w {
        Cow::Borrowed(s) => Cow::Borrowed(&s[..len]),
        Cow::Owned(mut s) => {
            s.truncate(len);
            Cow::Owned(s)
        }
    }
}

/// The length of `w` with one of a doubled final consonant dropped
/// (`runn` → `run`), except `l`, `s`, `z` (`fill`, `pass`, `buzz` keep theirs).
fn undoubled_len(w: &str) -> usize {
    match w.as_bytes() {
        [.., a, b] if a == b && !b"aeioulsz".contains(b) => w.len() - 1,
        _ => w.len(),
    }
}

/// Split an identifier on `_` and on case changes:
/// `readConfigURL` → `read`, `Config`, `URL`; `HTTP2Server` → `HTTP2`, `Server`.
pub fn split_identifier(word: &str) -> Vec<&str> {
    // the common case, checked cheaply: no `_` and no inner capital
    if !word.contains('_') && !word.chars().skip(1).any(char::is_uppercase) {
        return vec![word];
    }
    word.split('_')
        .filter(|c| !c.is_empty())
        .flat_map(split_camel)
        .collect()
}

/// Split one `_`-free chunk at case changes: a lower or digit followed by an
/// upper (`aB`, `2B`), and the last upper of an acronym when a lower follows
/// (`URLParser` → `URL|Parser`).
fn split_camel(s: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let cuts = chars.windows(3).filter_map(|w| {
        let [(_, prev), (pos, c), (_, next)] = *w else {
            unreachable!()
        };
        let boundary = ((prev.is_lowercase() || prev.is_numeric()) && c.is_uppercase())
            || (prev.is_uppercase() && c.is_uppercase() && next.is_lowercase());
        boundary.then_some(pos)
    });
    // `windows(3)` never looks at the last pair as (prev, c), so check it here
    let last = match chars.as_slice() {
        [.., (_, prev), (pos, c)]
            if (prev.is_lowercase() || prev.is_numeric()) && c.is_uppercase() =>
        {
            Some(*pos)
        }
        _ => None,
    };
    let bounds: Vec<usize> = iter::once(0)
        .chain(cuts)
        .chain(last)
        .chain(iter::once(s.len()))
        .collect();
    bounds.windows(2).map(|b| &s[b[0]..b[1]]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(text: &str) -> Vec<String> {
        tokens(text).map(Cow::into_owned).collect()
    }

    #[test]
    fn plain_words_are_lowercased() {
        assert_eq!(toks("Hello, World!"), ["hello", "world"]);
    }

    #[test]
    fn camel_case_yields_whole_and_parts() {
        assert_eq!(
            toks("readConfigURL"),
            ["readconfigurl", "read", "config", "url"]
        );
    }

    #[test]
    fn snake_case_yields_whole_and_parts() {
        // the whole identifier is not stemmed (it has `_`); its parts are
        assert_eq!(toks("count_files"), ["count_files", "count", "fil"]);
    }

    #[test]
    fn acronyms_and_digits_split_sensibly() {
        assert_eq!(split_identifier("URLParser"), ["URL", "Parser"]);
        assert_eq!(split_identifier("HTTP2Server"), ["HTTP2", "Server"]);
        assert_eq!(split_identifier("bm25"), ["bm25"]);
        assert_eq!(split_identifier("getX"), ["get", "X"]);
        assert_eq!(split_identifier("aB"), ["a", "B"]);
        assert_eq!(split_identifier("ABC"), ["ABC"]);
        assert_eq!(split_identifier("x"), ["x"]);
    }

    #[test]
    fn outer_underscores_and_single_letter_parts_drop() {
        assert_eq!(toks("__init__"), ["init"]);
        assert_eq!(toks("aValue"), ["avalu", "valu"]);
    }

    #[test]
    fn hyphenated_nu_names_split_into_words() {
        assert_eq!(toks("count-files"), ["count", "fil"]);
    }

    #[test]
    fn word_spans_give_offsets() {
        let got: Vec<(usize, &str)> = word_spans("  fn __x__(kōwhai) ").collect();
        assert_eq!(got, [(2, "fn"), (7, "x"), (11, "kōwhai")]);
        assert_eq!(word_spans("").count(), 0);
        assert_eq!(word_spans("___ ;;").count(), 0);
    }

    #[test]
    fn unchanged_words_are_borrowed() {
        assert!(matches!(
            tokens("plain").next(),
            Some(Cow::Borrowed("plain"))
        ));
        assert!(matches!(tokens("files").next(), Some(Cow::Borrowed("fil"))));
        assert!(matches!(tokens("Plain").next(), Some(Cow::Owned(_))));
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
            &["schedule", "scheduled", "schedules", "scheduling"],
            &["experiment", "experiments"],
        ];
        for family in families {
            let stems: Vec<Cow<str>> = family.iter().map(|w| stem(w)).collect();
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
}
