//! Runs the grammars in `languages/*.ebnf`, which `build.rs` turns into the structures below.
//!
//! They describe languages that need nothing but a syntax check. A rule named after a kind of node,
//! such as `string` or `group`, becomes that node in the tree.

use super::strict::Tables;
use super::{MAX_DEPTH, is_word};
use crate::tree::{Kind, Lang, Node, SyntaxError};

pub const TOO_DEEP: &str = "nested too deeply to parse";

/// One bit per byte
type Bytes = [u64; 4];

pub enum Expr {
    /// True to ignore case
    Text(&'static [u8], bool),
    Class(&'static Bytes),
    Rule(usize),
    Sequence(&'static [Expr]),
    /// With the bytes each alternative can start with, if known
    Choice(&'static [(Option<&'static Bytes>, Expr)]),
    /// With the bytes that are all of it, whatever follows them
    Repeat { of: &'static Expr, required: bool, many: bool, plain: Option<&'static Bytes> },
    /// A choice of texts, by their first byte: where those of a byte start, and all of them
    Texts(&'static [u8; 257], &'static [&'static [u8]]),
    Except(&'static Expr, &'static Expr),
    Remember(usize, &'static Expr),
    Again(usize),
    /// The end of the file
    End,
    /// Right after a space or a line break. Only for `strict.rs`, like `Texts`
    Spaced,
}

pub struct Rule {
    pub name: &'static str,
    /// None if it is only a part of others
    kind: Option<Kind>,
    /// Once it has started, it cannot turn out to be something else
    sure: bool,
    pub body: Expr,
}

pub struct Language {
    pub name: &'static str,
    /// The full grammar of the language, which its files are checked against after this one
    pub full: Option<usize>,
    /// Names of files, or extensions with their dot
    pub files: &'static [&'static str],
    /// The first one is the whole file
    pub rules: &'static [Rule],
    /// Lines starting with `#` choose between pieces of code
    preprocessor: bool,
    /// Without any of these, the file is in another language that shares the extension
    only_if: &'static [&'static [u8]],
    otherwise: Option<usize>,
    /// Dialects that a file may be in instead
    alternatives: &'static [usize],
    /// With any of these, the file is a template, so errors mean nothing
    quiet_if: &'static [&'static [u8]],
    /// For `strict.rs`: what may come between tokens, and after which of them a line break counts
    pub skip: Option<usize>,
    pub terminated: Option<usize>,
    /// All keywords and operators, sorted. The longest one wins
    pub texts: &'static [&'static [u8]],
    /// Where those with a first byte start
    pub text_from: &'static [u8],
    /// For `strict.rs`
    pub tables: Option<&'static Tables>,
}

include!(concat!(env!("OUT_DIR"), "/languages.rs"));

/// The language for a file, as an index.
pub fn find(name: &str) -> Option<u8> {
    let by = |f: &dyn Fn(&str) -> bool| LANGUAGES.iter().position(|l| l.skip.is_none() && l.files.iter().any(|x| f(x))).map(|i| i as u8);
    let extension = name.rfind('.').map(|i| name[i..].to_ascii_lowercase());
    by(&|x| x == name).or_else(|| by(&|x| extension.as_deref() == Some(x)))
}

pub fn index(name: &str) -> Option<u8> {
    LANGUAGES.iter().position(|l| l.skip.is_none() && l.name == name).map(|i| i as u8)
}

/// The full grammar of a language, by its name.
pub fn full(name: &str) -> Option<u8> {
    LANGUAGES.iter().position(|l| l.skip.is_some() && l.name == name).map(|i| i as u8)
}

/// Whether nodes of this kind contain others.
fn contains(k: Kind) -> bool {
    matches!(k, Kind::Root | Kind::Group | Kind::Block | Kind::String | Kind::Interpolation | Kind::Element | Kind::Tag)
}

pub fn has(set: &Bytes, b: u8) -> bool {
    set[b as usize / 64] >> (b % 64) & 1 == 1
}

fn any(src: &[u8], of: &[&[u8]]) -> bool {
    of.iter().any(|t| memchr::memmem::find(src, t).is_some())
}

