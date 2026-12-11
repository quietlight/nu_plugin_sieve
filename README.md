# nu_plugin_sieve

Ranked local search for agents working in nushell, over code (Rust, Go,
OCaml, nushell, Python, Julia and more) and Markdown notes:

```nu
sieve 'queue priority'                    # top 5 files under ., 3 lines each
sieve readConfig src -n 3 -l 1            # 3 files under src/, 1 line each
sieve 'retry backoff' lib/transport.ml    # the best lines of one file
sieve 'release checklist' -t docs         # Markdown and text only
sieve 'session resume' -l 0 -n 500        # paths only, up to 500
sieve '"ENV_CONVERSIONS" to_string'       # must contain the quoted text
```

An agent searching with grep gets every matching line in file order and pays
for each one in tokens. `sieve` returns the few files most likely to answer,
ranked by BM25F, each with the lines that best answer the query and the
definition or section each line sits in (copies of a shown file are listed
under it as "similar lines in …"). The top hit of three searches:

```
lib/handoff.mli 5.6
  1: (** [--handoff] prompt assembly: carries work from a finished session into a
crates/nu-cmd-base/src/hook.rs 21.1
  44 (in eval_pre_prompt_hooks): let hook = engine_state.get_config().hooks.pre_prompt.clone();
  72 (in eval_repl_hooks): let hook = engine_state.get_config().hooks.env_change.clone();
run_external.rs 5.7
  181 (in run): // Configure environment variables.
  182 (in run): let envs = env_to_strings(engine_state, stack)?;
```

Each call also writes one line to stderr saying how much was left unshown, so
an agent can stop or ask for more instead of re-searching by other means:

```
sieve: 5 of 2195 files matched; 1st scores 18.3, 5th scores 12.2; -n 50 for more
sieve: 0 of 7 files matched; skipped 12 data files (csv 9, log 3): -t csv to search them
```

"Matched" means the file contains any query word, so for a prose query the
count is large and the fall in score from 1st to last is the more useful
signal.

## Output

Text by default, because that is what an agent reads best: op runs nu with
`--table-mode none`, where a table hides nested lists as `[list 3 items]`.
For pipelines, `--table` returns

```
table<path, score, lines: table<line, within, text>, similar: list<path>>
```

`-n` is 1–50 files with lines, or up to 500 with `-l 0` (paths only). `-l` is
0–20 lines per file. Long lines are cut to about 160 characters around the
part with the most query words, at word boundaries, and runs of spaces are
squeezed.

## Choosing what to search

Garbage in, garbage out. By default sieve skips files that are data, not
text a person wrote: csv, tsv, jsonl, logs, html, xml, svg, notebooks,
lockfiles (`Cargo.lock`, `go.sum`, …), minified files, `.bak`/`.orig`, and
generated code (`Code generated … DO NOT EDIT`, `@generated`). The stderr
line says how many were skipped when that matters.

- `-t/--type` picks file types: extensions (`-t md -t go`), languages
  (`rust`, `go`, `ocaml`, `nu`, `python`, `julia`, …) or the groups `code`
  and `docs`. Naming a data type (`-t csv`) brings it back.
- `-x/--exclude` drops paths by gitignore-style glob: `-x 'provenance/**'`.
- A `.sieveignore` file, in gitignore syntax, does the same for every search
  under its directory: the place to put a repo's own junk once.
- `.gitignore` and `.ignore` are honoured, even outside a git checkout.
- A file given as the root is always searched, whatever its type, and its
  lines are ranked against each other.

## How it ranks

- **Tokens that suit code.** An identifier yields itself and its parts:
  `readConfigURL` → `readconfigurl read config url`, and `skraak_duckdb`,
  `kebab-case` and `snake_case` split likewise. A compound query word weighs
  one word in all: the whole name half, its parts the other half. Words are
  lightly stemmed, so `denies`, `denied` and `deny` match.
- **Abbreviations.** `environment` also finds `env`, `configuration` finds
  `cfg` and `config`, `repository` finds `repo`, and so on for about fifty
  groups common in code. The other spellings weigh half and have their own
  idf, so `env` helps where it is rare and barely counts where it is
  everywhere.
- **Stopwords.** "how does the … work" words are dropped, unless the query
  is only stopwords.
