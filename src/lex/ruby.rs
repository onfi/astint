use super::{Close, Parser, R, closer, err, is_word, tokens::RubyTok};
use crate::tree::Kind;
use logos::Logos;

#[derive(Default)]
pub(super) struct State {
    /// Heredocs whose text starts after the next newline
    heredocs: Vec<Heredoc>,
    prev: Prev,
}

#[derive(Clone, Copy)]
struct Heredoc {
    start: usize,
    id: (usize, usize),
    raw: bool,
    indented: bool,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Prev {
    /// An expression comes next
    #[default]
    Start,
    /// Right after a value
    Value,
    /// Right after an identifier. Arguments may follow without parentheses, like `puts /x/`
    Ident,
    Dot,
}

impl Parser<'_> {
    pub(super) fn ruby_reset(&mut self) {
        self.ruby.prev = Prev::Start;
        self.ruby_end_condition();
    }

    /// `nested` means inside `#{}`. ERB calls this once per fragment, and open blocks stay on the stack.
    pub(super) fn ruby(&mut self, pos: usize, limit: usize, nested: bool) -> R<usize> {
        let base = if nested { self.stack.len() } else { 1 };
        let src = self.src;
        let mut lx = RubyTok::lexer(&src[pos..limit]);
        self.ruby.prev = Prev::Start;
        let mut line_start = true;
        while let Some(t) = lx.next() {
            let (s, e) = (pos + lx.span().start, pos + lx.span().end);
            let prev = self.ruby.prev;
            let spaced = s > pos && matches!(src[s - 1], b' ' | b'\t');
            // A space before and none after means an argument starts here, like `foo /x/` or `foo %w[a]`
            let argument = prev == Prev::Start || (prev == Prev::Ident && spaced && !matches!(self.at(e), b' ' | b'=' | b'\n' | b'\r'));
            let at_line_start = std::mem::replace(&mut line_start, false);
            let mut to = e;
            let mut next = Prev::Value;
            match t.unwrap_or(RubyTok::Punct) {
                RubyTok::Space | RubyTok::Continuation => {
                    self.leaf(Kind::Space, s, e);
                    continue;
                }
                RubyTok::LineComment => {
                    self.leaf(Kind::Comment, s, e);
                    continue;
                }
                RubyTok::Newline => {
                    self.leaf(Kind::Newline, s, e);
                    if !self.ruby.heredocs.is_empty() {
                        to = self.ruby_heredoc_bodies(e, limit)?;
                    }
                    if prev != Prev::Start && prev != Prev::Dot {
                        self.ruby_end_condition();
                    }
                    if prev != Prev::Dot {
                        self.ruby.prev = Prev::Start;
                    }
                    line_start = true;
                    lx.bump(to - e);
                    continue;
                }
                RubyTok::Punct if at_line_start && src[s] == b'=' && src[s..limit].starts_with(b"=begin") => {
                    let Some(i) = self.find(s, limit, b"\n=end") else { return err(s, "unterminated comment: add `=end` at the start of a line") };
                    to = self.line_end(i + 1, limit);
                    self.leaf(Kind::Comment, s, to);
                    line_start = true;
                    next = Prev::Start;
                }
                RubyTok::Word if at_line_start && !nested && &src[s..e] == b"__END__" && matches!(self.at(e), b'\n' | b'\r' | 0) => {
                    self.leaf(Kind::Raw, s, limit);
                    return Ok(limit);
                }
                RubyTok::Word => {
                    // `foo?` and `foo!`, except that `foo!=x` is a comparison
                    let suffix = matches!(self.at(e), b'?' | b'!')
                        && e < limit
                        && (self.at(e + 1) != b'=' || matches!(self.at(e + 2), b'=' | b'~' | b'>'))
                        && !(self.at(e) == b'?' && self.at(e + 1) == b':' && self.at(e + 2) == b':');
                    to += suffix as usize;
                    (to, next) = self.ruby_word(s, to, limit, base, prev)?;
                }
                RubyTok::Global => self.leaf(Kind::Word, s, e),
                RubyTok::Number => self.leaf(Kind::Number, s, e),
                RubyTok::Open => {
                    self.open_group(s);
                    next = Prev::Start;
                }
                RubyTok::Close => {
                    if nested && src[s] == b'}' && self.stack.len() == base {
                        return Ok(s);
                    }
                    self.close_group(s, base)?;
                }
                RubyTok::Quote if prev == Prev::Dot && src[s] == b'`' => self.leaf(Kind::Word, s, e),
                RubyTok::Quote => {
                    to = self.ruby_string(s, e, limit, src[s], src[s] != b'\'')?;
                    // `"key": value`
                    if self.at(to) == b':' && self.at(to + 1) == b' ' && src[s] != b'`' && to < limit {
                        self.leaf(Kind::Punct, to, to + 1);
                        to += 1;
                        next = Prev::Start;
                    }
                }
                RubyTok::Slash if argument && self.ruby_regex_closes(e, limit, prev) => {
                    to = self.ruby_string(s, e, limit, b'/', true)?;
                    while to < limit && src[to].is_ascii_alphabetic() {
                        to += 1;
                    }
                    self.nodes_extend(s, to);
                }
                RubyTok::Percent if argument && self.percent_literal(s, limit).is_some() => {
                    let (body, raw) = self.percent_literal(s, limit).unwrap();
                    to = self.ruby_string(s, body, limit, src[body - 1], !raw)?;
                    if src[s + 1] == b'r' {
                        while to < limit && src[to].is_ascii_alphabetic() {
                            to += 1;
                        }
                        self.nodes_extend(s, to);
                    }
                }
                RubyTok::Shift if self.heredoc_start(s, limit, argument).is_some() => {
                    let (h, end) = self.heredoc_start(s, limit, argument).unwrap();
                    self.leaf(Kind::Text, s, end);
                    self.ruby.heredocs.push(h);
                    to = end;
                }
                RubyTok::Question if prev == Prev::Start && e < limit && !self.at(e).is_ascii_whitespace() => {
                    // A character literal like `?a`
                    to = e + 1;
                    if src[e] == b'\\' {
                        to += 1;
                    }
                    while to < limit && src[to] & 0xc0 == 0x80 {
                        to += 1;
                    }
                    to = to.min(limit);
                    self.leaf(Kind::String, s, to);
                }
                RubyTok::Colon => {
                    let c = self.at(e);
                    if e < limit && matches!(c, b'"' | b'\'') {
                        to = self.ruby_string(s, e + 1, limit, c, c == b'"')?;
                    } else if let Some(end) = self.symbol(e, limit) {
                        to = end;
                        self.leaf(Kind::Word, s, to);
                    } else {
                        self.leaf(Kind::Punct, s, e);
                        next = Prev::Start;
                    }
                }
                RubyTok::Punct | RubyTok::Slash | RubyTok::Percent | RubyTok::Shift | RubyTok::Question => {
                    self.leaf(Kind::Punct, s, e);
                    // In `undef =~` and `alias << push`, the operator is a method name
                    let names = src[..s].trim_ascii_end();
                    let is_name = names.len() < s && (names.ends_with(b"undef") || names.ends_with(b"alias"));
                    next = match &src[s..e] {
                        _ if is_name => Prev::Value,
                        b"." | b"&." => Prev::Dot,
                        // The `bar` in `Foo::bar` is never a keyword
                        b"::" if prev != Prev::Start => Prev::Dot,
                        b";" => {
                            self.ruby_end_condition();
                            Prev::Start
                        }
                        _ => Prev::Start,
                    };
                }
            }
            self.ruby.prev = next;
            lx.bump(to - e);
        }
        Ok(limit)
    }

