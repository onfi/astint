//! Documentation: a small language of its own, inside comments and strings.
//!
//! Read only on demand, as most checks have no use for it. The result is a tree like any other,
//! and joining its leaves gives back the text. Anything that is not understood stays `Text`.
//!
//! `Tag` holds one entry, such as `@param`. In a section such as `Args:`, the entries are inside its `Block`.

use crate::tree::{Kind, Lang, Node, Tree};
use serde::Deserialize;

/// How docstrings are written. Python leaves this to each project.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum DocStyle {
    /// A summary, a blank line, and text. PEP 257 does not say how to write parameters
    #[default]
    Pep257,
    Google,
    Numpy,
    Sphinx,
}

type Span = (usize, usize);

struct Builder<'s> {
    src: &'s str,
    nodes: Vec<Node>,
    stack: Vec<usize>,
    at: usize,
}

impl<'s> Builder<'s> {
    fn node(&mut self, kind: Kind, (start, end): Span) -> usize {
        let i = self.nodes.len();
        self.nodes.push(Node { kind, lang: Lang::Doc, start: start as u32, end: end as u32, parent: self.stack.last().map_or(0, |&p| p as u32), next: i as u32 + 1 });
        i
    }

    /// Adds a leaf, with whatever was skipped before it as text.
    fn leaf(&mut self, kind: Kind, (start, end): Span) {
        self.text(start);
        if start < end {
            self.node(kind, (start, end));
            self.at = end;
        }
    }

    fn text(&mut self, end: usize) {
        if self.at < end {
            self.node(Kind::Text, (self.at, end));
            self.at = end;
        }
    }

    fn open(&mut self, kind: Kind, start: usize) {
        self.text(start);
        let i = self.node(kind, (start, start));
        self.stack.push(i);
    }

    fn close(&mut self, end: usize) {
        self.text(end);
        let i = self.stack.pop().unwrap();
        self.nodes[i].end = end as u32;
        self.nodes[i].next = self.nodes.len() as u32;
    }

    fn byte(&self, i: usize) -> u8 {
        self.src.as_bytes().get(i).copied().unwrap_or(0)
    }

    /// The end of the run of characters from `i` that `f` accepts.
    fn run(&self, i: usize, f: impl Fn(char) -> bool) -> usize {
        self.src[i..].find(|c| !f(c)).map_or(self.src.len(), |n| i + n)
    }
}

fn blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn name(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// `lang` is the language around it.
pub fn parse(src: &str, lang: Lang, style: DocStyle) -> Tree<'_> {
    let mut b = Builder { src, nodes: vec![], stack: vec![], at: 0 };
    b.open(Kind::Root, 0);
    if lang == Lang::Python { docstring(&mut b, style) } else { tags(&mut b, lang) }
    b.close(src.len());
    Tree { src: src.as_bytes(), nodes: b.nodes }
}

/// Javadoc and PHPDoc: a description, then block tags that start with `@` at the start of a line.
/// Inline tags, `{@code …}`, may contain anything whose braces match.
fn tags(b: &mut Builder, lang: Lang) {
    let end = b.src.strip_suffix("*/").map_or(b.src.len(), str::len);
    b.leaf(Kind::Delim, (0, 3));
    let mut i = 3;
    let mut line_start = true;
    let mut inside = false;
    while i < end {
        let c = b.byte(i);
        if line_start {
            // The margin: spaces and asterisks
            line_start = false;
            i = b.run(i, blank).min(end);
            i = b.run(i, |c| c == '*').min(end);
            i = b.run(i, blank).min(end);
            if b.byte(i) == b'@' && b.byte(i + 1).is_ascii_alphabetic() && i < end {
                if inside {
                    b.close(i);
                }
                inside = true;
                b.open(Kind::Tag, i);
                let head = b.run(i + 1, |c| name(c) || matches!(c, '-' | '\\' | ':')).min(end);
                b.leaf(Kind::Word, (i, head));
                if &b.src[i..head] == "@param" {
                    if lang == Lang::Php { php_param(b, head, end) } else { java_param(b, head, end) }
                }
                i = head.max(b.at);
            }
            continue;
        }
        if c == b'{' && b.byte(i + 1) == b'@' {
            // Without its closing brace, it is only text
            i = matching(b.src, i, end).map_or(i + 1, |e| e + 1);
            continue;
        }
        line_start = c == b'\n';
        i += 1;
    }
    if inside {
        b.close(end);
    }
    b.leaf(Kind::Delim, (end, b.src.len()));
}

