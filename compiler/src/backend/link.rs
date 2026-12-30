//! LLVM IR to an executable, quickly.
//!
//! Most of the time of a small build is starting tools, so this finds the real
//! `clang` once, compiles the runtime once, and calls the linker directly
//! where it knows how. All of it is kept in a cache folder that can be deleted
//! at any time.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use super::OptLevel;

const RUNTIME: &str = concat!(
    include_str!("../../../runtime/powers.h"),
    include_str!("../../../runtime/flash_rt.c"),
    include_str!("../../../runtime/regex.c")
);
/// Runs object files directly; see the comment in the file.
const LOADER: Option<&str> = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some(include_str!("../../../runtime/loader.c"))
} else {
    None
};

/// How many finished programs the cache keeps.
const KEEP: usize = 200;

/// Identifies a build. Different inputs give different file names.
pub struct Key(DefaultHasher, DefaultHasher);

impl Key {
    /// Starts with what every build depends on: the compiler itself.
    pub fn new() -> Self {
        let mut k = Key::empty();
        if let Ok(exe) = std::env::current_exe() {
            k.file(&exe);
        }
        k.with(std::env::var_os("FLASH_CC"))
    }
    fn empty() -> Self {
        let mut second = DefaultHasher::new();
        1.hash(&mut second);
        Key(DefaultHasher::new(), second)
    }
    pub fn with(mut self, x: impl Hash) -> Self {
        x.hash(&mut self.0);
        x.hash(&mut self.1);
        self
    }
    fn file(&mut self, path: &Path) {
        let info = std::fs::metadata(path).ok();
        let id = (path, info.as_ref().map(|m| m.len()), info.and_then(|m| m.modified().ok()));
        id.hash(&mut self.0);
        id.hash(&mut self.1);
    }
    fn name(&self) -> String {
        format!("{:016x}{:016x}", self.0.finish(), self.1.finish())
    }
}

impl Default for Key {
    fn default() -> Self {
        Key::new()
    }
}

/// `$FLASH_CACHE_DIR`, or `flash` in the user's cache folder. `None` if it
/// cannot be created.
pub fn cache_dir() -> Option<PathBuf> {
    let var = |n| std::env::var_os(n).filter(|v| !v.is_empty()).map(PathBuf::from);
    let dir = var("FLASH_CACHE_DIR")
        .or_else(|| var("XDG_CACHE_HOME").map(|d| d.join("flash")))
        .or_else(|| var("HOME").map(|d| d.join(".cache/flash")))?;
    // What is in here gets executed: nobody else may write to it.
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir.join("bin")).ok()?;
    Some(dir)
}

/// A program that is ready to run.
pub struct Program {
    path: PathBuf,
    /// Runs `path` if it is an object file.
    runner: Option<PathBuf>,
    /// Deleted when dropped, instead of staying in the cache.
    temporary: bool,
}