- **Phrases.** Text in double quotes, or a name joined by `.`, `::` or `/`
  (`std::env`, `skraak.duckdb`, `lib/gate.ml`), must appear as written
  (ignoring case) in a file's text or path for the file to match.
- **BM25F.** Three fields, each with its own length normalisation, summed
  before one saturation (Robertson & Zaragoza): the path (×3), titles (×3),
  and the body. Titles are definitions in code (`pub fn extract_tar`,
  `let%expect_test`, `export def count-files`, `CREATE TABLE`), the first
  comment or docstring of a file, and in Markdown the headings and
  front-matter `title:`. Definitions are found by keyword rules, not a
  parser.
- **Markdown is read as Markdown.** Headings are titles, `#` lines inside
  code fences are not, and each line knows the section it sits in.
- **Secondary paths rank lower.** Tests (`test/`, `*_test.go`,
  `test_*.py`, …), `vendor/`, `third_party/`, `node_modules/`, `attic/`,
  `archive/` and `deprecated/` count half, unless the query mentions tests.
- **Two levels.** Files are ranked first; then the lines of each top file are
  scored the same way to choose which to show. Lines below half the best
  line's score are left out, and so are import lines, unless nothing better
  is there. Lines that are the same apart from their numbers show once.
- **Copies fold.** Files whose shown lines are the same but for their
  numbers (run outputs, seeds, versions of one script) fold into the first,
  listed as "similar lines in …", and the next distinct file takes their
  place.
- **No index.** Every call walks the tree, in parallel, so results are never
  stale: about 65 ms on a 900-file notes repo, 100 ms on nushell's 2,200
  files.

## Measures

On op's own repo, four questions' output size:

| query | grep, any word | grep, all words on one line | sieve (5 files × 2 lines) |
|---|---|---|---|
| sensitive path | 71,310 chars | 2,077 | 626 |
| plugin registry | 21,467 | 2,852 | 886 |
| session resume parent | 89,414 | 2,557 | 705 |
| context limit handoff | 39,181 | 342 | 498 |

"All words on one line" is no substitute for ranking: it stays small by
dropping files whose words are spread over several lines.

For relevance, `eval/op.nu` asks 16 questions about op's source, each with
the module that answers it, and records where that file lands:

| method | right file 1st | right file in top 5 |
|---|---|---|
| rg, files sorted by number of matches | 2 | 7 |
| rg, files sorted by distinct query words | 10 | 14 |
| sieve | 16 | 16 |

Treat this as a smoke test: the same person wrote the questions and the
answers. A wider local set (56 questions over Go, Julia, Markdown notes, nu,
OCaml, Python and Rust repos) puts the right file first for 39 and in the
top 5 for 55, where rg by distinct words manages 19 and 42.

## A narrow capability

The point is to give an agent search without handing it `rg`, whose `--pre`
flag runs arbitrary programs. `sieve` reads files under one root and does
nothing else: no other programs, no network, no writes. Because op's gate
checks script text, it never sees the paths a plugin finds while walking, so
the plugin applies op's own file rules itself:

- it refuses to search inside a dot-directory (`~/.ssh`, `.git`) or under
  `/proc`, `/sys` or `/dev`, or a key-like file given as the root;
- it skips dot-files, ignored paths and key-like names (`id_rsa*`, `*.pem`,
  `*.p12`, `*.pfx`, `*.key`, `terraform.tfstate*`);
- it does not follow symlinks, so it stays under the root;
- it skips binary files, non-UTF-8 files and files over 1 MiB;
- it returns at most 50 files × 20 lines (or 500 paths), and stops with an
  error, rather than cutting silently, past 50,000 files.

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

## Code

- `src/tokenize.rs`: words, identifier splitting, stemming.
- `src/format.rs`: file kinds, data and generated files, the line reader
  (titles, scopes, imports, Markdown sections, code fences).
- `src/score.rs`: queries (stopwords, abbreviations, phrases), BM25F, line
  scoring.
- `src/ranking.rs`: ranking files, choosing their lines, folding copies.
- `src/snippet.rs`: cutting long lines around their matches.
- `src/walk.rs`: the safe walk, filters and ignore files.
- `src/lib.rs`: `search`, the text renderer and the nu plugin.

## Develop

```nu
cargo test
cargo clippy --all-targets -- -D warnings
cargo run --release --example try -- ~/some/repo 'some words' 5 2   # without nu
nu eval/op.nu
```

## License

MIT. See [LICENSE](LICENSE).
