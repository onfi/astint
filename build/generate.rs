//! Turns grammars into the Rust structures that `src/lex/grammar.rs` runs.

use crate::ebnf::{self, Ast, Rule};
use crate::lr;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

/// Rules whose name is a kind of node in the tree. The others are only parts.
const KINDS: &[(&str, &str)] = &[
    ("file", "Root"),
    ("group", "Group"),
    ("block", "Block"),
    ("string", "String"),
    ("char", "String"),
    ("interpolation", "Interpolation"),
    ("element", "Element"),
    ("tag", "Tag"),
    ("comment", "Comment"),
    ("word", "Word"),
    ("number", "Number"),
    ("punct", "Punct"),
    ("space", "Space"),
    ("newline", "Newline"),
    ("text", "Text"),
    ("raw", "Raw"),
];

/// Rules that say something about the language instead of its syntax.
const SETTINGS: &[&str] = &["skip", "terminated", "files", "extends", "preprocessor", "only_if", "otherwise", "alternatives", "quiet_if"];

/// Names for what the layout of a full grammar says: the end of a line, and where blocks start and end.
/// `src/lex/strict.rs` has the same numbers for them, from `u16::MAX` down.
const LAYOUT: &[&str] = &["Dedent", "Indent", "Newline"];

struct Grammar<'a> {
    rules: Vec<&'a Rule>,
    index: HashMap<&'a str, usize>,
    slots: Vec<&'a str>,
    /// Everything between quotes in a strict grammar, sorted. Empty for the others
    texts: Vec<Vec<u8>>,
    /// Whether this is about the inside of a token in a strict grammar
    token: bool,
}

/// What the build writes.
pub struct Code {
    /// For `src/lex/grammar.rs`
    pub grammars: String,
    /// A type per rule, for `src/syntax.rs`
    pub types: String,
}

