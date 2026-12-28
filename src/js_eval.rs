//! Reads configs written in JS from the syntax tree, without running them.
//!
//! Follows imports too, but understands only what configs are built with: literals, branches, simple functions.
//! Anything that depends on files, the environment and so on is "unknown", and only what it can affect stays unknown.

use crate::tree::{Kind, Tree};
use crate::{FileType, modules, parse};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use typed_arena::Arena;

/// Config keys the rules never need. Plugins are huge, so stopping here avoids reading them.
const UNUSED: &[&str] = &["plugins", "languageOptions", "settings", "processor", "linterOptions", "language", "parserOptions", "env", "globals"];
const MAX_STEPS: u32 = 400_000;
const MAX_DEPTH: u32 = 80;
const MAX_SOURCE: u64 = 4_000_000;

type Object<'a> = Rc<RefCell<IndexMap<String, V<'a>>>>;
type Array<'a> = Rc<RefCell<Vec<V<'a>>>>;

#[derive(Clone)]
enum V<'a> {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    Arr(Array<'a>),
    Obj(Object<'a>),
    Fn(Rc<Func<'a>>),
    /// `get x() { … }`. Not evaluated until read
    Getter(Rc<Func<'a>>),
    /// A module that is not read until its contents are needed
    Module(Rc<str>, Rc<Path>),
    /// A value that depends on another module, which is not read until needed
    Deferred(Rc<Deferred<'a>>),
    /// Where the value came from, and the known beginning when it is used as a key
    Unknown(Rc<str>, Rc<str>),
}

struct Deferred<'a> {
    name: Rc<str>,
    source: Source<'a>,
    value: RefCell<Option<V<'a>>>,
    busy: Cell<bool>,
}

enum Source<'a> {
    Member(V<'a>, String),
    Default(V<'a>),
    /// A call that only wraps a module, like `__toESM(require("x"))`
    Call(V<'a>, Vec<V<'a>>),
}

fn defer<'a>(name: impl Into<Rc<str>>, source: Source<'a>) -> V<'a> {
    V::Deferred(Rc::new(Deferred { name: name.into(), source, value: RefCell::new(None), busy: Cell::new(false) }))
}

struct Func<'a> {
    tree: &'a Tree<'a>,
    file: Rc<Path>,
    params: Vec<usize>,
    /// One `{ … }` node, or an expression
    body: Vec<usize>,
    block: bool,
    scope: Rc<Scope<'a>>,
    /// Properties attached with `f.x = …`
    props: Object<'a>,
}

struct Scope<'a> {
    vars: RefCell<HashMap<String, V<'a>>>,
    parent: Option<Rc<Scope<'a>>>,
}

#[derive(Clone)]
struct Loaded<'a> {
    module: Object<'a>,
    esm: bool,
}

struct Eval<'a> {
    sources: &'a Arena<Vec<u8>>,
    trees: &'a Arena<Tree<'a>>,
    loaded: RefCell<HashMap<PathBuf, Loaded<'a>>>,
    steps: Cell<u32>,
    depth: Cell<u32>,
}

/// Where a sequence of statements is being read
struct Ctx<'a> {
    tree: &'a Tree<'a>,
    file: Rc<Path>,
    scope: Rc<Scope<'a>>,
    /// Inside a branch or loop with an unknown condition: assignments only "may" happen
    may: bool,
    esm: bool,
}

enum Flow<'a> {
    Next,
    Return(V<'a>),
    Throw,
}

fn unknown<'a>(name: impl Into<Rc<str>>) -> V<'a> {
    V::Unknown(name.into(), "".into())
}

fn string<'a>(s: impl Into<Rc<str>>) -> V<'a> {
    V::Str(s.into())
}

fn array<'a>(v: Vec<V<'a>>) -> V<'a> {
    V::Arr(Rc::new(RefCell::new(v)))
}

fn object<'a>(v: IndexMap<String, V<'a>>) -> V<'a> {
    V::Obj(Rc::new(RefCell::new(v)))
}

/// Later keys win, so overwriting also moves the key to the end.
fn put<'a>(o: &mut IndexMap<String, V<'a>>, k: &str, v: V<'a>) {
    o.shift_remove(k);
    o.insert(k.into(), v);
}

/// Records that an unknown key was mixed in. `prefix` is the known beginning of that key.
fn put_unknown(o: &mut IndexMap<String, V<'_>>, name: Rc<str>, prefix: Rc<str>) {
    let k = format!("$spread:{prefix}:{name}");
    o.shift_remove(&k);
    o.insert(k, V::Unknown(name, prefix));
}

fn truthy(v: &V) -> Option<bool> {
    Some(match v {
        V::Undefined | V::Null => false,
        V::Bool(b) => *b,
        V::Num(n) => *n != 0.0 && !n.is_nan(),
        V::Str(s) => !s.is_empty(),
        V::Unknown(..) => return None,
        _ => true,
    })
}

fn same<'a>(a: &V<'a>, b: &V<'a>, loose: bool) -> Option<bool> {
    let nullish = |v: &V| matches!(v, V::Undefined | V::Null);
    Some(match (a, b) {
        (V::Unknown(..), _) | (_, V::Unknown(..)) => return None,
        _ if loose && (nullish(a) || nullish(b)) => nullish(a) && nullish(b),
        (V::Undefined, V::Undefined) | (V::Null, V::Null) => true,
        (V::Bool(x), V::Bool(y)) => x == y,
        (V::Num(x), V::Num(y)) => x == y,
        (V::Str(x), V::Str(y)) => x == y,
        (V::Obj(x), V::Obj(y)) => Rc::ptr_eq(x, y),
        (V::Arr(x), V::Arr(y)) => Rc::ptr_eq(x, y),
        _ if loose => return None,
        _ => false,
    })
}

fn tri<'a>(b: Option<bool>) -> V<'a> {
    b.map_or(unknown("?"), V::Bool)
}

/// Imports are resolved relative to `path`.
pub fn eval(src: &[u8], path: &Path) -> Result<Value, String> {
    eval_as(src, path, path.extension().and_then(|e| e.to_str()).unwrap_or(""))
}

/// Reads an expression that picks part of a package, for `extends: ["plugin:x/y"]`.
pub fn eval_expr(expr: &str, from: &Path) -> Result<Value, String> {
    eval_as(format!("module.exports = {expr}").as_bytes(), from, "cjs")
}

/// JSON with comments
pub fn json(src: &[u8]) -> Result<Value, String> {
    eval_as(&[b"export default ", src].concat(), Path::new(""), "ts")
}

fn eval_as(src: &[u8], path: &Path, ext: &str) -> Result<Value, String> {
    let (sources, trees) = (Arena::new(), Arena::new());
    let ev = Eval { sources: &sources, trees: &trees, loaded: Default::default(), steps: Cell::new(0), depth: Cell::new(0) };
    let l = ev.run(src.to_vec(), path, ext)?;
    let mut v = ev.force(ev.default_export(&l));
    if let V::Fn(f) = &v {
        v = ev.force(ev.call(f, vec![]));
    }
    match v {
        V::Undefined => Err("no exported config found".into()),
        v => Ok(ev.json(&v, 0)),
    }
}

