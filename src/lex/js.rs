use super::{Close, Parser, R, err, is_word, tokens::JsTok};
use crate::tree::{Kind, Lang, SyntaxError};
use logos::Logos;

#[derive(Default)]
pub(super) struct State {
    pub jsx: bool,
    pub jsx_error: Option<SyntaxError>,
    /// While trying to read JSX. Trying again inside would take exponential time, so inner failures are returned as they are.
    pub trying: bool,
    pub failures: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Prev {
    /// An expression comes next
    Start,
    /// Right after a value
    Value,
    /// Right after `}`. The structure alone does not tell whether it was a block or an object
    Brace,
}

fn precedes_expression(word: &[u8]) -> bool {
    matches!(
        word,
        b"return" | b"typeof" | b"case" | b"in" | b"of" | b"delete" | b"void" | b"throw" | b"new" | b"else" | b"do"
            | b"instanceof" | b"yield" | b"await" | b"default" | b"extends"
    )
}

impl Parser<'_> {
    /// With `nested`, stops at a `}` with no matching bracket and returns its position.
    pub(super) fn js(&mut self, pos: usize, limit: usize, nested: bool) -> R<usize> {
        let base = self.stack.len();
        let src = self.src;
        let mut lx = JsTok::lexer(&src[pos..limit]);
        let mut prev = Prev::Start;
        let mut dot = false;
        let mut control = false;
        let mut newline = true;
        while let Some(t) = lx.next() {
            let (s, e) = (pos + lx.span().start, pos + lx.span().end);
            let mut to = e;
            match t.unwrap_or(JsTok::Punct) {
                JsTok::Space => {
                    self.leaf(Kind::Space, s, e);
                    continue;
                }
                JsTok::Newline => {
                    self.leaf(Kind::Newline, s, e);
                    newline = true;
                    continue;
                }
                JsTok::LineComment if src[s] != b'#' || s == 0 => {
                    to = self.line_end(e, limit);
                    self.leaf(Kind::Comment, s, to);
                    lx.bump(to - e);
                    continue;
                }
                JsTok::BlockComment => {
                    to = self.block_comment(s, limit)?;
                    lx.bump(to - e);
                    continue;
                }
                JsTok::Word => {
                    self.leaf(Kind::Word, s, e);
                    let w = &src[s..e];
                    prev = if !dot && precedes_expression(w) { Prev::Start } else { Prev::Value };
                    control = !dot && matches!(w, b"if" | b"while" | b"for" | b"with");
                    (dot, newline) = (false, false);
                    continue;
                }
                JsTok::Number => {
                    self.leaf(Kind::Number, s, e);
                    prev = Prev::Value;
                }
                JsTok::Open => {
                    self.open_group(s);
                    self.stack.last_mut().unwrap().control = control && src[s] == b'(';
                    prev = Prev::Start;
                }
                JsTok::Close => {
                    if nested && src[s] == b'}' && self.stack.len() == base {
                        return Ok(s);
                    }
                    let o = self.close_group(s, base)?;
                    prev = match src[s] {
                        b'}' => Prev::Brace,
                        _ if o.control => Prev::Start,
                        _ => Prev::Value,
                    };
                }
                JsTok::Quote => {
                    to = self.quoted(s, e, limit, src[s], false)?;
                    prev = Prev::Value;
                }
                JsTok::Backtick => {
                    to = self.js_template(s, limit)?;
                    prev = Prev::Value;
                }
                JsTok::Slash => {
                    let regex = match prev {
                        Prev::Start => true,
                        Prev::Value => false,
                        Prev::Brace => newline,
                    };
                    match regex.then(|| self.js_regex(s, limit)).flatten() {
                        Some(end) => {
                            self.leaf(Kind::Regex, s, end);
                            to = end;
                            prev = Prev::Value;
                        }
                        None => {
                            self.leaf(Kind::Punct, s, e);
                            prev = Prev::Start;
                        }
                    }
                }
                JsTok::Lt => match self.try_jsx(s, limit, prev)? {
                    Some(end) => {
                        to = end;
                        prev = Prev::Value;
                    }
                    None => {
                        self.leaf(Kind::Punct, s, e);
                        prev = Prev::Start;
                    }
                },
                JsTok::Punct | JsTok::Shift | JsTok::LineComment => {
                    self.leaf(Kind::Punct, s, e);
                    let p = &src[s..e];
                    // `x!` is TypeScript's non-null assertion, and is still a value
                    let postfix = matches!(p, b"++" | b"--") || (p == b"!" && prev == Prev::Value && !newline);
                    if !postfix {
                        prev = Prev::Start;
                    }
                    dot = matches!(p, b"." | b"?.");
                    (control, newline) = (false, false);
                    continue;
                }
            }
            (dot, control, newline) = (false, false, false);
            lx.bump(to - e);
        }
        Ok(limit)
    }

