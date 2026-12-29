//! `astint install git` and `astint level`: puts the gate in front of every commit, and takes it away again.
//!
//! These commands only touch what they created themselves, and refuse rather than overwrite anything else.

use astint::{Diagnostic, Level, Linter, Options};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const GIT_HOOK: &str = include_str!("../hooks/git-hook");
/// Identifies hooks written by any version of astint
const MARKER: &str = "# Installed by astint";
const GIT_HOOKS: &[&str] = &[
    "applypatch-msg", "commit-msg", "post-applypatch", "post-checkout", "post-commit", "post-merge", "post-rewrite", "pre-applypatch", "pre-auto-gc", "pre-commit",
    "pre-merge-commit", "pre-push", "pre-rebase", "prepare-commit-msg",
];

pub fn home() -> Result<PathBuf, String> {
    std::env::home_dir().filter(|h| !h.as_os_str().is_empty()).ok_or_else(|| "cannot find your home directory".into())
}

pub fn from_env(name: &str, default: &str) -> Result<PathBuf, String> {
    match std::env::var_os(name).filter(|v| !v.is_empty()) {
        Some(d) => Ok(d.into()),
        None => Ok(home()?.join(default)),
    }
}

pub fn git(args: &[&str]) -> Result<Option<String>, String> {
    let o = Command::new("git").args(args).output().map_err(|e| format!("cannot run git: {e}"))?;
    Ok(o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string()))
}

pub fn fail<T>(p: &Path, r: std::io::Result<T>) -> Result<T, String> {
    r.map_err(|e| format!("{}: {e}", p.display()))
}

fn is_ours(p: &Path) -> bool {
    fs::read_to_string(p).is_ok_and(|s| s.contains(MARKER))
}

pub fn warn_if_not_on_path() {
    let name = format!("astint{}", std::env::consts::EXE_SUFFIX);
    if !std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(&name).is_file())) {
        eprintln!("astint: warning: `astint` is not on your PATH, so the hook will not find it");
    }
}

pub fn install_git() -> Result<(), String> {
    let dir = from_env("XDG_CONFIG_HOME", ".config")?.join("git").join("hooks");
    let current = git(&["config", "--global", "--type=path", "core.hooksPath"])?.filter(|c| !c.is_empty());
    if let Some(c) = &current
        && Path::new(c) != dir
    {
        return Err(format!("Git already uses the hooks in {c}. Add astint to the pre-commit hook there, or unset core.hooksPath first"));
    }
    if let Some(p) = GIT_HOOKS.iter().map(|n| dir.join(n)).find(|p| p.exists() && !is_ours(p)) {
        return Err(format!("{} already exists and is not from astint. Move it away first", p.display()));
    }
    fail(&dir, fs::create_dir_all(&dir))?;
    for n in GIT_HOOKS {
        let p = dir.join(n);
        fail(&p, fs::write(&p, GIT_HOOK))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fail(&p, fs::set_permissions(&p, fs::Permissions::from_mode(0o755)))?;
        }
    }
    if current.is_none() && git(&["config", "--global", "core.hooksPath", &dir.to_string_lossy()])?.is_none() {
        return Err("cannot set core.hooksPath in your global Git config".into());
    }
    println!("Every `git commit` on this machine now goes through astint.");
    println!("  hooks: {}", dir.display());
    println!("  relax it in one repository: astint level syntax");
    println!("  undo: astint uninstall git");
    warn_if_not_on_path();
    Ok(())
}

pub fn uninstall_git() -> Result<(), String> {
    let dir = from_env("XDG_CONFIG_HOME", ".config")?.join("git").join("hooks");
    let current = git(&["config", "--global", "--type=path", "core.hooksPath"])?;
    let mut removed = 0;
    for p in GIT_HOOKS.iter().map(|n| dir.join(n)).filter(|p| is_ours(p)) {
        fail(&p, fs::remove_file(&p))?;
        removed += 1;
    }
    // Hooks added by someone else still need the setting
    let empty = fs::read_dir(&dir).map_or(true, |mut d| d.next().is_none());
    if empty && current.as_deref().is_some_and(|c| Path::new(c) == dir) {
        git(&["config", "--global", "--unset", "core.hooksPath"])?;
        let _ = fs::remove_dir(&dir);
    }
    println!("{}", if removed == 0 { "Nothing to remove." } else { "Removed the Git hooks." });
    Ok(())
}

/// Lines that differ from the last commit. None if everything counts, as in a new file.
pub fn changed_lines(file: &Path) -> Option<Vec<(usize, usize)>> {
    let dir = file.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_string_lossy().into_owned();
    let name = file.file_name()?.to_string_lossy().into_owned();
    git(&["-C", &dir, "ls-files", "--error-unmatch", "--", &name]).ok()??;
    let diff = git(&["-C", &dir, "diff", "-U0", "--no-ext-diff", "--no-color", "HEAD", "--", &name]).ok()??;
    let mut out = Vec::new();
    for l in diff.lines().filter(|l| l.starts_with("@@ ")) {
        let (start, count) = l.split(' ').nth(2)?.strip_prefix('+').map(|r| r.split_once(',').unwrap_or((r, "1")))?;
        let (start, count): (usize, usize) = (start.parse().ok()?, count.parse().ok()?);
        // Something removed after line `start` concerns the lines on both sides
        out.push(if count == 0 { (start, start + 1) } else { (start, start + count - 1) });
    }
    Some(out)
}

/// The user's own rules are matters of taste, so the hooks apply them only to declarations that someone is changing.
pub fn keep_changed(file: &Path, found: &mut Vec<Diagnostic>) {
    if !found.iter().any(|d| d.own) {
        return;
    }
    let Some(changed) = changed_lines(file) else { return };
    found.retain(|d| !d.own || changed.iter().any(|&(a, b)| a <= d.about.1 && d.about.0 <= b));
}

/// Set by `astint level`. It is kept in the clone, so it wins over `.astint.toml`.
pub fn git_level(dir: &Path) -> Option<Level> {
    Level::parse(&git(&["-C", &dir.to_string_lossy(), "config", "astint.level"]).ok()??)
}

/// How strict the hooks are in the current repository.
pub fn level(new: Option<&str>) -> Result<(), String> {
    if git(&["rev-parse", "--git-dir"])?.is_none() {
        return Err("not inside a Git repository".into());
    }
    if let Some(l) = new
        && git(&["config", "astint.level", l])?.is_none()
    {
        return Err("cannot write to this repository's Git config".into());
    }
    let level = match git_level(Path::new(".")) {
        Some(l) => l,
        None => Linter::new(Options::default())?.level(Path::new("any"))?.unwrap_or(Level::All),
    };
    println!("{}", level.name());
    Ok(())
}
