//! Finds configs, and decides which rules apply to each file.

use crate::adapter::{self, Adapter, Format, Layers, OptionDef, PathStyle, PresetRule, RuleDef, Search, Style};
use crate::lex::doc::DocStyle;
use crate::own::Own;
use crate::rule::{Active, RuleSet, Severity};
use crate::{js_eval, modules, statics};
use globset::GlobBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use regex::Regex;
use rustc_hash::FxHashMap;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, PartialEq)]
pub struct Unsupported {
    pub tool: String,
    pub rule: String,
    pub reason: String,
}

/// The result for one file, shared by every file under the same conditions.
#[derive(Debug, Default)]
pub struct Resolved {
    pub rules: RuleSet,
    pub unsupported: Vec<Unsupported>,
    pub configs: Vec<PathBuf>,
    /// Tools that skip a file containing any of these strings
    skip_if_contains: Vec<(String, Vec<String>)>,
}

pub struct Loaded {
    adapter: usize,
    /// Every file this came from
    configs: Vec<PathBuf>,
    pub path: PathBuf,
    dir: PathBuf,
    value: Value,
    ignores: Vec<Gitignore>,
    ignore_regex: Vec<Regex>,
    include: Option<Vec<Glob>>,
    layers: Vec<Layer>,
}

/// Layers are tracked as the bits of a `u128`.
const MAX_LAYERS: usize = 128;

#[derive(Clone)]
struct Layer {
    /// Where its patterns start from
    dir: PathBuf,
    /// None means every file
    files: Option<Vec<Glob>>,
    ignores: Vec<Glob>,
    /// `files` could not be read, so it is unknown whether this layer applies
    unsure: bool,
    /// Whether `files` is specific enough to add its extensions to the covered files
    specific: bool,
    value: Value,
}

type Glob = (bool, globset::GlobMatcher);
type LoadResult = Result<Option<Arc<Loaded>>, String>;
/// (adapter, path, key to read)
type LoadKey = (usize, PathBuf, Option<String>);
type FoundConfigs = HashMap<PathBuf, LoadResult>;
/// Results per extension, `.astint.toml` files, presence of a linter, and combination of layers
type ResolvedSets = HashMap<(String, usize, bool, Vec<LayerKey>), Arc<Resolved>>;
type LayerKey = (usize, Option<(u128, u128)>);

#[derive(Default)]
struct Selected {
    severity: Option<Severity>,
    args: Vec<Value>,
}

/// The rules a real config says anything about, even if only to turn them off.
enum Decided {
    All,
    Names(HashSet<String>),
}

impl Decided {
    fn contains(&self, rule: &str) -> bool {
        match self {
            Decided::All => true,
            Decided::Names(n) => n.contains(rule),
        }
    }
}

pub struct Resolver {
    adapters: Vec<Adapter>,
    default: usize,
    explicit: Option<Vec<Arc<Loaded>>>,
    /// Per adapter: the config seen from a directory
    found: Vec<Mutex<FoundConfigs>>,
    /// Loaded configs. Each is read once, and different ones can load in parallel
    loads: Mutex<HashMap<LoadKey, Arc<OnceLock<LoadResult>>>>,
    /// Names that can be configs, and which of them exist in each directory
    candidates: HashSet<String>,
    listings: Mutex<HashMap<PathBuf, Arc<HashSet<String>>>>,
    sets: Mutex<ResolvedSets>,
}

fn get<'v>(v: &'v Value, path: &str) -> Option<&'v Value> {
    if let Some(x) = v.get(path) {
        return Some(x);
    }
    // The key itself may contain `.`, so try each split position
    path.match_indices('.').find_map(|(i, _)| get(v.get(&path[..i])?, &path[i + 1..]))
}

fn truthy(v: Option<&Value>) -> bool {
    !matches!(v, None | Some(Value::Null | Value::Bool(false))) && v != Some(&json!(""))
}

fn strings(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a.iter().flat_map(|x| strings(Some(x))).collect(),
        _ => vec![],
    }
}

fn has_reference(v: &Value) -> bool {
    match v {
        Value::Object(o) => o.contains_key("$ref") || o.iter().any(|(k, v)| k.starts_with("$spread") || has_reference(v)),
        Value::Array(a) => a.iter().any(has_reference),
        _ => false,
    }
}

fn level(v: &Value) -> Option<Option<Severity>> {
    Some(match v {
        Value::Number(n) => match n.as_u64()? {
            0 => None,
            1 => Some(Severity::Warn),
            2 => Some(Severity::Error),
            _ => return None,
        },
        Value::Bool(b) => b.then_some(Severity::Error),
        Value::String(s) => match s.as_str() {
            "off" | "allow" | "ignore" | "disable" | "0" => None,
            "warn" | "warning" | "info" | "1" => Some(Severity::Warn),
            "error" | "deny" | "forbid" | "enable" | "2" => Some(Severity::Error),
            _ => return None,
        },
        _ => return None,
    })
}

/// Splits the setting of a rule into its severity and arguments. The severity is None if it cannot be read.
fn entry(v: &Value) -> (Option<Option<Severity>>, Vec<Value>) {
    match v {
        Value::Array(x) if x.first().is_some_and(|f| level(f).is_some()) => (level(&x[0]), x[1..].to_vec()),
        Value::Object(o) if o.contains_key("$ref") => (None, vec![]),
        Value::Object(o) => {
            let mut o = o.clone();
            let l = o.shift_remove("level").or_else(|| o.shift_remove("severity"));
            o.shift_remove("priority");
            let args = if o.is_empty() { vec![] } else { vec![Value::Object(o)] };
            (l.map_or(Some(Some(Severity::Error)), |l| level(&l)), args)
        }
        v => (level(v), vec![]),
    }
}

fn glob(p: &str) -> Option<Glob> {
    let (neg, p) = p.strip_prefix('!').map_or((false, p), |r| (true, r));
    let p = p.strip_prefix("./").unwrap_or(p);
    // Extended globs like `?(x)` mean something else to globset
    if p.as_bytes().windows(2).any(|w| w[1] == b'(' && matches!(w[0], b'?' | b'*' | b'+' | b'@' | b'!')) {
        return None;
    }
    let g = GlobBuilder::new(p).literal_separator(true).build().ok()?;
    Some((neg, g.compile_matcher()))
}