/// `sources` holds the name and the text of each grammar. `common` is part of all but the strict ones,
/// which are those in `spec/`.
pub fn generate(sources: &[(String, String)]) -> Result<Code, String> {
    let mut parsed: HashMap<&str, Vec<Rule>> = HashMap::new();
    for (name, text) in sources {
        parsed.insert(name, ebnf::parse(text).map_err(|e| format!("languages/{name}.ebnf: {e}"))?);
    }
    let names: Vec<&str> = sources.iter().map(|s| s.0.as_str()).filter(|n| *n != "common").collect();
    let mut out = String::new();
    let mut table = String::new();
    let mut types = String::new();
    for name in &names {
        let fail = |e: String| format!("languages/{name}.ebnf: {e}");
        // From the most general to the language itself. Later rules replace earlier ones
        let mut chain = vec![*name];
        while let Some(base) = setting(&parsed[chain[chain.len() - 1]], "extends").first() {
            let base = names.iter().find(|n| *n == base).ok_or_else(|| fail(format!("there is no language `{base}`")))?;
            chain.push(base);
        }
        // A grammar that follows a specification has its own idea of everything
        let strict = name.starts_with("spec/");
        let plain_name = name.trim_start_matches("spec/");
        let id = name.replace('/', "_").to_uppercase();
        if !strict {
            chain.push("common");
        }
        let mut all: Vec<&Rule> = Vec::new();
        for r in chain.iter().rev().flat_map(|n| &parsed[n]) {
            match all.iter_mut().find(|a| a.name == r.name) {
                Some(a) => *a = r,
                None => all.push(r),
            }
        }
        let find = |n: &str| all.iter().find(|r| r.name == n).copied();
        // Only what `file` leads to
        let mut used: Vec<&Rule> = vec![find("file").ok_or_else(|| fail("there is no rule `file`".into()))?];
        let mut seen = HashSet::from(["file"]);
        for n in ["skip", "terminated"].into_iter().filter(|_| strict) {
            used.extend(find(n));
            seen.insert(n);
        }
        let mut i = 0;
        while i < used.len() {
            let mut names = Vec::new();
            mentioned(&used[i].body, &mut names);
            names.retain(|n| !strict || !LAYOUT.contains(n));
            for n in names.into_iter().filter(|n| seen.insert(n)) {
                used.push(find(n).ok_or_else(|| fail(format!("`{}` uses `{n}`, which does not exist", used[i].name)))?);
            }
            i += 1;
        }
        if let Some(r) = parsed[name].iter().find(|r| !seen.contains(r.name.as_str()) && !SETTINGS.contains(&r.name.as_str())) {
            return Err(fail(format!("`{}` is never used", r.name)));
        }
        let mut g = Grammar { index: used.iter().enumerate().map(|(i, r)| (r.name.as_str(), i)).collect(), rules: used, slots: vec![], texts: vec![], token: false };
        if strict {
            let mut texts = Vec::new();
            g.rules.iter().filter(|r| r.name != "skip").for_each(|r| if is_syntax(&r.name) { self::texts(&r.body, &mut texts) } else { symbols(&r.body, &mut texts) });
            g.texts = texts.into_iter().map(String::into_bytes).collect();
            g.texts.sort();
            g.texts.dedup();
            if g.texts.len() > 255 {
                return Err(fail("more than 255 pieces of text".into()));
            }
        }
        let _ = writeln!(out, "static {id}: [Rule; {}] = [", g.rules.len());
        for r in g.rules.clone() {
            let syntax = strict && is_syntax(&r.name);
            if syntax {
                plain(&r.body).map_err(|e| fail(format!("`{}`: {e}", r.name)))?;
            }
            let kind = KINDS.iter().find(|k| k.0 == r.name).map_or("None".into(), |k| format!("Some(Kind::{})", k.1));
            g.token = strict && !syntax;
            // Syntax is in the tables
            let body = if syntax { Ok("Expr::End".into()) } else { g.expression(&r.body) }.map_err(|e| fail(format!("`{}`: {e}", r.name)))?;
            let _ = writeln!(out, "    Rule {{ name: {:?}, kind: {kind}, sure: {}, body: {body} }},", r.name, !matches!(r.name.as_str(), "file" | "char" | "tag"));
        }
        let _ = writeln!(out, "];");
        if strict {
            types += &structures(plain_name, &g);
        }
        if strict {
            let mut used = Vec::new();
            g.rules.iter().filter(|r| is_syntax(&r.name)).for_each(|r| mentioned(&r.body, &mut used));
            let tokens: Vec<usize> = (0..g.rules.len()).filter(|&i| !is_syntax(&g.rules[i].name) && used.contains(&g.rules[i].name.as_str())).collect();
            let rules: Vec<(usize, &str, &Ast)> = g.rules.iter().enumerate().filter(|(_, r)| is_syntax(&r.name)).map(|(i, r)| (i, r.name.as_str(), &r.body)).collect();
            let layout: Vec<&str> = LAYOUT.iter().copied().filter(|n| used.contains(n)).collect();
            let first = g.texts.len();
            let numbers: Vec<usize> = LAYOUT.iter().enumerate().filter(|(_, n)| used.contains(n)).map(|(i, _)| u16::MAX as usize - i).collect();
            let terminal = |a: &Ast| match a {
                Ast::Text(t, _) => g.texts.binary_search(t).ok(),
                Ast::Name(n) => layout.iter().position(|l| l == n).map(|i| tokens.len() + i).or_else(|| tokens.iter().position(|&t| g.rules[t].name == *n)).map(|i| first + i),
                Ast::End => Some(first + tokens.len() + layout.len()),
                _ => None,
            };
            out += &lr::build(&id, &rules, &[&tokens[..], &numbers].concat(), first, &terminal).map_err(fail)?;
        }
        let position = |n: &str| if strict { g.index.get(n) } else { None };
        let own = &parsed[name];
        let inherited = |rule: &str| chain.iter().map(|n| setting(&parsed[n], rule)).find(|s| !s.is_empty()).unwrap_or_default();
        let numbers = |rule: &str| -> Result<Vec<usize>, String> { setting(own, rule).iter().map(|n| names.iter().position(|x| x == n).ok_or_else(|| fail(format!("there is no language `{n}`")))).collect() };
        let bytes = |l: Vec<String>| l.iter().map(|s| format!("b\"{}\"", s.as_bytes().escape_ascii())).map(|s| format!("{s} as &[u8]")).collect::<Vec<_>>().join(", ");
        let _ = writeln!(
            table,
            "    Language {{ name: {plain_name:?}, full: {:?}, files: &{:?}, rules: &{}, preprocessor: {}, only_if: &[{}], otherwise: {:?}, alternatives: &{:?}, quiet_if: &[{}], skip: {:?}, terminated: {:?}, texts: &[{}], text_from: &{:?}, tables: {} }},",
            names.iter().position(|n| n.strip_prefix("spec/") == Some(name)),
            setting(own, "files"),
            id,
            !inherited("preprocessor").is_empty(),
            bytes(setting(own, "only_if")),
            numbers("otherwise")?.first(),
            numbers("alternatives")?,
            bytes(inherited("quiet_if")),
            position("skip"),
            position("terminated"),
            g.texts.iter().map(|s| format!("b\"{}\" as &[u8]", s.escape_ascii())).collect::<Vec<_>>().join(", "),
            if g.texts.is_empty() { vec![] } else { by_first(&g.texts) },
            if strict { format!("Some(&{id}_TABLES)") } else { "None".into() },
        );
    }
    let _ = writeln!(out, "pub static LANGUAGES: [Language; {}] = [\n{table}];", names.len());
    Ok(Code { grammars: out, types })
}

