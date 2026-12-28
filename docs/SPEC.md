# Design

[日本語](SPEC.ja.md)

astint looks only at the grammatical structure of code, never at its meaning. It is a gate in front of the real linter, not a replacement for it.

## Principles

- It takes files and configs, checks them, and returns an exit code. It knows nothing about Git and does not watch for changes, which is why it can go anywhere.
- It prints nothing when there is nothing to fix.
- A message is one line that says what to do next. Problems the real tool can fix become a single command, however many there are. astint itself never formats or fixes anything.
- For any input it can parse, `stringify(parse(src)) == src` holds byte for byte. Input it cannot parse is an error.
- It must not stop code that the real tools accept. Rules and options it cannot judge with certainty are skipped, and listed by `astint config`. The exception is broken syntax that real tools silently repair, such as a missing closing tag in HTML.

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

- `<%`, `<%=` and `%>` are leaves. They cannot be parents, because a block opened in `<%= form_with do |f| %>` closes in a later tag.
- Only what cannot be turned into a tree is a syntax error: mismatched brackets and blocks, unterminated strings and comments. Mistakes that do not affect how things pair up, such as a missing `;`, are not detected.
- JSON, YAML and TOML are checked in full, including trailing commas and duplicate TOML keys. Files such as `tsconfig.json`, whose tools allow comments, are treated accordingly.
- In YAML and TOML templates, the embedded parts are replaced with harmless text and the rest is still checked.
- HTML and Vue templates are checked for matching tags. Closing tags that HTML lets you omit are accepted. HTML with control tags, as in Jinja, is not checked this way, because branches may split a tag from its partner.
- In Vue, `lang="pug"`, `lang="sass"` and `lang="stylus"` are kept as they are, without parsing.
- Shell scripts are checked for `if…fi`, `case`, heredocs and the like. Without an extension, the shebang decides. Shells with another grammar, such as zsh, are skipped.
- Files must be UTF-8 or EUC-JP. Anything else ends with exit code 3.

## Configs

For each file: `--config`, then the conventional names in each parent directory, then the built-in defaults (debugging code and merge conflict markers).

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