fn matches(globs: &[Glob], rel: &Path) -> bool {
    globs.iter().fold(false, |m, (neg, g)| if g.is_match(rel) { !neg } else { m })
}

impl Resolver {
    pub fn new(extra: Vec<Adapter>, explicit: &[(Option<String>, PathBuf)]) -> Result<Self, String> {
        // An added adapter replaces the built-in one with the same name
        let mut adapters = adapter::builtin();
        adapters.retain(|a| !extra.iter().any(|e| e.name == a.name));
        adapters.extend(extra);
        let default = adapters.iter().position(|a| a.name == adapter::DEFAULT).ok_or("the built-in default adapter is missing")?;
        let found = adapters.iter().map(|_| Default::default()).collect();
        // For a path like `config/checkstyle/checkstyle.xml`, look for the first directory
        let candidates = adapters.iter().flat_map(|a| &a.sources).flat_map(|s| &s.files).map(|f| f.split('/').next().unwrap_or(f).to_string()).collect();
        let mut r = Resolver { adapters, default, explicit: None, found, loads: Default::default(), candidates, listings: Default::default(), sets: Default::default() };
        if !explicit.is_empty() {
            let list = explicit.iter().map(|(t, p)| r.load_explicit(t.as_deref(), p)).collect::<Result<_, _>>()?;
            r.explicit = Some(list);
        }
        Ok(r)
    }

