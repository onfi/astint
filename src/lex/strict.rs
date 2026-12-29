//! Runs the grammars that follow a specification to the letter: a file either matches, or has a syntax error.
//!
//! What makes a grammar one of these is its rule `skip`. Rules in CamelCase are syntax, whose parts may have `skip`
//! between them. Rules in lower case are tokens. The build generates a type for each rule: see [`crate::syntax`].
//!
//! A file is read from left to right, once, with the tables of `build/lr.rs`. Where it could go on in several ways,
//! all of them are followed side by side, and share what they have in common. A file is correct if one of them
//! gets to its end. This is known as a GLR parser, with a graph-structured stack.

use super::grammar::{Expr, LANGUAGES, Language, has};
use crate::tree::SyntaxError;
use std::cell::Cell;

pub struct Tables {
    /// Whether line breaks and indentation mean something
    pub layout: bool,
    /// Texts, then tokens, then the end of the file
    pub terminals: usize,
    pub first_token: usize,
    /// The rules that are tokens, or `DEDENT`, `INDENT` and `NEWLINE`
    pub tokens: &'static [u16],
    /// The state after a whole file
    pub accept: u16,
    /// Per state, its row in `actions`
    pub rows: &'static [u16],
    /// Per row and terminal: a state, or a production from `REDUCE` on, or a number in `lists` from `LIST` on
    pub actions: &'static [u16],
    /// The state after the terminal, or 0, and the productions that may end before it
    pub lists: &'static [(u16, &'static [u16])],
    /// Per state, the tokens that matter
    pub relevant: &'static [&'static [u8]],
    /// The rule each belongs to, and its length
    pub productions: &'static [(u16, u8)],
    pub rules: usize,
    /// The number each rule has in the grammar. Those after these are only helpers
    pub names: &'static [u16],
    /// Per state, its row in `gotos`
    pub goto_rows: &'static [u16],
    /// Per row and rule, the state after the rule. Only asked where there is one
    pub gotos: &'static [u16],
    /// For messages. Per state, its row in `wants`, which has terminals, and rules from `REDUCE` on
    pub want_rows: &'static [u16],
    pub wants: &'static [&'static [u16]],
    /// Per rule, a bit for each terminal it can start with
    pub firsts: &'static [u64],
}

const REDUCE: u16 = 0x8000;
const LIST: u16 = 0xC000;
const NONE: u32 = u32::MAX;
const NO_TEXT: u16 = u16::MAX;
/// As in `build/generate.rs`
const DEDENT: u16 = u16::MAX;
const INDENT: u16 = u16::MAX - 1;
const NEWLINE: u16 = u16::MAX - 2;

/// A node of the tree, named after its rule.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub rule: u16,
    pub start: u32,
    pub end: u32,
    /// Index right after this subtree
    pub next: u32,
}

#[derive(Debug)]
pub struct Syntax<'s> {
    pub src: &'s [u8],
    pub lang: u8,
    pub parts: Vec<Part>,
}

/// Where something ended, and where the last token in it started, which decides what a line break means.
#[derive(Clone, Copy)]
struct At {
    end: usize,
    token: usize,
    /// For grammars with a layout: how many brackets are open, whether nothing was on this line yet,
    /// and the innermost indentation, in `Run::indents`
    brackets: u32,
    fresh: bool,
    indent: u32,
}

/// A state that was reached, and the ways back from there
#[derive(Clone, Copy)]
struct Node {
    state: u16,
    edges: u32,
}

struct Edge {
    to: u32,
    next: u32,
    /// What was read between the two, in `Run::made`
    what: u32,
}

/// Everything that got to the same place. Usually one node
struct Front {
    at: At,
    nodes: Vec<u32>,
}

/// A part of the tree. Which ones really are is known at the end.
#[derive(Clone, Copy)]
struct Made {
    /// `NO_TEXT` for a terminal
    production: u16,
    terminal: u16,
    start: u32,
    end: u32,
    /// In `Run::inside`
    inside: (u32, u32),
}

