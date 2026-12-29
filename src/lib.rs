//! A linter on a lossless syntax tree that never tries to understand what the code means.
//!
//! Use [`parse`] for the tree alone, or [`Linter`] to check files with the linter configs they already have.

pub mod adapter;
mod config;
mod gradle;
mod js_eval;
pub mod lex;
mod modules;
mod own;
mod pair;
mod rule;
mod statics;
pub mod syntax;
pub mod tree;
pub mod walk;
mod xml;

pub use config::{Resolved, Unsupported};
pub use lex::doc::DocStyle;
pub use lex::{FileType, parse};
pub use own::Level;
pub use rule::{Diagnostic, Fix, Severity};

use rayon::prelude::*;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct Options {
    /// `(tool, path)`. When empty, the configs of the real tools are searched from each file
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
    /// A kind of file astint does not support, or one excluded in `.astint.toml`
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
    options: Options,
    own: own::Store,
    signatures: pair::Store,
    /// Per list of adapters added by `.astint.toml`. Most of the time there is only the empty one
    resolvers: Mutex<HashMap<Vec<PathBuf>, Arc<config::Resolver>>>,
}

impl Linter {
    pub fn new(options: Options) -> Result<Self, String> {
        let resolver = config::Resolver::new(options.adapters.clone(), &options.configs)?;
        Ok(Linter { options, own: Default::default(), signatures: Default::default(), resolvers: Mutex::new([(vec![], Arc::new(resolver))].into()) })
    }

    pub fn resolve(&self, path: &Path) -> Result<Arc<Resolved>, String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        let own = self.own(&path)?;
        self.resolver(&own)?.resolve(&path, &own)
    }

    /// The `level` in `.astint.toml` for this file.
    pub fn level(&self, path: &Path) -> Result<Option<Level>, String> {
        Ok(self.own(&std::path::absolute(path).map_err(|e| e.to_string())?)?.level())
    }

    /// The `.astint.toml` that excludes this file, if any.
    pub fn excluded(&self, path: &Path) -> Result<Option<PathBuf>, String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        Ok(self.own(&path)?.excluded(&path).map(Path::to_path_buf))
    }

    /// How docstrings are written around this file, and which config says so.
    pub fn doc_style(&self, path: &Path) -> Result<(DocStyle, Option<PathBuf>), String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        let own = self.own(&path)?;
        if let Some((s, file)) = own.doc_style() {
            return Ok((s, Some(file.into())));
        }
        Ok(self.resolver(&own)?.doc_style(&path).map_or((DocStyle::default(), None), |(s, f)| (s, Some(f))))
    }

    /// Whether `.astint.toml` compares anything with documentation here.
    pub fn uses_docs(&self, path: &Path) -> bool {
        std::path::absolute(path).ok().and_then(|p| self.own(&p).ok()).is_some_and(|o| o.pairs().iter().any(|p| p.uses_docs()))
    }

    fn own(&self, path: &Path) -> Result<Arc<own::Own>, String> {
        self.own.of(path)
    }

    fn resolver(&self, own: &own::Own) -> Result<Arc<config::Resolver>, String> {
        let added = own.adapters();
        let key: Vec<PathBuf> = added.iter().map(|a| a.0.clone()).collect();
        let mut all = self.resolvers.lock().unwrap();
        if let Some(r) = all.get(&key) {
            return Ok(r.clone());
        }
        // Those given on the command line win
        let given = &self.options.adapters;
        let adapters = given.iter().chain(added.iter().map(|a| &a.1).filter(|a| !given.iter().any(|g| g.name == a.name))).cloned().collect();
        let r = Arc::new(config::Resolver::new(adapters, &self.options.configs)?);
        all.insert(key, r.clone());
        Ok(r)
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
        let excluded = match self.excluded(&input.path) {
            Ok(x) => x.is_some(),
            Err(e) => return (Outcome::Failed(e), None),
        };
        if excluded {
            return (Outcome::Skipped, None);
        }
        let resolved = self.resolve(&input.path);
        // Broken syntax is worth reporting even if the config cannot be read
        let rules = resolved.as_ref().map_or_else(|_| Arc::default(), Arc::clone);
        let outcome = match content {
            Some(c) => self.lint(c, ty, &rules, &input.path),
            None => match std::fs::read(&input.path) {
                Ok(b) => self.lint(&b, ty, &rules, &input.path),
                Err(e) => Outcome::Failed(e.to_string()),
            },
        };
        match (outcome, resolved) {
            (o @ Outcome::SyntaxError { .. }, r) => (o, r.ok()),
            (_, Err(e)) => (Outcome::Failed(e), None),
            (o, Ok(r)) => (o, Some(r)),
        }
    }

    fn pairs(&self, tree: &tree::Tree, path: &Path) -> Vec<Diagnostic> {
        let Ok(path) = std::path::absolute(path) else { return vec![] };
        let Ok(own) = self.own(&path) else { return vec![] };
        let lang = rule::lang_name(tree.nodes[0].lang);
        let mut out = Vec::new();
        let style = if tree.nodes[0].lang == tree::Lang::Python && !own.pairs().is_empty() { self.doc_style(&path).map(|s| s.0).unwrap_or_default() } else { DocStyle::default() };
        for p in own.pairs().into_iter().filter(|p| p.def.langs.is_empty() || p.def.langs.iter().any(|l| l == lang)) {
            for f in p.check(tree, &path, &self.signatures, style) {
                let (line, column) = pair::position(tree.src, f.offset);
                let text = |l: usize| tree.src.split(|&b| b == b'\n').nth(l).unwrap_or(b"");
                // On the same line, or on the one before
                if [line - 1, line.saturating_sub(2)].into_iter().any(|l| memchr::memmem::find(text(l), b"astint-ignore").is_some()) {
                    continue;
                }
                let severity = if p.def.severity.as_deref() == Some("warn") { Severity::Warn } else { Severity::Error };
                let about = (pair::position(tree.src, f.span.0).0, pair::position(tree.src, f.span.1).0);
                out.push(Diagnostic { offset: f.offset, line, column, severity, rule: format!("{}/{}", adapter::DEFAULT, p.def.name), message: f.message, fix: None, own: true, about });
            }
        }
        out.sort_by_key(|d| d.offset);
        out
    }

    fn lint(&self, src: &[u8], ty: FileType, resolved: &Resolved, path: &Path) -> Outcome {
        // An encrypted file does not contain what its extension says
        if src.starts_with(b"$ANSIBLE_VAULT;") {
            return Outcome::Skipped;
        }
        if !supported_encoding(src) {
            if matches!(ty, FileType::Grammar(_)) {
                return Outcome::Skipped;
            }
            return Outcome::Failed("unsupported encoding: convert it to UTF-8".into());
        }
        let tree = match parse(src, ty) {
            Ok(t) => t,
            Err(e) => {
                let (offset, message) = match rule::conflict_marker(src) {
                    Some(o) => (o, "unresolved merge conflict: resolve it and remove the markers".into()),
                    None => (e.offset.min(src.len()), e.message),
                };
                let (line, column) = pair::position(src, offset);
                return Outcome::SyntaxError { line, column, message };
            }
        };
        let mut found = resolved.rules.run(&tree);
        if !found.is_empty() {
            let skipped = resolved.skipped_tools(src);
            found.retain(|d| !d.rule.split('/').next().is_some_and(|t| skipped.contains(&t)));
        }
        found.extend(self.pairs(&tree, path));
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
