//! JSON, YAML, TOML

use super::{Close, Parser, R, closer, err, grammar, strict};
use crate::tree::{Kind, SyntaxError};
use serde::de::{Deserialize, IgnoredAny};

#[derive(Clone, Copy, PartialEq)]
enum Expect {
    /// A value, or a bracket that closes while still empty
    First,
    /// A value (a key, in objects)
    Item,
    Colon,
    Value,
    /// `,` or a closing bracket
    Next,
}

/// A template is not valid syntax until it is expanded.
/// Replaces the embedded parts with harmless characters of the same length, so that the rest can still be checked.
fn neutralize(src: &[u8]) -> Option<Vec<u8>> {
    let mut out = src.to_vec();
    let mut found = false;
    for (open, close) in [(b"{{", b"}}"), (b"{%", b"%}"), (b"{#", b"#}"), (b"<%", b"%>")] {
        let mut at = 0;
        while let Some(s) = memchr::memmem::find(&src[at..], open).map(|i| i + at) {
            let Some(e) = memchr::memmem::find(&src[s + 2..], close).map(|i| i + s + 4) else { break };
            let line = memchr::memrchr(b'\n', &src[..s]).map_or(0, |i| i + 1);
            let end = memchr::memchr(b'\n', &src[e..]).map_or(src.len(), |i| i + e);
            // A line that is entirely embedded has unknown contents, so treat it as blank
            let alone = src[line..s].trim_ascii().is_empty() && src[e..end].trim_ascii().is_empty();
            let output = open == b"{{" || src[s..].starts_with(b"<%=");
            let fill = if alone || !output { b' ' } else { b'x' };
            // Only the first line may stand for a value: the others would look like new keys
            let first = memchr::memchr(b'\n', &src[s..e]).map_or(e, |i| i + s);
            out[s..first].fill(fill);
            out[first..e].iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
            (at, found) = (e, true);
        }
    }
    found.then_some(out)
}

/// A genuine syntax error. None if the file is valid without the embedded parts, or if control tags make it impossible to tell.
/// `inert` says whether a position cannot affect the structure, such as inside a string.
fn real_error(src: &[u8], check: impl Fn(&[u8]) -> Option<SyntaxError>, inert: impl Fn(usize) -> bool) -> Option<SyntaxError> {
    let e = check(src)?;
    let control = [b"{%".as_slice(), b"<%", b"{{-", b"-}}", b"{{ if", b"{{ range", b"{{ end"];
    if control.iter().any(|t| memchr::memmem::find_iter(src, t).any(|i| !src[i..].starts_with(b"<%=") && !inert(i))) {
        return None;
    }
    match neutralize(src) {
        Some(n) => check(&n).map(|_| e),
        None => Some(e),
    }
}

/// Whether `at` is in the text after `key: |`, or in a comment.
/// Looks only at lines and indentation, so it works even when the syntax is broken.
fn in_yaml_text(src: &[u8], at: usize) -> bool {
    // Depth of the last line outside the text. Some while inside it
    let mut body: Option<usize> = None;
    let mut start = 0;
    for line in src.split_inclusive(|&b| b == b'\n') {
        let end = start + line.len();
        let text = line.trim_ascii();
        let depth = line.iter().take_while(|&&b| b == b' ').count();
        if !text.is_empty() && body.is_some_and(|d| depth <= d) {
            body = None;
        }
        if at < end {
            return body.is_some() || text.starts_with(b"#");
        }
        if body.is_none() {
            let last = text.rsplit(|&b| b == b' ').next().unwrap_or(b"");
            let header = matches!(last.first(), Some(b'|' | b'>')) && last[1..].iter().all(|b| matches!(b, b'+' | b'-' | b'0'..=b'9'));
            body = (header && (text.len() == last.len() || text[..text.len() - last.len()].trim_ascii_end().ends_with(b":") || text.starts_with(b"- "))).then_some(depth);
        }
        start = end;
    }
    false
}

fn toml_error(src: &[u8]) -> Option<SyntaxError> {
    if let Err(e) = grammar::full("toml").map_or(Ok(()), |l| strict::check(l, src)) {
        return Some(e);
    }
    // The grammar allows the same key twice
    let e = std::str::from_utf8(src).ok()?.parse::<toml::Table>().err()?;
    Some(SyntaxError { offset: e.span().map_or(0, |r| r.start), message: format!("invalid TOML: {}", e.message()) })
}