struct Run<'s> {
    l: &'static Language,
    t: &'static Tables,
    src: &'s [u8],
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    /// In the order of the file
    fronts: Vec<Front>,
    spare: Vec<Vec<u32>>,
    /// Where productions started
    found: Vec<(u32, u32)>,
    /// New ways back from nodes that were already dealt with
    late: Vec<(u32, u32)>,
    /// Whether to build a tree
    tree: bool,
    made: Vec<Made>,
    inside: Vec<u32>,
    path: Vec<u32>,
    /// Where the current place is, and what the layout says there
    here: At,
    mark: Option<u16>,
    /// Columns, each with the one around it
    indents: Vec<(u32, u32)>,
    /// What `<x: …>` matched in a token
    marks: Cell<[(u32, u32); 4]>,
}

/// Checks a file.
pub fn check(lang: u8, src: &[u8]) -> Result<(), SyntaxError> {
    let mut r = Run::new(lang, src, false);
    r.run(usize::MAX).map(|_| ()).map_err(|(count, ..)| explain(lang, src, count))
}

/// The tree of a file.
pub fn parse(lang: u8, src: &[u8]) -> Result<Syntax<'_>, SyntaxError> {
    let mut r = Run::new(lang, src, true);
    let root = r.run(usize::MAX).map_err(|(count, ..)| explain(lang, src, count))?;
    Ok(Syntax { src, lang, parts: r.parts(root) })
}

/// Most files are correct, so only the others are read again to say why not. `count` places were reached.
fn explain(lang: u8, src: &[u8], count: usize) -> SyntaxError {
    let mut r = Run::new(lang, src, false);
    match r.run(count) {
        Err((_, start, nodes)) => r.error(start, nodes),
        Ok(_) => unreachable!("it was wrong a moment ago"),
    }
}

const START: At = At { end: 0, token: 0, brackets: 0, fresh: true, indent: 0 };

impl<'s> Run<'s> {
    fn new(lang: u8, src: &'s [u8], tree: bool) -> Self {
        let l = &LANGUAGES[lang as usize];
        let mut nodes = Vec::with_capacity(src.len() / 2 + 1);
        nodes.push(Node { state: 0, edges: NONE });
        Run {
            l,
            t: l.tables.expect("strict grammars have tables"),
            src,
            nodes,
            edges: Vec::with_capacity(src.len() / 2),
            fronts: vec![Front { at: START, nodes: vec![0] }],
            spare: vec![],
            found: vec![],
            late: vec![],
            tree,
            made: vec![],
            inside: vec![],
            path: vec![],
            here: START,
            mark: None,
            indents: vec![(0, 0)],
            marks: Cell::default(),
        }
    }

    /// Reads the file, and gives the root of the tree, or how many places it got to, and the last of them.
    /// Stops at the place with the number `stop`.
    fn run(&mut self, stop: usize) -> Result<u32, (usize, usize, Vec<u32>)> {
        let mut count = 0;
        loop {
            let mut f = self.fronts.remove(0);
            let start = if self.t.layout { self.layout(f.at) } else { self.skip(f.at) };
            self.here = f.at;
            count += 1;
            if count == stop {
                return Err((count, start, f.nodes));
            }
            if let Some(root) = self.advance(&mut f.nodes, start) {
                return Ok(root);
            }
            if self.fronts.is_empty() {
                return Err((count, start, f.nodes));
            }
            if f.nodes.capacity() > 0 {
                f.nodes.clear();
                self.spare.push(f.nodes);
            }
        }
    }

