use super::{Close, Parser, R, err, is_word, tokens::CTok};
use crate::tree::Kind;
use logos::Logos;

impl Parser<'_> {
    /// `nested` means inside `"${ … }"`: stop at a `}` with no matching bracket.
    pub(super) fn groovy(&mut self, pos: usize, limit: usize, nested: bool) -> R<usize> {
        let base = self.stack.len();
        let src = self.src;
        let mut lx = CTok::lexer(&src[pos..limit]);
        // After a value, `/` is division
        let mut value = false;
        while let Some(t) = lx.next() {
            let (s, e) = (pos + lx.span().start, pos + lx.span().end);
            let mut to = e;
            let was_value = std::mem::replace(&mut value, true);
            match t.unwrap_or(CTok::Punct) {
                CTok::Space => {
                    self.leaf(Kind::Space, s, e);
                    value = was_value;
                }
                CTok::Newline => {
                    self.leaf(Kind::Newline, s, e);
                    value = false;
                }
                // It can also be an argument without parentheses, like `foo $/…/$`
                CTok::Word if &src[s..e] == b"$" && self.at(e) == b'/' => {
                    let Some(end) = self.find(e + 1, limit, b"/$") else { return err(s, "unterminated string: add the closing quote") };
                    to = end + 2;
                    self.leaf(Kind::String, s, to);
                }
                CTok::Word => {
                    self.leaf(Kind::Word, s, e);
                    value = !matches!(&src[s..e], b"return" | b"in" | b"case" | b"assert" | b"else");
                }
                CTok::Number => self.leaf(Kind::Number, s, e),
                CTok::Open => {
                    self.open_group(s);
                    value = false;
                }
                CTok::Close => {
                    if nested && src[s] == b'}' && self.stack.len() == base {
                        return Ok(s);
                    }
                    self.close_group(s, base)?;
                }
                CTok::LineComment => {
                    to = self.line_end(e, limit);
                    self.leaf(Kind::Comment, s, to);
                    value = was_value;
                }
                CTok::BlockComment => {
                    to = self.block_comment(s, limit)?;
                    value = was_value;
                }
                CTok::Tick if src[s] == b'\'' && src[s..limit].starts_with(b"'''") => {
                    let mut i = s + 3;
                    while i < limit && !src[i..limit].starts_with(b"'''") {
                        i += if src[i] == b'\\' { 2 } else { 1 };
                    }
                    if i >= limit {
                        return err(s, "unterminated string: add the closing quote");
                    }
                    to = i + 3;
                    self.leaf(Kind::String, s, to);
                }
                CTok::Tick if src[s] == b'\'' => to = self.quoted(s, e, limit, b'\'', false)?,
                CTok::Triple => to = self.groovy_string(s, 3, limit)?,
                CTok::Quote if src[s] == b'"' => to = self.groovy_string(s, 1, limit)?,
                CTok::Quote | CTok::Tick | CTok::RawStart | CTok::RawIdent => {
                    // Just a quote right after an identifier, so split and read again
                    let w = s + src[s..e].iter().take_while(|&&b| is_word(b)).count();
                    self.leaf(Kind::Word, s, w);
                    to = match self.at(w) {
                        b'"' => self.groovy_string(w, if src[w..limit].starts_with(b"\"\"\"") { 3 } else { 1 }, limit)?,
                        b'\'' => self.quoted(w, w + 1, limit, b'\'', false)?,
                        _ => {
                            self.leaf(Kind::Punct, w, e);
                            e
                        }
                    };
                }
                CTok::Punct if src[s] == b'/' && !was_value && self.slashy_end(e, limit).is_some() => {
                    to = self.slashy_end(e, limit).unwrap();
                    self.leaf(Kind::Regex, s, to);
                }
                CTok::Punct if s == 0 && src[s..limit].starts_with(b"#!") => {
                    to = self.line_end(e, limit);
                    self.leaf(Kind::Comment, s, to);
                    value = false;
                }
                CTok::Punct | CTok::Backtick => {
                    self.leaf(Kind::Punct, s, e);
                    value = matches!(&src[s..e], b"++" | b"--");
                }
            }
            lx.bump(to - e);
        }
        Ok(limit)
    }

    /// Only treats `/…/` as a string if it closes on the same line, to avoid mistaking division for it.
    fn slashy_end(&self, body: usize, limit: usize) -> Option<usize> {
        let eol = self.line_end(body, limit);
        let mut i = body;
        while i < eol {
            match self.src[i] {
                b'\\' => i += 2,
                b'/' => return (i > body).then_some(i + 1),
                _ => i += 1,
            }
        }
        None
    }

    fn groovy_string(&mut self, start: usize, quotes: usize, limit: usize) -> R<usize> {
        let src = self.src;
        self.open(Kind::String, start, Close::Manual);
        let (mut i, mut text) = (start + quotes, start);
        while i < limit {
            match src[i] {
                b'\\' => i += 2,
                b'\n' if quotes == 1 => break,
                b'"' if src[i..limit].starts_with(&b"\"\"\""[..quotes]) => {
                    if text != start {
                        self.leaf(Kind::Text, text, i + quotes);
                    }
                    self.close(i + quotes);
                    return Ok(i + quotes);
                }
                b'$' if self.at(i + 1) == b'{' => {
                    self.leaf(Kind::Text, text, i);
                    i = self.interpolation(i, 2, |p, at| p.groovy(at, limit, true))?;
                    text = i;
                }
                _ => i += 1,
            }
        }
        err(start, "unterminated string: add the closing quote")
    }
}
