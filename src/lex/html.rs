//! HTML. Vue templates are read as the same tree of elements.

use super::{Close, Parser, R, err, is_word};
use crate::tree::{Kind, Lang};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Markup {
    Html,
    /// A template before expansion. Tags may be split across branches, so they cannot be matched
    HtmlTemplate,
    Vue,
}

pub(super) struct Tag {
    pub end: usize,
    pub name: (usize, usize),
    pub closing: bool,
    pub self_closing: bool,
    pub lang: Option<(usize, usize)>,
    pub kind: Option<(usize, usize)>,
}

/// Elements without a closing tag
fn is_void(name: &[u8]) -> bool {
    matches!(
        name,
        b"area" | b"base" | b"br" | b"col" | b"embed" | b"hr" | b"img" | b"input" | b"link" | b"meta" | b"param" | b"source" | b"track" | b"wbr"
            | b"basefont" | b"bgsound" | b"frame" | b"keygen"
    )
}

/// Elements whose closing tag may be omitted
fn is_optional(name: &[u8]) -> bool {
    matches!(
        name,
        b"html" | b"head" | b"body" | b"li" | b"dt" | b"dd" | b"p" | b"rt" | b"rp" | b"optgroup" | b"option" | b"colgroup" | b"caption" | b"thead"
            | b"tbody" | b"tfoot" | b"tr" | b"td" | b"th"
    )
}

/// Elements unknown to HTML, like `<custom>` in email tools. Whether they need a closing tag is unknown.
/// A name with `-` is a custom element, which always needs its closing tag.
fn is_unknown(name: &[u8]) -> bool {
    const KNOWN: &str = " a abbr acronym address applet article aside audio b bdi bdo big blink blockquote button canvas center cite code data datalist del details dfn dialog dir div dl em fieldset figcaption figure font footer form frameset h1 h2 h3 h4 h5 h6 header hgroup i iframe ins kbd label legend main map mark marquee menu meter nav nobr noscript object ol output picture pre progress q ruby s samp script search section select slot small span strike strong style sub summary sup svg table template textarea time title tt u ul var video ";
    !name.contains(&b'-') && !std::str::from_utf8(name).is_ok_and(|n| KNOWN.contains(&format!(" {n} ")))
}

fn is_javascript(kind: &[u8]) -> bool {
    matches!(kind.to_ascii_lowercase().as_slice(), b"" | b"module" | b"text/javascript" | b"application/javascript" | b"text/babel" | b"text/jsx")
}

struct Element {
    name: Vec<u8>,
    start: usize,
}

