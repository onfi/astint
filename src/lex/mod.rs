//! Builds a lossless syntax tree from a stream of tokens.

mod clike;
mod data;
pub mod doc;
mod groovy;
pub(crate) mod grammar;
pub mod strict;
mod html;
mod js;
mod php;
mod python;
mod rbs;
mod ruby;
mod shell;
mod template;
mod tokens;
mod vue;

use crate::tree::{Kind, Lang, Node, SyntaxError, Tree};
use memchr::memmem;
use std::path::Path;

pub(crate) type R<T = ()> = Result<T, SyntaxError>;

/// Nested languages and interpolation are read recursively, so stop before the stack runs out.
const MAX_DEPTH: u32 = 200;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileType {
    Js,
    Ts,
    Tsx,
    Vue,
    Java,
    Jsp,
    Rust,
    Go,
    Python,
    Php,
    Ruby,
    Rbs,
    Erb,
    Json,
    /// JSON that allows comments and trailing commas
    Jsonc,
    Yaml,
    Toml,
    Groovy,
    Shell,
    Html,
    Css,
    /// CSS with `//` comments: SCSS and LESS
    Scss,
    /// Described by a grammar in `languages/`, by its index
    Grammar(u8),
}

/// Files whose own tools allow comments and trailing commas
const JSONC_NAMES: &[&str] = &[".eslintrc.json", ".babelrc.json", "devcontainer.json", ".devcontainer.json", "api-extractor.json", "deno.json", "biome.json", ".swcrc.json", "turbo.json", "nx.json", "language-configuration.json"];

