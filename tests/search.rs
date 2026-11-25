//! `search` over a real directory tree, and the `sieve` command in an
//! in-process nu engine.

use std::fs;
use std::path::{Path, PathBuf};

use nu_plugin_sieve::walk::Limits;
use nu_plugin_sieve::{Options, SievePlugin, search};

/// A fresh directory under the system temp dir, removed on drop.
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sieve-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Tree(dir)
    }

    fn file(&self, rel: &str, contents: impl AsRef<[u8]>) -> &Self {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
        self
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Every place "needle" hides, of which only `src/needle.rs` and
/// `notes.md` may be found.
fn haystack(name: &str) -> Tree {
    let t = Tree::new(name);
    t.file("src/needle.rs", "pub fn find_needle() {}\n")
        .file("notes.md", "there is a needle somewhere\n")
        .file(".gitignore", "target/\n")
        .file("target/debug/needle.txt", "needle needle\n")
        .file(".env", "NEEDLE=secret\n")
        .file(".hidden/needle.rs", "needle\n")
        .file("keys/id_rsa", "needle\n")
        .file("keys/server.pem", "needle\n")
        .file("bin/needle.bin", b"needle\0\x01\x02")
        .file("latin1.txt", b"needle caf\xe9\n")
        .file("big.txt", format!("needle\n{}", "x".repeat(2 << 20)));
    t
}

fn paths(hits: &[nu_plugin_sieve::Hit]) -> Vec<&str> {
    hits.iter().map(|h| h.path.as_str()).collect()
}

#[test]
fn finds_only_what_it_may_read() {
    let t = haystack("only");
    let hits = search(
        t.path(),
        "needle",
        &Options {
            top: 50,
            ..Options::default()
        },
    )
    .unwrap();
    assert_eq!(hits.matched, 2);
    let hits = hits.hits;
    assert_eq!(paths(&hits), ["src/needle.rs", "notes.md"]);
    assert_eq!(hits[0].lines[0].text, "pub fn find_needle() {}");
    assert_eq!(hits[0].lines[0].number, 1);
}

#[test]
fn refuses_dot_directory_roots() {
    let t = haystack("dotroot");
    let err = search(&t.path().join(".hidden"), "needle", &Options::default()).unwrap_err();
    assert!(err.contains("dot-directory"), "{err}");
}

#[test]
fn refuses_a_file_root_and_an_empty_query() {
    let t = haystack("badargs");
    assert!(search(&t.path().join("notes.md"), "needle", &Options::default()).is_err());
    assert!(search(t.path(), "?!", &Options::default()).is_err());
}

#[test]
fn too_many_files_is_an_error_not_a_silent_cut() {
    let t = Tree::new("cap");
    for i in 0..4 {
        t.file(&format!("f{i}.txt"), "word\n");
    }
    let opts = Options {
        limits: Limits {
            max_files: 3,
            ..Limits::default()
        },
        ..Options::default()
    };
    let err = search(t.path(), "word", &opts).unwrap_err();
    assert!(err.contains("more than 3 files"), "{err}");
}

#[cfg(unix)]
#[test]
fn symlinks_are_not_followed_out_of_the_root() {
    let outside = Tree::new("outside");
    outside.file("secret.txt", "needle\n");
    let t = Tree::new("links");
    t.file("a.txt", "no match here\n");
    std::os::unix::fs::symlink(outside.path(), t.path().join("link")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), t.path().join("s.txt")).unwrap();
    assert!(
        search(t.path(), "needle", &Options::default())
            .unwrap()
            .hits
            .is_empty()
    );
}

// ── through nu ──────────────────────────────────────────────────────────────

use nu_plugin_test_support::PluginTest;

/// Run `script` with the plugin loaded; errors as their debug text.
fn nu(script: &str) -> Result<nu_protocol::Value, String> {
    let text = |e: nu_protocol::ShellError| format!("{e:?}");
    let mut test = PluginTest::new("sieve", SievePlugin.into()).map_err(text)?;
    let data = test.eval(script).map_err(text)?;
    data.into_value(nu_protocol::Span::test_data())
        .map_err(text)
}

#[test]
fn sieve_command_returns_a_table() {
    let t = haystack("nu");
    let script = format!("sieve needle '{}' -n 1 -l 1", t.path().display());
    let v = nu(&script).unwrap();
    let rows = v.as_list().unwrap();
    assert_eq!(rows.len(), 1);
    let row = rows[0].as_record().unwrap();
    assert_eq!(row.get("path").unwrap().as_str().unwrap(), "src/needle.rs");
    assert!(row.get("score").unwrap().as_float().unwrap() > 0.0);
    let lines = row.get("lines").unwrap().as_list().unwrap();
    assert_eq!(lines[0].as_str().unwrap(), "1: pub fn find_needle() {}");
}

#[test]
fn sieve_command_without_lines_has_no_lines_column() {
    let t = haystack("nolines");
    let v = nu(&format!("sieve needle '{}' -l 0", t.path().display())).unwrap();
    let row = v.as_list().unwrap()[0].as_record().unwrap().clone();
    let cols: Vec<&str> = row.columns().map(String::as_str).collect();
    assert_eq!(cols, ["path", "score"]);
}

#[test]
fn sieve_command_rejects_out_of_range_flags() {
    let t = haystack("flags");
    let err = nu(&format!("sieve needle '{}' -n 0", t.path().display())).unwrap_err();
    assert!(err.contains("--top must be 1-50"), "{err}");
    let err = nu(&format!("sieve needle '{}' -n 51", t.path().display())).unwrap_err();
    assert!(err.contains("narrow the query or search a subdirectory"), "{err}");
}
