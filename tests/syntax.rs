//! Grammars that follow a specification, and the types generated from the names of their rules.

use astint::syntax::{Node, go, java, parse};
use astint::FileType;

const SOURCE: &str = "// Package a.\npackage a\n\nimport (\n\t\"fmt\"\n\tx \"y/z\"\n)\n\ntype Box[T any] struct {\n\tv, w T `json:\"v\"`\n\tfmt.Stringer\n}\n\nfunc (b *Box[T]) Get(i, j int, rest ...string) (T, error) {\n\tif c := (Box[int]{v: 1}); c.v == 1 && b != nil {\n\t\treturn b.v, nil\n\t} else if d, ok := <-ch; ok {\n\t\tgoto done\n\t}\n\tfor _, s := range []int{1, 2} {\n\t\tfmt.Println(s, m[1:2:3], func() {}, []byte(\"x\")...)\n\t}\ndone:\n\tswitch v := b.v.(type) {\n\tcase int, []string:\n\t\tb.w <- v\n\tdefault:\n\t}\n\tselect {\n\tcase <-ch: x++\n\t}\n\treturn b.v, nil }\n\nfunc main() { var a, b = 0x1p-2, '\\'' }";

/// `MethodDecl ::= 'func' Parameters identifier TypeParameters? Signature Block?` in the grammar.
#[test]
fn types_follow_the_grammar() {
    let t = parse("go", SOURCE.as_bytes()).unwrap_or_else(|e| panic!("{} at {}", e.message, &SOURCE[e.offset..]));
    let m: go::MethodDecl = t.all().next().unwrap();
    assert_eq!(m.identifier().unwrap().text(), b"Get");
    let names: Vec<_> = m.signature().unwrap().parameters().unwrap().parameter_decl().map(|p| String::from_utf8_lossy(p.text()).into_owned()).collect();
    assert_eq!(names, ["i", "j int", "rest ...string"]);
    assert!(m.type_parameters().is_none() && m.block().is_some());
    let functions: Vec<_> = t.all::<go::FunctionDecl>().map(|f| f.identifier().unwrap().text()).collect();
    assert_eq!(functions, [b"main"]);
    // `Expression ::= Expression binary_op Expression` starts with itself, which only the notation can do
    let ops: Vec<_> = t.all::<go::BinaryOp>().map(|o| o.text()).collect();
    assert_eq!(ops, [&b"=="[..], b"&&", b"!="]);
    let (start, end) = t.all::<go::ImportDecl>().next().unwrap().range();
    assert!(SOURCE[start..end].starts_with("import (") && SOURCE[start..end].ends_with(')'));
    assert!(t.dump().contains("PackageClause\n"), "{}", t.dump());
}

/// What was really written is part of the tree, whichever way the grammar allows it.
#[test]
fn a_node_keeps_its_text() {
    let t = parse("go", b"package a; import \"b\"\nvar c = 1").unwrap();
    let ends: Vec<_> = t.all::<go::Eos>().map(|e| e.text()).collect();
    assert_eq!(ends, [&b";"[..], b"\n", b""]);
}

