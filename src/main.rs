use astint::{Fix, Input, Linter, Options, Outcome, Report, Severity, adapter, walk};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

const HELP: &str = "\
astint - a fast gate that reads the linter config you already have

Usage:
  astint [options] <file|dir>...
  astint [options] --files-from <list>
  astint [options] --stdin-filename <path> < content
  astint config <file>            show which rules apply, and which do not and why

Prints nothing when there is nothing to fix.

Options:
  --config [<tool>=]<path>        config to use (repeatable); default: search from each file upwards
  --adapter <path>                extra adapter definition (repeatable)
  --files-from <list>             file with one path per line, or NUL-separated; `-` for stdin
  --stdin-filename <path>         check stdin as if it were this file
  --error-on-warnings             exit with 1 for warnings too
  --summary                       print counts per repository instead of each problem

Directories are searched according to .gitignore. node_modules, hidden directories
(except .github and the like), *.min.js and *.min.css are skipped.

Exit codes: 0 = clean  1 = problems found  2 = syntax errors  3 = could not finish checking";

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
    strict: bool,
    show_config: bool,
    summary: bool,
    roots: Vec<PathBuf>,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut a = Args { options: Options::default(), inputs: vec![], strict: false, show_config: false, summary: false, roots: vec![] };
    let (mut stdin_name, mut list) = (None, None);
    let mut files: Vec<PathBuf> = Vec::new();
    let mut it = std::env::args_os().skip(1).enumerate();
    let mut only_files = false;
    while let Some((i, arg)) = it.next() {
        let s = arg.to_string_lossy().into_owned();
        if only_files || !s.starts_with('-') {
            if i == 0 && s == "config" {
                a.show_config = true;
            } else {
                files.push(arg.into());
            }
            continue;
        }
        let (flag, inline) = match s.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (s, None),
        };
        let mut value = || inline.clone().or_else(|| it.next().map(|v| v.1.to_string_lossy().into_owned())).ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--" => only_files = true,
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("astint {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--config" => {
                let v = value()?;
                a.options.configs.push(match v.split_once('=') {
                    Some((t, p)) => (Some(t.into()), p.into()),
                    None => (None, v.into()),
                });
            }
            "--adapter" => {
                let p = value()?;
                let t = std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}"))?;
                a.options.adapters.push(adapter::parse(&t).map_err(|e| format!("{p}: {e}"))?);
            }
            "--files-from" => list = Some(value()?),
            "--stdin-filename" => stdin_name = Some(value()?),
            "--error-on-warnings" => a.strict = true,
            "--summary" => a.summary = true,
            f => return Err(format!("unknown option `{f}`")),
        }
    }
    if let Some(l) = list {
        let text = if l == "-" {
            let mut b = Vec::new();
            std::io::stdin().read_to_end(&mut b).map_err(|e| e.to_string())?;
            b
        } else {
            std::fs::read(&l).map_err(|e| format!("{l}: {e}"))?
        };
        let sep = if text.contains(&0) { 0 } else { b'\n' };
        files.extend(text.split(|&b| b == sep).map(|f| f.strip_suffix(b"\r").unwrap_or(f)).filter(|f| !f.is_empty()).map(path_from_bytes));
    }
    let (dirs, mut files): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| !a.show_config && f.is_dir());
    // `./` in front of every path would only add noise
    let dirs: Vec<_> = dirs.into_iter().map(|d| if d == Path::new(".") { PathBuf::new() } else { d }).collect();
    files.extend(walk::files(&dirs));
    a.roots = dirs;
    a.inputs = files.into_iter().map(|path| Input { path, ..Default::default() }).collect();
    if let Some(n) = stdin_name {
        let mut b = Vec::new();
        std::io::stdin().read_to_end(&mut b).map_err(|e| e.to_string())?;
        a.inputs.push(Input { path: n.into(), content: Some(b) });
    }
    Ok(Some(a))
}

fn show_config(linter: &Linter, path: &Path) -> Result<(), String> {
    let r = linter.resolve(path)?;
    println!("config:");
    match r.configs.len() {
        0 => println!("  none (built-in defaults, or an excluded file)"),
        _ => r.configs.iter().for_each(|c| println!("  {}", c.display())),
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
    let Some(args) = parse_args()? else { return Ok(0) };
    let linter = Linter::new(args.options)?;
    if args.show_config {
        for i in &args.inputs {
            show_config(&linter, &i.path)?;
        }
        return Ok(0);
    }
    let mut code = 0;
    let mut out = BufWriter::new(std::io::stdout().lock());
    let mut failures = BTreeSet::new();
    let mut fixes: BTreeMap<(std::cmp::Reverse<Severity>, Arc<Fix>), BTreeSet<PathBuf>> = BTreeMap::new();
    let reports = linter.run(args.inputs);
    if args.summary {
        summarize(&mut out, &reports, &args.roots);
    }
    for r in reports {
        let p = r.path.display();
        let c = match r.outcome {
            Outcome::Clean | Outcome::Skipped => 0,
            Outcome::Violations(ds) => {
                for d in ds.iter().filter(|_| !args.summary) {
                    // The real tool fixes these on its own, so one command replaces the whole list
                    if let Some(f) = &d.fix {
                        fixes.entry((std::cmp::Reverse(d.severity), f.clone())).or_default().insert(r.path.clone());
                        continue;
                    }
                    let s = if d.severity == Severity::Error { "error" } else { "warn" };
                    let _ = writeln!(out, "{p}:{}:{}: {s}[{}] {}", d.line, d.column, d.rule, d.message);
                }
                (args.strict || ds.iter().any(|d| d.severity == Severity::Error)) as u8
            }
            Outcome::SyntaxError { line, column, message } => {
                if !args.summary {
                    let _ = writeln!(out, "{p}:{line}:{column}: error[syntax] {message}");
                }
                2
            }
            Outcome::Failed(e) => {
                // Do not repeat the same config error once per file
                if r.resolved.is_some() {
                    failures.insert(format!("{p}: {e}"));
                } else {
                    failures.insert(e);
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
    let _ = out.flush();
    for f in failures.iter().filter(|_| !args.summary) {
        eprintln!("astint: {f}");
    }
    if args.summary && !failures.is_empty() {
        eprintln!("astint: {} files or configs could not be checked (run without --summary for details)", failures.len());
    }
    Ok(code)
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