impl Parser<'_> {
    /// With `lenient`, comments and trailing commas are allowed (JSONC).
    pub(super) fn json(&mut self, mut i: usize, limit: usize, lenient: bool) -> R {
        let src = self.src;
        let mut state = vec![Expect::First];
        let mut comma = 0;
        while i < limit {
            let c = src[i];
            let start = i;
            let expect = *state.last().unwrap();
            let object = matches!(self.stack.last(), Some(o) if o.close == Close::Byte(b'}'));
            let value = matches!(expect, Expect::First | Expect::Item | Expect::Value);
            match c {
                b'\n' => {
                    i += 1;
                    self.leaf(Kind::Newline, start, i);
                    continue;
                }
                b' ' | b'\t' | b'\r' => {
                    while i < limit && matches!(src[i], b' ' | b'\t' | b'\r') {
                        i += 1;
                    }
                    self.leaf(Kind::Space, start, i);
                    continue;
                }
                b'/' if matches!(self.at(i + 1), b'/' | b'*') => {
                    if !lenient {
                        return err(i, "comments are not allowed in JSON: remove it");
                    }
                    if src[i + 1] == b'*' {
                        i = self.block_comment(i, limit)?;
                    } else {
                        i = self.line_end(i, limit);
                        self.leaf(Kind::Comment, start, i);
                    }
                    continue;
                }
                b'}' | b']' => {
                    let open = self.close_group(i, 1)?;
                    match expect {
                        Expect::Item if !lenient => return err(comma, "trailing comma: remove this `,`"),
                        Expect::Colon | Expect::Value => return err(i, "missing value: add `: value` after the key"),
                        _ => {}
                    }
                    let _ = open;
                    state.pop();
                    i += 1;
                    *state.last_mut().unwrap() = Expect::Next;
                    continue;
                }
                b',' if expect == Expect::Next && state.len() > 1 => {
                    comma = i;
                    *state.last_mut().unwrap() = Expect::Item;
                    self.leaf(Kind::Punct, i, i + 1);
                    i += 1;
                    continue;
                }
                b':' if expect == Expect::Colon => {
                    *state.last_mut().unwrap() = Expect::Value;
                    self.leaf(Kind::Punct, i, i + 1);
                    i += 1;
                    continue;
                }
                _ if expect == Expect::Next && state.len() == 1 => return err(i, "extra content after the top-level value: remove it"),
                _ if expect == Expect::Next && !matches!(c, b':') => return err(i, "missing comma: add `,` before this item"),
                _ if expect == Expect::Colon => return err(i, "missing colon: add `:` after the key"),
                _ if !value => return err(i, format!("unexpected `{}`: remove it", c as char)),
                _ => {}
            }
            let key = object && expect != Expect::Value;
            match c {
                b'"' => i = self.json_string(i, limit)?,
                _ if key => return err(i, "object keys must be quoted: wrap this key in double quotes"),
                b'{' | b'[' => {
                    self.open_group(i);
                    state.push(Expect::First);
                    i += 1;
                    continue;
                }
                _ => {
                    while i < limit && (src[i].is_ascii_alphanumeric() || matches!(src[i], b'-' | b'+' | b'.')) {
                        i += 1;
                    }
                    let word = &src[start..i];
                    let literal = matches!(word, b"true" | b"false" | b"null");
                    if !literal && !is_json_number(word) {
                        return err(start, "invalid value: expected a string, number, object, array, true, false or null");
                    }
                    self.leaf(if literal { Kind::Word } else { Kind::Number }, start, i);
                }
            }
            *state.last_mut().unwrap() = if key { Expect::Colon } else { Expect::Next };
        }
        self.check_closed(1)
    }

    fn json_string(&mut self, start: usize, limit: usize) -> R<usize> {
        let mut i = start + 1;
        while i < limit {
            match self.src[i] {
                b'"' => {
                    self.leaf(Kind::String, start, i + 1);
                    return Ok(i + 1);
                }
                b'\\' => match self.at(i + 1) {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => i += 2,
                    b'u' if (2..6).all(|k| self.at(i + k).is_ascii_hexdigit()) => i += 6,
                    _ => return err(i, "invalid escape in string: use one of \\\" \\\\ \\/ \\b \\f \\n \\r \\t \\uXXXX"),
                },
                b'\n' => break,
                0..=0x1f => return err(i, "raw control character in string: escape it as \\uXXXX"),
                _ => i += 1,
            }
        }
        err(start, "unterminated string: add the closing quote")
    }

    /// The `toml` crate decides whether the syntax is valid; this only splits it into leaves.
    pub(super) fn toml(&mut self, mut i: usize, limit: usize) -> R {
        let src = self.src;
        if let Some(e) = real_error(&src[i..limit], toml_error, |_| false) {
            return Err(SyntaxError { offset: i + e.offset, ..e });
        }
        while i < limit {
            let start = i;
            match src[i] {
                b'\n' => {
                    i += 1;
                    self.leaf(Kind::Newline, start, i);
                }
                b' ' | b'\t' | b'\r' => {
                    while i < limit && matches!(src[i], b' ' | b'\t' | b'\r') {
                        i += 1;
                    }
                    self.leaf(Kind::Space, start, i);
                }
                b'#' => {
                    i = self.line_end(i, limit);
                    self.leaf(Kind::Comment, start, i);
                }
                q @ (b'"' | b'\'') if src[i..limit].starts_with(&[q; 3]) => {
                    i += 3;
                    while i < limit && !src[i..limit].starts_with(&[q; 3]) {
                        i += if src[i] == b'\\' && q == b'"' { 2 } else { 1 };
                    }
                    i = (i + 3).min(limit);
                    // A quote may come right before the end, as in `""""`
                    while i < limit && src[i] == q {
                        i += 1;
                    }
                    self.leaf(Kind::String, start, i);
                }
                b'"' => i = self.quoted(i, i + 1, limit, b'"', false)?,
                b'\'' => {
                    i = self.find(i + 1, self.line_end(i, limit), b"'").map_or_else(|| self.line_end(i, limit), |e| e + 1);
                    self.leaf(Kind::String, start, i);
                }
                b'[' | b'{' => {
                    self.open_group(i);
                    i += 1;
                }
                c @ (b']' | b'}') if matches!(self.stack.last(), Some(o) if o.close == Close::Byte(c)) => {
                    self.close_group(i, 1)?;
                    i += 1;
                }
                b'=' | b',' | b'.' | b']' | b'}' => {
                    i += 1;
                    self.leaf(Kind::Punct, start, i);
                }
                _ => {
                    while i < limit && !matches!(src[i], b'\n' | b' ' | b'\t' | b'\r' | b'#' | b'"' | b'\'' | b'[' | b']' | b'{' | b'}' | b'=' | b',' | b'.') {
                        i += 1;
                    }
                    self.leaf(Kind::Word, start, i);
                }
            }
        }
        while self.stack.len() > 1 {
            self.close(limit);
        }
        Ok(())
    }

    /// The YAML parser decides whether the syntax is valid; this only splits it into leaves.
    pub(super) fn yaml(&mut self, pos: usize, limit: usize) -> R {
        let body = &self.src[pos..limit];
        if let Some(e) = real_error(body, yaml_error, |at| in_yaml_text(body, at)) {
            return Err(SyntaxError { offset: pos + e.offset, ..e });
        }
        self.yaml_leaves(pos, limit)
    }

    fn yaml_leaves(&mut self, pos: usize, limit: usize) -> R {
        let src = self.src;
        let mut i = pos;
        let mut line = pos;
        // Whether a value can start here. The `"` in `a"b` does not start a string
        let mut fresh = true;
        while i < limit {
            let start = i;
            let flow = self.stack.len() > 1;
            let c = src[i];
            match c {
                b'\n' => {
                    i += 1;
                    self.leaf(Kind::Newline, start, i);
                    line = i;
                    fresh = true;
                }
                b' ' | b'\t' | b'\r' => {
                    while i < limit && matches!(src[i], b' ' | b'\t' | b'\r') {
                        i += 1;
                    }
                    self.leaf(Kind::Space, start, i);
                }
                b'#' if i == pos || matches!(src[i - 1], b' ' | b'\t' | b'\n') => {
                    i = self.line_end(i, limit);
                    self.leaf(Kind::Comment, start, i);
                }
                b'"' if fresh => {
                    i = self.quoted(i, i + 1, limit, b'"', true).or_else(|_| self.rest_as_raw(start, limit))?;
                    fresh = false;
                }
                b'\'' if fresh => {
                    i += 1;
                    while i < limit && (src[i] != b'\'' || self.at(i + 1) == b'\'') {
                        i += if src[i] == b'\'' { 2 } else { 1 };
                    }
                    i = (i + 1).min(limit);
                    self.leaf(Kind::String, start, i);
                    fresh = false;
                }
                b'|' | b'>' if fresh && !flow && self.block_header(i, limit) => {
                    i = self.block_scalar(i, line, limit);
                    line = i;
                    fresh = true;
                }
                b'[' | b'{' if fresh => {
                    self.open(Kind::Group, i, Close::Byte(closer(c)));
                    self.leaf(Kind::Punct, i, i + 1);
                    i += 1;
                }
                b']' | b'}' if matches!(self.stack.last(), Some(o) if flow && o.close == Close::Byte(c)) => {
                    self.close_group(i, 1)?;
                    i += 1;
                    fresh = false;
                }
                b',' if flow => {
                    i += 1;
                    self.leaf(Kind::Punct, start, i);
                    fresh = true;
                }
                b'-' | b'?' | b':' if (fresh || c == b':') && (flow && c == b':' || matches!(self.at(i + 1), b' ' | b'\t' | b'\n' | b'\r' | 0)) => {
                    i += 1;
                    self.leaf(Kind::Punct, start, i);
                    fresh = true;
                }
                b'&' | b'!' | b'*' if fresh => {
                    // A value still follows an anchor or a tag
                    while i < limit && !src[i].is_ascii_whitespace() && !(flow && matches!(src[i], b',' | b']' | b'}')) {
                        i += 1;
                    }
                    self.leaf(Kind::Word, start, i);
                    fresh = c != b'*';
                }
                _ => {
                    i += 1;
                    while i < limit {
                        match src[i] {
                            b'\n' | b' ' | b'\t' | b'\r' => break,
                            b':' if flow || matches!(self.at(i + 1), b' ' | b'\t' | b'\n' | b'\r' | 0) => break,
                            b',' | b']' | b'}' if flow => break,
                            _ => i += 1,
                        }
                    }
                    self.leaf(Kind::Word, start, i);
                    fresh = false;
                }
            }
        }
        while self.stack.len() > 1 {
            self.close(limit);
        }
        Ok(())
    }

    fn rest_as_raw(&mut self, start: usize, limit: usize) -> R<usize> {
        self.leaf(Kind::Raw, start, limit);
        Ok(limit)
    }

    fn block_header(&self, i: usize, limit: usize) -> bool {
        let head = self.src[i + 1..self.line_end(i, limit)].trim_ascii_end();
        let n = head.iter().take_while(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-')).count();
        head[n..].is_empty() || head[n..].trim_ascii_start().starts_with(b"#")
    }

    /// Reads the more deeply indented lines after `key: |` as a single string.
    fn block_scalar(&mut self, start: usize, line: usize, limit: usize) -> usize {
        let src = self.src;
        // After skipping the leading `- `, this is the depth of the parent key
        let mut k = line;
        let mut parent = None;
        while k < start {
            match (src[k], self.at(k + 1)) {
                (b' ', _) => k += 1,
                (b'-', b' ') => {
                    parent = Some(k - line);
                    k += 1;
                }
                (b'-', b'-') => break,
                _ => {
                    parent = Some(k - line);
                    break;
                }
            }
        }
        let mut i = self.line_end(start, limit);
        while i < limit {
            let next = i + 1;
            let end = self.line_end(next.min(limit), limit);
            let text = &src[next.min(limit)..end];
            let indent = text.iter().take_while(|&&b| b == b' ').count();
            if !text.trim_ascii().is_empty() && parent.is_some_and(|p| indent <= p) || text.starts_with(b"---") || text.starts_with(b"...") {
                break;
            }
            if next >= limit {
                break;
            }
            i = end;
        }
        // Blank lines and newlines after it belong to the outside
        let body = start + src[start..i].trim_ascii_end().len();
        let body = self.line_end(body, limit).min(i.max(body));
        self.leaf(Kind::String, start, body);
        body
    }
}

