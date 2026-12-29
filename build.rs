//! Prepares what would be slow to read on every start:
//! the built-in adapters as JSON, and the grammars as Rust structures.

#[path = "build/ebnf.rs"]
mod ebnf;
#[path = "build/generate.rs"]
mod generate;
#[path = "build/lr.rs"]
mod lr;

use std::path::{Path, PathBuf};
use std::{env, fs};

fn files(dir: &str, extension: &str) -> Vec<PathBuf> {
    println!("cargo::rerun-if-changed={dir}");
    let mut files: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == extension)).collect();
    files.sort();
    files
}

fn main() {
    println!("cargo::rerun-if-changed=build");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let read = |p: &Path| fs::read_to_string(p).unwrap();
    let adapters: Vec<serde_json::Value> = files("adapters", "toml").iter().map(|p| toml::from_str(&read(p)).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).collect();
    fs::write(out.join("adapters.json"), serde_json::to_string(&adapters).unwrap()).unwrap();
    let grammars = |dir, prefix: &str| files(dir, "ebnf").iter().map(|p| (format!("{prefix}{}", p.file_stem().unwrap().to_string_lossy()), read(p))).collect::<Vec<_>>();
    let grammars = [grammars("languages", ""), grammars("languages/spec", "spec/")].concat();
    let code = generate::generate(&grammars).unwrap_or_else(|e| panic!("{e}"));
    fs::write(out.join("languages.rs"), code.grammars).unwrap();
    fs::write(out.join("syntax.rs"), code.types).unwrap();
}
