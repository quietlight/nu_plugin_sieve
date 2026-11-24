# nu_plugin_sieve

Ranked code search for agents working in nushell. Status: **ranking core only**,
no plugin wiring yet.

An agent searching with grep gets every matching line in file order and pays
for each one in tokens. `sieve` aims to return the few files most likely to
answer a query, ranked by BM25F, each with its best-matching lines:

```nu
sieve 'queue priority'     # planned
#  → table<path, score, lines>
```

## How it ranks

- **Tokens that suit code.** An identifier yields itself and its parts:
  `readConfigURL` → `readconfigurl read config url`, so word queries find
  compound names and exact names still score highest.
- **BM25.** Rare terms count more than common ones, short files more than
  long ones, and repeated matches have diminishing returns.
- **BM25F boosts.** A match in the file path or in a definition's name
  (`pub fn extract_tar`, `export def count-files`) counts 5×, following
  Sourcegraph's [Keeping it boring (and relevant) with
  BM25F](https://sourcegraph.com/blog/keeping-it-boring-and-relevant-with-bm25f).
  Definitions are found with a simple keyword rule, not a parser.
- **Two levels.** Files are ranked first, then the lines inside each top
  file are scored the same way to choose which lines to show.

## A narrow capability (planned)

The point is to give an agent search without handing it `rg`, whose `--pre`
flag runs arbitrary programs. The plugin will be read-only, run no other
programs and use no network. It will skip dot-files and gitignored paths, stay
under the directory it is given, and cap how much it returns.

## Develop

```nu
cargo test
cargo clippy --all-targets -- -D warnings
```

## License

MIT. See [LICENSE](LICENSE).
