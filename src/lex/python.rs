use super::{Close, Parser, R, err, tokens::PyTok};
use crate::tree::Kind;
use logos::Logos;

impl Parser<'_> {
    /// `nested` means an expression in an f-string: stop at `}`, or at the `:` of a format spec.
    pub(super) fn python(&mut self, pos: usize, limit: usize, nested: bool) -> R<usize> {
        let base = self.stack.len();
        let src = self.src;
        if !nested {
            self.python_indent(pos, limit, base, &mut Some(pos))?;
        }
        // If a logical line ends with `:`, a block starts on the next line
        let mut header = None;
        let mut lx = PyTok::lexer(&src[pos..limit]);
        while let Some(t) = lx.next() {
            let (s, e) = (pos + lx.span().start, pos + lx.span().end);
            let mut to = e;
            let t = t.unwrap_or(PyTok::Punct);
            if !matches!(t, PyTok::Space | PyTok::Continuation | PyTok::Newline | PyTok::LineComment) {
                header = (t == PyTok::Punct && src[s] == b':' && !nested && !matches!(self.stack.last(), Some(o) if matches!(o.close, Close::Byte(_)))).then_some(s);
            }
            match t {
                PyTok::Space | PyTok::Continuation => self.leaf(Kind::Space, s, e),
                PyTok::Newline => {
                    self.leaf(Kind::Newline, s, e);
                    if !nested && !matches!(self.stack.last(), Some(o) if matches!(o.close, Close::Byte(_))) {
                        self.python_indent(e, limit, base, &mut header)?;
                    }
                }
                PyTok::Word => self.leaf(Kind::Word, s, e),
                PyTok::Number => self.leaf(Kind::Number, s, e),
                PyTok::LineComment => self.leaf(Kind::Comment, s, e),
                PyTok::Punct => {
                    if nested && self.stack.len() == base && src[s] == b':' {
                        return Ok(s);
                    }
                    self.leaf(Kind::Punct, s, e);
                }
                PyTok::Open => self.open_group(s),
                PyTok::Close => {
                    if nested && src[s] == b'}' && self.stack.len() == base {
                        return Ok(s);
                    }
                    self.close_group(s, base)?;
                }
                PyTok::Quote => to = self.python_string(s, e, limit)?,
            }
            lx.bump(to - e);
        }
        if let Some(h) = header {
            return err(h, "expected an indented block after this `:`");
        }
        while matches!(self.stack.last(), Some(o) if matches!(o.close, Close::Indent(_))) && self.stack.len() > base {
            self.close(limit);
        }
        Ok(limit)
    }

    /// Opens and closes blocks to match the depth of the line. Blank lines and comments do not count.
    fn python_indent(&mut self, at: usize, limit: usize, base: usize, header: &mut Option<usize>) -> R {
        let (mut i, mut col) = (at, 0u32);
        while i < limit {
            match self.src[i] {
                b' ' => col += 1,
                b'\t' => col = col / 8 * 8 + 8,
                b'\x0c' => col = 0,
                _ => break,
            }
            i += 1;
        }
        if i >= limit || matches!(self.src[i], b'\n' | b'\r' | b'#' | b'\\') {
            return Ok(());
        }
        let current = |p: &Self| match p.stack.last() {
            Some(o) if p.stack.len() > base => match o.close {
                Close::Indent(n) => n,
                _ => 0,
            },
            _ => 0,
        };
        let header = if at == 0 { Some(0) } else { header.take() };
        if col > current(self) {
            if header.is_none() {
                return err(i, "unexpected indent: the line above does not end with `:`");
            }
            self.open(Kind::Block, at, Close::Indent(col));
            return Ok(());
        }
        if let Some(h) = header.filter(|&h| h > at.min(1) && self.src[h] == b':') {
            return err(h, "expected an indented block after this `:`");
        }
        while col < current(self) {
            self.close(at);
        }
        if col != current(self) {
            return err(i, "indent does not match any outer block: align this line with one of them");
        }
        Ok(())
    }

    fn python_string(&mut self, start: usize, body: usize, limit: usize) -> R<usize> {
        let open = &self.src[start..body];
        let q = open[open.len() - 1];
        let triple = open.len() >= 3 && open[open.len() - 3..].iter().all(|&b| b == q);
        let format = open.iter().any(|b| matches!(b, b'f' | b'F' | b't' | b'T'));
        self.open(Kind::String, start, Close::Manual);
        let (mut i, mut text) = (body, start);
        while i < limit {
            match self.src[i] {
                b'\\' if self.at(i + 1) == b'\r' && self.at(i + 2) == b'\n' => i += 3,
                // `\{` does not disable interpolation
                b'\\' if format && matches!(self.at(i + 1), b'{' | b'}') => i += 1,
                b'\\' => i += 2,
                b'\n' if !triple => break,
                c if c == q && (!triple || self.src[i..limit].starts_with(&[q; 3])) => {
                    let e = i + if triple { 3 } else { 1 };
                    if text != start {
                        self.leaf(Kind::Text, text, e);
                    }
                    self.close(e);
                    return Ok(e);
                }
                b'{' if format && self.at(i + 1) == b'{' => i += 2,
                b'{' if format => {
                    self.leaf(Kind::Text, text, i);
                    i = self.python_field(i, limit)?;
                    text = i;
                }
                _ => i += 1,
            }
        }
        err(start, "unterminated string: add the closing quote")
    }

    fn python_field(&mut self, start: usize, limit: usize) -> R<usize> {
        self.interpolation(start, 1, |p, at| {
            let mut i = p.python(at, limit, true)?;
            if p.at(i) != b':' {
                return Ok(i);
            }
            let mut text = i;
            while i < limit && !matches!(p.src[i], b'}' | b'\n') {
                if p.src[i] == b'{' {
                    p.leaf(Kind::Text, text, i);
                    i = p.python_field(i, limit)?;
                    text = i;
                } else {
                    i += 1;
                }
            }
            p.leaf(Kind::Text, text, i);
            Ok(i)
        })
    }
}
