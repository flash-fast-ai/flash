//! The `flash` command.

mod driver;

use std::collections::HashSet;
use std::io::{IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use flashc::backend::{self, Key, OptLevel};
use flashc::diag::{Diag, Source};

const HELP: &str = "\
FLASH 0.2.0

Usage:
  flash run <file.fl> [-O0..-O3] [-- args]   Build and run
  flash build <file.fl> [-O0..-O3] [-o out]  Build an executable
  flash check <file.fl> [--json]             Report errors without building
  flash fix <file.fl>                        Apply the suggested fixes
  flash test <file.fl> [--json]              Run the `test` blocks
  flash skill [screens|video|mcp|more]       Print the guide for AI
  flash skill install [project folder]       Give it to Claude, Codex, Cursor, ...
  flash mcp                                  Serve these commands over MCP
  flash driver <android|ios> [device]        Control a phone; see docs/drivers.md
  flash version                              Print the version

`-` instead of a file reads the program from standard input. `flash fix -`
writes the result to standard output.

Options:
  -O0..-O3       Optimization level (default -O0; -O means -O3)
  -o <path>      Where `build` writes the executable
  --emit llvm    With `build`: print LLVM IR instead of building
  --json         Print the result as JSON
  --timings      Print how long each stage took

Exit codes: 0 success, 1 errors in the program or failed tests, 2 wrong usage
or tool failure. `flash run` exits with the program's own code (101 after a
panic).
";

/// What an AI reads: the language, and pages for when they are needed.
const SKILL: &str = include_str!("../../skills/flash/SKILL.md");
const PAGES: [(&str, &str); 4] = [
    ("screens", include_str!("../../skills/flash/screens.md")),
    ("mcp", include_str!("../../skills/flash/mcp.md")),
    ("video", include_str!("../../skills/flash/video.md")),
    ("more", include_str!("../../skills/flash/more.md")),
];
const MCP: &str = include_str!("../../tools/mcp.fl");

/// In the plan, not in this version. See ROADMAP.md.
const PLANNED: &[&str] = &["fmt", "lint", "bench", "doc", "clean", "pkg"];

/// How often `fix` checks again after applying fixes.
const FIX_ROUNDS: usize = 100;

/// How many errors are printed. `--json` gives all.
const SHOWN: usize = 20;

/// `print!` and `println!` crash if nobody reads the output, as in `| head`.
macro_rules! say {
    (line $($a:tt)*) => { say!("{}\n", format_args!($($a)*)) };
    ($($a:tt)*) => {
        match write!(std::io::stdout(), $($a)*) {
            Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => {
                eprintln!("flash: cannot write the output: {e}");
                std::process::exit(2);
            }
            _ => {}
        }
    };
}

struct Options {
    file: String,
    opt: OptLevel,
    out: Option<PathBuf>,
    emit_llvm: bool,
    json: bool,
    timings: bool,
    args: Vec<String>,
}

fn main() -> ExitCode {
    let args: Result<Vec<String>, _> = std::env::args_os().skip(1).map(|a| a.into_string()).collect();
    let done = match args {
        Ok(args) => dispatch(&args),
        Err(a) => Err(format!("the argument `{}` is not UTF-8", a.to_string_lossy())),
    };
    match done {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("flash: {msg}");
            ExitCode::from(2)
        }
    }
}

/// Where AI tools look for skills. The first two are always written: many tools
/// read `.agents`. The others are for the tools that this user has.
const SKILL_HOMES: [&str; 6] = [".claude", ".agents", ".codex", ".cursor", ".gemini", ".copilot"];

/// Writes the guide where AI tools find it: for one project, or for the user.
fn install_skill(project: Option<&Path>) -> Result<(), String> {
    let root = match project {
        Some(p) if p.is_dir() => p.to_path_buf(),
        Some(p) => return Err(format!("{} is not a folder", p.display())),
        None => std::env::var_os("HOME").ok_or("HOME is not set")?.into(),
    };
    for (i, home) in SKILL_HOMES.iter().enumerate() {
        if i >= 2 && (project.is_some() || !root.join(home).is_dir()) {
            continue;
        }
        let dir = root.join(home).join("skills/flash");
        let main = dir.join("SKILL.md");
        if std::fs::read_to_string(&main).is_ok_and(|old| !old.contains("\n# FLASH\n")) {
            return Err(format!("{} is another skill; it was not changed", main.display()));
        }
        let fail = |e| format!("cannot write {}: {e}", dir.display());
        std::fs::create_dir_all(&dir).map_err(fail)?;
        std::fs::write(&main, SKILL).map_err(fail)?;
        for (name, text) in PAGES {
            std::fs::write(dir.join(format!("{name}.md")), text).map_err(fail)?;
        }
        say!(line "{}", dir.display());
    }
    Ok(())
}

