//! Runs the rules on a syntax tree.

use crate::adapter::{RuleDef, Suppress};
use crate::tree::{Kind, Lang, Tree};
use regex::bytes::Regex;
use rustc_hash::FxHashMap;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Severity {
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fix {
    /// Command of the real tool, with `{files}` left in place
    pub command: String,
    /// Where to run it: the directory of the config
    pub dir: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub offset: usize,
    pub line: usize,
    pub column: usize,
    pub severity: Severity,
    /// Where it comes from, such as `eslint/no-debugger`
    pub rule: String,
    pub message: String,
    /// Set when the real tool can fix this without anyone thinking about it
    pub fix: Option<Arc<Fix>>,
    /// From a `[[rule]]` or `[[pair]]` in `.astint.toml`
    pub own: bool,
    /// The lines of the declaration this is about
    pub about: (usize, usize),
}

#[derive(Clone, Debug)]
enum Atom {
    Literal(Box<[u8]>),
    Kind(Kind),
    /// The opening bracket, and whether the group must be empty
    Group(u8, bool),
    Any,
}

#[derive(Debug)]
struct Pattern(Vec<Atom>);

#[derive(Debug)]
enum Check {
    Pattern(Vec<Pattern>),
    MaxLineLength { max: usize, tab: usize, ignore: Option<Regex>, skip: Vec<String> },
    TrailingSpace { comments: bool, blank: bool },
    FinalNewline { single: bool },
    Indent { tabs: bool },
    /// How many levels deeper the inside of a block is
    IndentSize { size: usize, tabs: bool, max_width: usize },
    Quotes { quote: u8, skip: Vec<u8> },
    ConflictMarker,
    PhpClosingTag,
}

#[derive(Debug)]
pub struct Active {
    pub tool: String,
    pub severity: Severity,
    pub def: Arc<RuleDef>,
    pub options: Map<String, Value>,
    /// From a `[[rule]]` in `.astint.toml`
    pub own: bool,
    fix: Option<Arc<Fix>>,
    check: Check,
}

/// Whether `langs` in a rule can contain this.
pub fn is_lang(name: &str) -> bool {
    use Lang::*;
    [Js, Ts, VueExpr, Java, Rust, Go, Python, Php, Ruby, Rbs, Html, Css, Vue, Json, Yaml, Toml, Groovy, Shell].into_iter().any(|l| lang_name(l) == name) || crate::lex::grammar::index(name).is_some()
}

pub fn lang_name(l: Lang) -> &'static str {
    match l {
        Lang::Js => "js",
        Lang::Ts => "ts",
        Lang::VueExpr => "vue-expr",
        Lang::Java => "java",
        Lang::Rust => "rust",
        Lang::Go => "go",
        Lang::Python => "python",
        Lang::Php => "php",
        Lang::Ruby => "ruby",
        Lang::Rbs => "rbs",
        Lang::Html => "html",
        Lang::Css => "css",
        Lang::Vue => "vue",
        Lang::Json => "json",
        Lang::Yaml => "yaml",
        Lang::Toml => "toml",
        Lang::Groovy => "groovy",
        Lang::Shell => "shell",
        Lang::Doc => "doc",
        Lang::Grammar(l) => crate::lex::grammar::LANGUAGES[l as usize].name,
    }
}

fn parse_pattern(s: &str) -> Result<Pattern, String> {
    let atoms: Vec<Atom> = s
        .split_whitespace()
        .map(|a| match a {
            "_" => Atom::Any,
            "$W" => Atom::Kind(Kind::Word),
            "$S" => Atom::Kind(Kind::String),
            "$N" => Atom::Kind(Kind::Number),
            "()" | "[]" | "{}" => Atom::Group(a.as_bytes()[0], true),
            "(_)" | "[_]" | "{_}" => Atom::Group(a.as_bytes()[0], false),
            _ => Atom::Literal(a.as_bytes().into()),
        })
        .collect();
    match atoms.first() {
        Some(Atom::Literal(_)) => Ok(Pattern(atoms)),
        _ => Err(format!("pattern `{s}` must start with a literal token")),
    }
}

