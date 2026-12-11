//! End-to-end ranking behaviour on small hand-made corpora.

use nu_plugin_sieve::score::Params;
use nu_plugin_sieve::{Doc, rank};

fn doc(path: &str, text: &str) -> Doc {
    Doc {
        path: path.into(),
        text: text.into(),
    }
}

fn paths(hits: &[nu_plugin_sieve::Hit]) -> Vec<&str> {
    hits.iter().map(|h| h.path.as_str()).collect()
}

fn filler(n: usize) -> String {
    (0..n)
        .map(|i| format!("let value{i} = compute(value{i});\n"))
        .collect()
}

#[test]
fn definition_outranks_mentions() {
    let docs = [
        doc(
            "src/a.rs",
            &format!("{}// we extract the tar later\n{}", filler(5), filler(5)),
        ),
        doc(
            "src/b.rs",
            &format!(
                "{}pub fn extract_tar(r: Reader) {{}}\n{}",
                filler(5),
                filler(5)
            ),
        ),
        doc("src/c.rs", &filler(10)),
    ];
    let hits = rank("extract tar", &docs, &Params::default(), 10, 1);
    assert_eq!(paths(&hits), ["src/b.rs", "src/a.rs"]);
    assert_eq!(hits[0].lines[0].number, 6);
    assert_eq!(hits[0].lines[0].text, "pub fn extract_tar(r: Reader) {}");
}

#[test]
fn filename_match_outranks_body_mentions() {
    let docs = [
        doc(
            "docs/notes.md",
            "the changelog lives elsewhere, see the changelog",
        ),
        doc("client/vscode/CHANGELOG.md", "## 1.2.0\n- fixed things"),
    ];
    let hits = rank("vscode changelog", &docs, &Params::default(), 10, 1);
    assert_eq!(hits[0].path, "client/vscode/CHANGELOG.md");
}

#[test]
fn rare_term_outweighs_common_term() {
    // "config" is everywhere; "priority" is in one file
    let mut docs: Vec<Doc> = (0..8)
        .map(|i| doc(&format!("f{i}.rs"), "load config and config again"))
        .collect();
    docs.push(doc("queue.rs", "item priority"));
    let hits = rank("config priority", &docs, &Params::default(), 1, 1);
    assert_eq!(hits[0].path, "queue.rs");
}

#[test]
fn camel_case_identifier_found_by_words() {
    let docs = [
        doc("q.go", "func lastQueueItemPriority() int {"),
        doc("r.go", "func other() {}"),
    ];
    let hits = rank("queue priority", &docs, &Params::default(), 10, 1);
    assert_eq!(paths(&hits), ["q.go"]);
}

#[test]
fn stemming_joins_word_families() {
    let docs = [
        doc(
            "lib/gate.ml",
            "let deny reason = Deny reason (* denied: repeated *)",
        ),
        doc("lib/other.ml", "let allow = ()"),
    ];
    let hits = rank("denies", &docs, &Params::default(), 10, 1);
    assert_eq!(paths(&hits), ["lib/gate.ml"]);
}

#[test]
fn tests_rank_below_the_code_they_test() {
    // the test mentions the words more often, but it is a test
    let docs = [
        doc(
            "test/test_limit.ml",
            "let test_context_limit () = check context_limit context_limit",
        ),
        doc("lib/agent.ml", "let over_context_limit h = usage h > limit"),
    ];
    let hits = rank("context limit", &docs, &Params::default(), 10, 1);
    assert_eq!(paths(&hits), ["lib/agent.ml", "test/test_limit.ml"]);
    // without the demotion the test would win
    let even = Params {
        secondary_weight: 1.0,
        ..Params::default()
    };
    assert_eq!(
        rank("context limit", &docs, &even, 10, 1)[0].path,
        "test/test_limit.ml"
    );
    // ... and it does when the query asks for tests
    let hits = rank("context limit tests", &docs, &Params::default(), 10, 1);
    assert_eq!(hits[0].path, "test/test_limit.ml");
}

#[test]
fn nothing_matches_or_empty_query_gives_nothing() {
    let docs = [doc("a.rs", "hello world")];
    assert!(rank("absent", &docs, &Params::default(), 10, 3).is_empty());
    assert!(rank("  ,; ", &docs, &Params::default(), 10, 3).is_empty());
    assert!(rank("hello", &[], &Params::default(), 10, 3).is_empty());
}

#[test]
fn top_and_lines_cap_output() {
    let docs: Vec<Doc> = (0..5)
        .map(|i| {
            doc(
                &format!("{i}.txt"),
                "needle one\nneedle two\nneedle three\nhay",
            )
        })
        .collect();
    let hits = rank("needle", &docs, &Params::default(), 2, 2);
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().all(|h| h.lines.len() == 2));
    // equal scores keep input order
    assert_eq!(paths(&hits), ["0.txt", "1.txt"]);
}
