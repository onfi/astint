//! Reads literals from configs written in PHP, without running them.
//! Values that cannot be decided become `{"$ref": origin}`.

use crate::tree::{Kind, Tree};
use crate::{FileType, parse};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

pub fn reference(name: impl Into<String>) -> Value {
    json!({ "$ref": name.into() })
}

pub fn as_reference(v: &Value) -> Option<&str> {
    v.get("$ref")?.as_str()
}

struct Eval<'t> {
    tree: &'t Tree<'t>,
    env: HashMap<String, Value>,
    depth: u32,
}

/// Extracts `->setRules([...])` and the settings of the Finder.
pub fn php_cs_fixer(src: &[u8]) -> Result<Value, String> {
    let tree = parse(src, FileType::Php).map_err(|e| e.message)?;
    let mut ev = Eval { tree: &tree, env: HashMap::new(), depth: 0 };
    let nodes: Vec<usize> = tree.children(0).filter(|&i| !tree.nodes[i].kind.is_trivia()).collect();
    for i in 0..nodes.len() {
        if tree.text(nodes[i]).starts_with(b"$") && nodes.get(i + 1).is_some_and(|&n| tree.text(n) == b"=") {
            let v = ev.expr(&nodes, i + 2).0;
            ev.bind(tree.text(nodes[i]), v);
        }
    }
    let mut out = Map::new();
    let mut finder: Map<String, Value> = Map::new();
    for i in 0..tree.nodes.len() {
        let (Some(p), Some(g)) = (tree.prev_sig(i).filter(|_| i > 0), tree.next_sig(i).filter(|_| i > 0)) else { continue };
        if tree.nodes[i].kind != Kind::Word || !matches!(tree.text(p), b"->" | b"::") || tree.nodes[g].kind != Kind::Group {
            continue;
        }
        let args = ev.args(g);
        let first = args.first().cloned().unwrap_or(Value::Null);
        match tree.text(i) {
            b"setRules" => {
                out.insert("rules".into(), first);
            }
            b"setIndent" => {
                out.insert("tabs".into(), json!(first.as_str().is_some_and(|s| s.contains('\t'))));
            }
            k @ (b"in" | b"exclude" | b"notPath" | b"notName" | b"path" | b"name" | b"filter" | b"append" | b"depth" | b"contains" | b"notContains") => {
                let list = finder.entry(String::from_utf8_lossy(k)).or_insert_with(|| json!([])).as_array_mut().unwrap();
                match first {
                    Value::Array(a) => list.extend(a),
                    v => list.push(v),
                }
            }
            _ => {}
        }
    }
    out.insert("finder".into(), Value::Object(finder));
    if !out.contains_key("rules") {
        return Err("no `setRules` call found".into());
    }
    Ok(Value::Object(out))
}