impl<'a> Eval<'a> {
    /// A value that may or may not be set: keeps the structure, and makes only the leaves unknown.
    fn weaken(&self, v: &V<'a>, depth: u32) -> V<'a> {
        match v {
            // Look inside values from other modules too, so that single rules become unknown, not all of them
            V::Deferred(_) if depth < 8 => self.weaken(&self.force(v.clone()), depth + 1),
            V::Deferred(d) => unknown(d.name.clone()),
            V::Obj(o) if depth < 8 => object(o.borrow().iter().map(|(k, v)| (k.clone(), if UNUSED.contains(&k.as_str()) { v.clone() } else { self.weaken(v, depth + 1) })).collect()),
            V::Arr(a) if depth < 8 => array(a.borrow().iter().map(|v| self.weaken(v, depth + 1)).collect()),
            V::Unknown(..) => v.clone(),
            _ => unknown("?"),
        }
    }

    /// Merges two values when it is unknown which one applies.
    fn join(&self, a: &V<'a>, b: &V<'a>, depth: u32) -> V<'a> {
        match (a, b) {
            (V::Undefined, V::Undefined) => V::Undefined,
            (V::Null, V::Null) => V::Null,
            (V::Unknown(_, p), V::Unknown(_, q)) if p == q => a.clone(),
            (V::Bool(x), V::Bool(y)) if x == y => a.clone(),
            (V::Num(x), V::Num(y)) if x == y => a.clone(),
            (V::Str(x), V::Str(y)) if x == y => a.clone(),
            (V::Module(_, x), V::Module(_, y)) if x == y => a.clone(),
            (V::Deferred(x), V::Deferred(y)) if Rc::ptr_eq(x, y) => a.clone(),
            (V::Obj(x), V::Obj(y)) if Rc::ptr_eq(x, y) => a.clone(),
            (V::Arr(x), V::Arr(y)) if Rc::ptr_eq(x, y) => a.clone(),
            (V::Obj(x), V::Obj(y)) if depth < 8 => {
                let (x, y) = (x.borrow(), y.borrow());
                let mut out: IndexMap<String, V> = x.iter().map(|(k, v)| (k.clone(), if UNUSED.contains(&k.as_str()) { v.clone() } else { y.get(k).map_or_else(|| self.weaken(v, depth + 1), |w| self.join(v, w, depth + 1)) })).collect();
                for (k, v) in y.iter().filter(|(k, _)| !x.contains_key(*k)) {
                    put(&mut out, k, self.weaken(v, depth + 1));
                }
                object(out)
            }
            (V::Arr(x), V::Arr(y)) => {
                let (x, y) = (x.borrow(), y.borrow());
                if x.len() == y.len() {
                    return array(x.iter().zip(y.iter()).map(|(a, b)| self.join(a, b, depth + 1)).collect());
                }
                array(x.iter().chain(y.iter()).map(|v| self.weaken(v, depth + 1)).collect())
            }
            // One side has no value, as in `condition && {…}`
            (V::Undefined | V::Null | V::Bool(false), v @ (V::Obj(_) | V::Arr(_))) | (v @ (V::Obj(_) | V::Arr(_)), V::Undefined | V::Null | V::Bool(false)) => self.weaken(v, depth),
            (V::Deferred(_), _) | (_, V::Deferred(_)) if depth < 8 => self.join(&self.force(a.clone()), &self.force(b.clone()), depth + 1),
            _ => unknown("?"),
        }
    }

    fn truth(&self, v: &V<'a>) -> Option<bool> {
        truthy(&if let V::Deferred(_) = v { self.force(v.clone()) } else { v.clone() })
    }

    fn same(&self, a: &V<'a>, b: &V<'a>, loose: bool) -> Option<bool> {
        same(&self.force(a.clone()), &self.force(b.clone()), loose)
    }

    fn json(&self, v: &V<'a>, depth: u32) -> Value {
        match v {
            V::Undefined | V::Null => Value::Null,
            V::Bool(b) => json!(b),
            V::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => json!(*n as i64),
            V::Num(n) => json!(n),
            V::Str(s) => json!(&**s),
            V::Arr(a) if depth < 20 => a.borrow().iter().map(|x| self.json(x, depth + 1)).collect(),
            V::Obj(o) if depth < 20 => {
                let entries: Vec<_> = o.borrow().iter().filter(|(k, _)| !UNUSED.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
                let mut m = Map::new();
                for (k, v) in entries {
                    m.insert(k, self.json(&self.force(v), depth + 1));
                }
                Value::Object(m)
            }
            V::Module(..) | V::Deferred(_) => self.json(&self.force(v.clone()), depth + 1),
            V::Unknown(n, p) if !p.is_empty() => json!({ "$ref": &**n, "$keys": &**p }),
            V::Unknown(n, _) => json!({ "$ref": &**n }),
            _ => json!({ "$ref": "?" }),
        }
    }

    // ---- module

    fn run(&self, src: Vec<u8>, path: &Path, ext: &str) -> Result<Loaded<'a>, String> {
        let exports = object(IndexMap::new());
        let module: Object = Rc::new(RefCell::new(IndexMap::from([("exports".to_string(), exports.clone())])));
        if ext == "json" {
            let v: Value = serde_json::from_slice(&src).map_err(|e| e.to_string())?;
            module.borrow_mut().insert("exports".into(), from_json(&v));
            return Ok(Loaded { module, esm: false });
        }
        let ty = if ext.ends_with("ts") { FileType::Ts } else { FileType::Js };
        let src: &'a Vec<u8> = self.sources.alloc(src);
        let tree: &'a Tree<'a> = self.trees.alloc(parse(src, ty).map_err(|e| e.message)?);
        let nodes = significant(tree, 0);
        let esm = nodes.iter().any(|&n| matches!(tree.text(n), b"import" | b"export") && tree.nodes[n].kind == Kind::Word);
        let l = Loaded { module: module.clone(), esm };
        // With circular imports, the exports so far are visible
        self.loaded.borrow_mut().insert(path.into(), l.clone());
        let vars = HashMap::from([("module".to_string(), V::Obj(module)), ("exports".to_string(), exports)]);
        let scope = Rc::new(Scope { vars: RefCell::new(vars), parent: None });
        self.block(&Ctx { tree, file: path.into(), scope, may: false, esm }, &nodes);
        Ok(l)
    }