impl Active {
    pub fn new(tool: &str, severity: Severity, def: Arc<RuleDef>, options: Map<String, Value>, dir: &Path) -> Result<Self, String> {
        let int = |k: &str| options.get(k).and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())).map(|v| v as usize);
        let flag = |k: &str| match options.get(k) {
            Some(Value::Bool(b)) => Some(*b),
            Some(Value::String(s)) => s.parse().ok(),
            _ => None,
        };
        let text = |k: &str| options.get(k).and_then(Value::as_str);
        let check = match def.check.as_deref() {
            None => Check::Pattern(def.patterns.iter().map(|p| parse_pattern(p)).collect::<Result<_, _>>()?),
            Some("max-line-length") => Check::MaxLineLength {
                max: int("max").ok_or("cannot read `max`")?,
                tab: int("tab").unwrap_or(1),
                ignore: match text("ignore").filter(|s| !s.is_empty()) {
                    Some(p) => Some(Regex::new(p).map_err(|_| format!("cannot read the regex `{p}`"))?),
                    None => None,
                },
                skip: ["url", "comment", "string", "template", "regex", "unbreakable"]
                    .into_iter()
                    .filter(|k| flag(&format!("skip_{k}")) == Some(true))
                    .map(String::from)
                    .collect(),
            },
            Some("trailing-space") => Check::TrailingSpace {
                comments: flag("comments").unwrap_or(false),
                blank: flag("blank").unwrap_or(true),
            },
            Some("final-newline") => Check::FinalNewline { single: flag("single").unwrap_or(false) },
            Some("indent") => Check::Indent { tabs: flag("tabs").ok_or("cannot read `tabs`")? },
            Some("indent-size") => {
                let tabs = flag("tabs").unwrap_or(false);
                let spaces = text("size").filter(|s| !s.is_empty() && s.bytes().all(|b| b == b' ')).map(str::len);
                let size = if tabs { 1 } else { spaces.or(int("size")).filter(|&n| n > 0).ok_or("cannot read `size`")? };
                Check::IndentSize { size, tabs, max_width: int("max_width").unwrap_or(usize::MAX) }
            }
            Some("quotes") => Check::Quotes {
                quote: match options.get("style") {
                    Some(Value::Bool(true)) => b'\'',
                    Some(Value::Bool(false)) => b'"',
                    Some(Value::String(s)) if s == "single" => b'\'',
                    Some(Value::String(s)) if s == "double" => b'"',
                    _ => return Err("cannot read the quote style".into()),
                },
                skip: text("skip").unwrap_or("").into(),
            },
            Some("conflict-marker") => Check::ConflictMarker,
            Some("php-closing-tag") => Check::PhpClosingTag,
            Some(other) => return Err(format!("there is no check named `{other}`")),
        };
        let fix = def.fix.as_ref().map(|c| Arc::new(Fix { command: c.clone(), dir: dir.into() }));
        Ok(Active { tool: tool.into(), severity, def, options, own: false, fix, check })
    }

    /// Whether this is about layout, which a formatter decides if there is one.
    pub fn is_layout(&self) -> bool {
        !matches!(self.check, Check::Pattern(_) | Check::ConflictMarker | Check::PhpClosingTag)
    }

    /// Some tools use 0 for "no limit".
    pub fn is_noop(&self) -> bool {
        matches!(self.check, Check::MaxLineLength { max: 0, .. })
    }
}

/// The rules for one file, with a table from the first token to the rules.
#[derive(Debug, Default)]
pub struct RuleSet {
    pub rules: Vec<Active>,
    pub suppress: FxHashMap<String, Arc<Suppress>>,
    dispatch: FxHashMap<Box<[u8]>, Vec<(u32, u32)>>,
}

struct Hit {
    rule: usize,
    offset: usize,
    node: usize,
    message: Option<String>,
}

impl RuleSet {
    pub fn new(rules: Vec<Active>, suppress: FxHashMap<String, Arc<Suppress>>) -> Self {
        let mut dispatch: FxHashMap<Box<[u8]>, Vec<(u32, u32)>> = FxHashMap::default();
        for (r, a) in rules.iter().enumerate() {
            if let Check::Pattern(ps) = &a.check {
                for (p, pat) in ps.iter().enumerate() {
                    if let Some(Atom::Literal(l)) = pat.0.first() {
                        dispatch.entry(l.clone()).or_default().push((r as u32, p as u32));
                    }
                }
            }
        }
        RuleSet { rules, suppress, dispatch }
    }

    pub fn run(&self, tree: &Tree) -> Vec<Diagnostic> {
        if tree.src.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        if !self.dispatch.is_empty() {
            self.run_patterns(tree, &mut hits);
        }
        self.run_lines(tree, &mut hits);
        if hits.is_empty() {
            return Vec::new();
        }
        self.report(tree, hits)
    }

    fn run_patterns(&self, tree: &Tree, hits: &mut Vec<Hit>) {
        let mut first = [false; 256];
        for k in self.dispatch.keys() {
            first[k[0] as usize] = true;
        }
        for (i, n) in tree.nodes.iter().enumerate() {
            if !matches!(n.kind, Kind::Word | Kind::Punct) || !first[tree.src[n.start as usize] as usize] {
                continue;
            }
            let Some(candidates) = self.dispatch.get(tree.text(i)) else { continue };
            for &(r, p) in candidates {
                let a = &self.rules[r as usize];
                let Check::Pattern(ps) = &a.check else { unreachable!() };
                if let Some(last) = applies(tree, a, i, &ps[p as usize]) {
                    let node = if a.def.report_last { last } else { i };
                    hits.push(Hit { rule: r as usize, offset: tree.nodes[node].start as usize, node, message: None });
                }
            }
        }
    }

