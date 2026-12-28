# astint

**Don't prompt for it. Put it in the path.**

[日本語](docs/README.ja.md)

Telling an AI agent to "run the linter before you commit" costs tokens every time, and it works only when the agent remembers. A gate in the path works for everyone, human or agent, whether they remember or not.

But people only keep a gate they never notice. So it has to be:

- **Silent when you're right.** No output, no tokens, a few milliseconds.
- **Specific when you're wrong.** One line that says what to change, and where.

astint is a proof of concept for that kind of gate. It reads the linter configs you already have, checks only what plain syntax can prove, and runs *before* your real linter. It does not replace it.

## What it looks like

When everything is fine:

```console
$ astint src
$
```

When something is broken:

```console
$ astint .
api/users.py:3:12: error[syntax] expected `]` to close `[` from line 3, found `)`
web/src/App.vue:2:8: error[syntax] `<p>` is never closed: add `</p>`
web/src/api.js:4:1: error[eslint/no-debugger] remove `debugger`
error[fix] 2 files can be fixed by running:
  (cd web && npx prettier --write src/api.js src/list.js)
```

astint never formats anything itself. When the real formatter can fix a problem, it prints the command to run, once, no matter how many problems there are. Nobody should spend tokens, or attention, on changing two spaces to four.

## Cheap checks first

```
astint  →  the real formatter  →  the real linter
```

If the code does not even parse, the slow tools will fail too, only later. Stopping early costs almost nothing:

| 5 files, all correct | astint | real tools |
|---|---:|---:|
| [vuejs/core](https://github.com/vuejs/core) | 31 ms | 2,806 ms (ESLint, Prettier) |
| [expressjs/express](https://github.com/expressjs/express) | 9 ms | 716 ms (ESLint) |
| [pallets/flask](https://github.com/pallets/flask) | 16 ms | 40 ms (Ruff) |

For vuejs/core, astint is worth running if it catches a mistake in one commit out of ninety. For Flask there is little to gain: Ruff is already the kind of gate this project argues for.

<sub>Median wall time on a busy laptop under WSL2, December 2026. Run it on your own repository before trusting these.</sub>

## Where to put it

When a check is slow, you have to choose the one place to run it. When it takes milliseconds, you don't have to choose.

| Place | What to run |
|---|---|
| On save, or right after an agent edits a file | astint |
| `git commit` | astint, then the real tools if it passes |
| CI | the real tools |

[docs/usage.md](docs/usage.md) has a hook for each of these.

## Why no AI in here

Whether a bracket is closed is not a question for intelligence. About eight thousand lines of ordinary code answer it in milliseconds, with the same answer every time.

That matters more now than it used to. An agent may go around the edit-and-check loop dozens of times for a single task, so every second in that loop counts dozens of times. Keep the model for the parts that need thinking, and let something primitive guard the rest.

It has also become easier to build such things. astint was written in conversation with an AI, by comparing it over and over with real parsers and linters on real code. It took a model to make it. It does not take one to run it.

## What it does not do

- **It is not a linter.** It has no types, no scopes, and no idea what your code means. It supports a small set of rules, and `astint config <file>` lists the ones it skips and why.
- **It misses some syntax errors.** The tree is shallow on purpose: brackets, blocks, strings, tags. A missing `;` goes unnoticed.
- **It should not stop code that your real tools accept.** When unsure, it stays quiet. The known exception is a missing closing tag in HTML, which browsers and Prettier silently repair and astint reports.
- **It is a proof of concept.** If you take the idea and build your own gate, it has done its job.

## Try it

```sh
cargo install --path .
astint path/to/your/repo
```

It covers JavaScript, TypeScript, JSX, Vue, HTML, CSS, SCSS, Python, Ruby, ERB, PHP, Java, JSP, Go, Rust, Groovy, shell, JSON, YAML and TOML, and reads the configs of ESLint, Prettier, Ruff, golangci-lint, Clippy, rustfmt, Checkstyle, Spotless, PHPCS, PHP-CS-Fixer, yamllint and Taplo.

- [Usage](docs/usage.md): options, exit codes, hooks, adding a linter
- [Building](docs/building.md): tests, tools for development, Windows
- [Design](docs/SPEC.md): the syntax tree, and how configs are read without running them
