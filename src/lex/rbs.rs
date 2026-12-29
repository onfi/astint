//! Ruby signatures. Scopes nest as in Ruby, but a `def` is a line of types without an `end`.

use super::{Close, Parser, R, err};
use crate::tree::Kind;

impl Parser<'_> {
    pub(super) fn rbs(&mut self, pos: usize, limit: usize) -> R {
        let src = self.src;
        let mut i = pos;
        // Whether a declaration can start here. Keywords are ordinary names anywhere else
        let mut fresh = true;
        // On the line that opens a class: `class A < B end` is complete
        let mut header = false;
        while i < limit {
            let s = i;
            let grouped = matches!(self.stack.last(), Some(o) if matches!(o.close, Close::Byte(_)));
            let first = std::mem::replace(&mut fresh, false) && !grouped;
            match src[i] {
                b'\n' => {
                    i += 1;
                    self.leaf(Kind::Newline, s, i);
                    (fresh, header) = (true, false);
                }
                b' ' | b'\t' | b'\r' => {
                    i = self.while_in(i, limit, |c| matches!(c, b' ' | b'\t' | b'\r'));
                    self.leaf(Kind::Space, s, i);
                    fresh = first;
                }
                b'#' => {
                    i = self.line_end(i, limit);
                    self.leaf(Kind::Comment, s, i);
                }
                // An annotation, `%a{…}`
                b'%' if self.at(i + 1) == b'a' && matches!(self.at(i + 2), b'{' | b'(' | b'[' | b'<' | b'|') => {
                    let Some(e) = self.find(i + 3, limit, &[super::closer(src[i + 2])]) else { return err(s, "unterminated annotation: add its closing bracket") };
                    i = e + 1;
                    self.leaf(Kind::Raw, s, i);
                    fresh = first;
                }
                q @ (b'"' | b'\'') => i = self.quoted(s, s + 1, limit, q, false)?,
                b'(' | b'[' | b'{' => {
                    self.open_group(s);
                    i += 1;
                }
                b')' | b']' | b'}' => {
                    self.close_group(s, 1)?;
                    i += 1;
                }
                // Such as `$"`
                b'$' if !super::is_word(self.at(i + 1)) && i + 1 < limit => {
                    i += 2;
                    self.leaf(Kind::Word, s, i);
                }
                c if super::is_word(c) || matches!(c, b'@' | b'$') => {
                    i = self.while_in(i + 1, limit, |c| super::is_word(c) || c == b'@');
                    match &src[s..i] {
                        b"class" | b"module" | b"interface" if first && !self.rbs_alias(i, limit) => {
                            self.open(Kind::Block, s, Close::End { loop_do: false });
                            self.leaf(Kind::Word, s, i);
                            header = true;
                        }
                        b"end" if first || (header && !grouped) => {
                            header = false;
                            if !matches!(self.stack.last(), Some(o) if matches!(o.close, Close::End { .. })) {
                                return err(s, "stray `end`: remove it, or add the missing `class`, `module` or `interface`");
                            }
                            self.leaf(Kind::Word, s, i);
                            self.close(i);
                        }
                        b"def" if first => {
                            self.leaf(Kind::Word, s, i);
                            let from = self.while_in(i, limit, |c| matches!(c, b' ' | b'\t'));
                            self.leaf(Kind::Space, i, from);
                            i = self.rbs_name(from, limit);
                            self.leaf(Kind::Word, from, i);
                        }
                        b"private" | b"public" if first => {
                            self.leaf(Kind::Word, s, i);
                            fresh = true;
                        }
                        _ => self.leaf(Kind::Word, s, i),
                    }
                }
                _ => {
                    let long = [b"...".as_slice(), b"->", b"::", b"**"].into_iter().find(|p| src[i..limit].starts_with(p));
                    i += long.map_or(1, <[u8]>::len);
                    self.leaf(Kind::Punct, s, i);
                }
            }
        }
        Ok(())
    }

    fn while_in(&self, from: usize, limit: usize, f: impl Fn(u8) -> bool) -> usize {
        self.src[from..limit].iter().position(|&c| !f(c)).map_or(limit, |n| from + n)
    }

    /// `class A = B` has no body.
    fn rbs_alias(&self, from: usize, limit: usize) -> bool {
        let name = self.while_in(from, limit, |c| matches!(c, b' ' | b'\t'));
        let end = self.while_in(name, limit, |c| super::is_word(c) || c == b':');
        self.at(self.while_in(end, limit, |c| matches!(c, b' ' | b'\t'))) == b'='
    }

    /// The name of a method, which may be an operator: up to the `:` before its types.
    fn rbs_name(&self, from: usize, limit: usize) -> usize {
        let line = &self.src[from..self.line_end(from, limit)];
        let ends = |&i: &usize| line[i] == b':' && (i + 1 == line.len() || matches!(line[i + 1], b' ' | b'\t' | b'\r' | b'(' | b'[' | b'-'));
        let end = (1..line.len()).find(ends).unwrap_or(line.len());
        from + line[..end].trim_ascii_end().len()
    }
}
