//! Parses the notation that grammars are written in: the EBNF of the XML specification, with these readings and additions.
//!
//! - The first alternative that matches wins, and repetition takes as much as it can.
//! - `A - B` matches `A` where `B` does not match. This also serves to look ahead.
//! - `<x: A>` remembers what `A` matched, and `<x>` matches the same text again.
//! - `"text"i` ignores case, and `End` matches the end of the file.

#[derive(Clone)]
pub enum Ast {
    /// True to ignore case
    Text(Vec<u8>, bool),
    /// One byte. Characters outside ASCII are several, all of them from 0x80 up
    Class(Box<[bool; 256]>),
    Name(String),
    Sequence(Vec<Ast>),
    Choice(Vec<Ast>),
    Repeat { of: Box<Ast>, required: bool, many: bool },
    Except(Box<Ast>, Box<Ast>),
    Remember(String, Box<Ast>),
    Again(String),
    End,
    /// Right after a space or a line break
    Spaced,
}

#[derive(Clone)]
pub struct Rule {
    pub name: String,
    pub body: Ast,
}

struct Parser<'s> {
    src: &'s str,
    at: usize,
}

type R<T> = Result<T, String>;

pub fn parse(src: &str) -> R<Vec<Rule>> {
    let mut p = Parser { src, at: 0 };
    let mut out = Vec::new();
    p.space()?;
    while p.at < src.len() {
        let name = p.name().ok_or_else(|| p.fail("expected the name of a rule"))?;
        p.space()?;
        if !p.eat("::=") {
            return Err(p.fail("expected `::=`"));
        }
        p.space()?;
        out.push(Rule { name, body: p.choice()? });
    }
    Ok(out)
}

impl Parser<'_> {
    fn fail(&self, message: &str) -> String {
        format!("line {}: {message}", self.src[..self.at].matches('\n').count() + 1)
    }

    fn rest(&self) -> &str {
        &self.src[self.at..]
    }

    fn eat(&mut self, text: &str) -> bool {
        let found = self.rest().starts_with(text);
        self.at += if found { text.len() } else { 0 };
        found
    }

    /// Spaces and comments
    fn space(&mut self) -> R<()> {
        loop {
            self.at += self.rest().len() - self.rest().trim_start().len();
            if !self.rest().starts_with("/*") {
                return Ok(());
            }
            self.at += self.rest().find("*/").ok_or_else(|| self.fail("unterminated comment"))? + 2;
        }
    }

    fn name(&mut self) -> Option<String> {
        let n = self.rest().bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
        let name = self.rest()[..n].to_string();
        self.at += n;
        (n > 0).then_some(name)
    }

    fn until(&mut self, end: &str) -> R<String> {
        let n = self.rest().find(end).ok_or_else(|| self.fail(&format!("expected `{end}`")))?;
        let text = self.rest()[..n].to_string();
        self.at += n + end.len();
        Ok(text)
    }

    fn choice(&mut self) -> R<Ast> {
        let mut all = vec![self.sequence()?];
        while self.eat("|") {
            self.space()?;
            all.push(self.sequence()?);
        }
        Ok(if all.len() == 1 { all.remove(0) } else { Ast::Choice(all) })
    }

    fn sequence(&mut self) -> R<Ast> {
        let mut all = Vec::new();
        while let Some(mut e) = self.repeated()? {
            while self.eat("-") {
                self.space()?;
                let not = self.repeated()?.ok_or_else(|| self.fail("expected something after `-`"))?;
                e = Ast::Except(Box::new(e), Box::new(not));
            }
            all.push(e);
        }
        match all.len() {
            0 => Err(self.fail("expected an expression")),
            1 => Ok(all.remove(0)),
            _ => Ok(Ast::Sequence(all)),
        }
    }

    fn repeated(&mut self) -> R<Option<Ast>> {
        let Some(e) = self.primary()? else { return Ok(None) };
        let (required, many) = match self.rest().bytes().next() {
            Some(b'?') => (false, false),
            Some(b'*') => (false, true),
            Some(b'+') => (true, true),
            _ => {
                self.space()?;
                return Ok(Some(e));
            }
        };
        self.at += 1;
        self.space()?;
        Ok(Some(Ast::Repeat { of: Box::new(e), required, many }))
    }

    fn primary(&mut self) -> R<Option<Ast>> {
        for quote in ["\"", "'"] {
            if self.eat(quote) {
                let text = self.until(quote)?.into_bytes();
                return Ok(Some(Ast::Text(text, self.eat("i"))));
            }
        }
        if self.eat("[") {
            let text = self.until("]")?;
            return Ok(Some(Ast::Class(Box::new(class(text.as_bytes()).map_err(|e| self.fail(&e))?))));
        }
        if self.eat("#") {
            let text = format!("#{}", self.name().unwrap_or_default());
            return Ok(Some(Ast::Class(Box::new(class(text.as_bytes()).map_err(|e| self.fail(&e))?))));
        }
        if self.eat("(") {
            self.space()?;
            let e = self.choice()?;
            return if self.eat(")") { Ok(Some(e)) } else { Err(self.fail("expected `)`")) };
        }
        if self.eat("<") {
            let name = self.name().ok_or_else(|| self.fail("expected a name after `<`"))?;
            if self.eat(">") {
                return Ok(Some(Ast::Again(name)));
            }
            if !self.eat(":") {
                return Err(self.fail("expected `:` or `>`"));
            }
            self.space()?;
            let e = self.choice()?;
            return if self.eat(">") { Ok(Some(Ast::Remember(name, Box::new(e)))) } else { Err(self.fail("expected `>`")) };
        }
        let start = self.at;
        let Some(name) = self.name() else { return Ok(None) };
        // The next rule starts here
        if self.rest().trim_start().starts_with("::=") {
            self.at = start;
            return Ok(None);
        }
        Ok(Some(match &*name {
            "End" => Ast::End,
            "Spaced" => Ast::Spaced,
            _ => Ast::Name(name),
        }))
    }
}

/// `a-z#x80-#xFF`, `^"` or `#xA`
fn class(mut s: &[u8]) -> R<[bool; 256]> {
    fn next(s: &mut &[u8]) -> R<u8> {
        if let Some(hex) = s.strip_prefix(b"#x") {
            let n = hex.iter().take(2).take_while(|c| c.is_ascii_hexdigit()).count();
            let value = u8::from_str_radix(std::str::from_utf8(&hex[..n]).unwrap(), 16);
            *s = &hex[n..];
            return value.map_err(|_| "expected a hexadecimal number after `#x`".into());
        }
        let c = s[0];
        *s = &s[1..];
        if c < 0x80 { Ok(c) } else { Err("write bytes outside ASCII as `#xNN`".into()) }
    }
    let not = s.first() == Some(&b'^');
    s = &s[not as usize..];
    let mut out = [false; 256];
    while !s.is_empty() {
        let from = next(&mut s)?;
        let mut to = from;
        if s.len() > 1 && s[0] == b'-' {
            s = &s[1..];
            to = next(&mut s)?;
        }
        out[from as usize..=to as usize].fill(true);
    }
    Ok(if not { out.map(|b| !b) } else { out })
}
