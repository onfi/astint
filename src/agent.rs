//! `astint install <agent>` and `astint hook <agent>`: tells a coding agent about broken syntax right after an edit.
//!
//! The rules in `.astint.toml` are reported too. Formatting and the rules of real linters can wait for the commit:
//! a file is often half-finished between two edits.

use crate::setup::{fail, from_env, git_level, home, keep_changed, warn_if_not_on_path};
use astint::{Input, Level, Linter, Options, Outcome, Severity};
use clap::Subcommand;
use serde_json::{Map, Value, json};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Subcommand, Clone, Copy, PartialEq)]
pub enum Agent {
    ClaudeCode,
    Codex,
    Cursor,
    Copilot,
    Antigravity,
}

/// What agents call the tools that write files. Checked here too, as not every agent applies the matcher.
const EDIT_TOOLS: &[&str] = &["Edit", "Write", "StrReplace", "apply_patch", "edit", "create", "edit_file", "write_file"];

impl Agent {
    fn name(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "claude-code",
            Agent::Codex => "codex",
            Agent::Cursor => "cursor",
            Agent::Copilot => "copilot",
            Agent::Antigravity => "antigravity",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Cursor => "Cursor",
            Agent::Copilot => "GitHub Copilot CLI",
            Agent::Antigravity => "Antigravity",
        }
    }

    fn settings(self) -> Result<PathBuf, String> {
        Ok(match self {
            Agent::ClaudeCode => from_env("CLAUDE_CONFIG_DIR", ".claude")?.join("settings.json"),
            Agent::Codex => from_env("CODEX_HOME", ".codex")?.join("hooks.json"),
            Agent::Cursor => home()?.join(".cursor").join("hooks.json"),
            Agent::Copilot => from_env("COPILOT_HOME", ".copilot")?.join("hooks").join("astint.json"),
            Agent::Antigravity => home()?.join(".gemini").join("config").join("hooks.json"),
        })
    }

    /// Where the list of hooks is in the settings.
    fn keys(self) -> [&'static str; 2] {
        match self {
            Agent::ClaudeCode | Agent::Codex => ["hooks", "PostToolUse"],
            Agent::Cursor | Agent::Copilot => ["hooks", "postToolUse"],
            Agent::Antigravity => ["astint", "PostToolUse"],
        }
    }

    fn entry(self) -> Value {
        let command = self.command();
        let nested = |matcher: &str| json!({ "matcher": matcher, "hooks": [{ "type": "command", "command": command }] });
        match self {
            Agent::ClaudeCode => nested("Edit|Write"),
            Agent::Codex => nested("apply_patch"),
            Agent::Antigravity => nested("write_file|edit_file"),
            Agent::Cursor => json!({ "matcher": "Write|StrReplace", "command": command }),
            Agent::Copilot => json!({ "type": "command", "matcher": "edit|create|apply_patch", "command": command }),
        }
    }

    fn command(self) -> String {
        let mut program = "astint".to_string();
        // Desktop apps often start without the PATH of your shell
        if matches!(self, Agent::Cursor | Agent::Antigravity)
            && let Some(p) = find_program()
            && !p.contains(char::is_whitespace)
        {
            program = p;
        }
        format!("{program} hook {}", self.name())
    }

    fn is_ours(self, entry: &Value) -> bool {
        entry["command"].as_str().is_some_and(|c| c.contains("astint") && c.ends_with(&format!(" hook {}", self.name())))
    }

    pub fn install(self) -> Result<(), String> {
        let p = self.settings()?;
        let mut s = read_settings(&p)?;
        let [outer, inner] = self.keys();
        let unexpected = || format!("{}: `{outer}.{inner}` has an unexpected shape", p.display());
        if matches!(self, Agent::Cursor | Agent::Copilot) {
            s.entry("version").or_insert(json!(1));
        }
        let list = s.entry(outer).or_insert_with(|| json!({})).as_object_mut().ok_or_else(unexpected)?;
        let list = list.entry(inner).or_insert_with(|| json!([])).as_array_mut().ok_or_else(unexpected)?;
        if list.iter().any(|e| self.is_ours(e) || e["hooks"].as_array().is_some_and(|h| h.iter().any(|h| self.is_ours(h)))) {
            println!("{} already runs astint after every edit.", self.title());
            return Ok(());
        }
        list.push(self.entry());
        write_settings(&p, s)?;
        println!("{} now hears about broken syntax right after an edit.", self.title());
        println!("  settings: {}", p.display());
        if self == Agent::Codex {
            println!("  one more step: Codex skips new hooks until you trust them. Run /hooks in Codex");
        }
        println!("  undo: astint uninstall {}", self.name());
        warn_if_not_on_path();
        Ok(())
    }

    pub fn uninstall(self) -> Result<(), String> {
        let p = self.settings()?;
        let mut s = read_settings(&p)?;
        let [outer, inner] = self.keys();
        let mut removed = false;
        if let Some(list) = s.get_mut(outer).and_then(|h| h.get_mut(inner)).and_then(Value::as_array_mut) {
            list.retain_mut(|e| {
                if self.is_ours(e) {
                    removed = true;
                    return false;
                }
                let Some(h) = e.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
                let n = h.len();
                h.retain(|h| !self.is_ours(h));
                removed |= h.len() < n;
                h.len() == n || !h.is_empty()
            });
        }
        if !removed {
            println!("Nothing to remove.");
            return Ok(());
        }
        // Leave no empty shells behind
        if let Some(h) = s.get_mut(outer).and_then(Value::as_object_mut) {
            if h.get(inner).and_then(Value::as_array).is_some_and(Vec::is_empty) {
                h.shift_remove(inner);
            }
            if h.is_empty() {
                s.shift_remove(outer);
            }
        }
        if s.keys().all(|k| k == "version") && !p.is_symlink() {
            fail(&p, fs::remove_file(&p))?;
        } else {
            write_settings(&p, s)?;
        }
        println!("Removed the {} hook.", self.title());
        Ok(())
    }

    /// Reads the event from stdin, and answers in the way that reaches the model.
    pub fn hook(self) -> Result<u8, String> {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text).map_err(|e| e.to_string())?;
        let event: Value = serde_json::from_str(&text).unwrap_or_default();
        let problems = problems(edited_files(&event))?;
        // Cursor also runs the hooks of Claude Code, but does not show their stderr to the model
        let agent = if event["cursor_version"].is_string() { Agent::Cursor } else { self };
        let answer = match agent {
            Agent::ClaudeCode if problems.is_empty() => return Ok(0),
            Agent::ClaudeCode => {
                eprintln!("{problems}");
                return Ok(2);
            }
            Agent::Cursor | Agent::Antigravity if problems.is_empty() => json!({}),
            _ if problems.is_empty() => return Ok(0),
            // Exit code 2 would hide from the model that the edit itself went through
            Agent::Codex => json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": problems } }),
            Agent::Cursor => json!({ "additional_context": problems }),
            Agent::Copilot => json!({ "additionalContext": problems }),
            Agent::Antigravity => json!({ "overwriteResult": format!("{}\n{problems}", event["result"].as_str().unwrap_or_default()).trim_start() }),
        };
        println!("{answer}");
        Ok(0)
    }
}