    /// Takes everything that got to `start` past the next token. Gives the tree at the end of the file.
    fn advance(&mut self, nodes: &mut Vec<u32>, start: usize) -> Option<u32> {
        let t = self.t;
        let (text, operator) = self.text(start);
        let text = (text != NO_TEXT).then_some(text as usize);
        let text_end = start + text.map_or(0, |i| self.l.texts[i].len());
        let mut ends: [Option<Option<usize>>; 64] = [None; 64];
        let (mut text, mut last) = (text, start == self.src.len());
        if let Some(mark) = self.mark {
            // Then nothing else is there
            (text, last) = (None, false);
            ends = std::array::from_fn(|i| Some((t.tokens.get(i) == Some(&mark)).then(|| if mark == NEWLINE { (start + 1).min(self.src.len()) } else { start })));
        }
        // Mostly there is one way to go on, which needs none of what comes after this
        while let [node] = nodes[..] {
            let Node { state, .. } = self.nodes[node as usize];
            let row = &t.actions[t.rows[state as usize] as usize * t.terminals..][..t.terminals];
            let mut terminal = text.unwrap_or(0);
            let mut action = text.map_or(0, |i| row[i]);
            let mut end = text_end;
            let mut several = last;
            for &i in t.relevant[state as usize] {
                let e = *ends[i as usize].get_or_insert_with(|| self.lexeme(i, start, operator));
                if let Some(e) = e {
                    let this = t.first_token + i as usize;
                    match (action, row[this]) {
                        (_, 0) => {}
                        (0, a) => (action, end, terminal) = (a, e, this),
                        // Whatever the token is, the same rule ends here
                        (a, b) if a == b && a & REDUCE != 0 => {}
                        _ => several = true,
                    }
                }
            }
            if several || action >= LIST || (action < REDUCE && !self.fronts.is_empty()) {
                break;
            }
            if action == 0 {
                return None;
            }
            if action < REDUCE {
                let what = self.terminal(terminal, start, end);
                nodes[0] = self.node(action, node, what);
                let nodes = std::mem::take(nodes);
                let at = self.next(start, end);
                self.fronts.push(Front { at, nodes });
                return None;
            }
            let (rule, length) = t.productions[(action - REDUCE) as usize];
            self.path.clear();
            let mut from = node;
            let mut first = NONE;
            for _ in 0..length {
                first = self.nodes[from as usize].edges;
                let edge = &self.edges[first as usize];
                if edge.next != NONE {
                    first = NONE;
                    break;
                }
                from = edge.to;
                if self.tree {
                    self.path.push(edge.what);
                }
            }
            if first == NONE {
                break;
            }
            let what = self.production(action - REDUCE);
            let state = self.after(from, rule);
            if length == 1 {
                // Nothing else leads to the old one
                self.nodes[node as usize].state = state;
                self.edges[first as usize].what = what;
            } else {
                nodes[0] = self.node(state, from, what);
            }
        }
        let mut i = 0;
        let mut root = None;
        loop {
            let (node, edge) = match self.late.pop() {
                Some(l) => l,
                None if i < nodes.len() => {
                    i += 1;
                    (nodes[i - 1], NONE)
                }
                None => return root.map(|e: u32| self.edges[e as usize].what),
            };
            let Node { state, edges } = self.nodes[node as usize];
            if state == t.accept {
                root = Some(edges);
                continue;
            }
            if let Some(text) = text {
                self.act(text, node, edge, nodes, i, start, text_end);
            }
            for &token in t.relevant[state as usize] {
                if let Some(end) = *ends[token as usize].get_or_insert_with(|| self.lexeme(token, start, operator)) {
                    self.act(t.first_token + token as usize, node, edge, nodes, i, start, end);
                }
            }
            if last {
                self.act(t.terminals - 1, node, edge, nodes, i, start, start);
            }
        }
    }

    /// Does what the tables say for a node and a terminal. With an `edge`, only what goes back over that one.
    #[expect(clippy::too_many_arguments)]
    fn act(&mut self, terminal: usize, node: u32, edge: u32, nodes: &mut Vec<u32>, done: usize, start: usize, end: usize) {
        let t = self.t;
        let action = t.actions[t.rows[self.nodes[node as usize].state as usize] as usize * t.terminals + terminal];
        let one = [action & !REDUCE];
        let (shift, reduce) = match action {
            0..REDUCE => (action, &[][..]),
            REDUCE..LIST => (0, &one[..]),
            _ => t.lists[(action - LIST) as usize],
        };
        for &p in reduce {
            let (rule, length) = t.productions[p as usize];
            let mut found = std::mem::take(&mut self.found);
            self.path.clear();
            if edge == NONE {
                self.back(node, length, p, &mut found);
            } else {
                let Edge { to, what, .. } = self.edges[edge as usize];
                self.path.push(what);
                self.back(to, length - 1, p, &mut found);
            }
            for (from, what) in found.drain(..) {
                self.reach(self.after(from, rule), from, what, nodes, done);
            }
            self.found = found;
        }
        if shift == 0 || edge != NONE {
            return;
        }
        let i = self.fronts.iter().position(|f| f.at.end >= end).unwrap_or(self.fronts.len());
        if self.fronts.get(i).is_none_or(|f| f.at.end != end) {
            let nodes = self.spare.pop().unwrap_or_default();
            let at = self.next(start, end);
            self.fronts.insert(i, Front { at, nodes });
        }
        let what = self.terminal(terminal, start, end);
        let mut there = std::mem::take(&mut self.fronts[i].nodes);
        self.reach(shift, node, what, &mut there, 0);
        self.fronts[i].nodes = there;
    }

