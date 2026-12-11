# A small relevance eval for sieve, on op's own source.
#
# Each question is what an agent might search for; `gold` lists the modules
# whose .ml/.mli answer it (checked by hand with rg). Three rankings of the
# same repo are compared on where the first gold file lands:
#
#   rg_count     files ranked by total matches of any query word (rg --count-matches)
#   rg_distinct  files ranked by how many distinct query words they contain
#   sieve        BM25F
#
# and on output size: `rg -n -i` of all words (what an agent would read) vs
# `sieve` with default -n 5 -l 3, as the text it prints.
#
# Run: nu eval/op.nu   (needs rg on PATH and `plugin add` of nu_plugin_sieve)

const ROOT = '/home/david/ocaml/op'

const QUESTIONS = [
  [query gold];
  ['retry backoff http request' [transport]]
  ['edit replace text must match exactly once' [edit]]
  ['truncate nu output tail' [nu]]
  ['child environment variables allowlist' [nu_sandbox]]
  ['stop run when context limit reached' [agent]]
  ['validate image attachment size' [image]]
  ['load provider models json config' [config]]
  ['deny computed external command head' [gate_nu]]
  ['repeated denials escalation code red' [gate]]
  ['gemini generate content request' [google_generative_ai_adapter]]
  ['carry work into fresh session handoff' [handoff]]
  ['exit code classification result envelope' [run_report]]
  ['branch from parent id resume session' [session_resume]]
  ['read file line numbers offset limit' [read]]
  ['symlink toolbox for externals' [nu_sandbox]]
  ['render transcript for humans' [render]]
]

# 1-based rank of the first path whose module is in gold, or null
def first-gold [paths: list<string>, gold: list<string>] {
  let i = ($paths | enumerate | where {|p| ($p.item | path parse | get stem) in $gold } | get index | first 1)
  if ($i | is-empty) { null } else { ($i | first) + 1 }
}

def word-args [query: string] {
  $query | split row ' ' | each {|w| ['-e' $w] } | flatten
}

def rg-count [query: string] {
  cd $ROOT
  rg -i --count-matches ...(word-args $query) . | complete | get stdout | lines | parse '{path}:{n}'
  | update n { into int } | sort-by n --reverse | get path
}

def rg-distinct [query: string] {
  cd $ROOT
  $query | split row ' ' | each {|w| rg -i -l -e $w . | complete | get stdout | lines } | flatten
  | uniq --count | sort-by count --reverse | get value
}

def rg-chars [query: string] {
  cd $ROOT
  rg -n -i ...(word-args $query) . | complete | get stdout | str length
}

plugin use sieve

let rows = ($QUESTIONS | each {|q|
  {
    query: $q.query
    rg_count: (first-gold (rg-count $q.query) $q.gold)
    rg_distinct: (first-gold (rg-distinct $q.query) $q.gold)
    sieve: (first-gold (sieve $q.query $ROOT -n 50 -l 0 --table | get path) $q.gold)
    rg_chars: (rg-chars $q.query)
    sieve_chars: (sieve $q.query $ROOT | str length)
  }
})

def summary [col: string] {
  let ranks = ($rows | get $col)
  {
    method: $col
    top1: ($ranks | where {|r| $r != null and $r <= 1 } | length)
    top5: ($ranks | where {|r| $r != null and $r <= 5 } | length)
    mrr: ($ranks | each {|r| if $r == null { 0 } else { 1 / $r } } | math avg | math round --precision 2)
  }
}

print ($rows | table --expand)
print ([rg_count rg_distinct sieve] | each {|c| summary $c } | table)
print $"output chars, median: rg ($rows | get rg_chars | math median), sieve ($rows | get sieve_chars | math median)"
