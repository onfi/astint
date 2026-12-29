//! Typed access to the trees of languages whose grammar follows a specification.
//!
//! The build generates a type for each rule in `languages/spec/*.ebnf`, and a method for each rule it is made of.
//! For example, `MethodDecl ::= 'func' Parameters identifier …` in `go.ebnf` becomes `go::MethodDecl`,
//! with `parameters()` and `identifier()`.

pub use crate::lex::strict::Syntax;
use crate::lex::{grammar, strict};
use crate::tree::SyntaxError;

/// A rule of a grammar, found in a file.
pub trait Node<'t>: Copy {
    const NAME: &'static str;
    /// If the part at `at` is one of these
    fn cast(tree: &'t Syntax<'t>, at: usize) -> Option<Self>;
    fn text(self) -> &'t [u8];
    /// The first byte, and the one after the last
    fn range(self) -> (usize, usize);
}

impl<'t> Syntax<'t> {
    /// Every node of one type, in the order of the file.
    pub fn all<N: Node<'t>>(&'t self) -> impl Iterator<Item = N> {
        (0..self.parts.len()).filter_map(|i| N::cast(self, i))
    }
}

/// Parses a file in one of the languages below, by the name of its grammar.
pub fn parse<'s>(language: &str, src: &'s [u8]) -> Result<Syntax<'s>, SyntaxError> {
    let lang = grammar::full(language);
    strict::parse(lang.ok_or(SyntaxError { offset: 0, message: format!("there is no full grammar for `{language}`") })?, src)
}

macro_rules! node {
    ($name:ident, $rule:literal, $text:literal, { $($count:ident $method:ident: $type:ident,)* }) => {
        #[derive(Clone, Copy)]
        pub struct $name<'t> {
            tree: &'t super::Syntax<'t>,
            at: usize,
        }

        impl<'t> Node<'t> for $name<'t> {
            const NAME: &'static str = $text;

            fn cast(tree: &'t super::Syntax<'t>, at: usize) -> Option<Self> {
                (tree.parts[at].rule == $rule).then_some(Self { tree, at })
            }

            fn text(self) -> &'t [u8] {
                self.tree.text(self.at)
            }

            fn range(self) -> (usize, usize) {
                let p = self.tree.parts[self.at];
                (p.start as usize, p.end as usize)
            }
        }

        impl<'t> $name<'t> {
            $(node!(@$count $method $type);)*
        }
    };
    (@one $method:ident $type:ident) => {
        pub fn $method(self) -> Option<$type<'t>> {
            self.tree.children(self.at).find_map(|c| $type::cast(self.tree, c))
        }
    };
    (@many $method:ident $type:ident) => {
        pub fn $method(self) -> impl Iterator<Item = $type<'t>> {
            self.tree.children(self.at).filter_map(move |c| $type::cast(self.tree, c))
        }
    };
}

include!(concat!(env!("OUT_DIR"), "/syntax.rs"));