    fn load_explicit(&self, tool: Option<&str>, path: &Path) -> Result<Arc<Loaded>, String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        for (i, a) in self.adapters.iter().enumerate() {
            if tool.is_some_and(|t| t != a.name) {
                continue;
            }
            for s in &a.sources {
                let named = s.files.iter().any(|f| f.rsplit('/').next() == Some(&name));
                // With an unconventional name but a known tool, pick the format by extension
                let ext = |f: &str| Path::new(f).extension().map(|e| e.to_owned());
                let similar = tool.is_some() && s.root.is_none() && s.files.iter().any(|f| ext(f).is_some() && ext(f) == ext(&name));
                if (named || similar)
                    && let Some(l) = self.load(i, s, &path)?
                {
                    return Ok(Arc::new(l));
                }
            }
        }
        Err(format!("{}: cannot tell which tool this config is for: use `--config <tool>=<path>`", path.display()))
    }

    fn load(&self, i: usize, s: &adapter::Source, path: &Path) -> Result<Option<Loaded>, String> {
        let fail = |e: String| format!("{}: cannot read config: {e}", path.display());
        let bytes = std::fs::read(path).map_err(|e| fail(e.to_string()))?;
        let mut value = read(s.format, &bytes, path).map_err(fail)?;
        if let Some(root) = &s.root {
            if s.delegate_if.as_ref().is_some_and(|d| truthy(get(&value, d))) {
                let key = s.delegate_root.as_deref().unwrap_or(root);
                for dir in path.parent().into_iter().flat_map(Path::ancestors) {
                    let p = dir.join(path.file_name().unwrap());
                    let Ok(b) = std::fs::read(&p) else { continue };
                    if let Some(v) = get(&read(s.format, &b, &p).map_err(|e| format!("{}: {e}", p.display()))?, key) {
                        return Ok(Some(self.finish(i, &p, v.clone())));
                    }
                }
                return Ok(None);
            }
            let whole = value;
            match get(&whole, root) {
                Some(v) => value = v.clone(),
                None => return Ok(None),
            }
            if s.format == Format::Gradle
                && let (Some(o), Some(tasks)) = (value.as_object_mut(), whole.get("tasks"))
            {
                o.insert("tasks".into(), tasks.clone());
            }
        }
        if s.require.as_ref().is_some_and(|k| get(&value, k).is_none()) {
            return Ok(None);
        }
        if let Some(format) = s.follow_format {
            return match self.follow(s, format, &value, path)? {
                Some(v) => Ok(Some(self.finish(i, path, merge(value, v)))),
                None => Ok(None),
            };
        }
        if let Some(Value::String(e)) = value.get("extend").cloned() {
            // Ruff's inheritance. The nearer config wins
            if let Ok(b) = std::fs::read(path.parent().unwrap().join(&e)) {
                let base = read(s.format, &b, path).map_err(fail)?;
                let base = if e.ends_with("pyproject.toml") { get(&base, "tool.ruff").cloned().unwrap_or(json!({})) } else { base };
                value = merge(base, value);
            }
        }
        Ok(Some(self.finish(i, path, value)))
    }

    /// Follows a config that points at another file, like `configFile = file("x.xml")`.
    fn follow(&self, s: &adapter::Source, format: Format, value: &Value, path: &Path) -> Result<Option<Value>, String> {
        let base = path.parent().unwrap();
        let found = s.follow.iter().find_map(|k| get(value, k));
        let target = match found {
            Some(v) => strings(Some(v)).first().cloned(),
            None => s.follow_default.clone(),
        };
        let Some(target) = target.filter(|t| !t.contains("://")) else { return Ok(None) };
        let file = base.join(target);
        // Missing from the conventional location is the same as not configured
        if found.is_none() && !file.is_file() {
            return Ok(None);
        }
        let fail = |e: String| format!("{}: cannot read config: {e} (referenced from {})", file.display(), path.display());
        let bytes = std::fs::read(&file).map_err(|e| fail(e.to_string()))?;
        read(format, &bytes, &file).map(Some).map_err(fail)
    }

    fn finish(&self, i: usize, path: &Path, value: Value) -> Loaded {
        let a = &self.adapters[i];
        // Conventional locations like `config/checkstyle/` are relative to the project root
        let mut dir = path.parent().unwrap().to_path_buf();
        let include = a.include.iter().find_map(|e| get(&value, &e.path)).map(|v| strings(Some(v)).iter().filter_map(|p| glob(p)).collect());
        for f in a.sources.iter().flat_map(|s| &s.files).filter(|f| f.contains('/')) {
            if path.ends_with(f) {
                dir = path.ancestors().nth(Path::new(f).components().count()).unwrap().to_path_buf();
            }
        }
        let mut ignore_regex = Vec::new();
        let mut patterns = a.default_exclude.clone();
        for e in &a.exclude {
            let v = get(&value, &e.path);
            let list = match (&e.equals, &e.pattern) {
                (Some(eq), Some(p)) if v == Some(eq) => vec![p.clone()],
                (Some(_), _) => vec![],
                _ => strings(v),
            };
            match e.style {
                // yamllint writes several patterns as one string separated by newlines
                PathStyle::Gitignore => patterns.extend(list.iter().flat_map(|p| p.lines()).map(String::from)),
                PathStyle::Regex => ignore_regex.extend(list.iter().filter_map(|p| Regex::new(p).ok().or_else(|| Regex::new(&p.replace('*', ".*")).ok()))),
            }
        }
        if let Some(f) = value.get("finder") {
            finder_excludes(f, &mut patterns);
        }
        let mut b = GitignoreBuilder::new(&dir);
        for p in patterns {
            let _ = b.add_line(None, &p);
        }
        let mut ignores: Vec<Gitignore> = b.build().into_iter().collect();
        // The real tools read these from where they are started, usually the root of the repository
        for d in dir.ancestors() {
            ignores.extend(a.ignore_files.iter().map(|f| d.join(f)).filter(|p| p.is_file()).map(|p| Gitignore::new(p).0));
            if d.join(".git").exists() {
                break;
            }
        }
        let layers = build_layers(a.layers, &value, &mut ignores, path, &dir);
        Loaded { adapter: i, configs: vec![path.into()], path: path.into(), dir, value, ignores, ignore_regex, include, layers }
    }

    /// Names directly under `dir` that can be configs.
    /// Listing the directory once is faster than asking for each candidate.
    fn listing(&self, dir: &Path) -> Arc<HashSet<String>> {
        if let Some(l) = self.listings.lock().unwrap().get(dir) {
            return l.clone();
        }
        let names: HashSet<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| self.candidates.contains(n)).collect();
        let l = Arc::new(names);
        self.listings.lock().unwrap().insert(dir.into(), l.clone());
        l
    }

    fn load_once(&self, i: usize, s: &adapter::Source, path: &Path) -> LoadResult {
        let cell = self.loads.lock().unwrap().entry((i, path.into(), s.root.clone())).or_default().clone();
        // No lock is held while reading, so other repositories' configs do not wait
        cell.get_or_init(|| self.load(i, s, path).map(|l| l.map(Arc::new))).clone()
    }

    /// Returns the config seen from `dir`.
    fn find(&self, i: usize, dir: &Path) -> LoadResult {
        if let Some(c) = self.found[i].lock().unwrap().get(dir) {
            return c.clone();
        }
        let result = self.search(i, dir);
        // Results are compared by address later, so everyone must get the same one
        self.found[i].lock().unwrap().entry(dir.into()).or_insert(result).clone()
    }

    fn exists(&self, dir: &Path, file: &str) -> bool {
        self.listing(dir).contains(file.split('/').next().unwrap_or(file)) && dir.join(file).is_file()
    }

    fn search(&self, i: usize, dir: &Path) -> LoadResult {
        let sources = &self.adapters[i].sources;
        let above = || dir.parent().map_or(Ok(None), |p| self.find(i, p));
        for s in sources {
            for f in s.files.iter().filter(|f| self.exists(dir, f)) {
                let Some(own) = self.load_once(i, s, &dir.join(f))? else { continue };
                if s.search != Search::Cascade || own.value.get("root") == Some(&json!(true)) {
                    return Ok(Some(own));
                }
                return Ok(Some(above()?.map_or(own.clone(), |a| Arc::new(own.on_top_of(&a)))));
            }
        }
        let project = sources.iter().filter(|s| s.search == Search::Project).find_map(|s| Some((s, s.files.iter().find(|f| self.exists(dir, f))?)));
        let Some((s, file)) = project else { return above() };
        // The project has no settings of its own, but one above may have some for everything below it
        for d in dir.ancestors().skip(1).filter(|_| !s.inherit.is_empty()).filter(|d| self.exists(d, file)) {
            for scope in &s.inherit {
                let s = adapter::Source { root: s.root.as_ref().map(|r| format!("{scope}.{r}")), ..s.clone() };
                if let Some(l) = self.load_once(i, &s, &d.join(file))? {
                    return Ok(Some(l));
                }
            }
        }
        Ok(None)
    }

    /// The convention that Ruff checks docstrings against.
    pub fn doc_style(&self, path: &Path) -> Option<(DocStyle, PathBuf)> {
        let i = self.adapters.iter().position(|a| a.name == "ruff")?;
        let l = match &self.explicit {
            Some(l) => l.iter().find(|l| l.adapter == i).cloned()?,
            None => self.find(i, path.parent()?).ok()??,
        };
        let v = ["lint.pydocstyle.convention", "pydocstyle.convention"].iter().find_map(|k| get(&l.value, k))?;
        Some((serde_json::from_value(v.clone()).ok()?, l.path.clone()))
    }

    /// `path` must be absolute.
    pub fn resolve(&self, path: &Path, own: &Arc<Own>) -> Result<Arc<Resolved>, String> {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_string();
        let covers = |i: usize| self.adapters[i].extensions.iter().any(|e| *e == ext || e == "*");
        let off = |i: usize| own.verdict(&self.adapters[i].name, "") == Some(false);
        let mut loaded = Vec::new();
        // A tool that is turned off must not fail, but its config still says that the project has a linter
        let mut linted = false;
        if let Some(l) = &self.explicit {
            loaded.extend(l.iter().filter(|l| covers(l.adapter)).cloned());
        } else {
            let dir = path.parent().ok_or("no parent directory")?;
            for i in (0..self.adapters.len()).filter(|&i| covers(i)) {
                match self.find(i, dir) {
                    Ok(l) => loaded.extend(l),
                    Err(_) if off(i) => linted |= !self.adapters[i].formatter,
                    Err(e) => return Err(e),
                }
            }
        }
        // None: the real tool does not cover this file
        let used: Vec<_> = loaded.iter().map(|l| (l, self.layers_for(l, path, &ext))).collect();
        // Without a linter, the built-in checks fill in. A file excluded by an existing config stays excluded
        linted |= used.iter().any(|(l, bits)| bits.is_none() || !self.adapters[l.adapter].formatter);
        let key = used.iter().map(|(l, bits)| (Arc::as_ptr(l) as usize, *bits)).collect();
        let key = (ext.clone(), Arc::as_ptr(own) as usize, linted, key);
        let mut sets = self.sets.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = sets.get(&key) {
            return Ok(r.clone());
        }
        let mut rules = Vec::new();
        let mut unsupported = Vec::new();
        if !linted {
            self.select(self.default, &Value::Null, &[], &[], (path, path), &mut rules, &mut unsupported);
        }
        let mut decided = Vec::new();
        for (l, bits) in &used {
            let d = match bits {
                Some((applied, unsure)) => {
                    let pick = |bits: u128| l.layers.iter().enumerate().filter(|(i, _)| *i < MAX_LAYERS && bits >> i & 1 == 1).map(|(_, x)| &x.value).collect::<Vec<_>>();
                    self.select(l.adapter, &l.value, &pick(*applied), &pick(*unsure), (&l.path, &l.dir), &mut rules, &mut unsupported)
                }
                None => Decided::All,
            };
            decided.push((*l, d));
        }
        rules.retain(|r| own.verdict(&r.tool, &r.def.name) != Some(false));
        self.add_own(own, &ext, &decided, &mut rules, &mut unsupported)?;
        rules.retain(|r| !r.is_noop());
        let mut suppress = FxHashMap::default();
        let mut skip_if_contains = Vec::new();
        for a in self.adapters.iter().filter(|a| rules.iter().any(|r| r.tool == a.name)) {
            suppress.insert(a.name.clone(), a.suppress.clone());
            skip_if_contains.push((a.name.clone(), a.skip_if_contains.clone()));
        }
        unsupported.dedup();
        let r = Arc::new(Resolved {
            rules: RuleSet::new(rules, suppress),
            unsupported,
            configs: used.iter().filter(|u| u.1.is_some()).flat_map(|u| u.0.configs.clone()).chain(own.files.iter().map(|f| f.path.clone())).collect(),
            skip_if_contains,
        });
        sets.insert(key, r.clone());
        Ok(r)
    }

    /// Adds what `.astint.toml` asks for, except where a real config already decides.
    fn add_own(&self, own: &Own, ext: &str, decided: &[(&Arc<Loaded>, Decided)], rules: &mut Vec<Active>, unsupported: &mut Vec<Unsupported>) -> Result<(), String> {
        let position = |tool: &str| self.adapters.iter().position(|a| a.name == tool);
        if let Some((tool, file)) = own.tools().find(|(t, _)| position(t).is_none()) {
            return Err(format!("{}: there is no tool named `{tool}`", file.display()));
        }
        let formatter = decided.iter().map(|(l, _)| l).find(|l| self.adapters[l.adapter].formatter && own.verdict(&self.adapters[l.adapter].name, "") != Some(false));
        for (key, value, file) in own.enabled() {
            let fail = |e: String| format!("{}: `{key}`: {e}", file.display());
            let (tool, name) = key.split_once('/').unwrap();
            let i = position(tool).unwrap();
            let a = &self.adapters[i];
            if !a.rules.iter().any(|r| r.name == name) {
                return Err(fail("astint does not have this rule".into()));
            }
            let (Some(severity), args) = entry(value) else { return Err(fail("cannot read this setting".into())) };
            // The built-in checks may already have it
            if !a.extensions.iter().any(|e| e == ext || e == "*") || (i == self.default && rules.iter().any(|r| r.tool == tool && r.def.name == name)) {
                continue;
            }
            let mut skip = |by: &Loaded| unsupported.push(Unsupported { tool: tool.into(), rule: name.into(), reason: format!("{} decides this, not {}", by.path.display(), file.display()) });
            if let Some((l, _)) = decided.iter().find(|(l, d)| l.adapter == i && d.contains(name)) {
                skip(l);
                continue;
            }
            // What the real tool keeps next to its rules, such as `tabWidth`, is written as an argument here
            let from_settings = |k: &str| a.rules.iter().filter(|r| r.name == name).any(|r| r.options.values().flat_map(|o| &o.from).chain(r.accept.keys()).chain(r.only_if.keys()).any(|f| f == k));
            let mut settings = Map::new();
            let mut rest = Vec::new();
            for x in args {
                let Value::Object(o) = x else {
                    rest.push(x);
                    continue;
                };
                let (s, o): (Map<_, _>, Map<_, _>) = o.into_iter().partition(|(k, _)| from_settings(k));
                settings.extend(s);
                if !o.is_empty() {
                    rest.push(Value::Object(o));
                }
            }
            let settings = Value::Object(settings);
            let mut added = Vec::new();
            let mut error = None;
            let sel = Selected { severity, args: rest };
            activate(a, name, &sel, &Settings { value: &settings, unknown: false, origin: file }, false, file.parent().unwrap(), &mut added, &mut |e| error = Some(e));
            if let Some(e) = error {
                return Err(fail(e));
            }
            match formatter {
                Some(l) if added.iter().any(Active::is_layout) => skip(l),
                _ => rules.extend(added),
            }
        }
        let added = own.rules()?;
        // Redefining a built-in check replaces it
        rules.retain(|r| r.tool != adapter::DEFAULT || !added.iter().any(|o| o.def.name == r.def.name));
        rules.extend(added);
        Ok(())
    }

    /// Returns bit sets of the layers that apply, and of those that may apply. None if the file is not covered.
    fn layers_for(&self, l: &Loaded, path: &Path, ext: &str) -> Option<(u128, u128)> {
        let a = &self.adapters[l.adapter];
        let rel = path.strip_prefix(&l.dir).unwrap_or(path);
        if path.starts_with(&l.dir) {
            // Go from the top down: nothing under an excluded directory can be re-included
            let excluded = |g: &Gitignore| (0..path.strip_prefix(g.path()).map_or(0, |r| r.components().count())).rev().any(|up| g.matched(path.ancestors().nth(up).unwrap(), up > 0).is_ignore());
            if l.ignores.iter().any(excluded) {
                return None;
            }
        }
        // Regex exclusions are written with `/`
        let rel_str = rel.to_string_lossy();
        let rel_str = if cfg!(windows) { rel_str.replace('\\', "/").into() } else { rel_str };
        if l.ignore_regex.iter().any(|r| r.is_match(&rel_str)) {
            return None;
        }
        if l.include.as_ref().is_some_and(|g| !matches(g, rel)) {
            return None;
        }
        let mut covered = a.base_extensions.as_ref().unwrap_or(&a.extensions).iter().any(|e| e == ext);
        let (mut applied, mut unsure) = (0, 0);
        for (i, y) in l.layers.iter().enumerate().take(MAX_LAYERS) {
            let rel = path.strip_prefix(&y.dir).unwrap_or(path);
            if y.unsure {
                unsure |= 1 << i;
                continue;
            }
            if matches(&y.ignores, rel) || !y.files.as_ref().is_none_or(|f| matches(f, rel)) {
                continue;
            }
            applied |= 1 << i;
            covered |= y.specific;
            covered |= references(&y.value).iter().any(|r| a.preset(r).is_some_and(|p| p.extensions.iter().any(|e| e == ext)));
        }
        covered.then_some((applied, unsure))
    }

    #[allow(clippy::too_many_arguments)]
    fn select(&self, i: usize, root: &Value, layers: &[&Value], unsure: &[&Value], (origin, dir): (&Path, &Path), rules: &mut Vec<Active>, unsupported: &mut Vec<Unsupported>) -> Decided {
        let a = &self.adapters[i];
        let mut skip = |rule: &str, reason: &str| {
            unsupported.push(Unsupported { tool: a.name.clone(), rule: rule.into(), reason: reason.into() });
        };
        if let Some(k) = a.disable_if.iter().find(|p| truthy(get(root, p))) {
            skip("*", &format!("`{k}` is set, so the result would differ from the real tool"));
            return Decided::All;
        }
        if let Some(e) = a.include.iter().find(|e| get(root, &e.path).is_some_and(has_reference)) {
            skip("*", &format!("cannot tell statically which files `{}` covers", e.path));
            return Decided::All;
        }
        if root.get("finder").is_some_and(has_reference) {
            skip("*", "cannot tell statically which files the Finder covers");
            return Decided::All;
        }
        // Settings from the config, with each layer's overrides on top
        let mut settings = root.clone();
        if let Some(k) = &a.settings_key {
            for l in layers {
                if let Some(v) = l.get(k) {
                    settings = merge(settings, v.clone());
                }
            }
        }
        let settings_unknown = !settings.is_object() && !settings.is_null() || settings.as_object().is_some_and(|o| o.contains_key("$ref") || o.keys().any(|k| k.starts_with("$spread")));

        let mut on: Map<String, Value> = Map::new(); // names only, to keep their order
        let mut state: HashMap<String, Selected> = HashMap::new();
        let mut dropped: HashMap<String, String> = HashMap::new();
        let mut inherited = false;
        let mut turned_off = HashSet::new();
        let names = || a.rules.iter().map(|r| r.name.clone());
        let mut apply = |name: String, v: &Value, state: &mut HashMap<String, Selected>, dropped: &mut HashMap<String, String>| {
            let (lv, args) = entry(v);
            on.insert(name.clone(), Value::Null);
            let Some(lv) = lv else {
                dropped.insert(name, "its setting depends on something only known at run time".into());
                return;
            };
            dropped.remove(&name);
            let s = state.entry(name).or_default();
            s.severity = lv;
            // A bare severity keeps the arguments set earlier
            if !args.is_empty() {
                s.args = args;
            }
        };
        if a.always {
            names().for_each(|n| apply(n, &json!("error"), &mut state, &mut dropped));
        }
        let whole = [root];
        let sources: &[&Value] = if a.layers == Layers::Eslint { layers } else { &whole };
        for v in sources {
            let mut entries: Vec<(String, Value)> = Vec::new();
            for r in references(v) {
                entries.push(("$spread".into(), statics::reference(r)));
            }
            for e in a.enable.iter().filter(|e| e.style == Style::Map) {
                if let Some(m) = get(v, &e.path).and_then(Value::as_object) {
                    if m.contains_key("$ref") {
                        entries.push(("$spread".into(), Value::Object(m.clone())));
                    } else {
                        entries.extend(m.iter().map(|(k, v)| (k.clone(), v.clone())));
                    }
                }
            }
            for (name, v) in entries {
                let preset_name = if name.starts_with("$spread") { statics::as_reference(&v).unwrap_or("?") } else { &name };
                match a.preset(preset_name) {
                    Some(p) if v != json!(false) => {
                        for r in &p.rules {
                            match r {
                                PresetRule::Name(n) => apply(n.clone(), &json!("error"), &mut state, &mut dropped),
                                PresetRule::WithArgs { name, args } => {
                                    let v: Vec<Value> = std::iter::once(json!("error")).chain(args.iter().cloned()).collect();
                                    apply(name.clone(), &Value::Array(v), &mut state, &mut dropped)
                                }
                            }
                        }
                        for n in &p.off {
                            turned_off.insert(n.clone());
                            if let Some(s) = state.get_mut(n) {
                                s.severity = None;
                            }
                        }
                        unsupported.push(Unsupported { tool: a.name.clone(), rule: preset_name.into(), reason: "only the rules astint supports are taken from this preset".into() });
                    }
                    _ if name.starts_with("$spread") => {
                        // An unreadable preset may turn off any rule enabled so far
                        // If at least the start of its names is known, only those rules are affected
                        let prefix = v.get("$keys").and_then(Value::as_str).unwrap_or("");
                        for n in state.keys().filter(|n| n.starts_with(prefix)) {
                            dropped.insert(n.clone(), format!("`{preset_name}` comes later and may turn it off"));
                        }
                        if !prefix.is_empty() {
                            continue;
                        }
                        inherited = true;
                        unsupported.push(Unsupported { tool: a.name.clone(), rule: preset_name.into(), reason: "cannot be read statically".into() });
                    }
                    _ => apply(name, &v, &mut state, &mut dropped),
                }
            }
        }
        for l in unsure {
            if references(l).iter().any(|r| a.preset(r).is_none_or(|p| !p.off.is_empty())) {
                for n in state.keys() {
                    dropped.insert(n.clone(), "a preset with an unknown scope may turn it off".into());
                }
            }
            for (n, _) in get(l, "rules").and_then(Value::as_object).into_iter().flatten() {
                dropped.insert(n.clone(), "cannot tell statically which `files` it applies to".into());
            }
        }
        let list = |style: Style, sel: &[adapter::Select]| -> Vec<String> { sel.iter().filter(|e| e.style == style).flat_map(|e| strings(get(root, &e.path))).collect() };
        for e in a.enable.iter().filter(|e| e.style == Style::All) {
            if get(root, &e.path) == e.equals.as_ref() {
                names().for_each(|n| apply(n, &json!("error"), &mut state, &mut dropped));
            }
        }
        list(Style::List, &a.enable).into_iter().for_each(|n| apply(n, &json!("error"), &mut state, &mut dropped));
        if a.enable.iter().any(|e| e.style == Style::Prefix) {
            let mut sel = list(Style::Prefix, &a.enable);
            if !a.enable.iter().any(|e| e.base && get(root, &e.path).is_some()) {
                sel.extend(a.default_enable.iter().cloned());
            }
            let ign = list(Style::Prefix, &a.disable);
            let best = |set: &[String], n: &str| set.iter().filter_map(|c| if c == "ALL" { Some(0) } else { n.starts_with(c.as_str()).then_some(c.len()) }).max();
            for n in names() {
                if best(&ign, &n).is_some() {
                    turned_off.insert(n.clone());
                }
                if let Some(s) = best(&sel, &n)
                    && best(&ign, &n).is_none_or(|i| s > i)
                {
                    apply(n, &json!("error"), &mut state, &mut dropped);
                }
            }
            for p in &a.per_file_disable {
                for (g, codes) in get(root, p).and_then(Value::as_object).into_iter().flatten() {
                    // Rules are not split per file: anything that might be excluded is always dropped
                    if !strings(Some(codes)).is_empty() {
                        for n in names().filter(|n| strings(Some(codes)).iter().any(|c| c == "ALL" || n.starts_with(c.as_str()))) {
                            dropped.insert(n, format!("turned off for `{g}` in `{p}`"));
                        }
                    }
                }
            }
            for c in sel.iter().filter(|c| !names().any(|n| n.starts_with(c.as_str()) || *c == "ALL")) {
                unsupported.push(Unsupported { tool: a.name.clone(), rule: c.clone(), reason: "not supported by astint".into() });
            }
        }
        for d in list(Style::List, &a.disable) {
            // `suppressed` holds regexes; everything else is a prefix of the name
            let regex = Regex::new(&d).ok().filter(|_| d.contains(['*', '|', '^']));
            for n in names().filter(|n| d == *n || d.starts_with(&format!("{n}.")) || regex.as_ref().is_some_and(|r| r.is_match(n))) {
                if let Some(s) = state.get_mut(&n) {
                    s.severity = None;
                }
                turned_off.insert(n);
            }
        }
        for u in &a.uncertain {
            for e in get(root, &u.path).and_then(Value::as_array).into_iter().flatten() {
                let ls = strings(e.get(&u.key));
                for n in names().filter(|n| ls.is_empty() || ls.contains(n)) {
                    dropped.insert(n, format!("`{}` excludes it conditionally", u.path));
                }
            }
        }

        let decided = on.keys().cloned().chain(dropped.keys().cloned()).chain(turned_off).collect();
        let ctx = Settings { value: &settings, unknown: settings_unknown, origin };
        for (name, _) in on {
            let Some(sel) = state.remove(&name) else {
                // Rules astint never supported do not matter, even with an unknown value
                if let Some(r) = dropped.get(&name).filter(|_| a.rules.iter().any(|r| r.name == name)) {
                    unsupported.push(Unsupported { tool: a.name.clone(), rule: name, reason: r.clone() });
                }
                continue;
            };
            let mut skip = |reason: String| {
                let u = Unsupported { tool: a.name.clone(), rule: name.clone(), reason };
                if !unsupported.contains(&u) {
                    unsupported.push(u);
                }
            };
            match dropped.get(&name) {
                Some(r) if sel.severity.is_some() => skip(r.clone()),
                _ => activate(a, &name, &sel, &ctx, inherited, dir, rules, &mut skip),
            }
        }
        Decided::Names(decided)
    }
}