    fn run_lines(&self, tree: &Tree, hits: &mut Vec<Hit>) {
        let src = tree.src;
        let mut per_line = Vec::new();
        for (r, a) in self.rules.iter().enumerate() {
            let mut hit = |offset: usize, node: usize, message| hits.push(Hit { rule: r, offset, node, message });
            match &a.check {
                Check::Pattern(_) => {}
                Check::FinalNewline { single } => {
                    let Some(last) = tree.leaves().last().filter(|&l| tree.nodes[l].lang != Lang::Html || tree.nodes[0].lang == Lang::Html) else { continue };
                    if src.last().is_some_and(|&b| b != b'\n') {
                        hit(src.len(), last, None);
                    } else if *single {
                        let body = src.trim_ascii_end().len();
                        if body > 0 && src[body..].iter().filter(|&&b| b == b'\n').count() > 1 {
                            hit(src.len(), last, Some("remove the extra blank lines at the end of the file".into()));
                        }
                    }
                }
                Check::Quotes { quote, skip } => {
                    let other = if *quote == b'"' { b'\'' } else { b'"' };
                    for (i, n) in tree.nodes.iter().enumerate() {
                        let t = tree.text(i);
                        // With escapes involved, which quote is right is up to the tool
                        if n.kind == Kind::String
                            && t[0] == other
                            && tree.is_leaf(i)
                            && in_langs(a, n.lang)
                            && !t[1..t.len() - 1].iter().any(|b| matches!(b, b'"' | b'\'' | b'\\' | b'\n') || skip.contains(b))
                        {
                            hit(n.start as usize, i, None);
                        }
                    }
                }
                Check::PhpClosingTag => {
                    let delims: Vec<usize> = (0..tree.nodes.len()).filter(|&i| tree.nodes[i].kind == Kind::Delim).collect();
                    if let [first, last] = delims[..]
                        && tree.nodes[first].start == 0
                        && src[tree.nodes[last].end as usize..].trim_ascii().is_empty()
                    {
                        hit(tree.nodes[last].start as usize, last, None);
                    }
                }
                Check::ConflictMarker => {
                    if let Some(o) = conflict_marker(src) {
                        hit(o, 0, None);
                    }
                }
                Check::IndentSize { size, tabs, max_width } => check_indent_size(tree, a, (*size, *tabs, *max_width), &mut hit),
                Check::MaxLineLength { .. } | Check::TrailingSpace { .. } | Check::Indent { .. } => per_line.push(r),
            }
        }
        if per_line.is_empty() {
            return;
        }
        let mut indent_reported = vec![false; self.rules.len()];
        let mut leaves = tree.leaves().skip_while(|&l| tree.nodes[l].start == tree.nodes[l].end).peekable();
        let mut leaf = match leaves.next() {
            Some(l) => l,
            None => return,
        };
        let mut line_leaves = Vec::new();
        for (start, end) in lines(src) {
            while tree.nodes[leaf].end as usize <= start {
                match leaves.next() {
                    Some(l) => leaf = l,
                    None => return,
                }
            }
            line_leaves.clear();
            line_leaves.push(leaf);
            while (tree.nodes[leaf].end as usize) < end {
                match leaves.next() {
                    Some(l) => leaf = l,
                    None => break,
                }
                line_leaves.push(leaf);
            }
            let line = &src[start..end];
            let (head, tail) = (line_leaves[0], *line_leaves.last().unwrap());
            for &r in &per_line {
                let a = &self.rules[r];
                if !in_langs(a, tree.nodes[head].lang) {
                    continue;
                }
                match &a.check {
                    Check::MaxLineLength { max, tab, ignore, skip } => {
                        if line.len() <= *max && !line.contains(&b'\t') {
                            continue;
                        }
                        let tab = (*tab).max(1);
                        // A tab advances to the next tab stop
                        let width = line.iter().filter(|&&b| b & 0xc0 != 0x80).fold(0, |w, &b| if b == b'\t' { w / tab * tab + tab } else { w + 1 });
                        let skipped = |k: &String| match k.as_str() {
                            "url" => memchr::memmem::find(line, b"://").is_some(),
                            "unbreakable" => line.trim_ascii().split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty()).count() <= 2,
                            "comment" => line_leaves.iter().any(|&l| tree.nodes[l].kind == Kind::Comment),
                            "regex" => line_leaves.iter().any(|&l| tree.nodes[l].kind == Kind::Regex),
                            _ => line_leaves.iter().any(|&l| in_string(tree, l)),
                        };
                        if width > *max && !skip.iter().any(skipped) && !ignore.as_ref().is_some_and(|re| re.is_match(line)) {
                            let m = format!("shorten this line to {max} characters (it has {width})");
                            hits.push(Hit { rule: r, offset: start, node: head, message: Some(m) });
                        }
                    }
                    Check::TrailingSpace { comments, blank } => {
                        if !matches!(line.last(), Some(b' ' | b'\t')) || (!blank && line.trim_ascii().is_empty()) || in_macro(tree, a, tail) {
                            continue;
                        }
                        let ok = match tree.nodes[tail].kind {
                            Kind::Space => !in_string(tree, tail),
                            Kind::Comment => *comments,
                            _ => false,
                        };
                        if ok {
                            let offset = start + line.trim_ascii_end().len();
                            hits.push(Hit { rule: r, offset, node: tail, message: None });
                        }
                    }
                    Check::Indent { tabs } => {
                        let n = &tree.nodes[head];
                        if indent_reported[r] || n.kind != Kind::Space || n.start as usize != start || line.trim_ascii().is_empty() {
                            continue;
                        }
                        let ws = tree.text(head);
                        let bad = if *tabs { ws[0] == b' ' } else { ws.contains(&b'\t') };
                        let comment = line_leaves.get(1).is_some_and(|&l| tree.nodes[l].kind == Kind::Comment);
                        if bad && !comment && !in_string(tree, head) && !in_macro(tree, a, head) {
                            indent_reported[r] = true;
                            let m = format!("indent with {} (first occurrence only)", if *tabs { "tabs" } else { "spaces" });
                            hits.push(Hit { rule: r, offset: start, node: head, message: Some(m) });
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    fn report(&self, tree: &Tree, mut hits: Vec<Hit>) -> Vec<Diagnostic> {
        let starts: Vec<usize> = lines(tree.src).map(|l| l.0).collect();
        let line_of = |o: usize| starts.partition_point(|&s| s <= o).max(1) - 1;
        let context = SuppressContext { tree, starts: &starts, present: self.suppress.iter().map(|(t, s)| (t.as_str(), Present::new(tree.src, s))).collect(), seen: Default::default(), switches: Default::default() };
        hits.sort_by_key(|h| h.offset);
        // Minified files have very long lines, so count columns from the previous hit
        let (mut from, mut column) = (0, 0);
        let mut out = Vec::new();
        for h in hits {
            let a = &self.rules[h.rule];
            if self.suppress.get(&a.tool).is_some_and(|s| context.suppressed(s, a, &h, &line_of)) {
                continue;
            }
            let line = line_of(h.offset);
            let start = starts.get(line).copied().unwrap_or(0);
            if start > from {
                (from, column) = (start, 0);
            }
            column += tree.src[from..h.offset].iter().filter(|&&b| b & 0xc0 != 0x80).count();
            from = h.offset;
            out.push(Diagnostic {
                offset: h.offset,
                line: line + 1,
                column: column + 1,
                severity: a.severity,
                rule: format!("{}/{}", a.tool, a.def.name),
                message: h.message.unwrap_or_else(|| a.def.message.clone()),
                fix: a.fix.clone(),
                own: a.own,
                about: (line + 1, line + 1),
            });
        }
        out.sort_by(|a, b| (a.offset, &a.rule).cmp(&(b.offset, &b.rule)));
        out.dedup_by(|a, b| a.offset == b.offset && a.rule == b.rule);
        out
    }
}

/// The range of each line, without the newline
fn lines(src: &[u8]) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut pos = 0;
    std::iter::from_fn(move || {
        (pos < src.len()).then(|| {
            let start = pos;
            let nl = memchr::memchr(b'\n', &src[pos..]).map_or(src.len(), |i| i + pos);
            pos = nl + 1;
            (start, if nl > start && src[nl - 1] == b'\r' { nl - 1 } else { nl })
        })
    })
}

pub fn conflict_marker(src: &[u8]) -> Option<usize> {
    let mut open = None;
    memchr::memmem::find(src, b"<<<<<<< ")?;
    for (s, e) in lines(src) {
        if src[s..e].starts_with(b"<<<<<<< ") {
            open.get_or_insert(s);
        } else if src[s..e].starts_with(b">>>>>>> ") && open.is_some() {
            return open;
        }
    }
    None
}

fn in_langs(a: &Active, l: Lang) -> bool {
    a.def.langs.is_empty() || a.def.langs.iter().any(|x| x == lang_name(l))
}

fn in_string(tree: &Tree, i: usize) -> bool {
    matches!(tree.nodes[i].kind, Kind::String | Kind::Text | Kind::Raw) || tree.ancestors(i).any(|a| tree.nodes[a].kind == Kind::String)
}

/// Width of the whitespace before `at`, the first leaf on its line. None if anything but `ch` is mixed in.
fn line_indent(src: &[u8], at: usize, ch: u8) -> Option<usize> {
    let start = memchr::memrchr(b'\n', &src[..at]).map_or(0, |i| i + 1);
    let n = src[start..].iter().take_while(|&&b| b == ch).count();
    (start + n == at).then_some(n)
}

/// A Python block starts at the beginning of its line, so count from there.
fn python_indent(src: &[u8], start: usize, ch: u8) -> Option<usize> {
    let n = src[start..].iter().take_while(|&&b| b == ch).count();
    line_indent(src, start + n, ch)
}

/// Checks that the first line of a block is one level deeper than the line that opens it, and that the last line returns.
///
/// Tools disagree on how to align continuation lines, so this looks only at blocks that open at the end of a line
/// that clearly belongs to the same statement as the block.
fn check_indent_size(tree: &Tree, a: &Active, (size, tabs, max_width): (usize, bool, usize), hit: &mut dyn FnMut(usize, usize, Option<String>)) {
    let (src, ch, unit) = (tree.src, if tabs { b'\t' } else { b' ' }, if tabs { "tabs" } else { "spaces" });
    // Table to look up the first leaf of a line
    let mut firsts: Vec<(usize, usize)> = Vec::new();
    let mut fresh = true;
    for l in tree.leaves() {
        match tree.nodes[l].kind {
            Kind::Newline => fresh = true,
            Kind::Space => {}
            _ => {
                if std::mem::replace(&mut fresh, false) {
                    firsts.push((tree.nodes[l].start as usize, l));
                }
            }
        }
    }
    let first_of = |at: usize| firsts[..firsts.partition_point(|f| f.0 <= at)].last().map(|f| f.1);
    for g in 0..tree.nodes.len() {
        let n = &tree.nodes[g];
        if n.kind == Kind::Element && in_langs(a, n.lang) {
            check_element_indent(tree, g, (size, ch, unit), &first_of, hit);
            continue;
        }
        if !in_langs(a, n.lang) || !(n.kind == Kind::Group || (n.kind == Kind::Block && n.lang == Lang::Python)) || tree.is_leaf(g) || matches!(src[n.start as usize], b'(') || (a.def.only_braces && src[n.start as usize] != b'{') {
            continue;
        }
        let wrong = |at: usize, want: usize, got: usize| (at, format!("indent this line with {want} {unit} (it has {got})"));
        if n.lang == Lang::Python {
            // The block starts at the beginning of its line, so the difference from the outer block is one level
            if n.kind == Kind::Block {
                let outer = tree.ancestors(g).find(|&p| tree.nodes[p].kind == Kind::Block).map_or(Some(0), |p| python_indent(src, tree.nodes[p].start as usize, ch));
                if let (Some(o), Some(i)) = (outer, python_indent(src, n.start as usize, ch))
                    && i != o + size
                {
                    let (at, m) = wrong(n.start as usize + i, o + size, i);
                    hit(at, g, Some(m));
                }
            }
            continue;
        }
        // Nothing to see on a single line
        if memchr::memchr(b'\n', tree.text(g)).is_none() || (src[n.start as usize] == b'[' && is_index(tree, g)) {
            continue;
        }
        let start = n.start as usize;
        // Elements are handled separately below
        let Some(head) = first_of(start) else { continue };
        let declared = statement_start(tree, g);
        if (declared.is_none() && (!starts_statement(tree, head, g) || is_continuation(tree, head, g))) || a.def.not_after.iter().any(|t| t.as_bytes() == tree.prev_sig(g).filter(|&p| p != tree.nodes[g].parent as usize + 1 || tree.nodes[p].kind != Kind::Punct).map_or(&b""[..], |p| tree.text(p))) {
            continue;
        }
        // For `} else {`, look only if the line is aligned with the start of the statement. Otherwise the `}` gets reported
        let mut origin = head;
        while is_closer(tree, origin)
            && let Some(h) = first_of(tree.nodes[tree.nodes[origin].parent as usize].start as usize).filter(|&h| h < origin)
        {
            origin = h;
        }
        let indent = |l: usize| line_indent(src, tree.nodes[l].start as usize, ch);
        let base = match declared {
            Some(l) => indent(l),
            None => indent(head).filter(|_| indent(head) == indent(origin)),
        };
        let Some(base) = base else { continue };
        // Skip if anything but a comment follows the opening bracket
        let mut inner = tree.children(g).skip(1).filter(|&c| tree.nodes[c].kind != Kind::Space);
        let mut next = inner.next();
        let commented = next.is_some_and(|c| tree.nodes[c].kind == Kind::Comment);
        if commented {
            next = inner.next();
        }
        if next.is_none_or(|c| tree.nodes[c].kind != Kind::Newline) {
            continue;
        }
        let Some(first) = inner.find(|&c| tree.nodes[c].kind != Kind::Newline) else { continue };
        // Some tools give up on code that does not fit the width, and leave it as it was
        let in_call = || tree.ancestors(g).any(|p| tree.nodes[p].kind == Kind::Group && src[tree.nodes[p].start as usize] == b'(');
        if max_width != usize::MAX && in_call() && lines(tree.text(g)).any(|(s, e)| e - s > max_width) {
            continue;
        }
        if in_string(tree, g) || in_macro(tree, a, g + 1) || declares_many(tree, g) {
            continue;
        }
        let last = tree.children(g).last().unwrap();
        // The depth of `case` depends on the tool's settings
        // A comment before `case` is aligned with it
        let lead = if tree.nodes[first].kind == Kind::Comment { tree.next_sig(first).unwrap_or(first) } else { first };
        // Go puts labels one level out
        let label = n.lang == Lang::Go && tree.next_sig(lead).is_some_and(|c| tree.text(c) == b":" && tree.nodes.get(c + 1).is_some_and(|x| x.kind == Kind::Newline));
        // A comment continuing from the line of the opening bracket may be aligned with that comment
        let wrapped = commented && tree.nodes[first].kind == Kind::Comment;
        let skip = label || wrapped || matches!(tree.text(lead), b"case" | b"default") || tree.nodes[first].kind == Kind::Delim;
        if first != last && !skip {
            let at = tree.nodes[first].start as usize;
            if let Some(i) = line_indent(src, at, ch).filter(|&i| i != base + size) {
                let (at, m) = wrong(at, base + size, i);
                hit(at, first, Some(m));
            }
        }
        let end = n.end as usize - 1;
        if first_of(end) == Some(last)
            && let Some(i) = line_indent(src, end, ch).filter(|&i| i != base)
        {
            let (at, m) = wrong(end, base, i);
            hit(at, last, Some(m));
        }
    }
}

/// Checks that a child on the line after the opening tag is one level deeper, and that the closing tag is aligned with it.
fn check_element_indent(tree: &Tree, g: usize, (size, ch, unit): (usize, u8, &str), first_of: &dyn Fn(usize) -> Option<usize>, hit: &mut dyn FnMut(usize, usize, Option<String>)) {
    let start = tree.nodes[g].start as usize;
    let name = tree.text(g + 3).to_ascii_lowercase();
    let mut inner = tree.children(g).skip(1).filter(|&c| tree.nodes[c].kind != Kind::Space);
    // Skip elements where whitespace matters, and those with content right after the tag
    if matches!(name.as_slice(), b"pre" | b"textarea" | b"script" | b"style" | b"listing" | b"plaintext") || inner.next().is_none_or(|c| tree.nodes[c].kind != Kind::Newline) {
        return;
    }
    let Some(base) = line_indent(tree.src, start, ch) else { return };
    let last = tree.children(g).last().unwrap();
    let closes = tree.nodes[last].kind == Kind::Tag && tree.text(last).starts_with(b"</");
    let mut check = |node: usize, want: usize| {
        let at = tree.nodes[node].start as usize;
        if let Some(i) = line_indent(tree.src, at, ch).filter(|&i| i != want) {
            hit(at, node, Some(format!("indent this line with {want} {unit} (it has {i})")));
        }
    };
    if let Some(c) = inner.find(|&c| tree.nodes[c].kind != Kind::Newline).filter(|&c| c != last || !closes) {
        check(c, base + size);
    }
    if closes && first_of(tree.nodes[last].start as usize) == Some(last + 1) {
        check(last, base);
    }
}

/// Whether this is an index, `a[…]` or `a?.[…]`, rather than an array literal.
fn is_index(tree: &Tree, g: usize) -> bool {
    tree.prev_sig(g).is_some_and(|p| match tree.nodes[p].kind {
        Kind::Word => !matches!(tree.text(p), b"return" | b"in" | b"of" | b"default" | b"case" | b"yield" | b"await"),
        Kind::Group | Kind::String => true,
        _ => tree.text(p) == b"?.",
    })
}

/// Whether one declaration has several variables, like `const a = […], b = …`. Some tools indent the contents further to match.
fn declares_many(tree: &Tree, g: usize) -> bool {
    if !matches!(tree.nodes[g].lang, Lang::Js | Lang::Ts | Lang::VueExpr) {
        return false;
    }
    let mut budget = 400;
    let word = |i: usize| tree.text(i);
    std::iter::once(g).chain(tree.ancestors(g)).any(|x| {
        let mut comma = false;
        let mut after = tree.next_sig(x);
        while let Some(i) = after.filter(|_| budget > 0).filter(|&i| !matches!(word(i), b";" | b"const" | b"let" | b"var" | b"function" | b"return" | b"if")) {
            if word(i) == b"," {
                comma = true;
                break;
            }
            after = tree.next_sig(i);
            budget -= 1;
        }
        let mut before = if x == 0 { None } else { tree.prev_sig(x) };
        while let Some(i) = before.filter(|&i| word(i) != b";") {
            match word(i) {
                b"const" | b"let" | b"var" => return comma,
                b"," => comma = true,
                _ => {}
            }
            before = tree.prev_sig(i);
            // Do not judge statements that are too long, such as minified code
            budget -= 1;
            if budget <= 0 {
                return true;
            }
        }
        false
    })
}

/// The start of `export class A extends B, C {`, however it is wrapped. None for any other block.
fn class_header(tree: &Tree, group: usize) -> Option<usize> {
    let mut at = group;
    let mut inherits = false;
    for _ in 0..200 {
        at = tree.prev_sig(at)?;
        match tree.text(at) {
            b"extends" | b"implements" => inherits = true,
            b"class" | b"interface" if tree.nodes[at].kind == Kind::Word => break,
            b";" | b"=>" => return None,
            // The body of an earlier statement. A type like `A<{ b: 1 }>` comes after a symbol instead
            t if t[0] == b'{' && tree.prev_sig(at).is_none_or(|p| tree.nodes[p].kind != Kind::Punct || tree.text(p) == b">") => return None,
            _ => {}
        }
    }
    while let Some(p) = tree.prev_sig(at).filter(|&p| matches!(tree.text(p), b"export" | b"default" | b"abstract" | b"declare")) {
        at = p;
    }
    (inherits && tree.is_leaf(at)).then_some(at)
}

/// The first leaf of the statement or declaration that owns a block. Even when wrapped, as in `implements Y {`, its line decides the depth.
/// Only for languages where tokens and newlines are enough to find the end of a statement, and only directly inside `{ }`.
fn statement_start(tree: &Tree, group: usize) -> Option<usize> {
    let n = &tree.nodes[group];
    if matches!(n.lang, Lang::Js | Lang::Ts) {
        return class_header(tree, group);
    }
    let parent = &tree.nodes[n.parent as usize];
    let top = n.parent == 0 || parent.kind == Kind::Embed || (parent.kind == Kind::Group && tree.src[parent.start as usize] == b'{');
    // `#{ }` in SCSS and `@{ }` in LESS are part of a selector or value
    let interpolation = |g: usize| n.lang == Lang::Css && tree.prev_sig(g).is_some_and(|p| matches!(tree.text(p), b"#" | b"@"));
    if !matches!(n.lang, Lang::Java | Lang::Php | Lang::Go | Lang::Css) || !top || interpolation(group) {
        return None;
    }
    let mut start = group;
    while let Some(p) = tree.prev_sig(start) {
        let text = tree.text(p);
        let ends = match (tree.nodes[p].kind, text) {
            (Kind::Delim, _) => true,
            (Kind::Punct, b":") => n.lang != Lang::Css,
            (Kind::Punct, b";" | b"{") => true,
            (Kind::Group, t) if t[0] == b'{' && interpolation(p) => false,
            // `} else {` and `} catch (…) {` continue the same statement
            (Kind::Group, t) if t[0] == b'{' => !matches!(tree.text(start), b"else" | b"elseif" | b"catch" | b"finally" | b"while"),
            _ => false,
        };
        let newline = n.lang == Lang::Go && tree.src[tree.nodes[p].end as usize..tree.nodes[start].start as usize].contains(&b'\n') && tree.nodes[p].kind != Kind::Punct;
        if ends || newline {
            break;
        }
        // On the right side of an assignment, the depth depends on where the line was wrapped
        if matches!(text, b"=" | b":=") {
            return None;
        }
        start = p;
    }
    // If it starts with a bracket, the leaf is the bracket itself
    Some(if tree.is_leaf(start) { start } else { start + 1 })
}

/// Whether this line continues a declaration from the line above, like `throws X {` or `implements Y {`.
/// The previous token can tell only in languages that never omit the end of a statement.
fn is_continuation(tree: &Tree, head: usize, group: usize) -> bool {
    if head == group + 1 || is_closer(tree, head) {
        return false;
    }
    // A leading `(` is the first child of its group, so look before the whole group
    let parent = tree.nodes[head].parent as usize;
    let start = if parent != 0 && parent + 1 == head && tree.nodes[parent].kind == Kind::Group { parent } else { head };
    let Some(p) = tree.prev_sig(start) else { return false };
    match tree.nodes[head].lang {
        Lang::Java | Lang::Php => {}
        // A wrapped type or condition, like `): A | B {` with the types on their own line
        Lang::Js | Lang::Ts => {
            return matches!(tree.text(p), b":" | b"|" | b"&" | b"=" | b"=>" | b"?" | b"||" | b"&&" | b"??" | b"+" | b"is" | b"extends" | b"implements" | b"typeof" | b"keyof" | b"in" | b"as");
        }
        // In Go, a line continues only when it ends with an operator
        Lang::Go => return tree.nodes[p].kind == Kind::Punct && !matches!(tree.text(p), b";" | b":" | b"++" | b"--" | b"{"),
        _ => return false,
    }
    let ends = |i: usize| tree.nodes[i].kind == Kind::Delim || matches!(tree.src[tree.nodes[i].end as usize - 1], b';' | b'{' | b'}' | b':' | b'(' | b'[');
    if ends(p) || (tree.text(p) == b"," && tree.src[tree.nodes[tree.nodes[head].parent as usize].start as usize] != b'{' && tree.nodes[head].parent != 0) {
        return false;
    }
    // A new declaration starts after `@Override`, `@A(…)` or `#[…]`
    let mut q = if tree.nodes[p].kind == Kind::Group { tree.prev_sig(p) } else { Some(p) };
    while let Some(i) = q.filter(|&i| tree.nodes[i].kind == Kind::Word || tree.text(i) == b".") {
        q = tree.prev_sig(i);
        if q.is_some_and(|b| tree.nodes[b].kind == Kind::Word) {
            break;
        }
    }
    !q.is_some_and(|i| matches!(tree.text(i), b"@" | b"#"))
}

fn is_closer(tree: &Tree, i: usize) -> bool {
    let n = &tree.nodes[i];
    n.kind == Kind::Punct && matches!(tree.src[n.start as usize], b')' | b']' | b'}') && tree.nodes[n.parent as usize].kind == Kind::Group
}

/// Whether `head`, the first leaf of the line, is outside anything unfinished (such as arguments) in the statement containing `group`.
fn starts_statement(tree: &Tree, head: usize, group: usize) -> bool {
    let n = &tree.nodes[head];
    let mut parent = n.parent as usize;
    if is_closer(tree, head) {
        // `} else {` and `) {` belong outside the bracket that was just closed
        parent = tree.nodes[parent].parent as usize;
    } else if head == group + 1 {
        return true;
    } else if n.kind == Kind::Punct && !matches!(tree.text(head), b"." | b"?." | b"..." | b"{" | b"[" | b"@" | b"(") {
        // In `? {` or `| {`, the operator adds to the depth
        return false;
    } else if matches!(tree.text(head), b"{" | b"[" | b"(") {
        // A leading bracket is itself the first child of its group
        parent = tree.nodes[parent].parent as usize;
    }
    tree.ancestors(group).any(|p| p == parent)
}

/// The real tools do not treat macro arguments and definitions as ordinary code.
fn in_macro(tree: &Tree, a: &Active, i: usize) -> bool {
    a.def.not_in_macro
        && tree.ancestors(i).any(|g| {
            tree.nodes[g].kind == Kind::Group
                && tree.prev_sig(g).is_some_and(|p| {
                    tree.text(p) == b"!" || (tree.nodes[p].kind == Kind::Word && tree.prev_sig(p).is_some_and(|q| tree.text(q) == b"!"))
                })
        })
}

fn match_at(tree: &Tree, start: usize, p: &Pattern) -> Option<usize> {
    let mut i = start;
    for (k, atom) in p.0.iter().enumerate() {
        if k > 0 {
            i = tree.next_sig(i)?;
        }
        let n = &tree.nodes[i];
        let ok = match atom {
            Atom::Any => true,
            Atom::Literal(l) => matches!(n.kind, Kind::Word | Kind::Punct) && tree.text(i) == &**l,
            Atom::Kind(k) => n.kind == *k,
            Atom::Group(b, empty) => {
                n.kind == Kind::Group
                    && tree.src[n.start as usize] == *b
                    && (!empty || tree.children(i).all(|c| matches!(tree.nodes[c].kind, Kind::Punct | Kind::Space | Kind::Newline)) && tree.children(i).filter(|&c| tree.nodes[c].kind == Kind::Punct).count() == 2)
            }
        };
        if !ok {
            return None;
        }
    }
    Some(i)
}

fn applies(tree: &Tree, a: &Active, i: usize, p: &Pattern) -> Option<usize> {
    let def = &a.def;
    if !in_langs(a, tree.nodes[i].lang) {
        return None;
    }
    let end = match_at(tree, i, p)?;
    let is = |n: Option<usize>, set: &[String]| n.is_some_and(|n| set.iter().any(|t| t.as_bytes() == tree.text(n)));
    if is(tree.prev_sig(i), &def.not_after) || is(tree.next_sig(end), &def.not_before) {
        return None;
    }
    if !def.only_after.is_empty() && !is(tree.prev_sig(i), &def.only_after) {
        return None;
    }
    if def.not_before_block && tree.next_sig(end).is_some_and(|n| tree.src[tree.nodes[n].start as usize] == b'{') {
        return None;
    }
    if def.outside_parens && tree.src[tree.nodes[tree.nodes[i].parent as usize].start as usize] == b'(' {
        return None;
    }
    if in_macro(tree, a, i) {
        return None;
    }
    if !def.unless_contains.is_empty() {
        let block = tree.next_sig(end).filter(|&n| tree.nodes[n].kind == Kind::Block);
        let found = |n: usize| (n..tree.nodes[n].next as usize).filter(|&j| tree.nodes[j].kind == Kind::Word).any(|j| {
            def.unless_contains.iter().any(|t| match t.split_once(' ') {
                Some((a, b)) => tree.text(j) == a.as_bytes() && tree.next_sig(j).is_some_and(|k| tree.text(k) == b.as_bytes()),
                None => tree.text(j) == t.as_bytes(),
            })
        });
        if found(end) || block.is_some_and(found) {
            return None;
        }
    }
    if !def.unless_comment.is_empty() {
        let ends_statement = |&c: &usize| tree.text(c) == b";" || tree.nodes[c].kind == Kind::Block || (tree.nodes[c].kind == Kind::Group && tree.src[tree.nodes[c].start as usize] == b'{');
        let mut comments = tree.preceding(i).take_while(|c| !ends_statement(c)).filter(|&c| tree.nodes[c].kind == Kind::Comment);
        if comments.any(|c| def.unless_comment.iter().any(|t| tree.text(c).starts_with(t.as_bytes()))) {
            return None;
        }
    }
    // Skip everything after test code starts, since the real tool may not check it
    if let Some(m) = def.not_after_text.iter().filter_map(|t| memchr::memmem::find(tree.src, t.as_bytes())).min()
        && m < tree.nodes[i].start as usize
    {
        return None;
    }
    // If the file declares or assigns the same name, it may not be the built-in one
    let builtin = !def.global
        || (0..tree.nodes.len()).all(|j| {
            j == i
                || tree.nodes[j].kind != Kind::Word
                || tree.text(j) != tree.text(i)
                || match_at(tree, j, p).is_some() && !is(tree.prev_sig(j), &def.declares)
                || is(tree.prev_sig(j), &[".".into(), "?.".into()])
        });
    builtin.then_some(end)
}

/// If the directive is followed by rule names, it counts only when this rule is among them.
fn directive(line: &[u8], tokens: &[String], rule: &str) -> bool {
    tokens.iter().any(|t| {
        let Some(at) = memchr::memmem::find(line, t.as_bytes()) else { return false };
        let rest = &line[at + t.len()..];
        // `eslint-disable` must not match `eslint-disable-line`
        if rest.first() == Some(&b'-') && rest.get(1) != Some(&b'-') {
            return false;
        }
        let rest = String::from_utf8_lossy(rest);
        let head = rest.trim_start().split("--").next().unwrap_or("").trim_start();
        let named = head.starts_with(':') || (rest.starts_with(' ') && head.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '@'));
        !named || head.contains(rule) || rule.split('.').scan(String::new(), |acc, p| {
            if !acc.is_empty() { acc.push('.'); }
            acc.push_str(p);
            Some(acc.clone())
        }).any(|prefix| prefix.contains('.') && head.contains(&prefix))
    })
}

/// Whether the file has any directive at all. Most files have none, so checking first avoids searching line by line.
struct Present {
    line: bool,
    next_line: bool,
    file: bool,
    start: bool,
    mention: bool,
}

impl Present {
    fn new(src: &[u8], s: &Suppress) -> Self {
        let any = |set: &[String]| set.iter().any(|t| memchr::memmem::find(src, t.as_bytes()).is_some());
        Present { line: any(&s.line), next_line: any(&s.next_line), file: any(&s.file), start: any(&s.start), mention: any(&s.mention) }
    }
}

struct SuppressContext<'a> {
    tree: &'a Tree<'a>,
    starts: &'a [usize],
    present: FxHashMap<&'a str, Present>,
    /// Results per (line, kind of directive, rule). Minified lines are long, so searching again for every hit would be slow
    seen: RefCell<FxHashMap<(usize, usize, usize), bool>>,
    /// Per rule: the lines where a ranged directive switches on or off
    switches: RefCell<FxHashMap<usize, Vec<(usize, bool)>>>,
}

impl SuppressContext<'_> {
    fn text(&self, line: usize) -> &[u8] {
        let e = self.starts.get(line + 1).copied().unwrap_or(self.tree.src.len());
        &self.tree.src[self.starts[line]..e]
    }

    fn directive(&self, line: usize, tokens: &[String], rule: &str) -> bool {
        if tokens.is_empty() {
            return false;
        }
        let key = (line, tokens.as_ptr() as usize, rule.as_ptr() as usize);
        *self.seen.borrow_mut().entry(key).or_insert_with(|| directive(self.text(line), tokens, rule))
    }

    fn suppressed(&self, s: &Suppress, a: &Active, h: &Hit, line_of: &dyn Fn(usize) -> usize) -> bool {
        let (tree, rule, has) = (self.tree, &a.def.name, &self.present[a.tool.as_str()]);
        let lines = 0..self.starts.len();
        let line = line_of(h.offset).min(self.starts.len() - 1);
        if has.line && self.directive(line, &s.line, rule) || has.next_line && line > 0 && self.directive(line - 1, &s.next_line, rule) {
            return true;
        }
        // A directive on the last line of a multi-line string applies to all of it
        if has.line
            && let Some(n) = std::iter::once(h.node).chain(tree.ancestors(h.node)).find(|&n| tree.nodes[n].kind == Kind::String)
            && self.directive(line_of(tree.nodes[n].end as usize - 1), &s.line, rule)
        {
            return true;
        }
        if has.line && s.block {
            // A directive on the line of a declaration applies to all of it
            for g in tree.ancestors(h.node).filter(|&g| tree.nodes[g].kind == Kind::Group) {
                let l = line_of(tree.nodes[g].start as usize);
                if self.directive(l, &s.line, rule) || (l > 0 && self.directive(l - 1, &s.line, rule)) {
                    return true;
                }
            }
        }
        let whole = || *self.seen.borrow_mut().entry((usize::MAX, 1, rule.as_ptr() as usize)).or_insert_with(|| lines.clone().any(|l| directive(self.text(l), &s.file, rule)));
        if has.file && whole() {
            return true;
        }
        // If a comment or annotation that configures rules mentions this one, drop it rather than interpret it
        let find = |l: usize, t: &str| memchr::memmem::find(self.text(l), t.as_bytes()).is_some();
        let mentioned = || *self.seen.borrow_mut().entry((usize::MAX, 0, rule.as_ptr() as usize)).or_insert_with(|| lines.clone().any(|l| find(l, rule) && s.mention.iter().any(|m| find(l, m))));
        if has.mention && mentioned() {
            return true;
        }
        if !has.start {
            return false;
        }
        let mut switches = self.switches.borrow_mut();
        let list = switches.entry(rule.as_ptr() as usize).or_insert_with(|| {
            let mut off = false;
            let mut list = Vec::new();
            for l in lines {
                let next = if directive(self.text(l), &s.start, rule) { true } else { off && !directive(self.text(l), &s.end, rule) };
                if next != off {
                    list.push((l, next));
                    off = next;
                }
            }
            list
        });
        list[..list.partition_point(|x| x.0 <= line)].last().is_some_and(|x| x.1)
    }
}
