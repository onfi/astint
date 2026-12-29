//! Lossless trees, and detection of syntax errors.

use astint::tree::{Kind, Lang, Tree};
use astint::{DocStyle, FileType, parse};

const SAMPLES: &[(FileType, &str)] = &[
    (FileType::Js, "const r = a / b / c<<d; r <<= 1<<n; if (x) /re[/]g/.test(y); const t = `a${`b${c}`}d`;\nx = { a: 1 }\n/foo'/.test(z)\n"),
    (FileType::Js, "const el = <p className=\"a\">don't {list.map((x) => <li key={x}>{x}</li>)}</p>;\nconst f = <></>;\n"),
    (FileType::Ts, "const x = <T>(y: Array<Map<string, T>>): T => y!; let z = a < b && c > d;\n"),
    (FileType::Tsx, "const f = <T,>(x: T) => <Foo<string> a={x} {...p}>{/* c */}</Foo>;\n"),
    (FileType::Java, "class A { char c = '\\''; String s = \"\"\"\n  a \"b\" {\n  \"\"\"; Map<String, List<X>> m; }\n"),
    (FileType::Rust, "fn f<'a>(x: &'a str) -> char { let r = r#\"a\"b\"#; /* a /* b */ c */ 'x: loop { break 'x } '\\u{1F600}' }\n"),
    (FileType::Go, "package a; func f() { s := `a\n\"`; r := '\\''; m := map[string]int{\"a\": 1} }\n"),
    (FileType::Python, "def f(x):\n    y = f\"{x['a']!r:>{w}} {{}} {x:%H:%M}\"\n    if x:\n        return \"\"\"a\n b\"\"\"\n    return [\n1]\nz = 1\n"),
    (FileType::Php, "<p><?php if ($a) { ?><b><?= \"x {$a['b']} $c\" ?></b><?php } // c ?>\n<?php $s = <<<EOT\n  {$x->y(\"z\")}\n  EOT;\n#[Attr(1)]\nfn() => 1;\n"),
    (FileType::Ruby, "def self.x=; end\na :$\", :$/, :$-w\nundef =~ if b\nalias << push\ndef a? = 1\ndef b=(v)\n  return if v\n  x = if v then 1 else 2 end\n  puts <<~A, <<-'B' if v\n    #{v.map do |i| \"#{i}\" end}\n  A\n    #{no\n  B\n  %w[a b].each { |c| c =~ /#{c}\\// }\n  while v do v = v / 2 end\n  { if: 1, end: :class }.end\nend\n"),
    (FileType::Rbs, "# c\nmodule A = B\n$\": String\n$x: Integer\n%a{d: e f} class E < F::G end\n%a{pure} class A::B < C[Integer]\n  def class: (*untyped, ?end: Integer) -> void\n           | ...\n  private def []=: [T] (T, \"a)\") { (T) -> void } -> self?\n  attr_reader end: Hash[Symbol, { class: 1,\n    end: :end }]\n  def self?.`: (?) -> A::B\n  interface _I\n  end\nend\n"),
    (FileType::Erb, "<%# c %><% xs.each do |x| -%>\n<%= form_with(a: \"#{x}\") do |f| %><p>it's</p><% end %>\n<% end %><%% raw %>\n"),
    (FileType::Jsp, "<%@ page x=\"y\" %><%-- c --%><% if (a) { %><p>it's</p><%= b(\"%\") %><% } else { // c %><b/><% } %>\n"),
    (FileType::Vue, "<script setup lang=\"ts\">\nconst a = 1 < 2\n</script>\n<template>\n  <p :a=\"b > 1\" @click=\"c({ d: 'e' })\">it's {{ f ? 'g' : \"h\" }}<template #x></template></p>\n</template>\n<style scoped>\n.a { background: url(data:x;//y'); }\n</style>\n"),
    (FileType::Json, "{ \"a\": [1, { \"b\": \"c\\\"\" }], \"d\": -1.5e+3 }\n"),
    (FileType::Jsonc, "{ // a\n  \"a\": [1, /* b */ 2,],\n}\n"),
    (FileType::Yaml, "a: <%= f(\n  b: 1,\n) %>\nc: 1\n"),
    (FileType::Scss, "$a: 'b';\n.c { d: url(f.g($a)); e: url(x\\(y); }\n"),
    (FileType::Yaml, "%YAML 1.1\n---\na: &x [b, {c: \"d\"}]\ne: >-\n  f [\n\n  g\nh:\n- |2\n    i\n- 'j''k' # l\n- *x\n"),
    (FileType::Groovy, "#!/usr/bin/env groovy\ndef a = \"x ${b.c { it / 2 }} $d\"\nx =~ /a'b\\/c/\ndef y = 4 / 2 / z\ns = '''it's\n''' + \"\"\"a \"${[a: 1]}\"\n\"\"\"\nt $/a/b'/$\nu 'v', { w 1 }\n"),
    (FileType::Shell, "#!/bin/bash\nfoo() { local a=(if \"$b\" # c)\n fi); }\nfunction bar {\n  if [[ $a =~ ^(x|y)$ && -n ${b:-\"}\"} ]]; then echo \"it's $(cat <<A | tr a b\n$(( 1 << 2 )) ${c#\\}}\nA\n)\"; elif ! x; then y; fi >&2\n}\ncase \"$1\" in (a|b) if x; then y; fi ;; *.@(c|d)) z ;& *) for ((i=0; i<3; i++)); do :; done; esac\nfor i do echo $i done; done\ncat <<-'E' && diff <(a) <(b)\n\t$( ' \"\n\tE\n((x<<=1)); a=$((b)) c=$'d\\'e' f=`g \"h\"` ${#i} $#\nwhile read l; do (x); done < <(y)\n"),
    (FileType::Toml, "[a.\"b\"]\nc = [\n  1, # d\n  '''e'f''',\n]\ng = { h = 1979-05-27T07:32:00Z }\n"),
];