fn dispatch(args: &[String]) -> Result<ExitCode, String> {
    let Some(cmd) = args.first() else {
        say!("{HELP}");
        return Ok(ExitCode::from(2));
    };
    match &cmd[..] {
        "help" | "--help" | "-h" => say!("{HELP}"),
        "version" | "--version" | "-V" => say!(line "flash {}", env!("CARGO_PKG_VERSION")),
        "skill" => match args.get(1) {
            None => say!("{SKILL}"),
            Some(word) if word == "install" => install_skill(args.get(2).map(Path::new))?,
            Some(page) => match PAGES.iter().find(|p| p.0 == page) {
                Some(p) => say!("{}", p.1),
                None => {
                    return Err("the pages of `flash skill` are `screens`, `video`, `mcp` and `more`; `flash skill install` copies it".into())
                }
            },
        },
        "run" => return run(&parse_options(cmd, &args[1..])?),
        "build" => return build(&parse_options(cmd, &args[1..])?),
        "check" => return check(&parse_options(cmd, &args[1..])?),
        "fix" => return fix(&parse_options(cmd, &args[1..])?),
        "test" => return test(&parse_options(cmd, &args[1..])?),
        "mcp" => {
            let me = std::env::current_exe().map_err(|e| format!("cannot find the flash program: {e}"))?;
            let me = me.to_str().ok_or("the path of flash is not UTF-8")?;
            return run_source(Source::new("mcp.fl", MCP), OptLevel::O0, false, &[me.into()]);
        }
        "driver" => match &args[1..] {
            [kind] => driver::serve(kind, None)?,
            [kind, device] => driver::serve(kind, Some(device))?,
            _ => {
                return Err(
                    "`flash driver` needs `android` or `ios`, then a device if there are several".into()
                )
            }
        },
        c if PLANNED.contains(&c) => return Err(format!("`flash {c}` is planned but not implemented yet")),
        c => return Err(format!("unknown command `{c}`; run `flash help`")),
    }
    Ok(ExitCode::SUCCESS)
}

fn parse_options(cmd: &str, args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        file: String::new(),
        opt: OptLevel::O0,
        out: None,
        emit_llvm: false,
        json: false,
        timings: false,
        args: Vec::new(),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match (&a[..], cmd) {
            ("--", "run") => {
                o.args = it.cloned().collect();
                break;
            }
            ("-O0", "run" | "build" | "test") => o.opt = OptLevel::O0,
            ("-O1", "run" | "build" | "test") => o.opt = OptLevel::O1,
            ("-O2", "run" | "build" | "test") => o.opt = OptLevel::O2,
            ("-O3" | "-O", "run" | "build" | "test") => o.opt = OptLevel::O3,
            ("-o", "build") => o.out = Some(it.next().ok_or("`-o` needs a path")?.into()),
            ("--emit", "build") => match it.next().map(|s| &s[..]) {
                Some("llvm") => o.emit_llvm = true,
                _ => return Err("`--emit` supports only `llvm`".into()),
            },
            ("--json", "check" | "test") => o.json = true,
            ("--timings", "run" | "build" | "check") => o.timings = true,
            (f, _) if (f == "-" || !f.starts_with('-')) && o.file.is_empty() => o.file = f.into(),
            (f, _) => return Err(format!("unexpected argument `{f}` for `flash {cmd}`")),
        }
    }
    if o.file.is_empty() {
        return Err(format!("`flash {cmd}` needs a file, such as `flash {cmd} app.fl`"));
    }
    if o.file != "-" && Path::new(&o.file).extension().is_none_or(|e| e != "fl") {
        return Err(format!("`{}` is not a `.fl` file", o.file));
    }
    Ok(o)
}

fn load(file: &str) -> Result<Source, String> {
    if file == "-" {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text).map_err(|e| format!("cannot read standard input: {e}"))?;
        return Ok(Source::new("stdin.fl", text));
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    Ok(Source::new(file, text))
}

