//! Configs, rules and exit codes.

use astint::{Input, Linter, Options, Outcome};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Tests built on another OS run where the build-time paths do not exist.
fn tmp() -> PathBuf {
    let built = Path::new(env!("CARGO_TARGET_TMPDIR"));
    if built.is_dir() { built.into() } else { std::env::temp_dir().join("astint-tests") }
}

fn bin() -> PathBuf {
    let built = Path::new(env!("CARGO_BIN_EXE_astint"));
    if built.is_file() { built.into() } else { std::env::current_exe().unwrap().with_file_name(format!("astint{}", std::env::consts::EXE_SUFFIX)) }
}

fn dir(name: &str) -> PathBuf {
    let d = tmp().join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn put(d: &Path, name: &str, body: &str) -> PathBuf {
    let p = d.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, body).unwrap();
    p
}

fn describe(o: &Outcome) -> Vec<String> {
    match o {
        Outcome::Clean => vec![],
        Outcome::Violations(d) => d.iter().map(|d| format!("{}:{}", d.line, d.rule)).collect(),
        Outcome::Skipped => vec!["skipped".into()],
        Outcome::SyntaxError { line, message, .. } => vec![format!("{line}:syntax {message}")],
        Outcome::Failed(e) => vec![format!("failed {e}")],
    }
}

/// (config name, config contents, file name, source, expected problems)
fn check(test: &str, cases: &[(&str, &str, &str, &str, &[&str])]) {
    for (i, (cname, cbody, name, src, want)) in cases.iter().enumerate() {
        let d = dir(&format!("{test}-{i}"));
        if !cname.is_empty() {
            put(&d, cname, cbody);
        }
        let path = put(&d, name, src);
        let l = Linter::new(Options::default()).unwrap();
        let r = l.run(vec![Input { path: path.clone(), ..Default::default() }]);
        assert_eq!(describe(&r[0].outcome), *want, "case {i}: {cbody}\n{src}\n{:?}", l.resolve(&path).map(|r| r.unsupported.clone()));
    }
}

#[test]
fn builtin_default() {
    check("default", &[
        ("", "", "a.js", "debugger;\nx.debugger; var a = 1\n", &["1:astint/no-debug"]),
        ("", "", "a.py", "x.breakpoint()\nbreakpoint()\n", &["2:astint/no-debug"]),
        ("", "", "a.html.erb", "<% if a %>debugger<% binding.pry %><% end %>\n", &["1:astint/no-debug"]),
        ("", "", "a.php", "<p>var_dump(1)</p><?php var_dump(1); $x->var_dump(1);\n", &["1:astint/no-debug"]),
        ("", "", "a.rs", "fn f() { dbg!(1); }\n", &["1:astint/no-debug"]),
        ("", "", "a.go", "package a; var x = `\n<<<<<<< HEAD\n=======\n>>>>>>> b\n`\n", &["2:astint/conflict-marker"]),
        ("", "", "a.js", "<<<<<<< HEAD\na(\n=======\n>>>>>>> b\n", &["1:syntax unresolved merge conflict: resolve it and remove the markers"]),
        ("", "", "a.txt", "debugger\n", &["skipped"]),
    ]);
}

#[test]
fn eslint() {
    let flat = "import js from '@eslint/js'\nconst quotes = ['error', 'single']\nexport default [js.configs.recommended, { ignores: ['dist/**'] }, { rules: { quotes, 'no-var': 1, eqeqeq: ['error', 'always'] } }, { files: ['**/*.ts'], rules: { 'no-var': 'off' } }]\n";
    check("eslint", &[
        ("eslint.config.mjs", flat, "src/a.js", "var a = \"b\"\nif (a == 1) {}\ndebugger\n", &["1:eslint/no-var", "1:eslint/quotes", "2:eslint/eqeqeq", "2:eslint/no-empty", "3:eslint/no-debugger"]),
        ("eslint.config.mjs", flat, "src/a.ts", "var a = 'b'\ndebugger\n", &["2:eslint/no-debugger"]),
        // Without a `files` entry for this extension, the real tool skips it too
        ("eslint.config.mjs", flat, "src/a.vue", "<script>\ndebugger\n</script>\n", &[]),
        ("eslint.config.mjs", flat, "dist/a.js", "debugger\n", &[]),
        ("eslint.config.mjs", flat, "src/a.js", "// eslint-disable-next-line no-debugger\ndebugger\ndebugger // eslint-disable-line\n/* eslint-disable no-var */\nvar a = 1\n/* eslint-enable no-var */\nvar b = 1\n", &["7:eslint/no-var"]),
        // An unknown preset that comes later may turn off the earlier rules
        ("eslint.config.js", "module.exports = [{ rules: { 'no-var': 2 } }, require('some-config'), { rules: { 'no-debugger': 2 } }]", "a.js", "var a = 1\ndebugger\n", &["2:eslint/no-debugger"]),
        ("eslint.config.js", "export default [{ rules: { 'no-var': 2, eqeqeq: [2, 'smart'], 'no-debugger': process.env.CI ? 2 : 0 } }]", "a.js", "var a = b == null\ndebugger\n", &["1:eslint/no-var"]),
        (".eslintrc.json", "{ /* c */ \"extends\": \"eslint:recommended\", \"rules\": { \"max-len\": [\"error\", { \"code\": 10, \"ignoreUrls\": true }] }, \"overrides\": [{ \"files\": [\"*.test.js\"], \"rules\": { \"no-debugger\": 0 } }] }", "src/a.test.js", "debugger\nabcdefghijkl\n// http://example.com/\n", &["2:eslint/max-len"]),
        (".eslintrc.yml", "rules:\n  no-alert: error\n  no-empty: [error, {allowEmptyCatch: true}]\n  no-console: warn\n", "a.js", "alert(1)\ntry { a } catch (e) {}\nconsole.log(1)\n", &["1:eslint/no-alert", "3:eslint/no-console"]),
        (".eslintrc.yml", "rules:\n  no-var: error\n  no-alert: error\noverrides:\n  - files: ['?(*.)a.js']\n    rules:\n      no-var: off\n", "a.js", "var a\nalert(1)\n", &["2:eslint/no-alert"]),
        (".eslintrc.yml", "rules:\n  no-alert: error\n", "a.js", "import { alert } from 'x'\nalert(1)\n", &[]),
    ]);
}

