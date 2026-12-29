//! The languages described in `languages/*.ebnf`.

use astint::{FileType, parse};
use std::path::Path;

/// File name, correct code with whatever is easy to get wrong, and broken pieces with the start of the message for each.
type Case = (&'static str, &'static str, &'static [(&'static str, &'static str)]);

const CASES: &[Case] = &[
    ("a.c", "#include <don't>\n#define A(x) { \\\n  \"\n#if X\nif (a) {\n#else\nif (b) {\n#endif\n  c('{', '\\'', 1'000'000, L\"}\"); }\n/* \" */ // it's \\\n '\n", &[("f(1;\n}\n", "expected `)` to close `(`"), ("x = \"a;\n", "unterminated string: add `\"`"), ("/* a", "unterminated comment: add `*/`"), ("#ifndef A_H\n#define A_H\nvoid f( {}\n#endif // A_H\n", "`(` is never closed"), ("#if A\nf({);\n#else\ng();\n#endif\n", "expected `}` to close `{`")]),
    ("a.hpp", "auto s = R\"x(\" )\" )x\";\n#if A\nnamespace a {\n#endif\n#if !A\nnamespace b {\n#endif\n}\n", &[("auto s = R\"x( )\";", "unterminated string")]),
    ("a.m", "#import <X.h>\n@implementation A\n- (id)a { return @{@\"b\": @[@1]}; }\n@end\n", &[("#import <X.h>\n- (id)a { return @[1; }\n", "expected `]`")]),
    ("b.m", "a = [b' c'; 'it''s'] * d(1)'; % don't (\n%{\n( \" \n%}\nx{1}.y' + \"a\"\n", &[("a = [1 2;\n", "`[` is never closed")]),
    ("a.cs", "#region don't {\nvar a = $\"{x[\"a\"]:N2} {{ {(b ? \"}\" : \"{\")}\" + @\"\\\" + $@\"\"\"{c}\" + \"\"\"\" \"\"\" \"\"\"\" + '\"';\n", &[("var a = $\"{b(}\";\n", "expected `)`")]),
    ("a.kt", "val a = \"${b(\"}\")} $c\" + \"\"\"\"q ${d(\"\"\"x\"\"\")}\"\"\"\" + '\"' /* a /* b */ c */\nval `it's` = $$\"\"\"${\"\"\"\n", &[("val a = \"${b(c)\n}\n", "unterminated string"), ("val a = \"${b(c]}\"\n", "expected `)`")]),
    ("a.swift", "let a = \"\\(b(\")\"))\" + #\"\"\\(\"# + \"\"\"\n \" \\(c) \"\"\"\nlet r = /[(\"]\\// ; x = a / b / c\nf(#/ \" ( /#)\n", &[("let a = \"\\(b(1)\"\n", "unterminated string")]),
    ("a.scala", "val a = s\"${b(\"x\")}\" + \"${\" + \"\"\"\"q\"\"\"\" + '(' ; 'sym /* /* */ */\n", &[("val a = s\"${b(\"x\")\"\n", "unterminated string")]),
    ("a.dart", "var a = '${b['c']}' + r'\\' + \"\"\" ' ${d(\"e\")} \"\"\"; /* /* */ */\n", &[("var a = '${b['c'}';\n", "expected `]`")]),
    ("a.zig", "const a = \\\\ it's \" (\n  \\\\ b\n; const c = '('; // \"\n", &[("const a = \"b;\n", "unterminated string")]),
    ("a.sol", "contract A { string b = 'it\"s'; /* ( */ }\n", &[("contract A { function f( {} }\n", "expected `)`")]),
    ("a.proto", "syntax = \"proto3\";\nmessage A { string b = 1 [(c) = 'd']; }\n", &[("message A { string b = 1 [c; }\n", "expected `]`")]),
    ("a.graphql", "\"\"\" it's \\\"\"\" { \"\"\"\ntype A { b(c: [Int!] = [1]): D } # (\n", &[("type A { b(c: Int }\n", "expected `)`")]),
    ("a.json5", "{ a: 'b\\\n c', // {\n d: [1,], }\n", &[("{ a: [1 }\n", "expected `]`")]),
    ("A.cls", "public class A { String b = 'it\\'s'; }\n", &[("public class A { void b( {} }\n", "expected `)`")]),
    ("tex.cls", "\\ProvidesClass{a} the class of { braces\n", &[]),
    ("a.d", "auto a = `\"` ~ r\"\\\" ~ q\"( ( )\" ~ q{ b } ~ '\"'; /+ /+ +/ +/\n", &[("void f( {\n}\n", "`(` is never closed"), ("/+ /+ +/", "unterminated comment: add `+/`")]),
    ("a.lua", "#!/usr/bin/lua\nlocal function f(x) if x then repeat y() until z elseif w then end end -- end\nfor i = 1, 2 do while a do b.fend = [==[ ]] end ]==] end end --[[ ( ]]\nx = \"a\\z\n  b\"\n", &[("if a then\n  f(\nend\n", "expected `)` to close `(`"), ("if a then\n", "`if` is never closed: add `end`"), ("x()\nend\n", "unexpected `end`"), ("repeat\nend\n", "expected `until` to close `repeat`")]),
    ("a.ex", "defmodule A do\n  @a ~r/[(]/ ; def b, do: ?( \n  def c(d), do: fn x -> %{end: x, do: :end} end\n  @e ~S\"\"\"\n  \" \\\"\"\" #{\n  \"\"\"\n  def f do \"#{g(\"}\")}\" end\nend\n", &[("defmodule A do\n  def b do\n  end\n", "`do` is never closed: add `end`"), ("f(fn x -> x)\n", "expected `end` to close `fn`")]),
    ("a.erl", "a() -> {$(, $\\\", 'it\"s', \"b\n c\", fun a/1}. % (\n", &[("a() -> {b, [c}.\n", "expected `]`")]),
    ("a.hs", "a' = ('(', \"\\\"\\\n  \\b\", b'') --> c -- it's (\n{- {- -} ' -}\nd = [e|e<-f] ++ [g|x ( |]\n#if X\n#endif\n", &[("a = (b\n", "`(` is never closed")]),
    ("a.ml", "let a' : 'b list = ['('; '\\''] (* it's \" *) \" (* *) *)\nlet c = {q| \" |q} ^ {| ( |}\n", &[("let a = (1\n", "`(` is never closed"), ("(* (* *)", "unterminated comment: add `*)`")]),
    ("a.fs", "let a' = (*) 1 (* ( *) $\"{b \"c\"} {{\" + @\"\\\" + \"\"\" \" \"\"\"\nlet ``it's`` (x: 'T) = '\"' // (\n", &[("let a = [1; 2\n", "`[` is never closed")]),
    ("a.clj", "(def a [\\( \\\" \\newline #\"\\(\" 'b' ; (\n  #_{:c \"d\ne\"}])\n", &[("(def a [1)\n", "expected `]` to close `[`")]),
    ("a.scm", "#!r6rs\n(define a '(#\\( #\\\" |(| #| #| |# ( |# #;(b) {)) ; (\n", &[("(define a (b)\n", "`(` is never closed")]),
    ("a.el", "(setq a '(?( ?\\) ?\\C-( ?\" ?\\^? b? \"\\\"\")) ; (\n", &[("(setq a (b)\n", "`(` is never closed")]),
    ("a.R", "a <- r\"(\")\" + r\"---{ }- )---\"}---\" # (\nb %in% c; `it's`[[1]]\n", &[("a <- c(1, 2\n", "`(` is never closed")]),
    ("a.jl", "a = b' * [c' d']' * '(' * \"$(e(\")\"))\" * r\"\\\"$(\" #= #= =# ( =# # (\nf(x)' .* `ls $(g)`\n", &[("a = [1, 2\n", "`[` is never closed")]),
    ("a.nim", "let a = r\"\\\" & \"\"\"\"b\"\"\"\" & '(' #[ #[ ]# ( ]# # (\n", &[("echo(1\n", "`(` is never closed")]),
    ("a.sql", "rem it's\nSELECT 'it''s', q'[']', $x$ ' ( $x$, [it's], a[1], \"b'\" -- (\n/* ' */ FROM c;\n", &[("SELECT (a, b FROM c;\n", "`(` is never closed"), ("SELECT 'a FROM b;\n", "unterminated string")]),
    ("mysql.sql", "SELECT 'it\\'s', \"(\" # (\n", &[]),
    ("dbt.sql", "SELECT {% if a %}( {% endif %} b\n", &[]),
    ("a.tf", "a \"b\" {\n  c = \"${d[\"e\"]} $${ %{ if f }x%{ endif }\" # (\n  g = <<-EOT\n    it's ( ${h}\n  EOT\n}\n", &[("a {\n  b = \"${c(\"d\"}\"\n}\n", "expected `)`")]),
    ("a.nix", "{ a = ''\n  ''' ''${ ${b \"}\"} \"'' + \"$${ ${c}\"; d' = e; } # (\n", &[("{ a = [ 1; }\n", "expected `]`")]),
    ("a.ps1", "$a = \"$(b \"c)\") `\" \"\"\" + 'it''s' + @\"\n \" $( \"\n\"@ + @{ d = 1 } <# ( #> # (\nWrite-Host a#b `( \n", &[("if ($a { b }\n", "`(` is never closed")]),
    ("CMakeLists.txt", "set(A \"b ( \\\" \" [=[ ]] ) ]=] \\( [a-z) # (\n#[[ ( ]]\n", &[("if(A\n", "`(` is never closed")]),
    ("a.pas", "s := 'it''s' + #13; { ' ( } (* ' *) // '\na[1] := b(2);\n", &[("f(1;\n", "`(` is never closed")]),
    ("a.vb", "Dim a = \"b \"\"c\"\" (\" ' it's (\nRem it's\n#Region \"(\"\nf(a, {1})\n", &[("f(a\n", "`(` is never closed")]),
    ("a.f90", "a = 'it''s' // \"b & \n  &c\" ! it's (\nd = (/ 1, 2 /)\n", &[("a = (1 + 2\n", "`(` is never closed")]),
    ("a.adb", "A : Character := '(' ; B := X'First + Character'(')') & \"\"\"(\"; -- it's (\n", &[("A := F (1;\n", "`(` is never closed")]),
    ("a.vhd", "a <= '1' when b'event else x\"0F\"; -- it's (\nassert always {c} |=> {d};\n", &[("port (a : in b;\n", "`(` is never closed")]),
    ("a.pl", ":- module(a, [b/1]).\nb(0'(, 0''', 'it\\'s', \"(\") :- c. % (\n", &[(":- module(a, [b/1).\n", "expected `]`")]),
    ("perl.pl", "use strict; my %a = (b => ')'; s/(//;\n", &[]),
    ("a.abap", "* it's (\nDATA(a) = |b { c( 'd' ) } \\{|. \"it's (\n", &[("a = b( 1.\n", "`(` is never closed")]),
    ("a.tcl", "# it's {\nproc a {b} { puts \"\\{ it's ( [\" } ; # \" {\nputs \"{\"\n", &[("proc a {b} {\n", "`{` is never closed")]),
    ("a.mojo", "fn a[b: Int](c: `x(`) -> Int: # (\n    return \"\"\"it's (\"\"\"\n", &[("fn a(b: Int:\n", "`(` is never closed")]),
    ("a.xml", "<?xml version=\"1.0\"?>\n<!DOCTYPE a [ <!ENTITY b \">]\"> ]>\n<a:b c = '>' d=\"&lt;\">t &amp; <!-- <x> --><e/><![CDATA[ </a:b> ]]></a:b >\n", &[("<a>\n  <b>t</c>\n</a>\n", "expected `</b>` to close `<b>` from line 2, found `</c`"), ("<a>\n", "`<a>` is never closed: add `</a>`"), ("<a b=\"1\"c=\"2\"/>\n", "unexpected `<`")]),
    ("Dockerfile", "# syntax=x\nFROM a AS b\nRUN c \\\n  # it's\n\n  && d ; \\\n  e\ncopy <<'EOF' /f\nRUNN {\nEOF\nENV G=\"h\"\n", &[("FROM a\nRUNN b\n", "unexpected `RUNN`")]),
];

fn ty(name: &str) -> FileType {
    FileType::from_path(Path::new(name)).unwrap_or_else(|| panic!("{name} is not covered"))
}

#[test]
fn correct_code_passes_and_comes_back() {
    let mut wrong = Vec::new();
    for (name, good, _) in CASES {
        for src in [good.to_string(), good.replace('\n', "\r\n"), format!("\u{feff}{good}")] {
            let t = match parse(src.as_bytes(), ty(name)) {
                Ok(t) => t,
                Err(e) => {
                    wrong.push(format!("{name}: {} at `{}`", e.message, String::from_utf8_lossy(&src.as_bytes()[e.offset..]).chars().take(30).collect::<String>()));
                    continue;
                }
            };
            assert_eq!(t.stringify(), src.as_bytes(), "{name}");
            let mut at = 0;
            for l in t.leaves() {
                assert_eq!(t.nodes[l].start, at, "{name}: leaves must be contiguous\n{}", t.dump());
                at = t.nodes[l].end;
            }
            for (i, n) in t.nodes.iter().enumerate().skip(1) {
                let p = &t.nodes[n.parent as usize];
                assert!((n.parent as usize) < i && n.next <= p.next && n.start >= p.start && n.end <= p.end, "{name}: node {i} must fit inside its parent");
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn broken_code_is_explained() {
    let mut wrong = Vec::new();
    for (name, _, bad) in CASES {
        for (src, want) in *bad {
            let got = parse(src.as_bytes(), ty(name)).map_or_else(|e| e.message, |_| "nothing".into());
            if !got.starts_with(want) {
                wrong.push(format!("{name}: {got}, not {want}, in {src:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Cutting a file off anywhere must neither panic nor hang.
#[test]
fn cut_off_anywhere() {
    for (name, good, _) in CASES {
        for (i, _) in good.char_indices() {
            if let Ok(t) = parse(&good.as_bytes()[..i], ty(name)) {
                assert_eq!(t.stringify(), &good.as_bytes()[..i], "{name}");
            }
        }
    }
}

/// A new grammar should come with an example here.
#[test]
fn every_language_has_an_example() {
    // Only reached from another grammar, or tested through `.astint.toml`
    let indirect = ["matlab", "mysql", "haskell_quasi", "gitignore", "dockerignore"];
    let covered: Vec<FileType> = CASES.iter().map(|c| ty(c.0)).collect();
    for e in std::fs::read_dir("languages").into_iter().flatten() {
        let path = e.unwrap().path();
        // See tests/syntax.rs for those in `spec`
        if path.is_dir() {
            continue;
        }
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let known = name == "common" || indirect.contains(&&*name) || covered.contains(&astint::lex::language(&name).unwrap());
        assert!(known, "{name} has no example");
    }
}