/// Turns a selected rule into the checks that implement it.
#[allow(clippy::too_many_arguments)]
fn activate(a: &Adapter, name: &str, sel: &Selected, ctx: &Settings, inherited: bool, dir: &Path, rules: &mut Vec<Active>, skip: &mut dyn FnMut(String)) {
    let Some(severity) = sel.severity else { return };
    let defs: Vec<_> = a.rules.iter().filter(|r| r.name == name).collect();
    if defs.is_empty() {
        skip("not supported by astint".into());
    }
    for def in defs {
        // When a rule behaves differently depending on its arguments, use the matching definition
        if def.only_if.iter().any(|(k, allowed)| {
            let v = if k.starts_with('@') { argument(&sel.args, k) } else { get(ctx.value, k) };
            !allowed.contains(&v.map_or(json!("unset"), Value::clone))
        }) {
            continue;
        }
        if inherited && sel.args.is_empty() && !def.options.is_empty() {
            skip("its options may come from a preset that cannot be read".into());
            continue;
        }
        let severity = def.severity.as_ref().and_then(|s| level(&json!(s)).flatten()).map_or(severity, |s| s.min(severity));
        match options(def, &sel.args, ctx).and_then(|o| Active::new(&a.name, severity, def.clone(), o, dir)) {
            Ok(r) => rules.push(r),
            Err(e) => skip(e),
        }
    }
}

