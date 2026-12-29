//! `[[pair]]`: two things that belong together, such as a method and its documentation.
//!
//! Each side yields names or parameters. They are joined by method, or file by file, and compared.
//! Whatever cannot be found or read for certain is left alone.

use crate::lex::doc::DocStyle;
use crate::lex::{FileType, parse};
use crate::syntax::{self, Node, java};
use crate::tree::{Kind, Lang, Tree};
use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Def {
    pub name: String,
    #[serde(default)]
    pub langs: Vec<String>,
    /// Only for files that match, written as in `.gitignore`
    #[serde(default)]
    pub files: Vec<String>,
    /// Compare method by method. Without it, file by file
    each: Option<Each>,
    a: Side,
    b: Side,
    /// `a in b`, `a = b` or `a accepts b`
    expect: String,
    /// Names that may be on one side only. For keys, the last part is enough
    #[serde(default)]
    ignore: Vec<String>,
    /// `{name}`, `{key}`, `{detail}` and `{other}` are filled in
    pub message: String,
    pub severity: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Each {
    Method,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Side {
    /// A path from the directory of the config, or `doc` for the documentation of a declaration. Without it, the checked file
    from: Option<String>,
    take: Option<Take>,
    /// For `keys`: the key to start from
    root: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Take {
    Params,
    Keys,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Expect {
    In,
    Same,
    Accepts,
}

/// How the two sides are joined, with everything that can go wrong checked up front.
#[derive(Debug)]
enum Plan {
    /// Documentation against its declaration. True if the documentation is `a`
    Doc(bool),
    /// A declaration against signatures in other files
    Signatures(String),
    Files,
}

#[derive(Debug)]
pub struct Pair {
    pub def: Def,
    dir: PathBuf,
    expect: Expect,
    plan: Plan,
}

#[derive(Debug)]
pub struct Finding {
    pub offset: usize,
    /// The declaration this is about, as bytes
    pub span: (usize, usize),
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    Required,
    Optional,
    Rest,
    Key,
    OptionalKey,
    KeyRest,
    Block,
}

#[derive(Debug, Clone, PartialEq)]
struct Param {
    name: String,
    how: How,
    offset: usize,
}

#[derive(Debug)]
struct Decl {
    key: String,
    /// None if the parameters cannot be told, as with `...`
    params: Option<Vec<Param>>,
    /// Takes more than it names, so the documentation may name what the parameters do not
    open: bool,
    /// The parameters named in the documentation, if there is any
    doc: Option<Vec<(String, usize)>>,
    span: (usize, usize),
}

impl Pair {
    pub fn new(def: Def, dir: &Path) -> Result<Self, String> {
        let expect = match def.expect.split_whitespace().collect::<Vec<_>>()[..] {
            ["a", "in", "b"] => Expect::In,
            ["a", "=", "b"] => Expect::Same,
            ["a", "accepts", "b"] => Expect::Accepts,
            _ => return Err("`expect` must be `a in b`, `a = b` or `a accepts b`".into()),
        };
        let doc = |s: &Side| s.from.as_deref() == Some("doc") && s.take == Some(Take::Params);
        let own = |s: &Side| s.from.is_none() && s.take == Some(Take::Params);
        let plan = match def.each {
            Some(Each::Method) if expect == Expect::Accepts => match &def.b.from {
                Some(f) if own(&def.a) && f.ends_with(".rbs") && def.b.take == Some(Take::Params) => Plan::Signatures(f.clone()),
                _ => return Err("`a accepts b` needs `a = { take = \"params\" }` and `b = { from = \"….rbs\", take = \"params\" }`".into()),
            },
            Some(Each::Method) if doc(&def.a) && own(&def.b) => Plan::Doc(true),
            Some(Each::Method) if own(&def.a) && doc(&def.b) => Plan::Doc(false),
            Some(Each::Method) => return Err("one side must be `{ from = \"doc\", take = \"params\" }`, and the other `{ take = \"params\" }`".into()),
            None => {
                if expect == Expect::Accepts || [&def.a, &def.b].iter().any(|s| s.from.is_none() || s.take != Some(Take::Keys)) {
                    return Err("without `each`, both sides need `from` and `take = \"keys\"`".into());
                }
                Plan::Files
            }
        };
        Ok(Pair { def, dir: dir.into(), expect, plan })
    }

    pub fn check(&self, tree: &Tree, path: &Path, store: &Store, style: DocStyle) -> Vec<Finding> {
        match &self.plan {
            Plan::Doc(first) => self.check_docs(tree, *first, style),
            Plan::Signatures(glob) => self.check_signatures(tree, &store.signatures(&self.dir, glob)),
            Plan::Files => self.check_files(tree, path),
        }
    }

    fn ignores(&self, name: &str) -> bool {
        self.def.ignore.iter().any(|i| i.split('.').eq(name.split('\0')) || name.rsplit('\0').next() == Some(i))
    }

    pub fn uses_docs(&self) -> bool {
        matches!(self.plan, Plan::Doc(_))
    }

    fn message(&self, name: &str, key: &str, detail: &str, other: &str) -> String {
        self.def.message.replace("{name}", name).replace("{key}", key).replace("{detail}", detail).replace("{other}", other)
    }

    fn check_docs(&self, tree: &Tree, doc_first: bool, style: DocStyle) -> Vec<Finding> {
        let mut out = Vec::new();
        for d in declarations(tree, style) {
            let (Some(doc), Some(params)) = (&d.doc, &d.params) else { continue };
            let mut report = |name: &str, offset| {
                if !self.ignores(name) {
                    out.push(Finding { offset, span: d.span, message: self.message(name, &d.key, "", "") });
                }
            };
            if (doc_first || self.expect == Expect::Same) && !d.open {
                doc.iter().filter(|(n, _)| !params.iter().any(|p| p.name == *n)).for_each(|(n, o)| report(n, *o));
            }
            if !doc_first || self.expect == Expect::Same {
                let named = |p: &&Param| !matches!(p.how, How::Rest | How::KeyRest | How::Block);
                params.iter().filter(named).filter(|p| !doc.iter().any(|(n, _)| *n == p.name)).for_each(|p| report(&p.name, p.offset));
            }
        }
        out
    }

    fn check_signatures(&self, tree: &Tree, index: &Signatures) -> Vec<Finding> {
        let mut out = Vec::new();
        for d in declarations(tree, DocStyle::default()) {
            let (Some(params), Some((file, Some(overloads)))) = (&d.params, index.get(&d.key)) else { continue };
            if let Some(detail) = overloads.iter().find_map(|o| refuses(params, o)) {
                let other = file.strip_prefix(&self.dir).unwrap_or(file).to_string_lossy();
                out.push(Finding { offset: d.span.0, span: d.span, message: self.message("", &d.key, &detail, &other) });
            }
        }
        out
    }

    /// Reports what this file has and its partner lacks. The rest is reported in the partner.
    fn check_files(&self, tree: &Tree, path: &Path) -> Vec<Finding> {
        let Ok(rel) = path.strip_prefix(&self.dir) else { return vec![] };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let sides = [(&self.def.a, &self.def.b), (&self.def.b, &self.def.a)];
        for (own, other) in sides.into_iter().take(if self.expect == Expect::Same { 2 } else { 1 }) {
            let Some(partner) = translate(own.from.as_ref().unwrap(), other.from.as_ref().unwrap(), &rel) else { continue };
            let file = self.dir.join(&partner);
            let theirs = std::fs::read(&file).ok().and_then(|b| keys(&parse(&b, FileType::from_path(&file)?).ok()?, other.root.as_deref()));
            let (Some(ours), Some(theirs)) = (keys(tree, own.root.as_deref()), theirs) else { continue };
            let theirs: std::collections::HashSet<_> = theirs.into_iter().map(|k| k.0).collect();
            // A missing parent says it all
            let lacks = |k: &str| !theirs.contains(k) && k.rsplit_once('\0').is_none_or(|(p, _)| theirs.contains(p));
            return ours.into_iter().filter(|(k, _)| lacks(k) && !self.ignores(k)).map(|(k, o)| Finding { offset: o, span: (o, o), message: self.message(&k.replace('\0', "."), &rel, "", &partner) }).collect();
        }
        vec![]
    }
}

/// Matches `path` with `from`, and puts what `*` and `**` stood for into `to`.
fn translate(from: &str, to: &str, path: &str) -> Option<String> {
    let re = regex::escape(from).replace(r"\*\*/", "((?:.*/)?)").replace(r"\*", "([^/]*)");
    let m = Regex::new(&format!("^{re}$")).ok()?.captures(path)?;
    let mut found = m.iter().skip(1).flatten().map(|m| m.as_str());
    let mut out = String::new();
    let mut rest = to;
    while let Some(i) = rest.find('*') {
        out.push_str(&rest[..i]);
        rest = rest[i..].strip_prefix("**/").unwrap_or(&rest[i + 1..]);
        out.push_str(found.next()?);
    }
    Some(out + rest)
}

/// Why a method with these parameters cannot be called as the signature says.
fn refuses(params: &[Param], signature: &[Param]) -> Option<String> {
    let count = |l: &[Param], h: How| l.iter().filter(|p| p.how == h).count();
    let range = |l: &[Param]| {
        let min = count(l, How::Required);
        (min, (count(l, How::Rest) == 0).then_some(min + count(l, How::Optional)))
    };
    let show = |(min, max): (usize, Option<usize>)| match max {
        Some(m) if m == min => format!("{min}"),
        Some(m) => format!("{min} to {m}"),
        None => format!("{min} or more"),
    };
    let (own, sig) = (range(params), range(signature));
    let keyed = |p: &&Param| matches!(p.how, How::Key | How::OptionalKey);
    // Ruby turns keywords into a hash for a method that takes none
    let takes_keys = params.iter().any(|p| matches!(p.how, How::Key | How::OptionalKey | How::KeyRest));
    let gives_keys = signature.iter().any(|p| matches!(p.how, How::Key | How::OptionalKey | How::KeyRest));
    if gives_keys && !takes_keys {
        return None;
    }
    if own.0 > sig.0 || own.1.is_some_and(|m| sig.1.is_none_or(|s| m < s)) {
        return Some(format!("it takes {} positional arguments here, and {} there", show(own), show(sig)));
    }
    let open = count(params, How::KeyRest) > 0;
    if let Some(p) = signature.iter().filter(keyed).find(|s| !open && !params.iter().filter(keyed).any(|p| p.name == s.name)) {
        return Some(format!("`{}:` is only there", p.name));
    }
    let needs = |p: &&Param| p.how == How::Key && !signature.iter().any(|s| s.how == How::Key && s.name == p.name);
    if let Some(p) = params.iter().find(needs).filter(|_| count(signature, How::KeyRest) == 0) {
        let there = if signature.iter().any(|s| s.name == p.name && s.how == How::OptionalKey) { "optional there" } else { "not there" };
        return Some(format!("`{}:` is required here, and {there}", p.name));
    }
    None
}

fn declarations(tree: &Tree, style: DocStyle) -> Vec<Decl> {
    let mut out = Vec::new();
    match tree.nodes[0].lang {
        Lang::Java => java(tree, &mut out),
        Lang::Php => php(tree, &mut out),
        Lang::Python => python(tree, style, &mut out),
        Lang::Ruby => methods(tree, 0, "", false, &mut |scope, singleton, def, rest| {
            define(tree, rest.iter().copied(), def, scope, singleton, &mut out);
        }),
        _ => {}
    }
    out
}

fn is(tree: &Tree, i: usize, text: &str) -> bool {
    matches!(tree.nodes[i].kind, Kind::Word | Kind::Punct) && tree.text(i) == text.as_bytes()
}

fn text(tree: &Tree, i: usize) -> String {
    String::from_utf8_lossy(tree.text(i)).into_owned()
}

fn opens(tree: &Tree, i: usize, with: u8) -> bool {
    tree.nodes[i].kind == Kind::Group && tree.src[tree.nodes[i].start as usize] == with
}

/// The children of a group without its brackets, split at each `,` that is not inside `<…>`.
fn split(tree: &Tree, items: impl Iterator<Item = usize>) -> Vec<Vec<usize>> {
    let mut out = vec![vec![]];
    let mut depth = 0;
    for c in items.filter(|&c| !tree.nodes[c].kind.is_trivia()) {
        match tree.text(c) {
            b"," if depth == 0 => {
                out.push(vec![]);
                continue;
            }
            b"<" => depth += 1,
            b">" => depth -= 1,
            _ => {}
        }
        out.last_mut().unwrap().push(c);
    }
    out.retain(|p| !p.is_empty());
    out
}

/// Methods and constructors with a Javadoc comment. What they are made of comes from `languages/spec/java.ebnf`.
fn java(tree: &Tree, out: &mut Vec<Decl>) {
    let comments: Vec<usize> = (0..tree.nodes.len()).filter(|&c| tree.nodes[c].kind == Kind::Comment).collect();
    if comments.is_empty() {
        return;
    }
    let Ok(t) = syntax::parse("java", tree.src) else { return };
    let mut add = |name: java::Identifier, params: java::FormalParameters, (start, _): (usize, usize)| {
        // The last `/** … */` before it, with nothing but spaces and other comments in between
        let mut before = start;
        let doc = comments[..comments.partition_point(|&c| tree.nodes[c].end as usize <= start)].iter().rev().take_while(|&&c| {
            let n = &tree.nodes[c];
            let near = tree.src[n.end as usize..before].iter().all(u8::is_ascii_whitespace);
            before = n.start as usize;
            near
        });
        let Some(&c) = doc.into_iter().find(|&&c| tree.text(c).starts_with(b"/**")) else { return };
        let list = params.formal_parameter().filter_map(|p| p.variable_declarator_id()?.identifier());
        let list = list.map(|p| Param { name: String::from_utf8_lossy(p.text()).into_owned(), how: How::Required, offset: p.range().0 }).collect();
        let doc = tree.doc(c, DocStyle::default()).map(|t| documented(&t, tree.nodes[c].start as usize));
        out.push(Decl { key: String::from_utf8_lossy(name.text()).into_owned(), params: Some(list), open: false, doc, span: (tree.nodes[c].start as usize, params.range().1) });
    };
    for m in t.all::<java::MethodDeclaration>() {
        m.identifier().zip(m.formal_parameters()).into_iter().for_each(|(n, p)| add(n, p, m.range()));
    }
    for m in t.all::<java::ConstructorDeclaration>() {
        m.identifier().zip(m.formal_parameters()).into_iter().for_each(|(n, p)| add(n, p, m.range()));
    }
}

/// PHP functions with a `/** … */` before them.
fn php(tree: &Tree, out: &mut Vec<Decl>) {
    for c in (0..tree.nodes.len()).filter(|&c| tree.nodes[c].kind == Kind::Comment && tree.text(c).starts_with(b"/**")) {
        let mut next = tree.next_sig(c);
        let mut name = None;
        let mut function = false;
        while let Some(i) = next {
            next = tree.next_sig(i);
            if is(tree, i, "function") {
                function = true;
                continue;
            }
            if let (true, Some(n)) = (opens(tree, i, b'('), name) {
                // Of several comments, only the last one is about this
                let doc_comment = |&n: &usize| tree.nodes[n].kind == Kind::Comment && tree.text(n).starts_with(b"/**");
                if !function || tree.preceding(i).find(doc_comment) != Some(c) {
                    break;
                }
                let mut params = Vec::new();
                for p in split(tree, tree.children(i).skip(1).take_while(|&c| !is(tree, c, ")"))) {
                    if let Some(&w) = p.iter().find(|&&w| tree.nodes[w].kind == Kind::Word && tree.text(w).starts_with(b"$")) {
                        let how = if p.iter().any(|&c| is(tree, c, "...")) { How::Rest } else { How::Required };
                        params.push(Param { name: text(tree, w), how, offset: tree.nodes[w].start as usize });
                    }
                }
                let doc = tree.doc(c, DocStyle::default()).map(|t| documented(&t, tree.nodes[c].start as usize));
                let inside = |g: usize| g..tree.nodes[g].next as usize;
                let body = std::iter::successors(next, |&n| tree.next_sig(n)).take_while(|&n| !is(tree, n, ";")).find(|&n| opens(tree, n, b'{'));
                // PHP can take arguments it does not declare. Some libraries announce new ones in a comment first
                let open = params.iter().any(|p| p.how == How::Rest)
                    || inside(i).any(|c| tree.nodes[c].kind == Kind::Comment && tree.text(c).contains(&b'$'))
                    || body.is_some_and(|b| inside(b).any(|w| tree.nodes[w].kind == Kind::Word && tree.text(w).starts_with(b"func_")));
                out.push(Decl { key: text(tree, n), params: Some(params), open, doc, span: (tree.nodes[c].start as usize, tree.nodes[i].end as usize) });
                break;
            }
            if ["class", "interface", "enum", "trait", ";", "=", ","].iter().any(|s| is(tree, i, s)) || opens(tree, i, b'{') {
                break;
            }
            name = (tree.nodes[i].kind == Kind::Word).then_some(i);
        }
    }
}

/// Functions with a docstring, and classes whose docstring describes `__init__`.
fn python(tree: &Tree, style: DocStyle, out: &mut Vec<Decl>) {
    for head in (0..tree.nodes.len()).filter(|&i| is(tree, i, "def") || is(tree, i, "class")) {
        let after = |i: usize| tree.next_sig(i);
        let Some(name) = after(head).filter(|&n| tree.nodes[n].kind == Kind::Word) else { continue };
        let Some(body) = std::iter::successors(after(name), |&n| after(n)).find(|&n| is(tree, n, ":")).and_then(after) else { continue };
        let block = tree.nodes[body].kind == Kind::Block;
        let first = if block { tree.children(body).find(|&c| !tree.nodes[c].kind.is_trivia()) } else { Some(body) };
        let Some(string) = first.filter(|&s| tree.nodes[s].kind == Kind::String) else { continue };
        let signature = if is(tree, head, "def") {
            Some(name)
        } else {
            tree.children(body).filter(|&c| block && is(tree, c, "def")).filter_map(after).find(|&n| is(tree, n, "__init__"))
        };
        let Some((params, open)) = signature.and_then(|n| python_params(tree, n)) else { continue };
        let Some(doc) = tree.doc(string, style).map(|t| documented(&t, tree.nodes[string].start as usize)) else { continue };
        let end = signature.and_then(after).map_or(0, |g| tree.nodes[g].end).max(tree.nodes[string].end);
        out.push(Decl { key: text(tree, name), params, open, doc: Some(doc), span: (tree.nodes[head].start as usize, end as usize) });
    }
}

/// The parameters after the name of a function, and whether it takes more than it names.
fn python_params(tree: &Tree, name: usize) -> Option<(Option<Vec<Param>>, bool)> {
    // Type parameters may come first
    let group = tree.next_sig(name).and_then(|g| if opens(tree, g, b'[') { tree.next_sig(g) } else { Some(g) }).filter(|&g| opens(tree, g, b'('))?;
    let mut params = Vec::new();
    let mut open = false;
    for (n, p) in split(tree, tree.children(group).skip(1).take_while(|&c| !is(tree, c, ")"))).into_iter().enumerate() {
        // Its commas look like those between parameters
        if p.iter().any(|&w| is(tree, w, "lambda")) {
            return Some((None, open));
        }
        let how = if is(tree, p[0], "**") { How::KeyRest } else if is(tree, p[0], "*") { How::Rest } else { How::Required };
        let Some(&w) = p.get((how != How::Required) as usize).filter(|&&w| tree.nodes[w].kind == Kind::Word) else { continue };
        open |= how != How::Required;
        if n > 0 || !(is(tree, w, "self") || is(tree, w, "cls")) {
            params.push(Param { name: text(tree, w), how, offset: tree.nodes[w].start as usize });
        }
    }
    Some((Some(params), open))
}

/// The parameters named in documentation, whatever its style.
fn documented(doc: &Tree, start: usize) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    for tag in (0..doc.nodes.len()).filter(|&i| doc.nodes[i].kind == Kind::Tag) {
        let words = |i: usize| doc.children(i).filter(|&w| doc.nodes[w].kind == Kind::Word);
        // Either the entry says what it is, or the section around it does
        let section = doc.nodes[tag].parent as usize;
        let (is_param, skip) = match doc.nodes[section].kind {
            Kind::Block => (words(section).next().is_some_and(|h| matches!(doc.text(h), b"Args" | b"Arguments" | b"Parameters" | b"Params")), 0),
            _ => (words(tag).next().is_some_and(|h| matches!(doc.text(h), b"@param" | b"param" | b"parameter" | b"arg" | b"argument")), 1),
        };
        // `None` under a heading means that there are no parameters
        let names = words(tag).skip(skip).filter(|&w| is_param && !matches!(doc.text(w), b"None" | b"$this" | b"Note" | b"Notes" | b"Example" | b"Examples" | b"Warning" | b"Returns" | b"Raises"));
        out.extend(names.map(|w| (text(doc, w), start + doc.nodes[w].start as usize)));
    }
    out
}

/// What to do with a method: its scope, whether it is in `class << self`, `def`, and what comes after that.
type Visit<'a> = dyn FnMut(&str, bool, usize, &[usize]) + 'a;

/// Methods directly inside classes and modules, in Ruby and in RBS.
/// Others, such as those in a block, may end up anywhere, so they are left alone.
fn methods(tree: &Tree, parent: usize, scope: &str, singleton: bool, visit: &mut Visit) {
    let items: Vec<usize> = tree.children(parent).filter(|&c| !matches!(tree.nodes[c].kind, Kind::Space | Kind::Comment)).collect();
    for (n, &i) in items.iter().enumerate() {
        // `def x = 1` is not a block of its own, and neither is anything in RBS
        if parent != 0 && !scope.is_empty() && is(tree, i, "def") && n > 0 {
            visit(scope, singleton, i, &items[n + 1..]);
        }
        if tree.nodes[i].kind != Kind::Block {
            continue;
        }
        let inner: Vec<usize> = tree.children(i).filter(|&c| !matches!(tree.nodes[c].kind, Kind::Space | Kind::Comment)).collect();
        let Some(&head) = inner.first() else { continue };
        if is(tree, head, "def") && !scope.is_empty() {
            visit(scope, singleton, head, &inner[1..]);
        } else if is(tree, head, "class") && inner.get(1).is_some_and(|&c| is(tree, c, "<<")) {
            if inner.get(2).is_some_and(|&c| is(tree, c, "self")) {
                methods(tree, i, scope, true, visit);
            }
        } else if is(tree, head, "class") || is(tree, head, "module") {
            let name: String = inner[1..].iter().take_while(|&&c| tree.nodes[c].kind == Kind::Word || is(tree, c, "::")).map(|&c| text(tree, c)).collect();
            let full = match name.strip_prefix("::") {
                Some(n) => n.to_string(),
                None if scope.is_empty() => name,
                None => format!("{scope}::{name}"),
            };
            methods(tree, i, &full, false, visit);
        }
    }
}

fn define(tree: &Tree, mut rest: impl Iterator<Item = usize>, def: usize, scope: &str, singleton: bool, out: &mut Vec<Decl>) {
    let Some(n) = rest.next() else { return };
    let mut name = text(tree, n);
    let mut last = n;
    // The name and `(` touch each other: anything in between belongs to the name, as in `def ==(o)`
    let mut rest = rest.peekable();
    while let Some(p) = rest.next_if(|&p| tree.nodes[p].start == tree.nodes[last].end && !opens(tree, p, b'(') && !is(tree, p, ";") && tree.nodes[p].kind != Kind::Newline) {
        name += &text(tree, p);
        last = p;
    }
    let (name, dot) = match name.strip_prefix("self.") {
        Some(n) => (n.to_string(), true),
        None if name.contains('.') => return,
        None => (name, singleton),
    };
    let list: Vec<usize> = match rest.peek() {
        Some(&g) if opens(tree, g, b'(') => {
            last = g;
            tree.children(g).skip(1).take_while(|&c| !is(tree, c, ")")).filter(|&c| tree.nodes[c].kind != Kind::Newline).collect()
        }
        _ => {
            let l: Vec<usize> = rest.take_while(|&c| tree.nodes[c].kind != Kind::Newline && !is(tree, c, ";") && !is(tree, c, "=")).collect();
            // Without parentheses, a default would need the rest of the line. Too rare to be worth it
            let ends = l.last().is_some_and(|&c| tree.src[tree.nodes[c].end as usize..].iter().find(|b| !b.is_ascii_whitespace() || **b == b'\n') != Some(&b'\n'));
            if ends && !l.iter().all(|&c| is(tree, c, "end")) {
                return;
            }
            last = l.last().copied().unwrap_or(last);
            l.into_iter().filter(|&c| !is(tree, c, "end")).collect()
        }
    };
    let mut params = Some(Vec::new());
    for p in split(tree, list.into_iter()) {
        let at = |k: usize| p.get(k).copied();
        let starts = |s: &str| is(tree, p[0], s);
        let (word, how) = if starts("...") {
            params = None;
            break;
        } else if starts("**") {
            (at(1), How::KeyRest)
        } else if starts("*") {
            (at(1), How::Rest)
        } else if starts("&") {
            (at(1), How::Block)
        } else if at(1).is_some_and(|c| is(tree, c, ":")) {
            (at(0), if p.len() > 2 { How::OptionalKey } else { How::Key })
        } else if at(1).is_some_and(|c| is(tree, c, "=")) {
            (at(0), How::Optional)
        } else if p.len() == 1 {
            (at(0), How::Required)
        } else {
            params = None;
            break;
        };
        // `**nil` takes no keywords at all
        if how == How::KeyRest && word.is_some_and(|w| is(tree, w, "nil")) {
            continue;
        }
        let offset = tree.nodes[p[0]].start as usize;
        params.as_mut().unwrap().push(Param { name: word.map(|w| text(tree, w)).unwrap_or_default(), how, offset });
    }
    out.push(Decl { key: format!("{scope}{}{name}", if dot { '.' } else { '#' }), params, open: false, doc: None, span: (tree.nodes[def].start as usize, tree.nodes[last].end as usize) });
}

/// The path of each key in JSON or YAML, joined with NUL, and where it is.
fn keys(tree: &Tree, root: Option<&str>) -> Option<Vec<(String, usize)>> {
    let mut out = Vec::new();
    match tree.nodes[0].lang {
        Lang::Json => {
            let top = tree.children(0).find(|&c| opens(tree, c, b'{'))?;
            json_keys(tree, top, "", &mut out);
        }
        Lang::Yaml => yaml_keys(tree, &mut out)?,
        _ => return None,
    }
    let Some(root) = root else { return Some(out) };
    let prefix = root.replace('.', "\0") + "\0";
    Some(out.into_iter().filter_map(|(k, o)| Some((k.strip_prefix(&prefix)?.to_string(), o))).collect())
}

fn unquote(s: &str) -> &str {
    s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).or_else(|| s.strip_prefix('\'')?.strip_suffix('\'')).unwrap_or(s)
}

fn json_keys(tree: &Tree, group: usize, prefix: &str, out: &mut Vec<(String, usize)>) {
    for c in tree.children(group) {
        let Some(colon) = tree.next_sig(c).filter(|&n| tree.nodes[c].kind == Kind::String && is(tree, n, ":")) else { continue };
        let key = format!("{prefix}{}", unquote(&text(tree, c)));
        out.push((key.clone(), tree.nodes[c].start as usize));
        if let Some(v) = tree.next_sig(colon).filter(|&v| opens(tree, v, b'{')) {
            json_keys(tree, v, &(key + "\0"), out);
        }
    }
}

/// Block mappings only. None if something else may add keys.
fn yaml_keys(tree: &Tree, out: &mut Vec<(String, usize)>) -> Option<()> {
    let mut stack: Vec<(usize, String)> = Vec::new();
    // Nothing below a list has a name of its own
    let mut list: Option<usize> = None;
    let nodes: Vec<usize> = tree.children(0).filter(|&c| !matches!(tree.nodes[c].kind, Kind::Space | Kind::Comment)).collect();
    for line in nodes.split(|&c| tree.nodes[c].kind == Kind::Newline).filter(|l| !l.is_empty()) {
        let first = line[0];
        let offset = tree.nodes[first].start as usize;
        let indent = offset - tree.src[..offset].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        let starts = |c: usize, with: &[&str]| with.iter().any(|w| tree.text(c).starts_with(w.as_bytes()));
        if is(tree, first, "---") {
            continue;
        }
        if starts(first, &["<<", "{", "...", "%"]) {
            return None;
        }
        if is(tree, first, "-") {
            list = Some(list.map_or(indent, |l| l.min(indent)));
            continue;
        }
        if list.is_some_and(|l| indent > l) {
            continue;
        }
        list = None;
        // Without a `:`, it continues the value of the line before
        let Some(colon) = line.iter().position(|&c| is(tree, c, ":")).filter(|&n| n > 0) else { continue };
        if line.get(colon + 1).is_some_and(|&v| starts(v, &["{", "*", "&"])) {
            return None;
        }
        stack.retain(|(i, _)| *i < indent);
        let name = String::from_utf8_lossy(&tree.src[offset..tree.nodes[line[colon - 1]].end as usize]);
        let key = stack.last().map_or(String::new(), |(_, p)| format!("{p}\0")) + unquote(&name);
        out.push((key.clone(), offset));
        stack.push((indent, key));
    }
    Some(())
}

/// Per method: the file, and its overloads if they could be read.
type Signatures = HashMap<String, (PathBuf, Option<Vec<Vec<Param>>>)>;

/// Signature files are read once.
#[derive(Default)]
pub struct Store(Mutex<HashMap<(PathBuf, String), Arc<Signatures>>>);

impl Store {
    fn signatures(&self, dir: &Path, glob: &str) -> Arc<Signatures> {
        // Held while reading: everyone else who asks needs the same answer
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        all.entry((dir.into(), glob.into())).or_insert_with(|| Arc::new(read_signatures(dir, glob))).clone()
    }
}

fn read_signatures(dir: &Path, glob: &str) -> Signatures {
    use rayon::prelude::*;
    // Walk only the part of the tree the pattern can match
    let base = dir.join(glob.split('*').next().unwrap().rsplit_once('/').map_or("", |(d, _)| d));
    let Ok(g) = globset::GlobBuilder::new(glob).literal_separator(true).build() else { return HashMap::new() };
    let g = g.compile_matcher();
    let mut files = Vec::new();
    let mut todo = vec![base];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => todo.push(e.path()),
                Ok(_) if g.is_match(e.path().strip_prefix(dir).unwrap_or(&e.path())) => files.push(e.path()),
                _ => {}
            }
        }
    }
    files.sort();
    let read: Vec<_> = files.into_par_iter().filter_map(|f| Some((signatures(&parse(&std::fs::read(&f).ok()?, FileType::Rbs).ok()?), f))).collect();
    let mut out: Signatures = HashMap::new();
    for (found, file) in read {
        for (key, overloads) in found {
            // Declared twice: which one counts is not ours to decide
            out.entry(key).and_modify(|x| x.1 = None).or_insert((file.clone(), overloads));
        }
    }
    out
}