fn show(src: &Source, diags: &[Diag]) {
    for d in diags.iter().take(SHOWN) {
        eprintln!("{}", src.render(d));
    }
    if diags.len() > SHOWN {
        let fixable = diags.iter().filter(|d| d.is_error() && d.fix.is_some()).count();
        eprintln!("... and {} more; `flash fix` repairs {fixable} of all", diags.len() - SHOWN);
    }
}

fn check(o: &Options) -> Result<ExitCode, String> {
    let start = Instant::now();
    let src = load(&o.file)?;
    let (program, diags) = flashc::analyze(&src, false);
    if o.json {
        say!(line "{}", src.render_json(&diags));
    } else {
        show(&src, &diags);
    }
    if o.timings {
        eprintln!("check: {:.2?}", start.elapsed());
    }
    Ok(ExitCode::from(u8::from(program.is_none())))
}

/// Work that pays only if LLVM optimizes too.
fn improve(program: &mut flashc::ir::Program, opt: OptLevel) {
    if matches!(opt, OptLevel::O2 | OptLevel::O3) {
        flashc::ranges::prove(program);
        program.optimized = true;
    }
}

fn build(o: &Options) -> Result<ExitCode, String> {
    let start = Instant::now();
    let src = load(&o.file)?;
    let (program, diags) = flashc::analyze(&src, false);
    show(&src, &diags);
    let Some(mut program) = program else { return Ok(ExitCode::from(1)) };
    improve(&mut program, o.opt);
    if o.emit_llvm {
        say!("{}", backend::llvm::emit(&program, false));
        return Ok(ExitCode::SUCCESS);
    }
    let out = match &o.out {
        Some(p) => p.clone(),
        None if o.file == "-" => return Err("`flash build -` needs `-o <path>`".into()),
        None => PathBuf::from(Path::new(&o.file).file_stem().unwrap()),
    };
    let same = |a: &Path, b: &Path| a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b));
    if same(&out, Path::new(&o.file)) {
        return Err("the output would overwrite the source file".into());
    }
    let folder = out.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if out.is_dir() || !folder.is_dir() {
        let why = if out.is_dir() { "it is a folder" } else { "its folder does not exist" };
        return Err(format!("cannot write {}: {why}", out.display()));
    }
    let (front, back) = (start.elapsed(), Instant::now());
    backend::build(&program, false, o.opt, &out)?;
    if o.timings {
        eprintln!("check: {front:.2?}\nbackend: {:.2?}", back.elapsed());
    }
    Ok(ExitCode::SUCCESS)
}

fn run(o: &Options) -> Result<ExitCode, String> {
    run_source(load(&o.file)?, o.opt, o.timings, &o.args)
}

/// Builds a program, or finds it in the cache, and becomes it.
fn run_source(src: Source, opt: OptLevel, timings: bool, args: &[String]) -> Result<ExitCode, String> {
    let start = Instant::now();
    let key = Key::new().with(src.user_text()).with(&src.path).with(opt.flag());
    let mut front = start.elapsed();
    let built = backend::cached(&key, opt, || {
        let (program, diags) = flashc::analyze(&src, false);
        show(&src, &diags);
        front = start.elapsed();
        // A program with warnings shows them every time.
        program.map(|mut p| {
            improve(&mut p, opt);
            (backend::llvm::emit(&p, false), diags.is_empty())
        })
    })?;
    let Some(built) = built else { return Ok(ExitCode::from(1)) };
    if timings {
        eprintln!("check: {front:.2?}\nbackend: {:.2?}", start.elapsed() - front);
    }
    let mut cmd = built.command();
    cmd.args(args);
    // So that the program can start `flash driver`.
    if let Ok(me) = std::env::current_exe() {
        cmd.env("FLASH_BIN", me);
    }
    if !built.is_temporary() {
        return Err(format!("cannot run the program: {}", cmd.exec()));
    }
    let status = cmd.status().map_err(|e| format!("cannot run the program: {e}"))?;
    match status.code() {
        Some(code) => Ok(ExitCode::from(code as u8)),
        None => Err(format!("the program was stopped by the system ({status})")),
    }
}