impl Loaded {
    /// Puts this config on top of one further up.
    fn on_top_of(&self, above: &Loaded) -> Loaded {
        let both = |a: &[Gitignore], b: &[Gitignore]| a.iter().chain(b).cloned().collect();
        Loaded {
            adapter: self.adapter,
            configs: self.configs.iter().chain(&above.configs).cloned().collect(),
            path: self.path.clone(),
            dir: self.dir.clone(),
            value: merge(above.value.clone(), self.value.clone()),
            ignores: both(&above.ignores, &self.ignores),
            ignore_regex: above.ignore_regex.iter().chain(&self.ignore_regex).cloned().collect(),
            include: self.include.clone(),
            // If there are too many, those furthest away have the least to say
            layers: above.layers.iter().skip((above.layers.len() + self.layers.len()).saturating_sub(MAX_LAYERS)).chain(&self.layers).cloned().collect(),
        }
    }
}

impl Resolved {
    /// Tools that skip this file because of its contents
    pub(crate) fn skipped_tools(&self, src: &[u8]) -> Vec<&str> {
        self.skip_if_contains.iter().filter(|(_, l)| l.iter().any(|t| memchr::memmem::find(src, t.as_bytes()).is_some())).map(|(n, _)| n.as_str()).collect()
    }
}