#[test]
fn java_types() {
    let src = "/** A. */\n@X(names = {\"a\", \"b\"})\npublic final class A<T extends B & C<D<E>>> implements F {\n  int[] a = {1, 2,}, b[];\n  A(int x) { super(x); }\n  @Y <R> Map<R, List<T>> f(final Map<R, T> m, String... rest) throws G {\n    outer.super.g(); a.<T>h().i[0]++; var l = (Function<A, B> & Serializable) x -> -x;\n    for (var e : m.entrySet()) if (e instanceof P(var q, _) && q > 1 >> 2) continue;\n    int r = switch (e) { case Q s when s.t() -> { yield 1; } case null, default -> (int) -1L; };\n    try (var u = new V<>() { }; w) { } catch (I | J k) { } finally { }\n    return List<String>::new == int[].class ? this$0 : \"\"\"\n      \\\"\"\" \"\"\";\n  }\n}\nnon-sealed interface K { default void z() { } }\nenum L { M { }, N(1); }\nrecord O(int a) { O { } }\n";
    let t = parse("java", src.as_bytes()).unwrap_or_else(|e| panic!("{} at {}", e.message, &src[e.offset..]));
    let m: java::MethodDeclaration = t.all().next().unwrap();
    assert_eq!(m.identifier().unwrap().text(), b"f");
    let names: Vec<_> = m.formal_parameters().unwrap().formal_parameter().map(|p| p.variable_declarator_id().unwrap().identifier().unwrap().text()).collect();
    assert_eq!(names, [&b"m"[..], b"rest"]);
    let mut wrong = vec![];
    for (line, want) in [
        ("int x = 1", "expected `,` or `;`, found `int`"),
        ("a + b;", "unexpected `+`"),
        ("f(1 2);", "expected `,` or `)`, found `2`"),
        ("if (a) else b();", "expected Statement, found `else`"),
        ("List<String> = 1;", "unexpected `=`"),
        ("int class = 1;", "unexpected `class`"),
    ] {
        let src = format!("class A {{\n  void f() {{\n    {line}\n    int y;\n  }}\n}}\n");
        let got = parse("java", src.as_bytes()).map_or_else(|e| e.message, |_| String::new());
        if got != want {
            wrong.push((line, got, want));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_file_matches_or_has_an_error() {
    for (line, want) in [
        ("var x int = 1; x, y := f(); x <<= 2", ""),
        ("for ; ; {}", ""),
        ("for i := 0; i < 3; i++ { continue }", ""),
        ("a = b\n\t\t+ c", ""),
        ("f(1,\n\t\t2,\n\t)", ""),
        ("var = 5", "expected VarSpec or `(`, found `=`"),
        ("x :=", "expected ExpressionList, found `}`"),
        ("x := 1 2", "unexpected `2`"),
        ("if x { } else y()", "expected IfStmt or Block, found `y`"),
        ("func g() {}", "expected Signature, found `g`"),
        ("a, b", "unexpected end of the line"),
        ("f(1,\n\t\t2\n\t)", "expected `,` or `)`, found the end of the line"),
        ("x = a <- b", "unexpected `<-`"),
        // Brackets are still explained by where they were opened
        ("f(a[1)", "expected `]` to close `[` from line 4, found `)`"),
    ] {
        let src = format!("package a\n\nfunc f() {{\n\t{line}\n}}\n");
        let got = astint::parse(src.as_bytes(), FileType::Go).map_or_else(|e| e.message, |_| String::new());
        assert_eq!(got, want, "{line}");
    }
}

/// Cutting a file off anywhere must neither panic nor hang.
#[test]
fn cut_off_anywhere() {
    for (i, _) in SOURCE.char_indices() {
        let _ = parse("go", &SOURCE.as_bytes()[..i]);
    }
    let deep = format!("package a\nvar x = {}1{}\n", "(".repeat(5000), ")".repeat(5000));
    assert!(parse("go", deep.as_bytes()).is_ok());
    assert!(parse("cobol", b"").is_err());
}

/// Per language, correct code with whatever is easy to get wrong, and broken pieces with the message for each.
type Case = (&'static str, &'static str, &'static [(&'static str, &'static str)]);

const CASES: &[Case] = &[
    ("zig", "//! a\nconst std = @import(\"std\");\n/// b\npub fn f(comptime T: type, x: **T, ...) !void {\n    if (x) return .{ .a = 1 } else |e| g(e);\n    const y = [_]u8{0} ** 4 ++ \\\\z\n    ;\n    l: while (i < 3) : (i += 1) { break :l; }\n    a, const b = c catch |e| switch (e) { 1...2, 3 => -%d, else => unreachable };\n}\ntest \"t\" {}\n", &[
        ("const a = b +c;", "expected `;`, found `+`"),
        ("fn f() void { if (a) {}; }", "unexpected `;`"),
        ("const a = b < c < d;", "expected `;`, found `<`"),
        ("fn f() void { g() }", "expected `,` or `;`, found `}`"),
    ]),
    ("lua", "#!/usr/bin/lua\nlocal a <const>, b = [==[ ]] ]==], 0x1p4 --[[ c\n]] goto = 1\ngoto l ::l:: ;\nfunction m.n:o(...) return -1 // 2 .. 'x' end\nf{1; x = 2, [3] = 4}.g\"h\":i()\nfor i = 1, 2 do if not a then break elseif b then end end\nrepeat until x\n", &[
        ("local function f() return 1 2 end", "expected `,` or `;`, found `2`"),
        ("a.b", "unexpected end of the file"),
        ("x = 3y", "expected ExpList, found `3y`"),
        ("local end = 1", "expected `function` or AttNameList, found `end`"),
    ]),
    ("json5", "// a\n{ b: [+.5, 0xF, -Infinity,], 'c\\\nd': \"\\x41\\u0041\", $_é: null, }\n", &[
        ("{ a: 1 b: 2 }", "expected `,` or `}`, found `b`"),
        ("[1,,2]", "expected Value or `]`, found `,`"),
        ("[010]", "expected `]` or Value, found `010`"),
    ]),
    ("graphql", "query A($a: [Int!]! = [1, 2] @b) @c { d: e(f: {g: $a}) { ...H @i ... on J { k } } }\nfragment H on L { m }\n\"\"\"n\"\"\"\ntype O implements P & Q @r { \"s\" t(u: V = W): X }\nextend union Y = | Z\ndirective @type(on: Int) repeatable on FIELD | OBJECT\ninterface query\n", &[
        ("type A {}", "expected FieldDefinition, found `}`"),
        ("{ a(b: ) }", "expected Value, found `)`"),
        ("query ($a: Int = $b) { c }", "expected Const, found `$`"),
        ("fragment on on A { b }", "expected fragment_name, found `on`"),
    ]),
    ("toml", "a.\"b\" . 'c' = [ 1_000, [[0xF]], # d\n]\n1.2 = 1.2e3\n\n[[e]]\nf = { g = 1979-05-27 07:32:00Z, h = \"\"\"i\"\"\"\"\" }\n[true]\nj = -inf\n", &[
        ("a = 1 b = 2", "expected the end of the file or the end of the line, found `b`"),
        ("a = 01", "expected the end of the file or the end of the line, found `1`"),
        ("a = \"\\q\"", "expected Value, found `\"`"),
        ("[a", "expected `.` or close, found the end of the file"),
        ("a =\n1", "expected Value, found the end of the line"),
    ]),
    ("rbs", "use A::B as C, D::*\nclass E[unchecked out T < F = G] < H::I[T]\n  @a: Integer?\n  def self?.b=: [X] (X, ?Y y, *Z, W, end: 1, ?c?: \"d\", **untyped) ?{ (?) -> void } -> [T, { e: :f, 1 => g }]\n     | ...\n  attr_reader self.h (@i): ^(J) [self: K] -> L\n  alias == equal?\n  private\nend\n$m: singleton(N) & _O | nil\n", &[
        ("class A\n  def b: (?c: D, *E) -> F\nend", "expected KeywordParam or `)`, found `*`"),
        ("class A\n  def b: C\nend", "expected MethodTypes, found `C`"),
        ("type A = B", "expected `::`, found `=`"),
    ]),
    ("python", "\"\"\"a\"\"\"\nfrom .b import (c, d as e,)\n@f(1)\nasync def g[T: int](a, /, b=1, *c: *d, e, **h) -> i:\n    if (x := 1): pass; return\n\n  # j\n    else:\n\tk = lambda *, l: f'{l!r:>{m}} {{ {n[\"o\"]=} }}' rf\"\\{p}\"\n    print(*q, r=1, *s, **t)\n    match u:\n        case [1, *_] | V(w=-1+2j) | {\"x\": y, **z} if a: b[1:, ::2] = c, *d = e\n    del (a.b), [c]\n    x: int = yield\ntry: a\nexcept* b as c: d\nfinally:\n    e = 1if f else 2 \\\n        + 3", &[
        ("f() = 1", "expected `,` or `;`, found `=`"),
        ("def f(a=1, b): pass", "expected `:` or `=`, found `)`"),
        ("f(a=1, b)", "expected `=`, found `)`"),
        ("if a:\nb", "expected an indented block, found `b`"),
        ("if a:\n    b\n  c", "unexpected `c`"),
        ("  a", "expected the end of the file or Statement, found `a`"),
        ("a = f\"{b c}\"", "unexpected `c`"),
        ("print 1", "expected `,` or `;`, found `1`"),
    ]),
];

#[test]
fn full_grammars() {
    let mut wrong = vec![];
    for (language, good, bad) in CASES {
        for src in [good.to_string(), good.replace('\n', "\r\n"), format!("\u{feff}{good}")] {
            // A mark at the start of the file comes before `#!`
            match parse(language, src.as_bytes()) {
                Ok(t) => assert!(!t.parts.is_empty()),
                Err(e) => wrong.push(format!("{language}: {} at {:?}", e.message, src[e.offset..].chars().take(30).collect::<String>())),
            }
        }
        for (src, want) in *bad {
            let got = parse(language, src.as_bytes()).map_or_else(|e| e.message, |_| "nothing".into());
            if got != *want {
                wrong.push(format!("{language}: {got}, not {want}, in {src:?}"));
            }
        }
        for (i, _) in good.char_indices() {
            let _ = parse(language, &good.as_bytes()[..i]);
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A new grammar should come with an example here.
#[test]
fn every_full_grammar_has_an_example() {
    for e in std::fs::read_dir("languages/spec").into_iter().flatten() {
        let path = e.unwrap().path();
        if path.extension().is_none_or(|e| e != "ebnf") {
            continue;
        }
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        assert!(["go", "java"].contains(&&*name) || CASES.iter().any(|c| c.0 == name), "{name} has no example");
    }
}
