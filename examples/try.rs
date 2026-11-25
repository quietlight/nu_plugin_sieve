//! Try `search` without nu: `cargo run --release --example try -- <dir> <query> [top] [lines]`

use std::time::Instant;

use nu_plugin_sieve::{Options, search};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [root, query, rest @ ..] = args.as_slice() else {
        eprintln!("usage: try <dir> <query> [top] [lines]");
        std::process::exit(2);
    };
    let num = |i: usize, default| rest.get(i).and_then(|s| s.parse().ok()).unwrap_or(default);
    let opts = Options {
        top: num(0, 5),
        lines: num(1, 3),
        ..Options::default()
    };
    let start = Instant::now();
    match search(root.as_ref(), query, &opts) {
        Ok(found) => {
            for h in &found.hits {
                println!("{:6.2}  {}", h.score, h.path);
                for l in &h.lines {
                    println!("        {}: {}", l.number, l.text);
                }
            }
            if let Some(note) = found.note(50) {
                eprintln!("{note}");
            }
            eprintln!("({} ms)", start.elapsed().as_millis());
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
