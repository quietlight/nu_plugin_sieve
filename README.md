# nu_plugin_sieve

Ranked code search for agents working in nushell:

```nu
sieve 'queue priority' | to yaml      # top 5 files under the current directory
sieve readConfig src -n 3 -l 1        # 3 files under src/, 1 line each
sieve 'session resume' -l 0 | get path
#  → table<path, score, lines>   (lines are 'N: text')
```

An agent searching with grep gets every matching line in file order and pays
for each one in tokens. `sieve` returns the few files most likely to answer,
ranked by BM25F, each with its best-matching lines.

Each call also writes one line to stderr saying how much was left unshown, so
an agent can stop or ask for more instead of re-searching by other means:

```
sieve: 5 of 2195 files matched; 1st scores 18.3, 5th scores 12.2; -n 50 for more
sieve: 2 of 2 files matched
```

The table stays plain for pipelines; op's nu tool returns stdout and stderr
together, so the agent sees the line. "Matched" means the file contains any
query word, so for a prose query the count is large and the fall in score
from 1st to last is the more useful signal. `-n` above 50 is an error that
says to narrow the query or search a subdirectory.

On op's own repo (lib, bin, test, docs and skills), four questions' output:

| query | grep, any word | grep, all words on one line | sieve (5 files × 2 lines) |
|---|---|---|---|
| sensitive path | 71,310 chars | 2,077 | 665 |
| plugin registry | 21,467 | 2,852 | 812 |
| session resume parent | 89,414 | 2,557 | 629 |
| context limit handoff | 39,181 | 342 | 624 |

The last row shows why "all words on one line" is no substitute for ranking:
it stays small by dropping files whose words are spread over several lines.
A search takes about 20 ms.

For relevance, `eval/op.nu` asks 16 questions about op's source, each with
the module that answers it, and records where that file lands:

| method | right file 1st | right file in top 5 |
|---|---|---|
| rg, files sorted by number of matches | 2 | 7 |
| rg, files sorted by distinct query words | 11 | 14 |
| sieve | 16 | 16 |

Treat this as a smoke test. The same person wrote the questions and the
answers, and the stemming and test demotion were added after seeing it,
when sieve scored 15 and 16. A fair eval needs questions from real agent
sessions.

## How it ranks

- **Tokens that suit code.** An identifier yields itself and its parts:
  `readConfigURL` → `readconfigurl read config url`, so word queries find
  compound names and exact names still score highest. Words are lightly
  stemmed, so `denies`, `denied` and `deny` match, and so do `truncate`,
  `truncated` and `truncation`.
- **BM25.** Rare terms count more than common ones, short files more than
  long ones, and repeated matches have diminishing returns.
- **BM25F boosts.** A match in the file path or in a definition's name
  (`pub fn extract_tar`, `export def count-files`) counts 5×, following
  Sourcegraph's [Keeping it boring (and relevant) with
  BM25F](https://sourcegraph.com/blog/keeping-it-boring-and-relevant-with-bm25f).
  Definitions are found with a simple keyword rule, not a parser.
- **Tests rank below code.** Files under `test/`, `tests/` or `spec/`, or
  named `test_*`, `*_test` or `*.test.*`, count half, unless the query
  mentions tests.
- **Two levels.** Files are ranked first, then the lines inside each top
  file are scored the same way, with less weight on line length, to choose
  which lines to show. Lines under half the best line's score are left out.
- **No index.** Every call walks the tree, so results are never stale.

## A narrow capability

The point is to give an agent search without handing it `rg`, whose `--pre`
flag runs arbitrary programs. `sieve` reads files under one directory and
does nothing else: no other programs, no network, no writes. Because op's gate
checks script text, it never sees the paths a plugin finds while walking, so
the plugin applies op's own file rules itself:

- it refuses to search inside a dot-directory (`~/.ssh`, `.git`) or under
  `/proc`, `/sys` or `/dev`;
- it skips dot-files, gitignored paths (honoured even outside a git
  checkout) and key-like names (`id_rsa*`, `*.pem`, `*.p12`, `*.pfx`,
  `*.key`, `terraform.tfstate*`);
- it does not follow symlinks, so it stays under the root;
- it skips binary files, non-UTF-8 files and files over 1 MiB;
- it returns at most 50 files × 20 lines, with each line cut to 160
  characters, and stops with an error (rather than cutting silently) past
  50,000 files.

## Install

Needs Rust and nushell 0.117.x. The plugin protocol is locked to nu's minor
version, so the plugin's `nu-plugin`/`nu-protocol` versions must match your nu.

```nu
cargo install --path . --locked
plugin add ~/.cargo/bin/nu_plugin_sieve
plugin use sieve
```

For op, list `sieve` in a profile's `plugins`: op finds `nu_plugin_sieve` on
`PATH` and registers it itself.

## Develop

```nu
cargo test
cargo clippy --all-targets -- -D warnings
cargo run --release --example try -- ~/some/repo 'some words' 5 2   # without nu
```

## License

MIT. See [LICENSE](LICENSE).
