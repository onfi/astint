//! `.astint.toml`: how astint itself behaves, and rules added to those of the real linters.
//!
//! Every file from the checked one up to `/` counts. Where they disagree, the nearer one wins.

use crate::adapter::{self, Adapter, RuleDef};
use crate::lex::doc::DocStyle;
use crate::lex::{FileType, grammar, parse};
use crate::pair::{self, Pair};
use crate::rule::{Active, Severity};
use crate::tree::Kind;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const FILE: &str = ".astint.toml";

/// What the hooks stop for.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    /// Anything there is to fix
    All,
    /// Broken syntax only
    Syntax,
    Off,
}

impl Level {
    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(Value::String(s.into())).ok()
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::All => "all",
            Level::Syntax => "syntax",
            Level::Off => "off",
        }
    }
}

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields, default)]
struct Contents {
    exclude: Vec<String>,
    /// Files with more patterns to exclude, such as `.dockerignore`
    exclude_from: Vec<PathBuf>,
    adapters: Vec<PathBuf>,
    rule: Vec<Arc<RuleDef>>,
    pair: Vec<pair::Def>,
    /// Settings for some of the files, by pattern
    files: Map<String, Value>,
    // Those of `Part`. `flatten` would not report unknown keys
    level: Option<Level>,
    disable: Vec<String>,
    enable: Map<String, Value>,
    doc: Docs,
}

/// What can differ from file to file.
#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields, default)]
struct Part {
    level: Option<Level>,
    disable: Vec<String>,
    enable: Map<String, Value>,
    doc: Docs,
}

/// Index of the pattern in `File::patterns` that something depends on. None means every file.
type When = Option<usize>;

/// How documentation is written, for languages that leave it open.
#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields, default)]
struct Docs {
    python: Option<DocStyle>,
}

#[derive(Debug)]
pub struct File {
    pub path: PathBuf,
    /// The first one that says anything about a path decides
    exclude: Vec<Gitignore>,
    adapters: Vec<(PathBuf, Adapter)>,
    patterns: Vec<Gitignore>,
    /// The most specific first, and the one for every file last
    parts: Vec<(When, Part)>,
    rules: Vec<(When, Arc<RuleDef>)>,
    pairs: Vec<(When, Pair)>,
}

/// The files that apply in one place, nearest first.
#[derive(Debug, Default)]
pub struct Own {
    pub files: Vec<Arc<File>>,
    /// Per file and pattern: whether it matches the checked file
    matched: Vec<Vec<bool>>,
}

/// Patterns written like those in `.gitignore`.
fn patterns<'a>(dir: &Path, lines: impl IntoIterator<Item = &'a str>) -> Result<Gitignore, String> {
    let mut b = GitignoreBuilder::new(dir);
    for p in lines {
        b.add_line(None, p).map_err(|e| e.to_string())?;
    }
    b.build().map_err(|e| e.to_string())
}

fn read_ignore(p: &Path) -> Result<Gitignore, String> {
    let src = std::fs::read(p).map_err(|e| e.to_string())?;
    // Docker also accepts one per Dockerfile, such as `web.Dockerfile.dockerignore`
    let docker = p.to_string_lossy().ends_with(".dockerignore");
    let tree = parse(&src, FileType::Grammar(grammar::index(if docker { "dockerignore" } else { "gitignore" }).unwrap())).map_err(|e| e.message)?;
    let lines: Vec<String> = tree.children(0).filter(|&t| tree.nodes[t].kind == Kind::Tag).map(|t| String::from_utf8_lossy(tree.text(t)).into_owned()).collect();
    if !docker {
        return patterns(p.parent().unwrap(), lines.iter().map(String::as_str));
    }
    // In Docker every pattern starts from the directory of the file: `foo` is only the one at the top, and `**/foo` is any
    let lines: Vec<String> = lines
        .iter()
        .filter_map(|l| {
            let (not, p) = l.strip_prefix('!').map_or(("", l.as_str()), |p| ("!", p.trim_start()));
            let p = p.trim_start_matches("./").trim_matches('/');
            (!p.is_empty() && p != ".").then(|| format!("{not}/{p}"))
        })
        .collect();
    patterns(p.parent().unwrap(), lines.iter().map(String::as_str))
}

fn matches(g: &Gitignore, path: &Path) -> ignore::Match<()> {
    // It may come from a directory next to this one
    if !path.starts_with(g.path()) {
        return ignore::Match::None;
    }
    g.matched_path_or_any_parents(path, false).map(|_| ())
}

