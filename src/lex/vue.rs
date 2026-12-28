use super::{Close, Parser, R, err, html::Markup};
use crate::tree::{Kind, Lang};

impl Parser<'_> {
    pub(super) fn vue(&mut self, mut pos: usize, limit: usize) -> R {
        while pos < limit {
            let Some(s) = memchr::memchr(b'<', &self.src[pos..limit]).map(|i| i + pos) else {
                self.leaf(Kind::Text, pos, limit);
                break;
            };
            self.leaf(Kind::Text, pos, s);
            if let Some(e) = self.html_comment(s, limit)? {
                pos = e;
                continue;
            }
            let Some(tag) = self.html_tag(s, limit, false)? else {
                self.leaf(Kind::Text, s, s + 1);
                pos = s + 1;
                continue;
            };
            pos = tag.end;
            if tag.closing || tag.self_closing {
                continue;
            }
            let src = self.src;
            let name = &src[tag.name.0..tag.name.1];
            let lang = tag.lang.map_or(&b""[..], |(a, b)| &src[a..b]);
            if name == b"template" && matches!(lang, b"" | b"html") {
                pos = self.embed(Lang::Html, pos, |p| {
                    p.markup(tag.end, limit, Markup::Vue).map_err(|e| if e.message.starts_with("`<template>` is never closed") { crate::tree::SyntaxError { offset: s, ..e } } else { e })
                })?;
                continue;
            }
            let close = [b"</", name].concat();
            let Some(e) = self.find(pos, limit, &close) else {
                return err(s, format!("`<{0}>` is never closed: add `</{0}>`", String::from_utf8_lossy(name)));
            };
            match (name, lang) {
                (b"script", b"" | b"js" | b"jsx" | b"ts" | b"tsx") => {
                    let l = if lang.starts_with(b"ts") { Lang::Ts } else { Lang::Js };
                    self.js.jsx = lang != b"ts";
                    self.embed(l, pos, |p| {
                        let base = p.stack.len();
                        p.js(tag.end, e, false)?;
                        p.check_closed(base)?;
                        Ok(e)
                    })?;
                }
                (b"style", b"" | b"css" | b"postcss" | b"scss" | b"less") => {
                    self.css_comments = matches!(lang, b"scss" | b"less");
                    self.embed(Lang::Css, pos, |p| p.css(tag.end, e).map(|_| e))?;
                }
                _ => self.leaf(Kind::Raw, pos, e),
            }
            pos = e;
        }
        Ok(())
    }

    /// Falls back to plain text if it is not an expression. Attributes may hold JS statements, or syntax of their own.
    pub(super) fn vue_expr(&mut self, start: usize, open: usize, end: usize, close: usize) {
        let cp = self.checkpoint();
        let outer = std::mem::replace(&mut self.lang, Lang::VueExpr);
        let jsx = std::mem::replace(&mut self.js.jsx, false);
        self.open(Kind::Interpolation, start, Close::Manual);
        self.leaf(Kind::Punct, start, start + open);
        let base = self.stack.len();
        let ok = self.js(start + open, end, false).is_ok() && self.check_closed(base).is_ok();
        if ok {
            self.leaf(Kind::Punct, end, end + close);
            self.close(end + close);
        } else {
            self.rollback(cp);
        }
        self.lang = outer;
        self.js.jsx = jsx;
        if !ok {
            self.leaf(Kind::Text, start, end + close);
        }
    }
}