    fn js_template(&mut self, start: usize, limit: usize) -> R<usize> {
        self.open(Kind::String, start, Close::Manual);
        let (mut i, mut text) = (start + 1, start);
        while i < limit {
            match self.src[i] {
                b'\\' => i += 2,
                b'`' => {
                    if text != start {
                        self.leaf(Kind::Text, text, i + 1);
                    }
                    self.close(i + 1);
                    return Ok(i + 1);
                }
                b'$' if self.at(i + 1) == b'{' => {
                    self.leaf(Kind::Text, text, i);
                    i = self.interpolation(i, 2, |p, at| p.js(at, limit, true))?;
                    text = i;
                }
                _ => i += 1,
            }
        }
        err(start, "unterminated template literal: add a closing backtick")
    }

    fn js_regex(&self, start: usize, limit: usize) -> Option<usize> {
        let (mut i, mut class) = (start + 1, false);
        while i < limit {
            match self.src[i] {
                b'\n' => return None,
                b'\\' => i += 1,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => {
                    i += 1;
                    while i < limit && self.src[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    return Some(i);
                }
                _ => {}
            }
            i += 1;
        }
        None
    }

    fn try_jsx(&mut self, start: usize, limit: usize, prev: Prev) -> R<Option<usize>> {
        let c = self.at(start + 1);
        if self.js.jsx && c == b'/' {
            let e = self.jsx_name(start + 2, limit);
            if self.at(e) == b'>' {
                return err(start, format!("`</{0}>` has no opening tag: remove it, or add `<{0}>`", String::from_utf8_lossy(&self.src[start + 2..e])));
            }
        }
        if !self.js.jsx || prev == Prev::Value || !(c == b'>' || c == b'$' || (is_word(c) && !c.is_ascii_digit())) || self.is_type_params(start, limit) {
            return Ok(None);
        }
        // A comparison `<` cannot start an expression, so if this is not JSX, it is a syntax error. In TS it may still be type parameters
        if self.js.trying || (prev == Prev::Start && (self.lang == Lang::Js || !self.may_be_type_params(start, limit))) {
            return self.nested(start, |p| p.jsx_element(start, limit)).map(Some);
        }
        if self.js.failures > 50 {
            return Ok(None);
        }
        let cp = self.checkpoint();
        self.js.trying = true;
        let r = self.nested(start, |p| p.jsx_element(start, limit));
        self.js.trying = false;
        match r {
            Ok(e) => Ok(Some(e)),
            Err(e) => {
                self.rollback(cp);
                self.js.failures += 1;
                self.js.jsx_error.get_or_insert(e);
                Ok(None)
            }
        }
    }

    /// `<T,>(x) => …` and `<T extends U>(…)` are type parameters, not JSX.
    fn is_type_params(&self, start: usize, limit: usize) -> bool {
        let mut i = start + 1;
        while i < limit && is_word(self.src[i]) {
            i += 1;
        }
        let rest = self.src[i..limit].trim_ascii_start();
        rest.starts_with(b",") || (rest.starts_with(b"extends ") && !rest[8..].trim_ascii_start().starts_with(b"="))
    }

    /// `<T>(x) => …`, `<T = X>(…)` and `<const T>(…)` look the same as an opening JSX tag.
    fn may_be_type_params(&self, start: usize, limit: usize) -> bool {
        let e = self.jsx_name(start + 1, limit);
        let rest = self.src[e..limit].trim_ascii_start();
        let name = &self.src[start + 1..e];
        matches!(name, b"const" | b"in" | b"out") || rest.starts_with(b"=") || rest.strip_prefix(b">").is_some_and(|r| r.trim_ascii_start().starts_with(b"("))
    }

    fn jsx_name(&self, mut i: usize, limit: usize) -> usize {
        while i < limit && (is_word(self.src[i]) || matches!(self.src[i], b'.' | b'-' | b':' | b'$')) {
            i += 1;
        }
        i
    }

    fn jsx_space(&mut self, mut i: usize, limit: usize) -> R<usize> {
        loop {
            let s = i;
            while i < limit && self.src[i].is_ascii_whitespace() {
                i += 1;
            }
            self.leaf(Kind::Space, s, i);
            i = match (self.at(i), self.at(i + 1)) {
                (b'/', b'*') => self.block_comment(i, limit)?,
                (b'/', b'/') => {
                    let e = self.line_end(i, limit);
                    self.leaf(Kind::Comment, i, e);
                    e
                }
                _ => return Ok(i),
            };
        }
    }

    fn jsx_element(&mut self, start: usize, limit: usize) -> R<usize> {
        self.open(Kind::Tag, start, Close::Manual);
        self.leaf(Kind::Punct, start, start + 1);
        let name_end = self.jsx_name(start + 1, limit);
        let name = &self.src[start + 1..name_end];
        self.leaf(Kind::Word, start + 1, name_end);
        let mut i = name_end;
        // Type arguments, as in `<Foo<Bar> x>`
        if self.at(i) == b'<' {
            let Some(e) = self.find(i, limit, b">") else { return err(start, "tag is never closed: add `>`") };
            self.leaf(Kind::Text, i, e + 1);
            i = e + 1;
        }
        loop {
            i = self.jsx_space(i, limit)?;
            if i >= limit {
                return err(start, "tag is never closed: add `>`");
            }
            match self.src[i] {
                b'/' if self.at(i + 1) == b'>' => {
                    self.leaf(Kind::Punct, i, i + 2);
                    self.close(i + 2);
                    return Ok(i + 2);
                }
                b'>' => {
                    self.leaf(Kind::Punct, i, i + 1);
                    i += 1;
                    break;
                }
                q @ (b'"' | b'\'') => {
                    let Some(n) = memchr::memchr(q, &self.src[i + 1..limit]) else { return err(i, "unterminated attribute value: add the closing quote") };
                    // Attribute values follow different rules from JS strings, for both escapes and quotes
                    self.leaf(Kind::Text, i, i + n + 2);
                    i += n + 2;
                }
                b'{' => i = self.interpolation(i, 1, |p, at| p.js(at, limit, true))?,
                b'<' => i = self.nested(i, |p| p.jsx_element(i, limit))?,
                b'=' => {
                    self.leaf(Kind::Punct, i, i + 1);
                    i += 1;
                }
                _ => {
                    let e = self.jsx_name(i, limit);
                    if e == i {
                        return err(i, "unexpected character in JSX tag: remove it, or close the tag with `>`");
                    }
                    self.leaf(Kind::Word, i, e);
                    i = e;
                }
            }
        }
        loop {
            let s = i;
            while i < limit && !matches!(self.src[i], b'<' | b'{' | b'}') {
                i += 1;
            }
            self.leaf(Kind::Text, s, i);
            if i < limit && self.src[i] == b'}' {
                return err(i, "stray `}` in JSX text: remove it, or add the missing `{`");
            }
            if i >= limit {
                return err(start, format!("`<{0}>` is never closed: add `</{0}>`", String::from_utf8_lossy(name)));
            }
            if self.src[i] == b'{' {
                i = self.interpolation(i, 1, |p, at| p.js(at, limit, true))?;
            } else if self.at(i + 1) == b'/' {
                let n = i + 2 + self.src[i + 2..limit].len() - self.src[i + 2..limit].trim_ascii_start().len();
                let e = self.jsx_name(n, limit);
                let gt = e + self.src[e..limit].len() - self.src[e..limit].trim_ascii_start().len();
                if &self.src[n..e] != name || self.at(gt) != b'>' {
                    return err(i, format!("wrong closing tag: expected `</{}>`", String::from_utf8_lossy(name)));
                }
                self.leaf(Kind::Punct, i, gt + 1);
                self.close(gt + 1);
                return Ok(gt + 1);
            } else {
                i = self.nested(i, |p| p.jsx_element(i, limit))?;
            }
        }
    }
}
