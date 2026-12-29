# Usage

```sh
astint src/a.ts app/views/b.html.erb   # files
astint .                               # directories, following .gitignore
astint --summary ~/work                # counts per repository
astint config src/a.ts                 # which rules apply, and which do not and why
```

Run `astint --help` for every option. To complete them with Tab:

```sh
astint completions bash > ~/.local/share/bash-completion/completions/astint
astint completions zsh > ~/.zfunc/_astint      # with ~/.zfunc in your fpath
astint completions fish > ~/.config/fish/completions/astint.fish
```

A directory may contain any number of repositories. Each file follows the config nearest to it, and for linters, whatever that one leaves open is taken from configs further up, such as one in your home directory. A repository nested inside another one is found even if the outer `.gitignore` excludes it.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | nothing to fix, or warnings only |
| 1 | problems found (`--error-on-warnings` includes warnings) |
| 2 | syntax errors |
| 3 | could not finish, for example because of a broken config |

When several apply, the highest one is returned.

## Hooks

To cover every repository on your machine at once, see [Getting started](getting-started.md). The examples below are for a single one.

### git commit

Run astint on the staged files first, and the real tools only if it passes:

```sh
#!/bin/sh
# .git/hooks/pre-commit
git diff --cached --name-only -z --diff-filter=ACMR | astint --files-from - || exit 1
npx lint-staged   # or whatever you run today
```

This reads the working tree. To check exactly what is staged, for example after `git add -p`, pass the content instead:

```sh
code=0
for f in $(git diff --cached --name-only --diff-filter=ACMR); do
  git show ":$f" | astint --stdin-filename "$f" || code=1
done
exit $code
```

`git commit --no-verify` skips hooks, so keep the real tools in CI.

### After an agent edits a file