impl Eval<'_> {
    fn bind(&mut self, name: &[u8], v: Value) {
        self.env.insert(String::from_utf8_lossy(name).into(), v);
    }

    fn sig(&self, g: usize) -> Vec<usize> {
        let v: Vec<usize> = self.tree.children(g).filter(|&i| !self.tree.nodes[i].kind.is_trivia()).collect();
        v[1..v.len() - 1].to_vec()
    }

    fn string(&self, i: usize) -> String {
        let t = String::from_utf8_lossy(self.tree.text(i)).into_owned();
        let body = t.get(1..t.len().saturating_sub(1)).unwrap_or("");
        let raw = t.starts_with('\'');
        let mut out = String::new();
        let mut it = body.chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('n') if !raw => out.push('\n'),
                Some('t') if !raw => out.push('\t'),
                Some(c @ ('\\' | '\'' | '"' | '`' | '/')) => out.push(c),
                Some(c) => out.extend(['\\', c]),
                None => {}
            }
        }
        out
    }

    fn args(&mut self, group: usize) -> Vec<Value> {
        let sig = self.sig(group);
        sig.split(|&n| self.tree.text(n) == b",").filter(|p| !p.is_empty()).map(|p| self.whole(p)).collect()
    }

    /// Returns a value only if everything was read as a single expression.
    fn whole(&mut self, nodes: &[usize]) -> Value {
        let (v, n) = self.expr(nodes, 0);
        if n >= nodes.len() { v } else { reference("?") }
    }

    fn expr(&mut self, nodes: &[usize], at: usize) -> (Value, usize) {
        self.depth += 1;
        let r = if self.depth > 100 { (reference("?"), nodes.len()) } else { self.expr_inner(nodes, at) };
        self.depth -= 1;
        r
    }

    fn expr_inner(&mut self, nodes: &[usize], at: usize) -> (Value, usize) {
        let unknown = |n| (reference("?"), n);
        let Some(&first) = nodes.get(at) else { return unknown(at) };
        let text = self.tree.text(first);
        let mut i = at + 1;
        let mut v = match self.tree.nodes[first].kind {
            Kind::String if self.tree.is_leaf(first) => Value::String(self.string(first)),
            Kind::Number => serde_json::from_slice(text).unwrap_or(reference("?")),
            Kind::Group if text[0] == b'[' => self.array(first),
            Kind::Group => {
                let inner = self.sig(first);
                self.whole(&inner)
            }
            Kind::Word => match text {
                b"true" | b"TRUE" => json!(true),
                b"false" | b"FALSE" => json!(false),
                b"null" | b"undefined" | b"NULL" => Value::Null,
                b"new" | b"function" | b"fn" | b"static" => return unknown(at),
                b"__DIR__" => json!("__DIR__"),
                b"array" if nodes.get(i).is_some_and(|&g| self.tree.nodes[g].kind == Kind::Group) => {
                    i += 1;
                    self.array(nodes[i - 1])
                }
                _ => {
                    let name = String::from_utf8_lossy(text).into_owned();
                    self.env.get(&name).cloned().unwrap_or_else(|| reference(name))
                }
            },
            Kind::Punct if text == b"-" => {
                let (v, n) = self.expr(nodes, i);
                return (v.as_i64().map_or(reference("?"), |x| json!(-x)), n);
            }
            _ => return unknown(at),
        };
        while let Some(&n) = nodes.get(i) {
            let t = self.tree.text(n);
            let kind = self.tree.nodes[n].kind;
            if t == b"." {
                let (r, next) = self.expr(nodes, i + 1);
                v = match (v.as_str(), r.as_str()) {
                    (Some(a), Some(b)) => json!(format!("{a}{b}")),
                    _ => reference("?"),
                };
                i = next;
            } else if kind == Kind::Punct && !matches!(t, b"," | b";") {
                // An expression with operators has no known value
                return unknown(i);
            } else {
                break;
            }
        }
        (v, i)
    }

    fn array(&mut self, group: usize) -> Value {
        let sig = self.sig(group);
        let mut list = Vec::new();
        let mut map = Map::new();
        for part in sig.split(|&n| self.tree.text(n) == b",").filter(|p| !p.is_empty()) {
            if self.tree.text(part[0]) == b"..." {
                match self.whole(&part[1..]) {
                    Value::Array(a) => list.extend(a),
                    Value::Object(o) if !o.contains_key("$ref") => map.extend(o),
                    v => {
                        map.insert(format!("$spread{}", map.len()), v);
                    }
                }
            } else if let Some(arrow) = part.iter().position(|&n| self.tree.text(n) == b"=>") {
                let v = self.whole(&part[arrow + 1..]);
                match self.whole(&part[..arrow]) {
                    Value::String(k) => {
                        map.shift_remove(&k);
                        map.insert(k, v)
                    }
                    _ => map.insert(format!("$spread{}", map.len()), reference("?")),
                };
            } else {
                list.push(self.whole(part));
            }
        }
        if map.is_empty() { Value::Array(list) } else { Value::Object(map) }
    }
}
