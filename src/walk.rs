//! Finding the files to search, within the same lines op draws for its own
//! file tools (`op/lib/gate.ml`).
//!
//! op's nu gate checks script *text*, so a path the plugin finds while
//! walking is never seen by it. The plugin therefore enforces the rules
//! itself:
//!
//! - the root may not be, or be inside, a dot-directory (`~/.ssh`, `.git`)
//!   or a kernel filesystem (`/proc`, `/sys`, `/dev`);
//! - below the root, dot-files and dot-directories are skipped, as are
//!   gitignored paths and key-like file names (`id_rsa`, `*.pem`);
//! - symlinks are not followed, so the walk stays under the root;
//! - files over a size cap, binary files and non-UTF-8 files are skipped,
//!   and the walk stops at a file-count cap.
//!
//! What it skips for relevance rather than safety (data files, `--type`,
//! `--exclude`, `.sieveignore`) is decided here too, so skipped files are
//! never read.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;

use crate::format::{Types, extension};

/// Caps on how much one search reads.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_file_bytes: u64,
    pub max_files: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_file_bytes: 1 << 20,
            max_files: 50_000,
        }
    }
}

/// A file to search: its path relative to the root (with `/`), and absolute.
#[derive(Debug, Clone)]
pub struct File {
    pub rel: String,
    pub abs: PathBuf,
}

/// The files found, whether the walk stopped at `max_files`, and how many
/// data files of each kind (extension, or lockfile name) a default search
/// passed over.
#[derive(Debug)]
pub struct Walk {
    pub files: Vec<File>,
    pub truncated: bool,
    pub skipped: BTreeMap<String, usize>,
}

/// Resolve `root` (following symlinks once, here) and refuse protected
/// places. The root may be a directory or one file.
pub fn check_root(root: &Path) -> Result<PathBuf, String> {
    let canon = root
        .canonicalize()
        .map_err(|e| format!("cannot open {}: {e}", root.display()))?;
    if !canon.is_dir() && !canon.is_file() {
        return Err(format!("not a directory or file: {}", canon.display()));
    }
    if canon.is_file()
        && canon
            .file_name()
            .is_some_and(|n| is_sensitive_name(&n.to_string_lossy()))
    {
        return Err(format!(
            "refusing to search a key-like file: {}",
            canon.display()
        ));
    }
    for c in canon.components() {
        if let Component::Normal(name) = c
            && name.to_string_lossy().starts_with('.')
        {
            return Err(format!(
                "refusing to search inside a dot-directory: {}",
                canon.display()
            ));
        }
    }
    if ["/proc", "/sys", "/dev"]
        .iter()
        .any(|p| canon.starts_with(p))
    {
        return Err(format!(
            "refusing to search a kernel filesystem: {}",
            canon.display()
        ));
    }
    Ok(canon)
}

/// Key- and credential-like file names that do not start with a dot (those
/// that do are already skipped as hidden). Mirrors op's `sensitive_path_re`.
pub fn is_sensitive_name(name: &str) -> bool {
    let name = name.to_lowercase();
    const PREFIXES: &[&str] = &["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];
    const SUFFIXES: &[&str] = &[".pem", ".p12", ".pfx", ".key"];
    PREFIXES.iter().any(|p| name.starts_with(p))
        || SUFFIXES.iter().any(|s| name.ends_with(s))
        || name.contains("terraform.tfstate")
}

/// What to walk past, besides what is always skipped.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// Which file types to search (`--type`).
    pub types: Types,
    /// Gitignore-style globs to skip (`--exclude`): `attic`, `*.sql`,
    /// `exp1*/`.
    pub exclude: Vec<String>,
}

/// Walk `root` (already checked by `check_root`) in file-name order, so
/// results are stable from run to run. A file root is the only file.
///
/// Besides `.gitignore`, `.ignore` and git's excludes, a `.sieveignore` file
/// (same syntax) in any directory is honoured: a place to list a repo's
/// generated or archived files once, for sieve alone.
pub fn files(root: &Path, limits: &Limits, filter: &Filter) -> Result<Walk, String> {
    // one file, named on purpose: searched whatever its type or ignore rules
    if root.is_file() {
        let name = root.file_name().map(|n| n.to_string_lossy().into_owned());
        return Ok(Walk {
            files: name
                .map(|rel| File {
                    rel,
                    abs: root.to_path_buf(),
                })
                .into_iter()
                .collect(),
            truncated: false,
            skipped: BTreeMap::new(),
        });
    }
    let mut overrides = OverrideBuilder::new(root);
    for glob in &filter.exclude {
        overrides
            .add(&format!("!{}", glob.trim_start_matches('!')))
            .map_err(|e| format!("bad --exclude glob {glob:?}: {e}"))?;
    }
    let overrides = overrides.build().map_err(|e| e.to_string())?;
    let walker = WalkBuilder::new(root)
        .hidden(true)
        .ignore(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .parents(true)
        .require_git(false) // honour .gitignore even outside a git checkout
        .add_custom_ignore_filename(".sieveignore")
        .overrides(overrides)
        .follow_links(false)
        .max_filesize(Some(limits.max_file_bytes))
        .sort_by_file_name(|a, b| a.cmp(b))
        .build();
    let mut skipped = BTreeMap::new();
    let mut found = walker
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter(|e| !is_sensitive_name(&e.file_name().to_string_lossy()))
        .filter_map(|e| {
            let rel = e.path().strip_prefix(root).ok()?;
            Some(File {
                rel: rel.to_string_lossy().replace('\\', "/"),
                abs: e.path().to_path_buf(),
            })
        })
        .filter(|f| {
            let admitted = filter.types.admits(&f.rel);
            if !admitted && filter.types == Types::Default {
                let kind = extension(&f.rel)
                    .unwrap_or_else(|| f.rel.rsplit('/').next().unwrap_or("").to_string());
                *skipped.entry(kind).or_insert(0) += 1;
            }
            admitted
        });
    let files: Vec<File> = found.by_ref().take(limits.max_files).collect();
    let truncated = found.next().is_some();
    Ok(Walk {
        files,
        truncated,
        skipped,
    })
}

/// The file's text, or `None` if it is unreadable, over `max_bytes`, binary
/// (a NUL byte in the first 8 KiB) or not UTF-8.
pub fn read_text(path: &Path, max_bytes: u64) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 > max_bytes || bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_like_names_are_sensitive() {
        for name in [
            "id_rsa",
            "id_ed25519.pub",
            "server.pem",
            "cert.P12",
            "tls.key",
            "terraform.tfstate.backup",
        ] {
            assert!(is_sensitive_name(name), "{name}");
        }
        for name in ["main.rs", "keys.md", "identity.rs", "README"] {
            assert!(!is_sensitive_name(name), "{name}");
        }
    }

    #[test]
    fn kernel_filesystems_are_refused() {
        assert!(check_root(Path::new("/proc")).is_err());
    }

    #[test]
    fn missing_root_is_an_error() {
        assert!(check_root(Path::new("/no/such/dir/for/sieve")).is_err());
    }
}
