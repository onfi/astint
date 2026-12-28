//! Converts the built-in adapters to JSON. Parsing TOML on every start would dominate the time for a few files.

use std::{env, fs, path::Path};

fn main() {
    println!("cargo::rerun-if-changed=adapters");
    let mut files: Vec<_> = fs::read_dir("adapters").unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "toml")).collect();
    files.sort();
    let all: Vec<serde_json::Value> = files
        .iter()
        .map(|p| toml::from_str(&fs::read_to_string(p).unwrap()).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
        .collect();
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("adapters.json"), serde_json::to_string(&all).unwrap()).unwrap();
}