    fn after(&self, from: u32, rule: u16) -> u16 {
        let state = self.nodes[from as usize].state as usize;
        self.t.gotos[self.t.goto_rows[state] as usize * self.t.rules + rule as usize]
    }

    /// Everywhere `length` steps before a node, with what was read since.
    fn back(&mut self, node: u32, length: u8, production: u16, out: &mut Vec<(u32, u32)>) {
        if length == 0 {
            if !out.iter().any(|o| o.0 == node) {
                out.push((node, self.production(production)));
            }
            return;
        }
        let mut e = self.nodes[node as usize].edges;
        while e != NONE {
            let Edge { to, next, what } = self.edges[e as usize];
            self.path.push(what);
            self.back(to, length - 1, production, out);
            self.path.pop();
            e = next;
        }
    }

    fn node(&mut self, state: u16, from: u32, what: u32) -> u32 {
        self.edges.push(Edge { to: from, next: NONE, what });
        self.nodes.push(Node { state, edges: self.edges.len() as u32 - 1 });
        self.nodes.len() as u32 - 1
    }

    /// Adds a state to those at one place, with a way back. The first `done` of them were dealt with.
    fn reach(&mut self, state: u16, from: u32, what: u32, nodes: &mut Vec<u32>, done: usize) {
        let Some(i) = nodes.iter().position(|&n| self.nodes[n as usize].state == state) else {
            nodes.push(self.node(state, from, what));
            return;
        };
        let n = nodes[i];
        let first = self.nodes[n as usize].edges;
        let mut e = first;
        while e != NONE {
            let edge = &self.edges[e as usize];
            if edge.to == from {
                // The same text can be read in two ways. What the grammar says first wins
                if self.tree && self.made[what as usize].production < self.made[edge.what as usize].production {
                    self.made[edge.what as usize] = self.made[what as usize];
                }
                return;
            }
            e = edge.next;
        }
        let edge = self.edges.len() as u32;
        self.edges.push(Edge { to: from, next: first, what });
        self.nodes[n as usize].edges = edge;
        if i < done {
            self.late.push((n, edge));
        }
    }

    fn terminal(&mut self, terminal: usize, start: usize, end: usize) -> u32 {
        if self.tree {
            self.made.push(Made { production: NO_TEXT, terminal: terminal as u16, start: start as u32, end: end as u32, inside: (0, 0) });
        }
        (self.made.len() as u32).saturating_sub(1)
    }

    /// What `path` leads over, from its end to its start.
    fn production(&mut self, production: u16) -> u32 {
        if let (true, [last, .., first] | [last @ first]) = (self.tree, &self.path[..]) {
            let from = self.inside.len() as u32;
            let (start, end) = (self.made[*first as usize].start, self.made[*last as usize].end);
            self.inside.extend(self.path.iter().rev());
            self.made.push(Made { production, terminal: 0, start, end, inside: (from, self.inside.len() as u32) });
        }
        (self.made.len() as u32).saturating_sub(1)
    }

    /// Writes the tree in the order of the file, without the helpers.
    fn parts(&self, root: u32) -> Vec<Part> {
        enum Todo {
            Open(u32),
            Close(usize),
        }
        let mut parts: Vec<Part> = Vec::new();
        let mut todo = vec![Todo::Open(root)];
        while let Some(t) = todo.pop() {
            let made = match t {
                Todo::Close(i) => {
                    parts[i].next = parts.len() as u32;
                    continue;
                }
                Todo::Open(m) => self.made[m as usize],
            };
            let part = |rule| Part { rule, start: made.start, end: made.end, next: parts.len() as u32 + 1 };
            if made.production == NO_TEXT {
                let terminal = made.terminal as usize;
                if terminal < self.t.first_token {
                    parts.push(part(TEXT as u16));
                } else if let Some(&rule) = self.t.tokens.get(terminal - self.t.first_token).filter(|&&r| r < NEWLINE) {
                    parts.push(part(rule));
                }
                continue;
            }
            if let Some(&rule) = self.t.names.get(self.t.productions[made.production as usize].0 as usize) {
                todo.push(Todo::Close(parts.len()));
                parts.push(part(rule));
            }
            todo.extend(self.inside[made.inside.0 as usize..made.inside.1 as usize].iter().rev().map(|&m| Todo::Open(m)));
        }
        parts
    }