/// Methods in an RBS file, by full name. Types are skipped.
fn signatures(tree: &Tree) -> Vec<(String, Option<Vec<Vec<Param>>>)> {
    let mut out = Vec::new();
    methods(tree, 0, "", false, &mut |scope, _, _, rest| {
        let Some((&name, rest)) = rest.split_first() else { return };
        let mut types = Vec::new();
        for (n, &c) in rest.iter().enumerate().skip(1) {
            if tree.nodes[c].kind != Kind::Newline {
                types.push(c);
                continue;
            }
            // Overloads may each have a line of their own
            let joins = |c: Option<&usize>| c.is_some_and(|&c| is(tree, c, "|") || is(tree, c, "->"));
            let next = rest[n..].iter().find(|&&c| tree.nodes[c].kind != Kind::Newline);
            if !types.is_empty() && !joins(next) && !joins(types.last()) {
                break;
            }
        }
        let overloads = types.split(|&c| is(tree, c, "|")).map(|o| overload(tree, o)).collect::<Option<Vec<_>>>();
        let name = text(tree, name);
        let mut add = |sign: &str, name: &str| out.push((format!("{scope}{sign}{}", name.trim_matches('`')), overloads.clone()));
        if let Some(n) = name.strip_prefix("self?.") {
            add("#", n);
            add(".", n);
        } else if let Some(n) = name.strip_prefix("self.") {
            add(".", n);
        } else {
            add("#", &name);
        }
    });
    out
}

