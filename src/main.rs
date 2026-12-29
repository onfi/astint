mod agent;
mod setup;

use agent::Agent;
use astint::{DocStyle, Fix, Input, Level, Linter, Options, Outcome, Report, Severity, adapter, walk};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum, ValueHint};
use clap_complete::Shell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

const LONG_ABOUT: &str = "\
Fail fast, as an agent: a syntax check for every edit, in milliseconds.

Reads the linter configs you already have, and prints nothing when there is nothing to fix.";

const EXAMPLES: &str = "\
Examples:
  astint .                      check a directory, following .gitignore
  astint src/a.ts b.py          check files
  astint --summary ~/src        counts per repository
  astint config src/a.ts        which rules apply, and which do not and why
  astint install claude-code    tell the agent about broken syntax right after an edit
  astint install git            check every commit on this machine

Exit codes:
  0  clean    1  problems found    2  syntax errors    3  could not finish checking

A file or directory named like a command needs a path: ./config";

#[derive(Parser)]
#[command(name = "astint", version, about = "Fail fast, as an agent: a syntax check for every edit, in milliseconds", long_about = LONG_ABOUT, after_help = EXAMPLES)]
#[command(args_conflicts_with_subcommands = true, arg_required_else_help = true, disable_help_subcommand = true, max_term_width = 100)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
    #[command(flatten)]
    check: Check,
}