    /// What is wrong at the last place that anything got to.
    fn error(&mut self, at: usize, nodes: Vec<u32>) -> SyntaxError {
        let t = self.t;
        // In the order of the grammar
        let mut names: Vec<((usize, usize), String)> = Vec::new();
        self.fronts.clear();
        for terminal in 0..t.terminals {
            // Tries each of them, and takes it back
            let before: Vec<Node> = nodes.iter().map(|&n| self.nodes[n as usize]).collect();
            let (some, edges) = (self.nodes.len(), self.edges.len());
            let mut all = nodes.clone();
            let mut i = 0;
            while let Some((node, edge)) = self.late.pop().or_else(|| all.get(i).map(|&n| (n, NONE))) {
                i += (edge == NONE) as usize;
                self.act(terminal, node, edge, &mut all, i, at, at + 1);
            }
            // Something that only looks ahead is no help
            let ahead = |i: usize| self.l.rules.get(t.tokens[i] as usize).is_some_and(|r| matches!(r.body, Expr::Except(Expr::Text(b"", _), _)));
            let useful = !(t.first_token..t.terminals - 1).contains(&terminal) || !ahead(terminal - t.first_token);
            if self.fronts.pop().is_some() && useful {
                let wants = |(i, &n): (usize, &u32)| t.wants[t.want_rows[self.nodes[n as usize].state as usize] as usize].iter().enumerate().map(move |(j, &w)| ((i, j), w));
                let mut wants: Vec<_> = all.iter().enumerate().flat_map(wants).collect();
                wants.retain(|&(_, w)| match w {
                    0..REDUCE => w as usize == terminal,
                    _ => t.firsts[(w & !REDUCE) as usize * t.terminals.div_ceil(64) + terminal / 64] >> (terminal % 64) & 1 == 1,
                });
                for (order, w) in wants {
                    // A name says more than a list of everything that could start it
                    let name = match w as usize {
                        w if w < t.first_token => format!("`{}`", String::from_utf8_lossy(self.l.texts[w])),
                        w if w == t.terminals - 1 => "the end of the file".into(),
                        w if w < t.terminals && t.tokens[w - t.first_token] >= NEWLINE => ["the end of the line", "an indented block", "the end of the block"][(t.tokens[w - t.first_token] - NEWLINE) as usize].into(),
                        w if w < t.terminals => match self.l.rules[t.tokens[w - t.first_token] as usize].name {
                            "newline" => "the end of the line",
                            name => name,
                        }
                        .into(),
                        w => self.l.rules[t.names[w - REDUCE as usize] as usize].name.into(),
                    };
                    names.push((order, name));
                }
            }
            self.fronts.clear();
            nodes.iter().zip(before).for_each(|(&n, b)| self.nodes[n as usize] = b);
            self.nodes.truncate(some);
            self.edges.truncate(edges);
        }
        names.sort();
        let mut seen = std::collections::HashSet::new();
        let mut names: Vec<String> = names.into_iter().map(|n| n.1).filter(|n| seen.insert(n.clone())).collect();
        let word = self.src[at..].iter().take_while(|&&c| super::is_word(c)).count().max(self.text(at).1 as usize).max(1);
        let found = match self.src.get(at) {
            None => "the end of the file".into(),
            Some(b'\n' | b'\r') => "the end of the line".into(),
            Some(_) => format!("`{}`", String::from_utf8_lossy(&self.src[at..(at + word).min(self.src.len())])),
        };
        // Of many things that could follow, those that end or separate something are the likely ones
        if names.len() > 3 {
            names.retain(|n| ["`;`", "`)`", "`]`", "`,`"].contains(&n.as_str()));
            // A list could go on almost anywhere
            if names.len() == 1 && names[0] == "`,`" {
                names.clear();
            }
        }
        let message = match names[..] {
            _ if names.is_empty() => format!("unexpected {}", found.trim_start_matches("the ")),
            _ => format!("expected {}, found {found}", names.join(" or ")),
        };
        SyntaxError { offset: at, message }
    }

