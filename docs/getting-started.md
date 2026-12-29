# Getting started

Set it up once, for every repository on your machine. Steps 1 and 2 are all you need: your agent then fails fast on every edit. The rest puts astint in front of your real tools at commit time as well, which saves you the wait when the code is broken anyway.

## 1. Install

On Linux and macOS, download the binary into a directory on your `PATH`:

```sh
mkdir -p ~/.local/bin
curl -fsSL "https://github.com/onfi/astint/releases/latest/download/astint-$(uname -s)-$(uname -m).tar.gz" | tar xz -C ~/.local/bin
```

On Windows, unpack `astint-Windows-x86_64.zip` from the [latest release](https://github.com/onfi/astint/releases/latest).

There is nothing else to install. To build it yourself, see [Building](building.md).

## 2. Tell your agent right after an edit

Pick the agents you use. You can name several at once:

```sh
astint install claude-code
astint install codex cursor
```

Each command adds one hook to the agent's own settings for your user account, and leaves the rest alone:

| Agent | Name | Settings | Tested with |
|---|---|---|---|
| Claude Code | `claude-code` | `~/.claude/settings.json` | the real agent |
| Codex | `codex` | `~/.codex/hooks.json` | the real CLI, with a scripted model |
| GitHub Copilot CLI | `copilot` | `~/.copilot/hooks/astint.json` | the real agent |
| Cursor | `cursor` | `~/.cursor/hooks.json` | its documentation only |
| Antigravity | `antigravity` | `~/.gemini/config/hooks.json` | its documentation only |

**Codex needs one more step:** it skips new hooks until you trust them. Run `/hooks` inside Codex and approve this one.

**Cursor** may need version 3.9.8 or later. Earlier versions ran such hooks but did not show the answer to the model.

Now, when an edit leaves a file broken, the agent gets one line:

```
/home/you/app/report.py:12:18: error[syntax] `(` is never closed: add `)`
```

A correct edit adds nothing to the conversation. Only broken syntax is reported here, plus any [rules of your own](usage.md#astinttoml). Formatting and lint rules can wait for the commit, because a file is often half-finished between two edits.

You do not need to mention any of this in a prompt. For other agents, see [Usage](usage.md#after-an-agent-edits-a-file).

## 3. See what a commit would say

A commit is the place for your real validators. Running astint just before them is optional, but cheap: it stops a commit that they would reject anyway, without starting them. It also sees files the agent hook does not, such as those changed by you or by a shell command.

Here astint checks formatting and lint rules too, so look before you turn it on:

```sh
astint --summary ~/src
```

Each repository follows its own config, so you can point this at everything you have.

Look for repositories with many problems. Usually they have a formatter config that nobody enforces, and a strict gate there would stop almost every commit. You will relax those in step 5.

## 4. Put it in front of every commit

```sh
astint install git
```

Now a broken commit stops, and says why:

```console
$ git commit -m "Add report"
report.py:12:18: error[syntax] `(` is never closed: add `)`
```

A correct one prints nothing. A file astint cannot read, or a broken config, never stops a commit.

This points Git's global `core.hooksPath` at a hook from astint. Git then no longer looks in `.git/hooks`, so the hook passes control to each repository's own hooks as well.

## 5. Relax it where needed

Inside a repository. Nothing is written to its files:

```sh
astint level syntax   # stop only for broken syntax
astint level off      # do not check at all, not even after an edit
astint level all      # stop for anything there is to fix (default)
```

To share this with your team, write `level = "syntax"` in an `.astint.toml` instead. The same file can exclude directories, turn single tools off, and in your home directory it can hold [rules only you insist on](usage.md#astinttoml), which also reach your agent right after an edit.

## 6. Keep the real tools

Run your formatter and linter after astint, in the repository's own hook, and in CI. astint only makes sure they are not started for nothing.

## Where it does not reach

- **Repositories with their own `core.hooksPath`**, as husky sets up. Their setting wins, so add this line at the top of `.husky/pre-commit`:

  ```sh
  git diff --cached --name-only -z --diff-filter=ACMR | astint --files-from - || exit 1
  ```

- **Files changed again after `git add`.** The hook reads the working tree, not the staged content. [Usage](usage.md#git-commit) shows how to check exactly what is staged.
- **`git commit --no-verify`.** This is one reason to keep the real tools in CI.

## Undo

```sh
astint uninstall claude-code   # and any other agent you added
astint uninstall git
rm ~/.local/bin/astint
```

Both commands remove only what astint added.
