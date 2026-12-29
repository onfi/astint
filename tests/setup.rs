//! `astint install` and friends, in a home directory of their own.

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Home(PathBuf);

fn bin() -> PathBuf {
    let built = Path::new(env!("CARGO_BIN_EXE_astint"));
    if built.is_file() { built.into() } else { std::env::current_exe().unwrap().with_file_name(format!("astint{}", std::env::consts::EXE_SUFFIX)) }
}

impl Home {
    fn new(name: &str) -> Self {
        let built = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let d = if built.is_dir() { built.into() } else { std::env::temp_dir().join("astint-tests") }.join("setup").join(name);
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("repo")).unwrap();
        let h = Home(d);
        for a in [&["init", "-q"][..], &["config", "user.name", "t"], &["config", "user.email", "t@example.com"]] {
            assert_eq!(h.run("git", a, "").0, 0);
        }
        h
    }

    /// Runs in `repo`, without touching the real settings of whoever runs the tests.
    fn run(&self, program: &str, args: &[&str], stdin: &str) -> (i32, String) {
        let path = std::env::join_paths(std::iter::once(bin().parent().unwrap().to_path_buf()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
        let mut c = Command::new(program)
            .args(args)
            .current_dir(self.0.join("repo"))
            .env("PATH", path)
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join(".config"))
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("COPILOT_HOME")
            .env("GIT_CONFIG_GLOBAL", self.0.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = c.stdin.take().unwrap().write_all(stdin.as_bytes());
        let o = c.wait_with_output().unwrap();
        (o.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }

    fn astint(&self, args: &[&str]) -> (i32, String) {
        self.run(bin().to_str().unwrap(), args, "")
    }

    fn put(&self, name: &str, body: &str) {
        let p = self.0.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    fn commit(&self) -> (i32, String) {
        self.run("git", &["add", "."], "");
        self.run("git", &["commit", "-qm", "x"], "")
    }
}

#[test]
fn git_hook() {
    let h = Home::new("git");
    assert_eq!(h.astint(&["install", "git"]).0, 0);
    assert_eq!(h.astint(&["install", "git"]).0, 0);
    h.put("repo/a.js", "f(\n");
    assert_eq!(h.commit(), (1, "a.js:1:2: error[syntax] `(` is never closed: add `)`\n".into()));
    h.put("repo/a.js", "f('a');\n");
    assert_eq!(h.commit(), (0, String::new()));
    // A formatter config nobody follows
    h.put("repo/.prettierrc", "{}");
    h.put("repo/b.js", "f('a');\n");
    assert!(h.commit().1.starts_with("error[fix] 1 file"));
    assert_eq!(h.astint(&["level", "syntax"]), (0, "syntax\n".into()));
    assert_eq!(h.commit().0, 0);
    // A file astint cannot read
    fs::write(h.0.join("repo/c.js"), b"// \x83\x5c\n").unwrap();
    assert_eq!(h.commit(), (0, String::new()));
    h.put("repo/d.js", "f(\n");
    assert_eq!(h.commit().0, 1);
    h.astint(&["level", "off"]);
    assert_eq!(h.commit().0, 0);
    h.astint(&["uninstall", "git"]);
    assert!(!h.0.join(".config/git/hooks").exists());
    assert_eq!(h.run("git", &["config", "--global", "core.hooksPath"], "").0, 1);
}

#[cfg(unix)]
#[test]
fn the_repository_keeps_its_own_hooks() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new("own");
    h.put("repo/.git/hooks/commit-msg", "#!/bin/sh\ngrep -q ok \"$1\" || { echo bad message >&2; exit 1; }\n");
    fs::set_permissions(h.0.join("repo/.git/hooks/commit-msg"), fs::Permissions::from_mode(0o755)).unwrap();
    h.astint(&["install", "git"]);
    h.put("repo/a.js", "a\n");
    assert_eq!(h.commit(), (1, "bad message\n".into()));
}

#[test]
fn never_overwrites_what_others_set_up() {
    let h = Home::new("others");
    h.run("git", &["config", "--global", "core.hooksPath", "/elsewhere"], "");
    assert_eq!(h.astint(&["install", "git"]).0, 3);
    h.run("git", &["config", "--global", "--unset", "core.hooksPath"], "");
    h.put(".config/git/hooks/post-commit", "#!/bin/sh\n");
    assert_eq!(h.astint(&["install", "git"]).0, 3);
    assert_eq!(fs::read_dir(h.0.join(".config/git/hooks")).unwrap().count(), 1);
    h.put(".claude/settings.json", "{ broken");
    assert_eq!(h.astint(&["install", "claude-code"]).0, 3);
    assert_eq!(fs::read_to_string(h.0.join(".claude/settings.json")).unwrap(), "{ broken");
}

const AGENTS: &[(&str, &str)] = &[
    ("claude-code", ".claude/settings.json"),
    ("codex", ".codex/hooks.json"),
    ("cursor", ".cursor/hooks.json"),
    ("copilot", ".copilot/hooks/astint.json"),
    ("antigravity", ".gemini/config/hooks.json"),
];

#[test]
fn agent_settings() {
    let h = Home::new("agent-settings");
    let names: Vec<&str> = AGENTS.iter().map(|a| a.0).collect();
    assert_eq!(h.astint(&[&["install"], &names[..]].concat()).0, 0);
    for (name, file) in AGENTS {
        let s = fs::read_to_string(h.0.join(file)).unwrap();
        assert_eq!(s.matches(&format!(" hook {name}\"")).count(), 1, "{s}");
    }
    assert_eq!(h.astint(&[&["uninstall"], &names[..]].concat()).0, 0);
    for (name, file) in AGENTS {
        assert!(!h.0.join(file).exists(), "{name}");
        // Next to settings of someone else
        let own = match *name {
            "cursor" | "copilot" => "{\n  \"version\": 1,\n  \"hooks\": {\n    \"postToolUse\": [\n      {\n        \"command\": \"x\"\n      }\n    ]\n  },\n  \"a\": 2\n}\n",
            _ => "{\n  \"z\": 1,\n  \"hooks\": {\n    \"Stop\": []\n  },\n  \"a\": 2\n}\n",
        };
        h.put(file, own);
        h.astint(&["install", name]);
        assert!(h.astint(&["install", name]).1.contains("already"), "{name}");
        assert_eq!(fs::read_to_string(h.0.join(file)).unwrap().matches(&format!(" hook {name}\"")).count(), 1, "{name}");
        h.astint(&["uninstall", name]);
        assert_eq!(fs::read_to_string(h.0.join(file)).unwrap(), own, "{name}");
    }
}

#[test]
fn agent_hooks() {
    let h = Home::new("agent-hooks");
    h.put("repo/.prettierrc", "{}");
    h.put("repo/a.js", "f('a')\n");
    h.put("repo/b.js", "f(\n");
    let cwd = h.0.join("repo");
    let event = |agent: &str, file: &str| {
        let full = cwd.join(file);
        let patch = format!("*** Begin Patch\n*** Update File: {file}\n@@\n-x\n+f(\n*** End Patch\n");
        match agent {
            "claude-code" => json!({ "cwd": cwd, "tool_name": "Edit", "tool_input": { "file_path": full } }),
            "codex" => json!({ "cwd": cwd, "tool_name": "apply_patch", "tool_input": { "command": patch } }),
            "cursor" => json!({ "cwd": cwd, "cursor_version": "3", "tool_name": "Write", "tool_input": { "file_path": full } }),
            "copilot" => json!({ "cwd": cwd, "toolName": "apply_patch", "toolArgs": patch }),
            _ => json!({ "cwd": "", "workspacePaths": [cwd], "toolCall": { "name": "edit_file", "args": { "Path": file } }, "result": "Edited." }),
        }
    };
    let send = |agent: &str, event: Value| h.run(bin().to_str().unwrap(), &["hook", agent], &event.to_string());
    for (agent, answer) in [
        ("claude-code", None),
        ("codex", Some("/hookSpecificOutput/additionalContext")),
        ("cursor", Some("/additional_context")),
        ("copilot", Some("/additionalContext")),
        ("antigravity", Some("/overwriteResult")),
    ] {
        let silent = if ["cursor", "antigravity"].contains(&agent) { "{}\n" } else { "" };
        for file in ["a.js", "missing.js"] {
            assert_eq!(send(agent, event(agent, file)), (0, silent.into()), "{agent} {file}");
        }
        let (code, out) = send(agent, event(agent, "b.js"));
        assert_eq!(code, if answer.is_none() { 2 } else { 0 }, "{agent}");
        let text = answer.map_or(out.clone(), |a| serde_json::from_str::<Value>(&out).unwrap().pointer(a).unwrap().as_str().unwrap().into());
        assert!(text.trim_end().ends_with("b.js:1:2: error[syntax] `(` is never closed: add `)`"), "{agent}: {out}");
        assert_eq!(text.starts_with("Edited.\n"), agent == "antigravity");
    }
    // Arguments as a string of JSON, and a tool that only reads
    let args = json!({ "path": cwd.join("b.js") }).to_string();
    assert!(send("copilot", json!({ "cwd": cwd, "toolName": "edit", "toolArgs": args })).1.contains("never closed"));
    assert_eq!(send("copilot", json!({ "cwd": cwd, "toolName": "view", "toolArgs": args })), (0, String::new()));
    // Cursor runs the hooks of Claude Code too
    assert!(send("claude-code", event("cursor", "b.js")).1.starts_with("{\"additional_context\""));
    h.astint(&["level", "off"]);
    assert_eq!(send("claude-code", event("claude-code", "b.js")), (0, String::new()));
}

#[test]
fn help_and_completions() {
    let h = Home::new("help");
    assert_eq!(h.astint(&["--help"]).0, 0);
    let (c, out) = h.astint(&["--sumary", "."]);
    assert!(c == 3 && out.contains("--summary"), "{out}");
    for (shell, word) in [("bash", "claude-code"), ("zsh", "claude-code"), ("fish", "uninstall"), ("powershell", "uninstall")] {
        assert!(h.astint(&["completions", shell]).1.contains(word), "{shell}");
    }
}

/// `.astint.toml` reaches the hooks, and `astint level` in a clone wins over it.
#[test]
fn own_config_in_hooks() {
    let h = Home::new("own-hooks");
    h.astint(&["install", "git"]);
    h.put(".astint.toml", "level = \"syntax\"\n[[rule]]\nname = \"no-sleep\"\nmatch = [\"sleep (_)\"]\nmessage = \"use `wait`\"\n");
    h.put("repo/a.js", "sleep(1)\n");
    let file = h.0.join("repo/a.js");
    let edit = || h.run(bin().to_str().unwrap(), &["hook", "claude-code"], &json!({ "tool_name": "Edit", "tool_input": { "file_path": file } }).to_string());
    assert_eq!(h.astint(&["level"]), (0, "syntax\n".into()));
    assert_eq!(edit(), (0, String::new()));
    h.put("repo/.astint.toml", "level = \"all\"\n");
    let (c, out) = edit();
    assert!(c == 2 && out.ends_with("a.js:1:1: error[astint/no-sleep] use `wait`\n"), "{out}");
    assert_eq!(h.commit(), (1, "a.js:1:1: error[astint/no-sleep] use `wait`\n".into()));
    h.astint(&["level", "syntax"]);
    assert_eq!((edit().0, h.commit().0), (0, 0));
    // One file that cannot be read does not hide another that is broken
    fs::write(h.0.join("repo/b.js"), b"// \x83\x5c\n").unwrap();
    h.put("repo/c.js", "f(\n");
    assert_eq!(h.commit(), (1, "c.js:1:2: error[syntax] `(` is never closed: add `)`\n".into()));
}

/// Old mistakes stay quiet until someone touches the declaration they are about.
#[test]
fn own_rules_apply_to_changes_only() {
    let h = Home::new("changed");
    h.astint(&["install", "git"]);
    let file = h.0.join("repo/A.java");
    let edit = || h.run(bin().to_str().unwrap(), &["hook", "claude-code"], &json!({ "tool_name": "Edit", "tool_input": { "file_path": file } }).to_string());
    let old = "/** @param x a */\nvoid f(int a) {}\n\nvoid g() {}\n\n/** @param x a */\nvoid h(int a) {}\n";
    h.put("repo/A.java", old);
    assert_eq!(h.commit().0, 0);
    h.put(".astint.toml", "[[pair]]\nname = \"doc\"\neach = \"method\"\na = { from = \"doc\", take = \"params\" }\nb = { take = \"params\" }\nexpect = \"a in b\"\nmessage = \"{name} {key}\"\n");
    assert_eq!(h.astint(&["A.java"]).1.lines().count(), 2);
    h.put("repo/A.java", &old.replace("g()", "g2()"));
    assert_eq!(edit(), (0, String::new()));
    h.put("repo/A.java", &old.replace("f(int a)", "f(int b)"));
    let (c, out) = edit();
    assert!(c == 2 && out.lines().count() == 1 && out.ends_with("A.java:1:12: error[astint/doc] x f\n"), "{out}");
    assert_eq!(h.commit(), (1, "A.java:1:12: error[astint/doc] x f\n".into()));
    // Everything in a new file is new
    h.put("repo/B.java", old);
    assert_eq!(h.commit().1.lines().count(), 3);
}
