//! sh, bash
//!
//! Keywords only count at the start of a command, so this keeps track of whether a command starts next.

use super::{Close, Parser, R, err, is_word};
use crate::tree::Kind;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ctx {
    /// A subshell, `( … )`
    Sub,
    /// `a=( … )`, or the `()` of a function definition. No commands inside
    Words,
    /// `{ …; }`
    Brace,
    If,
    Do,
    /// Up to `esac`. With `pattern`, everything up to `)` is a pattern
    Case { pattern: bool, started: bool },
    /// `[[ … ]]`
    Test,
}

struct Heredoc {
    start: usize,
    id: Vec<u8>,
    raw: bool,
    tabs: bool,
}

struct Shell {
    ctx: Vec<Ctx>,
    heredocs: Vec<Heredoc>,
    /// Whether the next word starts a command
    command: bool,
    /// Waiting for the `in` of `case x` or `for x`
    awaiting: Awaiting,
}

#[derive(Clone, Copy, PartialEq)]
enum Awaiting {
    None,
    CaseIn,
    /// The name in `for NAME`
    ForName,
    /// Right after `for NAME`. `do` may come instead of `in`
    ForIn,
    /// The name in `function NAME`
    FunctionName,
}

fn is_meta(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>' | b'(' | b')')
}

impl Parser<'_> {
    /// `nested` means inside `$( … )`: stops at a `)` with no matching bracket and returns its position.
    pub(super) fn shell(&mut self, pos: usize, limit: usize, nested: bool) -> R<usize> {
        let base = self.stack.len();
        let src = self.src;
        let mut st = Shell { ctx: vec![], heredocs: vec![], command: true, awaiting: Awaiting::None };
        let mut i = pos;
        while i < limit {
            let c = src[i];
            let start = i;
            let top = st.ctx.last().copied();
            let pattern = matches!(top, Some(Ctx::Case { pattern: true, .. }));
            if let Some(Ctx::Case { pattern: true, started: true }) = top
                && matches!(c, b'\n' | b';' | b'&')
            {
                return err(i, "missing `)` after this `case` pattern");
            }
            if top == Some(Ctx::Test) && c == b';' {
                return self.check_closed(base).map(|_| i);
            }
            match c {
                b'\n' => {
                    i += 1;
                    self.leaf(Kind::Newline, start, i);
                    for h in std::mem::take(&mut st.heredocs) {
                        i = self.shell_heredoc(h, i, limit)?;
                    }
                    if !matches!(top, Some(Ctx::Words | Ctx::Test)) {
                        st.command = true;
                    }
                    continue;
                }
                b' ' | b'\t' | b'\r' => {
                    while i < limit && matches!(src[i], b' ' | b'\t' | b'\r') {
                        i += 1;
                    }
                    self.leaf(Kind::Space, start, i);
                    continue;
                }
                b'\\' if self.at(i + 1) == b'\n' || (self.at(i + 1) == b'\r' && self.at(i + 2) == b'\n') => {
                    i += if src[i + 1] == b'\n' { 2 } else { 3 };
                    self.leaf(Kind::Space, start, i);
                    continue;
                }
                b'#' if i == pos || is_meta(src[i - 1]) => {
                    i = self.line_end(i, limit);
                    self.leaf(Kind::Comment, start, i);
                    continue;
                }
                b';' | b'&' | b'|' => {
                    let ends_case = c == b';' && matches!(self.at(i + 1), b';' | b'&');
                    i += if matches!(self.at(i + 1), b';' | b'&' | b'|') { 2 } else { 1 };
                    if ends_case && self.at(i) == b'&' {
                        i += 1;
                    }
                    // `&>` is a redirection
                    if c == b'&' && self.at(start + 1) == b'>' {
                        i = start + 2 + (self.at(start + 2) == b'>') as usize;
                        self.leaf(Kind::Punct, start, i);
                        continue;
                    }
                    self.leaf(Kind::Punct, start, i);
                    if ends_case && let Some(Ctx::Case { pattern, started }) = st.ctx.last_mut() {
                        (*pattern, *started) = (true, false);
                    }
                    if top != Some(Ctx::Test) {
                        st.command = true;
                    }
                    continue;
                }
                b'<' if src[i..limit].starts_with(b"<<") && !src[i..limit].starts_with(b"<<<") && top != Some(Ctx::Test) => {
                    i = self.shell_heredoc_start(i, limit, &mut st)?;
                    continue;
                }
                b'<' | b'>' if self.at(i + 1) == b'(' && top != Some(Ctx::Test) => {
                    i = self.shell_substitution(i, 2, limit)?;
                    st.command = false;
                    continue;
                }
                b'<' | b'>' => {
                    i += 1;
                    while i < limit && matches!(src[i], b'<' | b'>' | b'&' | b'|') {
                        i += 1;
                    }
                    self.leaf(Kind::Punct, start, i);
                    continue;
                }
                b'(' if pattern => {
                    let Some(Ctx::Case { started, .. }) = st.ctx.last_mut() else { unreachable!() };
                    if std::mem::replace(started, true) {
                        // An extended glob like `@(a|b)`
                        self.open_group(i);
                        st.ctx.push(Ctx::Words);
                    } else {
                        self.leaf(Kind::Punct, i, i + 1);
                    }
                    i += 1;
                    continue;
                }
                b')' if pattern => {
                    let Some(Ctx::Case { pattern, .. }) = st.ctx.last_mut() else { unreachable!() };
                    *pattern = false;
                    i += 1;
                    self.leaf(Kind::Punct, start, i);
                    st.command = true;
                    continue;
                }
                b'(' if self.at(i + 1) == b'(' && (st.command || st.awaiting == Awaiting::ForName) && self.arithmetic_end(i + 2, limit).is_some() => {
                    i = self.arithmetic_end(i + 2, limit).unwrap();
                    self.leaf(Kind::Raw, start, i);
                    st.awaiting = Awaiting::None;
                    st.command = false;
                    // The next part may follow without a separator, as in `for ((…)) do`
                    if src[i..limit].trim_ascii_start().starts_with(b"do") {
                        st.command = true;
                    }
                    continue;
                }
                b'(' => {
                    let sub = st.command && (i == pos || !is_word(src[i - 1]) || top == Some(Ctx::Test));
                    self.open_group(i);
                    i += 1;
                    st.ctx.push(if sub { Ctx::Sub } else { Ctx::Words });
                    st.command = sub;
                    continue;
                }
                b')' => {
                    if nested && self.stack.len() == base {
                        self.shell_unfinished(&st)?;
                        return Ok(i);
                    }
                    if !matches!(top, Some(Ctx::Sub | Ctx::Words)) {
                        return self.close_group(i, base).map(|_| i);
                    }
                    let empty = src[..i].trim_ascii_end().ends_with(b"(");
                    self.close_group(i, base)?;
                    st.ctx.pop();
                    i += 1;
                    // The body of `name() { … }` follows
                    st.command = empty && top == Some(Ctx::Words);
                    continue;
                }
                _ => {}
            }
            i = self.shell_word(i, limit, &mut st, base)?;
        }
        self.shell_unfinished(&st)?;
        Ok(limit)
    }

    fn shell_unfinished(&self, st: &Shell) -> R {
        match st.heredocs.first() {
            Some(h) => err(h.start, format!("unterminated heredoc: add a line with `{}`", String::from_utf8_lossy(&h.id))),
            None => Ok(()),
        }
    }

    /// Reads one word. Words contain quotes and expansions, so one word may become several leaves.
    fn shell_word(&mut self, start: usize, limit: usize, st: &mut Shell, base: usize) -> R<usize> {
        let src = self.src;
        let mut plain = start;
        while plain < limit && !is_meta(src[plain]) && !matches!(src[plain], b'"' | b'\'' | b'$' | b'`' | b'\\') {
            plain += 1;
        }
        let whole = plain >= limit || is_meta(src[plain]);
        let word = if whole { &src[start..plain] } else { b"" };
        let top = st.ctx.last().copied();
        let close = |p: &mut Self, st: &mut Shell, want: &str| -> R {
            match (st.ctx.last(), p.stack.last()) {
                (Some(_), Some(o)) if p.stack.len() > base && o.close == Close::Manual => {
                    p.leaf(Kind::Word, start, plain);
                    p.close(plain);
                    st.ctx.pop();
                    st.command = false;
                    Ok(())
                }
                _ => err(start, format!("stray `{want}`: remove it, or add the block it should close")),
            }
        };
        let mismatch = |p: &Self| match p.stack.last() {
            Some(o) if p.stack.len() > base => {
                err(start, format!("expected {} to close `{}` from line {}, found `{}`", p.closing(o), p.opener(o.node), p.line(o.node), String::from_utf8_lossy(word)))
            }
            _ => err(start, format!("stray `{}`: remove it, or add the block it should close", String::from_utf8_lossy(word))),
        };
        match (std::mem::replace(&mut st.awaiting, Awaiting::None), word) {
            (Awaiting::CaseIn, b"in") => {
                self.leaf(Kind::Word, start, plain);
                if let Some(Ctx::Case { pattern, .. }) = st.ctx.last_mut() {
                    *pattern = true;
                }
                return Ok(plain);
            }
            (Awaiting::CaseIn, _) => st.awaiting = Awaiting::CaseIn,
            (Awaiting::ForName, _) => st.awaiting = Awaiting::ForIn,
            (Awaiting::ForIn, b"do") => st.command = true,
            (Awaiting::FunctionName, _) => {
                let e = self.shell_parts(start, limit)?;
                st.command = true;
                return Ok(e);
            }
            _ => {}
        }
        if let Some(Ctx::Case { pattern: true, started }) = st.ctx.last_mut() {
            if !*started && word == b"esac" {
                close(self, st, "esac")?;
                return Ok(plain);
            }
            *started = true;
            return self.shell_parts(start, limit);
        }
        if top == Some(Ctx::Test) {
            if word == b"]]" {
                close(self, st, "]]")?;
                return Ok(plain);
            }
            if word == b"[[" {
                self.check_closed(base)?;
            }
            return self.shell_parts(start, limit);
        }
        if !st.command || word.is_empty() || top == Some(Ctx::Words) {
            if top != Some(Ctx::Words) {
                st.command = false;
            }
            return self.shell_parts(start, limit);
        }
        st.command = false;
        let open = |p: &mut Self, st: &mut Shell, c: Ctx| {
            p.open(Kind::Block, start, Close::Manual);
            st.ctx.push(c);
        };
        match word {
            b"if" => {
                open(self, st, Ctx::If);
                st.command = true;
            }
            b"do" => {
                open(self, st, Ctx::Do);
                st.command = true;
            }
            b"{" => {
                open(self, st, Ctx::Brace);
                st.command = true;
            }
            b"[[" => open(self, st, Ctx::Test),
            b"then" | b"else" | b"elif" if top != Some(Ctx::If) => return mismatch(self),
            b"then" | b"else" | b"elif" | b"while" | b"until" | b"!" | b"time" => st.command = true,
            b"case" => {
                open(self, st, Ctx::Case { pattern: false, started: false });
                st.awaiting = Awaiting::CaseIn;
            }
            b"for" | b"select" => st.awaiting = Awaiting::ForName,
            b"function" => st.awaiting = Awaiting::FunctionName,
            b"fi" | b"done" | b"esac" | b"}" => {
                let ok = matches!((word, top), (b"fi", Some(Ctx::If)) | (b"done", Some(Ctx::Do)) | (b"}", Some(Ctx::Brace)) | (b"esac", Some(Ctx::Case { .. })));
                if !ok {
                    return mismatch(self);
                }
                close(self, st, "")?;
                return Ok(plain);
            }
            _ => {}
        }
        self.shell_parts(start, limit)
    }

    /// Splits everything up to whitespace or a symbol into leaves: text, quotes and expansions.
    fn shell_parts(&mut self, start: usize, limit: usize) -> R<usize> {
        let src = self.src;
        let (mut i, mut text) = (start, start);
        while i < limit && !is_meta(src[i]) {
            let next = match src[i] {
                b'\\' => {
                    if self.at(i + 1) == b'\n' {
                        break;
                    }
                    i = (i + 2).min(limit);
                    continue;
                }
                b'\'' | b'"' | b'`' | b'$' => {
                    self.leaf(Kind::Word, text, i);
                    self.shell_expansion(i, limit)?
                }
                _ => {
                    i += 1;
                    continue;
                }
            };
            match next {
                Some(e) => (i, text) = (e, e),
                None => (text, i) = (i, i + 1),
            }
        }
        self.leaf(Kind::Word, text, i);
        Ok(i.max(start + 1).min(limit))
    }

    /// A quote, or an expansion starting with `$`. None for a plain `$`.
    fn shell_expansion(&mut self, i: usize, limit: usize) -> R<Option<usize>> {
        let src = self.src;
        match (src[i], self.at(i + 1)) {
            (b'\'', _) => {
                let Some(e) = self.find(i + 1, limit, b"'") else { return err(i, "unterminated string: add the closing quote") };
                self.leaf(Kind::String, i, e + 1);
                Ok(Some(e + 1))
            }
            (b'"', _) => self.shell_double(i, 1, limit).map(Some),
            (b'$', b'"') => self.shell_double(i, 2, limit).map(Some),
            (b'$', b'\'') => self.quoted(i, i + 2, limit, b'\'', true).map(Some),
            (b'`', _) => {
                // Quoting has special rules in here, so keep it as one leaf
                let mut e = i + 1;
                while e < limit && src[e] != b'`' {
                    e += if src[e] == b'\\' { 2 } else { 1 };
                }
                if e >= limit {
                    return err(i, "unterminated command substitution: add a closing backtick");
                }
                self.leaf(Kind::Raw, i, e + 1);
                Ok(Some(e + 1))
            }
            (b'$', b'(') if self.at(i + 2) == b'(' && self.arithmetic_end(i + 3, limit).is_some() => {
                let e = self.arithmetic_end(i + 3, limit).unwrap();
                self.leaf(Kind::Raw, i, e);
                Ok(Some(e))
            }
            (b'$', b'(') => self.shell_substitution(i, 2, limit).map(Some),
            (b'$', b'{') => self.shell_parameter(i, limit, false).map(Some),
            _ => Ok(None),
        }
    }

    fn shell_substitution(&mut self, start: usize, open: usize, limit: usize) -> R<usize> {
        self.open(Kind::Interpolation, start, Close::Manual);
        self.leaf(Kind::Punct, start, start + open);
        let e = self.nested(start, |p| p.shell(start + open, limit, true))?;
        if self.at(e) != b')' || e >= limit {
            return err(start, "unclosed `$(`: add `)`");
        }
        // Any block opened inside must be closed before the `)`
        self.leaf(Kind::Punct, e, e + 1);
        self.close(e + 1);
        Ok(e + 1)
    }

    fn shell_double(&mut self, start: usize, open: usize, limit: usize) -> R<usize> {
        self.open(Kind::String, start, Close::Manual);
        let (mut i, mut text) = (start + open, start);
        while i < limit {
            let next = match self.src[i] {
                b'"' => {
                    if text != start {
                        self.leaf(Kind::Text, text, i + 1);
                    }
                    self.close(i + 1);
                    return Ok(i + 1);
                }
                b'\\' => {
                    i += 2;
                    continue;
                }
                b'$' if self.at(i + 1) == b'{' => {
                    self.leaf(Kind::Text, text, i);
                    Some(self.shell_parameter(i, limit, true)?)
                }
                b'`' => {
                    self.leaf(Kind::Text, text, i);
                    self.shell_expansion(i, limit)?
                }
                b'$' if self.at(i + 1) == b'(' => {
                    self.leaf(Kind::Text, text, i);
                    self.shell_expansion(i, limit)?
                }
                _ => None,
            };
            match next {
                Some(e) => (i, text) = (e, e),
                None => i += 1,
            }
        }
        err(start, "unterminated string: add the closing quote")
    }

    /// `${ … }`. With `quoted`, it is inside `"`, where `'` does not quote.
    fn shell_parameter(&mut self, start: usize, limit: usize, quoted: bool) -> R<usize> {
        let src = self.src;
        self.nested(start, |p| {
            p.open(Kind::Interpolation, start, Close::Manual);
            p.leaf(Kind::Punct, start, start + 2);
            let (mut i, mut text) = (start + 2, start + 2);
            while i < limit {
                let next = match src[i] {
                    b'}' => {
                        p.leaf(Kind::Text, text, i);
                        p.leaf(Kind::Punct, i, i + 1);
                        p.close(i + 1);
                        return Ok(i + 1);
                    }
                    b'\\' => {
                        i += 2;
                        continue;
                    }
                    b'$' if p.at(i + 1) == b'{' => {
                        p.leaf(Kind::Text, text, i);
                        Some(p.shell_parameter(i, limit, quoted)?)
                    }
                    b'"' | b'`' => {
                        p.leaf(Kind::Text, text, i);
                        p.shell_expansion(i, limit)?
                    }
                    b'\'' if !quoted => {
                        p.leaf(Kind::Text, text, i);
                        p.shell_expansion(i, limit)?
                    }
                    b'$' if matches!(p.at(i + 1), b'(' | b'\'') && !(quoted && p.at(i + 1) == b'\'') => {
                        p.leaf(Kind::Text, text, i);
                        p.shell_expansion(i, limit)?
                    }
                    _ => None,
                };
                match next {
                    Some(e) => (i, text) = (e, e),
                    None => i += 1,
                }
            }
            err(start, "unclosed `${`: add `}`")
        })
    }

    /// The end of `(( … ))`. None if it does not close as arithmetic.
    fn arithmetic_end(&self, body: usize, limit: usize) -> Option<usize> {
        let (mut i, mut depth) = (body, 0);
        while i < limit {
            match self.src[i] {
                b'(' => depth += 1,
                b')' if depth == 0 => return (self.at(i + 1) == b')').then_some(i + 2),
                b')' => depth -= 1,
                b'\\' => i += 1,
                _ => {}
            }
            i += 1;
        }
        None
    }

    fn shell_heredoc_start(&mut self, start: usize, limit: usize, st: &mut Shell) -> R<usize> {
        let src = self.src;
        let tabs = self.at(start + 2) == b'-';
        let mut i = start + 2 + tabs as usize;
        while matches!(self.at(i), b' ' | b'\t') {
            i += 1;
        }
        let (mut id, mut raw) = (Vec::new(), false);
        while i < limit && !is_meta(src[i]) {
            match src[i] {
                q @ (b'\'' | b'"') => {
                    raw = true;
                    let Some(e) = self.find(i + 1, limit, &[q]) else { return err(i, "unterminated string: add the closing quote") };
                    id.extend_from_slice(&src[i + 1..e]);
                    i = e + 1;
                }
                b'\\' => {
                    raw = true;
                    id.push(self.at(i + 1));
                    i += 2;
                }
                c => {
                    id.push(c);
                    i += 1;
                }
            }
        }
        if id.is_empty() && !raw {
            return err(start, "missing heredoc delimiter after `<<`");
        }
        self.leaf(Kind::Text, start, i);
        st.heredocs.push(Heredoc { start, id, raw, tabs });
        Ok(i)
    }

    fn shell_heredoc(&mut self, h: Heredoc, start: usize, limit: usize) -> R<usize> {
        let src = self.src;
        self.open(Kind::String, start, Close::Manual);
        let (mut i, mut text, mut line) = (start, start, true);
        while i < limit {
            if std::mem::replace(&mut line, false) {
                let eol = self.line_end(i, limit);
                let mut l = &src[i..eol];
                l = l.strip_suffix(b"\r").unwrap_or(l);
                if h.tabs {
                    l = &l[l.iter().take_while(|&&b| b == b'\t').count()..];
                }
                if l == h.id {
                    if text != start {
                        self.leaf(Kind::Text, text, eol);
                    }
                    self.close(eol);
                    self.leaf(Kind::Newline, eol, (eol + 1).min(limit));
                    return Ok((eol + 1).min(limit));
                }
            }
            match src[i] {
                b'\n' => (line, i) = (true, i + 1),
                b'\\' if !h.raw && self.at(i + 1) != b'\n' => i += 2,
                b'$' if !h.raw && matches!(self.at(i + 1), b'(' | b'{') => {
                    self.leaf(Kind::Text, text, i);
                    i = if src[i + 1] == b'{' { Some(self.shell_parameter(i, limit, true)?) } else { self.shell_expansion(i, limit)? }.unwrap_or(i + 1);
                    text = i;
                }
                _ => i += 1,
            }
        }
        err(h.start, format!("unterminated heredoc: add a line with `{}`", String::from_utf8_lossy(&h.id)))
    }
}