    /// The condition of `while x` ends here, so any later `do` opens an ordinary block.
    fn ruby_end_condition(&mut self) {
        if let Some(o) = self.stack.last_mut()
            && let Close::End { loop_do } = &mut o.close
        {
            *loop_do = false;
        }
    }

    /// Extends the last node to `to`, for regex options.
    fn nodes_extend(&mut self, start: usize, to: usize) {
        let i = self.nodes.iter().rposition(|n| n.start as usize == start && n.kind == Kind::String).unwrap();
        self.nodes[i].kind = Kind::Regex;
        self.nodes[i].end = to as u32;
        let last = self.nodes.len() - 1;
        if last != i {
            self.nodes[last].end = to as u32;
        }
    }

    fn ruby_word(&mut self, s: usize, e: usize, limit: usize, base: usize, prev: Prev) -> R<(usize, Prev)> {
        let w = &self.src[s..e];
        if prev == Prev::Dot {
            self.leaf(Kind::Word, s, e);
            return Ok((e, Prev::Ident));
        }
        // A hash key like `if: 1`
        if e < limit && self.at(e) == b':' && self.at(e + 1) != b':' && !(prev == Prev::Start && self.in_ternary(s)) {
            self.leaf(Kind::Word, s, e);
            self.leaf(Kind::Punct, e, e + 1);
            return Ok((e + 1, Prev::Start));
        }
        let modifier = prev != Prev::Start;
        let opens = match w {
            b"if" | b"unless" => (!modifier).then_some(false),
            b"while" | b"until" => (!modifier).then_some(true),
            b"for" => Some(true),
            b"class" | b"module" | b"begin" | b"case" => Some(false),
            b"def" => return self.ruby_def(s, e, limit),
            b"do" => {
                if let Some(o) = self.stack.last_mut()
                    && let Close::End { loop_do: l @ true } = &mut o.close
                {
                    *l = false;
                    None
                } else {
                    Some(false)
                }
            }
            b"end" => {
                match self.stack.last() {
                    Some(o) if self.stack.len() > base && matches!(o.close, Close::End { .. }) => {
                        self.leaf(Kind::Word, s, e);
                        self.close(e);
                    }
                    Some(o) if self.stack.len() > base => {
                        return err(s, format!("expected {} to close `{}` from line {}, found `end`", self.closing(o), self.opener(o.node), self.line(o.node)));
                    }
                    _ => return err(s, "stray `end`: remove it, or add the block it should close"),
                }
                return Ok((e, Prev::Value));
            }
            _ => None,
        };
        if let Some(loop_do) = opens {
            self.open(Kind::Block, s, Close::End { loop_do });
        }
        self.leaf(Kind::Word, s, e);
        let next = match w {
            b"if" | b"unless" | b"while" | b"until" | b"for" | b"class" | b"module" | b"begin" | b"case" | b"do" | b"then" | b"else"
            | b"elsif" | b"ensure" | b"rescue" | b"when" | b"in" | b"and" | b"or" | b"not" => Prev::Start,
            b"self" | b"nil" | b"true" | b"false" => Prev::Value,
            _ if w[0] == b'@' => Prev::Value,
            _ => Prev::Ident,
        };
        Ok((e, next))
    }

