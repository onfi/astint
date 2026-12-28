//! Reads real source files, and looks for lossy trees and false syntax errors.
//! find . -name '*.rb' | cargo run --profile quick --example corpus
use rayon::prelude::*;
use std::{collections::BTreeMap, io::Read, panic, path::Path};

fn check(f: &str) -> Option<(&str, usize, Option<String>)> {
    let ext = Path::new(f).extension()?.to_str()?;
    let ty = astint::FileType::from_path(Path::new(f))?;
    let src = std::fs::read(f).ok()?;
    Some(match panic::catch_unwind(|| astint::parse(&src, ty).map(|t| t.stringify() == src)) {
        Ok(Ok(true)) => (ext, 1, None),
        Ok(Ok(false)) => (ext, 3, Some(format!("LOSSY {f}"))),
        Ok(Err(e)) => {
            let line = src[..e.offset.min(src.len())].iter().filter(|&&b| b == b'\n').count() + 1;
            let enc = if std::str::from_utf8(&src).is_ok() { "" } else { " (not UTF-8)" };
            (ext, 2, Some(format!("ERR {ext} {f}:{line}: {}{enc}", e.message)))
        }
        Err(_) => (ext, 3, Some(format!("PANIC {f}"))),
    })
}

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).unwrap();
    let mut stat: BTreeMap<&str, [usize; 4]> = BTreeMap::new();
    for (ext, i, msg) in s.par_lines().filter_map(check).collect::<Vec<_>>() {
        let st = stat.entry(ext).or_default();
        st[0] += 1;
        st[i] += 1;
        if let Some(m) = msg {
            println!("{m}");
        }
    }
    for (k, [n, ok, e, bad]) in stat {
        eprintln!("{k:5} total={n} ok={ok} syntax_error={e} lossy_or_panic={bad}");
    }
}