/// Where the texts with each first byte start.
fn by_first(sorted: &[Vec<u8>]) -> Vec<usize> {
    (0..257).map(|b| sorted.partition_point(|t| (t[0] as usize) < b)).collect()
}

/// Rules in CamelCase, and the whole file. The others are tokens.
fn is_syntax(name: &str) -> bool {
    name == "file" || name.starts_with(|c: char| c.is_ascii_uppercase())
}

/// Bytes and look-ahead belong into tokens.
fn plain(a: &Ast) -> Result<(), String> {
    match a {
        Ast::Text(..) | Ast::Name(_) | Ast::End => Ok(()),
        Ast::Sequence(all) | Ast::Choice(all) => all.iter().try_for_each(plain),
        Ast::Repeat { of, .. } => plain(of),
        _ => Err("only tokens, in lower case, can use `[…]`, `-` and `<…>`".into()),
    }
}

fn texts(a: &Ast, out: &mut Vec<String>) {
    match a {
        Ast::Text(t, _) => out.push(String::from_utf8_lossy(t).into_owned()),
        Ast::Sequence(all) | Ast::Choice(all) => all.iter().for_each(|a| texts(a, out)),
        Ast::Repeat { of, .. } => texts(of, out),
        _ => {}
    }
}

/// The operators among the texts.
fn symbols(a: &Ast, out: &mut Vec<String>) {
    let mut all = Vec::new();
    texts(a, &mut all);
    out.extend(all.into_iter().filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_punctuation())));
}

/// How often each rule can appear directly in another: 2 stands for any number.
fn counts<'a>(a: &'a Ast, out: &mut Vec<(&'a str, u32)>) {
    let mut add = |more: Vec<(&'a str, u32)>, join: fn(u32, u32) -> u32| {
        for (n, c) in more {
            match out.iter_mut().find(|o| o.0 == n) {
                Some(o) => o.1 = join(o.1, c),
                None => out.push((n, c)),
            }
        }
    };
    match a {
        Ast::Name(n) => add(vec![(n, 1)], |a, b| a + b),
        Ast::Sequence(all) => all.iter().for_each(|a| {
            let mut one = vec![];
            counts(a, &mut one);
            add(one, |a, b| a + b);
        }),
        Ast::Choice(all) => {
            let mut most: Vec<(&str, u32)> = vec![];
            for a in all {
                let mut one = vec![];
                counts(a, &mut one);
                for (n, c) in one {
                    match most.iter_mut().find(|o| o.0 == n) {
                        Some(o) => o.1 = o.1.max(c),
                        None => most.push((n, c)),
                    }
                }
            }
            add(most, |a, b| a + b);
        }
        Ast::Repeat { of, many, .. } => {
            let mut one = vec![];
            counts(of, &mut one);
            one.iter_mut().filter(|_| *many).for_each(|o| o.1 = 2);
            add(one, |a, b| a + b);
        }
        _ => {}
    }
}

