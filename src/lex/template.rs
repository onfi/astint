//! ERB and JSP. The code inside `<% %>` is the outer language, and HTML sits in it as leaves.

use super::{Parser, R, err};
use crate::tree::{Kind, Lang};

impl Parser<'_> {
    /// Reads HTML up to the next opening tag, and returns the positions of that tag and of its end.
    fn scriptlet(&mut self, pos: usize, limit: usize) -> R<Option<(usize, usize)>> {
        let mut from = pos;
        loop {
            let Some(s) = self.find(from, limit, b"<%") else {
                self.html_leaf(pos, limit);
                return Ok(None);
            };
            // `<%%` stands for a literal `<%`
            if self.at(s + 2) == b'%' && self.at(s + 3) != b'>' {
                from = s + 3;
                continue;
            }
            self.html_leaf(pos, s);
            if self.lang == Lang::Java && self.src[s..limit].starts_with(b"<%--") && self.find(s, limit, b"--%>").is_none() {
                return err(s, "unterminated comment: add `--%>`");
            }
            let close: &[u8] = if self.src[s..limit].starts_with(b"<%--") && self.find(s, limit, b"--%>").is_some() { b"--%>" } else { b"%>" };
            let mut at = s + 2;
            let comment = close.len() == 4 || self.at(s + 2) == b'#';
            while let Some(e) = self.find(at, limit, close) {
                if e > s + 2 && self.src[e - 1] == b'%' {
                    at = e + 2;
                    continue;
                }
                // Another opening tag inside the code means the `%>` before it is missing. Ignore those inside strings
                if !comment
                    && let Some(n) = self.find(s + 2, e, b"<%")
                    && self.at(n + 2) != b'%'
                    && !self.src[s + 2..n].iter().rev().take_while(|&&b| b != b'\n').fold(false, |q, &b| q ^ matches!(b, b'"' | b'\''))
                {
                    return err(s, "`<%` is never closed: add `%>` before the next `<%`");
                }
                return Ok(Some((s, e)));
            }
            return err(s, "`<%` is never closed: add `%>`");
        }
    }

    pub(super) fn erb(&mut self, mut pos: usize, limit: usize) -> R {
        while let Some((s, e)) = self.scriptlet(pos, limit)? {
            pos = e + 2;
            if self.src[s..e].starts_with(b"<%--") && self.src[e..].starts_with(b"--%>") {
                pos = e + 4;
                self.leaf(Kind::Comment, s, pos);
                continue;
            }
            if self.src[s + 2] == b'#' {
                self.leaf(Kind::Comment, s, pos);
                continue;
            }
            let body = s + 2 + self.src[s + 2..e].iter().take(2).take_while(|&&b| matches!(b, b'=' | b'-')).count();
            let end = if e > body && self.src[e - 1] == b'-' { e - 1 } else { e };
            self.leaf(Kind::Delim, s, body);
            self.ruby(body, end, false)?;
            self.leaf(Kind::Delim, end, pos);
            self.ruby_reset();
        }
        Ok(())
    }

    pub(super) fn jsp(&mut self, mut pos: usize, limit: usize) -> R {
        while let Some((s, e)) = self.scriptlet(pos, limit)? {
            if self.src[s..e].starts_with(b"<%--") {
                pos = e + if self.src[e..].starts_with(b"--%>") { 4 } else { 2 };
                self.leaf(Kind::Comment, s, pos);
                continue;
            }
            pos = e + 2;
            if self.src[s + 2] == b'@' {
                self.leaf(Kind::Raw, s, pos);
                continue;
            }
            let body = s + 2 + matches!(self.src[s + 2], b'=' | b'!') as usize;
            self.leaf(Kind::Delim, s, body);
            self.clike(body, e)?;
            self.leaf(Kind::Delim, e, pos);
        }
        Ok(())
    }
}