    fn load(&self, path: &Path) -> Option<Loaded<'a>> {
        if let Some(l) = self.loaded.borrow().get(path) {
            return Some(l.clone());
        }
        if self.depth.get() > MAX_DEPTH || std::fs::metadata(path).ok()?.len() > MAX_SOURCE {
            return None;
        }
        self.run(std::fs::read(path).ok()?, path, path.extension().and_then(|e| e.to_str()).unwrap_or("")).ok()
    }

    fn default_export(&self, l: &Loaded<'a>) -> V<'a> {
        let e = l.module.borrow().get("exports").cloned().unwrap_or(V::Undefined);
        if l.esm { self.member(&e, "default") } else { e }
    }

    fn import(&self, spec: &str, ctx: &Ctx<'a>) -> V<'a> {
        // Functions that only add types to a config are handled by name, without reading them
        if matches!(spec, "eslint/config" | "@eslint/config-helpers") {
            return unknown(spec);
        }
        match modules::resolve(spec, &ctx.file, ctx.esm) {
            Some(p) => V::Module(spec.into(), p.into()),
            None => unknown(spec),
        }
    }

    /// Replaces modules and getters with the value they stand for.
    fn force(&self, v: V<'a>) -> V<'a> {
        match v {
            V::Module(name, p) => match self.load(&p) {
                // The value may live in yet another module, as in `module.exports = require("./lib").x`
                Some(l) => {
                    let e = l.module.borrow().get("exports").cloned().unwrap_or(V::Undefined);
                    self.force(e)
                }
                None => V::Unknown(name, "".into()),
            },
            V::Deferred(d) => {
                if let Some(v) = &*d.value.borrow() {
                    return v.clone();
                }
                if d.busy.replace(true) {
                    return unknown(d.name.clone());
                }
                let v = match &d.source {
                    Source::Member(m, k) => {
                        let m = self.force(m.clone());
                        self.member(&m, k)
                    }
                    Source::Default(m) => self.default_import(m.clone()),
                    Source::Call(f, args) => match self.force(f.clone()) {
                        V::Fn(f) => self.call(&f, args.clone()),
                        _ => unknown("?"),
                    },
                };
                // Keep the origin of unknown values, so that the preset table can fill them in
                let v = match self.force(v) {
                    V::Unknown(n, p) if &*n == "?" && p.is_empty() => unknown(d.name.clone()),
                    v => v,
                };
                d.busy.set(false);
                *d.value.borrow_mut() = Some(v.clone());
                v
            }
            V::Getter(f) => {
                let v = self.call(&f, vec![]);
                self.force(v)
            }
            v => v,
        }
    }

    fn defer_default(&self, m: &V<'a>) -> V<'a> {
        match m {
            V::Module(name, _) => defer(name.clone(), Source::Default(m.clone())),
            _ => m.clone(),
        }
    }

    fn default_import(&self, v: V<'a>) -> V<'a> {
        match &v {
            V::Module(name, p) => match self.load(p) {
                Some(l) if l.esm => match self.default_export(&l) {
                    V::Unknown(..) => unknown(name.clone()),
                    v => v,
                },
                Some(_) => v,
                None => unknown(name.clone()),
            },
            _ => v,
        }
    }

    fn member(&self, v: &V<'a>, key: &str) -> V<'a> {
        let name = match v {
            V::Module(name, _) => Some(name),
            V::Deferred(d) => Some(&d.name),
            _ => None,
        };
        if let Some(name) = name {
            if &**name == "typescript-eslint" && key == "config" {
                return unknown("typescript-eslint.config");
            }
            return defer(if &**name == "?" { "?".into() } else { format!("{name}.{key}") }, Source::Member(v.clone(), key.into()));
        }
        let label = |n: &str| if n == "?" { unknown("?") } else { unknown(format!("{n}.{key}")) };
        let found = match self.force(v.clone()) {
            V::Obj(o) => {
                let o = o.borrow();
                let at = o.get_index_of(key);
                // An unknown value mixed in later may have overwritten this key
                let hidden = o.iter().skip(at.map_or(0, |i| i + 1)).any(|(k, v)| k.starts_with("$spread") && matches!(v, V::Unknown(_, p) if key.starts_with(&**p)));
                match at {
                    _ if hidden => unknown("?"),
                    Some(i) => o[i].clone(),
                    None => V::Undefined,
                }
            }
            V::Arr(a) => match key {
                "length" => {
                    let a = a.borrow();
                    if a.iter().any(|x| matches!(x, V::Unknown(..))) { unknown("?") } else { V::Num(a.len() as f64) }
                }
                k => k.parse::<usize>().ok().and_then(|i| a.borrow().get(i).cloned()).unwrap_or(V::Undefined),
            },
            V::Str(s) if key == "length" => V::Num(s.encode_utf16().count() as f64),
            V::Fn(f) => f.props.borrow().get(key).cloned().unwrap_or(unknown("?")),
            V::Undefined | V::Null => unknown("?"),
            V::Unknown(n, _) => label(&n),
            _ => V::Undefined,
        };
        match found {
            V::Getter(_) => self.force(found),
            f => f,
        }
    }

    // ---- statements

    fn child_scope(&self, ctx: &Ctx<'a>, may: bool) -> Ctx<'a> {
        let scope = Rc::new(Scope { vars: Default::default(), parent: Some(ctx.scope.clone()) });
        Ctx { tree: ctx.tree, file: ctx.file.clone(), scope, may: ctx.may || may, esm: ctx.esm }
    }

    fn block(&self, ctx: &Ctx<'a>, ns: &[usize]) -> Flow<'a> {
        let t = |k: usize| ns.get(k).map_or(&b""[..], |&n| ctx.tree.text(n));
        for i in 0..ns.len() {
            // Function declarations can be called before the point where they are written
            if t(i) == b"function"
                && (i == 0 || !matches!(t(i - 1), b"=" | b"(" | b"," | b":" | b"return" | b"=>"))
                && let Some(g) = ns.get(i + 2).filter(|&&g| ctx.tree.nodes[g].kind == Kind::Group)
            {
                let body = ns[i + 3..].iter().copied().find(|&n| t_first(ctx.tree, n) == b'{');
                let f = self.func(ctx, significant(ctx.tree, *g), body.into_iter().collect(), true);
                self.declare(ctx, t(i + 1), f);
            }
        }
        let mut maybe: Option<V<'a>> = None;
        let mut i = 0;
        while i < ns.len() {
            let start = i;
            match self.statement(ctx, ns, &mut i) {
                Flow::Next => {}
                Flow::Return(v) if ctx.may => {
                    maybe = Some(maybe.map_or(v.clone(), |m| self.join(&m, &v, 0)));
                    break;
                }
                Flow::Return(v) => return Flow::Return(maybe.map_or(v.clone(), |m| self.join(&m, &v, 0))),
                Flow::Throw => return if let Some(m) = maybe { Flow::Return(m) } else { Flow::Throw },
            }
            i = i.max(start + 1);
        }
        maybe.map_or(Flow::Next, Flow::Return)
    }

    /// Reads `{ … }` or a single statement, and moves `i` past it.
    fn body(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize) -> Flow<'a> {
        match ns.get(*i) {
            Some(&n) if t_first(ctx.tree, n) == b'{' => {
                *i += 1;
                self.block(ctx, &significant(ctx.tree, n))
            }
            Some(_) => self.statement(ctx, ns, i),
            None => Flow::Next,
        }
    }

    /// Skips the statement on the branch that is not taken.
    fn skip(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize) {
        match ns.get(*i) {
            Some(&n) if t_first(ctx.tree, n) == b'{' => *i += 1,
            _ => {
                while *i < ns.len() && ctx.tree.text(ns[*i]) != b";" {
                    let line_end = newline_after(ctx.tree, ns, *i);
                    *i += 1;
                    if line_end {
                        break;
                    }
                }
            }
        }
    }

    fn statement(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize) -> Flow<'a> {
        let tree = ctx.tree;
        let t = |k: usize| ns.get(k).map_or(&b""[..], |&n| tree.text(n));
        let at = *i;
        match t(at) {
            b";" => *i += 1,
            b"import" if t(at + 1) != b"." && t_at(tree, ns, at + 1) != b'(' => self.import_statement(ctx, ns, i),
            b"export" => return self.export(ctx, ns, i),
            b"const" | b"let" | b"var" => {
                self.declaration(ctx, ns, i);
            }
            b"return" => {
                *i += 1;
                let empty = *i >= ns.len() || t(*i) == b";" || newline_after(tree, ns, at);
                return Flow::Return(if empty { V::Undefined } else { self.expr(ctx, ns, i) });
            }
            b"throw" => {
                *i += 1;
                self.expr(ctx, ns, i);
                return Flow::Throw;
            }
            b"function" => {
                while *i < ns.len() && t_at(tree, ns, *i) != b'{' {
                    *i += 1;
                }
                *i += 1;
            }
            b"if" => {
                let c = ns.get(at + 1).map_or(unknown("?"), |&g| self.whole(ctx, &significant(tree, g)));
                *i = at + 2;
                let cond = self.truth(&c);
                let (yes, no) = (self.child_scope(ctx, cond.is_none()), self.child_scope(ctx, cond.is_none()));
                let a = if cond == Some(false) { self.skip(ctx, ns, i); Flow::Next } else { self.body(&yes, ns, i) };
                if t(*i) == b";" && t(*i + 1) == b"else" {
                    *i += 1;
                }
                let b = if t(*i) != b"else" {
                    Flow::Next
                } else {
                    *i += 1;
                    if cond == Some(true) {
                        if t(*i) == b"if" { *i += 2; }
                        self.skip(ctx, ns, i);
                        Flow::Next
                    } else {
                        self.body(&no, ns, i)
                    }
                };
                return match (cond, a, b) {
                    (Some(true), a, _) => a,
                    (Some(false), _, b) => b,
                    (None, Flow::Return(a), Flow::Return(b)) => Flow::Return(self.join(&a, &b, 0)),
                    (None, Flow::Return(v), _) | (None, _, Flow::Return(v)) => {
                        // Read the rest as well, then merge both possibilities
                        return match self.block(ctx, &ns[(*i).min(ns.len())..]) {
                            Flow::Return(r) => { *i = ns.len(); Flow::Return(self.join(&v, &r, 0)) }
                            _ => { *i = ns.len(); Flow::Return(self.join(&v, &V::Undefined, 0)) }
                        };
                    }
                    (None, ..) => Flow::Next,
                };
            }
            b"for" => {
                let g = at + 1 + (t(at + 1) == b"await") as usize;
                *i = g + 1;
                let head = ns.get(g).map(|&g| significant(tree, g)).unwrap_or_default();
                return self.for_loop(ctx, &head, ns, i);
            }
            b"while" | b"do" | b"switch" => {
                *i = at + if t(at) == b"do" { 1 } else { 2 };
                let inner = self.child_scope(ctx, true);
                let r = self.body(&inner, ns, i);
                if t(at) == b"do" && t(*i) == b"while" {
                    *i += 2;
                }
                if let Flow::Return(_) = r {
                    return Flow::Return(unknown("?"));
                }
            }
            b"try" => {
                *i += 1;
                let inner = self.child_scope(ctx, true);
                let r = self.body(&inner, ns, i);
                while matches!(t(*i), b"catch" | b"finally") {
                    *i += 1;
                    if t_at(tree, ns, *i) == b'(' {
                        *i += 1;
                    }
                    let inner = self.child_scope(ctx, true);
                    self.body(&inner, ns, i);
                }
                if let Flow::Return(_) = r {
                    return Flow::Return(unknown("?"));
                }
            }
            _ if t_first(tree, ns[at]) == b'{' => {
                *i += 1;
                let inner = self.child_scope(ctx, false);
                return self.block(&inner, &significant(tree, ns[at]));
            }
            _ => {
                loop {
                    let v = self.expr(ctx, ns, i);
                    // A call made for its side effects, like `__exportStar(require("x"), exports)`, runs right away
                    if let V::Deferred(d) = &v
                        && let Source::Call(..) = d.source
                    {
                        self.force(v);
                    }
                    if t(*i) != b"," {
                        break;
                    }
                    *i += 1;
                }
            }
        }
        Flow::Next
    }

    fn for_loop(&self, ctx: &Ctx<'a>, head: &[usize], ns: &[usize], i: &mut usize) -> Flow<'a> {
        let word = |w: &[u8]| head.iter().position(|&n| ctx.tree.text(n) == w);
        let decl = matches!(head.first().map(|&n| ctx.tree.text(n)), Some(b"const" | b"let" | b"var")) as usize;
        let at = *i;
        if let Some(k) = word(b"of").or_else(|| word(b"in")).filter(|&k| k > decl) {
            let over = self.whole(ctx, &head[k + 1..]);
            let items = if word(b"of").is_some() {
                self.items(&over)
            } else {
                match self.force(over) {
                    V::Obj(o) if !has_unknown_key(&o.borrow()) => Some(o.borrow().keys().map(|k| string(k.as_str())).collect()),
                    _ => None,
                }
            };
            if let Some(items) = items.filter(|x| x.len() <= 2000) {
                for v in items {
                    *i = at;
                    let inner = self.child_scope(ctx, false);
                    self.bind(&inner, &head[decl..k], v);
                    // `continue` and `break` are skipped as expressions. Assuming the rest ran would be wrong, so treat it as an unknown branch
                    let jumps = body_has(ctx.tree, ns.get(at).copied(), &[b"continue", b"break"]);
                    let inner = Ctx { may: inner.may || jumps, ..inner };
                    if let r @ (Flow::Return(_) | Flow::Throw) = self.body(&inner, ns, i) {
                        *i = at;
                        self.skip(ctx, ns, i);
                        return if jumps { Flow::Return(unknown("?")) } else { r };
                    }
                }
                *i = at;
                self.skip(ctx, ns, i);
                return Flow::Next;
            }
            let inner = self.child_scope(ctx, true);
            self.bind(&inner, &head[decl..k], unknown("?"));
            return match self.body(&inner, ns, i) {
                Flow::Return(_) => Flow::Return(unknown("?")),
                _ => Flow::Next,
            };
        }
        let inner = self.child_scope(ctx, true);
        if let Some(&n) = head.get(1).filter(|_| decl == 1) {
            self.declare(&inner, ctx.tree.text(n), unknown("?"));
        }
        match self.body(&inner, ns, i) {
            Flow::Return(_) => Flow::Return(unknown("?")),
            _ => Flow::Next,
        }
    }

    fn declaration(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize) -> Vec<String> {
        let t = |k: usize| ns.get(k).map_or(&b""[..], |&n| ctx.tree.text(n));
        let mut names = Vec::new();
        loop {
            *i += 1;
            let at = *i;
            if at >= ns.len() {
                return names;
            }
            names.push(String::from_utf8_lossy(t(at)).into_owned());
            *i += 1;
            // Skip the type annotation
            if t(*i) == b":" {
                while *i < ns.len() && !matches!(t(*i), b"=" | b";") {
                    *i += 1;
                }
            }
            let v = if t(*i) == b"=" {
                *i += 1;
                self.expr(ctx, ns, i)
            } else {
                V::Undefined
            };
            self.bind(ctx, &ns[at..at + 1], v);
            if t(*i) != b"," {
                return names;
            }
        }
    }

    fn import_statement(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize) {
        let tree = ctx.tree;
        let Some(from) = ns[*i..].iter().position(|&n| tree.nodes[n].kind == Kind::String).map(|k| k + *i) else { return };
        let m = self.import(&unquote(tree.text(ns[from])), ctx);
        let mut k = *i + 1;
        *i = from + 1;
        while k < from {
            let t = tree.text(ns[k]);
            match t {
                b"*" => {
                    self.declare(ctx, tree.text(ns[k + 2]), m.clone());
                    k += 2;
                }
                b"from" | b"," | b"type" => {}
                _ if t[0] == b'{' => {
                    for (a, b) in specifiers(tree, ns[k]) {
                        let v = if a == "default" { self.defer_default(&m) } else { self.member(&m, &a) };
                        self.declare(ctx, b.as_bytes(), v);
                    }
                }
                _ => self.declare(ctx, t, self.defer_default(&m)),
            }
            k += 1;
        }
        // `import x from "x" with { type: "json" }`
        if ns.get(*i).is_some_and(|&n| matches!(tree.text(n), b"with" | b"assert")) {
            *i += 2;
        }
    }

    fn export(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize) -> Flow<'a> {
        let tree = ctx.tree;
        let t = |k: usize| ns.get(k).map_or(&b""[..], |&n| tree.text(n));
        let exports = self.lookup(&ctx.scope, "exports");
        let set = |k: &str, v: V<'a>| self.assign_member(&exports, &string(k), v, false);
        *i += 1;
        match t(*i) {
            b"default" => {
                *i += 1;
                let v = self.expr(ctx, ns, i);
                set("default", v);
            }
            b"const" | b"let" | b"var" => {
                for n in self.declaration(ctx, ns, i) {
                    set(&n, self.lookup(&ctx.scope, &n));
                }
            }
            b"function" => {
                let n = String::from_utf8_lossy(t(*i + 1)).into_owned();
                set(&n, self.lookup(&ctx.scope, &n));
                return self.statement(ctx, ns, i);
            }
            b"*" => {
                let from = ns[*i..].iter().position(|&n| tree.nodes[n].kind == Kind::String).map_or(ns.len() - 1, |k| k + *i);
                let m = self.import(&unquote(t(from)), ctx);
                if t(*i + 1) == b"as" {
                    set(&String::from_utf8_lossy(t(*i + 2)), m);
                } else if let V::Obj(e) = &exports {
                    self.spread_into(&mut e.borrow_mut(), m);
                }
                *i = from + 1;
            }
            g if g.first() == Some(&b'{') => {
                let specs = specifiers(tree, ns[*i]);
                *i += 1;
                let source = (t(*i) == b"from").then(|| {
                    *i += 2;
                    self.import(&unquote(t(*i - 1)), ctx)
                });
                for (a, b) in specs {
                    let v = match &source {
                        Some(m) if a == "default" => self.defer_default(m),
                        Some(m) => self.member(m, &a),
                        None => self.lookup(&ctx.scope, &a),
                    };
                    set(&b, v);
                }
            }
            _ => {}
        }
        Flow::Next
    }

    // ---- variables and assignment

    fn declare(&self, ctx: &Ctx<'a>, name: &[u8], v: V<'a>) {
        ctx.scope.vars.borrow_mut().insert(String::from_utf8_lossy(name).into(), v);
    }

    fn lookup(&self, scope: &Rc<Scope<'a>>, name: &str) -> V<'a> {
        let mut s = Some(scope);
        while let Some(x) = s {
            if let Some(v) = x.vars.borrow().get(name) {
                return v.clone();
            }
            s = x.parent.as_ref();
        }
        unknown(name)
    }

    fn assign_variable(&self, ctx: &Ctx<'a>, name: &str, v: V<'a>) {
        let mut s = Some(&ctx.scope);
        while let Some(x) = s {
            if let Some(old) = x.vars.borrow_mut().get_mut(name) {
                *old = if ctx.may { self.join(old, &v, 0) } else { v };
                return;
            }
            s = x.parent.as_ref();
        }
    }

    fn assign_member(&self, target: &V<'a>, key: &V<'a>, v: V<'a>, may: bool) {
        let object = match self.force(target.clone()) {
            V::Obj(o) => Some(o),
            V::Fn(f) => Some(f.props.clone()),
            _ => None,
        };
        if let Some(o) = object {
            let mut o = o.borrow_mut();
            match key {
                V::Unknown(n, p) => put_unknown(&mut o, n.clone(), p.clone()),
                k => {
                    let Some(k) = key_of(k) else { return put_unknown(&mut o, "?".into(), "".into()) };
                    let v = if may { self.join(o.get(&k).unwrap_or(&V::Undefined), &v, 0) } else { v };
                    put(&mut o, &k, v);
                }
            }
        }
    }

    /// Destructuring and parameters. `ns` is one pattern, possibly with `= default`.
    fn bind(&self, ctx: &Ctx<'a>, ns: &[usize], mut v: V<'a>) {
        let tree = ctx.tree;
        let Some(&first) = ns.first() else { return };
        if let Some(eq) = ns.iter().position(|&n| tree.text(n) == b"=") {
            let default = || self.whole(ctx, &ns[eq + 1..]);
            v = if let V::Deferred(_) = v { self.force(v) } else { v };
            match &v {
                V::Undefined => v = default(),
                V::Unknown(..) => v = self.join(&v, &default(), 0),
                _ => {}
            }
        }
        match t_first(tree, first) {
            b'{' => {
                let mut taken = Vec::new();
                for p in split(tree, &significant(tree, first)) {
                    let name = tree.text(p[0]);
                    if name == b"..." {
                        let rest = match self.force(v.clone()) {
                            V::Obj(o) => object(o.borrow().iter().filter(|(k, _)| !taken.contains(*k)).map(|(k, v)| (k.clone(), v.clone())).collect()),
                            v => v,
                        };
                        self.bind(ctx, &p[1..], rest);
                        continue;
                    }
                    let key = if tree.nodes[p[0]].kind == Kind::String { unquote(name) } else { String::from_utf8_lossy(name).into() };
                    let m = self.member(&v, &key);
                    taken.push(key);
                    let target = if p.get(1).is_some_and(|&n| tree.text(n) == b":") { &p[2..] } else { p };
                    self.bind(ctx, target, m);
                }
            }
            b'[' => {
                let items = self.items(&v);
                for (k, p) in split_holes(tree, &significant(tree, first)).into_iter().enumerate().filter(|(_, p)| !p.is_empty()) {
                    if tree.text(p[0]) == b"..." {
                        let rest = items.as_ref().map_or(unknown("?"), |x| array(x.iter().skip(k).cloned().collect()));
                        self.bind(ctx, &p[1..], rest);
                    } else {
                        let x = items.as_ref().map_or(unknown("?"), |x| x.get(k).cloned().unwrap_or(V::Undefined));
                        self.bind(ctx, p, x);
                    }
                }
            }
            _ => self.declare(ctx, tree.text(first), v),
        }
    }

    // ---- functions

    fn func(&self, ctx: &Ctx<'a>, params: Vec<usize>, body: Vec<usize>, block: bool) -> V<'a> {
        V::Fn(Rc::new(Func { tree: ctx.tree, file: ctx.file.clone(), params, body, block, scope: ctx.scope.clone(), props: Default::default() }))
    }

    fn call(&self, f: &Rc<Func<'a>>, args: Vec<V<'a>>) -> V<'a> {
        if self.depth.get() >= MAX_DEPTH {
            return unknown("?");
        }
        self.depth.set(self.depth.get() + 1);
        let scope = Rc::new(Scope { vars: Default::default(), parent: Some(f.scope.clone()) });
        let ctx = Ctx { tree: f.tree, file: f.file.clone(), scope, may: false, esm: false };
        for (k, p) in split(f.tree, &f.params).into_iter().enumerate() {
            if f.tree.text(p[0]) == b"..." {
                self.bind(&ctx, &p[1..], array(args.iter().skip(k).cloned().collect()));
            } else {
                self.bind(&ctx, p, args.get(k).cloned().unwrap_or(V::Undefined));
            }
        }
        let r = if f.block {
            match f.body.first().map(|&b| self.block(&ctx, &significant(f.tree, b))) {
                Some(Flow::Return(v)) => v,
                Some(Flow::Throw) => unknown("?"),
                _ => V::Undefined,
            }
        } else {
            self.whole(&ctx, &f.body)
        };
        self.depth.set(self.depth.get() - 1);
        r
    }

    /// Contents of an array whose elements are all known
    fn items(&self, v: &V<'a>) -> Option<Vec<V<'a>>> {
        match self.force(v.clone()) {
            V::Arr(a) => Some(a.borrow().clone()).filter(|a| !a.iter().any(|x| matches!(x, V::Unknown(n, _) if &**n == "$rest"))),
            _ => None,
        }
    }

    fn invoke(&self, f: &V<'a>, this: Option<&(V<'a>, String)>, args: Vec<V<'a>>, ctx: &Ctx<'a>) -> V<'a> {
        if let Some((recv, name)) = this
            && let Some(v) = self.builtin(recv, name, &args, ctx)
        {
            return v;
        }
        // Calls that depend on other modules wait until the result is needed, unless they could change their arguments
        let lazy = |v: &V<'a>| matches!(v, V::Module(..) | V::Deferred(_));
        if (lazy(f) || args.iter().any(lazy)) && !args.iter().any(|a| matches!(a, V::Obj(_) | V::Arr(_))) && !matches!(f, V::Unknown(..)) {
            let name = match f {
                V::Module(n, _) => format!("{n}()"),
                V::Deferred(d) if &*d.name != "?" => format!("{}()", d.name),
                _ => "?".into(),
            };
            return defer(name, Source::Call(f.clone(), args));
        }
        match self.force(f.clone()) {
            V::Fn(f) => self.call(&f, args),
            V::Unknown(n, _) => match (&*n, args.first()) {
                ("require", Some(V::Str(s))) => self.import(s, ctx),
                ("require.resolve", Some(V::Str(s))) => modules::resolve(s, &ctx.file, false).map_or(unknown("?"), |p| string(p.to_string_lossy().into_owned())),
                ("eslint/config.defineConfig" | "typescript-eslint.config" | "@eslint/config-helpers.defineConfig", _) => array(args),
                ("eslint/config.globalIgnores", Some(a)) => object(IndexMap::from([("ignores".to_string(), a.clone())])),
                _ => {
                    // An unknown function may modify the objects passed to it
                    for a in &args {
                        if let V::Obj(o) = a {
                            put_unknown(&mut o.borrow_mut(), "?".into(), "".into());
                        }
                    }
                    if &*n == "?" { unknown("?") } else { unknown(format!("{n}()")) }
                }
            },
            _ => unknown("?"),
        }
    }

    fn builtin(&self, recv: &V<'a>, name: &str, args: &[V<'a>], ctx: &Ctx<'a>) -> Option<V<'a>> {
        let arg = |i: usize| args.get(i).cloned().map_or(V::Undefined, |v| self.force(v));
        let apply = |f: &V<'a>, xs: Vec<V<'a>>| match f {
            V::Fn(f) => self.call(f, xs),
            f => self.invoke(f, None, xs, ctx),
        };
        // Resolve a deferred value only when the name looks like an array method
        let methods = ["map", "flatMap", "flat", "concat", "forEach", "filter", "includes", "some", "every", "find", "push", "sort", "reverse", "splice", "unshift", "shift", "pop", "startsWith", "endsWith"];
        let forced = if methods.contains(&name) { self.force(recv.clone()) } else { recv.clone() };
        match &forced {
            V::Unknown(o, _) if &**o == "Array" && name == "isArray" => Some(tri(match self.force(arg(0)) {
                V::Unknown(..) => None,
                v => Some(matches!(v, V::Arr(_))),
            })),
            V::Unknown(o, _) if &**o == "Object" => {
                let first = self.force(arg(0));
                match (name, &first) {
                    ("freeze" | "seal", _) => Some(first),
                    ("assign", V::Obj(o)) => {
                        for a in &args[1..] {
                            let a = if ctx.may { self.weaken(&self.force(a.clone()), 0) } else { a.clone() };
                            self.spread_into(&mut o.borrow_mut(), a);
                        }
                        Some(first.clone())
                    }
                    ("defineProperty", V::Obj(_)) => {
                        let d = arg(2);
                        let v = match self.member(&d, "get") {
                            V::Fn(f) => V::Getter(f),
                            _ => self.member(&d, "value"),
                        };
                        self.assign_member(&first, &arg(1), v, ctx.may);
                        Some(first.clone())
                    }
                    ("keys" | "values" | "entries", V::Obj(o)) if !has_unknown_key(&o.borrow()) => {
                        let pairs: Vec<_> = o.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                        Some(array(
                            pairs
                                .into_iter()
                                .map(|(k, v)| match name {
                                    "keys" => string(k),
                                    "values" => self.force(v),
                                    _ => array(vec![string(k), v]),
                                })
                                .collect(),
                        ))
                    }
                    ("fromEntries", _) => {
                        let mut out = IndexMap::new();
                        for e in self.items(&first)? {
                            let kv = self.items(&e)?;
                            put(&mut out, &key_of(kv.first()?)?, kv.get(1).cloned().unwrap_or(V::Undefined));
                        }
                        Some(object(out))
                    }
                    _ => None,
                }
            }
            V::Arr(a) => {
                let xs = a.borrow().clone();
                Some(match name {
                    "map" => array(xs.into_iter().enumerate().map(|(i, x)| apply(&arg(0), vec![x, V::Num(i as f64)])).collect()),
                    "flatMap" => self.flat(xs.into_iter().map(|x| apply(&arg(0), vec![x])).collect(), 1),
                    "flat" => self.flat(xs, if let V::Num(n) = arg(0) { n.min(10.0) as u32 } else { 1 }),
                    "concat" => array(xs.into_iter().chain(args.iter().flat_map(|a| self.items(a).unwrap_or_else(|| vec![a.clone()]))).collect()),
                    "forEach" => {
                        xs.into_iter().for_each(|x| drop(apply(&arg(0), vec![x])));
                        V::Undefined
                    }
                    "filter" => {
                        let mut out = Vec::new();
                        for x in xs {
                            match self.truth(&if let V::Unknown(n, _) = arg(0) { if &*n == "Boolean" { x.clone() } else { unknown("?") } } else { apply(&arg(0), vec![x.clone()]) }) {
                                Some(true) => out.push(x),
                                Some(false) => {}
                                None => out.push(self.weaken(&x, 0)),
                            }
                        }
                        array(out)
                    }
                    "includes" => tri(xs.iter().map(|x| self.same(x, &arg(0), false)).fold(Some(false), or)),
                    "some" => tri(xs.into_iter().map(|x| self.truth(&apply(&arg(0), vec![x]))).fold(Some(false), or)),
                    "every" => tri(xs.into_iter().map(|x| self.truth(&apply(&arg(0), vec![x])).map(|b| !b)).fold(Some(false), or).map(|b| !b)),
                    "find" => {
                        for x in xs {
                            match self.truth(&apply(&arg(0), vec![x.clone()])) {
                                Some(true) => return Some(x),
                                Some(false) => {}
                                None => return Some(unknown("?")),
                            }
                        }
                        V::Undefined
                    }
                    "push" => {
                        a.borrow_mut().extend(args.iter().map(|x| if ctx.may { self.weaken(&self.force(x.clone()), 0) } else { x.clone() }));
                        unknown("?")
                    }
                    // Anything that may change the order or the contents makes the whole array unknown
                    "sort" | "reverse" | "splice" | "unshift" | "shift" | "pop" => {
                        *a.borrow_mut() = vec![unknown("?")];
                        unknown("?")
                    }
                    _ => unknown("?"),
                })
            }
            V::Str(s) => Some(match (name, arg(0)) {
                ("startsWith", V::Str(p)) => V::Bool(s.starts_with(&*p)),
                ("endsWith", V::Str(p)) => V::Bool(s.ends_with(&*p)),
                ("includes", V::Str(p)) => V::Bool(s.contains(&*p)),
                _ => unknown("?"),
            }),
            _ => None,
        }
    }

    fn flat(&self, xs: Vec<V<'a>>, depth: u32) -> V<'a> {
        let mut out = Vec::new();
        for x in xs {
            match self.force(x.clone()) {
                V::Arr(a) if depth > 0 => match self.flat(a.borrow().clone(), depth - 1) {
                    V::Arr(b) => out.extend(b.borrow().iter().cloned()),
                    _ => unreachable!(),
                },
                _ => out.push(x),
            }
        }
        array(out)
    }

    fn spread_into(&self, o: &mut IndexMap<String, V<'a>>, v: V<'a>) {
        match self.force(v) {
            V::Obj(x) => {
                // Copy first, in case the object is spread into itself
                let entries: Vec<_> = match x.try_borrow() {
                    Ok(x) => x.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                    Err(_) => return,
                };
                for (k, v) in entries {
                    put(o, &k, v);
                }
            }
            V::Unknown(n, p) => put_unknown(o, n, p),
            V::Fn(_) | V::Arr(_) => put_unknown(o, "?".into(), "".into()),
            _ => {}
        }
    }

    // ---- expressions

    /// Returns a value only if everything was read as a single expression.
    fn whole(&self, ctx: &Ctx<'a>, ns: &[usize]) -> V<'a> {
        let mut i = 0;
        let mut v = self.expr(ctx, ns, &mut i);
        while ns.get(i).is_some_and(|&n| ctx.tree.text(n) == b",") {
            i += 1;
            v = self.expr(ctx, ns, &mut i);
        }
        if i >= ns.len() { v } else { unknown("?") }
    }

    fn expr(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize) -> V<'a> {
        self.steps.set(self.steps.get() + 1);
        if self.steps.get() > MAX_STEPS || self.depth.get() >= MAX_DEPTH {
            *i = ns.len();
            return unknown("?");
        }
        self.depth.set(self.depth.get() + 1);
        let v = self.assignment(ctx, ns, i);
        self.depth.set(self.depth.get() - 1);
        v
    }

    fn assignment(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize) -> V<'a> {
        let tree = ctx.tree;
        let t = |k: usize| ns.get(k).map_or(&b""[..], |&n| tree.text(n));
        // Arrow function
        let at = *i + (t(*i) == b"async") as usize;
        let params = ns.get(at).copied();
        let mut arrow = at + 1;
        if t(arrow) == b":" && t_at(tree, ns, at) == b'(' {
            // Return type
            arrow = (arrow..ns.len()).find(|&k| matches!(t(k), b"=>" | b"," | b";")).unwrap_or(ns.len());
        }
        if t(arrow) == b"=>"
            && let Some(p) = params
        {
            let params = if tree.nodes[p].kind == Kind::Group { significant(tree, p) } else { vec![p] };
            *i = arrow + 1;
            let is_async = at != arrow - 1 && t(at - (at > 0) as usize) == b"async";
            if t_at(tree, ns, *i) == b'{' {
                *i += 1;
                return if is_async { unknown("?") } else { self.func(ctx, params, vec![ns[*i - 1]], true) };
            }
            // Evaluate and discard, just to find the end of the expression
            let start = *i;
            let probe = Ctx { may: true, ..self.child_scope(ctx, true) };
            for q in split(tree, &params) {
                self.bind(&probe, if tree.text(q[0]) == b"..." { &q[1..] } else { q }, unknown("?"));
            }
            self.end_of_expr(&probe, ns, i);
            return self.func(ctx, params, ns[start..*i].to_vec(), false);
        }
        let start = *i;
        let mut target = None;
        let v = self.binary(ctx, ns, i, 0, &mut target);
        match t(*i) {
            b"?" => {
                *i += 1;
                let cond = self.truth(&v);
                let (yes, no) = (Ctx { may: ctx.may || cond.is_none(), ..self.child_scope(ctx, false) }, Ctx { may: ctx.may || cond.is_none(), ..self.child_scope(ctx, false) });
                let a = if cond == Some(false) { self.end_of_expr(ctx, ns, i); V::Undefined } else { self.expr(&yes, ns, i) };
                if t(*i) != b":" {
                    return unknown("?");
                }
                *i += 1;
                let b = if cond == Some(true) { self.end_of_expr(ctx, ns, i); V::Undefined } else { self.expr(&no, ns, i) };
                match cond {
                    Some(true) => a,
                    Some(false) => b,
                    None => self.join(&self.force(a), &self.force(b), 0),
                }
            }
            b"=" => {
                *i += 1;
                let r = self.expr(ctx, ns, i);
                match target {
                    Some((o, k)) => self.assign_member(&o, &k, r.clone(), ctx.may),
                    None if *i > start + 1 && tree.nodes[ns[start]].kind == Kind::Word => self.assign_variable(ctx, &String::from_utf8_lossy(t(start)), r.clone()),
                    None => {}
                }
                r
            }
            // Compound assignment like `+=`. The lexer splits it into the operator and `=`
            b"+" | b"-" | b"*" | b"/" | b"%" | b"|" | b"&" | b"^" | b"||" | b"&&" | b"??" if t(*i + 1) == b"=" => {
                *i += 2;
                self.expr(ctx, ns, i);
                match target {
                    Some((o, k)) => self.assign_member(&o, &k, unknown("?"), true),
                    None => self.assign_variable(ctx, &String::from_utf8_lossy(t(start)), unknown("?")),
                }
                unknown("?")
            }
            b"as" | b"satisfies" => {
                while *i < ns.len() && !matches!(t(*i), b"," | b";" | b"const") && !newline_after(tree, ns, *i) {
                    *i += 1;
                }
                *i += (t(*i) != b"," && t(*i) != b";" && *i < ns.len()) as usize;
                v
            }
            _ => v,
        }
    }

    /// Moves to the end of the expression, leaving no results or assignments behind.
    fn end_of_expr(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize) {
        let t = |k: usize| ns.get(k).map_or(&b""[..], |&n| ctx.tree.text(n));
        let mut nested = 0;
        while *i < ns.len() {
            match t(*i) {
                b"," | b";" => return,
                b"?" => nested += 1,
                b":" if nested == 0 => return,
                b":" => nested -= 1,
                _ => {}
            }
            let operator = |k: usize| {
                ctx.tree.nodes[ns[k]].kind == Kind::Punct && !matches!(t(k), b"++" | b"--" | b"!") || matches!(t(k), b"typeof" | b"new" | b"await" | b"in" | b"instanceof" | b"void" | b"delete" | b"async")
            };
            // A new statement starts when the line changes and neither side is an operator
            let ends = newline_after(ctx.tree, ns, *i) && *i + 1 < ns.len() && !operator(*i) && !operator(*i + 1) && !matches!(t_at(ctx.tree, ns, *i + 1), b'(' | b'[');
            *i += 1;
            if ends {
                return;
            }
        }
    }

    fn binary(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize, min: u8, target: &mut Option<(V<'a>, V<'a>)>) -> V<'a> {
        let t = |k: usize| ns.get(k).map_or(&b""[..], |&n| ctx.tree.text(n));
        let mut left = self.unary(ctx, ns, i, target);
        loop {
            let op = t(*i);
            let power = match op {
                b"??" | b"||" => 1,
                b"&&" => 2,
                b"|" | b"^" | b"&" => 3,
                b"==" | b"!=" | b"===" | b"!==" => 4,
                b"<" | b">" | b"<=" | b">=" | b"in" | b"instanceof" => 5,
                b"<<" => 6,
                b"+" | b"-" => 7,
                b"*" | b"/" | b"%" | b"**" => 8,
                _ => return left,
            };
            if power <= min || t(*i + 1) == b"=" {
                return left;
            }
            *target = None;
            *i += 1;
            if matches!(op, b"&&" | b"||" | b"??") {
                left = self.force(left);
                let take_left = match op {
                    b"&&" => self.truth(&left).map(|b| !b),
                    b"||" => self.truth(&left),
                    _ => if let V::Unknown(..) = left { None } else { Some(!matches!(left, V::Undefined | V::Null)) },
                };
                // The right side may not run, so its assignments stay uncertain
                let inner = Ctx { may: ctx.may || take_left != Some(false), ..self.child_scope(ctx, false) };
                let right = self.binary(&inner, ns, i, power, &mut None);
                left = match (take_left, op) {
                    (Some(true), _) => left,
                    (Some(false), _) => right,
                    // A falsy left side is the same as no value
                    (None, b"&&") => self.join(&V::Undefined, &self.force(right), 0),
                    (None, _) => self.join(&left, &self.force(right), 0),
                };
                continue;
            }
            let right = self.binary(ctx, ns, i, power, &mut None);
            left = match op {
                b"===" => tri(self.same(&left, &right, false)),
                b"!==" => tri(self.same(&left, &right, false).map(|b| !b)),
                b"==" => tri(self.same(&left, &right, true)),
                b"!=" => tri(self.same(&left, &right, true).map(|b| !b)),
                b"+" => concat(&self.force(left), &self.force(right)),
                b"<" | b">" | b"<=" | b">=" => match (&left, &right) {
                    (V::Num(a), V::Num(b)) => V::Bool(match op {
                        b"<" => a < b,
                        b">" => a > b,
                        b"<=" => a <= b,
                        _ => a >= b,
                    }),
                    _ => unknown("?"),
                },
                b"in" => match (key_of(&left), self.force(right)) {
                    (Some(k), V::Obj(o)) if !has_unknown_key(&o.borrow()) => V::Bool(o.borrow().contains_key(&k)),
                    _ => unknown("?"),
                },
                _ => unknown("?"),
            };
        }
    }

    fn unary(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize, target: &mut Option<(V<'a>, V<'a>)>) -> V<'a> {
        let op = ns.get(*i).map_or(&b""[..], |&n| ctx.tree.text(n));
        if !matches!(op, b"!" | b"-" | b"+" | b"~" | b"typeof" | b"void" | b"await" | b"delete" | b"++" | b"--") {
            return self.postfix(ctx, ns, i, target);
        }
        *i += 1;
        let mut place = None;
        let v = self.unary(ctx, ns, i, &mut place);
        match op {
            b"!" => tri(self.truth(&v).map(|b| !b)),
            b"-" => if let V::Num(n) = v { V::Num(-n) } else { unknown("?") },
            b"await" => v,
            b"void" => V::Undefined,
            b"typeof" => match self.force(v) {
                V::Undefined => string("undefined"),
                V::Null | V::Obj(_) | V::Arr(_) => string("object"),
                V::Bool(_) => string("boolean"),
                V::Num(_) => string("number"),
                V::Str(_) => string("string"),
                V::Fn(_) => string("function"),
                _ => unknown("?"),
            },
            b"delete" => {
                if let Some((o, k)) = place {
                    self.assign_member(&o, &k, V::Undefined, ctx.may);
                }
                unknown("?")
            }
            _ => unknown("?"),
        }
    }

    fn postfix(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize, target: &mut Option<(V<'a>, V<'a>)>) -> V<'a> {
        let tree = ctx.tree;
        let mut v = self.primary(ctx, ns, i);
        let mut this: Option<(V<'a>, String)> = None;
        *target = None;
        while let Some(&n) = ns.get(*i) {
            let t = tree.text(n);
            let group = tree.nodes[n].kind == Kind::Group;
            match t {
                b"." | b"?." if ns.get(*i + 1).is_some_and(|&k| tree.nodes[k].kind == Kind::Word) => {
                    let key = String::from_utf8_lossy(tree.text(ns[*i + 1])).into_owned();
                    if t == b"?." && matches!(v, V::Undefined | V::Null) {
                        (v, this, *target) = (V::Undefined, None, None);
                    } else {
                        *target = Some((v.clone(), string(key.as_str())));
                        let m = self.member(&v, &key);
                        (this, v) = (Some((v, key)), m);
                    }
                    *i += 2;
                }
                b"?." => *i += 1,
                _ if group && t[0] == b'[' => {
                    let key = self.force(self.whole(ctx, &significant(tree, n)));
                    *target = Some((v.clone(), key.clone()));
                    let m = match key_of(&key) {
                        Some(k) => self.member(&v, &k),
                        None => unknown("?"),
                    };
                    (this, v) = (key_of(&key).map(|k| (v, k)), m);
                    *i += 1;
                }
                _ if group && t[0] == b'(' => {
                    let mut args = Vec::new();
                    for p in split(tree, &significant(tree, n)) {
                        if tree.text(p[0]) == b"..." {
                            let x = self.whole(ctx, &p[1..]);
                            args.extend(self.items(&x).unwrap_or_else(|| vec![self.force(x)]));
                        } else {
                            args.push(self.whole(ctx, p));
                        }
                    }
                    v = self.invoke(&v, this.as_ref(), args, ctx);
                    (this, *target) = (None, None);
                    *i += 1;
                }
                // TypeScript's non-null assertion
                b"!" if ns.get(*i + 1).is_none_or(|&k| tree.text(k) != b"=") => *i += 1,
                b"++" | b"--" => {
                    *i += 1;
                    v = unknown("?");
                }
                _ if tree.nodes[n].kind == Kind::String && t[0] == b'`' => {
                    *i += 1;
                    v = unknown("?");
                }
                _ => break,
            }
        }
        v
    }

    fn primary(&self, ctx: &Ctx<'a>, ns: &[usize], i: &mut usize) -> V<'a> {
        let tree = ctx.tree;
        let Some(&n) = ns.get(*i) else { return unknown("?") };
        let t = tree.text(n);
        *i += 1;
        match tree.nodes[n].kind {
            Kind::String if tree.is_leaf(n) => string(unquote(t)),
            Kind::String => self.template(ctx, n),
            Kind::Number => std::str::from_utf8(t).ok().and_then(|s| s.replace('_', "").parse().ok()).map_or(unknown("?"), V::Num),
            Kind::Group => match t[0] {
                b'(' => self.whole(ctx, &significant(tree, n)),
                b'[' => self.array_literal(ctx, n),
                _ => self.object_literal(ctx, n),
            },
            Kind::Word => match t {
                b"true" => V::Bool(true),
                b"false" => V::Bool(false),
                b"null" => V::Null,
                b"undefined" => V::Undefined,
                b"function" | b"async" | b"class" => {
                    let params = (*i..ns.len()).find(|&k| t_at(tree, ns, k) == b'(').filter(|_| t == b"function");
                    let star = ns.get(*i).is_some_and(|&k| tree.text(k) == b"*");
                    while *i < ns.len() && t_at(tree, ns, *i) != b'{' {
                        *i += 1;
                    }
                    *i = (*i + 1).min(ns.len());
                    match params {
                        Some(p) if !star && p < *i - 1 => self.func(ctx, significant(tree, ns[p]), vec![ns[*i - 1]], true),
                        _ => unknown("?"),
                    }
                }
                b"new" => {
                    // Evaluate the arguments only, to move past them
                    let mut inner = None;
                    self.postfix(&Ctx { may: true, ..self.child_scope(ctx, true) }, ns, i, &mut inner);
                    unknown("?")
                }
                _ => self.lookup(&ctx.scope, &String::from_utf8_lossy(t)),
            },
            _ => unknown("?"),
        }
    }

    /// If part of it is unknown, keep the text before it as the known prefix.
    fn template(&self, ctx: &Ctx<'a>, n: usize) -> V<'a> {
        let tree = ctx.tree;
        let mut out = String::new();
        let parts: Vec<usize> = tree.children(n).collect();
        for (k, &c) in parts.iter().enumerate() {
            if tree.nodes[c].kind == Kind::Interpolation {
                match self.force(self.whole(ctx, &significant(tree, c))) {
                    V::Str(s) => out.push_str(&s),
                    V::Num(x) => out.push_str(&x.to_string()),
                    _ => return V::Unknown("?".into(), out.into()),
                }
            } else {
                let t = tree.text(c);
                let t = if k == 0 { t.strip_prefix(b"`").unwrap_or(t) } else { t };
                let t = if k + 1 == parts.len() { t.strip_suffix(b"`").unwrap_or(t) } else { t };
                out.push_str(&unescape(&String::from_utf8_lossy(t)));
            }
        }
        string(out)
    }

    fn array_literal(&self, ctx: &Ctx<'a>, g: usize) -> V<'a> {
        let mut out = Vec::new();
        for p in split(ctx.tree, &significant(ctx.tree, g)) {
            if ctx.tree.text(p[0]) != b"..." {
                out.push(self.whole(ctx, p));
                continue;
            }
            let v = self.whole(ctx, &p[1..]);
            match self.force(v.clone()) {
                V::Arr(a) => out.extend(a.borrow().iter().cloned()),
                V::Undefined | V::Null => {}
                x => out.push(if let V::Unknown(..) = x { x } else { unknown("?") }),
            }
        }
        array(out)
    }

    fn object_literal(&self, ctx: &Ctx<'a>, g: usize) -> V<'a> {
        let tree = ctx.tree;
        let mut out = IndexMap::new();
        for p in split(tree, &significant(tree, g)) {
            let t = |k: usize| p.get(k).map_or(&b""[..], |&n| tree.text(n));
            if t(0) == b"..." {
                self.spread_into(&mut out, self.whole(ctx, &p[1..]));
                continue;
            }
            // `get x() {…}`, `async x() {…}`
            let skip = (matches!(t(0), b"get" | b"set" | b"async" | b"*") && p.len() > 2 && t(1) != b":" && t_first(tree, p[1]) != b'(') as usize;
            let key = match tree.nodes[p[skip]].kind {
                Kind::String => V::Str(unquote(t(skip)).into()),
                Kind::Group => self.force(self.whole(ctx, &significant(tree, p[skip]))),
                _ => string(String::from_utf8_lossy(t(skip)).into_owned()),
            };
            let v = match p.get(skip + 1) {
                None => self.whole(ctx, p),
                Some(_) if t(skip + 1) == b":" => self.whole(ctx, &p[skip + 2..]),
                Some(&params) if t_first(tree, params) == b'(' => {
                    let f = self.func(ctx, significant(tree, params), p.last().copied().into_iter().collect(), true);
                    match (t(0), f) {
                        (b"get", V::Fn(f)) if skip == 1 => V::Getter(f),
                        (b"set", _) if skip == 1 => continue,
                        (b"async" | b"*", _) if skip == 1 => unknown("?"),
                        (_, f) => f,
                    }
                }
                _ => unknown("?"),
            };
            match key {
                V::Unknown(n, p) => put_unknown(&mut out, n, p),
                k => match key_of(&k) {
                    Some(k) => put(&mut out, &k, v),
                    None => put_unknown(&mut out, "?".into(), "".into()),
                },
            }
        }
        object(out)
    }
}

fn or(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

fn concat<'a>(a: &V<'a>, b: &V<'a>) -> V<'a> {
    let text = |v: &V| match v {
        V::Str(s) => Some(s.to_string()),
        V::Num(n) => Some(n.to_string()),
        _ => None,
    };
    match (a, b) {
        (V::Num(x), V::Num(y)) => V::Num(x + y),
        (V::Str(x), V::Unknown(..)) => V::Unknown("?".into(), x.clone()),
        (V::Unknown(n, p), _) if !p.is_empty() => V::Unknown(n.clone(), p.clone()),
        _ => match (text(a), text(b)) {
            (Some(x), Some(y)) => string(x + &y),
            _ => unknown("?"),
        },
    }
}

fn key_of(v: &V) -> Option<String> {
    match v {
        V::Str(s) => Some(s.to_string()),
        V::Num(n) => Some(n.to_string()),
        _ => None,
    }
}

fn has_unknown_key(o: &IndexMap<String, V>) -> bool {
    o.keys().any(|k| k.starts_with("$spread"))
}

fn from_json<'a>(v: &Value) -> V<'a> {
    match v {
        Value::Null => V::Null,
        Value::Bool(b) => V::Bool(*b),
        Value::Number(n) => V::Num(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => string(s.as_str()),
        Value::Array(a) => array(a.iter().map(from_json).collect()),
        Value::Object(o) => object(o.iter().map(|(k, v)| (k.clone(), from_json(v))).collect()),
    }
}

/// Children without whitespace and comments, and without the brackets themselves.
fn significant(tree: &Tree, n: usize) -> Vec<usize> {
    let mut v: Vec<usize> = tree.children(n).filter(|&i| !tree.nodes[i].kind.is_trivia()).collect();
    if n != 0 && v.len() >= 2 {
        v.pop();
        v.remove(0);
    }
    v
}

fn split<'n>(tree: &Tree, ns: &'n [usize]) -> Vec<&'n [usize]> {
    split_holes(tree, ns).into_iter().filter(|p| !p.is_empty()).collect()
}

fn split_holes<'n>(tree: &Tree, ns: &'n [usize]) -> Vec<&'n [usize]> {
    ns.split(|&n| tree.text(n) == b",").collect()
}

fn t_first(tree: &Tree, n: usize) -> u8 {
    tree.src[tree.nodes[n].start as usize]
}

fn t_at(tree: &Tree, ns: &[usize], k: usize) -> u8 {
    ns.get(k).map_or(0, |&n| t_first(tree, n))
}

/// Whether the line changes between `ns[k]` and the next token
fn newline_after(tree: &Tree, ns: &[usize], k: usize) -> bool {
    let end = tree.nodes[ns[k]].end as usize;
    ns.get(k + 1).is_none_or(|&n| tree.src[end..tree.nodes[n].start as usize].contains(&b'\n'))
}

fn body_has(tree: &Tree, n: Option<usize>, words: &[&[u8]]) -> bool {
    n.is_some_and(|n| (n..tree.nodes[n].next as usize).any(|i| words.contains(&tree.text(i))))
}

/// Turns `{ a, b as c, type d }` into (original name, bound name) pairs.
fn specifiers(tree: &Tree, g: usize) -> Vec<(String, String)> {
    let name = |n: usize| {
        let t = tree.text(n);
        if tree.nodes[n].kind == Kind::String { unquote(t) } else { String::from_utf8_lossy(t).into_owned() }
    };
    let ns = significant(tree, g);
    split(tree, &ns)
        .into_iter()
        .map(|p| {
            let p = if p.len() % 2 == 0 && tree.text(p[0]) == b"type" { &p[1..] } else { p };
            (name(p[0]), name(p[p.len() - 1]))
        })
        .collect()
}

pub fn unquote(t: &[u8]) -> String {
    let s = String::from_utf8_lossy(t);
    unescape(s.get(1..s.len().saturating_sub(1)).unwrap_or(""))
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match (c, c == '\\') {
            (_, true) => match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\n') | None => {}
                Some(c) => out.push(c),
            },
            _ => out.push(c),
        }
    }
    out
}