impl FileType {
    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        if name == "Jenkinsfile" {
            return Some(Self::Groovy);
        }
        // Play Framework templates. The extension says html, but the grammar is closer to Scala
        if name.ends_with(".scala.html") {
            return None;
        }
        let ty = path.extension().and_then(|e| Self::from_extension(e.to_str()?));
        // Bazel files are a subset of Python
        let ty = ty.or_else(|| matches!(name, "BUILD" | "WORKSPACE" | "Tiltfile").then_some(Self::Python));
        // `Dockerfile.dev`
        let docker = || ["Dockerfile.", "Containerfile."].iter().any(|p| name.starts_with(p)) && !name.ends_with("ignore") && !name.ends_with(".j2") && !name.ends_with(".md");
        let ty = ty.or_else(|| grammar::find(name).or_else(|| docker().then(|| grammar::index("dockerfile"))?).map(Self::Grammar))?;
        let jsonc = JSONC_NAMES.contains(&name)
            || ((name.starts_with("tsconfig") || name.starts_with("jsconfig")) && name.ends_with(".json"))
            || path.parent().is_some_and(|d| d.ends_with(".vscode"));
        Some(if ty == Self::Json && jsonc { Self::Jsonc } else { ty })
    }

    /// Scripts without an extension, like `gradlew` or Git hooks.
    pub fn from_shebang(src: &[u8]) -> Option<Self> {
        let line = src.strip_prefix(b"#!")?.split(|&b| b == b'\n').next()?;
        let command = line.split(|b| b.is_ascii_whitespace() || *b == b'/').filter(|w| !w.is_empty() && *w != b"env" && !w.starts_with(b"-")).find(|w| !matches!(*w, b"usr" | b"bin" | b"local"))?;
        matches!(command, b"sh" | b"bash" | b"dash" | b"ksh").then_some(Self::Shell)
    }

    fn from_extension(ext: &str) -> Option<Self> {
        Some(match ext {
            "js" | "mjs" | "cjs" | "jsx" => Self::Js,
            "ts" | "mts" | "cts" => Self::Ts,
            "tsx" => Self::Tsx,
            "vue" => Self::Vue,
            "java" => Self::Java,
            "jsp" | "jspf" => Self::Jsp,
            "rs" => Self::Rust,
            "go" => Self::Go,
            "py" | "pyi" | "bzl" | "bazel" | "star" => Self::Python,
            "php" | "phtml" => Self::Php,
            "rb" | "rake" | "gemspec" | "ru" => Self::Ruby,
            "rbs" => Self::Rbs,
            "erb" => Self::Erb,
            "json" | "ipynb" | "geojson" | "webmanifest" => Self::Json,
            "jsonc" => Self::Jsonc,
            "yaml" | "yml" => Self::Yaml,
            "toml" => Self::Toml,
            "groovy" | "gradle" => Self::Groovy,
            "sh" | "bash" => Self::Shell,
            "html" | "htm" => Self::Html,
            "css" => Self::Css,
            "scss" | "less" => Self::Scss,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Close {
    Byte(u8),
    /// Ruby's `end`. `loop_do` means the `do` of `while x do` is still expected
    End { loop_do: bool },
    Indent(u32),
    /// Closed explicitly by the caller
    Manual,
}

#[derive(Clone, Copy, Debug)]
struct Open {
    node: u32,
    close: Close,
    /// A bracket followed directly by an expression, as in `if (…)`
    control: bool,
}

struct Parser<'s> {
    src: &'s [u8],
    nodes: Vec<Node>,
    stack: Vec<Open>,
    depth: u32,
    lang: Lang,
    css_comments: bool,
    js: js::State,
    ruby: ruby::State,
}

/// A language by the name of its file in `languages/`.
pub fn language(name: &str) -> Option<FileType> {
    grammar::index(name).map(FileType::Grammar)
}

pub fn parse(src: &[u8], ty: FileType) -> Result<Tree<'_>, SyntaxError> {
    if src.len() >= u32::MAX as usize {
        return Err(SyntaxError { offset: 0, message: "file is larger than 4 GiB".into() });
    }
    if let FileType::Grammar(l) = ty {
        // A file in another language has nothing to check, but it still gives back its text
        let node = |kind, start, end, next| Node { kind, lang: Lang::Grammar(l), start, end, parent: 0, next };
        let whole = || vec![node(Kind::Root, 0, src.len() as u32, 2), node(Kind::Raw, 0, src.len() as u32, 2)];
        let nodes = grammar::parse(l, src)?;
        if let (Some(full), true) = (grammar::LANGUAGES[l as usize].full, nodes.is_some()) {
            strict::check(full as u8, src)?;
        }
        return Ok(Tree { src, nodes: nodes.unwrap_or_else(whole) });
    }
    let lang = match ty {
        FileType::Js => Lang::Js,
        FileType::Ts | FileType::Tsx => Lang::Ts,
        FileType::Vue => Lang::Vue,
        FileType::Java | FileType::Jsp => Lang::Java,
        FileType::Rust => Lang::Rust,
        FileType::Go => Lang::Go,
        FileType::Python => Lang::Python,
        FileType::Php => Lang::Php,
        FileType::Ruby | FileType::Erb => Lang::Ruby,
        FileType::Rbs => Lang::Rbs,
        FileType::Grammar(l) => Lang::Grammar(l),
        FileType::Json | FileType::Jsonc => Lang::Json,
        FileType::Yaml => Lang::Yaml,
        FileType::Toml => Lang::Toml,
        FileType::Groovy => Lang::Groovy,
        FileType::Shell => Lang::Shell,
        FileType::Html => Lang::Html,
        FileType::Css | FileType::Scss => Lang::Css,
    };
    let mut p = Parser {
        src,
        nodes: Vec::with_capacity(src.len() / 3 + 8),
        stack: Vec::with_capacity(32),
        depth: 0,
        lang,
        css_comments: ty == FileType::Scss,
        js: js::State { jsx: ty != FileType::Ts, ..Default::default() },
        ruby: ruby::State::default(),
    };
    p.open(Kind::Root, 0, Close::Manual);
    let bom = if src.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 };
    if bom > 0 {
        p.leaf(Kind::Space, 0, bom);
    }
    let end = src.len();
    match ty {
        FileType::Js | FileType::Ts | FileType::Tsx => {
            let r = p.js(bom, end, false);
            // The first error is closer to the cause than one from reading the failed JSX again as JS
            let r = r.and_then(|_| p.check_closed(1));
            if let (Err(e), Some(h)) = (&r, p.js.jsx_error.take()) {
                return Err(if h.offset <= e.offset { h } else { e.clone() });
            }
            r?;
        }
        FileType::Vue => p.vue(bom, end)?,
        FileType::Java | FileType::Rust | FileType::Go => p.clike(bom, end)?,
        FileType::Python => p.python(bom, end, false).map(drop)?,
        FileType::Php => p.php(bom, end)?,
        FileType::Ruby => p.ruby(bom, end, false).map(drop)?,
        FileType::Rbs => p.rbs(bom, end)?,
        FileType::Grammar(_) => unreachable!("handled above"),
        FileType::Erb => p.erb(bom, end)?,
        FileType::Jsp => p.jsp(bom, end)?,
        FileType::Json | FileType::Jsonc => p.json(bom, end, ty == FileType::Jsonc)?,
        FileType::Yaml => p.yaml(bom, end)?,
        FileType::Toml => p.toml(bom, end)?,
        FileType::Html => p.html(bom, end)?,
        FileType::Css | FileType::Scss => p.css(bom, end)?,
        FileType::Groovy => p.groovy(bom, end, false).map(drop)?,
        FileType::Shell => p.shell(bom, end, false).map(drop)?,
    }
    p.check_closed(1)?;
    p.close(end);
    // Brackets match, so what is left is for the grammar of the language to say
    let full = match ty {
        FileType::Go => "go",
        FileType::Java => "java",
        FileType::Rbs => "rbs",
        FileType::Python => "python",
        _ => return Ok(Tree { src, nodes: p.nodes }),
    };
    strict::check(grammar::full(full).unwrap(), src)?;
    Ok(Tree { src, nodes: p.nodes })
}

