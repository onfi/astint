//! Reads `build.gradle` without running it, into `{ block: { name: value } }`.
//!
//! `a('x').b file("y")` becomes `{ a: { b: "y" } }`, and `a { b = 1 }` becomes `{ a: { b: 1 } }`.
//! Values that depend on variables or conditions become `{"$ref": …}`, never a guess.

use crate::js_eval::unquote;
use crate::tree::{Kind, Tree};
use crate::{FileType, parse};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

struct Reader<'t> {
    tree: &'t Tree<'t>,
    dir: PathBuf,
    /// The directory with `settings.gradle`
    root: PathBuf,
}

pub fn read(src: &[u8], path: &Path) -> Result<Value, String> {
    let tree = parse(src, FileType::Groovy).map_err(|e| e.message)?;
    let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
    let root = dir.ancestors().find(|d| d.join("settings.gradle").is_file() || d.join("settings.gradle.kts").is_file()).unwrap_or(&dir).to_path_buf();
    let r = Reader { tree: &tree, dir, root };
    let nodes: Vec<usize> = tree.children(0).collect();
    let mut out = Map::new();
    r.block(&nodes, &mut out);
    Ok(Value::Object(out))
}

fn unknown(s: &[u8]) -> Value {
    json!({ "$ref": String::from_utf8_lossy(s) })
}

fn child<'m>(m: &'m mut Map<String, Value>, k: &str) -> &'m mut Map<String, Value> {
    let v = m.entry(k).or_insert_with(|| json!({}));
    if !v.is_object() {
        *v = json!({});
    }
    v.as_object_mut().unwrap()
}