/// A type for each rule, with a method for each rule it is made of. The names are those of the grammar.
fn structures(language: &str, g: &Grammar) -> String {
    let camel = |n: &str| n.split('_').map(|w| w[..1].to_uppercase() + &w[1..]).collect::<String>();
    let snake = |n: &str| {
        let mut out = String::new();
        for (i, c) in n.char_indices() {
            if c.is_ascii_uppercase() && i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        }
        if ["type", "struct", "enum", "fn", "impl", "loop", "match", "static", "super", "trait", "use", "where", "break", "const", "continue", "else", "for", "if", "in", "let", "mod", "move", "mut", "pub", "ref", "return", "while", "async", "await", "dyn"].contains(&out.as_str()) { out + "_" } else { out }
    };
    let mut out = format!("/// The rules of `languages/spec/{language}.ebnf`.\npub mod {language} {{\n    use super::Node;\n");
    for (i, r) in g.rules.iter().enumerate().filter(|(_, r)| !matches!(r.name.as_str(), "skip" | "terminated")) {
        let mut inside = vec![];
        if is_syntax(&r.name) {
            counts(&r.body, &mut inside);
            inside.retain(|(n, _)| !LAYOUT.contains(n));
        }
        let _ = writeln!(out, "    node!({}, {i}, {:?}, {{", camel(&r.name), r.name);
        for (n, c) in inside {
            let _ = writeln!(out, "        {} {}: {},", if c > 1 { "many" } else { "one" }, snake(n), camel(n));
        }
        out += "    });\n";
    }
    out + "}\n"
}

fn setting(rules: &[Rule], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    rules.iter().filter(|r| r.name == name).for_each(|r| texts(&r.body, &mut out));
    out
}

fn mentioned<'a>(a: &'a Ast, out: &mut Vec<&'a str>) {
    match a {
        Ast::Name(n) => out.push(n),
        Ast::Sequence(all) | Ast::Choice(all) => all.iter().for_each(|a| mentioned(a, out)),
        Ast::Repeat { of, .. } | Ast::Remember(_, of) => mentioned(of, out),
        Ast::Except(a, b) => {
            mentioned(a, out);
            mentioned(b, out);
        }
        _ => {}
    }
}

impl<'a> Grammar<'a> {
    fn expression(&mut self, a: &'a Ast) -> Result<String, String> {
        Ok(match a {
            Ast::Text(t, any) => format!("Expr::Text(b\"{}\", {any})", t.escape_ascii()),
            Ast::Class(c) => format!("Expr::Class(&{})", bits(c)),
            Ast::Name(n) => format!("Expr::Rule({})", self.index[n.as_str()]),
            Ast::Sequence(all) => format!("Expr::Sequence(&[{}])", self.list(all)?),
            Ast::Choice(all) if self.token && all.len() < 256 && all.iter().all(|a| matches!(a, Ast::Text(t, false) if !t.is_empty())) => {
                let mut texts: Vec<Vec<u8>> = all.iter().map(|a| if let Ast::Text(t, _) = a { t.clone() } else { unreachable!() }).collect();
                // The order only matters among those that start alike
                texts.sort_by_key(|t| t[0]);
                format!("Expr::Texts(&{:?}, &[{}])", by_first(&texts), texts.iter().map(|t| format!("b\"{}\"", t.escape_ascii())).collect::<Vec<_>>().join(", "))
            }
            Ast::Choice(all) => {
                let mut out = String::new();
                for a in all {
                    // Knowing how an alternative can start saves trying most of them
                    let starts = self.first(a, &mut vec![]).map_or("None".into(), |c| format!("Some(&{})", bits(&c)));
                    let _ = write!(out, "({starts}, {}), ", self.expression(a)?);
                }
                format!("Expr::Choice(&[{out}])")
            }
            Ast::Repeat { of, required, many } => format!("Expr::Repeat {{ of: &{}, required: {required}, many: {many}, plain: {} }}", self.expression(of)?, if *many && self.token { format!("Some(&{})", bits(&self.plain(of, 0))) } else { "None".into() }),
            Ast::Except(a, b) => format!("Expr::Except(&{}, &{})", self.expression(a)?, self.expression(b)?),
            Ast::Remember(n, a) => {
                if !self.slots.contains(&n.as_str()) {
                    self.slots.push(n);
                }
                let slot = self.slots.iter().position(|s| s == n).unwrap();
                format!("Expr::Remember({slot}, &{})", self.expression(a)?)
            }
            Ast::Again(n) => format!("Expr::Again({})", self.slots.iter().position(|s| s == n).ok_or(format!("`<{n}>` is used before it is set"))?),
            Ast::End => "Expr::End".into(),
            Ast::Spaced if self.token => "Expr::Spaced".into(),
            Ast::Spaced => return Err("`Spaced` only works in tokens of a full grammar".into()),
        })
    }

