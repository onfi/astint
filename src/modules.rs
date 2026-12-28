//! Decides which file an import refers to. Only the parts of Node's resolution that configs use.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// Whether this names a file rather than a package
pub fn is_path(spec: &str) -> bool {
    spec.starts_with(['.', '/']) || Path::new(spec).is_absolute()
}

/// Windows returns `\\?\C:\…`, where `/` no longer works as a separator, so undo that.
fn canonical(p: &Path) -> Option<PathBuf> {
    let p = p.canonicalize().ok()?;
    Some(p.to_str().and_then(|s| s.strip_prefix(r"\\?\")).filter(|s| !s.starts_with("UNC")).map(PathBuf::from).unwrap_or(p))
}

/// None for Node's own modules, and for anything that cannot be found.
pub fn resolve(spec: &str, from: &Path, esm: bool) -> Option<PathBuf> {
    // pnpm uses symlinks: dependencies can only be found from the real location
    let from = canonical(from)?;
    if is_path(spec) {
        return file(&from.parent()?.join(spec));
    }
    let split = if spec.starts_with('@') { spec.match_indices('/').nth(1) } else { spec.match_indices('/').next() };
    let (name, sub) = split.map_or((spec, ""), |(i, _)| (&spec[..i], &spec[i + 1..]));
    let root = from.ancestors().skip(1).map(|d| d.join("node_modules").join(name)).find(|d| d.is_dir())?;
    let pkg: Value = std::fs::read(root.join("package.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if let Some(e) = pkg.get("exports") {
        let key = if sub.is_empty() { ".".to_string() } else { format!("./{sub}") };
        return file(&root.join(exports(e, &key, esm)?));
    }
    if !sub.is_empty() {
        return file(&root.join(sub));
    }
    pkg.get("main").and_then(Value::as_str).and_then(|m| file(&root.join(m))).or_else(|| file(&root.join("index")))
}

fn exports(e: &Value, key: &str, esm: bool) -> Option<String> {
    let Some(o) = e.as_object().filter(|o| o.keys().any(|k| k.starts_with('.'))) else {
        return (key == ".").then(|| condition(e, esm)).flatten();
    };
    if let Some(v) = o.get(key) {
        return condition(v, esm);
    }
    o.iter().find_map(|(k, v)| {
        let (head, tail) = k.split_once('*')?;
        let mid = key.strip_prefix(head)?.strip_suffix(tail)?;
        Some(condition(v, esm)?.replace('*', mid))
    })
}

fn condition(v: &Value, esm: bool) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.iter().find_map(|x| condition(x, esm)),
        Value::Object(o) => o
            .iter()
            .filter(|(k, _)| matches!(k.as_str(), "node" | "default" | "module-sync") || *k == if esm { "import" } else { "require" })
            .find_map(|(_, x)| condition(x, esm)),
        _ => None,
    }
}

fn file(p: &Path) -> Option<PathBuf> {
    if p.is_file() {
        return Some(p.into());
    }
    let with = |s: &str| {
        let mut n = p.as_os_str().to_owned();
        n.push(s);
        Some(PathBuf::from(n)).filter(|p| p.is_file())
    };
    [".js", ".json", ".mjs", ".cjs", ".ts", ".mts", ".cts"].iter().find_map(|e| with(e)).or_else(|| {
        let main = std::fs::read(p.join("package.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let main = main.as_ref().and_then(|v| v.get("main")).and_then(Value::as_str).map(|m| p.join(m)).filter(|m| m.is_file());
        main.or_else(|| ["index.js", "index.json", "index.mjs", "index.cjs"].iter().map(|f| p.join(f)).find(|p| p.is_file()))
    })
}