    /// Where a token leaves off.
    fn next(&mut self, start: usize, end: usize) -> At {
        let mut at = At { end, token: start, fresh: false, ..self.here };
        match self.mark {
            _ if !self.t.layout || end > self.src.len() => {}
            Some(INDENT) => {
                self.indents.push((self.column(start), at.indent));
                at.indent = self.indents.len() as u32 - 1;
            }
            // It may close several, so the line is still to be looked at
            Some(DEDENT) => (at.indent, at.fresh) = (self.indents[at.indent as usize].1, true),
            Some(_) => at.fresh = true,
            // The end of the file
            None if start == self.src.len() => at.fresh = true,
            None => {
                // This includes the pieces of a string around an expression, such as `f"a{` and `}b"`
                let is = |i: usize, all: &[u8]| self.src[start..end].get(i).is_some_and(|b| all.contains(b));
                at.brackets = at.brackets.saturating_sub(is(0, b")]}") as u32) + is((end - start).wrapping_sub(1), b"([{") as u32;
            }
        }
        at
    }

    /// Like `skip`, but also sets `mark` to what the line breaks and the indentation say.
    fn layout(&mut self, from: At) -> usize {
        let mut at = from;
        self.mark = None;
        loop {
            at.end = self.skip(at);
            let c = self.src.get(at.end);
            if from.brackets == 0 && !from.fresh && c.is_none_or(|&c| c == b'\n') {
                self.mark = Some(NEWLINE);
            } else if c == Some(&b'\n') {
                at.end += 1;
                continue;
            }
            break;
        }
        if from.fresh {
            let (is, was) = (if at.end < self.src.len() { self.column(at.end) } else { 0 }, self.indents[from.indent as usize].0);
            self.mark = match is.cmp(&was) {
                std::cmp::Ordering::Less => Some(DEDENT),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some(INDENT),
            };
        }
        at.end
    }

    fn column(&self, at: usize) -> u32 {
        let line = memchr::memrchr(b'\n', &self.src[..at]).map_or(0, |i| i + 1);
        self.src[line..at].iter().fold(0, |n, c| match c {
            b'\t' => n / 8 * 8 + 8,
            b' ' => n + 1,
            _ => 0,
        })
    }

    /// The longest text at a position, as its number, and its length if it is an operator.
    /// `go` is not the start of `goto`, and `<` not that of `<-`.
    fn text(&self, at: usize) -> (u16, u16) {
        let rest = &self.src[at..];
        let Some(&first) = rest.first() else { return (NO_TEXT, 0) };
        let (from, to) = (self.l.text_from[first as usize] as usize, self.l.text_from[first as usize + 1] as usize);
        let mut best = (NO_TEXT, 0);
        for (i, t) in self.l.texts[from..to].iter().enumerate() {
            let whole = || !super::is_word(t[t.len() - 1]) || rest.get(t.len()).is_none_or(|&c| !super::is_word(c) && c != b'$');
            if t.len() > best.1 && rest.starts_with(t) && whole() {
                best = ((from + i) as u16, t.len());
            }
        }
        (best.0, if super::is_word(first) { 0 } else { best.1 as u16 })
    }

    /// Passes over spaces and comments. A line break counts if the token before it ends a statement.
    fn skip(&self, from: At) -> usize {
        let Some(skip) = self.l.skip else { return from.end };
        let mut ends = None;
        let mut i = from.end;
        while let Some(&c) = self.src.get(i) {
            if c == b'\n'
                && let Some(t) = self.l.terminated
                && from.token < from.end
                && *ends.get_or_insert_with(|| self.token(&self.l.rules[t].body, from.token) == Some(from.end))
            {
                break;
            }
            match self.token(&self.l.rules[skip].body, i) {
                Some(e) if e > i => i = e,
                _ => break,
            }
        }
        i
    }