/// The path as found on PATH, which keeps working after an upgrade better than a resolved symlink.
fn find_program() -> Option<String> {
    let name = format!("astint{}", std::env::consts::EXE_SUFFIX);
    let on_path = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(&name)).find(|p| p.is_absolute() && p.is_file()));
    on_path.or_else(|| std::env::current_exe().ok())?.into_os_string().into_string().ok()
}

fn edited_files(event: &Value) -> Vec<PathBuf> {
    let first = |keys: &[&str]| keys.iter().filter_map(|k| event.pointer(k)).find(|v| !v.is_null()).cloned().unwrap_or_default();
    let tool = first(&["/tool_name", "/toolName", "/toolCall/name"]);
    if tool.as_str().is_some_and(|t| !EDIT_TOOLS.contains(&t)) {
        return Vec::new();
    }
    let mut args = first(&["/tool_input", "/toolArgs", "/toolCall/args"]);
    // Some agents send the arguments as a string, holding either JSON or a patch
    if let Some(v) = args.as_str().and_then(|s| serde_json::from_str(s).ok()) {
        args = v;
    }
    let mut files: Vec<&str> = ["file_path", "path", "Path"].iter().filter_map(|k| args[*k].as_str()).take(1).collect();
    if let Some(patch) = args.as_str().or_else(|| args["command"].as_str()) {
        files.extend(patch.lines().filter_map(|l| ["*** Add File: ", "*** Update File: ", "*** Move to: "].iter().find_map(|p| l.strip_prefix(p))));
    }
    let dir = ["/cwd", "/workspacePaths/0", "/workspace_roots/0"].iter().filter_map(|k| event.pointer(k)?.as_str()).find(|d| !d.is_empty()).unwrap_or(".");
    files.iter().map(|f| Path::new(dir).join(f.trim())).filter(|p| p.is_file()).collect()
}

