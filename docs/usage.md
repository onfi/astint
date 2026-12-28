# Usage

```sh
astint src/a.ts app/views/b.html.erb   # files
astint .                               # directories, following .gitignore
astint --summary ~/work                # counts per repository
astint config src/a.ts                 # which rules apply, and which do not and why
```

Run `astint --help` for every option.

A directory may contain any number of repositories. Each file follows the config nearest to it, just as the real tools do. A repository nested inside another one is found even if the outer `.gitignore` excludes it.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | nothing to fix, or warnings only |
| 1 | problems found (`--error-on-warnings` includes warnings) |
| 2 | syntax errors |
| 3 | could not finish, for example because of a broken config |

When several apply, the highest one is returned.

## Hooks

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

For Claude Code, in `.claude/settings.json`. Exit code 2 hands the message back to the agent:

```json
{
  "hooks": {
    "PostToolUse": [
      {
        "matcher": "Edit|Write",
        "hooks": [
          { "type": "command", "command": "f=$(jq -r .tool_input.file_path); astint \"$f\" >&2 || exit 2" }
        ]
      }
    ]
  }
}
```

### On save

astint does not watch files. Combine it with a tool that does:

```sh
watchexec "git ls-files -mo --exclude-standard | astint --files-from -"
```

### CI

Run the real tools. They check everything astint does, and more.

## Without a config

If no config is found for a file, astint still checks syntax, unresolved merge conflicts and leftover debugging code such as `debugger` or `binding.pry`.

## Adding a linter

Each supported tool is one TOML file in [`adapters/`](../adapters), describing where its config lives and what its rules mean. Pass your own with `--adapter`:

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

`$W`, `$S` and `$N` match a word, a string and a number; `(_)` matches any group in parentheses, and `{}` an empty block. Write the message as an instruction: it is all the reader gets. If the real tool can fix the problem, add `fix = "mylint --fix {files}"`.