    /// The `nil:` in `x ? nil: 1` is not a key.
    fn in_ternary(&self, s: usize) -> bool {
        let before = self.src[..s].trim_ascii_end();
        before.ends_with(b"?") && before.len() < s
    }

    /// Method names may be keywords or operators, so read up to the end of the name at once.
    fn ruby_def(&mut self, s: usize, e: usize, limit: usize) -> R<(usize, Prev)> {
        let src = self.src;
        let mut i = e;
        while i < limit && matches!(src[i], b' ' | b'\t') {
            i += 1;
        }
        let name = i;
        loop {
            while i < limit && (is_word(src[i]) || src[i] == b'@') {
                i += 1;
            }
            if i < limit && src[i] == b'.' && i > name {
                i += 1;
                continue;
            }
            break;
        }
        if i == name || src[i - 1] == b'.' {
            while i < limit && !matches!(src[i], b'(' | b' ' | b'\n' | b';') {
                i += 1;
            }
        } else if i < limit && matches!(src[i], b'?' | b'!') || (self.at(i) == b'=' && matches!(self.at(i + 1), b'(' | b' ' | b'\n' | b'\r' | b';') && self.at(i - 1) != b' ') {
            i += 1;
        }
        // `def x = 1` and `def x(a) = 1` have no `end`
        let mut j = i;
        let skip_space = |mut j: usize| {
            while j < limit && matches!(src[j], b' ' | b'\t') {
                j += 1;
            }
            j
        };
        j = skip_space(j);
        if self.at(j) == b'(' {
            let mut depth = 0;
            while j < limit {
                match src[j] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                j += 1;
                if depth == 0 {
                    break;
                }
            }
            j = skip_space(j);
        }
        let endless = j < limit && src[j] == b'=' && !matches!(self.at(j + 1), b'=' | b'~' | b'>');
        if !endless {
            self.open(Kind::Block, s, Close::End { loop_do: false });
        }
        self.leaf(Kind::Word, s, e);
        self.leaf(Kind::Space, e, name);
        self.leaf(Kind::Word, name, i);
        Ok((i, Prev::Ident))
    }