impl Parser<'_> {
    pub(super) fn html(&mut self, pos: usize, limit: usize) -> R {
        let src = &self.src[pos..limit];
        // `{{ x }}` only inserts a value, and does not affect how tags match
        let control = [b"{%".as_slice(), b"<%", b"<?php", b"<?=", b"[%", b"{{#", b"{{/", b"{{^", b"{{-", b"{{if", b"{{ if", b"{{range", b"{{ range", b"{{end", b"{{ end"];
        let template = control.iter().any(|t| memchr::memmem::find(src, t).is_some());
        if !template {
            return self.markup(pos, limit, Markup::Html).map(drop);
        }
        let cp = self.checkpoint();
        if self.markup(pos, limit, Markup::HtmlTemplate).is_err() {
            self.rollback(cp);
            self.leaf(Kind::Text, pos, limit);
        }
        Ok(())
    }

    /// Reads a tree of elements. For Vue, stops at a `</template>` with no matching opening tag.
    pub(super) fn markup(&mut self, mut pos: usize, limit: usize, mode: Markup) -> R<usize> {
        let src = self.src;
        let base = self.stack.len();
        let mut open: Vec<Element> = Vec::new();
        let mut text = pos;
        while pos < limit {
            match src[pos] {
                b'{' if mode == Markup::Vue && self.at(pos + 1) == b'{' => {
                    let Some(e) = self.find(pos + 2, limit, b"}}") else {
                        pos += 2;
                        continue;
                    };
                    self.html_text(text, pos, &open);
                    self.vue_expr(pos, 2, e, 2);
                    pos = e + 2;
                    text = pos;
                }
                b'<' => {
                    let closing = self.at(pos + 1) == b'/';
                    let end = mode == Markup::Vue && src[pos..limit].starts_with(b"</template") && !open.iter().any(|e| e.name == b"template");
                    if end {
                        self.html_text(text, pos, &open);
                        self.close_elements(&mut open, 0, pos, mode)?;
                        return Ok(pos);
                    }
                    self.html_text(text, pos, &open);
                    text = pos;
                    if let Some(e) = self.html_comment(pos, limit)? {
                        (pos, text) = (e, e);
                        continue;
                    }
                    if closing {
                        pos = self.closing_tag(pos, limit, mode, &mut open)?.unwrap_or(pos + 1);
                        text = if pos == text + 1 { text } else { pos };
                        continue;
                    }
                    self.open(Kind::Element, pos, Close::Manual);
                    let Some(tag) = self.html_tag(pos, limit, mode == Markup::Vue)? else {
                        self.stack.pop();
                        self.nodes.pop();
                        pos += 1;
                        continue;
                    };
                    let mut name = src[tag.name.0..tag.name.1].to_vec();
                    if mode != Markup::Vue {
                        name.make_ascii_lowercase();
                    }
                    let start = pos;
                    (pos, text) = (tag.end, tag.end);
                    if is_void(&name) || tag.self_closing {
                        self.close(tag.end);
                        continue;
                    }
                    open.push(Element { name, start });
                    let name = &open.last().unwrap().name;
                    if matches!(name.as_slice(), b"script" | b"style" | b"textarea" | b"title" | b"xmp" | b"iframe" | b"noembed" | b"noframes") {
                        let close = [b"</", name.as_slice()].concat();
                        let Some(e) = self.find_ignore_case(pos, limit, &close) else {
                            return err(start, format!("`<{0}>` is never closed: add `</{0}>`", String::from_utf8_lossy(name)));
                        };
                        let name = name.clone();
                        self.raw_element(&name, &tag, pos, e, mode)?;
                        (pos, text) = (e, e);
                    }
                }
                _ => pos += 1,
            }
        }
        if mode == Markup::Vue {
            self.stack.truncate(base);
            return err(self.nodes[self.stack[base - 1].node as usize].start as usize, "`<template>` is never closed: add `</template>`");
        }
        self.html_text(text, limit, &open);
        self.close_elements(&mut open, 0, limit, mode)?;
        Ok(limit)
    }

    /// Elements whose contents are not read as tags
    fn raw_element(&mut self, name: &[u8], tag: &Tag, s: usize, e: usize, mode: Markup) -> R {
        let value = |r: Option<(usize, usize)>| r.map_or(&b""[..], |(a, b)| &self.src[a..b]);
        let (kind, lang) = (value(tag.kind), value(tag.lang));
        match name {
            b"script" if mode == Markup::Html && is_javascript(kind) => {
                self.js.jsx = matches!(kind, b"text/babel" | b"text/jsx");
                self.embed(Lang::Js, s, |p| {
                    let base = p.stack.len();
                    p.js(s, e, false)?;
                    p.check_closed(base)?;
                    Ok(e)
                })?;
            }
            // CSS inside an old-style `<!-- … -->` is left alone by formatters
            b"style" if mode == Markup::Html && lang.is_empty() && !self.src[s..e].trim_ascii_start().starts_with(b"<!--") => {
                self.embed(Lang::Css, s, |p| p.css(s, e).map(|_| e))?;
            }
            b"textarea" | b"title" => self.leaf(Kind::Text, s, e),
            _ => self.leaf(Kind::Raw, s, e),
        }
        Ok(())
    }

    /// Closes elements until `keep` remain. A missing closing tag that may not be omitted is an error.
    fn close_elements(&mut self, open: &mut Vec<Element>, keep: usize, at: usize, mode: Markup) -> R {
        while open.len() > keep {
            let e = open.pop().unwrap();
            if mode != Markup::HtmlTemplate && (mode == Markup::Vue || !(is_optional(&e.name) || is_unknown(&e.name))) {
                return err(e.start, format!("`<{0}>` is never closed: add `</{0}>`", String::from_utf8_lossy(&e.name)));
            }
            self.close(at);
        }
        Ok(())
    }

    fn closing_tag(&mut self, at: usize, limit: usize, mode: Markup, open: &mut Vec<Element>) -> R<Option<usize>> {
        let n = at + 2;
        let mut e = n;
        while e < limit && !self.src[e].is_ascii_whitespace() && self.src[e] != b'>' {
            e += 1;
        }
        let mut name = self.src[n..e].to_vec();
        if !name.first().is_some_and(u8::is_ascii_alphabetic) {
            return Ok(None);
        }
        if mode != Markup::Vue {
            name.make_ascii_lowercase();
        }
        match open.iter().rposition(|x| x.name == name) {
            Some(k) => {
                self.close_elements(open, k + 1, at, mode)?;
                open.pop();
                let end = self.html_tag(at, limit, false)?.map_or(at, |t| t.end);
                self.close(end);
                Ok(Some(end))
            }
            // Browsers fill in `</p>` and `</br>` even without an opening tag
            None if mode == Markup::HtmlTemplate || (mode == Markup::Html && (is_optional(&name) || is_void(&name))) => Ok(self.html_tag(at, limit, false)?.map(|t| t.end)),
            None => err(at, format!("`</{0}>` has no opening tag: remove it, or add `<{0}>`", String::from_utf8_lossy(&name))),
        }
    }

    /// Splits off whitespace at both ends of each line, so that indentation can be checked as in other languages.
    fn html_text(&mut self, s: usize, e: usize, open: &[Element]) {
        // Whitespace inside `pre` is displayed as it is
        if open.iter().any(|x| x.name.eq_ignore_ascii_case(b"pre")) {
            return self.leaf(Kind::Text, s, e);
        }
        let src = self.src;
        let mut at = s;
        while at < e {
            let nl = memchr::memchr(b'\n', &src[at..e]).map_or(e, |i| i + at);
            let line = &src[at..nl];
            let blank = |b: &u8| matches!(b, b' ' | b'\t' | b'\r');
            let lead = line.iter().take_while(|b| blank(b)).count();
            let tail = line[lead..].iter().rev().take_while(|b| blank(b)).count();
            self.leaf(Kind::Space, at, at + lead);
            self.leaf(Kind::Text, at + lead, nl - tail);
            self.leaf(Kind::Space, nl - tail, nl);
            if nl < e {
                self.leaf(Kind::Newline, nl, nl + 1);
            }
            at = nl + 1;
        }
    }

    fn find_ignore_case(&self, from: usize, limit: usize, needle: &[u8]) -> Option<usize> {
        memchr::memchr_iter(b'<', &self.src[from..limit]).map(|i| i + from).find(|&i| self.src[i..limit].len() >= needle.len() && self.src[i..i + needle.len()].eq_ignore_ascii_case(needle))
    }

    pub(super) fn embed(&mut self, lang: Lang, start: usize, f: impl FnOnce(&mut Self) -> R<usize>) -> R<usize> {
        let outer = std::mem::replace(&mut self.lang, lang);
        self.open(Kind::Embed, start, Close::Manual);
        let e = f(self)?;
        self.close(e);
        self.lang = outer;
        Ok(e)
    }

    pub(super) fn css(&mut self, s: usize, e: usize) -> R {
        let base = self.stack.len();
        self.clike(s, e)?;
        self.check_closed(base)
    }

    pub(super) fn html_comment(&mut self, s: usize, limit: usize) -> R<Option<usize>> {
        if !self.src[s..limit].starts_with(b"<!--") {
            return Ok(None);
        }
        let Some(e) = self.find(s + 4, limit, b"-->") else { return err(s, "unterminated comment: add `-->`") };
        self.leaf(Kind::Comment, s, e + 3);
        Ok(Some(e + 3))
    }

    /// In templates, `{{ f("x") }}` may contain the same quote as the attribute around it.
    fn attribute_end(&self, mut i: usize, limit: usize, quote: u8, template: bool) -> Option<usize> {
        while i < limit {
            if self.src[i] == quote {
                return Some(i);
            }
            let skip = if template && self.src[i..limit].starts_with(b"{{") { self.find(i, self.line_end(i, limit), b"}}") } else { None };
            i = skip.map_or(i + 1, |e| e + 2);
        }
        None
    }

    /// None if this is not a tag.
    pub(super) fn html_tag(&mut self, s: usize, limit: usize, expressions: bool) -> R<Option<Tag>> {
        let closing = self.at(s + 1) == b'/';
        let n = s + 1 + closing as usize;
        if !self.at(n).is_ascii_alphabetic() {
            return Ok(None);
        }
        let word = |p: &Self, mut i: usize| {
            while i < limit && !p.src[i].is_ascii_whitespace() && !matches!(p.src[i], b'>' | b'/' | b'=' | b'"' | b'\'') {
                i += 1;
            }
            i
        };
        self.open(Kind::Tag, s, Close::Manual);
        self.leaf(Kind::Punct, s, n);
        let mut i = word(self, n);
        self.leaf(Kind::Word, n, i);
        let mut tag = Tag { end: 0, name: (n, i), closing, self_closing: false, lang: None, kind: None };
        let mut attr = (i, i);
        // Only what comes right after `=` is a value, unlike leftovers such as the last `"` in `a="b"c"`
        let mut value = false;
        while i < limit {
            let c = self.src[i];
            match c {
                b'>' => {
                    self.leaf(Kind::Punct, i, i + 1);
                    self.close(i + 1);
                    tag.end = i + 1;
                    return Ok(Some(tag));
                }
                b'"' | b'\'' if value => {
                    let Some(e) = self.attribute_end(i + 1, limit, c, !expressions) else {
                        return err(i, "unterminated attribute value: add the closing quote");
                    };
                    let name = &self.src[attr.0..attr.1];
                    match name {
                        b"lang" => tag.lang = Some((i + 1, e)),
                        b"type" => tag.kind = Some((i + 1, e)),
                        _ => {}
                    }
                    if expressions && (matches!(name.first(), Some(b':' | b'@' | b'#')) || name.starts_with(b"v-")) {
                        self.vue_expr(i, 1, e, 1);
                    } else {
                        self.leaf(Kind::Text, i, e + 1);
                    }
                    value = false;
                    i = e + 1;
                }
                b'"' | b'\'' => return err(i, "stray quote in tag: an attribute value before it is missing a quote"),
                b'<' => return err(s, "tag is never closed: add `>` before the next `<`"),
                b'\n' => {
                    self.leaf(Kind::Newline, i, i + 1);
                    i += 1;
                }
                _ if c.is_ascii_whitespace() => {
                    let e = i + self.src[i..limit].iter().take_while(|b| b.is_ascii_whitespace() && **b != b'\n').count();
                    self.leaf(Kind::Space, i, e);
                    i = e;
                }
                b'/' if !value => {
                    tag.self_closing = self.at(i + 1) == b'>';
                    self.leaf(Kind::Punct, i, i + 1);
                    i += 1;
                }
                b'=' if !value => {
                    self.leaf(Kind::Punct, i, i + 1);
                    value = true;
                    i += 1;
                }
                _ if value => {
                    // An unquoted value. It may contain `/` and `=`
                    let e = i + self.src[i..limit].iter().take_while(|b| !b.is_ascii_whitespace() && **b != b'>').count();
                    self.leaf(Kind::Text, i, e);
                    if &self.src[attr.0..attr.1] == b"type" {
                        tag.kind = Some((i, e));
                    }
                    value = false;
                    i = e;
                }
                _ => {
                    let e = word(self, i).max(i + 1);
                    self.leaf(if is_word(c) || matches!(c, b':' | b'@' | b'#') { Kind::Word } else { Kind::Text }, i, e);
                    attr = (i, e);
                    i = e;
                }
            }
        }
        err(s, "tag is never closed: add `>`")
    }
}
