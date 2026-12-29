# astint

**Fail fast, as an agent.**

[日本語](docs/README.ja.md)

An agent that breaks a bracket in its second edit often finds out at the commit, twenty edits later. By then it has built on top of the mistake, and has to read its way back.

It could have known right away. Coding agents have hooks that run a command after every edit. Put a check there that takes milliseconds and no tokens, and a mistake fails on the spot, while the agent still remembers what it was doing.

```sh
astint install claude-code   # or codex, cursor, copilot, antigravity
```

Don't prompt for it. A line like "run the linter when you're done" costs tokens every time, and works only when the agent remembers. A hook always runs.

But a check that runs on every edit has to be one you never notice:

- **Silent when you're right.** No output, no tokens, a few milliseconds.
- **Specific when you're wrong.** One line that says what is broken, and where.

astint is a proof of concept for that kind of check. It knows only what plain syntax can prove, and it does not replace your real linter.

## Two places, two jobs

| | After every edit | At `git commit` |
|---|---|---|
| **Job** | fail fast | be thorough |
| **What runs** | astint | your real formatter, linter, type checker |
| **Time** | milliseconds | as long as it needs |
| **Looks for** | broken syntax | everything |

**The agent hook is where astint belongs.** Start there.

**The commit hook belongs to your real validators.** That is the place for a proper check, and astint is no substitute for it. It is still worth running just before them: if the code does not even parse, the slow tools will fail too, only later.

```
astint  →  the real formatter  →  the real linter
```

Going first costs almost nothing:

| 5 files, all correct | astint | real tools |
|---|---:|---:|
| [vuejs/core](https://github.com/vuejs/core) | 31 ms | 2,806 ms (ESLint, Prettier) |
| [expressjs/express](https://github.com/expressjs/express) | 9 ms | 716 ms (ESLint) |
| [pallets/flask](https://github.com/pallets/flask) | 16 ms | 40 ms (Ruff) |

For vuejs/core, it pays off if it catches a mistake in one commit out of ninety. For Flask there is little to gain: Ruff is already the kind of fast check this project argues for.

<sub>Median wall time on a busy laptop under WSL2, December 2026. Run it on your own repository before trusting these.</sub>

[Getting started](docs/getting-started.md) sets up either or both, once, for every repository on your machine. Keep the real tools in CI too.

## What it looks like

After an edit, only broken syntax is reported, and the agent gets one line:

```
/home/you/app/api/users.py:3:12: error[syntax] expected `]` to close `[` from line 3, found `)`
```

On the command line and at a commit, astint also follows the linter configs you already have:

```console
$ astint .
api/users.py:3:12: error[syntax] expected `]` to close `[` from line 3, found `)`
web/src/App.vue:2:8: error[syntax] `<p>` is never closed: add `</p>`
web/src/api.js:4:1: error[eslint/no-debugger] remove `debugger`
error[fix] 2 files can be fixed by running:
  (cd web && npx prettier --write src/api.js src/list.js)
```

When everything is fine, it prints nothing.

There is nothing to configure. If you want to, an [`.astint.toml`](docs/usage.md#astinttoml) can relax astint, or hold what your team tolerates but you do not. Put "every public class needs a Javadoc comment" in `~/.astint.toml`, and your agent hears about it right after it forgets one, in every repository. What the whole team agreed on still belongs in the real linter.

astint never formats anything itself. When the real formatter can fix a problem, it prints the command to run, once, no matter how many problems there are. Nobody should spend tokens, or attention, on changing two spaces to four.

## Why no AI in here

Whether a bracket is closed is not a question for intelligence. About ten thousand lines of ordinary code answer it in milliseconds, with the same answer every time.

That matters more now than it used to. An agent may go around the edit-and-check loop dozens of times for a single task, so every second in that loop counts dozens of times. Keep the model for the parts that need thinking, and let something primitive guard the rest.

It has also become easier to build such things. astint was written in conversation with an AI, by comparing it over and over with real parsers and linters on real code. It took a model to make it. It does not take one to run it.

## What it does not do

- **It is not a linter.** It has no types, no scopes, and no idea what your code means. It supports a small set of rules, and `astint config <file>` lists the ones it skips and why.
- **It misses some syntax errors.** Most trees are shallow: brackets, blocks, strings, tags. A missing `;` goes unnoticed. Only Go, GraphQL, Java, JSON5, Lua, Python, RBS, TOML and Zig are checked against their full grammar.
- **It should not stop code that your real tools accept.** When unsure, it stays quiet. The known exception is a missing closing tag in HTML, which browsers and Prettier silently repair and astint reports.
- **It is a proof of concept.** If you take the idea and build your own check, it has done its job.

## Try it

```sh
mkdir -p ~/.local/bin
curl -fsSL "https://github.com/onfi/astint/releases/latest/download/astint-$(uname -s)-$(uname -m).tar.gz" | tar xz -C ~/.local/bin

astint install claude-code   # after every edit. Or codex, cursor, copilot, antigravity
astint install git           # optional: also before the real tools at every commit
```

It checks the syntax of about 60 languages. It follows your linters in JavaScript, TypeScript, JSX, Vue, HTML, CSS, SCSS, Python, Ruby, ERB, PHP, Java, JSP, Go, Rust, Groovy, shell, JSON, YAML and TOML, and reads the configs of ESLint, Prettier, Ruff, golangci-lint, Clippy, rustfmt, Checkstyle, Spotless, PHPCS, PHP-CS-Fixer, yamllint and Taplo.

For C, C++, C#, Kotlin, Swift, SQL, XML, Dockerfiles and [many others](docs/usage.md#languages), it checks syntax only. Each of those is [a short grammar](languages) that the build turns into Rust.

- [Getting started](docs/getting-started.md): agents, commits, and how to relax it
- [Usage](docs/usage.md): options, exit codes, hooks, adding a linter
- [Building](docs/building.md): tests, tools for development, Windows
- [Design](docs/SPEC.md): the syntax tree, and how configs are read without running them

## License

[MIT](LICENSE). Each release lists the licenses of its dependencies in `THIRD-PARTY-LICENSES.txt`.