struct Settings<'a> {
    value: &'a Value,
    unknown: bool,
    origin: &'a Path,
}

/// `@0` is the rule's first argument (if not an object); `@0.max` is a key in it.
fn argument<'v>(args: &'v [Value], path: &str) -> Option<&'v Value> {
    let p = path.strip_prefix('@')?;
    let (i, key) = p.split_once('.').map_or((p, None), |(i, k)| (i, Some(k)));
    let v = args.get(i.parse::<usize>().ok()?)?;
    match key {
        Some(k) => v.get(k),
        None => (!v.is_object()).then_some(v),
    }
}

fn options(def: &RuleDef, args: &[Value], ctx: &Settings) -> Result<Map<String, Value>, String> {
    let mut known: Vec<&str> = def.ignore_args.iter().chain(def.only_if.keys()).map(String::as_str).collect();
    for (k, allowed) in &def.accept {
        known.push(k);
        let v = if k.starts_with('@') { argument(args, k) } else { get(ctx.value, k) };
        if let Some(v) = v
            && !allowed.contains(v)
            && !allowed.contains(&json!("_"))
        {
            return Err(format!("value `{}` is not supported", v));
        }
    }
    let mut out = Map::new();
    for (name, o) in &def.options {
        known.extend(o.from.iter().map(String::as_str));
        if let Some(v) = option(o, args, ctx)? {
            out.insert(name.clone(), v);
        }
    }
    for (i, a) in args.iter().enumerate() {
        let keys: Vec<String> = match a {
            Value::Object(o) => o.keys().map(|k| format!("@{i}.{k}")).collect(),
            _ => vec![format!("@{i}")],
        };
        if let Some(k) = keys.iter().find(|k| !known.contains(&k.as_str())) {
            return Err(format!("option `{}` is not supported", k.trim_start_matches('@').split_once('.').map_or(a.to_string(), |x| x.1.into())));
        }
    }
    Ok(out)
}