/// The nodes of a file. None if it is in no language that can be checked.
pub fn parse(lang: u8, src: &[u8]) -> Result<Option<Vec<Node>>, SyntaxError> {
    let l = &LANGUAGES[lang as usize];
    if !l.only_if.is_empty() && !any(src, l.only_if) {
        return l.otherwise.map_or(Ok(None), |o| parse(o as u8, src));
    }
    let first = match run(lang, src) {
        Ok(n) => return Ok(Some(n)),
        Err(e) => e,
    };
    if any(src, l.quiet_if) || first.message == TOO_DEEP {
        return Ok(None);
    }
    for &a in l.alternatives {
        if let Ok(n) = run(a as u8, src) {
            return Ok(Some(n));
        }
    }
    if l.preprocessor {
        let all = conditionals(src);
        // A piece may be fine only together with another, such as one that opens and one that closes.
        // One combination that works is enough then. A single odd piece has no partner: it is the mistake
        let odd: Vec<(usize, usize)> = all.iter().flat_map(|c| &c.1).copied().filter(|&(s, e)| run(lang, &src[s..e]).is_err()).collect();
        let smallest = odd.iter().filter(|a| !odd.iter().any(|b| *a != b && a.0 <= b.0 && b.1 <= a.1)).count();
        for keep in (0..5).filter(|_| smallest > 1) {
            if let Ok(n) = run(lang, &one_branch(src, &all, keep)) {
                return Ok(Some(n));
            }
        }
    }
    Err(first)
}

/// An `#if`: whether its condition is negated, and where its branches are.
type Conditional = (bool, Vec<(usize, usize)>);

fn conditionals(src: &[u8]) -> Vec<Conditional> {
    let mut done: Vec<Conditional> = Vec::new();
    let mut open: Vec<Conditional> = Vec::new();
    let mut at = 0;
    for line in src.split_inclusive(|&b| b == b'\n') {
        let next = at + line.len();
        if let Some(d) = line.trim_ascii_start().strip_prefix(b"#") {
            let d = d.trim_ascii_start();
            if d.starts_with(b"if") {
                let not = d.starts_with(b"ifn") || d[2..].trim_ascii_start().starts_with(b"!");
                open.push((not, vec![(next, next)]));
            } else if (d.starts_with(b"else") || d.starts_with(b"elif"))
                && let Some((_, o)) = open.last_mut()
            {
                o.last_mut().unwrap().1 = at;
                o.push((next, next));
            } else if d.starts_with(b"endif")
                && let Some(mut o) = open.pop()
            {
                o.1.last_mut().unwrap().1 = at;
                done.push(o);
            }
        }
        at = next;
    }
    done
}

/// Blanks out all but one branch of every `#if`: the first, the second, or none at all.
/// The last two ways take every condition as true, or as false, so that `#if A` and `#if !A` never count together.
fn one_branch(src: &[u8], all: &[Conditional], keep: usize) -> Vec<u8> {
    let mut out = src.to_vec();
    for (not, branches) in all {
        // A guard around the whole file, as in headers, is not a choice
        if branches.len() == 1 && src[branches[0].1..].split(|&b| b == b'\n').skip(1).all(|l| l.trim_ascii().is_empty() || l.trim_ascii_start().starts_with(b"//")) {
            continue;
        }
        let kept = match keep {
            0 | 1 => keep.min(branches.len() - 1),
            2 => usize::MAX,
            _ => ((keep == 3) == *not) as usize,
        };
        for (_, &(s, e)) in branches.iter().enumerate().filter(|(i, _)| *i != kept) {
            out[s..e].iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
        }
    }
    out
}

fn run(lang: u8, src: &[u8]) -> Result<Vec<Node>, SyntaxError> {
    let rules = LANGUAGES[lang as usize].rules;
    let mut r = Run { rules, src, lang: Lang::Grammar(lang), nodes: Vec::with_capacity(src.len() / 3 + 8), parent: 0, filled: 0, quiet: 0, depth: 0, memory: vec![] };
    let end = r.rule(0, 0)?.unwrap_or(0);
    if end == src.len() {
        return Ok(r.nodes);
    }
    let message = match src[end] {
        c @ (b')' | b']' | b'}') => format!("stray `{}`: remove it, or add the missing `{}`", c as char, super::opener_of(c) as char),
        _ => format!("unexpected `{}`", r.token(end)),
    };
    Err(SyntaxError { offset: end, message })
}

struct Run<'s> {
    rules: &'static [Rule],
    src: &'s [u8],
    lang: Lang,
    nodes: Vec<Node>,
    parent: usize,
    /// Everything before this is in a leaf
    filled: usize,
    /// Inside something without children, or only looking ahead
    quiet: u32,
    depth: u32,
    memory: Vec<(usize, (usize, usize))>,
}

