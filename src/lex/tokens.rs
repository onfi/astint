//! Token definitions for Logos. For anything that depends on context (string contents, regexes, heredocs),
//! only the opening symbol is matched here, and the function for each language reads the rest.

use logos::Logos;

macro_rules! tokens {
    ($name:ident, $word:tt, { $($(#[$m:meta])+ $v:ident,)* }) => {
        #[derive(Logos, Clone, Copy, PartialEq, Eq, Debug)]
        #[logos(utf8 = false)]
        pub enum $name {
            #[regex(r"[ \t\r\x0b\x0c]+")]
            Space,
            #[token("\n")]
            Newline,
            #[regex($word)]
            Word,
            #[regex(r"[0-9][0-9a-zA-Z_]*(\.[0-9][0-9a-zA-Z_]*)?")]
            Number,
            #[token("(")]
            #[token("[")]
            #[token("{")]
            Open,
            #[token(")")]
            #[token("]")]
            #[token("}")]
            Close,
            #[token("==")]
            #[token("===")]
            #[token("!=")]
            #[token("!==")]
            #[token("<=")]
            #[token(">=")]
            #[token("=>")]
            #[token("->")]
            #[token("::")]
            #[token(":=")]
            #[token("&&")]
            #[token("||")]
            #[token("++")]
            #[token("--")]
            #[token("**")]
            #[token("..")]
            #[token("...")]
            #[token("?.")]
            #[token("??")]
            #[token("&.")]
            #[token("=~")]
            #[token("<=>")]
            Punct,
            $($(#[$m])+ $v,)*
        }
    };
}

tokens!(JsTok, r"(?-u)#?[A-Za-z_$\x80-\xff][0-9A-Za-z_$\x80-\xff]*", {
    #[token("//")]
    #[token("<!--")]
    #[token("#!")]
    LineComment,
    #[token("/*")]
    BlockComment,
    #[token("'")]
    #[token("\"")]
    Quote,
    #[token("`")]
    Backtick,
    #[token("/")]
    Slash,
    #[token("<")]
    Lt,
    #[token("<<")]
    #[token("<<=")]
    Shift,
});

// What Java, Go, Rust and CSS share. Things like raw strings are handled per language.
tokens!(CTok, r"(?-u)[A-Za-z_$\x80-\xff][0-9A-Za-z_$\x80-\xff]*", {
    #[token("//")]
    LineComment,
    #[token("/*")]
    BlockComment,
    #[token("'")]
    #[token("b'")]
    Tick,
    #[token("\"")]
    #[token("b\"")]
    #[token("c\"")]
    Quote,
    #[token("\"\"\"")]
    Triple,
    #[token("`")]
    Backtick,
    #[regex("[bc]?r#*\"")]
    RawStart,
    #[token("r#")]
    RawIdent,
});

tokens!(PyTok, r"(?-u)[A-Za-z_\x80-\xff][0-9A-Za-z_\x80-\xff]*", {
    #[regex(r"#[^\n]*", allow_greedy = true)]
    LineComment,
    #[regex("[rRuUbBfFtT]?[rRbBfFtT]?(\"\"\"|'''|\"|')")]
    Quote,
    #[token("\\\n")]
    #[token("\\\r\n")]
    Continuation,
});

tokens!(PhpTok, r"(?-u)\$*[A-Za-z_\x80-\xff][0-9A-Za-z_\x80-\xff]*", {
    #[token("//")]
    #[token("#")]
    LineComment,
    #[token("#[")]
    Attribute,
    #[token("/*")]
    BlockComment,
    #[token("'")]
    Single,
    #[token("\"")]
    #[token("`")]
    Double,
    #[token("<<<")]
    Heredoc,
    #[token("?>")]
    CloseTag,
    #[token("?->")]
    NullArrow,
});

tokens!(RubyTok, r"(?-u)(@@?)?[A-Za-z_\x80-\xff][0-9A-Za-z_\x80-\xff]*", {
    #[regex(r"#[^\n]*", allow_greedy = true)]
    LineComment,
    #[regex(r"(?-u)\$([A-Za-z_\x80-\xff][0-9A-Za-z_\x80-\xff]*|[0-9]+|-[A-Za-z0-9_]|[^A-Za-z0-9_\-\s\x80-\xff])")]
    Global,
    #[token("'")]
    #[token("\"")]
    #[token("`")]
    Quote,
    #[token("/")]
    Slash,
    #[token("%")]
    Percent,
    #[token("<<")]
    Shift,
    #[token("?")]
    Question,
    #[token(":")]
    Colon,
    #[token("\\\n")]
    #[token("\\\r\n")]
    Continuation,
});