fn option(o: &OptionDef, args: &[Value], ctx: &Settings) -> Result<Option<Value>, String> {
    if o.value.is_some() {
        return Ok(o.value.clone());
    }
    for f in &o.from {
        let v = if f.starts_with('@') { argument(args, f) } else { get(ctx.value, f) };
        match v {
            Some(v) if has_reference(v) => return Err(format!("the value of `{f}` is only known at run time")),
            Some(Value::Null) | None => {}
            Some(v) => return Ok(Some(v.clone())),
        }
    }
    let from_settings = o.from.iter().any(|f| !f.starts_with('@'));
    if ctx.unknown && from_settings {
        return Err("part of the config is only known at run time, so the default may not apply".into());
    }
    if let Some(f) = &o.default_unless
        && ctx.origin.ancestors().skip(1).any(|d| d.join(f).is_file())
    {
        return Err(format!("`{f}` may override the default"));
    }
    Ok(o.default.clone())
}

fn merge(base: Value, over: Value) -> Value {
    match (base, over) {
        (Value::Object(mut a), Value::Object(b)) => {
            for (k, v) in b {
                let m = match a.shift_remove(&k) {
                    Some(x) => merge(x, v),
                    None => v,
                };
                a.insert(k, m);
            }
            Value::Object(a)
        }
        (_, b) => b,
    }
}

/// Names of the presets a layer brings in
fn references(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(r) = statics::as_reference(v) {
        out.push(r.to_string());
    }
    for (k, x) in v.as_object().into_iter().flatten() {
        if k.starts_with("$spread") {
            out.push(statics::as_reference(x).unwrap_or("?").to_string());
        }
    }
    let mut ext = |x: &Value| match x {
        Value::String(s) => out.push(s.clone()),
        x => out.push(statics::as_reference(x).unwrap_or("?").to_string()),
    };
    match v.get("extends") {
        Some(Value::Array(a)) => a.iter().for_each(ext),
        Some(Value::Null) | None => {}
        Some(x) => ext(x),
    }
    out
}

/// Resolves a name in `extends` to its contents, and to the file its own relative paths start from.
fn load_extends(name: &str, from: &Path) -> Option<(Value, PathBuf)> {
    let scoped = |n: &str, kind: &str| {
        // `@a` → `@a/eslint-config`, `@a/b` → `@a/eslint-config-b`, `b/c` → `eslint-config-b/c`
        let (scope, rest) = if n.starts_with('@') { n.split_once('/').map_or((format!("{n}/"), ""), |(s, r)| (format!("{s}/"), r)) } else { (String::new(), n) };
        if rest.starts_with(kind) { n.to_string() } else if rest.is_empty() { format!("{scope}{kind}") } else { format!("{scope}{kind}-{rest}") }
    };
    if name.starts_with("eslint:") {
        return None;
    }
    let (package, expr) = if let Some(p) = name.strip_prefix("plugin:") {
        let (plugin, config) = p.rsplit_once('/')?;
        let package = scoped(plugin, "eslint-plugin");
        let expr = format!("require({}).configs[{}]", json!(package), json!(config));
        (package, expr)
    } else if modules::is_path(name) {
        (name.to_string(), format!("require({})", json!(name)))
    } else {
        let package = scoped(name, "eslint-config");
        let expr = format!("require({})", json!(package));
        (package, expr)
    };
    let file = modules::resolve(&package, from, false).or_else(|| {
        // YAML or JSON without an extension, like `.eslintrc.base`, is allowed too
        modules::is_path(name).then(|| from.parent().unwrap().join(name)).filter(|p| p.is_file())
    })?;
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
    let value = if matches!(ext, "js" | "cjs" | "mjs" | "ts") {
        js_eval::eval_expr(&expr, from).ok()?
    } else {
        read(Format::Yaml, &std::fs::read(&file).ok()?, &file).ok()?
    };
    (statics::as_reference(&value).is_none() && (value.is_object() || value.is_array())).then_some((value, file))
}

