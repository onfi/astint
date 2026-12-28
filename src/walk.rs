//! Collects the files to check from directories.

use crate::FileType;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use rayon::prelude::*;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Hidden directories that people edit as part of a repository
const HIDDEN: &[&str] = &[".github", ".gitlab", ".circleci", ".githooks", ".husky", ".storybook", ".vscode", ".devcontainer"];

/// Directories to skip even without a `.gitignore`
const SKIP: &[&str] = &["node_modules", "bower_components", "__pycache__", "venv", "site-packages"];

/// How deep to look for nested repositories inside an ignored directory
const NESTED_DEPTH: u32 = 3;

/// `.gitignore` files from the outside in. Later ones win.
type Ignores = Arc<Vec<Arc<Gitignore>>>;

struct Walk {
    files: Mutex<Vec<PathBuf>>,
    /// The user's own settings, independent of any repository
    global: Arc<Gitignore>,
}

/// Collects files according to `.gitignore`. The roots may contain any number of repositories.
///
/// A repository that bundles others usually ignores them in its own `.gitignore`.
/// A nested repository is independent of its parent, so it is searched even inside an ignored place.
pub fn files(roots: &[PathBuf]) -> Vec<PathBuf> {
    let global = Arc::new(Gitignore::global().0);
    let mut files = Vec::new();
    for root in roots {
        // Match on absolute paths, then restore the way the root was written
        let abs = if root.as_os_str().is_empty() { std::env::current_dir() } else { std::path::absolute(root) }.unwrap_or_else(|_| root.clone());
        let w = Walk { files: Mutex::new(Vec::new()), global: global.clone() };
        rayon::scope(|s| w.dir(s, abs.clone(), w.inherited(&abs)));
        let found = w.files.into_inner().unwrap();
        files.par_extend(found.into_par_iter().map(|p| p.strip_prefix(&abs).map(|r| root.join(r)).unwrap_or(p)));
    }
    files.par_sort_unstable();
    files.dedup();
    files
}

fn is_ignored(ignores: &[Arc<Gitignore>], p: &Path, dir: bool) -> bool {
    ignores.iter().rev().map(|g| g.matched(p, dir)).find(|m| !m.is_none()).is_some_and(|m| m.is_ignore())
}

fn skipped(name: &str) -> bool {
    SKIP.contains(&name) || (name.starts_with('.') && !HIDDEN.contains(&name))
}

impl Walk {
    /// The `.gitignore` files above, when starting in the middle of a repository
    fn inherited(&self, root: &Path) -> Ignores {
        let mut list = vec![];
        if !root.join(".git").exists() {
            for d in root.ancestors().skip(1) {
                if d.join(".gitignore").is_file() {
                    let mut b = GitignoreBuilder::new(d);
                    b.add(d.join(".gitignore"));
                    list.extend(b.build().map(Arc::new));
                }
                if d.join(".git").exists() {
                    break;
                }
            }
        }
        list.push(self.global.clone());
        list.reverse();
        Arc::new(list)
    }

    fn dir<'s>(&'s self, s: &rayon::Scope<'s>, dir: PathBuf, mut ignores: Ignores) {
        let Ok(entries) = std::fs::read_dir(&dir) else { return };
        let entries: Vec<_> = entries.flatten().collect();
        let has = |n: &str| entries.iter().any(|e| e.file_name() == n);
        let mut own = Vec::new();
        if has(".git") {
            ignores = Arc::new(vec![self.global.clone()]);
            own.push(dir.join(".git/info/exclude"));
        }
        if has(".gitignore") {
            own.push(dir.join(".gitignore"));
        }
        for f in own.iter().filter(|f| f.is_file()) {
            let mut b = GitignoreBuilder::new(&dir);
            b.add(f);
            if let Ok(g) = b.build() {
                Arc::make_mut(&mut ignores).push(Arc::new(g));
            }
        }
        let mut files = Vec::new();
        for e in entries {
            let Ok(t) = e.file_type() else { continue };
            let p = e.path();
            if t.is_dir() {
                // `go/pkg/mod` holds Go dependencies
                if skipped(&e.file_name().to_string_lossy()) || p.ends_with("pkg/mod") {
                    continue;
                }
                let ignores = ignores.clone();
                if is_ignored(&ignores, &p, true) {
                    s.spawn(move |s| self.nested(s, p, NESTED_DEPTH));
                } else {
                    s.spawn(move |s| self.dir(s, p, ignores));
                }
            } else if t.is_file() && wanted(&p) && !is_ignored(&ignores, &p, false) {
                files.push(p);
            }
        }
        self.files.lock().unwrap().append(&mut files);
    }

    /// Looks for nested repositories only, inside an ignored place.
    fn nested<'s>(&'s self, s: &rayon::Scope<'s>, dir: PathBuf, depth: u32) {
        if dir.join(".git").exists() {
            return self.dir(s, dir, Arc::new(vec![]));
        }
        if depth == 0 {
            return;
        }
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) && !skipped(&e.file_name().to_string_lossy()) {
                let p = e.path();
                s.spawn(move |s| self.nested(s, p, depth - 1));
            }
        }
    }
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

/// Windows has no executable bit, so `#!` alone decides.
#[cfg(not(unix))]
fn is_executable(_: &Path) -> bool {
    true
}

fn has_shebang(p: &Path) -> bool {
    let mut head = [0; 2];
    std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut head)).is_ok() && &head == b"#!"
}

fn wanted(p: &Path) -> bool {
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.ends_with(".min.js") || name.ends_with(".min.css") {
        return false;
    }
    // A file without an extension counts only if it is executable and starts with `#!`
    FileType::from_path(p).is_some() || (p.extension().is_none() && !name.starts_with('.') && is_executable(p) && has_shebang(p))
}

/// What to count by: the nearest repository, or else the directory right under the root.
pub fn project<'p>(path: &'p Path, roots: &[PathBuf], repos: &mut rustc_hash::FxHashMap<PathBuf, bool>) -> &'p Path {
    for d in path.ancestors().skip(1) {
        let repo = match repos.get(d) {
            Some(r) => *r,
            None => {
                let r = d.join(".git").exists();
                repos.insert(d.into(), r);
                r
            }
        };
        if repo {
            return d;
        }
        if roots.iter().any(|r| r == d) {
            break;
        }
    }
    let root = roots.iter().find(|r| path.starts_with(r));
    root.and_then(|r| {
        let depth = path.components().count() - r.components().count();
        path.ancestors().nth(depth.saturating_sub(1).max(1))
    })
    .unwrap_or(path.parent().unwrap_or(path))
}