    fn list(&mut self, all: &'a [Ast]) -> Result<String, String> {
        Ok(all.iter().map(|a| self.expression(a)).collect::<Result<Vec<_>, _>>()?.join(", "))
    }

    /// The bytes that are all of something, whatever follows them.
    fn plain(&self, a: &Ast, depth: usize) -> [bool; 256] {
        let none = [false; 256];
        match a {
            Ast::Class(c) => **c,
            Ast::Text(t, false) if t.len() == 1 => std::array::from_fn(|b| b == t[0] as usize),
            Ast::Name(n) if depth < 9 => self.plain(&self.rules[self.index[n.as_str()]].body, depth + 1),
            Ast::Except(a, b) => {
                let (a, b) = (self.plain(a, depth), self.first(b, &mut vec![]).unwrap_or([true; 256]));
                std::array::from_fn(|i| a[i] && !b[i])
            }
            Ast::Choice(all) => {
                let all: Vec<_> = all.iter().map(|a| (self.first(a, &mut vec![]), self.plain(a, depth))).collect();
                // The first alternative that can start with it has to be the one
                std::array::from_fn(|b| all.iter().find(|(first, _)| first.is_none_or(|f| f[b])).is_some_and(|(_, plain)| plain[b]))
            }
            _ => none,
        }
    }

    /// The bytes something can start with. None if it can be empty, or if that is hard to say.
    fn first(&self, a: &Ast, inside: &mut Vec<usize>) -> Option<[bool; 256]> {
        match a {
            Ast::Text(t, any) => {
                let c = *t.first()?;
                let mut b = [false; 256];
                b[c as usize] = true;
                b[c.to_ascii_lowercase() as usize] |= any;
                b[c.to_ascii_uppercase() as usize] |= any;
                Some(b)
            }
            Ast::Class(c) => Some(**c),
            Ast::Name(n) => {
                let i = self.index[n.as_str()];
                if inside.contains(&i) {
                    return None;
                }
                inside.push(i);
                let r = self.first(&self.rules[i].body, inside);
                inside.pop();
                r
            }
            Ast::Sequence(s) => self.first(&s[0], inside),
            Ast::Choice(c) => c.iter().map(|a| self.first(a, inside)).reduce(|a, b| {
                let (mut a, b) = (a?, b?);
                a.iter_mut().zip(b).for_each(|(a, b)| *a |= b);
                Some(a)
            })?,
            Ast::Repeat { of, required: true, .. } | Ast::Except(of, _) | Ast::Remember(_, of) => self.first(of, inside),
            Ast::Repeat { .. } | Ast::Again(_) | Ast::End | Ast::Spaced => None,
        }
    }
}

fn bits(c: &[bool; 256]) -> String {
    let words: Vec<String> = c.chunks(64).map(|w| format!("{:#x}", w.iter().enumerate().fold(0u64, |n, (i, &b)| n | (b as u64) << i))).collect();
    format!("[{}]", words.join(", "))
}
