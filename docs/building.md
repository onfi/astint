# Building

You need a stable Rust toolchain. `mise.toml` selects one if you use [mise](https://mise.jdx.dev).

```sh
cargo build --release
cargo test --profile quick
```

Run `cargo install --path .` to use your own build.

The `quick` profile keeps optimizations but skips LTO, which makes repeated builds much faster.

## Tests

| File | Checks |
|---|---|
| `tests/tree.rs` | the tree can always be turned back into the original bytes; random damage never panics |
| `tests/lint.rs` | configs, rules, output and exit codes |
| `tests/mutation.rs` | typical mistakes in each format are caught |
| `tests/setup.rs` | `astint install` and `uninstall`, in a temporary home directory |

## Development tools

```sh
# Read real files and look for false syntax errors
find ~/src -name '*.rb' | cargo run --profile quick --example corpus

# Print the syntax tree
cargo run --profile quick --example dump path/to/file

# See where the time goes
cargo run --profile quick --example profile path/to/dir
```

When changing a rule, run astint on code that the real tool already accepts. Any output there is a bug.

## Adding a language

A language that needs only a syntax check is one file in [`languages/`](../languages), written in the [EBNF of the XML specification](https://www.w3.org/TR/xml/#sec-notation). [`build/ebnf.rs`](../build/ebnf.rs) reads it, [`build/generate.rs`](../build/generate.rs) turns it into Rust structures, and [`src/lex/grammar.rs`](../src/lex/grammar.rs) runs those. A mistake in a grammar stops the build.

```
files    ::= '.sol'
comment  ::= '//' Line | '/*' (Char - '*/')* '*/'
string   ::= '"' (Escape | [^"\#xA])* '"' | "'" (Escape | [^'\#xA])* "'"
```

That is all of Solidity. Everything else comes from [`common.ebnf`](../languages/common.ebnf).

- Rules named `comment`, `string`, `char`, `block`, `group`, `interpolation`, `element`, `word` and so on become nodes of that kind.
- The first alternative that matches wins. `A - B` is `A` where `B` does not match.
- Once the first part of a `string`, `comment`, `group` or `block` has matched, the rest must follow. Otherwise it is a syntax error, and the last part is what the message suggests to add. Put whatever is needed to be sure into the first part.
- `<x: A>` remembers what `A` matched, and `<x>` expects the same text again, as at the end of a heredoc.
- `extends`, `only_if`, `otherwise`, `alternatives`, `quiet_if` and `preprocessor` are settings. Existing grammars show how they are used.

### Following a specification

A grammar like the one above only looks at how things pair up. `f(1 2)` passes. If the language has an official grammar under a license that allows it, write that down too, in [`languages/spec/`](../languages/spec): then a file either matches, or has a syntax error. The shallow grammar of the same name still comes first, as it explains brackets and strings best.

- The rule `skip` says what may come between tokens, such as spaces and comments.
- Rules in CamelCase are syntax. Rules in lower case are tokens, and only those can use `[…]` and `-`.
- Rules may start with themselves, as in `Expression ::= Expression binary_op UnaryExpr`.
- The order of alternatives does not matter for what is correct. If a text can be read in two ways, the tree has the first.
- `'' - '{'` is a token without any text, for places where no `{` may follow. `Spaced` stands for a place right after a space.
- `Newline`, `Indent` and `Dedent` make line breaks and indentation part of the syntax, as in Python.
- `terminated` lists the tokens after which a line break counts, for languages that have automatic semicolons.
- Messages use the names of the rules: "expected `Block`, found `y`".

[`build/lr.rs`](../build/lr.rs) turns the syntax into LALR(1) tables, and [`src/lex/strict.rs`](../src/lex/strict.rs) reads the file with them from left to right, once. Where the tables allow several ways to go on, all of them are followed side by side, and share what they have in common. This is known as a GLR parser. It is why most grammars can be written down as they are.

The build also generates a Rust type for each rule, with a method for each rule it is made of. `MethodDecl ::= 'func' Parameters identifier …` becomes:

```rust
let tree = astint::syntax::parse("go", src)?;
for m in tree.all::<go::MethodDecl>() {
    m.identifier();   // Option<go::Identifier>
    m.parameters();   // Option<go::Parameters>
}
```

Compare the result with the real compiler. Nothing that it accepts may be rejected:

| | Files | Rejected, though the real parser accepts them |
|---|---:|---:|
| Go, against `gofmt`: the Go repository | 10,623 | 3, which the specification does not allow |
| Java, against `javac`: Guava and Spring Framework | 12,506 | 0 |
| Java, against `javac`: its own tests, many of them broken on purpose | 6,932 | 20, such as `\u0022` in place of a quote |
| Python, against CPython 3.14: its standard library | 1,059 | 0 |
| Zig, against `zig ast-check` 0.15: its standard library | 946 | 0 |
| Lua, against `luac` 5.4: Neovim and the tests of Lua | 900 | 0 |
| RBS, against the `rbs` gem: its repository | 358 | 0 |
| GraphQL, against `graphql-js`: every query in its repository, also with random mistakes | 6,113 | 1, for a directive location that is not in the specification |
| TOML and JSON5: the correct files of their official tests | 266 and 114 | 0 |

Many specifications have been written down as grammars before: see [grammars-v4](https://github.com/antlr/grammars-v4). They are a good start, but each has its own license. Some, such as those of Bash, R, Nix and OCaml, do not allow a copy here. Put the license into `languages/spec/licenses/`.

### Testing

Add an example of tricky code to `tests/languages.rs`, or to `tests/syntax.rs` for a full grammar, then run astint on real projects in that language. Correct code must pass.

## Releasing

Push a tag such as `v0.1.0`. GitHub Actions builds the binaries for Linux, macOS and Windows, and publishes them once all of them are ready, together with the licenses of the dependencies. The Linux binaries need glibc 2.35 or later.

## Windows

astint builds natively on Windows. From Linux or WSL, use [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) and [zig](https://ziglang.org):

```sh
rustup target add x86_64-pc-windows-gnu
cargo install cargo-zigbuild
cargo zigbuild --release --target x86_64-pc-windows-gnu
```

Under WSL you can start the resulting `.exe` directly. For repositories on a Windows drive it is much faster than the Linux build.