impl File {
    fn load(path: &Path) -> Result<Option<Self>, String> {
        let fail = |e: &str| format!("{}: cannot read config: {e}", path.display());
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return Ok(None),
            Err(e) => return Err(fail(&e.to_string())),
        };
        let contents: Contents = toml::from_str(&text).map_err(|e| fail(e.message()))?;
        let dir = path.parent().unwrap();
        let mut exclude = vec![patterns(dir, contents.exclude.iter().map(String::as_str)).map_err(|e| fail(&e))?];
        for p in contents.exclude_from.iter().rev() {
            if p.components().any(|c| c == std::path::Component::ParentDir) {
                return Err(fail(&format!("`exclude_from`: `{}` must be in this directory or below it", p.display())));
            }
            exclude.push(read_ignore(&dir.join(p)).map_err(|e| format!("{}: {e} (referenced from {})", dir.join(p).display(), path.display()))?);
        }
        let mut adapters = Vec::new();
        for p in &contents.adapters {
            let p = dir.join(p);
            let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e} (referenced from {})", p.display(), path.display()))?;
            adapters.push((p.clone(), adapter::parse(&text).map_err(|e| format!("{}: {e}", p.display()))?));
        }
        let mut globs = Vec::new();
        let mut when = |files: &[String]| -> Result<When, String> {
            if files.is_empty() {
                return Ok(None);
            }
            globs.push(patterns(dir, files.iter().map(String::as_str))?);
            Ok(Some(globs.len() - 1))
        };
        let mut parts = Vec::new();
        for (pattern, part) in contents.files {
            let bad = |e: String| fail(&format!("files.\"{pattern}\": {e}"));
            let part: Part = serde_json::from_value(part).map_err(|e| bad(e.to_string()))?;
            parts.push((pattern.len(), (when(std::slice::from_ref(&pattern)).map_err(bad)?, part)));
        }
        // Tables in TOML have no order, so the longest pattern counts as the most specific
        parts.sort_by_key(|p| std::cmp::Reverse(p.0));
        let mut parts: Vec<_> = parts.into_iter().map(|p| p.1).collect();
        parts.push((None, Part { level: contents.level, disable: contents.disable, enable: contents.enable, doc: contents.doc }));
        // A typo here would otherwise look like a rule that finds nothing
        let mut rules = Vec::new();
        for r in contents.rule {
            let bad = |e: String| fail(&format!("rule `{}`: {e}", r.name));
            check_common(&r.name, &r.message, &r.langs, r.severity.as_deref()).map_err(bad)?;
            if r.check.is_none() && r.patterns.is_empty() {
                return Err(bad("`match` is required".into()));
            }
            activate(&r, dir).map_err(bad)?;
            rules.push((when(&r.files).map_err(bad)?, r));
        }
        let mut pairs = Vec::new();
        for p in contents.pair {
            let name = p.name.clone();
            let bad = |e: String| fail(&format!("pair `{name}`: {e}"));
            check_common(&p.name, &p.message, &p.langs, p.severity.as_deref()).map_err(bad)?;
            pairs.push((when(&p.files).map_err(bad)?, Pair::new(p, dir).map_err(bad)?));
        }
        Ok(Some(File { path: path.into(), exclude, adapters, patterns: globs, parts, rules, pairs }))
    }
}

fn check_common(name: &str, message: &str, langs: &[String], severity: Option<&str>) -> Result<(), String> {
    if name.is_empty() || message.is_empty() {
        return Err("`name` and `message` are required".into());
    }
    if let Some(l) = langs.iter().find(|l| !crate::rule::is_lang(l)) {
        return Err(format!("unknown language `{l}`"));
    }
    if severity.is_some_and(|s| s != "error" && s != "warn") {
        return Err("`severity` must be `error` or `warn`".into());
    }
    Ok(())
}

fn activate(r: &Arc<RuleDef>, dir: &Path) -> Result<Active, String> {
    let severity = if r.severity.as_deref() == Some("warn") { Severity::Warn } else { Severity::Error };
    let options = r.options.iter().filter_map(|(k, o)| Some((k.clone(), o.value.clone().or(o.default.clone())?))).collect();
    let mut a = Active::new(adapter::DEFAULT, severity, r.clone(), options, dir)?;
    a.own = true;
    Ok(a)
}

impl Own {
    /// Leaves out what does not apply to one file. `path` must be below the directory this is for.
    fn matched(&self, path: &Path) -> Vec<Vec<bool>> {
        self.files.iter().map(|f| f.patterns.iter().map(|g| matches(g, path).is_ignore()).collect()).collect()
    }

