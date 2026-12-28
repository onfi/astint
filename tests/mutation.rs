//! Breaks a valid file in one place, using typical mistakes for each format, and checks that every one is caught.
//! This guards against reopening gaps found earlier. The patterns come from checks against real files.

use astint::{Input, Linter, Options, Outcome};
use std::fs;
use std::path::Path;

/// (mistake, original text, replacement). The original text appears exactly once
type Mutation = (&'static str, &'static str, &'static str);

struct Format {
    file: &'static str,
    /// (file name, contents)
    config: Option<(&'static str, &'static str)>,
    source: &'static str,
    syntax: &'static [Mutation],
    style: &'static [Mutation],
}

const PRETTIER: Option<(&str, &str)> = Some((".prettierrc", "{}"));
const ECLIPSE: &str = "spotless { java { googleJavaFormat() } }\n";

const FORMATS: &[Format] = &[
    Format {
        file: "a.js",
        config: PRETTIER,
        source: "/* c */\nfunction f(a) {\n  const s = `x${a[0]}y`;\n  return g(\"q\", s);\n}\n",
        syntax: &[("missing `}`", ");\n}", ");\n"), ("missing `{`", "(a) {", "(a) "), ("missing `)`", "s);", "s;"), ("wrong bracket", "s);", "s];"), ("missing `]`", "[0]", "[0"), ("missing quote", "\"q\"", "\"q"), ("missing `` ` ``", "}y`", "}y"), ("missing `${}`", "]}y", "]y"), ("unterminated comment", " c */", " c"), ("truncated", "s);\n}\n", "")],
        style: &[("wrong indent", "  const s", "    const s"), ("closing bracket indent", ");\n}", ");\n  }"), ("tab", "  return", "\treturn"), ("trailing space", "y`;", "y`; "), ("quote style", "\"q\"", "'q'"), ("no final newline", ");\n}\n", ");\n}")],
    },
    Format {
        file: "a.jsx",
        config: PRETTIER,
        source: "const A = () => (\n  <div id=\"a\">\n    it's {xs.map((x) => <B key={x} />)}\n  </div>\n);\n",
        syntax: &[("missing closing tag", "</div>", ""), ("wrong closing tag", "</div>", "</p>"), ("`/>` became `>`", "{x} />", "{x} >"), ("missing `{`", "it's {", "it's "), ("missing `}`", ")}\n", ")\n"), ("missing attribute quote", "id=\"a\"", "id=\"a")],
        style: &[("trailing space", "(\n  <", "( \n  <")],
    },
    Format {
        file: "a.ts",
        config: PRETTIER,
        source: "export class A<T> {\n  m: Map<string, T[]> = new Map();\n  f(a: T): a is T & { b: 1 } {\n    return a! < 1;\n  }\n}\n",
        syntax: &[("missing `}`", "1;\n  }", "1;\n"), ("missing `{`", "A<T> {", "A<T> "), ("missing `]`", "T[]", "T["), ("missing `)`", "Map();", "Map(;")],
        style: &[("wrong indent", "    return", "      return")],
    },
    Format {
        file: "a.tsx",
        config: PRETTIER,
        source: "const id = <T,>(x: T) => x;\nconst A = (p: P) => <div className=\"a\">{p.x}</div>;\n",
        syntax: &[("missing closing tag", "</div>", ""), ("`>` became `/>`", "\"a\">", "\"a\"/>"), ("missing `{`", "{p.x}", "p.x}"), ("missing `}`", "{p.x}", "{p.x")],
        style: &[],
    },
    Format {
        file: "a.vue",
        config: PRETTIER,
        source: "<script setup>\nconst f = () => {\n  g(\"a\");\n};\n</script>\n\n<template>\n  <p :a=\"b\">{{ c }}</p>\n</template>\n\n<style>\n.a {\n  color: red;\n}\n</style>\n",
        syntax: &[("missing closing tag", "</p>", ""), ("extra closing tag", "</p>", "</p></div>"), ("wrong closing tag", "</p>", "</div>"), ("missing attribute quote", "\"b\"", "\"b"), ("missing `}` in script", "};\n</script>", ";\n</script>"), ("missing quote in script", "\"a\"", "\"a"), ("missing `</script>`", "</script>", ""), ("missing `</template>`", "</template>", ""), ("missing `}` in style", "red;\n}", "red;\n")],
        style: &[("script indent", "  g(", "    g("), ("tab in template", "  <p", "\t<p"), ("trailing space in template", "</p>", "</p> "), ("style indent", "  color", "    color")],
    },
    Format {
        file: "b.vue",
        config: None,
        source: "<template>\n  <ul>\n    <Item v-for=\"x in xs\" :k=\"x > 1\"><br /><input></Item>\n    <template #a><b>it's</b></template>\n  </ul>\n</template>\n<style lang=\"scss\" scoped>\n.a { // it's\n  &:hover { color: rgba($c, 0.5); }\n}\n</style>\n",
        syntax: &[("missing element closing tag", "</ul>", ""), ("missing component closing tag", "</Item>", ""), ("missing nested `</template>`", "</b></template>", "</b>"), ("missing `>`", "<ul>", "<ul"), ("missing `}` in scss", "0.5); }", "0.5); "), ("missing `)` in scss", "0.5);", "0.5;")],
        style: &[],
    },
    Format {
        file: "a.html",
        config: PRETTIER,
        source: "<!doctype html>\n<html>\n  <body>\n    <!-- it's -->\n    <ul class=\"a\">\n      <li>b</li>\n    </ul>\n    <img src=c />\n    <script>\n      f(\"</p>\");\n    </script>\n    <style>\n      .a {\n        color: red;\n      }\n    </style>\n  </body>\n</html>\n",
        syntax: &[("missing closing tag", "</ul>", ""), ("extra closing tag", "</ul>", "</ul></div>"), ("wrong closing tag", "</ul>", "</ol>"), ("missing attribute quote", "\"a\"", "\"a"), ("missing `>`", "</ul>", "</ul"), ("unterminated comment", " -->", ""), ("missing `</script>`", "</script>", ""), ("missing `)` in script", "\");", "\";"), ("missing `}` in style", "red;\n      }", "red;\n")],
        style: &[("child indent", "      <li>", "        <li>"), ("closing tag indent", "    </ul>", "      </ul>"), ("tab", "      <li>", "\t<li>"), ("trailing space", "</li>", "</li> "), ("no final newline", "</html>\n", "</html>")],
    },
    Format {
        file: "a.css",
        config: PRETTIER,
        source: "/* it's */\n@media (min-width: 1px) {\n  .w-\\[10px\\]:hover {\n    background: url(data:x;//y');\n    content: \"}\";\n  }\n}\n",
        syntax: &[("missing `}`", "\";\n  }", "\";\n"), ("missing `{`", "hover {", "hover "), ("extra `}`", "\";\n  }", "\";\n  }}"), ("missing `)`", "1px)", "1px"), ("missing quote", "\"}\"", "}\""), ("unterminated comment", " */", "")],
        style: &[("wrong indent", "    background", "      background"), ("closing bracket indent", "\n  }", "\n    }"), ("tab", "    content", "\t\tcontent"), ("trailing space", "y');", "y'); "), ("no final newline", "}\n}\n", "}\n}")],
    },
    Format {
        file: "a.scss",
        config: PRETTIER,
        source: "// it's\n@mixin a($b: 1px) {\n  &-#{$b} {\n    width: calc(100% - #{$b});\n  }\n}\n",
        syntax: &[("missing `}`", ");\n  }", ");\n"), ("missing `#{}`", "- #{$b}", "- #{$b"), ("missing `)`", "1px)", "1px")],
        style: &[("wrong indent", "    width", "  width")],
    },
    Format {
        file: "src/A.java",
        config: Some(("build.gradle", ECLIPSE)),
        source: "@A({1, 2})\nclass A {\n  /** c */\n  int[] f(String a) {\n    char c = '\"';\n    return g(\"x\", a[0]);\n  }\n}\n",
        syntax: &[("missing `}`", ");\n  }", ");\n"), ("missing `{`", "class A {", "class A "), ("missing `)`", "a[0])", "a[0]"), ("wrong bracket", "a[0])", "a[0)"), ("missing quote", "\"x\"", "\"x"), ("unterminated comment", " c */", " c"), ("truncated", "a[0]);\n  }\n}\n", "a[0]);\n")],
        style: &[("wrong indent", "    char", "      char"), ("tab", "  int[]", "\tint[]"), ("trailing space", "[0]);", "[0]);  "), ("no final newline", ");\n  }\n}\n", ");\n  }\n}")],
    },
    Format {
        file: "a.jsp",
        config: None,
        source: "<%@ page x=\"y\" %>\n<% if (a) { %>\n<p><%= b(\"c\") %></p>\n<% } %>\n",
        syntax: &[("missing `<% } %>`", "<% } %>", ""), ("extra `<% } %>`", "</p>", "</p><% } %>"), ("missing `{`", "(a) {", "(a)"), ("missing `%>`", "{ %>", "{"), ("missing `)`", "\"c\")", "\"c\""), ("missing quote", "\"c\"", "\"c"), ("unterminated comment", "<p>", "<%-- <p>")],
        style: &[],
    },
    Format {
        file: "a.rs",
        config: Some(("rustfmt.toml", "")),
        source: "/* a /* b */ */\nfn f<'a>(x: &'a [u8]) -> char {\n    let s = r#\"a\"b\"#;\n    if g(s, \"q\") {\n        return 'c';\n    }\n    'd'\n}\n",
        syntax: &[("missing `}`", "'c';\n    }", "'c';\n"), ("missing `)`", "\"q\")", "\"q\""), ("missing `]`", "[u8]", "[u8"), ("missing quote", "\"q\"", "\"q"), ("unterminated raw string", "\"#;", "\";"), ("unterminated nested comment", "*/ */", "*/")],
        style: &[("wrong indent", "    let", "  let"), ("deep indent", "        return", "      return"), ("trailing space", "'c';", "'c'; ")],
    },
    Format {
        file: "a.go",
        config: Some((".golangci.yml", "version: \"2\"\nformatters:\n  enable: [gofmt]\n")),
        source: "package a\n\n/* c */\nfunc f(a []int) string {\n\tif g(a[0], \"q\") {\n\t\treturn `r\"`\n\t}\n\treturn \"\"\n}\n",
        syntax: &[("missing `}`", "\"`\n\t}", "\"`\n"), ("missing `)`", "\"q\")", "\"q\""), ("missing `]`", "a[0]", "a[0"), ("missing quote", "\"q\"", "\"q"), ("missing `` ` ``", "r\"`", "r\""), ("unterminated comment", " c */", " c")],
        style: &[("wrong indent", "\t\treturn", "\t\t\treturn"), ("closing bracket indent", "`\n\t}", "`\n\t\t}"), ("spaces instead of tabs", "\tif", "  if"), ("trailing space", "\"\"\n", "\"\" \n"), ("extra blank line at the end", "\"\"\n}\n", "\"\"\n}\n\n")],
    },
    Format {
        file: "a.py",
        config: Some(("ruff.toml", "lint.select = [\"W\"]\n")),
        source: "def f(a):\n    \"\"\"d\"\"\"\n    x = f\"{a['b']!r:>{w}}\"\n    if g(x, [1]):\n        return {}\n    return 'c'\n",
        syntax: &[("missing `)`", "[1])", "[1]"), ("missing `]`", "[1]", "[1"), ("missing `}`", "{}", "{"), ("missing quote", "'c'", "'c"), ("missing `\"\"\"`", "\"\"\"d\"\"\"", "\"\"\"d"), ("missing `}` in f-string", "{w}}", "{w}"), ("indent matching no block", "    return 'c'", "   return 'c'"), ("unexpected indent", "    x =", "      x ="), ("no block after `:`", "        return {}\n", ""), ("truncated", "\n        return {}\n    return 'c'\n", "\n")],
        style: &[("tab", "        return", "\t\treturn"), ("trailing space", "return {}", "return {} "), ("no final newline", "'c'\n", "'c'")],
    },
    Format {
        file: "a.php",
        config: Some(("phpcs.xml", "<ruleset><rule ref=\"PSR12\"/></ruleset>")),
        source: "<?php\nclass A\n{\n    public function f($a)\n    {\n        /* c */\n        return $this->g(\"x {$a['b']}\", [1]);\n    }\n}\n",
        syntax: &[("missing `}`", ");\n    }", ");\n"), ("missing `{`", "class A\n{", "class A\n"), ("missing `)`", "[1])", "[1]"), ("missing `]`", "[1]", "[1"), ("missing quote", "]}\"", "]}"), ("missing `}` in interpolation", "']}\"", "']\""), ("unterminated comment", " c */", " c")],
        style: &[("wrong indent", "    public", "  public"), ("tab", "    public", "\tpublic"), ("trailing space", "[1]);", "[1]); "), ("no final newline", ");\n    }\n}\n", ");\n    }\n}")],
    },
    Format {
        file: "b.php",
        config: None,
        source: "<ul>\n<?php foreach ($a as $b) { ?>\n<li><?= h($b) ?></li>\n<?php } ?>\n</ul>\n",
        syntax: &[("missing `}` across HTML", "<?php } ?>", ""), ("missing `{` across HTML", "$b) { ?>", "$b) ?>"), ("missing `)`", "h($b)", "h($b")],
        style: &[],
    },
    Format {
        file: "a.rb",
        config: None,
        source: "class A\n  def f(a)\n    b = a.map do |x|\n      \"#{x[0]} #{y { 1 }}\" if x =~ /q\\//\n    end\n    puts <<~T, %w[c d] unless b\n      it's\n    T\n    while b do b = nil end\n  end\nend\n",
        syntax: &[("missing `end`", "nil end\n  end", "nil end\n"), ("extra `end`", "it's\n    T\n", "it's\n    T\n    end\n"), ("missing `do`", "map do |x|", "map |x|"), ("missing `)`", "f(a)", "f(a"), ("missing `#{}`", "[0]} ", "[0] "), ("missing quote", "}}\"", "}}"), ("missing heredoc terminator", "it's\n    T\n", "it's\n"), ("missing `%w[]`", "c d]", "c d"), ("truncated", "nil end\n  end\nend\n", "nil end\n")],
        style: &[],
    },
    Format {
        file: "a.html.erb",
        config: None,
        source: "<% if a %>\n<%= form_with(b: \"c\") do |f| %>\n<p>it's</p>\n<% end %>\n<% end %>\n",
        syntax: &[("missing `<% end %>`", "</p>\n<% end %>", "</p>\n"), ("extra `<% end %>`", "</p>\n", "</p>\n<% end %>\n"), ("missing `do`", " do |f|", " |f|"), ("missing `%>`", "a %>", "a"), ("missing `)`", "\"c\")", "\"c\""), ("missing quote", "\"c\"", "\"c")],
        style: &[],
    },
    Format {
        file: "a.json",
        config: PRETTIER,
        source: "{\n  \"a\": [\n    1,\n    { \"b\": \"c\" }\n  ],\n  \"d\": null\n}\n",
        syntax: &[("missing `,`", "],\n", "]\n"), ("extra `,`", "null", "null,"), ("missing `:`", "\"b\":", "\"b\""), ("missing quote", "\"c\"", "\"c"), ("missing `}`", "null\n}", "null\n"), ("missing `]`", "  ],", "  ,"), ("comment", "null", "null // x"), ("single-quoted string", "\"c\"", "'c'"), ("missing value", "null", "")],
        style: &[("wrong indent", "  \"a\"", "    \"a\""), ("indent in array", "    1,", "  1,"), ("trailing space", "],\n", "], \n"), ("no final newline", "null\n}\n", "null\n}")],
    },
    Format {
        file: "a.yaml",
        config: PRETTIER,
        source: "a:\n  b: \"c\"\n  d: [1, 2]\n  e: |\n    <% f %>: '\n  g: h\n",
        syntax: &[("missing quote", "\"c\"", "\"c"), ("missing `]`", "2]", "2"), ("missing `:`", "g: h", "g h"), ("wrong indent", "  g:", "   g:"), ("tab in indent", "  g:", "\tg:"), ("`: ` inside a value", "g: h", "g: h: i")],
        style: &[("trailing space", "g: h", "g: h "), ("no final newline", "g: h\n", "g: h")],
    },
    Format {
        file: "a.toml",
        config: Some(("taplo.toml", "")),
        source: "[a]\nb = \"c\"\nd = [\n  1,\n]\ne = { f = 1 }\n",
        syntax: &[("missing `]`", "[a]", "[a"), ("missing quote", "\"c\"", "\"c"), ("missing `=`", "b =", "b"), ("missing value", "b = \"c\"", "b ="), ("duplicate key", "e =", "b = 1\ne ="), ("missing `}`", "1 }", "1")],
        style: &[("array indent", "  1,", "    1,"), ("trailing space", "\"c\"\n", "\"c\" \n"), ("no final newline", "1 }\n", "1 }")],
    },
    Format {
        file: "a.sh",
        config: None,
        source: "#!/bin/bash\nf() {\n  if [[ -n $a ]]; then\n    for x in \"$(g b)\"; do echo ${x%/}; done\n  fi\n}\ncase $1 in\n  -h|--help) f ;;\nesac\ncat <<EOF\nit's $((1 + 2))\nEOF\n",
        syntax: &[("missing `fi`", "\n  fi\n", "\n"), ("missing `done`", " done\n", "\n"), ("missing `do`", "; do ", "; "), ("missing `esac`", "esac\n", ""), ("missing `}`", "  fi\n}", "  fi\n"), ("missing `]]`", " ]];", ";"), ("missing `$()`", "b)\"", "b\""), ("missing `${}`", "x%/}", "x%/"), ("missing quote", "b)\"", "b)"), ("missing `)` after pattern", "help) f", "help f"), ("missing heredoc terminator", "))\nEOF\n", "))\n")],
        style: &[],
    },
    Format {
        file: "a.gradle",
        config: None,
        source: "plugins {\n    id 'java'\n}\ndef x = \"a ${b(1)}\"\n/* c */\ntask y(type: Z) { doLast { w '''it's''' } }\n",
        syntax: &[("missing `}`", "'java'\n}", "'java'\n"), ("missing `)`", "Z)", "Z"), ("missing quote", "'java'", "'java"), ("missing `${}`", "1)}", "1)"), ("missing `'''`", "s''' ", "s "), ("unterminated comment", " c */", " c")],
        style: &[],
    },
];

fn run(dir: &Path, file: &str, source: &str) -> Outcome {
    let l = Linter::new(Options::default()).unwrap();
    l.run(vec![Input { path: dir.join(file), content: Some(source.into()) }]).remove(0).outcome
}

#[test]
fn every_format_detects_representative_mutations() {
    let mut missed = Vec::new();
    for f in FORMATS {
        let built = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let dir = if built.is_dir() { built.into() } else { std::env::temp_dir().join("astint-tests") }.join("mutation").join(f.file.replace(['/', '.'], "_"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        if let Some((name, body)) = f.config {
            fs::write(dir.join(name), body).unwrap();
        }
        for src in [f.source.to_string(), f.source.replace('\n', "\r\n")] {
            let base = run(&dir, f.file, &src);
            assert!(matches!(base, Outcome::Clean), "{}: the original already has problems: {base:?}", f.file);
        }
        for (kind, list) in [("syntax", f.syntax), ("style", f.style)] {
            for (name, from, to) in list {
                assert_eq!(f.source.matches(from).count(), 1, "{} {name}: `{from}` must appear exactly once", f.file);
                let got = run(&dir, f.file, &f.source.replacen(from, to, 1));
                let ok = matches!((kind, &got), ("syntax", Outcome::SyntaxError { .. }) | ("style", Outcome::Violations(_)));
                if !ok {
                    missed.push(format!("{} {kind}, {name}: {got:?}", f.file));
                }
            }
        }
    }
    assert!(missed.is_empty(), "mistakes that went unnoticed:\n{}", missed.join("\n"));
}