[Getting started](getting-started.md#2-tell-your-agent-right-after-an-edit) covers Claude Code, Codex, Cursor, GitHub Copilot CLI and Antigravity.

For any other agent, run `astint <file>` from its after-edit hook, and hand the output back to the model when the exit code is 2. If the agent sends the same events as Claude Code, `astint hook claude-code` may work as it is: it reads the event from stdin, and exits with 2 and a message on stderr when the syntax is broken.

### On save

astint does not watch files. Combine it with a tool that does:

```sh
watchexec "git ls-files -mo --exclude-standard | astint --files-from -"
```

### CI

Run the real tools. They check everything astint does, and more.

## Languages

| | |
|---|---|
| Syntax, and the rules of your linters | JavaScript, TypeScript, JSX, Vue, HTML, CSS, SCSS, LESS, Python, Ruby, ERB, PHP, Java, JSP, Go, Rust, Groovy, shell, JSON, YAML, TOML |
| Syntax only | Ada, ABAP, Apex, C, C++, C#, Clojure, CMake, D, Dart, Dockerfile, Elixir, Emacs Lisp, Erlang, F#, Fortran (free form), GLSL, GraphQL, Haskell, HLSL, JSON5, Julia, Kotlin, Lisp, Scheme, Racket, Lua, MATLAB, Mojo, Nim, Nix, Objective-C, OCaml, Pascal, PowerShell, Prolog, Protocol Buffers, R, RBS, Scala, Solidity, SQL, Starlark, Swift, Tcl, Terraform, VHDL, Visual Basic, XML, Zig |

"Syntax" means brackets, blocks, strings, comments and tags, not the full grammar. Go, GraphQL, Java, JSON5, Lua, Python, RBS, TOML and Zig are checked against all of their grammar. Perl, SAS and assembly are not supported, as their syntax depends on running the program or has no public definition, and neither is COBOL, where it depends on columns.

To add one, see [Building](building.md#adding-a-language).

## Without a linter

If no linter is configured for a file, astint still checks syntax, unresolved merge conflicts and leftover debugging code such as `debugger` or `binding.pry`.

## `.astint.toml`

You do not need this file. What your team agreed on belongs in the config of the real linter, where everyone and every tool can see it. This one is for how astint behaves, and for what your team tolerates but you do not: a personal rule in `~/.astint.toml` works in every repository, without asking anyone else to follow it.

```toml
level = "syntax"                            # what the hooks stop for: all, syntax or off
exclude = ["legacy/", "*.gen.ts"]           # like .gitignore
exclude_from = [".dockerignore"]            # more of the same, from other files
disable = ["prettier", "astint/no-debug"]   # a whole tool, or one rule
adapters = ["tools/mylint.toml"]            # see "Adding a linter"

# Rules astint knows, by the name and with the options of the real tool
[enable]
"eslint/no-var" = "error"
"eslint/max-len" = ["error", { code = 120 }]
"ruff/T201" = "warn"

# Some of the files. The longest pattern that matches wins
[files."tests/"]
level = "off"

[doc]
python = "google"                           # how docstrings are written

# What only you insist on
[[rule]]
name = "javadoc"
langs = ["java"]
match = ["public class $W"]
unless_comment = ["/**"]
message = "add a Javadoc comment to this class"
```

Everything is optional. Paths start from the directory of the file.

**Where to put it.** Anywhere from the file up to `/`. All of them count, and the nearer one wins where they disagree, so `~/.astint.toml` can hold your defaults and a repository can override some of them. `astint level` sets the level for your clone only, and wins over both.

**When the real config disagrees**, the real config wins. A rule in `[enable]` applies only if the real tool's config says nothing about it, not even `off`. If the file has a formatter, the formatter decides everything about layout. `astint config <file>` shows what was left out, and why.

**Your own rules reach your agent.** Unlike other rules, a `[[rule]]` is reported right after an edit, not only at a commit. The agent learns about your taste exactly when it matters, instead of in every prompt. Both hooks look only at declarations someone is changing, so old code stays quiet until it is touched. Set `severity = "warn"` to keep one out of the agent hook, or `level = "syntax"` to keep all of them out.

**Some of the files.** `level`, `disable`, `enable` and `doc` can be set for a pattern under `[files."…"]`. A `[[rule]]` or `[[pair]]` takes `files = ["src/"]` next to `langs`.

**Lists that already exist.** `exclude_from` reads patterns from other files. `.dockerignore` follows the rules of Docker, where `foo` means only the one at the top; anything else is read like `.gitignore`. Directories you pass to astint follow `.gitignore` anyway.

In `match`, separate the tokens with spaces: `time . sleep (_)`. The first one must be literal. `$W`, `$S` and `$N` match a word, a string and a number; `(_)` matches any group in parentheses, and `{}` an empty block. Without `langs`, a rule applies to every language. The names are `js`, `ts`, `vue`, `vue-expr`, `html`, `css`, `python`, `ruby`, `rbs`, `php`, `java`, `groovy`, `go`, `rust`, `shell`, `json`, `yaml`, `toml`, and those of the files in [`languages/`](../languages). `unless_comment` accepts the code if a comment starting that way comes before it, even with annotations in between.

To allow one place, end the line with a comment containing `astint-ignore`.

### Things that belong together

Some mistakes are not in one place but between two: a parameter is renamed, and its documentation is not. A `[[pair]]` says what belongs together. This part is experimental, and may still change.

```toml
# Documented parameters exist, in Java, PHP and Python
[[pair]]
name = "param-doc"
each = "method"
a = { from = "doc", take = "params" }
b = { take = "params" }
expect = "a in b"
message = "`{name}` is not a parameter of `{key}`: fix or remove it"

# Methods can be called the way their RBS signatures say
[[pair]]
name = "rbs"
langs = ["ruby"]
each = "method"
a = { take = "params" }
b = { from = "sig/**/*.rbs", take = "params" }
expect = "a accepts b"
message = "`{key}` does not match {other}: {detail}"

# Two translations have the same keys
[[pair]]
name = "locale"
a = { from = "locales/**/ja.yml", take = "keys", root = "ja" }
b = { from = "locales/**/en.yml", take = "keys", root = "en" }
expect = "a = b"
ignore = ["one", "other"]
message = "`{name}` is missing in {other}: add it there, or remove it here"
```

| `expect` | Meaning |
|---|---|
| `a in b` | every name in `a` is also in `b`. Swap the sides to find what is undocumented instead of what is wrong |
| `a = b` | both have the same names |
| `a accepts b` | every way to call `b` also works for `a`: number of arguments, names of keywords, which are optional. Types are left to tools like Steep |

- `from` is `doc` for the documentation of a declaration, or a path from the directory of `.astint.toml`. `*` and `**` stand for the same text on both sides. Without it, the side is the file being checked.
- Documentation is Javadoc, PHPDoc, or a Python docstring. Python does not define how to write parameters, so the project has to say it: `google`, `numpy` or `sphinx`. If you already use `pydocstyle.convention` in Ruff, that is enough. Otherwise:

  ```toml
  [doc]
  python = "google"
  ```

  Without either, a docstring is read as PEP 257 defines it, a summary and some text, and its parameters are not compared.
- `take` is `params` (Java, PHP, Python and Ruby) or `keys` (JSON and YAML). `root` is the key to start from.
- Whatever cannot be found or read for certain is left alone: a method without a signature, `(?)`, documentation of a function that takes `**kwargs`, YAML with aliases.
- Editing an `.rbs` file does not check the Ruby code yet. Removing a key from a translation is reported in the other file, so only when that one is checked.

## Adding a linter

Each supported tool is one TOML file in [`adapters/`](../adapters), describing where its config lives and what its rules mean. List your own under `adapters` in `.astint.toml`, or pass it with `--adapter`:

```toml
name = "mylint"
extensions = ["go"]

[[source]]
files = [".mylint.json"]
format = "json"

[[enable]]
path = "checks"
style = "list"

[[rule]]
name = "no-goto"
message = "use a loop instead of `goto`"
match = ["goto $W"]
```

Rules are written as in `.astint.toml`. Write the message as an instruction: it is all the reader gets. If the real tool can fix the problem, add `fix = "mylint --fix {files}"`. If the tool is a formatter, add `formatter = true`. A formatter also needs `search = "nearest"` in its sources: see [Design](SPEC.md#configs).