#[derive(clap::Args)]
struct Check {
    /// Files or directories to check
    #[arg(value_name = "PATH", value_hint = ValueHint::AnyPath)]
    paths: Vec<PathBuf>,
    /// Config of a real linter to use, instead of searching from each file upwards. Repeatable
    #[arg(long, value_name = "[TOOL=]PATH", value_hint = ValueHint::FilePath)]
    config: Vec<String>,
    /// Extra adapter definition, to support another linter. Repeatable
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    adapter: Vec<PathBuf>,
    /// Read the paths from a file, one per line or NUL-separated. `-` for stdin
    #[arg(long, value_name = "LIST", value_hint = ValueHint::FilePath)]
    files_from: Option<PathBuf>,
    /// Check stdin as if it were this file
    #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
    stdin_filename: Option<PathBuf>,
    /// Exit with 1 for warnings too
    #[arg(long)]
    error_on_warnings: bool,
    /// Print counts per repository instead of each problem
    #[arg(long)]
    summary: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show which rules apply to a file, and which do not and why
    Config {
        #[arg(required = true, value_name = "FILE", value_hint = ValueHint::FilePath)]
        files: Vec<PathBuf>,
        /// Config of a real linter to use, instead of searching from each file upwards. Repeatable
        #[arg(long, value_name = "[TOOL=]PATH", value_hint = ValueHint::FilePath)]
        config: Vec<String>,
        /// Extra adapter definition. Repeatable
        #[arg(long, value_name = "PATH", value_hint = ValueHint::FilePath)]
        adapter: Vec<PathBuf>,
    },
    /// Put astint in the path, once for every repository on this machine
    Install {
        #[arg(value_enum, required = true, value_name = "TARGET")]
        targets: Vec<Target>,
    },
    /// Take it away again
    Uninstall {
        #[arg(value_enum, required = true, value_name = "TARGET")]
        targets: Vec<Target>,
    },
    /// Show or change how strict the hooks are in this repository
    Level {
        #[arg(value_enum)]
        level: Option<LevelArg>,
    },
    /// Print a completion script for your shell
    #[command(after_help = COMPLETIONS)]
    Completions {
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Called by the hooks themselves
    #[command(hide = true)]
    Hook {
        #[command(subcommand)]
        target: HookTarget,
    },
}

#[derive(Subcommand)]
enum HookTarget {
    /// Reads the staged files from stdin, and prints only what must stop the commit
    Git,
    #[command(flatten)]
    Agent(Agent),
}

const COMPLETIONS: &str = "\
Examples:
  bash  astint completions bash > ~/.local/share/bash-completion/completions/astint
  zsh   astint completions zsh > ~/.zfunc/_astint      (with ~/.zfunc in your fpath)
  fish  astint completions fish > ~/.config/fish/completions/astint.fish";

#[derive(ValueEnum, Clone, Copy)]
enum Target {
    /// Tell Claude Code about broken syntax right after an edit
    ClaudeCode,
    /// The same for Codex
    Codex,
    /// The same for Cursor
    Cursor,
    /// The same for GitHub Copilot CLI
    Copilot,
    /// The same for Antigravity
    Antigravity,
    /// Check the staged files on every `git commit`
    Git,
}

impl Target {
    fn agent(self) -> Option<Agent> {
        Some(match self {
            Target::ClaudeCode => Agent::ClaudeCode,
            Target::Codex => Agent::Codex,
            Target::Cursor => Agent::Cursor,
            Target::Copilot => Agent::Copilot,
            Target::Antigravity => Agent::Antigravity,
            Target::Git => return None,
        })
    }
}

#[derive(ValueEnum, Clone, Copy)]
enum LevelArg {
    /// Stop for anything there is to fix (default)
    All,
    /// Stop only for broken syntax
    Syntax,
    /// Do not check at all
    Off,
}

/// File names on Unix are not always valid text.
#[cfg(unix)]
fn path_from_bytes(b: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(b).into()
}

#[cfg(not(unix))]
fn path_from_bytes(b: &[u8]) -> PathBuf {
    String::from_utf8_lossy(b).into_owned().into()
}

struct Args {
    options: Options,
    inputs: Vec<Input>,
    roots: Vec<PathBuf>,
    strict: bool,
    summary: bool,
}

fn options(configs: Vec<String>, adapters: Vec<PathBuf>) -> Result<Options, String> {
    let read = |p: PathBuf| {
        let fail = |e: String| format!("{}: {e}", p.display());
        adapter::parse(&std::fs::read_to_string(&p).map_err(|e| fail(e.to_string()))?).map_err(fail)
    };
    let split = |c: String| match c.split_once('=') {
        Some((t, p)) => (Some(t.into()), p.into()),
        None => (None, c.into()),
    };
    Ok(Options { configs: configs.into_iter().map(split).collect(), adapters: adapters.into_iter().map(read).collect::<Result<_, _>>()? })
}

fn split_paths(text: &[u8]) -> Vec<PathBuf> {
    let sep = if text.contains(&0) { 0 } else { b'\n' };
    text.split(|&b| b == sep).map(|f| f.strip_suffix(b"\r").unwrap_or(f)).filter(|f| !f.is_empty()).map(path_from_bytes).collect()
}

fn read_stdin() -> Result<Vec<u8>, String> {
    let mut b = Vec::new();
    std::io::stdin().read_to_end(&mut b).map_err(|e| e.to_string())?;
    Ok(b)
}

impl Check {
    fn prepare(self) -> Result<Args, String> {
        let mut paths = self.paths;
        if let Some(l) = self.files_from {
            let text = if l == Path::new("-") { read_stdin()? } else { std::fs::read(&l).map_err(|e| format!("{}: {e}", l.display()))? };
            paths.extend(split_paths(&text));
        }
        let (dirs, mut files): (Vec<_>, Vec<_>) = paths.into_iter().partition(|f| f.is_dir());
        // `./` in front of every path would only add noise
        let dirs: Vec<_> = dirs.into_iter().map(|d| if d == Path::new(".") { PathBuf::new() } else { d }).collect();
        files.extend(walk::files(&dirs));
        let mut inputs: Vec<_> = files.into_iter().map(|path| Input { path, content: None }).collect();
        if let Some(path) = self.stdin_filename {
            inputs.push(Input { path, content: Some(read_stdin()?) });
        }
        Ok(Args { options: options(self.config, self.adapter)?, inputs, roots: dirs, strict: self.error_on_warnings, summary: self.summary })
    }
}

fn show_config(linter: &Linter, path: &Path) -> Result<(), String> {
    if let Some(p) = linter.excluded(path)? {
        println!("not checked: excluded in {}", p.display());
        return Ok(());
    }
    let r = linter.resolve(path)?;
    println!("config:");
    match r.configs.len() {
        0 => println!("  none (built-in defaults, or an excluded file)"),
        _ => r.configs.iter().for_each(|c| println!("  {}", c.display())),
    }
    if path.extension().is_some_and(|e| e == "py" || e == "pyi") && linter.uses_docs(path) {
        let (style, file) = linter.doc_style(path)?;
        let from = file.map_or("nothing says otherwise".into(), |f| f.display().to_string());
        let note = if style == DocStyle::Pep257 { ", which does not say how to write parameters" } else { "" };
        println!("docstrings: {}{note} ({from})", format!("{style:?}").to_lowercase());
    }
    println!("active rules:");
    for a in &r.rules.rules {
        let s = if a.severity == Severity::Error { "error" } else { "warn" };
        let o = if a.options.is_empty() { String::new() } else { format!(" {}", serde_json::to_string(&a.options).unwrap_or_default()) };
        println!("  {s:5} {}/{}{o}", a.tool, a.def.name);
    }
    if !r.unsupported.is_empty() {
        println!("not checked:");
        r.unsupported.iter().for_each(|u| println!("  {}/{}: {}", u.tool, u.rule, u.reason));
    }
    Ok(())
}

/// Lists counts and top rules, starting with the repository that has the most problems.
fn summarize(out: &mut impl Write, reports: &[Report], roots: &[PathBuf]) {
    #[derive(Default)]
    struct Count {
        files: usize,
        flagged: usize,
        syntax: usize,
        failed: usize,
        rules: BTreeMap<String, usize>,
    }
    let mut repos = Default::default();
    let mut all: BTreeMap<&Path, Count> = BTreeMap::new();
    for r in reports.iter().filter(|r| !matches!(r.outcome, Outcome::Skipped)) {
        let c = all.entry(walk::project(&r.path, roots, &mut repos)).or_default();
        c.files += 1;
        match &r.outcome {
            Outcome::Violations(ds) => {
                c.flagged += 1;
                ds.iter().for_each(|d| *c.rules.entry(d.rule.clone()).or_default() += 1);
            }
            Outcome::SyntaxError { .. } => c.syntax += 1,
            Outcome::Failed(_) => c.failed += 1,
            _ => {}
        }
    }
    let sum = |f: fn(&Count) -> usize| all.values().map(f).sum::<usize>();
    let _ = writeln!(out, "{} files: {} with syntax errors, {} with problems, {} unreadable", sum(|c| c.files), sum(|c| c.syntax), sum(|c| c.flagged), sum(|c| c.failed));
    let mut list: Vec<_> = all.iter().collect();
    list.sort_by_key(|(_, c)| std::cmp::Reverse(c.syntax + c.flagged + c.failed));
    for (p, c) in list {
        let p = if p.as_os_str().is_empty() { Path::new(".") } else { p };
        let _ = writeln!(out, "\n{}\n  {} files: {} with syntax errors, {} with problems, {} unreadable", p.display(), c.files, c.syntax, c.flagged, c.failed);
        let mut rules: Vec<_> = c.rules.iter().collect();
        rules.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        rules.iter().take(5).for_each(|(r, n)| drop(writeln!(out, "    {n:6} {r}")));
        if rules.len() > 5 {
            let _ = writeln!(out, "           and {} more rules", rules.len() - 5);
        }
    }
}

/// Past this many files, the command names the directory instead of each file.
const MAX_LISTED: usize = 30;

fn quote(s: &str) -> String {
    let plain = !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || "/\\._-+=:@".contains(c));
    if plain { s.into() } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

/// The command to paste. The real tools find their own version and config from the directory they run in.
fn fix_command(fix: &Fix, files: &BTreeSet<PathBuf>) -> String {
    let cwd = std::env::current_dir().unwrap_or_default();
    let relative = |p: &Path| {
        let abs = std::path::absolute(p).unwrap_or_else(|_| p.into());
        abs.strip_prefix(&fix.dir).map(Path::to_path_buf).unwrap_or(abs)
    };
    let list = if files.len() > MAX_LISTED { ".".into() } else { files.iter().map(|f| quote(&relative(f).to_string_lossy())).collect::<Vec<_>>().join(" ") };
    let command = fix.command.replace("{files}", &list);
    if fix.dir == cwd {
        return command;
    }
    let dir = fix.dir.strip_prefix(&cwd).unwrap_or(&fix.dir);
    format!("(cd {} && {command})", quote(&dir.to_string_lossy()))
}

fn run() -> Result<u8, String> {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            // Exit code 2 means a syntax error here, not wrong usage
            return Ok(if e.use_stderr() { 3 } else { 0 });
        }
    };
    let args = match cli.command {
        None => cli.check.prepare()?,
        Some(Cmd::Config { files, config, adapter }) => {
            let linter = Linter::new(options(config, adapter)?)?;
            return files.iter().try_for_each(|f| show_config(&linter, f)).map(|_| 0);
        }
        Some(Cmd::Install { targets }) => return targets.iter().try_for_each(|t| t.agent().map_or_else(setup::install_git, Agent::install)).map(|_| 0),
        Some(Cmd::Uninstall { targets }) => return targets.iter().try_for_each(|t| t.agent().map_or_else(setup::uninstall_git, Agent::uninstall)).map(|_| 0),
        Some(Cmd::Level { level }) => {
            let name = level.and_then(|l| l.to_possible_value());
            return setup::level(name.as_ref().map(|n| n.get_name())).map(|_| 0);
        }
        Some(Cmd::Completions { shell }) => {
            clap_complete::generate(shell, &mut Cli::command(), "astint", &mut std::io::stdout());
            return Ok(0);
        }
        Some(Cmd::Hook { target: HookTarget::Agent(a) }) => return a.hook(),
        Some(Cmd::Hook { target: HookTarget::Git }) => return git_hook(),
    };
    let linter = Linter::new(args.options)?;
    let reports = linter.run(args.inputs);
    let mut out = BufWriter::new(std::io::stdout().lock());
    if args.summary {
        summarize(&mut out, &reports, &args.roots);
    }
    let (code, failures) = print(&mut out, &reports, args.strict, args.summary);
    let _ = out.flush();
    for f in failures.iter().filter(|_| !args.summary) {
        eprintln!("astint: {f}");
    }
    if args.summary && !failures.is_empty() {
        eprintln!("astint: {} files or configs could not be checked (run without --summary for details)", failures.len());
    }
    Ok(code)
}

