use super::{Close, Parser, R, err, is_word, tokens::PhpTok};
use crate::tree::{Kind, Lang};
use logos::Logos;

impl Parser<'_> {
    /// PHP is the outer language. Whatever is between `?>` and the next opening tag becomes an HTML leaf.
    pub(super) fn php(&mut self, mut pos: usize, limit: usize) -> R {
        loop {
            pos = self.php_html(pos, limit);
            if pos >= limit {
                return Ok(());
            }
            pos = self.php_code(pos, limit, false)?;
        }
    }

    fn php_html(&mut self, pos: usize, limit: usize) -> usize {
        let mut from = pos;
        while let Some(i) = self.find(from, limit, b"<?") {
            let rest = &self.src[i + 2..limit];
            let len = match rest {
                [b'=', ..] => 3,
                _ if rest.len() >= 3 && rest[..3].eq_ignore_ascii_case(b"php") => 5,
                [c, ..] if c.is_ascii_whitespace() => 2,
                // Such as `<?xml`
                _ => {
                    from = i + 2;
                    continue;
                }
            };
            self.html_leaf(pos, i);
            self.leaf(Kind::Delim, i, i + len);
            return i + len;
        }
        self.html_leaf(pos, limit);
        limit
    }

    pub(super) fn html_leaf(&mut self, s: usize, e: usize) {
        let outer = std::mem::replace(&mut self.lang, Lang::Html);
        self.leaf(Kind::Text, s, e);
        self.lang = outer;
    }

    fn php_code(&mut self, pos: usize, limit: usize, nested: bool) -> R<usize> {
        let base = if nested { self.stack.len() } else { 1 };
        let src = self.src;
        let mut lx = PhpTok::lexer(&src[pos..limit]);
        while let Some(t) = lx.next() {
            let (s, e) = (pos + lx.span().start, pos + lx.span().end);
            let mut to = e;
            match t.unwrap_or(PhpTok::Punct) {
                PhpTok::Space => self.leaf(Kind::Space, s, e),
                PhpTok::Newline => self.leaf(Kind::Newline, s, e),
                PhpTok::Word => {
                    self.leaf(Kind::Word, s, e);
                    if src[s..e].eq_ignore_ascii_case(b"__halt_compiler") {
                        self.leaf(Kind::Raw, e, limit);
                        return Ok(limit);
                    }
                }
                PhpTok::Number => self.leaf(Kind::Number, s, e),
                PhpTok::Punct | PhpTok::NullArrow => self.leaf(Kind::Punct, s, e),
                PhpTok::Open => self.open_group(s),
                PhpTok::Attribute => {
                    self.leaf(Kind::Punct, s, s + 1);
                    self.open_group(s + 1);
                }
                PhpTok::Close => {
                    if nested && src[s] == b'}' && self.stack.len() == base {
                        return Ok(s);
                    }
                    self.close_group(s, base)?;
                }
                PhpTok::LineComment => {
                    // A one-line comment also ends at `?>`
                    let eol = self.line_end(e, limit);
                    to = self.find(e, eol, b"?>").unwrap_or(eol);
                    self.leaf(Kind::Comment, s, to);
                }
                PhpTok::BlockComment => to = self.block_comment(s, limit)?,
                PhpTok::Single => to = self.quoted(s, e, limit, b'\'', true)?,
                PhpTok::Double => to = self.php_double(s, limit)?,
                PhpTok::Heredoc => match self.php_heredoc(s, limit)? {
                    Some(end) => to = end,
                    None => self.leaf(Kind::Punct, s, e),
                },
                PhpTok::CloseTag => {
                    self.leaf(Kind::Delim, s, e);
                    return Ok(e);
                }
            }
            lx.bump(to - e);
        }
        Ok(limit)
    }

    /// Only `{$x}` and `${x}` are read as interpolation. `$x[0]` stays plain text.
    fn php_interpolation(&mut self, text: &mut usize, i: usize, limit: usize) -> R<Option<usize>> {
        let open = match (self.src[i], self.at(i + 1)) {
            (b'{', b'$') => 1,
            (b'$', b'{') => 2,
            _ => return Ok(None),
        };
        self.leaf(Kind::Text, *text, i);
        let e = self.interpolation(i, open, |p, at| p.php_code(at, limit, true))?;
        *text = e;
        Ok(Some(e))
    }

    fn php_double(&mut self, start: usize, limit: usize) -> R<usize> {
        let q = self.src[start];
        self.open(Kind::String, start, Close::Manual);
        let (mut i, mut text) = (start + 1, start);
        while i < limit {
            if self.src[i] == b'\\' {
                i += 2;
            } else if self.src[i] == q {
                if text != start {
                    self.leaf(Kind::Text, text, i + 1);
                }
                self.close(i + 1);
                return Ok(i + 1);
            } else {
                i = self.php_interpolation(&mut text, i, limit)?.unwrap_or(i + 1);
            }
        }
        err(start, "unterminated string: add the closing quote")
    }

    fn php_heredoc(&mut self, start: usize, limit: usize) -> R<Option<usize>> {
        let mut i = start + 3;
        while matches!(self.at(i), b' ' | b'\t') {
            i += 1;
        }
        let quote = self.at(i);
        if matches!(quote, b'\'' | b'"') {
            i += 1;
        }
        let id_start = i;
        while i < limit && is_word(self.src[i]) {
            i += 1;
        }
        let id = &self.src[id_start..i];
        if id.is_empty() {
            return Ok(None);
        }
        self.open(Kind::String, start, Close::Manual);
        let mut text = start;
        i = self.line_end(i, limit);
        while i < limit {
            if self.src[i] == b'\n' {
                let line = i + 1;
                let mut j = line;
                while matches!(self.at(j), b' ' | b'\t') {
                    j += 1;
                }
                let e = j + id.len();
                if j < limit && self.src[j..limit].starts_with(id) && !(e < limit && is_word(self.src[e])) {
                    if text != start {
                        self.leaf(Kind::Text, text, e);
                    }
                    self.close(e);
                    return Ok(Some(e));
                }
                i = line;
            } else if quote == b'\'' {
                i += 1;
            } else if self.src[i] == b'\\' {
                i += if self.at(i + 1) == b'\n' { 1 } else { 2 };
            } else {
                i = self.php_interpolation(&mut text, i, limit)?.unwrap_or(i + 1);
            }
        }
        err(start, format!("unterminated heredoc: add a line with `{}`", String::from_utf8_lossy(id)))
    }
}