/// Applies fixes until there is nothing left to apply. Returns the new text
/// and a line about each fix; line numbers are from when it was applied.
fn apply_fixes(src: &Source) -> (String, Vec<String>) {
    let mut text = src.user_text().to_string();
    let mut log = Vec::new();
    // Fixes that undo each other must not go round in circles.
    let mut seen = HashSet::new();
    for _ in 0..FIX_ROUNDS {
        let now = Source::new(&src.path[..], &text[..]);
        let (new, lines) = now.apply_fixes(&flashc::analyze(&now, true).1);
        if new == text || !seen.insert(new.clone()) {
            break;
        }
        log.extend(lines);
        text = new;
    }
    (text, log)
}

fn fix(o: &Options) -> Result<ExitCode, String> {
    let src = load(&o.file)?;
    let (text, log) = apply_fixes(&src);
    let count = log.len();
    if o.file == "-" {
        say!("{text}");
    } else if count > 0 {
        std::fs::write(&o.file, &text).map_err(|e| format!("cannot write {}: {e}", o.file))?;
    }
    let now = Source::new(&src.path[..], text);
    let (program, diags) = flashc::analyze(&now, true);
    for line in log {
        eprintln!("{line}");
    }
    eprintln!("{count} {} applied", if count == 1 { "fix" } else { "fixes" });
    show(&now, &diags);
    Ok(ExitCode::from(u8::from(program.is_none())))
}

struct Outcome {
    ok: bool,
    ms: f64,
    output: String,
}

/// Each test runs in its own process, several at a time.
fn test(o: &Options) -> Result<ExitCode, String> {
    let src = load(&o.file)?;
    let (program, diags) = flashc::analyze(&src, true);
    let Some(mut program) = program else {
        if o.json {
            say!(line "{}", src.render_json(&diags));
        } else {
            show(&src, &diags);
        }
        return Ok(ExitCode::from(1));
    };
    show(&src, &diags);
    improve(&mut program, o.opt);
    let key = Key::new().with(src.user_text()).with(&src.path).with(o.opt.flag()).with("test");
    let built =
        backend::cached(&key, o.opt, || Some((backend::llvm::emit(&program, true), diags.is_empty())))?;
    let built = built.expect("the module is always there");
    let count = program.tests.len();
    let results: Mutex<Vec<Option<Outcome>>> = Mutex::new((0..count).map(|_| None).collect());
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).min(count.max(1));
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= count {
                    return;
                }
                let start = Instant::now();
                let r = built.command().arg(i.to_string()).output();
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                let outcome = match r {
                    Ok(r) => {
                        let mut output = String::from_utf8_lossy(&r.stdout).into_owned();
                        output.push_str(&String::from_utf8_lossy(&r.stderr));
                        if r.status.code().is_none() {
                            output.push_str(&format!("stopped by the system ({})\n", r.status));
                        }
                        Outcome { ok: r.status.success(), ms, output }
                    }
                    Err(e) => Outcome { ok: false, ms, output: format!("cannot run the test: {e}\n") },
                };
                results.lock().unwrap()[i] = Some(outcome);
            });
        }
    });
    let results: Vec<Outcome> = results.into_inner().unwrap().into_iter().flatten().collect();
    let failed = results.iter().filter(|r| !r.ok).count();
    let tests = program.tests.iter().map(|t| &t.0).zip(&results);
    if o.json {
        let quote = flashc::diag::json_str;
        let items: Vec<String> = tests
            .map(|(name, r)| {
                format!(
                    "{{\"name\":{},\"ok\":{},\"ms\":{:.1},\"output\":{}}}",
                    quote(name),
                    r.ok,
                    r.ms,
                    quote(&r.output)
                )
            })
            .collect();
        say!(line
            "{{\"version\":1,\"file\":{},\"ok\":{},\"passed\":{},\"failed\":{failed},\"tests\":[{}]}}",
            quote(&src.path),
            failed == 0,
            count - failed,
            items.join(",")
        );
    } else {
        let color = std::io::stdout().is_terminal();
        let mut out = std::io::stdout().lock();
        for (name, r) in tests {
            let word = match (r.ok, color) {
                (true, true) => "\x1b[32mpass\x1b[0m",
                (false, true) => "\x1b[31mFAIL\x1b[0m",
                (true, false) => "pass",
                (false, false) => "FAIL",
            };
            let _ = writeln!(out, "{word} {name}");
            if !r.ok {
                for l in r.output.lines() {
                    let _ = writeln!(out, "     {l}");
                }
            }
        }
        let _ = writeln!(out, "{} passed, {failed} failed", count - failed);
    }
    Ok(ExitCode::from(u8::from(failed > 0)))
}