type Step = Result<Option<usize>, SyntaxError>;

impl Run<'_> {
    fn leaf(&mut self, kind: Kind, start: usize, end: usize) {
        let i = self.nodes.len() as u32;
        self.nodes.push(Node { kind, lang: self.lang, start: start as u32, end: end as u32, parent: self.parent as u32, next: i + 1 });
        self.filled = end;
    }

    /// Text that no rule claims belongs to the node around it.
    fn fill(&mut self, end: usize) {
        if self.filled < end {
            let kind = match self.nodes[self.parent].kind {
                Kind::String | Kind::Element => Kind::Text,
                Kind::Block | Kind::Tag => Kind::Word,
                _ => Kind::Punct,
            };
            self.leaf(kind, self.filled, end);
        }
    }

    fn step(&mut self, e: &'static Expr, at: usize) -> Step {
        Ok(match e {
            Expr::Text(t, false) => self.src[at..].starts_with(t).then_some(at + t.len()),
            Expr::Text(t, true) => self.src.get(at..at + t.len()).is_some_and(|s| s.eq_ignore_ascii_case(t)).then_some(at + t.len()),
            Expr::Class(c) => self.src.get(at).is_some_and(|&b| has(c, b)).then_some(at + 1),
            Expr::End => (at == self.src.len()).then_some(at),
            Expr::Texts(..) | Expr::Spaced => unreachable!("only strict grammars have these"),
            Expr::Rule(r) => self.rule(*r, at)?,
            Expr::Sequence(s) => {
                let mut i = at;
                for e in *s {
                    match self.step(e, i)? {
                        Some(n) => i = n,
                        None => return Ok(None),
                    }
                }
                Some(i)
            }
            Expr::Choice(c) => {
                let next = self.src.get(at);
                for (starts, e) in *c {
                    if starts.is_some_and(|s| !next.is_some_and(|&b| has(s, b))) {
                        continue;
                    }
                    let mark = self.mark();
                    if let Some(n) = self.step(e, at)? {
                        return Ok(Some(n));
                    }
                    self.reset(mark);
                }
                None
            }
            Expr::Repeat { of: e, required, many, .. } => {
                if let Expr::Class(c) = e {
                    let n = self.src[at..].iter().take(if *many { usize::MAX } else { 1 }).take_while(|&&b| has(c, b)).count();
                    return Ok((n > 0 || !required).then_some(at + n));
                }
                let mut i = at;
                let mut found = false;
                loop {
                    let mark = self.mark();
                    match self.step(e, i)? {
                        // Nothing was read, so nothing would change next time
                        Some(n) if n == i => break,
                        Some(n) => (i, found) = (n, true),
                        None => {
                            self.reset(mark);
                            break;
                        }
                    }
                    if !many {
                        break;
                    }
                }
                (found || !required).then_some(i)
            }
            Expr::Except(a, b) => {
                self.quiet += 1;
                let excluded = self.step(b, at);
                self.quiet -= 1;
                // What fails while looking ahead is not an error
                if matches!(excluded, Ok(Some(_))) { None } else { self.step(a, at)? }
            }
            Expr::Remember(slot, e) => {
                let end = self.step(e, at)?;
                if let Some(end) = end {
                    self.memory.push((*slot, (at, end)));
                }
                end
            }
            Expr::Again(slot) => {
                let (s, e) = self.memory.iter().rev().find(|m| m.0 == *slot).map_or((at, at), |m| m.1);
                self.src[at..].starts_with(&self.src[s..e]).then_some(at + e - s)
            }
        })
    }

    fn mark(&self) -> (usize, usize, usize) {
        (self.nodes.len(), self.filled, self.memory.len())
    }

    fn reset(&mut self, (nodes, filled, memory): (usize, usize, usize)) {
        self.nodes.truncate(nodes);
        self.filled = filled;
        self.memory.truncate(memory);
    }

    fn rule(&mut self, r: usize, at: usize) -> Step {
        let rule = &self.rules[r];
        let Some(kind) = rule.kind.filter(|_| self.quiet == 0) else { return self.step(&rule.body, at) };
        if !contains(kind) {
            self.quiet += 1;
            let end = if rule.sure && kind == Kind::Comment { self.committed(kind, &rule.body, at) } else { self.step(&rule.body, at) };
            self.quiet -= 1;
            if let Ok(Some(end)) = end
                && end > at
            {
                self.fill(at);
                self.leaf(kind, at, end);
            }
            return end;
        }
        if self.depth >= MAX_DEPTH {
            return Err(SyntaxError { offset: at, message: TOO_DEEP.into() });
        }
        let mark = self.mark();
        self.fill(at);
        let node = self.nodes.len();
        self.nodes.push(Node { kind, lang: self.lang, start: at as u32, end: at as u32, parent: self.parent as u32, next: 0 });
        let outer = std::mem::replace(&mut self.parent, node);
        self.depth += 1;
        let end = if rule.sure { self.committed(kind, &rule.body, at) } else { self.step(&rule.body, at) };
        self.depth -= 1;
        if let Ok(Some(end)) = end {
            // A string stays a leaf unless there is something inside
            if kind != Kind::String || self.nodes.len() > node + 1 {
                self.fill(end);
            }
            self.filled = end;
            self.nodes[node].end = end as u32;
            self.nodes[node].next = self.nodes.len() as u32;
            self.memory.truncate(mark.2);
        }
        self.parent = outer;
        if matches!(end, Ok(None)) {
            self.reset(mark);
        }
        end
    }

    /// Once the start of a bracket or a string is there, the rest has to follow.
    fn committed(&mut self, kind: Kind, body: &'static Expr, at: usize) -> Step {
        let Expr::Choice(all) = body else { return self.commit(kind, body, at) };
        let next = self.src.get(at);
        for (starts, e) in *all {
            if starts.is_some_and(|s| !next.is_some_and(|&b| has(s, b))) {
                continue;
            }
            let mark = self.mark();
            if let Some(n) = self.commit(kind, e, at)? {
                return Ok(Some(n));
            }
            self.reset(mark);
        }
        Ok(None)
    }

    fn commit(&mut self, kind: Kind, e: &'static Expr, at: usize) -> Step {
        let Expr::Sequence(s) = e else { return self.step(e, at) };
        let Some(mut i) = self.step(&s[0], at)? else { return Ok(None) };
        let opened = i;
        for e in &s[1..] {
            match self.step(e, i)? {
                Some(n) => i = n,
                None => return Err(self.unclosed(kind, at, opened, i, &s[s.len() - 1])),
            }
        }
        Ok(Some(i))
    }

    fn unclosed(&self, kind: Kind, start: usize, opened: usize, at: usize, last: &Expr) -> SyntaxError {
        let show = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
        let mut open = show(&self.src[start..opened]);
        let mut close = self.closer(last);
        if kind == Kind::Element {
            let name = show(&self.src[start + 1..][..self.src[start + 1..].iter().take_while(|c| !c.is_ascii_whitespace() && !matches!(c, b'>' | b'/')).count()]);
            (open, close) = (format!("<{name}>"), Some(format!("</{name}>")));
        }
        let add = close.as_ref().map_or("its closing part".into(), |c| format!("`{c}`"));
        let (offset, message) = match kind {
            Kind::String => (start, format!("unterminated string: add {add}")),
            Kind::Comment => (start, format!("unterminated comment: add {add}")),
            _ if at >= self.src.len() => (start, format!("`{open}` is never closed: add {add}")),
            _ => {
                let line = memchr::memchr_iter(b'\n', &self.src[..start]).count() + 1;
                (at, format!("expected {add} to close `{open}` from line {line}, found `{}`", self.token(at)))
            }
        };
        SyntaxError { offset, message }
    }

    fn token(&self, at: usize) -> String {
        let word = self.src[at..].iter().take_while(|&&c| is_word(c)).count();
        let word = if word == 0 && self.src[at..].starts_with(b"</") { 2 + self.src[at + 2..].iter().take_while(|&&c| is_word(c)).count() } else { word };
        String::from_utf8_lossy(&self.src[at..at + word.max(1)]).into_owned()
    }

    /// The text to suggest for closing something, as far as the grammar says it.
    fn closer(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Text(t, _) => Some(String::from_utf8_lossy(t).into_owned()),
            Expr::Rule(r) => self.closer(&self.rules[*r].body),
            Expr::Sequence(s) => s.iter().find_map(|e| self.closer(e)),
            Expr::Choice(c) => c.iter().find_map(|(_, e)| self.closer(e)),
            Expr::Except(e, _) | Expr::Remember(_, e) | Expr::Repeat { of: e, required: true, .. } => self.closer(e),
            _ => None,
        }
    }
}
