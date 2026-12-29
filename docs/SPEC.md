# Design

[日本語](SPEC.ja.md)

astint looks only at the grammatical structure of code, never at its meaning. It is a gate in front of the real linter, not a replacement for it.

## Principles

- It takes files and configs, checks them, and returns an exit code. The check knows nothing about Git and does not watch for changes, which is why it can go anywhere. `astint install` only connects it to the places where people want it, removes only what it added, and never overwrites anything else.
- It prints nothing when there is nothing to fix.
- A message is one line that says what to do next. Problems the real tool can fix become a single command, however many there are. astint itself never formats or fixes anything.
- For any input it can parse, `stringify(parse(src)) == src` holds byte for byte. Input it cannot parse is an error.
- It must not stop code that the real tools accept, unless a config further up asks for it. Rules and options it cannot judge with certainty are skipped, and listed by `astint config`. The exception is broken syntax that real tools silently repair, such as a missing closing tag in HTML.

## The tree

- One tree per file. Any node may contain nodes in another language. Joining the leaves in order gives back the original text.
- All languages share a few shallow node types. `#{}`, `${}` and `{}` in strings become `Interpolation` nodes inside a `String`.
- The outer language is the one that really runs:

| Format | Outer | Inside |
|---|---|---|
| ERB / JSP / PHP | Ruby / Java / PHP | fragments of HTML |
| Vue | the blocks of the file | HTML, JS or TS, CSS, SCSS or LESS |
| HTML | a tree of elements | JS in `<script>`, CSS in `<style>` |
| JSX / TSX | JS / TS | tags, with JS or TS again in `{}` |

- Documentation is one more nested language: tags and sections in Javadoc, PHPDoc and docstrings become nodes inside the comment or string. Unlike the others it is read only when a check asks for it, because most never do. Where a language leaves the notation open, as Python does, the project declares it, and nothing is guessed from how the text looks.
- `<%`, `<%=` and `%>` are leaves. They cannot be parents, because a block opened in `<%= form_with do |f| %>` closes in a later tag.
- With a shallow grammar, only what cannot be turned into a tree is a syntax error: mismatched brackets and blocks, unterminated strings and comments. Mistakes that do not affect how things pair up, such as a missing `;`, are not detected.
- JSON, YAML and TOML are checked in full, including trailing commas and duplicate TOML keys. Files such as `tsconfig.json`, whose tools allow comments, are treated accordingly.
- In YAML and TOML templates, the embedded parts are replaced with harmless text and the rest is still checked.
- HTML and Vue templates are checked for matching tags. Closing tags that HTML lets you omit are accepted. HTML with control tags, as in Jinja, is not checked this way, because branches may split a tag from its partner.
- In Vue, `lang="pug"`, `lang="sass"` and `lang="stylus"` are kept as they are, without parsing.
- Go, GraphQL, Java, JSON5, Lua, Python, RBS, TOML and Zig have the full grammar of their specification in `languages/spec/`. After the brackets are checked, the file must match it, or it has a syntax error. The other grammars are shallow on purpose: their official ones cannot be copied, or do not settle by themselves what is correct.
- Languages without linter support are described by grammars in `languages/`, and turned into Rust structures at build time. They are as shallow as everything else: what matters is how things pair up. In C and the like, code inside `#if` counts as part of the file. If that does not add up and at least two branches are incomplete on their own, one combination that works is enough.
- Shell scripts are checked for `if…fi`, `case`, heredocs and the like. Without an extension, the shebang decides. Shells with another grammar, such as zsh, are skipped.
- Files must be UTF-8 or EUC-JP. Anything else ends with exit code 3, or is skipped if only its syntax would be checked.

## Configs

The extension of a file decides which tools matter to it. Each of them is looked up on its own, from the directory of the file up to `/`, so a config in your home directory works for everything below it. `--config` replaces the search.

The nearer config wins, and whatever it does not mention is taken from those further up. This is deliberately simpler than the real linters, most of which stop at the first config: one habit to remember for every tool, and for `.astint.toml` too. A setting is replaced as a whole, so a nearer `select` in Ruff replaces the one above. To keep a rule from further up out, turn it off, or write `root: true` in an `.eslintrc`.

Two kinds of configs are different:

| `search` | Meaning | Used for |
|---|---|---|
| `cascade` (default) | as above | linters. `eslint.config.*` and `.eslintrc*` can be mixed |
| `nearest` | the first config with settings, alone | formatters. They read one config only, so their command could not fix what comes from another |
| `project` | the first file, even without settings. Settings further up count only where the tool inherits them | `Cargo.toml`, `build.gradle` |

When no linter is configured for a file, the built-in checks fill in: debugging code and merge conflict markers. A formatter does not count as a linter.

### `.astint.toml`

- It says how astint behaves, and adds personal rules. What a team agreed on belongs in the config of the real linter. Every file up to `/` counts. Where two disagree, the nearer one wins.
- An added rule never contradicts a real config. If the real config says anything about the rule, even `off`, that stands. If there is a formatter, it decides everything about layout.
- In the hooks, personal rules apply only to declarations that differ from the last commit. On the command line they apply to everything.
- A `[[pair]]` compares two declarations of the same thing. The other one may be in another file, just as a config is. What astint does not do is follow references through the code to find out what something means. The parts are few on purpose: take names or parameters, join them by method or by file, and compare them in one of three ways.
- `disable` always works, because checking less cannot stop code that the real tools accept.
- Mistakes in it are errors with exit code 3. A rule that is silently ignored would look like one that finds nothing.
- The hooks use the level from `git config astint.level`, then the nearest `.astint.toml`, then `all`.

### Reading them

- How to read each tool's config, and what its rules mean, is defined in `adapters/*.toml`.
- Configs written in code are never executed. Their values are read from the syntax tree.
  - ESLint and Prettier: imports are followed into `node_modules`. Only what configs are built with is understood: literals, branches, spreads, simple functions. `extends` in `.eslintrc` works the same way.
  - Gradle: `spotless { java { … } }` and `checkstyle { … }` in `build.gradle` lead to the XML file they name. `build.gradle.kts` is not supported.
  - PHP-CS-Fixer: only literals and the `Finder` are read.
  - Values that depend on files, the environment and so on are unknown. If an unknown value might turn off a rule, that rule does not run. If at least the start of the unknown names is known, such as `n/`, only those names are affected.
  - Without `node_modules`, the `[presets]` table in `adapters/eslint.toml` fills in.
- `fix` holds the command of the real tool that can fix a problem.
- Tools are judged independently, never merged. Each problem names its origin, such as `eslint/no-debugger`.

## Indentation

The settings come from the tool for that language, such as `tabWidth`, `indent` or `tab_spaces`. astint checks only that the first line of a block is one level deeper, and that its last line returns. Continuation lines, multiple declarations, `case` and macros are skipped, because tools disagree about them.

## Directories

- `.gitignore` applies per repository. A repository nested inside an ignored directory is still searched, up to three levels down, because it does not belong to the outer one.
- `node_modules`, hidden directories (except `.github` and the like), `*.min.js` and `*.min.css` are skipped.
- Each config is read once, and different configs are read in parallel.

## Speed

The goal is 50 ms for 100 files, about 1 MB in total. Nothing is cached: parsing is fast enough, and a commit mostly contains files that have just changed, so a cache would cost more than it saves.

## Not included

Formatting, automatic fixes, caching, watching files, rules that need types or scopes, bindings for Node.js or Python, RuboCop configs, Svelte, Astro, Blade and EJS.
