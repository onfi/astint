//! Measures where the time goes when checking a directory.
//! cargo run --profile quick --example profile <dir>
use astint::{Input, Linter, Options, Outcome, walk};
use rayon::prelude::*;
use std::time::Instant;

fn main() {
    let root: std::path::PathBuf = std::env::args().nth(1).expect("pass a directory").into();
    for round in 1..=3 {
        let t = Instant::now();
        let files = walk::files(std::slice::from_ref(&root));
        let walk = t.elapsed();
        let l = Linter::new(Options::default()).unwrap();
        // Configs load the first time a file needs them
        let t = Instant::now();
        files.par_iter().for_each(|f| drop(l.resolve(f)));
        let load = t.elapsed();
        let t = Instant::now();
        files.par_iter().for_each(|f| drop(l.resolve(f)));
        let lookup = t.elapsed();
        let inputs = files.iter().map(|f| Input { path: f.clone(), content: None }).collect();
        let t = Instant::now();
        let skipped = l.run(inputs).iter().filter(|r| matches!(r.outcome, Outcome::Skipped)).count();
        println!("run {round}, {} files ({skipped} skipped): walk {walk:.0?}, load configs {load:.0?}, look up again {lookup:.0?}, check {:.0?}", files.len(), t.elapsed());
    }
}