/// Expands `extends` and `overrides` into a flat list of ESLint config items. Later items win.
fn expand(v: &Value, from: &Path, rc: bool, outer: &Map<String, Value>, depth: u32, out: &mut Vec<Value>) {
    if let Value::Array(a) = v {
        return a.iter().for_each(|x| expand(x, from, rc, outer, depth, out));
    }
    let Value::Object(o) = v else { return };
    let mut own = o.clone();
    // An outer `files` also applies inside. With both, a file must match both
    let both = own.contains_key("files") && outer.contains_key("files");
    for (k, v) in outer {
        own.entry(k.clone()).or_insert(v.clone());
    }
    if both {
        own.insert("$both".into(), json!(true));
    }
    let scope: Map<String, Value> = own.iter().filter(|(k, _)| matches!(k.as_str(), "files" | "ignores" | "excludedFiles" | "$both")).map(|(k, v)| (k.clone(), v.clone())).collect();
    let extends = match own.shift_remove("extends") {
        Some(Value::Array(a)) => a,
        None | Some(Value::Null) => vec![],
        Some(x) => vec![x],
    };
    let overrides = if rc { own.shift_remove("overrides") } else { None };
    for e in extends {
        if let Some((v, file)) = e.as_str().filter(|_| rc && depth < 10).and_then(|n| load_extends(n, from)) {
            expand(&v, &file, rc, &scope, depth + 1, out);
        } else if !e.is_string() && statics::as_reference(&e).is_none() && depth < 10 {
            expand(&e, from, rc, &scope, depth + 1, out);
        } else {
            // Whatever could not be read keeps its name, and is left to the preset table
            let mut l = scope.clone();
            l.insert("extends".into(), json!([e]));
            out.push(Value::Object(l));
        }
    }
    out.push(Value::Object(own));
    for x in overrides.iter().flat_map(|x| x.as_array()).flatten() {
        expand(x, from, rc, &scope, depth, out);
    }
}

fn build_layers(kind: Layers, value: &Value, ignores: &mut Vec<Gitignore>, path: &Path, dir: &Path) -> Vec<Layer> {
    let flat = kind == Layers::Eslint && value.is_array();
    let mut items = Vec::new();
    match kind {
        Layers::None => {}
        Layers::Eslint => expand(value, path, !flat, &Map::new(), 0, &mut items),
        Layers::Overrides => {
            let mut base = value.clone();
            let over = base.as_object_mut().and_then(|o| o.shift_remove("overrides"));
            items.push(base);
            items.extend(over.as_ref().and_then(Value::as_array).into_iter().flatten().cloned());
        }
    }
    let mut out = Vec::new();
    for v in items {
        // An item with only `ignores` excludes files globally
        if flat && v.as_object().is_some_and(|o| o.contains_key("ignores") && o.keys().all(|k| k == "ignores" || k == "name")) {
            let mut b = GitignoreBuilder::new(dir);
            for p in strings(v.get("ignores")) {
                // Flat config patterns are relative to the directory of the config
                let anchored = if p.starts_with("**/") || p.starts_with('!') || p.starts_with('/') { p } else { format!("/{p}") };
                let _ = b.add_line(None, &anchored);
            }
            ignores.extend(b.build());
            continue;
        }
        let get_globs = |k: &str| v.get(k).map(|x| (has_reference(x), strings(Some(x))));
        let files = get_globs("files");
        let ex = get_globs("ignores").or_else(|| get_globs("excludedFiles")).or_else(|| get_globs("excludeFiles"));
        let nested_and = v.get("$both").is_some() || v.get("files").and_then(Value::as_array).is_some_and(|a| a.iter().any(Value::is_array));
        // A pattern in overrides without `/` matches at any depth
        let compile = |l: &[String]| l.iter().map(|p| glob(&if flat || p.contains('/') { p.clone() } else { format!("**/{p}") })).collect::<Option<Vec<_>>>();
        let f = files.as_ref().map(|f| compile(&f.1));
        let i = ex.as_ref().map(|f| compile(&f.1));
        let unsure = nested_and || files.as_ref().is_some_and(|f| f.0) || ex.as_ref().is_some_and(|f| f.0) || matches!(f, Some(None)) || matches!(i, Some(None));
        out.push(Layer {
            dir: dir.into(),
            specific: files.as_ref().is_some_and(|f| f.1.iter().any(|p| !p.ends_with('*'))),
            files: f.flatten(),
            ignores: i.flatten().unwrap_or_default(),
            unsure,
            value: v,
        });
    }
    out
}

/// Turns the Finder's scope into exclusion patterns.
fn finder_excludes(f: &Value, patterns: &mut Vec<String>) {
    let ins = strings(f.get("in"));
    let roots: Vec<String> = ins.iter().map(|p| p.trim_start_matches("__DIR__").trim_start_matches("./").trim_matches('/').to_string()).collect();
    if !roots.is_empty() && !roots.iter().any(|r| r.is_empty() || r == ".") {
        patterns.push("/**".into());
        for r in &roots {
            // A child cannot be re-included under an excluded parent, so re-include each level in turn
            let mut acc = String::new();
            for c in r.split('/') {
                acc = format!("{acc}/{c}");
                patterns.push(format!("!{acc}"));
            }
            patterns.push(format!("!{acc}/**"));
        }
    }
    for k in ["exclude", "notPath", "notName"] {
        patterns.extend(strings(f.get(k)));
    }
    patterns.push("vendor/".into());
}

fn read(format: Format, bytes: &[u8], path: &Path) -> Result<Value, String> {
    let text = || std::str::from_utf8(bytes).map(|s| s.trim_start_matches('\u{feff}')).map_err(|e| e.to_string());
    match format {
        Format::Json => serde_json::from_str(text()?).map_err(|e| e.to_string()),
        // JSON is valid YAML, but JSON with comments is not, so read it as a JS literal
        Format::Yaml if text()?.trim_start().starts_with(['{', '/']) => {
            let v = js_eval::json(text()?.as_bytes())?;
            if has_reference(&v) { Err("not valid JSON".into()) } else { Ok(v) }
        }
        Format::Yaml => serde_yaml_ng::from_str::<Value>(text()?).map(|v| if v.is_null() { json!({}) } else { v }).map_err(|e| e.to_string()),
        Format::Toml => toml::from_str(text()?).map_err(|e| e.message().to_string()),
        Format::Js => js_eval::eval(bytes, path),
        Format::PhpCsFixer => statics::php_cs_fixer(bytes),
        Format::XmlModules => crate::xml::checkstyle(text()?, path),
        Format::XmlRules => crate::xml::phpcs(text()?),
        Format::XmlSettings => crate::xml::settings(text()?),
        Format::Gradle => crate::gradle::read(bytes, path),
    }
}
