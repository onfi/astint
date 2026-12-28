//! Java, Go, Rust, CSS

use super::{Parser, R, err, is_word, tokens::CTok};
use crate::tree::{Kind, Lang};
use logos::Logos;

impl Parser<'_> {
    /// Open brackets stay on the stack, and the caller checks for unclosed ones (JSP calls this once per fragment).
    pub(super) fn clike(&mut self, pos: usize, limit: usize) -> R {
        let src = self.src;
        let mut lx = CTok::lexer(&src[pos..limit]);
        while let Some(t) = lx.next() {
            let (s, e) = (pos + lx.span().start, pos + lx.span().end);
            let lang = self.lang;
            let mut to = e;
            match t.unwrap_or(CTok::Punct) {
                CTok::Space => self.leaf(Kind::Space, s, e),
                CTok::Newline => self.leaf(Kind::Newline, s, e),
                CTok::Word => self.leaf(Kind::Word, s, e),
                CTok::Number => self.leaf(Kind::Number, s, e),
                // Symbols in class names are escaped, like `.w-\[10px\]`
                CTok::Punct if lang == Lang::Css && src[s] == b'\\' && e < limit => {
                    to = e + 1;
                    self.leaf(Kind::Word, s, to);
                }
                CTok::Punct => self.leaf(Kind::Punct, s, e),
                CTok::Open if lang == Lang::Css && src[s] == b'(' && self.is_css_url(s) => {
                    // SCSS may call functions inside, as in `url(f($x))`
                    let (mut end, mut depth) = (s + 1, 0);
                    while end < limit && !(src[end] == b')' && depth == 0) {
                        depth += (src[end] == b'(') as i32 - (src[end] == b')') as i32;
                        end += if src[end] == b'\\' { 2 } else { 1 };
                    }
                    if end >= limit {
                        return err(s, "unclosed `url(`: add `)`");
                    }
                    to = end + 1;
                    self.leaf(Kind::Raw, s, to);
                }
                CTok::Open => self.open_group(s),
                CTok::Close => {
                    self.close_group(s, 1)?;
                }
                CTok::LineComment if lang == Lang::Css && !self.css_comments => self.leaf(Kind::Punct, s, e),
                CTok::LineComment => {
                    to = self.line_end(e, limit);
                    self.leaf(Kind::Comment, s, to);
                }
                CTok::BlockComment if lang == Lang::Rust => to = self.nested_comment(s, limit)?,
                CTok::BlockComment => to = self.block_comment(s, limit)?,
                CTok::Triple if lang == Lang::Java => {
                    let mut i = e;
                    loop {
                        match self.at(i) {
                            _ if i >= limit => return err(s, "unterminated text block: add `\"\"\"`"),
                            b'\\' => i += 2,
                            b'"' if src[i..limit].starts_with(b"\"\"\"") => break,
                            _ => i += 1,
                        }
                    }
                    to = i + 3;
                    self.leaf(Kind::String, s, to);
                }
                CTok::Triple => {
                    // An empty string, directly followed by another string
                    self.leaf(Kind::String, s, s + 2);
                    to = self.quoted(s + 2, e, limit, b'"', lang == Lang::Rust)?;
                }
                CTok::Quote if src[s] == b'"' || lang == Lang::Rust => {
                    to = self.quoted(s, e, limit, b'"', lang == Lang::Rust)?;
                }
                CTok::Tick if lang == Lang::Rust => {
                    match self.rust_char(e, limit) {
                        Some(end) => {
                            to = end;
                            self.leaf(Kind::String, s, to);
                        }
                        None => {
                            // A lifetime or a loop label
                            while to < limit && is_word(src[to]) {
                                to += 1;
                            }
                            self.leaf(Kind::Word, s, to);
                        }
                    }
                }
                CTok::Tick if src[s] == b'\'' => to = self.quoted(s, e, limit, b'\'', false)?,
                CTok::Backtick if lang == Lang::Go => {
                    let Some(end) = self.find(e, limit, b"`") else { return err(s, "unterminated raw string: add a closing backtick") };
                    to = end + 1;
                    self.leaf(Kind::String, s, to);
                }
                CTok::Backtick => self.leaf(Kind::Punct, s, e),
                CTok::RawStart if lang == Lang::Rust => {
                    let hashes = src[s..e].iter().filter(|&&b| b == b'#').count();
                    let close = [b"\"".as_slice(), &b"#".repeat(hashes)].concat();
                    let Some(end) = self.find(e, limit, &close) else { return err(s, format!("unterminated raw string: add `{}`", String::from_utf8_lossy(&close))) };
                    to = end + close.len();
                    self.leaf(Kind::String, s, to);
                }
                CTok::RawIdent if lang == Lang::Rust => {
                    while to < limit && is_word(src[to]) {
                        to += 1;
                    }
                    self.leaf(Kind::Word, s, to);
                }
                // Outside Rust this is no prefix, just a quote right after an identifier
                CTok::Quote | CTok::Tick | CTok::RawStart | CTok::RawIdent => {
                    let w = s + src[s..e].iter().take_while(|&&b| is_word(b)).count();
                    self.leaf(Kind::Word, s, w);
                    match src.get(w) {
                        Some(&q @ (b'"' | b'\'')) if w < e => to = self.quoted(w, w + 1, limit, q, false)?,
                        _ => self.leaf(Kind::Punct, w, e),
                    }
                }
            }
            lx.bump(to - e);
        }
        Ok(())
    }

    fn is_css_url(&self, paren: usize) -> bool {
        let next = self.src[paren + 1..].trim_ascii_start().first();
        paren >= 3 && self.src[paren - 3..paren].eq_ignore_ascii_case(b"url") && !matches!(next, Some(b'"' | b'\''))
    }

    fn nested_comment(&mut self, start: usize, limit: usize) -> R<usize> {
        let (mut i, mut depth) = (start + 2, 1);
        while i + 1 < limit {
            match (self.src[i], self.src[i + 1]) {
                (b'/', b'*') => (depth, i) = (depth + 1, i + 2),
                (b'*', b'/') => {
                    (depth, i) = (depth - 1, i + 2);
                    if depth == 0 {
                        self.leaf(Kind::Comment, start, i);
                        return Ok(i);
                    }
                }
                _ => i += 1,
            }
        }
        err(start, "unterminated comment: add `*/`")
    }

    /// Returns the end of `'a'`, or None for `'a` (a lifetime).
    fn rust_char(&self, body: usize, limit: usize) -> Option<usize> {
        let mut i = body;
        if self.at(i) == b'\\' {
            i += 2;
            while i < limit && !matches!(self.src[i], b'\'' | b'\n') {
                i += 1;
            }
        } else {
            i += 1;
            while i < limit && self.src[i] & 0xc0 == 0x80 {
                i += 1;
            }
        }
        (i < limit && self.src[i] == b'\'').then_some(i + 1)
    }
}