/// `[T] (A, ?B b, *C, k: D, ?o: E, **F) { … } -> G`. None if it says nothing for certain.
fn overload(tree: &Tree, types: &[usize]) -> Option<Vec<Param>> {
    let types = if types.first().is_some_and(|&c| opens(tree, c, b'[')) { &types[1..] } else { types };
    let &first = types.first()?;
    if !opens(tree, first, b'(') {
        // Without parentheses there are no parameters. `...` adds to a declaration elsewhere
        return (is(tree, first, "->") || is(tree, first, "?") || opens(tree, first, b'{')).then(Vec::new);
    }
    let items = tree.children(first).skip(1).take_while(|&c| !is(tree, c, ")"));
    split(tree, items)
        .into_iter()
        .map(|p| {
            let optional = is(tree, p[0], "?");
            let rest = &p[optional as usize..];
            // `(?) -> untyped`
            let &head = rest.first()?;
            let key = tree.nodes[head].kind == Kind::Word && rest.get(1).is_some_and(|&c| is(tree, c, ":"));
            let how = match (optional, key) {
                _ if is(tree, head, "**") => How::KeyRest,
                _ if is(tree, head, "*") => How::Rest,
                (true, true) => How::OptionalKey,
                (false, true) => How::Key,
                (true, false) => How::Optional,
                (false, false) => How::Required,
            };
            Some(Param { name: if key { text(tree, head) } else { String::new() }, how, offset: 0 })
        })
        .collect()
}

/// Turns findings into the lines and columns people read.
pub fn position(src: &[u8], offset: usize) -> (usize, usize) {
    let start = src[..offset].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let line = src[..offset].iter().filter(|&&b| b == b'\n').count() + 1;
    (line, String::from_utf8_lossy(&src[start..offset]).chars().count() + 1)
}