fn err<T>(offset: usize, message: impl Into<String>) -> R<T> {
    Err(SyntaxError { offset, message: message.into() })
}

fn closer(open: u8) -> u8 {
    match open {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        b'<' => b'>',
        c => c,
    }
}

fn opener_of(close: u8) -> u8 {
    match close {
        b')' => b'(',
        b']' => b'[',
        _ => b'{',
    }
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

impl<'s> Parser<'s> {
    fn at(&self, i: usize) -> u8 {
        self.src.get(i).copied().unwrap_or(0)
    }

    fn leaf(&mut self, kind: Kind, start: usize, end: usize) {
        if start == end {
            return;
        }
        let i = self.nodes.len() as u32;
        self.nodes.push(Node {
            kind,
            lang: self.lang,
            start: start as u32,
            end: end as u32,
            parent: self.stack.last().map_or(0, |o| o.node),
            next: i + 1,
        });
    }

    fn open(&mut self, kind: Kind, start: usize, close: Close) {
        let node = self.nodes.len() as u32;
        self.nodes.push(Node {
            kind,
            lang: self.lang,
            start: start as u32,
            end: start as u32,
            parent: self.stack.last().map_or(0, |o| o.node),
            next: node + 1,
        });
        self.stack.push(Open { node, close, control: false });
    }

    fn close(&mut self, end: usize) -> Open {
        let o = self.stack.pop().expect("every close has a matching open");
        let next = self.nodes.len() as u32;
        let n = &mut self.nodes[o.node as usize];
        n.end = end as u32;
        n.next = next;
        o
    }

    fn open_group(&mut self, at: usize) {
        self.open(Kind::Group, at, Close::Byte(closer(self.src[at])));
        self.leaf(Kind::Punct, at, at + 1);
    }

    /// Brackets outside `base` cannot be closed.
    fn close_group(&mut self, at: usize, base: usize) -> R<Open> {
        let c = self.src[at];
        let top = (self.stack.len() > base).then(|| *self.stack.last().unwrap());
        match top {
            Some(o) if o.close == Close::Byte(c) => {
                self.leaf(Kind::Punct, at, at + 1);
                Ok(self.close(at + 1))
            }
            Some(o) if o.close != Close::Manual => err(
                at,
                format!("expected {} to close `{}` from line {}, found `{}`", self.closing(&o), self.opener(o.node), self.line(o.node), c as char),
            ),
            _ => err(at, format!("stray `{}`: remove it, or add the missing `{}`", c as char, opener_of(c) as char)),
        }
    }

    fn check_closed(&self, base: usize) -> R {
        match self.stack.get(base..).and_then(|s| s.last()) {
            Some(o) => err(self.nodes[o.node as usize].start as usize, format!("`{}` is never closed: add {}", self.opener(o.node), self.closing(o))),
            None => Ok(()),
        }
    }

    /// What to add to close `o`, for error messages.
    fn closing(&self, o: &Open) -> String {
        let word = match (o.close, self.opener(o.node).as_str()) {
            (Close::Byte(c), _) => return format!("`{}`", c as char),
            (Close::End { .. }, _) => "end",
            (_, "if") => "fi",
            (_, "do") => "done",
            (_, "case") => "esac",
            (_, "[") => "]]",
            (_, "{") => "}",
            _ => return "its closing token".into(),
        };
        format!("`{word}`")
    }

    fn line(&self, node: u32) -> usize {
        memchr::memchr_iter(b'\n', &self.src[..self.nodes[node as usize].start as usize]).count() + 1
    }

    fn opener(&self, node: u32) -> String {
        let s = self.nodes[node as usize].start as usize;
        let mut e = s;
        while e < self.src.len() && is_word(self.src[e]) {
            e += 1;
        }
        String::from_utf8_lossy(&self.src[s..e.max((s + 1).min(self.src.len()))]).into_owned()
    }

    fn find(&self, from: usize, limit: usize, needle: &[u8]) -> Option<usize> {
        memmem::find(self.src.get(from..limit)?, needle).map(|i| i + from)
    }

    fn line_end(&self, from: usize, limit: usize) -> usize {
        memchr::memchr(b'\n', &self.src[from..limit]).map_or(limit, |i| i + from)
    }

    fn block_comment(&mut self, start: usize, limit: usize) -> R<usize> {
        match self.find(start + 2, limit, b"*/") {
            Some(e) => {
                self.leaf(Kind::Comment, start, e + 2);
                Ok(e + 2)
            }
            None => err(start, "unterminated comment: add `*/`"),
        }
    }

    /// A string without interpolation. `body` is right after the opening quote.
    fn quoted(&mut self, start: usize, body: usize, limit: usize, quote: u8, multiline: bool) -> R<usize> {
        let mut i = body;
        while i < limit {
            match self.src[i] {
                b'\\' if self.at(i + 1) == b'\r' && self.at(i + 2) == b'\n' => i += 3,
                b'\\' => i += 2,
                b'\n' if !multiline => break,
                c if c == quote => {
                    self.leaf(Kind::String, start, i + 1);
                    return Ok(i + 1);
                }
                _ => i += 1,
            }
        }
        err(start, "unterminated string: add the closing quote")
    }

    fn nested<T>(&mut self, at: usize, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        if self.depth >= MAX_DEPTH {
            return err(at, "nested too deeply to parse");
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    /// Interpolation like `${ … }`. `read` returns the position of the closing bracket.
    fn interpolation(&mut self, start: usize, open_len: usize, read: impl FnOnce(&mut Self, usize) -> R<usize>) -> R<usize> {
        self.open(Kind::Interpolation, start, Close::Manual);
        self.leaf(Kind::Punct, start, start + open_len);
        let e = self.nested(start, |p| read(p, start + open_len))?;
        if self.at(e) != b'}' {
            return err(start, "unterminated interpolation: add `}`");
        }
        self.leaf(Kind::Punct, e, e + 1);
        self.close(e + 1);
        Ok(e + 1)
    }

    fn checkpoint(&self) -> (usize, usize) {
        (self.nodes.len(), self.stack.len())
    }

    fn rollback(&mut self, (nodes, stack): (usize, usize)) {
        self.nodes.truncate(nodes);
        self.stack.truncate(stack);
    }
}