/// `name description` or `<T> description`. The name may be on the next line.
fn java_param(b: &mut Builder, from: usize, end: usize) {
    let start = b.run(from, |c| c.is_whitespace() || c == '*').min(end);
    let stop = b.run(start, name).min(end);
    if start > from {
        b.leaf(Kind::Word, (start, stop));
    }
}

/// `type $name description`, where the type is optional. Follows the grammar of PHPStan's parser:
/// at the top level, two types need an operator between them, so other words start the description.
fn php_param(b: &mut Builder, from: usize, end: usize) {
    let mut i = b.run(from, blank).min(end);
    let start = i;
    // Whether a complete type has been read, so that only an operator or the name can follow
    let mut complete = false;
    while i < end {
        let after_space = b.src[..i].ends_with(blank);
        match b.byte(i) {
            b' ' | b'\t' => i = b.run(i, blank),
            b'$' => {
                let stop = b.run(i + 1, name).min(end);
                // `$this` is a type
                if &b.src[i..stop] == "$this" {
                    (complete, i) = (true, stop);
                    continue;
                }
                b.leaf(Kind::Raw, (start, i));
                b.leaf(Kind::Word, (i, stop));
                return;
            }
            // Also `&$x` and `...$x`
            b'|' | b'&' | b'?' | b':' | b'.' | b'!' => (complete, i) = (false, i + 1),
            b'(' | b'<' | b'{' | b'[' => match matching(b.src, i, end) {
                Some(e) => (complete, i) = (true, e + 1),
                None => return,
            },
            q @ (b'\'' | b'"') => match b.src[i + 1..end].find(q as char) {
                Some(n) => (complete, i) = (true, i + n + 2),
                None => return,
            },
            b'\r' | b'\n' => return,
            _ if complete && after_space => return,
            _ => {
                let stop = b.run(i, |c| !c.is_whitespace() && !"$|&?:.!(<{['\"".contains(c)).min(end);
                (complete, i) = (true, stop.max(i + 1));
            }
        }
    }
}

