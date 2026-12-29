//! A shallow syntax tree shared by all languages. Nodes sit in one Vec in pre-order; `next` jumps to the sibling.

use crate::lex::doc::DocStyle;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Lang {
    Js,
    Ts,
    /// An expression in a Vue template. Unlike scripts, ESLint's core rules do not apply to it.
    VueExpr,
    Java,
    Rust,
    Go,
    Python,
    Php,
    Ruby,
    /// Signatures for Ruby
    Rbs,
    Html,
    Css,
    Vue,
    Json,
    Yaml,
    Toml,
    Groovy,
    Shell,
    /// Described by a grammar in `languages/`, by its index
    Grammar(u8),
    /// Documentation inside a comment or a string. See [`Tree::doc`]
    Doc,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Root,
    /// A region in another language
    Embed,
    /// A pair of brackets. The first and last children are the brackets themselves
    Group,
    /// Ruby's `if…end`, or an indented block in Python
    Block,
    /// Has no children unless it contains interpolation
    String,
    Interpolation,
    /// From the opening tag to the closing tag
    Element,
    Tag,
    Comment,
    Word,
    Number,
    Punct,
    Regex,
    Space,
    Newline,
    /// Plain text inside strings and tags
    Text,
    /// A switch between languages, such as `<%` or `?>`
    Delim,
    /// A region that is not parsed
    Raw,
}

impl Kind {
    pub fn is_trivia(self) -> bool {
        matches!(self, Kind::Space | Kind::Newline | Kind::Comment)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub kind: Kind,
    pub lang: Lang,
    pub start: u32,
    pub end: u32,
    pub parent: u32,
    /// Index right after this subtree
    pub next: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    pub offset: usize,
    pub message: String,
}

#[derive(Debug)]
pub struct Tree<'s> {
    pub src: &'s [u8],
    pub nodes: Vec<Node>,
}

impl<'s> Tree<'s> {
    pub fn text(&self, i: usize) -> &'s [u8] {
        let n = &self.nodes[i];
        &self.src[n.start as usize..n.end as usize]
    }

    pub fn is_leaf(&self, i: usize) -> bool {
        self.nodes[i].next as usize == i + 1
    }

    pub fn leaves(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.nodes.len()).filter(|&i| self.is_leaf(i))
    }

    pub fn children(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        let end = self.nodes[i].next as usize;
        let mut c = i + 1;
        std::iter::from_fn(move || {
            (c < end).then(|| {
                let r = c;
                c = self.nodes[c].next as usize;
                r
            })
        })
    }

    pub fn ancestors(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        let mut c = i;
        std::iter::from_fn(move || {
            (c != 0).then(|| {
                c = self.nodes[c].parent as usize;
                c
            })
        })
    }

    /// The next sibling, skipping whitespace and comments
    pub fn next_sig(&self, i: usize) -> Option<usize> {
        let end = self.nodes[self.nodes[i].parent as usize].next as usize;
        let mut c = self.nodes[i].next as usize;
        while c < end {
            if !self.nodes[c].kind.is_trivia() {
                return Some(c);
            }
            c = self.nodes[c].next as usize;
        }
        None
    }

    /// The siblings before `i`, nearest first
    pub fn preceding(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        let parent = self.nodes[i].parent as usize;
        let mut c = i;
        std::iter::from_fn(move || {
            (c > parent + 1).then(|| {
                // Climb from the preceding node until the parent matches: that is the previous sibling
                c -= 1;
                while self.nodes[c].parent as usize != parent {
                    c = self.nodes[c].parent as usize;
                }
                c
            })
        })
    }

    /// The previous sibling, skipping whitespace and comments
    pub fn prev_sig(&self, i: usize) -> Option<usize> {
        self.preceding(i).find(|&c| !self.nodes[c].kind.is_trivia())
    }

    /// The documentation in a node, as a tree of its own: `/** … */` in Java and PHP, or a docstring in Python.
    /// It is nested like HTML in ERB, but read only when asked for. Offsets start from the node.
    /// `style` matters for docstrings only.
    pub fn doc(&self, i: usize, style: DocStyle) -> Option<Tree<'s>> {
        let n = &self.nodes[i];
        let is_doc = match n.lang {
            Lang::Java | Lang::Php => n.kind == Kind::Comment && self.text(i).starts_with(b"/**"),
            Lang::Python => n.kind == Kind::String && self.starts_body(i),
            _ => false,
        };
        is_doc.then(|| std::str::from_utf8(self.text(i)).ok().map(|t| crate::lex::doc::parse(t, n.lang, style)))?
    }

    /// Whether nothing but comments comes before `i` in the body of a function, a class or the file.
    fn starts_body(&self, i: usize) -> bool {
        match self.prev_sig(i) {
            None => matches!(self.nodes[self.nodes[i].parent as usize].kind, Kind::Block | Kind::Root),
            // `def f(): "…"`
            Some(p) => self.text(p) == b":" && self.preceding(p).filter(|&c| self.nodes[c].kind != Kind::Space).take_while(|&c| self.nodes[c].kind != Kind::Newline).any(|c| self.text(c) == b"def"),
        }
    }

    pub fn stringify(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.src.len());
        for i in self.leaves() {
            out.extend_from_slice(self.text(i));
        }
        out
    }

    /// Prints the tree, for debugging
    pub fn dump(&self) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        for i in 0..self.nodes.len() {
            let n = &self.nodes[i];
            if matches!(n.kind, Kind::Space | Kind::Newline) || (n.start == n.end && i != 0) {
                continue;
            }
            let d = self.ancestors(i).count();
            let _ = write!(s, "{}{:?}:{:?}", "  ".repeat(d), n.kind, n.lang);
            if self.is_leaf(i) {
                let _ = write!(s, " {:?}", String::from_utf8_lossy(self.text(i)));
            }
            s.push('\n');
            for l in self.doc(i, DocStyle::default()).iter().flat_map(|t| t.dump().lines().skip(1).map(String::from).collect::<Vec<_>>()) {
                let _ = writeln!(s, "{}{l}", "  ".repeat(d));
            }
        }
        s
    }
}