impl Program {
    pub fn command(&self) -> Command {
        match &self.runner {
            Some(r) => {
                let mut c = Command::new(r);
                c.arg(&self.path);
                c
            }
            None => Command::new(&self.path),
        }
    }
    pub fn is_temporary(&self) -> bool {
        self.temporary
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        if self.temporary {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Finds the program for `key` in the cache, or builds it. `emit` gives the
/// module and whether to keep the program; it is not called for a cached one.
/// `None` if `emit` gives nothing.
pub fn cached(
    key: &Key,
    opt: OptLevel,
    emit: impl FnOnce() -> Option<(String, bool)>,
) -> Result<Option<Program>, String> {
    let dir = cache_dir()
        .ok_or("cannot create the cache folder; set FLASH_CACHE_DIR to a folder that can be written")?;
    let bin = dir.join("bin");
    let tools = tools(&dir);
    let runner = match LOADER {
        Some(loader) if tools.sdk.is_some() => runner(&dir, &tools, loader)?,
        _ => None,
    };
    let path = bin.join(key.name());
    if in_use(&path) {
        return Ok(Some(Program { path, runner, temporary: false }));
    }
    let Some((ir, keep)) = emit() else { return Ok(None) };
    let program = Program { path: temp_name(&bin), runner, temporary: true };
    if program.runner.is_some() {
        compile(&dir, &tools, &ir, opt, &program.path)?;
    } else {
        build(&ir, opt, &program.path)?;
    }
    if !keep {
        return Ok(Some(program));
    }
    std::fs::rename(&program.path, &path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    prune(&bin);
    Ok(Some(Program { path, runner: program.runner.clone(), temporary: false }))
}

/// Whether the cache has this program. Marks it as new, so that another `flash`
/// that cleans up at this moment does not take it away before it starts. A file
/// is empty if the computer stopped before its content was on the disk.
fn in_use(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else { return false };
    let _ = file.set_modified(std::time::SystemTime::now());
    file.metadata().is_ok_and(|m| m.len() > 0)
}

/// Removes the programs that were not used for the longest time.
fn prune(bin: &Path) {
    let Ok(files) = std::fs::read_dir(bin) else { return };
    let mut files: Vec<_> =
        files.flatten().filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path()))).collect();
    if files.len() > KEEP {
        files.sort();
        for (_, f) in &files[..files.len() - KEEP] {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// A new name in `dir`, for writing a file before it gets its real name.
fn temp_name(dir: &Path) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    dir.join(format!("tmp-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

struct Tools {
    cc: PathBuf,
    /// The macOS SDK, if the linker can be called directly.
    sdk: Option<PathBuf>,
}

/// Finds clang. On macOS the `clang` in the path is a slow wrapper, so the
/// real one is looked up once and remembered.
fn tools(cache: &Path) -> Tools {
    if let Some(cc) = std::env::var_os("FLASH_CC") {
        return Tools { cc: cc.into(), sdk: None };
    }
    let plain = Tools { cc: "clang".into(), sdk: None };
    if !cfg!(target_os = "macos")
        || std::env::var_os("DEVELOPER_DIR").is_some()
        || std::env::var_os("SDKROOT").is_some()
    {
        return plain;
    }
    let file = cache.join("tools");
    let read = |text: &str| {
        let mut lines = text.lines().map(PathBuf::from);
        let t = Tools { cc: lines.next()?, sdk: lines.next() };
        (t.cc.exists() && t.sdk.as_ref()?.exists()).then_some(t)
    };
    if let Some(t) = std::fs::read_to_string(&file).ok().and_then(|t| read(&t)) {
        return t;
    }
    let ask = |args: &[&str]| {
        let o = Command::new("xcrun").args(args).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let found = ask(&["-f", "clang"]).zip(ask(&["--sdk", "macosx", "--show-sdk-path"]));
    let Some((cc, sdk)) = found else { return plain };
    let text = format!("{cc}\n{sdk}\n");
    let _ = write_new(&file, text.as_bytes());
    read(&text).unwrap_or(plain)
}

/// Writes a file so that others see all of it or nothing.
fn write_new(path: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = temp_name(path.parent().unwrap());
    let done = std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, path));
    done.map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let o = cmd.output().map_err(|e| {
        format!(
            "cannot run `{name}`: {e}\nFLASH needs clang to produce executables; install it or set FLASH_CC"
        )
    })?;
    if o.status.success() {
        return Ok(());
    }
    Err(format!("`{name}` failed; this is a bug in FLASH\n{}", String::from_utf8_lossy(&o.stderr)))
}

/// Compiles C code once and keeps the object file.
fn c_object(cache: &Path, tools: &Tools, name: &str, code: &str) -> Result<PathBuf, String> {
    let mut key = Key::empty().with(code);
    key.file(&tools.cc);
    let path = cache.join(format!("{name}-{}.o", key.name()));
    if !path.exists() {
        let base = temp_name(cache);
        let (src, tmp) = (base.with_extension("c"), base.with_extension("o"));
        std::fs::write(&src, code).map_err(|e| format!("cannot write {}: {e}", src.display()))?;
        let mut cmd = Command::new(&tools.cc);
        if let Some(sdk) = &tools.sdk {
            cmd.arg("-isysroot").arg(sdk);
        } else {
            cmd.args(["-D_GNU_SOURCE", "-ffunction-sections", "-fdata-sections"]);
        }
        let done = run(cmd.args(["-std=c11", "-O2", "-c", "-o"]).args([&tmp, &src]));
        let _ = std::fs::remove_file(&src);
        done?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(path)
}

/// The program that runs object files, or `None` if it does not work here.
fn runner(cache: &Path, tools: &Tools, loader: &str) -> Result<Option<PathBuf>, String> {
    let mut key = Key::empty().with(RUNTIME).with(loader);
    key.file(&tools.cc);
    let path = cache.join(format!("runner-{}", key.name()));
    if !path.exists() {
        let (rt, main) = (c_object(cache, tools, "rt", RUNTIME)?, c_object(cache, tools, "loader", loader)?);
        let (tmp, test) = (temp_name(cache), temp_name(cache).with_extension("o"));
        link(tools, &main, &rt, &tmp, false)?;
        let hello = "define i32 @main(i32 %n, ptr %v) {\n  ret i32 42\n}\n";
        compile(cache, tools, hello, OptLevel::O0, &test)?;
        let works = Command::new(&tmp).arg(&test).status().is_ok_and(|s| s.code() == Some(42));
        let _ = std::fs::remove_file(&test);
        if !works {
            let _ = std::fs::remove_file(&tmp);
            return Ok(None);
        }
        std::fs::rename(&tmp, &path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(Some(path))
}

/// Compiles a module to an object file.
fn compile(dir: &Path, tools: &Tools, ir: &str, opt: OptLevel, obj: &Path) -> Result<(), String> {
    let ll = temp_name(dir).with_extension("ll");
    std::fs::write(&ll, ir).map_err(|e| format!("cannot write {}: {e}", ll.display()))?;
    let mut cmd = Command::new(&tools.cc);
    cmd.args([opt.flag(), "-Wno-override-module", "-ffp-contract=off"]);
    if opt == OptLevel::O0 {
        // The default on ARM takes quadratic time for long functions.
        cmd.args(["-mllvm", "-global-isel=0"]);
    }
    if opt == OptLevel::O3 {
        // Runs several turns of an outer loop side by side where that is known
        // to change nothing; see docs/adr/0011-less-work.md.
        for flag in [
            "enable-unroll-and-jam",
            "allow-unroll-and-jam",
            "unroll-and-jam-count=4",
            "unroll-and-jam-threshold=400",
        ] {
            cmd.args(["-mllvm", &format!("-{flag}")]);
        }
    }
    let done = run(cmd.args(["-c", "-o"]).args([obj, &ll]));
    let _ = std::fs::remove_file(&ll);
    done
}

/// Compiles and links a module to an executable.
pub fn build(ir: &str, opt: OptLevel, out: &Path) -> Result<(), String> {
    let cache = cache_dir();
    let dir = match &cache {
        Some(d) => d.clone(),
        None => {
            let own = std::env::temp_dir().join(format!("flash-{}", std::process::id()));
            // Fails if it exists: others may have prepared it.
            let made = std::fs::DirBuilder::new().mode(0o700).create(&own);
            made.map_err(|e| format!("cannot create {}: {e}", own.display()))?;
            own
        }
    };
    let tools = tools(&dir);
    let obj = temp_name(&dir).with_extension("o");
    let result = c_object(&dir, &tools, "rt", RUNTIME).and_then(|rt| {
        compile(&dir, &tools, ir, opt, &obj).and_then(|()| link(&tools, &obj, &rt, out, true))
    });
    let _ = std::fs::remove_file(&obj);
    if cache.is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

/// `strip` leaves out what the program does not use.
fn link(tools: &Tools, obj: &Path, rt: &Path, out: &Path, strip: bool) -> Result<(), String> {
    let mut cmd = Command::new(&tools.cc);
    if let Some(sdk) = &tools.sdk {
        // What clang would run, without starting clang again.
        let ld = tools.cc.with_file_name("ld");
        let version = "13.0";
        let direct = Command::new(ld)
            .args(["-arch", if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" }])
            .args(["-platform_version", "macos", version, version, "-syslibroot"])
            .arg(sdk)
            .arg("-o")
            .args([out, obj, rt])
            .args(strip.then_some("-dead_strip"))
            .arg("-lSystem")
            .output();
        if direct.is_ok_and(|o| o.status.success()) {
            return Ok(());
        }
        cmd.arg("-isysroot").arg(sdk);
    }
    if strip {
        cmd.arg(if cfg!(target_os = "macos") { "-Wl,-dead_strip" } else { "-Wl,--gc-sections" });
    }
    run(cmd.arg("-o").args([out, obj, rt]).arg("-lm"))
}
