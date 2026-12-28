# Building

You need a stable Rust toolchain. `mise.toml` selects one if you use [mise](https://mise.jdx.dev).

```sh
cargo build --release
cargo test --profile quick
```

The `quick` profile keeps optimizations but skips LTO, which makes repeated builds much faster.

## Tests

| File | Checks |
|---|---|
| `tests/tree.rs` | the tree can always be turned back into the original bytes; random damage never panics |
| `tests/lint.rs` | configs, rules, output and exit codes |
| `tests/mutation.rs` | typical mistakes in each format are caught |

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

## Windows

astint builds natively on Windows. From Linux or WSL, use [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) and [zig](https://ziglang.org):

```sh
rustup target add x86_64-pc-windows-gnu
cargo install cargo-zigbuild
cargo zigbuild --release --target x86_64-pc-windows-gnu
```

Under WSL you can start the resulting `.exe` directly. For repositories on a Windows drive it is much faster than the Linux build.