/// Returns the exit code, and what could not be checked.
fn print(out: &mut impl Write, reports: &[Report], strict: bool, quiet: bool) -> (u8, BTreeSet<String>) {
    let mut code = 0;
    let mut failures = BTreeSet::new();
    let mut fixes: BTreeMap<(std::cmp::Reverse<Severity>, Arc<Fix>), BTreeSet<PathBuf>> = BTreeMap::new();
    for r in reports {
        let p = r.path.display();
        let c = match &r.outcome {
            Outcome::Clean | Outcome::Skipped => 0,
            Outcome::Violations(ds) => {
                for d in ds.iter().filter(|_| !quiet) {
                    // The real tool fixes these on its own, so one command replaces the whole list
                    if let Some(f) = &d.fix {
                        fixes.entry((std::cmp::Reverse(d.severity), f.clone())).or_default().insert(r.path.clone());
                        continue;
                    }
                    let s = if d.severity == Severity::Error { "error" } else { "warn" };
                    let _ = writeln!(out, "{p}:{}:{}: {s}[{}] {}", d.line, d.column, d.rule, d.message);
                }
                (strict || ds.iter().any(|d| d.severity == Severity::Error)) as u8
            }
            Outcome::SyntaxError { line, column, message } => {
                if !quiet {
                    let _ = writeln!(out, "{p}:{line}:{column}: error[syntax] {message}");
                }
                2
            }
            Outcome::Failed(e) => {
                // Do not repeat the same config error once per file
                if r.resolved.is_some() {
                    failures.insert(format!("{p}: {e}"));
                } else {
                    failures.insert(e.clone());
                }
                3
            }
        };
        code = code.max(c);
    }
    for ((severity, fix), files) in &fixes {
        let n = files.len();
        let s = if severity.0 == Severity::Error { "error" } else { "warn" };
        let _ = writeln!(out, "{s}[fix] {n} file{} can be fixed by running:\n  {}", if n == 1 { "" } else { "s" }, fix_command(fix, files));
    }
    (code, failures)
}

/// A commit stops only for what someone can fix right now. A file or config astint cannot read is no reason.
fn git_hook() -> Result<u8, String> {
    let linter = Linter::new(Options::default())?;
    let inputs = split_paths(&read_stdin()?).into_iter().map(|path| Input { path, content: None }).collect();
    let mut reports = linter.run(inputs);
    for r in &mut reports {
        if let Outcome::Violations(ds) = &mut r.outcome {
            setup::keep_changed(&r.path, ds);
        }
    }
    let here = setup::git_level(Path::new("."));
    reports.retain(|r| {
        let level = here.or_else(|| linter.level(&r.path).ok().flatten()).unwrap_or(Level::All);
        match r.outcome {
            Outcome::SyntaxError { .. } => level != Level::Off,
            Outcome::Violations(_) => level == Level::All,
            _ => false,
        }
    });
    let mut text = Vec::new();
    if print(&mut text, &reports, false, false).0 == 0 {
        return Ok(0);
    }
    let _ = std::io::stdout().write_all(&text);
    Ok(1)
}

fn main() -> ExitCode {
    match run() {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("astint: {e}");
            ExitCode::from(3)
        }
    }
}