/// Modeled on real packages: destructuring, ternaries, loops, getters, properties attached to functions
const PACKAGES: &[(&str, &str)] = &[
    ("node_modules/std/package.json", r#"{ "main": "index.js" }"#),
    ("node_modules/std/index.js", "module.exports = require('./lib/main').std\nmodule.exports.plugins = ({ get n () { return require('eslint-plugin-n') } })\n"),
    ("node_modules/std/lib/main.js", "const base = require('./base')\nfunction std (options) {\n  const { files: raw, noStyle = false, env } = options || {}\n  if (raw && noStyle) { throw new Error('x') }\n  const g = { ...env }\n  const style = noStyle ? [] : [{ rules: { 'no-var': 'error' } }]\n  return [\n    ...raw ? [{ files: raw }] : [],\n    ...Object.keys(g).length !== 0 ? [{ name: 'g' }] : [],\n    base,\n    ...style,\n  ]\n}\nmodule.exports = { std }\n"),
    ("node_modules/std/lib/base.js", "module.exports = /** @type {x} */ ({ rules: { eqeqeq: ['error', 'always', { null: 'ignore' }], 'no-empty': ['error', { allowEmptyCatch: true }] } })\n"),
    ("node_modules/eslint-plugin-n/package.json", r#"{ "exports": { ".": { "require": "./lib/index.js" } } }"#),
    ("node_modules/eslint-plugin-n/lib/index.js", "const fs = require('fs')\nconst all = {}\nfor (const name of fs.readdirSync('x')) { all[`n/${name}`] = 'error' }\nconst esm = fs.existsSync('y')\nconst a = { flat: { rules: { ...all, 'n/x': 'off' } } }, b = { flat: { rules: { ...all, 'n/x': 'error' } } }\nconst flat = rules => ({ rules })\nmodule.exports = Object.assign({}, { configs: { rec: (esm ? a : b).flat, evil: flat({ [fs.readFileSync('z')]: 'off' }), loop: flat(get()) } })\nfunction get () { let r = null; do { r = fs.readFileSync('q'); if (r) { return { 'no-var': 'off' } } } while (r); return {} }\n"),
    ("node_modules/esm/package.json", r#"{ "type": "module", "exports": { ".": { "types": "./x.d.ts", "import": "./index.mjs" }, "./*": "./sub/*.mjs" } }"#),
    ("node_modules/esm/index.mjs", "import * as r from './rules.mjs'\nexport { default as strict } from './sub/strict.mjs'\nexport const loose = Object.freeze({ rules: r.off })\nexport default (o = {}) => [{ rules: r.on }, o.loose && loose].filter(Boolean)\n"),
    ("node_modules/esm/rules.mjs", "export const on = Object.fromEntries(['no-debugger', 'no-var'].map(n => [n, 'error']))\nexport const off = { 'no-var': 'off' }\n"),
    ("node_modules/esm/sub/strict.mjs", "export default { rules: { 'no-eval': 'error' } }\n"),
    ("node_modules/eslint-config-base/index.js", "module.exports = { extends: ['./rules/a', './rules/b'].map(require.resolve), overrides: [{ files: ['*.ts'], rules: { 'no-var': 'off' } }] }\n"),
    ("node_modules/eslint-config-base/rules/a.js", "module.exports = { rules: { 'no-var': 'error', 'no-eval': 'error' } }\n"),
    ("node_modules/eslint-config-base/rules/b.js", "module.exports = { rules: { 'no-eval': 'off' } }\n"),
    ("node_modules/@x/eslint-plugin/index.js", "exports.configs = { all: { rules: { 'no-debugger': 'error' } } }\n"),
];

/// Imports are followed too, by reading the syntax tree, never by running code.
#[test]
fn eslint_reads_packages() {
    let src = "var a = b == null\ntry { a == 1 } catch {}\neval(a)\ndebugger\n";
    let cases: &[(&str, &str, &str, &[&str])] = &[
        ("eslint.config.mjs", "import std from 'std'\nexport default [...std()]", "a.js", &["1:eslint/no-var", "2:eslint/eqeqeq"]),
        ("eslint.config.mjs", "import std from 'std'\nexport default std({ noStyle: true })", "a.js", &["2:eslint/eqeqeq"]),
        // If a name is only known to start with `n/`, other rules are unaffected
        ("eslint.config.mjs", "import std, { plugins } from 'std'\nexport default [...std(), plugins.n.configs.rec]", "a.js", &["1:eslint/no-var", "2:eslint/eqeqeq"]),
        ("eslint.config.mjs", "import std, { plugins } from 'std'\nexport default [...std(), plugins.n.configs.evil]", "a.js", &[]),
        // A `return` inside a loop may happen at any time, so everything becomes unknown
        ("eslint.config.mjs", "import std, { plugins } from 'std'\nexport default [...std(), plugins.n.configs.loop]", "a.js", &[]),
        ("eslint.config.mjs", "import esm, { strict } from 'esm'\nexport default [...esm(), strict]", "a.js", &["1:eslint/no-var", "3:eslint/no-eval", "4:eslint/no-debugger"]),
        ("eslint.config.mjs", "import esm from 'esm'\nimport s from 'esm/strict'\nexport default [...esm({ loose: true }), s]", "a.js", &["3:eslint/no-eval", "4:eslint/no-debugger"]),
        ("eslint.config.mjs", "import esm from 'esm'\nexport default [...esm({ loose: process.env.CI })]", "a.js", &["4:eslint/no-debugger"]),
        ("eslint.config.mjs", "import { defineConfig } from 'eslint/config'\nimport esm from 'esm'\nexport default defineConfig({ files: ['**/*.js'], extends: [esm()], rules: { 'no-var': 0 } })", "a.js", &["4:eslint/no-debugger"]),
        ("eslint.config.mjs", "const c = [{ rules: { 'no-var': 2 } }]\nif (process.env.X) { c.push({ rules: { 'no-var': 0 } }) }\nc.push({ rules: { 'no-eval': 2 } })\nexport default c", "a.js", &["3:eslint/no-eval"]),
        (".eslintrc.json", r#"{ "extends": ["base", "plugin:@x/all"] }"#, "a.js", &["1:eslint/no-var", "4:eslint/no-debugger"]),
        (".eslintrc.json", r#"{ "extends": ["base", "missing"], "rules": { "no-eval": 2 } }"#, "a.js", &["3:eslint/no-eval"]),
        (".eslintrc.json", r#"{ "extends": ["base", "plugin:@x/all"] }"#, "a.ts", &["4:eslint/no-debugger"]),
    ];
    for (i, (name, body, file, want)) in cases.iter().enumerate() {
        let d = dir(&format!("packages-{i}"));
        PACKAGES.iter().for_each(|(n, b)| drop(put(&d, n, b)));
        put(&d, name, body);
        let path = put(&d, file, src);
        let l = Linter::new(Options::default()).unwrap();
        let r = l.run(vec![Input { path: path.clone(), ..Default::default() }]);
        assert_eq!(describe(&r[0].outcome), *want, "case {i}: {body}\n{:?}", l.resolve(&path).map(|r| r.unsupported.clone()));
    }
}

#[test]
fn prettier() {
    check("prettier", &[
        (".prettierrc", "{ \"singleQuote\": true }", "a.js", "const a = \"b\"  \nconst c = \"it's\"\nif (a) {\n\tb()\n}", &["1:prettier/singleQuote", "1:prettier/trailing-space", "4:prettier/useTabs", "5:prettier/final-newline"]),
        (".prettierrc", "singleQuote: true\noverrides:\n  - files: '*.ts'\n    options:\n      singleQuote: false\n", "x/a.ts", "const a = \"b\"\n", &[]),
        (".prettierrc", "{}", "a.js", "", &[]),
        (".prettierrc", "{}", "a.jsx", "const a = <p title='b'>\n\tx  \n</p>\n", &[]),
        ("prettier.config.js", "export default { ...base, tabWidth: 4 }", "a.js", "const a = 'b'\n", &[]),
        (".prettierrc", "{}", "a.js", "// prettier-ignore\nconst a = 'b'\n", &[]),
    ]);
}

#[test]
fn indent_size() {
    let js = "function f(a,\n  b) {\n      return a;\n}\nif (a) {\n   b();\n  } else {\n  c({\n    d: [\n      1,\n    ],\n  });\n}\nconst x = {\n    y: 1,\n  },\n  z = 1;\nswitch (a) {\ncase 1: b();\n}\n";
    check("indent", &[
        // Tools disagree on lines inside arguments, multiple declarations and `case`, so they are skipped
        (".prettierrc", "{}", "a.js", js, &["6:prettier/tabWidth", "7:prettier/tabWidth"]),
        (".prettierrc", "tabWidth: 4\noverrides:\n  - files: '*.json'\n    options:\n      tabWidth: 2\n", "a.json", "{\n  \"a\": [\n      1\n  ]\n}\n", &["3:prettier/tabWidth"]),
        (".prettierrc", "tabWidth: 4\n", "a.ts", "function f() {\n    /*\n     x */ g({\n        a,\n    });\n  h(`\n   {\n`);\n}\n", &[]),
        (".prettierrc", "{}", "a.ts", "export interface A\n  extends\n    B<C, { d: 1 }>,\n    D {\n  e: 1;\n}\nclass F\n  extends G\n  implements H\n{\n    i = 1;\n}\n", &["11:prettier/tabWidth"]),
        (".prettierrc", "{}", "a.ts", "class A {\n  f():\n    B | C {\n    return 1;\n  }\n}\n", &[]),
        ("eslint.config.js", "export default [{ rules: { indent: ['error', 2, { SwitchCase: 1 }] } }]", "a.js", "a(() => {\n    b;\n})\n", &["2:eslint/indent"]),
        ("eslint.config.js", "export default [{ rules: { indent: ['error', 'tab'] } }]", "a.js", "a(() => {\n\t\tb;\n})\n", &["2:eslint/indent"]),
        ("rustfmt.toml", "tab_spaces = 2\n", "a.rs", "fn f() {\n  m! {\n        a\n  }\n  match a {\n      _ => {}\n  }\n}\n", &["6:rustfmt/tab_spaces"]),
        ("phpcs.xml", "<ruleset><rule ref=\"PSR12\"/></ruleset>", "a.php", "<?php\nclass A\n{\n  function f()\n  {\n      return 1;\n  }\n}\n", &["4:phpcs/Generic.WhiteSpace.ScopeIndent"]),
        // Each language follows the settings of its own tools only
        (".prettierrc", "{}", "a.py", "if a:\n        b\n", &[]),
    ]);
}

#[test]
fn data_files() {
    check("data", &[
        ("", "", "a.json", "{ \"a\": [1, -2.5e3, true, null, \"\\u00e9\"], \"b\": {} }\n", &[]),
        ("", "", "a.json", "{\n  \"a\": 1,\n}\n", &["2:syntax trailing comma: remove this `,`"]),
        ("", "", "a.json", "{\n  \"a\": 1\n  \"b\": 2\n}\n", &["3:syntax missing comma: add `,` before this item"]),
        ("", "", "a.json", "{ \"a\" }\n", &["1:syntax missing value: add `: value` after the key"]),
        ("", "", "a.json", "// a\n{}\n", &["1:syntax comments are not allowed in JSON: remove it"]),
        ("", "", "a.json", "[01]\n", &["1:syntax invalid value: expected a string, number, object, array, true, false or null"]),
        ("", "", "tsconfig.build.json", "{\n  // a\n  \"a\": [1,],\n}\n", &[]),
        ("", "", "a.yaml", "a:\n  - b: |\n      c: [\n\n    d: 'e''f' # g\n---\n{ a: [b, \"c\"] }\n", &[]),
        ("", "", "a.yml", "a: b\n  c: d\n", &["2:syntax invalid YAML: mapping values are not allowed in this context"]),
        ("", "", "a.yml", "a: {{ x }}\n{% if y %}\nb: c\n{% endif %}\n", &[]),
        ("", "", "a.json", "$ANSIBLE_VAULT;1.1;AES256\n6162\n", &["skipped"]),
        ("", "", "a.scala.html", "@(a: B)<p x=\"@f(\"c\")\">\n", &["skipped"]),
        ("", "", "a.html", "<div><custom name=\"x\"><x-y></x-y></div>\n", &[]),
        ("", "", "a.html", "<a href=\"{{ f(\"x\") }}\" b='{{ g('y') }}'></a>\n", &[]),
        ("", "", "a.html", "<div><x-y></div>\n", &["1:syntax `<x-y>` is never closed: add `</x-y>`"]),
        ("package.json", "\u{feff}{ \"prettier\": { \"semi\": false } }", "a.json", "{}", &["1:prettier/final-newline"]),
        ("", "", "a.toml", "[a]\nb = 1\nb = 2\n", &["3:syntax invalid TOML: duplicate key"]),
        ("", "", "a.yml", "a: |\n  <<<<<<< x\n<<<<<<< HEAD\nb: 1\n>>>>>>> c\n", &["3:syntax unresolved merge conflict: resolve it and remove the markers"]),
        (".prettierrc", "{}", "a.yaml", "a: b  \nc: |\n  d  \n  e", &["1:prettier/trailing-space", "4:prettier/final-newline"]),
        (".yamllint", "extends: default\nrules:\n  line-length: disable\n", "a.yaml", "a: b  # yamllint disable-line rule:trailing-spaces  \nb: 1\nc: d  \n", &["3:yamllint/trailing-spaces"]),
        (".yamllint", "extends: default\nignore: |\n  /gen/\n  *.gen.yaml\n", "gen/a.yaml", "c: d  \n", &[]),
        ("taplo.toml", "[formatting]\nindent_string = \"    \"\n", "a.toml", "a = [\n  1,\n]\nb = 1  ", &["2:taplo/indent_string", "4:taplo/trailing-space", "4:taplo/trailing_newline"]),
    ]);
}

/// Reads `build.gradle` without running it, and follows it to the XML it refers to.
#[test]
fn gradle() {
    const ECLIPSE: &str = r#"<profiles version="13"><profile kind="CodeFormatterProfile" name="GoogleStyle"><setting id="org.eclipse.jdt.core.formatter.tabulation.char" value="space"/><setting id="org.eclipse.jdt.core.formatter.tabulation.size" value="2"/><setting id="org.eclipse.jdt.core.formatter.insert_new_line_at_end_of_file_if_missing" value="insert"/></profile></profiles>"#;
    const CHECKS: &str = r#"<module name="Checker"><module name="BeforeExecutionExclusionFileFilter"><property name="fileNamePattern" value="Gen\.java$"/></module><module name="TreeWalker"><module name="AvoidStarImport"/><module name="Indentation"><property name="basicOffset" value="4"/></module><module name="EmptyStatement"><property name="id" value="es"/></module><module name="SuppressionCommentFilter"/><module name="SuppressionXpathSingleFilter"><property name="id" value="es"/><property name="query" value="//X"/></module></module></module>"#;
    // Wrapped declarations, annotations and array initializers are formatted differently, so they are not reported
    let ok = "import a.*;\n\n@A(b = {\n    \"c\"})\npublic class X implements Y<Z>,\n    W<Z> {\n\n  @Override\n  public int[] f(String a)\n      throws E {\n    int[] b = {\n        1};\n    return b;;\n  }\n}\n";
    let bad = "import a.*;\nclass X {\n    void f() {\n    }\n}\n";
    let spotless = |body: &str| format!("plugins {{\n  id 'com.diffplug.spotless' version \"6\"\n}}\ndef x = 'src'\nspotless {{\n  java {{ // c\n    {body}\n  }}\n}}\n");
    let eclipse = "eclipse('4.22').configFile project.file(\"style/google.xml\")\n    removeUnusedImports()";
    let cases: &[(&str, String, &str, &str, &[&str])] = &[
        ("build.gradle", spotless(eclipse), "src/X.java", bad, &["3:eclipse/tabulation.size"]),
        ("build.gradle", spotless(eclipse), "src/X.java", ok, &[]),
        ("build.gradle", spotless(&format!("{eclipse}\n    target 'src/java/**/*.java',\n      'x/*.java'")), "src/X.java", bad, &[]),
        ("build.gradle", spotless(&format!("{eclipse}\n    target 'src/java/**/*.java'")), "src/java/a/X.java", bad, &["3:eclipse/tabulation.size"]),
        ("build.gradle", spotless(&format!("{eclipse}\n    target fileTree(x)")), "src/X.java", bad, &[]),
        // A subproject does not inherit settings outside the parent's `allprojects`
        ("build.gradle", spotless(eclipse), "sub/src/X.java", bad, &[]),
        ("build.gradle", format!("allprojects {{\n{}\n}}", spotless(eclipse)), "sub/src/X.java", bad, &["3:eclipse/tabulation.size"]),
        ("build.gradle", spotless("googleJavaFormat()"), "src/X.java", bad, &["3:google-java-format/indent"]),
        ("build.gradle", spotless("googleJavaFormat('1.8').aosp()"), "src/X.java", bad, &[]),
        ("build.gradle", "checkstyle {\n  configFile = rootProject.file('./style/my_checks.xml')\n}\n".into(), "src/X.java", bad, &["1:checkstyle/AvoidStarImport"]),
        ("build.gradle", "checkstyle {\n  configFile = file(\"${rootDir}/style/my_checks.xml\")\n}\n".into(), "src/X.java", "import a.*;\nclass X {\n  int a;;\n}\n", &["1:checkstyle/AvoidStarImport", "3:checkstyle/Indentation"]),
        ("build.gradle", "checkstyle {\n  configFile = file('style/my_checks.xml')\n}\n".into(), "src/XGen.java", bad, &[]),
        ("build.gradle", "checkstyle {\n  configFile = file('style/my_checks.xml')\n  ignoreFailures = true\n}\n".into(), "src/X.java", bad, &[]),
        ("build.gradle", "checkstyle {\n  configFile = file('style/none.xml')\n}\n".into(), "a.rb", "x\n", &[]),
        // Without formatter settings, only the built-in defaults remain
        ("build.gradle", "plugins { id 'java' }\n".into(), "src/X.java", bad, &[]),
    ];
    for (i, (name, body, file, src, want)) in cases.iter().enumerate() {
        let d = dir(&format!("gradle-{i}"));
        put(&d, name, body);
        put(&d, "settings.gradle", "");
        put(&d, "sub/build.gradle", "plugins { id 'java' }\n");
        put(&d, "style/google.xml", ECLIPSE);
        put(&d, "style/my_checks.xml", CHECKS);
        let path = put(&d, file, src);
        let l = Linter::new(Options::default()).unwrap();
        let r = l.run(vec![Input { path: path.clone(), ..Default::default() }]);
        assert_eq!(describe(&r[0].outcome), *want, "case {i}: {body}\n{src}\n{:?}", l.resolve(&path).map(|r| r.unsupported.clone()));
    }
}

#[test]
fn scripts() {
    check("scripts", &[
        ("", "", "a.sh", "if a; then\n  b\ndone\n", &["3:syntax expected `fi` to close `if` from line 1, found `done`"]),
        ("", "", "a.sh", "case $x in\n  a) b ;;\n", &["1:syntax `case` is never closed: add `esac`"]),
        ("", "", "a.sh", "cat <<EOF\n$(a\nEOF\n", &["2:syntax unclosed `$(`: add `)`"]),
        ("", "", "a.sh", "echo done fi esac }\n", &[]),
        // Without an extension, the shebang decides. Shells with a different grammar are skipped
        ("", "", "pre-commit", "#!/usr/bin/env bash\nfor x in a; do\n", &["2:syntax `do` is never closed: add `done`"]),
        ("", "", "LICENSE", "it's (\n", &["skipped"]),
        ("", "", "a.sh", "#!/bin/zsh\nfor x (a) {\n", &["skipped"]),
        ("", "", "build.gradle", "a {\n  b 'c\n}\n", &["2:syntax unterminated string: add the closing quote"]),
        ("", "", "Jenkinsfile", "pipeline {\n", &["1:syntax `{` is never closed: add `}`"]),
    ]);
}

#[test]
fn python_go() {
    check("ruff", &[
        ("pyproject.toml", "[tool.ruff]\nline-length = 20\n[tool.ruff.lint]\nselect = [\"E\", \"W\", \"T20\"]\nignore = [\"E722\"]\n", "a.py", "try:\n    print(a == None)  # noqa: T201\nexcept:\n    x = 1  \n    y = aaaaaaaaaa + bbbbbbbb\n", &["2:ruff/E711", "4:ruff/W291", "5:ruff/E501"]),
        ("ruff.toml", "lint.select = [\"E\", \"T\"]\nline-length = 10\n", "a.py", "try:\n    a\nexcept:\n    raise\nprint(1, file=f)\ny = a + b + c + d\nx = \"\"\"\naaaaaa aaaaaaa aaa\n\"\"\"  # noqa: E501\n", &["6:ruff/E501"]),
        ("ruff.toml", "", "a.py", "from x import *\nif a is 'b': pass\nprint(1)\n", &["1:ruff/F403", "2:ruff/F632"]),
        ("ruff.toml", "[lint.per-file-ignores]\n\"a.py\" = [\"F403\"]\n", "a.py", "from x import *\n", &[]),
        ("pyproject.toml", "[project]\nname = \"x\"\n", "a.py", "from x import *\nbreakpoint()\n", &["2:astint/no-debug"]),
    ]);
    check("golangci", &[
        (".golangci.yml", "version: \"2\"\nlinters:\n  enable: [lll, gochecknoinits, forbidigo]\n  settings:\n    lll:\n      line-length: 30\nformatters:\n  enable: [gofmt]\n", "a.go", "package a\n\nfunc init() {\n  fmt.Println(1)\n\tx := \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n}\n\nfunc f() { //nolint:lll,forbidigo\n\tfmt.Println(\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaa\")\n}\n", &["3:golangci-lint/gochecknoinits", "4:golangci-lint/gofmt", "4:golangci-lint/forbidigo", "5:golangci-lint/lll"]),
        (".golangci.yml", "linters:\n  enable: [forbidigo, gochecknoinits]\nissues:\n  exclude-rules:\n    - path: _test\\.go\n      linters: [forbidigo]\n", "a.go", "package a; func init() {\n\tfmt.Println(1)\n}\n", &["1:golangci-lint/gochecknoinits"]),
        (".golangci.yml", "linters:\n  enable: [gochecknoinits]\n", "a.go", "// Code generated by x. DO NOT EDIT.\npackage a; func init() {\n}\n", &[]),
    ]);
}

#[test]
fn rust_java() {
    check("clippy", &[
        ("Cargo.toml", "[package]\nname = \"a\"\n[lints.clippy]\ndbg_macro = \"deny\"\ntodo = { level = \"warn\", priority = 1 }\n[lints.rust]\nunsafe_code = \"forbid\"\n", "src/a.rs", "fn f() { dbg!(1); todo!(); unsafe { g() } }\nmacro_rules! m { () => { dbg!(1) } }\n#[cfg(test)]\nmod t { fn f() { dbg!(1); } }\n", &["1:clippy/dbg_macro", "1:clippy/todo", "1:clippy/unsafe_code"]),
        ("Cargo.toml", "[lints]\nworkspace = true\n[workspace.lints.clippy]\ntodo = \"deny\"\n", "src/a.rs", "fn f() { todo!() }\n", &["1:clippy/todo"]),
        ("rustfmt.toml", "hard_tabs = true\n", "src/a.rs", "fn f() {\n    x!(\n  1);\n}\n", &["2:rustfmt/hard_tabs"]),
    ]);
    let cs = |m: &str| format!("<?xml version=\"1.0\"?>\n<!DOCTYPE module PUBLIC \"-//Checkstyle//DTD Checkstyle Configuration 1.3//EN\" \"https://checkstyle.org/dtds/configuration_1_3.dtd\">\n<module name=\"Checker\"><property name=\"severity\" value=\"warning\"/>{m}</module>");
    let a = cs("<module name=\"LineLength\"><property name=\"max\" value=\"40\"/></module><module name=\"FileTabCharacter\"/><module name=\"TreeWalker\"><module name=\"AvoidStarImport\"/><module name=\"EmptyStatement\"><property name=\"severity\" value=\"error\"/></module><module name=\"StringLiteralEquality\"/></module>");
    let b = cs("<module name=\"TreeWalker\"><module name=\"AvoidStarImport\"><property name=\"excludes\" value=\"java.io\"/></module><module name=\"EmptyStatement\"/><module name=\"SuppressionCommentFilter\"><property name=\"offCommentFormat\" value=\"OFF\"/></module></module>");
    check("checkstyle", &[
        ("config/checkstyle/checkstyle.xml", &a, "src/A.java", "import aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.b.*;\nclass A {\n\tvoid f() { for (;;) { g();; } }\n  boolean b = a == \"b\" || a == \"b\".length();\n}\n", &["1:checkstyle/AvoidStarImport", "3:checkstyle/FileTabCharacter", "3:checkstyle/EmptyStatement", "4:checkstyle/LineLength", "4:checkstyle/StringLiteralEquality"]),
        ("checkstyle.xml", &b, "A.java", "import java.io.*;\nclass A { int a;; }\n", &[]),
    ]);
}

#[test]
fn php() {
    check("phpcs", &[
        ("phpcs.xml", "<ruleset><rule ref=\"PSR12\"/><rule ref=\"Generic.Files.LineLength\"><properties><property name=\"absoluteLineLimit\" value=\"30\"/></properties></rule><rule ref=\"Generic.Arrays.DisallowLongArraySyntax\"/></ruleset>", "a.php", "<?php\n$a = array(1);  \n\t$b = 'aaaaaaaaaaaaaaaaaaaaaaaaaaa';\n", &["2:phpcs/Generic.Arrays.DisallowLongArraySyntax", "2:phpcs/Squiz.WhiteSpace.SuperfluousWhitespace", "3:phpcs/Generic.Files.LineLength", "3:phpcs/Generic.WhiteSpace.DisallowTabIndent"]),
        ("phpcs.xml", "<ruleset><rule ref=\"PSR12\"><exclude name=\"Generic.WhiteSpace.DisallowTabIndent.TabsUsed\"/></rule><exclude-pattern>*/lib/*</exclude-pattern></ruleset>", "a.php", "<?php\n\t$a = 1;\n?>\n", &["3:phpcs/PSR2.Files.ClosingTag"]),
        ("phpcs.xml", "<ruleset><rule ref=\"PSR12\"/><exclude-pattern>*/lib/*</exclude-pattern></ruleset>", "x/lib/a.php", "<?php\n\t$a = 1;\n", &[]),
    ]);
    let fixer = "<?php\n$finder = PhpCsFixer\\Finder::create()->in(__DIR__ . '/src')->exclude('gen');\nreturn (new PhpCsFixer\\Config())->setRules(['@PSR12' => true, 'array_syntax' => ['syntax' => 'short'], 'single_quote' => true, 'no_closing_tag' => false])->setFinder($finder);\n";
    check("php-cs-fixer", &[
        (".php-cs-fixer.dist.php", fixer, "src/a.php", "<?php\n$a = array(\"b\", \"$c\");\n\n", &["2:php-cs-fixer/array_syntax", "2:php-cs-fixer/single_quote", "3:php-cs-fixer/single_blank_line_at_eof"]),
        (".php-cs-fixer.dist.php", fixer, "src/gen/a.php", "<?php\n$a = array();\n", &[]),
        (".php-cs-fixer.dist.php", fixer, "lib/a.php", "<?php\n$a = array();\n", &[]),
        (".php-cs-fixer.php", "<?php return (new Config())->setRules(['array_syntax' => true])->setFinder(Finder::create()->in($dirs));", "a.php", "<?php\n$a = array();\n", &[]),
    ]);
}

fn cli(d: &Path, args: &[&str], stdin: &str) -> (i32, String) {
    use std::io::Write;
    let mut c = Command::new(bin())
        .args(args)
        .current_dir(d)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = c.stdin.take().unwrap().write_all(stdin.as_bytes());
    let o = c.wait_with_output().unwrap();
    (o.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

#[test]
fn exit_codes() {
    let d = dir("cli");
    put(&d, "eslint.config.js", "export default [{ rules: { 'no-var': 2, 'no-console': 1 } }]");
    put(&d, "ok.js", "a\n");
    put(&d, "bad.js", "var a\n");
    put(&d, "warn.js", "console.log(1)\n");
    put(&d, "syntax.js", "f(\n");
    fs::write(d.join("sjis.js"), b"// \x83\x5c\x83\x7b\n").unwrap();
    fs::write(d.join("euc.js"), b"// \xa5\xbd\xa1\xa1\nvar a\n").unwrap();
    put(&d, "x/broken.toml", "a = [");
    put(&d, "x/ruff.toml", "a = [");
    put(&d, "x/a.py", "a\n");
    put(&d, "list", "ok.js\nwarn.js\n");
    let code = |args: &[&str]| cli(&d, args, "").0;
    assert_eq!(code(&["ok.js"]), 0);
    assert_eq!(code(&["warn.js"]), 0);
    assert_eq!(code(&["--error-on-warnings", "warn.js"]), 1);
    assert_eq!(code(&["ok.js", "bad.js"]), 1);
    assert_eq!(code(&["bad.js", "syntax.js"]), 2);
    assert_eq!(code(&["syntax.js", "missing.js"]), 3);
    assert_eq!(code(&["sjis.js"]), 3);
    assert_eq!(code(&["euc.js"]), 1);
    assert_eq!(code(&["x/a.py"]), 3);
    assert_eq!(code(&["--unknown"]), 3);
    assert_eq!(code(&["--files-from", "list"]), 0);
    assert_eq!(cli(&d, &["--files-from", "-"], "ok.js\0bad.js\0").0, 1);
    let (c, out) = cli(&d, &["--stdin-filename", "src/new.js"], "let a\nvar b\n");
    assert_eq!((c, out.lines().next().unwrap()), (1, "src/new.js:2:1: error[eslint/no-var] use `let` or `const` instead of `var`"));
    put(&d, "other.json", "{ \"rules\": { \"no-debugger\": 2 } }");
    assert_eq!(code(&["--config", "eslint=other.json", "bad.js"]), 0);
    assert_eq!(code(&["--config", "other.json", "bad.js"]), 3);
}

/// Nothing to say costs nothing. Something a tool can fix costs one command, however many problems there are.
#[test]
fn output_says_what_to_do() {
    let d = dir("output");
    put(&d, "web/.prettierrc", "{}");
    put(&d, "web/ok.js", "a;\n");
    put(&d, "web/a.js", "f('b');\ng('c');  \n");
    put(&d, "web/d e.js", "f('b');\n");
    put(&d, "web/f.js", "f(\n");
    assert_eq!(cli(&d, &["web/ok.js"], ""), (0, String::new()));
    let (c, out) = cli(&d, &["web/a.js", "web/d e.js"], "");
    assert_eq!((c, out.as_str()), (1, "error[fix] 2 files can be fixed by running:\n  (cd web && npx prettier --write a.js 'd e.js')\n"));
    assert_eq!(cli(&d.join("web"), &["a.js"], "").1, "error[fix] 1 file can be fixed by running:\n  npx prettier --write a.js\n");
    assert_eq!(cli(&d, &["web/f.js"], ""), (2, "web/f.js:1:2: error[syntax] `(` is never closed: add `)`\n".into()));
}

/// Each repository follows its own settings, even when several are mixed in one directory.
#[test]
fn directories() {
    let d = dir("walk");
    for p in ["a", "b"] {
        fs::create_dir_all(d.join(p).join(".git")).unwrap();
    }
    put(&d, "a/.eslintrc.json", "{ \"rules\": { \"no-var\": 2 } }");
    put(&d, "a/.gitignore", "/dist/\n");
    put(&d, "a/x/ng.js", "var a\n");
    put(&d, "a/dist/ng.js", "var a\n");
    put(&d, "a/node_modules/p/ng.js", "f(\n");
    put(&d, "a/lib.min.js", "f(\n");
    put(&d, "a/.cache/ng.js", "f(\n");
    put(&d, "a/.github/ng.yml", "a: [\n");
    put(&d, "b/ok.js", "var a\n");
    put(&d, "b/ruff.toml", "a = [");
    put(&d, "b/a.py", "a\n");
    // A nested repository is independent, even if the outer one lists it in `.gitignore`
    fs::create_dir_all(d.join("a/repos/c/d/.git")).unwrap();
    fs::write(d.join("a/.gitignore"), "/dist/\n/repos/*\n").unwrap();
    put(&d, "a/repos/ng.js", "f(\n");
    put(&d, "a/repos/c/d/.gitignore", "*.gen.js\n!keep.gen.js\n");
    put(&d, "a/repos/c/d/ng.js", "f(\n");
    put(&d, "a/repos/c/d/x.gen.js", "f(\n");
    put(&d, "a/repos/c/d/keep.gen.js", "f(\n");
    let (c, out) = cli(&d, &["."], "");
    // Separators depend on the OS
    let out = out.replace('\\', "/");
    let mut lines: Vec<&str> = out.lines().map(|l| l.split(": ").next().unwrap()).collect();
    lines.sort();
    assert_eq!((c, lines), (3, vec!["a/.github/ng.yml:2:1", "a/repos/c/d/keep.gen.js:1:2", "a/repos/c/d/ng.js:1:2", "a/x/ng.js:1:1", "astint", "b/ruff.toml:1:6"]), "{out}");
    let (_, out) = cli(&d, &["--summary", "."], "");
    let out = out.replace('\\', "/");
    assert!(out.starts_with("8 files: 4 with syntax errors, 1 with problems, 1 unreadable\n") && out.contains("\na\n  3 files: 1 with syntax errors, 1 with problems") && out.contains("1 eslint/no-var"), "{out}");
    assert_eq!(cli(&d, &["a", "b/ok.js"], "").0, 2);
    // The `.gitignore` above still applies when starting halfway down
    put(&d, "a/x/.gitignore", "ng.js\n");
    assert_eq!(cli(&d, &["a/x"], "").0, 0);
}

/// Rules and token patterns can both be added, so a new linter needs only a TOML file.
#[test]
fn custom_adapter() {
    let d = dir("adapter");
    put(&d, "my.toml", "name = \"mylint\"\nextensions = [\"go\"]\n[[source]]\nfiles = [\".mylint.json\"]\nformat = \"json\"\n[[enable]]\npath = \"checks\"\nstyle = \"list\"\n[[rule]]\nname = \"no-goto\"\nmessage = \"use a loop\"\nmatch = [\"goto $W\"]\n");
    put(&d, ".mylint.json", "{ \"checks\": [\"no-goto\", \"other\"] }");
    put(&d, "a.go", "package a; func f() {\n\tgoto L\n}\n");
    let (c, out) = cli(&d, &["--adapter", "my.toml", "a.go"], "");
    assert_eq!(c, 1, "{out}");
    assert!(out.contains("a.go:2:2: error[mylint/no-goto]"));
    let (_, out) = cli(&d, &["config", "--adapter", "my.toml", "a.go"], "");
    assert!(out.contains("mylint/other: not supported by astint") || cli(&d, &["a.go"], "").0 == 0, "{out}");
}

/// A typo in a check name or a pattern would go unnoticed until it is used.
#[test]
fn builtin_adapters_are_valid() {
    let known = ["max-line-length", "trailing-space", "final-newline", "indent", "indent-size", "quotes", "conflict-marker", "php-closing-tag"];
    let all = astint::adapter::builtin();
    assert_eq!(all.len(), 14);
    for a in &all {
        for r in &a.rules {
            match &r.check {
                Some(c) => assert!(known.contains(&c.as_str()) && r.patterns.is_empty(), "{}/{}", a.name, r.name),
                None => assert!(!r.patterns.is_empty(), "{}/{}", a.name, r.name),
            }
            assert!(!r.message.is_empty(), "{}/{}", a.name, r.name);
        }
    }
}

/// Checks one file in a directory with several configs.
fn found(d: &Path, file: &str) -> Vec<String> {
    let l = Linter::new(Options::default()).unwrap();
    describe(&l.run(vec![Input { path: d.join(file), ..Default::default() }])[0].outcome)
}

#[test]
fn configs_are_found_like_the_real_tools_do() {
    let d = dir("search");
    let rules = |r: &str| format!("{{ \"rules\": {{ {r} }} }}");
    // `.eslintrc` files add up, the nearer one wins, and patterns are relative to the file they are in
    put(&d, "rc/.eslintrc.json", "{ \"rules\": { \"no-var\": 2, \"no-alert\": 2 }, \"overrides\": [{ \"files\": \"a/b/*.js\", \"rules\": { \"no-eval\": 2 } }] }");
    put(&d, "rc/a/.eslintrc.json", &rules("\"no-alert\": 0, \"no-debugger\": 2"));
    let src = "var a\nalert(1)\neval(1)\ndebugger\n";
    put(&d, "rc/a/b/x.js", src);
    assert_eq!(found(&d, "rc/a/b/x.js"), ["1:eslint/no-var", "3:eslint/no-eval", "4:eslint/no-debugger"]);
    put(&d, "rc/r/.eslintrc.json", "{ \"root\": true, \"rules\": { \"no-debugger\": 2 } }");
    put(&d, "rc/r/x.js", src);
    assert_eq!(found(&d, "rc/r/x.js"), ["4:eslint/no-debugger"]);
    // Both formats add up in the same way, whichever is nearer
    put(&d, "flat/eslint.config.js", "export default [{ rules: { 'no-var': 2 } }]");
    put(&d, "flat/old/.eslintrc.json", &rules("\"no-alert\": 2"));
    put(&d, "flat/old/x.js", src);
    assert_eq!(found(&d, "flat/old/x.js"), ["1:eslint/no-var", "2:eslint/no-alert"]);
    put(&d, "flat/old/.eslintrc.json", &rules("\"no-var\": 0"));
    assert_eq!(found(&d, "flat/old/x.js"), [""; 0]);
    put(&d, "rc/new/eslint.config.js", "export default [{ rules: { 'no-alert': 0, 'no-debugger': 2 } }]");
    put(&d, "rc/new/x.js", src);
    assert_eq!(found(&d, "rc/new/x.js"), ["1:eslint/no-var", "4:eslint/no-debugger"]);
    // Other linters too, setting by setting
    put(&d, "py/ruff.toml", "line-length = 10\n[lint]\nselect = [\"E501\", \"T201\"]\n");
    put(&d, "py/a/ruff.toml", "line-length = 20\n");
    put(&d, "py/b/ruff.toml", "lint.select = [\"E501\"]\n");
    for (file, want) in [("py/a/x.py", &["1:ruff/T201"][..]), ("py/b/x.py", &["1:ruff/E501"])] {
        put(&d, file, "print(a) or b or c\n");
        assert_eq!(found(&d, file), want);
    }
    // A formatter reads one config only, so its command could not fix anything taken from another
    put(&d, "fmt/.prettierrc", "{ \"tabWidth\": 4 }");
    put(&d, "fmt/a/.prettierrc", "{ \"semi\": true }");
    put(&d, "fmt/a/x.js", "if (a) {\n  b();\n}\n");
    assert_eq!(found(&d, "fmt/a/x.js"), [""; 0]);
    // A crate takes lints from the workspace only if it says so
    put(&d, "ws/Cargo.toml", "[workspace]\nmembers = [\"m\", \"n\"]\n[lints.clippy]\ntodo = \"deny\"\n[workspace.lints.clippy]\ntodo = \"deny\"\n");
    put(&d, "ws/m/Cargo.toml", "[package]\nname = \"m\"\n");
    put(&d, "ws/n/Cargo.toml", "[package]\nname = \"n\"\n[lints]\nworkspace = true\n");
    for (file, want) in [("ws/m/src/a.rs", &[][..]), ("ws/n/src/a.rs", &["1:clippy/todo"])] {
        put(&d, file, "fn f() { todo!() }\n");
        assert_eq!(found(&d, file), want);
    }
    // A Gradle subproject inherits only from `subprojects`
    put(&d, "gr/cs.xml", "<module name=\"Checker\"><module name=\"FileTabCharacter\"/></module>");
    put(&d, "gr/build.gradle", "checkstyle { configFile = file(\"cs.xml\") }\n");
    put(&d, "gr/m/build.gradle", "");
    put(&d, "gr/m/A.java", "class A {\n\tint a;\n}\n");
    assert_eq!(found(&d, "gr/m/A.java"), [""; 0]);
    put(&d, "gr/build.gradle", "subprojects { checkstyle { configFile = file(\"cs.xml\") } }\n");
    assert_eq!(found(&d, "gr/m/A.java"), ["2:checkstyle/FileTabCharacter"]);
}

/// A formatter has no opinion on `debugger`, so its config must not turn the built-in checks off.
#[test]
fn builtin_checks_without_a_linter() {
    let d = dir("no-linter");
    put(&d, ".prettierrc", "{}");
    put(&d, ".prettierignore", "gen/\n");
    put(&d, "a.js", "debugger;\n");
    put(&d, "gen/a.js", "debugger;\n");
    assert_eq!(found(&d, "a.js"), ["1:astint/no-debug"]);
    assert_eq!(found(&d, "gen/a.js"), [""; 0]);
    put(&d, "eslint.config.js", "export default []");
    assert_eq!(found(&d, "a.js"), [""; 0]);
}

#[test]
fn own_config() {
    let d = dir("own");
    // Like a home directory, with a repository inside
    put(&d, ".astint.toml", "disable = [\"astint/no-debug\"]\nexclude = [\"*.gen.js\"]\n[enable]\n\"eslint/no-var\" = \"warn\"\n\"eslint/no-alert\" = \"error\"\n\"eslint/max-len\" = [\"error\", { code = 20 }]\n\"prettier/tabWidth\" = { tabWidth = 4 }\n\"ruff/T201\" = \"error\"\n[[rule]]\nname = \"no-sleep\"\nlangs = [\"js\"]\nmatch = [\"sleep (_)\"]\nmessage = \"use `wait`\"\n[[rule]]\nname = \"no-foo\"\nmatch = [\"foo\"]\nmessage = \"no foo\"\n");
    let src = "var a; debugger\nalert(1)\nsleep(1); foo\nif (aaaaaaaaaaaaaaaaaaaaaaaa) {\n  b\n}\n";
    put(&d, "x/a.js", src);
    assert_eq!(found(&d, "x/a.js"), ["1:eslint/no-var", "2:eslint/no-alert", "3:astint/no-sleep", "3:astint/no-foo", "4:eslint/max-len", "5:prettier/tabWidth"]);
    put(&d, "x/a.gen.js", "f(\n");
    assert_eq!(found(&d, "x/a.gen.js"), ["skipped"]);
    // The real config wins, even where it only turns something off. A formatter decides everything about layout
    put(&d, "x/.eslintrc.json", "{ \"rules\": { \"no-alert\": 0 } }");
    put(&d, "x/.prettierrc", "{}");
    assert_eq!(found(&d, "x/a.js"), ["1:eslint/no-var", "3:astint/no-sleep", "3:astint/no-foo"]);
    let (_, out) = cli(&d, &["config", "x/a.js"], "");
    assert!(out.contains("eslint/no-alert: ") && out.contains("prettier/tabWidth: ") && out.replace('\\', "/").contains("own/.astint.toml"), "{out}");
    // The nearer file wins, and the rest of the one above stays
    put(&d, "x/.astint.toml", "disable = [\"eslint\", \"astint/no-foo\"]\nexclude = [\"!a.gen.js\"]\n[enable]\n\"astint/no-debug\" = \"error\"\n[[rule]]\nname = \"no-sleep\"\nseverity = \"warn\"\nmatch = [\"sleep\"]\nmessage = \"zzz\"\n");
    assert_eq!(found(&d, "x/a.js"), ["1:astint/no-debug", "3:astint/no-sleep"]);
    assert_eq!(found(&d, "x/a.gen.js").len(), 1);
    assert!(found(&d, "x/a.gen.js")[0].contains("syntax"));
    // Ruff's own way to leave a rule out counts as a decision too
    put(&d, "p/a.py", "print(1)\n");
    put(&d, "p/ruff.toml", "");
    assert_eq!(found(&d, "p/a.py"), ["1:ruff/T201"]);
    put(&d, "p/ruff.toml", "lint.ignore = [\"T20\"]");
    assert_eq!(found(&d, "p/a.py"), [""; 0]);
    // An adapter kept in the repository
    put(&d, "g/tools/my.toml", "name = \"mylint\"\nextensions = [\"go\"]\n[[source]]\nfiles = [\".mylint.json\"]\nformat = \"json\"\n[[enable]]\npath = \"checks\"\nstyle = \"list\"\n[[rule]]\nname = \"no-goto\"\nmessage = \"use a loop\"\nmatch = [\"goto $W\"]\n");
    put(&d, "g/.astint.toml", "adapters = [\"tools/my.toml\"]\n");
    put(&d, "g/.mylint.json", "{ \"checks\": [\"no-goto\"] }");
    put(&d, "g/s/a.go", "package a; func f() {\n\tgoto L\n}\n");
    assert_eq!(found(&d, "g/s/a.go"), ["2:mylint/no-goto"]);
}

#[test]
fn mistakes_in_own_config_are_reported() {
    let d = dir("own-errors");
    put(&d, "a.js", "a\n");
    put(&d, "ng.js", "f(\n");
    for (config, want) in [
        ("tabWidth = 2", "unknown field"),
        ("level = \"none\"", "unknown variant"),
        ("disable = [\"pretier\"]", "there is no tool named `pretier`"),
        ("[enable]\n\"eslint/no-vra\" = \"error\"", "does not have this rule"),
        ("[enable]\n\"eslint/no-var\" = \"eror\"", "cannot read this setting"),
        ("[enable]\n\"eslint/max-len\" = [\"error\", { cod = 1 }]", "option `cod` is not supported"),
        ("[[rule]]\nname = \"x\"\nmessage = \"y\"", "`match` is required"),
        ("[[rule]]\nname = \"x\"\nmessage = \"y\"\nmatch = [\"a\"]\nlangs = [\"javascript\"]", "unknown language `javascript`"),
        ("[[rule]]\nname = \"x\"\nmessage = \"y\"\nmatch = [\"$W\"]", "must start with a literal token"),
        ("adapters = [\"missing.toml\"]", "missing.toml"),
        ("[doc]\npython = \"goggle\"", "unknown variant"),
        ("[files.\"src/\"]\nlevle = \"off\"", "files.\"src/\": unknown field `levle`"),
        ("[files.\"src/\"]\ndoc.python = \"goggle\"", "unknown variant"),
        ("exclude_from = [\".missing\"]", ".missing"),
        ("exclude_from = [\"../.gitignore\"]", "must be in this directory or below it"),
        ("[[pair]]\nname = \"p\"\nmessage = \"m\"\nexpect = \"a > b\"\na = {}\nb = {}", "`expect` must be"),
        ("[[pair]]\nname = \"p\"\nmessage = \"m\"\nexpect = \"a = b\"\na = {}\nb = {}", "both sides need `from`"),
    ] {
        put(&d, ".astint.toml", config);
        let (c, out) = cli(&d, &["a.js"], "");
        assert!(c == 3 && out.contains(want) && out.contains(".astint.toml"), "{config}: {c} {out}");
    }
    // Someone else's broken config does not hide broken syntax
    put(&d, ".astint.toml", "");
    put(&d, ".prettierrc", "{ broken");
    assert_eq!(cli(&d, &["ng.js"], "").0, 2);
    // Unless the tool is not used at all
    assert_eq!(cli(&d, &["a.js"], "").0, 3);
    put(&d, ".astint.toml", "disable = [\"prettier\"]");
    assert_eq!(cli(&d, &["a.js"], ""), (0, String::new()));
}

/// Something only one person insists on, for every repository on their machine.
#[test]
fn a_public_class_needs_a_doc_comment() {
    let d = dir("own-doc");
    put(&d, ".astint.toml", "[[rule]]\nname = \"javadoc\"\nlangs = [\"java\"]\nmatch = [\"public class $W\", \"public final class $W\"]\nunless_comment = [\"/**\"]\nmessage = \"add a Javadoc comment to this class\"\n");
    for (src, want) in [
        ("import a.B;\n\npublic class A {}\n", &["3:astint/javadoc"][..]),
        ("/** Does it. */\npublic class A {}\n", &[]),
        ("/**\n * Does it.\n */\n@X(names = {\"a\"})\n@Y\npublic final class A {}\n", &[]),
        ("/* License */\n// note\n@Y\npublic class A {}\n", &["4:astint/javadoc"]),
        // The comment belongs to something else
        ("/** The package. */\npackage a;\npublic class A {}\n", &["3:astint/javadoc"]),
        ("/** A. */\npublic class A {\n  /** f. */\n  void f() {}\n  public class B {}\n}\n", &["5:astint/javadoc"]),
        ("class A {}\n", &[]),
    ] {
        put(&d, "A.java", src);
        assert_eq!(found(&d, "A.java"), want, "{src}");
    }
}

/// Things that belong together, and are easily changed on one side only.
#[test]
fn pairs() {
    let d = dir("pairs");
    let doc = |expect: &str| format!("[[pair]]\nname = \"doc\"\nlangs = [\"java\"]\neach = \"method\"\na = {{ from = \"doc\", take = \"params\" }}\nb = {{ take = \"params\" }}\nexpect = \"{expect}\"\nmessage = \"{{name}} {{key}}\"\n");
    let java = "class A {\n  /**\n   * @param <T> t\n   * @param b x\n   * @param old x\n   */\n  @X(\"(\") public <T, U extends C<T>> Map<T, List<U>> f(final Map<T, U> a, @P(\"q\") int[] b, String... c) throws E {}\n  /** @param z a field */\n  int z = g(1);\n  /** @param n x */\n  A(int n) {}\n  /** @param astintIgnored x */ // astint-ignore\n  void h() {}\n}\n";
    put(&d, "A.java", java);
    for (expect, want) in [("a in b", &["5:astint/doc"][..]), ("a = b", &["5:astint/doc", "7:astint/doc", "7:astint/doc"])] {
        put(&d, ".astint.toml", &doc(expect));
        assert_eq!(found(&d, "A.java"), want, "{expect}");
    }
    assert!(cli(&d, &["A.java"], "").1.starts_with("A.java:5:13: error[astint/doc] old f\n"));

    put(&d, ".astint.toml", "[[pair]]\nname = \"rbs\"\neach = \"method\"\na = { take = \"params\" }\nb = { from = \"sig/**/*.rbs\", take = \"params\" }\nexpect = \"a accepts b\"\nmessage = \"{key}: {detail} ({other})\"\n");
    put(&d, "sig/x/a.rbs", "module M\n  class A < B[Integer]\n    # def ok: () -> void\n    def self.make: (Integer, ?String name) -> A\n    def ok: (Integer a, ?b: String) -> void\n          | () -> void\n    def keys: (id: Integer, ?note: String?) { (Integer) -> void } -> void\n    def []=: (Integer, String) -> void\n    def any: (?) -> untyped\n    def more: (Integer) -> void | ...\n    def twice: (Integer) -> void\n    def hash: (id: Integer) -> void\n    attr_reader gone: Integer\n    interface _I\n      def ok: (Integer, Integer, Integer) -> void\n    end\n  end\nend\nclass M::A\n  def twice: () -> void\nend\n");
    let ruby = |body: &str| format!("module M\n  class A\n    {body}\n  end\nend\n");
    for (body, want) in [
        ("def self.make(n, name = nil) = 1", ""),
        ("def self.make(n)\n    end", "M::A.make: it takes 1 positional arguments here, and 1 to 2 there"),
        ("class << self\n      def make(n, name)\n      end\n    end", "M::A.make: it takes 2 positional arguments here, and 1 to 2 there"),
        ("def ok(a = 1, b: 2)\n    end", ""),
        ("def ok(*, **)\n    end", ""),
        ("def ok(...)\n    end", ""),
        ("def ok(a, b: 2)\n    end", "M::A#ok: it takes 1 positional arguments here, and 0 there"),
        ("def ok a = 1, b: 2\n    end", ""),
        ("def keys(id:, note: nil, &blk)\n    end", ""),
        ("def keys(id:)\n    end", "M::A#keys: `note:` is only there"),
        ("def keys(id:, note:)\n    end", "M::A#keys: `note:` is required here, and optional there"),
        ("def keys(id:, note: 1, more:)\n    end", "M::A#keys: `more:` is required here, and not there"),
        ("def []=(k, v)\n    end", ""),
        ("def []=(k)\n    end", "M::A#[]=: it takes 1 positional arguments here, and 2 there"),
        // Nothing certain to compare with
        ("def any(a, b, c)\n    end", ""),
        ("def more(a, b, c)\n    end", ""),
        ("def twice(a, b, c)\n    end", ""),
        ("def hash(opts)\n    end", ""),
        ("def unknown(a, b, c)\n    end", ""),
        ("included do\n      def ok(a, b, c)\n      end\n    end", ""),
    ] {
        put(&d, "a.rb", &ruby(body));
        let (_, out) = cli(&d, &["a.rb"], "");
        let got = out.split_once("error[astint/rbs] ").map_or("", |x| x.1);
        assert_eq!(got.trim_end(), if want.is_empty() { String::new() } else { format!("{want} (sig/x/a.rbs)").replace('/', std::path::MAIN_SEPARATOR_STR) }, "{body}");
    }

    put(&d, ".astint.toml", "[[pair]]\nname = \"locale\"\na = { from = \"l/**/ja.yml\", take = \"keys\", root = \"ja\" }\nb = { from = \"l/**/en.yml\", take = \"keys\", root = \"en\" }\nexpect = \"a = b\"\nignore = [\"one\", \"x.only\"]\nmessage = \"{name} {other}\"\n");
    put(&d, "l/m/ja.yml", "ja:\n  a: x\n  \"b\": |\n    c: text\n  new:\n    d: 1\n  list:\n    - e: 1\n      f: 2\n  x:\n    only: 1\n");
    put(&d, "l/m/en.yml", "en:\n  a:\n    one: x\n  b: y\n  list:\n    - g: 1\n  x:\n    z: 1\n");
    assert_eq!(cli(&d, &["l"], ""), (1, "l/m/en.yml:8:5: error[astint/locale] x.z l/m/ja.yml\nl/m/ja.yml:5:3: error[astint/locale] new l/m/en.yml\n".replace("l/m/en.yml:8", &format!("{}:8", Path::new("l").join("m").join("en.yml").display())).replace("l/m/ja.yml:5", &format!("{}:5", Path::new("l").join("m").join("ja.yml").display()))));
    put(&d, "l/m/en.yml", "en:\n  <<: *base\n");
    assert_eq!(cli(&d, &["l/m/ja.yml"], ""), (0, String::new()));
}

/// The project says how its docstrings are written. Javadoc and PHPDoc have only one way.
#[test]
fn documented_parameters() {
    let d = dir("documented");
    let pair = "[[pair]]\nname = \"doc\"\neach = \"method\"\na = { from = \"doc\", take = \"params\" }\nb = { take = \"params\" }\nexpect = \"a in b\"\nmessage = \"{name}\"\n";
    let py = |sig: &str, doc: &str| format!("class A:\n    @x(1)\n    def f{sig}:\n        r\"\"\"Does it.\n\n{doc}\n        \"\"\"\n        return 1\n");
    let php = |doc: &str, sig: &str| format!("<?php\nclass A {{\n  /**\n   * {doc}\n   */\n  #[X(1)]\n  public static function &f({sig}\n}}\n");
    let google = "        Args:\n            a (int): x\n            old: x\n                deep: y\n\n            *rest: z\n\n        Returns:\n            other: x";
    let numpy = "        Parameters\n        ----------\n        a, old : int\n            deep : x\n        None\n\n        Returns\n        -------\n        other : int";
    let sphinx = "        :param int a: x\n        :param Dict[str, int] old: x `:param z:`\n        :param \\*rest: x\n        :type other: int\n        :keyword k: x\n        :return: x";
    for (file, src, want) in [
        ("a.py", py("(self, a: Dict[str, int] = {}, *, b=1) -> int", google), "old8 rest11"),
        ("a.py", py("(self, a, old, *rest)", google), ""),
        // It may be about something in `kwargs`
        ("a.py", py("(self, **kwargs)", google), ""),
        ("a.py", py("(self, a=lambda x, y: x)", google), ""),
        ("a.py", py("[T](self, a)", numpy), "old8"),
        ("a.py", py("(self, a)", sphinx), "old7 rest8"),
        ("a.py", "def f(a):\n    x = 1\n    \"\"\"\n    Args:\n        old: x\n    \"\"\"\n".into(), ""),
        // A class describes how to make one
        ("a.py", "class A:\n    \"\"\"A.\n\n    Args:\n        a: x\n        old: x\n    \"\"\"\n\n    b = 1\n\n    def g(self, old): pass\n\n    def __init__(self, a):\n        pass\n".into(), "old6"),
        ("a.py", "class A(B):\n    \"\"\"A.\n\n    Args:\n        a: x\n    \"\"\"\n".into(), ""),
        ("a.php", php("@param int $a x\n   * @param ?Foo|Bar<$this, callable(int $q): int> $old uses $other\n   * @param $b\n   * @return $z", "private readonly ?int $a = null, Foo|Bar &$b) {}"), "$old5"),
        ("a.php", php("@param array{\n   *   a: int, // $x\n   *   b: 'it)'\n   * } $old", ") {}"), "$old7"),
        // Not a name, but part of the description
        ("a.php", php("@param string the $old way", ") {}"), ""),
        ("A.java", "class A {\n  /** {@code\n   * @param no x\n   * { } }\n   * @param a x\n   * @param\n   *   old x\n   */\n  void f(int a) {}\n}\n".into(), "old7"),
        ("a.php", php("@param int $old", "string ...$c) {}"), ""),
        ("a.php", php("@param int $old", ") { return func_get_args(); }"), ""),
        ("a.php", php("@param int $old", "/* int $old */);"), ""),
        ("a.php", php("@param int $old\n   */\n  /** @param int $a", "int $a) {}"), ""),
        ("a.php", "<p><?php /** @param int $old */ foo($a); /** @param int $old */ $f = function ($a) {}; ?></p>\n".into(), ""),
    ] {
        let style = if src.contains("-----") { "numpy" } else if src.contains(":param") { "sphinx" } else { "google" };
        put(&d, ".astint.toml", &format!("[doc]\npython = \"{style}\"\n{pair}"));
        put(&d, file, &src);
        let (_, out) = cli(&d, &[file], "");
        let got: String = out.lines().map(|l| format!("{}{}", l.split("] ").nth(1).unwrap(), l.split(':').nth(1).unwrap())).collect::<Vec<_>>().join(" ");
        assert_eq!(got, want, "{src}\n{out}");
    }
    // Without a word from the project, PEP 257 applies: it has no way to write parameters
    let src = py("(self, a)", google);
    let problems = |config: &str, ruff: &str| {
        put(&d, ".astint.toml", &format!("{config}{pair}"));
        put(&d, "ruff.toml", ruff);
        put(&d, "a.py", &src);
        cli(&d, &["a.py"], "").1.lines().count()
    };
    assert_eq!(problems("", ""), 0);
    assert!(cli(&d, &["config", "a.py"], "").1.contains("docstrings: pep257, which does not say how to write parameters"));
    // Ruff may already know
    assert_eq!(problems("", "[lint.pydocstyle]\nconvention = \"google\"\n"), 2);
    assert_eq!(problems("[doc]\npython = \"numpy\"\n", "[lint.pydocstyle]\nconvention = \"google\"\n"), 0);
}

/// Settings for some of the files are a nearer config, without being a file of their own.
#[test]
fn own_config_by_pattern() {
    let d = dir("own-files");
    put(&d, ".astint.toml", "level = \"syntax\"\ndisable = [\"astint/no-debug\"]\n[files.\"src/\"]\nlevel = \"off\"\nenable.\"eslint/no-var\" = \"error\"\n[files.\"src/gen/\"]\nlevel = \"all\"\ndisable = [\"eslint/no-var\"]\n[files.\"*.x.js\"]\nenable.\"astint/no-debug\" = \"error\"\n[[rule]]\nname = \"foo\"\nfiles = [\"src/\", \"!src/gen/\"]\nmatch = [\"foo\"]\nmessage = \"no foo\"\n[[rule]]\nname = \"foo\"\nlangs = [\"python\"]\nmatch = [\"foo\"]\nmessage = \"no foo\"\n");
    let src = "var a = foo\ndebugger\n";
    for (file, want, level) in [
        ("a.js", &[][..], "Syntax"),
        ("src/a.js", &["1:eslint/no-var", "1:astint/foo"], "Off"),
        ("src/gen/a.js", &[], "All"),
        ("src/a.x.js", &["1:eslint/no-var", "1:astint/foo", "2:astint/no-debug"], "Off"),
    ] {
        put(&d, file, src);
        assert_eq!(found(&d, file), want, "{file}");
        assert_eq!(format!("{:?}", Linter::new(Options::default()).unwrap().level(&d.join(file)).unwrap().unwrap()), level, "{file}");
    }
    put(&d, "a.py", "foo\n");
    assert_eq!(found(&d, "a.py"), ["1:astint/foo"]);
    // A nearer file still wins
    put(&d, "src/.astint.toml", "disable = [\"eslint\"]\n");
    assert_eq!(found(&d, "src/a.js"), ["1:astint/foo"]);
}

/// Other tools already have lists of files that nobody writes by hand.
#[test]
fn ignore_files_can_be_imported() {
    let d = dir("exclude-from");
    put(&d, "docker/.keep", "");
    put(&d, ".astint.toml", "exclude = [\"!keep.gen.js\"]\nexclude_from = [\".gitignore\", \".dockerignore\", \"docker/web.dockerignore\"]\n");
    put(&d, ".gitignore", "# generated\n*.gen.js\ntmp/\n");
    put(&d, ".dockerignore", "  /top\n**/deep\nall/*\n! all/ok.js\nlast.js\n!last.js\n");
    put(&d, "docker/web.dockerignore", "x.js\n");
    for (file, skipped) in [
        ("a.js", false),
        ("s/a.gen.js", true),
        ("s/keep.gen.js", false),
        ("s/tmp/a.js", true),
        // Unlike in `.gitignore`, a name alone is only the one at the top
        ("top/a.js", true),
        ("s/top/a.js", false),
        ("s/deep/a.js", true),
        ("all/a.js", true),
        ("all/ok.js", false),
        ("last.js", false),
        ("docker/x.js", true),
        ("x.js", false),
    ] {
        put(&d, file, "a\n");
        assert_eq!(found(&d, file) == ["skipped"], skipped, "{file}");
    }
}