    fn symbol(&self, i: usize, limit: usize) -> Option<usize> {
        let rest = self.src.get(i..limit)?;
        let c = *rest.first()?;
        // Global variables made of symbols, like `:$"` and `:$-w`
        if let (b'$', Some(&n)) = (c, rest.get(1))
            && !is_word(n)
            && !n.is_ascii_whitespace()
        {
            let word = rest.get(2).is_some_and(|&w| is_word(w));
            return Some(i + if n == b'-' && word { 3 } else { 2 });
        }
        if (is_word(c) && !c.is_ascii_digit()) || c == b'@' || c == b'$' {
            let mut e = i + 1;
            while e < limit && (is_word(self.src[e]) || self.src[e] == b'@') {
                e += 1;
            }
            let suffix = match self.at(e) {
                b'?' | b'!' => self.at(e + 1) != b'=',
                b'=' => !matches!(self.at(e + 1), b'=' | b'~' | b'>'),
                _ => false,
            };
            e += (e < limit && suffix) as usize;
            return Some(e);
        }
        const OPS: [&[u8]; 24] = [
            b"[]=", b"[]", b"===", b"==", b"=~", b"<=>", b"<=", b"<<", b"<", b">=", b">>", b">", b"!=", b"!~", b"!", b"**", b"+@", b"-@",
            b"+", b"-", b"*", b"&", b"|", b"^",
        ];
        let op = OPS.iter().copied().chain([b"/".as_slice(), b"%", b"`", b"~"]).find(|o| rest.starts_with(o))?;
        // Not to be confused with an expression after the `:` of a ternary
        matches!(rest.get(op.len()), None | Some(b')' | b',' | b' ' | b'\n' | b']' | b'}' | b'\r')).then_some(i + op.len())
    }

    /// After an identifier, only accept a regex that closes on the same line, to avoid mistaking division for one.
    fn ruby_regex_closes(&self, body: usize, limit: usize, prev: Prev) -> bool {
        if prev == Prev::Start {
            return true;
        }
        let eol = self.line_end(body, limit);
        let mut i = body;
        while i < eol {
            match self.src[i] {
                b'\\' => i += 2,
                b'/' => return true,
                _ => i += 1,
            }
        }
        false
    }

    /// Where the contents start, and whether interpolation is disabled.
    fn percent_literal(&self, s: usize, limit: usize) -> Option<(usize, bool)> {
        let c = self.at(s + 1);
        let (at, raw) = match c {
            b'w' | b'i' | b'q' | b's' => (s + 2, true),
            b'W' | b'I' | b'Q' | b'r' | b'x' => (s + 2, false),
            _ => (s + 1, false),
        };
        let d = self.at(at);
        (at < limit && d.is_ascii_punctuation() && !(at == s + 1 && matches!(d, b'=' | b'>' | b')'))).then_some((at + 1, raw))
    }