/// The bracket that closes the one at `at`. Brackets in quotes do not count, except in text after `{@`.
fn matching(src: &str, at: usize, end: usize) -> Option<usize> {
    let s = src.as_bytes();
    if src[at..].starts_with("{@") {
        let mut depth = 0;
        return (at..end).find(|&i| {
            depth += match s[i] {
                b'{' => 1,
                b'}' => -1,
                _ => 0,
            };
            depth == 0
        });
    }
    let mut open = Vec::new();
    let mut i = at;
    while i < end {
        match s[i] {
            b'(' => open.push(b')'),
            b'<' => open.push(b'>'),
            b'{' => open.push(b'}'),
            b'[' => open.push(b']'),
            q @ (b'\'' | b'"') => i += 1 + s[i + 1..end].iter().position(|&c| c == q)?,
            c @ (b')' | b'>' | b'}' | b']') => {
                if open.pop() != Some(c) {
                    return None;
                }
                if open.is_empty() {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

struct Line<'s> {
    /// Where the text starts, after the indentation
    start: usize,
    indent: usize,
    text: &'s str,
}

fn docstring(b: &mut Builder, style: DocStyle) {
    // The prefix and the quotes
    let open = b.run(0, |c| c.is_ascii_alphabetic());
    let quotes = if b.src[open..].starts_with("\"\"\"") || b.src[open..].starts_with("'''") { 3 } else { 1 };
    let (from, to) = (open + quotes, b.src.len() - quotes);
    if from > to {
        return;
    }
    b.leaf(Kind::Delim, (0, from));
    let mut at = from;
    let lines: Vec<Line> = b.src[from..to]
        .split_inclusive('\n')
        .map(|l| {
            let t = l.trim_start_matches(blank);
            let line = Line { start: at + l.len() - t.len(), indent: l.len() - t.len(), text: t.trim_end() };
            at += l.len();
            line
        })
        .collect();
    match style {
        DocStyle::Pep257 => {
            // The summary may start on the line after the quotes
            if let Some(l) = lines.iter().find(|l| !l.text.is_empty()) {
                b.text(l.start + l.text.len());
            }
        }
        DocStyle::Google => google(b, &lines),
        DocStyle::Numpy => numpy(b, &lines),
        DocStyle::Sphinx => lines.iter().for_each(|l| field(b, l)),
    }
    b.leaf(Kind::Delim, (to, b.src.len()));
}

/// Leaves out the `*` or `**` of `*args`, which reStructuredText wants escaped.
fn bare(s: &str) -> &str {
    s.trim().trim_start_matches(['\\', '*'])
}

fn identifier(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn title(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase()) && s.bytes().all(|c| c.is_ascii_alphabetic() || c == b' ')
}

/// A field of reStructuredText: `:param int x: description`. The name ends at the first `:` that is
/// followed by space, is not escaped, and is not inside backquotes.
fn field(b: &mut Builder, l: &Line) {
    let Some(rest) = l.text.strip_prefix(':') else { return };
    let mut quoted = false;
    let end = rest.char_indices().find(|&(i, c)| {
        quoted ^= c == '`';
        c == ':' && !quoted && !rest[..i].ends_with('\\') && rest[i + 1..].chars().next().is_none_or(char::is_whitespace)
    });
    let Some((end, _)) = end.filter(|e| e.0 > 0) else { return };
    let words = &rest[..end];
    let head = words.find(char::is_whitespace).unwrap_or(end);
    let at = l.start + 1;
    b.open(Kind::Tag, l.start);
    b.leaf(Kind::Word, (at, at + head));
    let last = words.rfind(char::is_whitespace).map_or(end, |i| i + 1);
    let argument = bare(&words[last..]);
    if identifier(argument) {
        let k = at + end - argument.len();
        b.leaf(Kind::Raw, (at + head + words[head..].len() - words[head..].trim_start().len(), (at + last).max(at + head)));
        b.leaf(Kind::Word, (k, at + end));
    }
    b.close(l.start + l.text.len());
}

/// `Args:` and an indented list of `name (type): description`.
fn google(b: &mut Builder, lines: &[Line]) {
    let mut i = 0;
    while i < lines.len() {
        let head = &lines[i];
        i += 1;
        let Some(word) = head.text.strip_suffix(':').filter(|w| title(w)) else { continue };
        let last = (i..lines.len()).take_while(|&k| lines[k].text.is_empty() || lines[k].indent > head.indent).filter(|&k| !lines[k].text.is_empty()).last();
        let body = &lines[i..last.map_or(i, |k| k + 1)];
        b.open(Kind::Block, head.start);
        b.leaf(Kind::Word, (head.start, head.start + word.len()));
        let level = body.first().map(|l| l.indent);
        for l in body.iter().filter(|l| Some(l.indent) == level) {
            let name = l.text.split([':', '(', ' ']).next().unwrap();
            let rest = l.text[name.len()..].trim_start();
            let kind = if rest.starts_with('(') { matching(l.text, l.text.len() - rest.len(), l.text.len()).map(|e| (l.text.len() - rest.len(), e + 1)) } else { Some((0, 0)) };
            let Some(kind) = kind else { continue };
            let after = if kind.1 > 0 { l.text[kind.1..].trim_start() } else { rest };
            if !identifier(bare(name)) || !after.strip_prefix(':').is_some_and(|r| r.is_empty() || r.starts_with(char::is_whitespace)) {
                continue;
            }
            b.open(Kind::Tag, l.start);
            b.leaf(Kind::Word, (l.start + name.len() - bare(name).len(), l.start + name.len()));
            if kind.1 > 0 {
                b.leaf(Kind::Raw, (l.start + kind.0, l.start + kind.1));
            }
            b.close(l.start + l.text.len());
        }
        b.close(body.last().map_or(head.start + head.text.len(), |l| l.start + l.text.len()));
        i += body.len();
    }
}

/// `Parameters` with a line of dashes below it, and a list of `name, name : type`.
fn numpy(b: &mut Builder, lines: &[Line]) {
    let rule = |i: usize| lines.get(i).is_some_and(|l| l.text.len() > 2 && l.text.bytes().all(|c| c == b'-'));
    let mut i = 0;
    while i < lines.len() {
        let head = &lines[i];
        i += 1;
        if !title(head.text) || !rule(i) {
            continue;
        }
        i += 1;
        let count = (i..lines.len()).take_while(|&k| !rule(k + 1)).count();
        b.open(Kind::Block, head.start);
        b.leaf(Kind::Word, (head.start, head.start + head.text.len()));
        for l in lines[i..i + count].iter().filter(|l| l.indent == head.indent) {
            let names = l.text.split(':').next().unwrap();
            if !names.split(',').all(|n| identifier(bare(n))) {
                continue;
            }
            b.open(Kind::Tag, l.start);
            // Several names may share one type
            let mut from = l.start;
            for name in names.split(',') {
                let end = from + name.trim_end().len();
                b.leaf(Kind::Word, (end - bare(name).len(), end));
                from += name.len() + 1;
            }
            if names.len() < l.text.len() {
                b.leaf(Kind::Raw, (l.start + names.len() + 1, l.start + l.text.len()));
            }
            b.close(l.start + l.text.len());
        }
        i += count;
        b.close(lines[i - 1].start + lines[i - 1].text.len());
    }
}