    /// Where a token ends, by its place in `Tables::tokens`.
    fn lexeme(&self, token: u8, start: usize, operator: u16) -> Option<usize> {
        // Those of the layout are only where `mark` says
        let body = &self.l.rules.get(self.t.tokens[token as usize] as usize)?.body;
        // The longest operator wins, except for a token that is a single character on purpose, such as the `>` after types
        let single = matches!(body, Expr::Class(_));
        self.token(body, start).filter(|&e| single || e == start || e - start >= operator as usize)
    }

    /// Inside a token nothing is skipped, and nothing becomes a node.
    fn token(&self, e: &'static Expr, at: usize) -> Option<usize> {
        match e {
            Expr::Text(t, any) => self.src.get(at..at + t.len()).is_some_and(|s| if *any { s.eq_ignore_ascii_case(t) } else { s == *t }).then_some(at + t.len()),
            Expr::Class(c) => self.src.get(at).is_some_and(|&b| has(c, b)).then_some(at + 1),
            Expr::End => (at == self.src.len()).then_some(at),
            Expr::Rule(r) => self.token(&self.l.rules[*r].body, at),
            Expr::Sequence(s) => s.iter().try_fold(at, |i, e| self.token(e, i)),
            Expr::Choice(c) => {
                let next = self.src.get(at);
                let possible = |starts: &Option<_>| starts.is_none_or(|s| next.is_some_and(|&b| has(s, b)));
                c.iter().filter(|(starts, ..)| possible(starts)).find_map(|(.., e)| self.token(e, at))
            }
            Expr::Repeat { of, required, many, plain, .. } => {
                let mut i = at;
                let mut found = false;
                let bulk = |i: usize| i + plain.map_or(0, |p| self.src[i..].iter().take_while(|&&b| has(p, b)).count());
                if *many {
                    i = bulk(i);
                    found = i > at;
                }
                while let Some(n) = self.token(of, i) {
                    found = true;
                    if n == i {
                        break;
                    }
                    i = n;
                    if !many {
                        break;
                    }
                    i = bulk(i);
                }
                (found || !required).then_some(i)
            }
            Expr::Except(a, b) => if self.token(b, at).is_some() { None } else { self.token(a, at) },
            Expr::Texts(from, all) => {
                let b = *self.src.get(at)? as usize;
                let rest = &self.src[at..];
                all[from[b] as usize..from[b + 1] as usize].iter().find(|t| rest.starts_with(t)).map(|t| at + t.len())
            }
            Expr::Remember(i, e) => {
                let end = self.token(e, at)?;
                let mut marks = self.marks.get();
                marks[*i] = (at as u32, end as u32);
                self.marks.set(marks);
                Some(end)
            }
            Expr::Spaced => (at == 0 || self.src[at - 1].is_ascii_whitespace()).then_some(at),
            Expr::Again(i) => {
                let (from, to) = self.marks.get()[*i];
                let text = &self.src[from as usize..to as usize];
                self.src[at..].starts_with(text).then_some(at + text.len())
            }
        }
    }
}

/// Stands for a piece of text in a rule, such as `func` or `{`.
pub const TEXT: usize = u16::MAX as usize;

impl<'s> Syntax<'s> {
    pub fn name(&self, i: usize) -> &'static str {
        match self.parts[i].rule as usize {
            TEXT => "text",
            r => LANGUAGES[self.lang as usize].rules[r].name,
        }
    }

    pub fn text(&self, i: usize) -> &'s [u8] {
        &self.src[self.parts[i].start as usize..self.parts[i].end as usize]
    }

    pub fn children(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        let end = self.parts[i].next as usize;
        std::iter::successors(Some(i + 1), |&c| Some(self.parts[c].next as usize)).take_while(move |&c| c < end)
    }

    /// Prints the tree, for debugging
    pub fn dump(&self) -> String {
        let mut out = String::new();
        let mut open: Vec<u32> = vec![];
        for (i, p) in self.parts.iter().enumerate() {
            open.retain(|&e| e > i as u32);
            let leaf = p.next == i as u32 + 1;
            let text = if leaf { format!(" {:?}", String::from_utf8_lossy(self.text(i))) } else { String::new() };
            out += &format!("{}{}{text}\n", "  ".repeat(open.len()), self.name(i));
            open.push(p.next);
        }
        out
    }
}