fn check(tree: &Tree) {
    let mut pos = 0;
    for l in tree.leaves() {
        assert_eq!(tree.nodes[l].start as usize, pos, "leaves must be contiguous");
        pos = tree.nodes[l].end as usize;
    }
    assert_eq!(pos, tree.src.len());
    assert_eq!(tree.stringify(), tree.src);
    for (i, n) in tree.nodes.iter().enumerate().skip(1) {
        let p = &tree.nodes[n.parent as usize];
        assert!((n.parent as usize) < i && n.next <= p.next && n.start >= p.start && n.end <= p.end, "node {i} must fit inside its parent");
    }
}

#[test]
fn round_trip() {
    for (ty, s) in SAMPLES {
        for src in [s.to_string(), s.replace('\n', "\r\n"), format!("\u{feff}{s}")] {
            match parse(src.as_bytes(), *ty) {
                Ok(t) => check(&t),
                Err(e) => panic!("{ty:?} {}: {}\n{src}", e.offset, e.message),
            }
        }
    }
    for ty in SAMPLES.iter().map(|s| s.0).filter(|t| !matches!(t, FileType::Vue | FileType::Go)) {
        check(&parse(b"", ty).unwrap());
    }
}

/// Even randomly broken input never panics, and whatever parses can always be restored.
#[test]
fn mutated_input_never_panics() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut rand = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let bits: &[&[u8]] = &[b"\"", b"'", b"`", b"{", b"}", b"(", b")", b"#{", b"${", b"<%", b"%>", b"?>", b"<<~A", b"/", b"\\", b"\n", b"end", b"do", b"<", b"\xff", b"%w", b"*/", b"</"];
    for round in 0..60_000 {
        let (ty, s) = SAMPLES[round % SAMPLES.len()];
        let mut b = s.as_bytes().to_vec();
        for _ in 0..1 + rand(4) {
            let at = rand(b.len());
            match rand(3) {
                0 => drop(b.drain(at..(at + 1 + rand(8)).min(b.len()))),
                1 => drop(b.splice(at..at, bits[rand(bits.len())].iter().copied())),
                _ => b.truncate(at + 1),
            }
            if b.is_empty() {
                b.push(b' ');
            }
        }
        if let Ok(t) = parse(&b, ty) {
            check(&t);
        }
    }
}

#[test]
fn deep_nesting_is_an_error() {
    for (ty, open) in [(FileType::Js, "`${"), (FileType::Js, "<a>"), (FileType::Ruby, "\"#{"), (FileType::Python, "f'{"), (FileType::Php, "<?php \"{$a[")] {
        assert!(parse(open.repeat(100_000).as_bytes(), ty).is_err());
    }
    assert!(parse(format!("{}{}", "(".repeat(100_000), ")".repeat(100_000)).as_bytes(), FileType::Js).is_ok());
}

