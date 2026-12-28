//! A linter on a lossless syntax tree that never tries to understand what the code means.
//!
//! Use [`parse`] for the tree alone, or [`Linter`] to check files with the linter configs they already have.

pub mod adapter;
mod config;
mod gradle;
mod js_eval;
pub mod lex;
mod modules;
mod rule;
mod statics;
pub mod tree;
pub mod walk;
mod xml;

pub use config::{Resolved, Unsupported};
pub use lex::{FileType, parse};
pub use rule::{Diagnostic, Fix, Severity};

use rayon::prelude::*;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Default)]
pub struct Options {
    /// `(tool, path)`. When empty, configs are searched from each file
    pub configs: Vec<(Option<String>, PathBuf)>,
    pub adapters: Vec<adapter::Adapter>,
}

#[derive(Default, Debug)]
pub struct Input {
    pub path: PathBuf,
    /// None means read the file
    pub content: Option<Vec<u8>>,
}

#[derive(Debug)]
pub enum Outcome {
    Clean,
    /// A kind of file astint does not support
    Skipped,
    Violations(Vec<Diagnostic>),
    SyntaxError { line: usize, column: usize, message: String },
    Failed(String),
}

#[derive(Debug)]
pub struct Report {
    pub path: PathBuf,
    pub outcome: Outcome,
    pub resolved: Option<Arc<Resolved>>,
}

pub struct Linter {
    resolver: config::Resolver,
}

impl Linter {
    pub fn new(options: Options) -> Result<Self, String> {
        let resolver = config::Resolver::new(options.adapters, &options.configs)?;
        Ok(Linter { resolver })
    }

    pub fn resolve(&self, path: &Path) -> Result<Arc<Resolved>, String> {
        self.resolver.resolve(&std::path::absolute(path).map_err(|e| e.to_string())?)
    }

    /// Returns the reports in the same order as the inputs.
    pub fn run(&self, inputs: Vec<Input>) -> Vec<Report> {
        inputs
            .into_par_iter()
            .map(|input| {
                // A bug hit by one file must not stop the others from being checked
                let checked = catch_unwind(AssertUnwindSafe(|| self.check(&input)));
                let (outcome, resolved) = checked.unwrap_or_else(|_| (Outcome::Failed(format!("{}: internal error", input.path.display())), None));
                Report { path: input.path, outcome, resolved }
            })
            .collect()
    }

    fn check(&self, input: &Input) -> (Outcome, Option<Arc<Resolved>>) {
        // Without an extension, decide by the shebang
        let named = FileType::from_path(&input.path);
        let mut read = None;
        if named.is_none_or(|t| t == FileType::Shell) && (named.is_some() || input.path.extension().is_none()) && input.content.is_none() {
            match std::fs::read(&input.path) {
                Ok(b) => read = Some(b),
                Err(e) => return (Outcome::Failed(e.to_string()), None),
            }
        }
        let content = input.content.as_ref().or(read.as_ref());
        let shebang = content.filter(|c| c.starts_with(b"#!")).map(|c| FileType::from_shebang(c));
        let ty = match (named, shebang) {
            // Even with `.sh`, zsh and fish scripts have a different grammar
            (Some(FileType::Shell), Some(None)) => None,
            (Some(t), _) => Some(t),
            (None, s) if input.path.extension().is_none() => s.flatten(),
            _ => None,
        };
        let Some(ty) = ty else {
            return (Outcome::Skipped, None);
        };
        let content = content.map(Vec::as_slice);
        let resolved = match self.resolve(&input.path) {
            Ok(r) => r,
            Err(e) => return (Outcome::Failed(e), None),
        };
        let outcome = match content {
            Some(c) => self.lint(c, ty, &resolved),
            None => match std::fs::read(&input.path) {
                Ok(b) => self.lint(&b, ty, &resolved),
                Err(e) => Outcome::Failed(e.to_string()),
            },
        };
        (outcome, Some(resolved))
    }

    fn lint(&self, src: &[u8], ty: FileType, resolved: &Resolved) -> Outcome {
        // An encrypted file does not contain what its extension says
        if src.starts_with(b"$ANSIBLE_VAULT;") {
            return Outcome::Skipped;
        }
        if !supported_encoding(src) {
            return Outcome::Failed("unsupported encoding: convert it to UTF-8".into());
        }
        let tree = match parse(src, ty) {
            Ok(t) => t,
            Err(e) => {
                let (offset, message) = match rule::conflict_marker(src) {
                    Some(o) => (o, "unresolved merge conflict: resolve it and remove the markers".into()),
                    None => (e.offset.min(src.len()), e.message),
                };
                let line_start = src[..offset].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
                let line = src[..offset].iter().filter(|&&b| b == b'\n').count() + 1;
                let column = String::from_utf8_lossy(&src[line_start..offset]).chars().count() + 1;
                return Outcome::SyntaxError { line, column, message };
            }
        };
        let mut found = resolved.rules.run(&tree);
        if !found.is_empty() {
            let skipped = self.resolver.skipped_tools(resolved, src);
            found.retain(|d| !d.rule.split('/').next().is_some_and(|t| skipped.contains(&t)));
        }
        if found.is_empty() { Outcome::Clean } else { Outcome::Violations(found) }
    }
}

/// In Shift_JIS, the second byte can look like `\` or `{`, which would break the parse.
fn supported_encoding(src: &[u8]) -> bool {
    if std::str::from_utf8(src).is_ok() {
        return !src.contains(&0);
    }
    let mut i = 0;
    while i < src.len() {
        let high = |k: usize| src.get(k).is_some_and(|b| (0xa1..=0xfe).contains(b));
        i += match src[i] {
            0 => return false,
            0x01..=0x7f => 1,
            0x8e if high(i + 1) => 2,
            0x8f if high(i + 1) && high(i + 2) => 3,
            _ if high(i) && high(i + 1) => 2,
            _ => return false,
        };
    }
    true
}