    /// Whatever applies to the checked file, with the config it is from.
    fn active<'a, T: 'a>(&'a self, of: impl Fn(&'a File) -> &'a [(When, T)]) -> impl Iterator<Item = (usize, &'a T)> {
        let applies = |f: usize, w: When| w.is_none_or(|w| self.matched.get(f).is_some_and(|m| m[w]));
        self.files.iter().enumerate().flat_map(move |(i, f)| of(f).iter().filter(move |(w, _)| applies(i, *w)).map(move |(_, t)| (i, t)))
    }

    fn parts(&self) -> impl Iterator<Item = (&Part, &Path)> {
        self.active(|f| &f.parts).map(|(i, p)| (p, self.files[i].path.as_path()))
    }

    pub fn level(&self) -> Option<Level> {
        self.parts().find_map(|(p, _)| p.level)
    }

    pub fn doc_style(&self) -> Option<(DocStyle, &Path)> {
        self.parts().find_map(|(p, f)| Some((p.doc.python?, f)))
    }

    /// The file that excludes `path`, if any.
    pub fn excluded(&self, path: &Path) -> Option<&Path> {
        // A nearer file can bring something back with `!`
        let (f, m) = self.files.iter().flat_map(|f| f.exclude.iter().map(move |g| (f, matches(g, path)))).find(|(_, m)| !m.is_none())?;
        m.is_ignore().then_some(&f.path)
    }

    /// Whether the user turned a rule on or off. An empty `rule` asks about the tool as a whole.
    pub fn verdict(&self, tool: &str, rule: &str) -> Option<bool> {
        let full = format!("{tool}/{rule}");
        self.parts().find_map(|(p, _)| {
            if p.disable.iter().any(|d| d == tool || *d == full) {
                return Some(false);
            }
            (p.enable.contains_key(&full) || p.enable.get(tool) == Some(&Value::Bool(true))).then_some(true)
        })
    }

    /// `[enable]` as (rule, setting, file), leaving out what something nearer overrides.
    pub fn enabled(&self) -> Vec<(&str, &Value, &Path)> {
        let mut out: Vec<(&str, &Value, &Path)> = Vec::new();
        for (p, file) in self.parts() {
            for (k, v) in &p.enable {
                let on = k.split_once('/').is_some_and(|(t, r)| self.verdict(t, r) == Some(true));
                if on && !out.iter().any(|(x, ..)| x == k) {
                    out.push((k, v, file));
                }
            }
        }
        out
    }

    /// Tools named anywhere, with the file that names them.
    pub fn tools(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.parts().flat_map(|(p, f)| p.disable.iter().chain(p.enable.keys()).map(move |k| (k.split('/').next().unwrap(), f)))
    }

    /// The nearest file that defines a name wins. Within one file, a name may have several definitions.
    fn nearest<T>(&self, items: impl Iterator<Item = (usize, T)>, name: impl Fn(&T) -> &str) -> Vec<(usize, T)> {
        let mut out: Vec<(usize, T)> = Vec::new();
        for (i, x) in items {
            if !out.iter().any(|(j, o)| *j != i && name(o) == name(&x)) && self.verdict(adapter::DEFAULT, name(&x)) != Some(false) {
                out.push((i, x));
            }
        }
        out
    }

    pub fn rules(&self) -> Result<Vec<Active>, String> {
        self.nearest(self.active(|f| &f.rules), |r| &r.name).into_iter().map(|(i, r)| activate(r, self.files[i].path.parent().unwrap())).collect()
    }

    pub fn pairs(&self) -> Vec<&Pair> {
        self.nearest(self.active(|f| &f.pairs), |p| &p.def.name).into_iter().map(|(_, p)| p).collect()
    }

    /// Nearest first, one per name.
    pub fn adapters(&self) -> Vec<&(PathBuf, Adapter)> {
        let mut out: Vec<&(PathBuf, Adapter)> = Vec::new();
        for a in self.files.iter().flat_map(|f| &f.adapters) {
            if !out.iter().any(|o| o.1.name == a.1.name) {
                out.push(a);
            }
        }
        out
    }
}

type Found = Result<Arc<Own>, String>;
/// Per directory result, and which of its patterns match
type Narrowed = HashMap<(usize, Vec<Vec<bool>>), Arc<Own>>;

#[derive(Default)]
pub struct Store {
    dirs: Mutex<HashMap<PathBuf, Found>>,
    narrowed: Mutex<Narrowed>,
}

impl Store {
    /// What applies to one file. `path` must be absolute.
    pub fn of(&self, path: &Path) -> Found {
        let own = self.at(path.parent().ok_or("no parent directory")?)?;
        if own.files.iter().all(|f| f.patterns.is_empty()) {
            return Ok(own);
        }
        let matched = own.matched(path);
        let key = (Arc::as_ptr(&own) as usize, matched);
        let mut all = self.narrowed.lock().unwrap();
        if let Some(o) = all.get(&key) {
            return Ok(o.clone());
        }
        let o = Arc::new(Own { files: own.files.clone(), matched: key.1.clone() });
        all.insert(key, o.clone());
        Ok(o)
    }

    fn at(&self, dir: &Path) -> Found {
        if let Some(o) = self.dirs.lock().unwrap().get(dir) {
            return o.clone();
        }
        let above = dir.parent().map_or_else(|| Ok(Arc::default()), |p| self.at(p));
        let found = above.and_then(|above| {
            Ok(match File::load(&dir.join(FILE))? {
                Some(f) => Arc::new(Own { files: std::iter::once(Arc::new(f)).chain(above.files.iter().cloned()).collect(), matched: vec![] }),
                None => above,
            })
        });
        // Results are compared by address later, so everyone must get the same one
        self.dirs.lock().unwrap().entry(dir.into()).or_insert(found).clone()
    }
}