#[test]
fn syntax_errors() {
    let cases: &[(FileType, &str, usize)] = &[
        (FileType::Js, "f(function () {\n  a[1\n})\n", 22),
        (FileType::Js, "x = 'abc\n", 4),
        (FileType::Js, "x = <p><b></p>\n", 10),
        (FileType::Ruby, "def a\n  if x\nend\n", 0),
        (FileType::Ruby, "x\nend\n", 2),
        (FileType::Erb, "<% if a %><p></p>\n", 3),
        (FileType::Erb, "<% if a %><% end %><% end %>\n", 22),
        (FileType::Php, "<?php if (a) { ?><b/>\n", 13),
        (FileType::Jsp, "<% if (a) { %><b/>\n", 10),
        (FileType::Python, "if x:\n        a\n    b\n", 20),
        (FileType::Go, "func f() { /* }\n", 11),
        (FileType::Vue, "<script>\nf(\n</script>\n", 10),
        (FileType::Vue, "<template><p></p>\n", 0),
    ];
    for (ty, s, at) in cases {
        let e = parse(s.as_bytes(), *ty).expect_err(s);
        assert_eq!(e.offset, *at, "{s:?}: {}", e.message);
    }
}

#[test]
fn languages_nest_in_one_tree() {
    let src = b"<% if a %><p><%= \"x#{b}\" %></p><% end %>";
    let t = parse(src, FileType::Erb).unwrap();
    let block = (0..t.nodes.len()).find(|&i| t.nodes[i].kind == Kind::Block).unwrap();
    assert_eq!(t.text(block), &src[3..src.len() - 3]);
    let html: Vec<_> = t.children(block).filter(|&i| t.nodes[i].lang == Lang::Html).map(|i| t.text(i)).collect();
    assert_eq!(html, [b"<p>".as_slice(), b"</p>"]);
    let b = (0..t.nodes.len()).find(|&i| t.text(i) == b"b" && t.is_leaf(i)).unwrap();
    let path: Vec<_> = t.ancestors(b).map(|i| t.nodes[i].kind).collect();
    assert_eq!(path, [Kind::Interpolation, Kind::String, Kind::Block, Kind::Root]);
}

/// Documentation is a tree as well, and gives back its text like any other.
#[test]
fn documentation() {
    let java = "/**\n * Does {@code @x\n * @y}.\n * @param a the a\n * @throws X y\n */\nvoid f() {}\n";
    let php = "<?php /** @param array<int, A> $a b */ function f() {}\n";
    let py = "def f():\n    r\"\"\"Doc.\n\n    :param int d: y\n    Args:\n        a (int): x\n          more\n\n    Parameters\n    ----------\n    b, *c : int\n\n    Returns:\n    \"\"\"\nx = \"no\"\n";
    for (ty, style, src, names) in [
        (FileType::Java, DocStyle::Pep257, java, &["@param", "a", "@throws"][..]),
        (FileType::Php, DocStyle::Pep257, php, &["@param", "$a"]),
        (FileType::Python, DocStyle::Pep257, py, &[]),
        (FileType::Python, DocStyle::Google, py, &["Args", "a", "Returns"]),
        (FileType::Python, DocStyle::Numpy, py, &["Parameters", "b", "c", "Returns"]),
        (FileType::Python, DocStyle::Sphinx, py, &["param", "d"]),
    ] {
        for src in [src.to_string(), src.replace('\n', "\r\n")] {
            let t = parse(src.as_bytes(), ty).unwrap();
            let docs: Vec<Tree> = (0..t.nodes.len()).filter_map(|i| t.doc(i, style)).collect();
            assert_eq!(docs.len(), 1, "{src}");
            check(&docs[0]);
            let words: Vec<_> = docs[0].leaves().filter(|&l| docs[0].nodes[l].kind == Kind::Word).map(|l| String::from_utf8_lossy(docs[0].text(l)).into_owned()).collect();
            assert_eq!(words, names, "{style:?} {}", docs[0].dump());
        }
    }
    // Cut off anywhere, it must neither panic nor lose anything
    let java = &java[3..java.find("*/").unwrap()];
    let php = " @param array{a: 'x', b: callable(int $c): A<$this>} &...$é x {@code } @param é|\"b $c";
    let py = "Args:\n  é (a): b\n  c\n\nParameters\n---\na, : b\n\n:param `x: y` *z: w\n:";
    for (lang, text, open, close) in [(Lang::Java, java, "/**", "*/"), (Lang::Php, php, "/**", "*/"), (Lang::Python, py, "'''", "'''")] {
        for (i, _) in text.char_indices() {
            for style in [DocStyle::Pep257, DocStyle::Google, DocStyle::Numpy, DocStyle::Sphinx] {
                check(&astint::lex::doc::parse(&format!("{open}{}{close}", &text[..i]), lang, style));
            }
        }
    }
}