/// Broken syntax, and the user's own rules. Everything else can wait for the commit.
fn problems(files: Vec<PathBuf>) -> Result<String, String> {
    if files.is_empty() {
        return Ok(String::new());
    }
    let linter = Linter::new(Options::default())?;
    let mut lines = Vec::new();
    for mut r in linter.run(files.into_iter().map(|path| Input { path, content: None }).collect()) {
        if let Outcome::Violations(ds) = &mut r.outcome {
            ds.retain(|d| d.own && d.severity == Severity::Error);
            keep_changed(&r.path, ds);
        }
        let p = r.path.display();
        let mut found = Vec::new();
        let mut wanted = Level::All;
        match &r.outcome {
            Outcome::SyntaxError { line, column, message } => {
                found.push(format!("{p}:{line}:{column}: error[syntax] {message}"));
                wanted = Level::Syntax;
            }
            Outcome::Violations(ds) => found.extend(ds.iter().map(|d| format!("{p}:{}:{}: error[{}] {}", d.line, d.column, d.rule, d.message))),
            _ => {}
        }
        if found.is_empty() {
            continue;
        }
        let dir = r.path.parent().unwrap_or(Path::new("."));
        let level = git_level(dir).or_else(|| linter.level(&r.path).ok().flatten()).unwrap_or(Level::All);
        if level == Level::All || level == wanted {
            lines.extend(found);
        }
    }
    Ok(lines.join("\n"))
}

fn read_settings(p: &Path) -> Result<Map<String, Value>, String> {
    if !p.exists() {
        return Ok(Map::new());
    }
    match serde_json::from_str(&fail(p, fs::read_to_string(p))?) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err(format!("{}: expected a JSON object", p.display())),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

/// Written to a new file first, so that a failure cannot damage the settings.
fn write_settings(p: &Path, s: Map<String, Value>) -> Result<(), String> {
    // Follow a symlink, as people keep their settings in a dotfiles repository
    let p = &p.canonicalize().unwrap_or_else(|_| p.into());
    fail(p, fs::create_dir_all(p.parent().unwrap_or(p)))?;
    let tmp = p.with_extension("json.astint");
    let text = serde_json::to_string_pretty(&Value::Object(s)).map_err(|e| e.to_string())? + "\n";
    fail(&tmp, fs::write(&tmp, text))?;
    if let Ok(m) = fs::metadata(p) {
        let _ = fs::set_permissions(&tmp, m.permissions());
    }
    fail(p, fs::rename(&tmp, p))
}