fn is_json_number(w: &[u8]) -> bool {
    let w = w.strip_prefix(b"-").unwrap_or(w);
    let digits = |w: &[u8]| w.iter().take_while(|b| b.is_ascii_digit()).count();
    let n = digits(w);
    if n == 0 || (n > 1 && w[0] == b'0') {
        return false;
    }
    let mut w = &w[n..];
    if let Some(r) = w.strip_prefix(b".") {
        let n = digits(r);
        if n == 0 {
            return false;
        }
        w = &r[n..];
    }
    if let [b'e' | b'E', r @ ..] = w {
        let r = r.strip_prefix(b"+").or(r.strip_prefix(b"-")).unwrap_or(r);
        return !r.is_empty() && digits(r) == r.len();
    }
    w.is_empty()
}

fn yaml_error(src: &[u8]) -> Option<SyntaxError> {
    let text = std::str::from_utf8(src).ok()?;
    for doc in serde_yaml_ng::Deserializer::from_str(text) {
        if let Err(e) = IgnoredAny::deserialize(doc) {
            // An error without a position is a limit of the parser, not a syntax error
            let at = e.location()?;
            let message = e.to_string();
            // The parser counts key length in bytes, and may wrongly reject long non-ASCII keys
            if message.contains("mapping values") && text.lines().nth(at.line().saturating_sub(1)).is_some_and(|l| l.len() > 1024) {
                return None;
            }
            let message = message.split(" at line ").next().unwrap_or("").to_string();
            return Some(SyntaxError { offset: at.index().min(src.len()), message: format!("invalid YAML: {message}") });
        }
    }
    None
}