impl Reader<'_> {
    fn text(&self, n: usize) -> &[u8] {
        self.tree.text(n)
    }

    fn group(&self, n: usize, open: u8) -> bool {
        self.tree.nodes[n].kind == Kind::Group && self.text(n)[0] == open
    }

    /// Contents of a bracket pair. Newlines stay, because they separate statements.
    fn inner(&self, n: usize) -> Vec<usize> {
        let v: Vec<usize> = self.tree.children(n).filter(|&c| !matches!(self.tree.nodes[c].kind, Kind::Space | Kind::Comment)).collect();
        v[1..v.len() - 1].to_vec()
    }

    fn block(&self, nodes: &[usize], out: &mut Map<String, Value>) {
        let ns: Vec<usize> = nodes.iter().copied().filter(|&n| !matches!(self.tree.nodes[n].kind, Kind::Space | Kind::Comment)).collect();
        let mut i = 0;
        while i < ns.len() {
            // Up to the end of the statement. It continues over newlines next to `,` or `.`
            let start = i;
            while i < ns.len() {
                let t = self.text(ns[i]);
                if t == b";" {
                    break;
                }
                if self.tree.nodes[ns[i]].kind == Kind::Newline {
                    let before = i > start && matches!(self.text(ns[i - 1]), b"," | b"." | b"=" | b"+");
                    let after = ns[i..].iter().find(|&&n| self.tree.nodes[n].kind != Kind::Newline).is_some_and(|&n| self.text(n) == b".");
                    if !before && !after {
                        break;
                    }
                }
                i += 1;
            }
            let s: Vec<usize> = ns[start..i].iter().copied().filter(|&n| self.tree.nodes[n].kind != Kind::Newline).collect();
            self.statement(&s, out);
            i += 1;
        }
    }

    fn statement(&self, s: &[usize], out: &mut Map<String, Value>) {
        let Some(&first) = s.first() else { return };
        // Conditions and variables cannot be decided without running the script
        if self.tree.nodes[first].kind != Kind::Word || matches!(self.text(first), b"if" | b"else" | b"for" | b"while" | b"def" | b"try" | b"import" | b"return" | b"task") {
            return;
        }
        let mut here = out;
        let mut i = 0;
        loop {
            let name = String::from_utf8_lossy(self.text(s[i])).into_owned();
            i += 1;
            let mut args: Vec<Value> = Vec::new();
            let mut names: Vec<String> = Vec::new();
            let mut called = false;
            let mut push = |part: &[usize], args: &mut Vec<Value>| {
                let v = self.expr(part);
                names.push(match &v {
                    Value::String(s) => s.clone(),
                    _ => part.iter().map(|&n| String::from_utf8_lossy(self.text(n))).collect(),
                });
                args.push(v);
            };
            if s.get(i).is_some_and(|&n| self.group(n, b'(')) {
                let inner: Vec<usize> = self.inner(s[i]).into_iter().filter(|&n| self.tree.nodes[n].kind != Kind::Newline).collect();
                inner.split(|&n| self.text(n) == b",").filter(|p| !p.is_empty()).for_each(|p| push(p, &mut args));
                called = true;
                i += 1;
            }
            if s.get(i).is_some_and(|&n| self.text(n) == b".") && s.get(i + 1).is_some_and(|&n| self.tree.nodes[n].kind == Kind::Word) {
                here = child(here, &name);
                i += 1;
                continue;
            }
            let mut closure = None;
            if s.get(i).is_some_and(|&n| self.text(n) == b"=") {
                args = vec![self.expr(&s[i + 1..])];
            } else if i < s.len() {
                for p in s[i..].split(|&n| self.text(n) == b",").filter(|p| !p.is_empty()) {
                    if p.len() == 1 && self.group(p[0], b'{') {
                        closure = Some(p[0]);
                    } else {
                        push(p, &mut args);
                    }
                }
            }
            if let Some(c) = closure {
                // In `format 'xml', { … }` or `withType(X) { … }`, the argument acts as one more name
                let mut target = child(here, &name);
                for n in names {
                    target = child(target, &n);
                }
                return self.block(&self.inner(c), target);
            }
            let value = match args.len() {
                0 if called => json!({}),
                0 => return,
                1 => args.remove(0),
                _ => Value::Array(args),
            };
            // Repeating `exclude 'a'` accumulates
            match here.get_mut(&name) {
                Some(Value::Array(a)) => a.push(value),
                Some(old) if !old.is_object() => *old = json!([old.take(), value]),
                _ => drop(here.insert(name, value)),
            }
            return;
        }
    }

    fn expr(&self, e: &[usize]) -> Value {
        let whole = |r: &Self| unknown(&e.iter().flat_map(|&n| r.text(n).to_vec()).collect::<Vec<_>>());
        let Some(&last) = e.last() else { return Value::Null };
        if e.len() == 1 {
            let t = self.text(last);
            return match self.tree.nodes[last].kind {
                Kind::String => self.string(t).map_or_else(|| whole(self), Value::String),
                Kind::Number => serde_json::from_slice(t).unwrap_or_else(|_| whole(self)),
                Kind::Word if t == b"true" => json!(true),
                Kind::Word if t == b"false" => json!(false),
                Kind::Group if t[0] == b'[' => {
                    let inner: Vec<usize> = self.inner(last).into_iter().filter(|&n| self.tree.nodes[n].kind != Kind::Newline).collect();
                    inner.split(|&n| self.text(n) == b",").filter(|p| !p.is_empty()).map(|p| self.expr(p)).collect()
                }
                _ => whole(self),
            };
        }
        // A path like `rootProject.file('x')`
        let head: Vec<u8> = e[..e.len() - 1].iter().flat_map(|&n| self.text(n).to_vec()).collect();
        let base = match &head[..] {
            b"file" | b"project.file" | b"layout.projectDirectory.file" | b"resources.text.fromFile" => &self.dir,
            b"rootProject.file" | b"rootProject.layout.projectDirectory.file" => &self.root,
            _ => return whole(self),
        };
        let arg = if self.group(last, b'(') { self.expr(&self.inner(last)) } else { self.expr(&[last]) };
        match arg.as_str() {
            Some(p) => json!(base.join(p.strip_prefix("./").unwrap_or(p)).to_string_lossy()),
            None => whole(self),
        }
    }

    fn string(&self, t: &[u8]) -> Option<String> {
        let quotes = if t.len() >= 6 && (t.starts_with(b"\"\"\"") || t.starts_with(b"'''")) { 3 } else { 1 };
        let mut s = unquote(&t[quotes - 1..=t.len() - quotes]);
        if t[0] == b'"' {
            for (dir, names) in [(&self.root, ["rootDir", "project.rootDir", "rootProject.projectDir"]), (&self.dir, ["projectDir", "project.projectDir", "layout.projectDirectory"])] {
                for n in names {
                    s = s.replace(&format!("${{{n}}}"), &dir.to_string_lossy());
                }
                s = s.replace(&format!("${}/", names[0]), &format!("{}/", dir.to_string_lossy()));
            }
        }
        (t[0] == b'\'' || !s.contains('$')).then_some(s)
    }
}