    /// The character at `body - 1` is the delimiter. Brackets may nest.
    fn ruby_string(&mut self, start: usize, body: usize, limit: usize, open: u8, interpolate: bool) -> R<usize> {
        let close = closer(open);
        self.open(Kind::String, start, Close::Manual);
        let (mut i, mut text, mut depth) = (body, start, 0);
        while i < limit {
            let c = self.src[i];
            if c == b'\\' {
                i += 2;
            } else if c == close && depth == 0 {
                if text != start {
                    self.leaf(Kind::Text, text, i + 1);
                }
                self.close(i + 1);
                return Ok(i + 1);
            } else if interpolate && c == b'#' && self.at(i + 1) == b'{' {
                self.leaf(Kind::Text, text, i);
                i = self.ruby_interpolation(i, limit)?;
                text = i;
            } else {
                if open != close {
                    depth += (c == open) as i32 - (c == close) as i32;
                }
                i += 1;
            }
        }
        err(start, format!("unterminated string or regex: add `{}`", close as char))
    }

    fn ruby_interpolation(&mut self, start: usize, limit: usize) -> R<usize> {
        let outer = std::mem::take(&mut self.ruby);
        let e = self.interpolation(start, 2, |p, at| p.ruby(at, limit, true))?;
        // The text of a heredoc started inside the expression also begins on the line after the whole string
        let inner = std::mem::replace(&mut self.ruby, outer);
        self.ruby.heredocs.extend(inner.heredocs);
        Ok(e)
    }

    fn heredoc_start(&self, s: usize, limit: usize, argument: bool) -> Option<(Heredoc, usize)> {
        let mut i = s + 2;
        let indented = matches!(self.at(i), b'~' | b'-');
        i += indented as usize;
        let q = self.at(i);
        let quoted = matches!(q, b'"' | b'\'' | b'`');
        let id = i + quoted as usize;
        let mut e = id;
        if quoted {
            while e < limit && !matches!(self.src[e], b'\n') && self.src[e] != q {
                e += 1;
            }
        } else {
            while e < limit && is_word(self.src[e]) {
                e += 1;
            }
        }
        let first = self.at(id);
        let upper = first.is_ascii_uppercase() || first == b'_';
        let valid = e > id && e <= limit && if quoted { self.at(e) == q } else { !first.is_ascii_digit() && (indented || upper) };
        // After an identifier, make sure the closing line exists, to tell this from an operator as in `text <<"x"`
        let confirmed = argument
            && valid
            && (self.ruby.prev == Prev::Start
                || self.src[e..limit].split(|&b| b == b'\n').skip(1).any(|l| l.trim_ascii() == &self.src[id..e]));
        confirmed.then_some((Heredoc { start: s, id: (id, e), raw: q == b'\'', indented }, e + quoted as usize))
    }

    fn ruby_heredoc_bodies(&mut self, mut at: usize, limit: usize) -> R<usize> {
        for h in std::mem::take(&mut self.ruby.heredocs) {
            at = self.ruby_heredoc(h, at, limit)?;
        }
        Ok(at)
    }

    fn ruby_heredoc(&mut self, h: Heredoc, start: usize, limit: usize) -> R<usize> {
        let id = &self.src[h.id.0..h.id.1];
        self.open(Kind::String, start, Close::Manual);
        let (mut i, mut text, mut line) = (start, start, true);
        while i < limit {
            if std::mem::replace(&mut line, false) {
                let eol = self.line_end(i, limit);
                let mut l = &self.src[i..eol];
                l = l.strip_suffix(b"\r").unwrap_or(l);
                if h.indented {
                    l = l.trim_ascii_start();
                }
                if l == id {
                    if text != start {
                        self.leaf(Kind::Text, text, eol);
                    }
                    self.close(eol);
                    // The newline after the closing line belongs outside, but becomes a leaf here to keep track of line starts
                    self.leaf(Kind::Newline, eol, (eol + 1).min(limit));
                    return Ok((eol + 1).min(limit));
                }
            }
            match self.src[i] {
                b'\n' => (line, i) = (true, i + 1),
                b'\\' if !h.raw && self.at(i + 1) != b'\n' => i += 2,
                b'#' if !h.raw && self.at(i + 1) == b'{' => {
                    self.leaf(Kind::Text, text, i);
                    i = self.ruby_interpolation(i, limit)?;
                    text = i;
                }
                _ => i += 1,
            }
        }
        err(h.start, format!("unterminated heredoc: add a line with `{}`", String::from_utf8_lossy(id)))
    }
}
