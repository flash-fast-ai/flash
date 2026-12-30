//! Finds `adb`, the device and the tools that compile the helper.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::{run, LIMIT};

const SOURCE: &str = include_str!("../../../../drivers/android/FlashDriver.java");
/// The oldest Android that the helper runs on: 8.0.
const OLDEST: u32 = 26;

pub const BOOTING: &str = "the device is still starting; try again when its home screen is there";

/// `adb`, for one device.
pub struct Adb {
    program: PathBuf,
    pub serial: String,
}

impl Adb {
    pub fn find(device: Option<&str>) -> Result<Adb, String> {
        let program = in_path("adb")
            .into_iter()
            .chain(roots().into_iter().map(|r| r.join("platform-tools/adb")))
            .find(|p| p.is_file())
            .ok_or(
                "cannot find `adb`; install the Android SDK platform tools, or set ANDROID_HOME to the SDK",
            )?;
        // The first use starts the adb server, which takes seconds.
        let list = run(Command::new(&program).arg("devices"), Duration::from_secs(20))?;
        if !list.status.success() {
            return Err(format!("`adb devices` failed: {}", String::from_utf8_lossy(&list.stderr).trim()));
        }
        let default = std::env::var("ANDROID_SERIAL").ok().filter(|s| !s.is_empty());
        let serial = choose(&String::from_utf8_lossy(&list.stdout), device.or(default.as_deref()))?;
        Ok(Adb { program, serial })
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.program);
        c.arg("-s").arg(&self.serial).args(args);
        c
    }

    /// What the command writes. An error if it fails.
    pub fn run(&self, args: &[&str], limit: Duration) -> Result<Vec<u8>, String> {
        let o = run(&mut self.command(args), limit)?;
        if o.status.success() {
            return Ok(o.stdout);
        }
        let text = [o.stdout, o.stderr].concat();
        Err(format!("`adb {}` failed: {}", args[0], String::from_utf8_lossy(&text).trim()))
    }

    /// Runs a script on the device. Put `quoted` around what comes from a program.
    pub fn shell(&self, script: &str, limit: Duration) -> Result<String, String> {
        Ok(String::from_utf8_lossy(&self.run(&["shell", script], limit)?).into_owned())
    }

    /// What to add to an error if the device is gone.
    pub fn state(&self) -> &'static str {
        match self.run(&["get-state"], Duration::from_secs(5)) {
            Ok(s) if s.starts_with(b"device") => "",
            _ => "; the device is not connected any more",
        }
    }
}

/// One word for the device's shell, whatever is in it.
pub fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The serial number of the device to use, from the output of `adb devices`.
fn choose(list: &str, wanted: Option<&str>) -> Result<String, String> {
    let lines = list.lines().skip_while(|l| !l.starts_with("List of devices")).skip(1);
    let all: Vec<(&str, &str)> =
        lines.filter_map(|l| l.split_once(['\t', ' '])).map(|(d, s)| (d, s.trim())).collect();
    let names = |all: &[(&str, &str)]| all.iter().map(|(d, _)| *d).collect::<Vec<_>>().join(", ");
    let usable: Vec<_> = all.iter().copied().filter(|(_, state)| *state == "device").collect();
    let (serial, state) = match (wanted, &usable[..], &all[..]) {
        (Some(w), ..) => *all.iter().find(|(d, _)| *d == w).ok_or_else(|| {
            let there = if all.is_empty() { "none".into() } else { names(&all) };
            format!("no Android device `{w}` is connected; connected: {there}")
        })?,
        (None, [one], _) => *one,
        (None, [], [one, ..]) => *one,
        (None, [], []) => {
            return Err("no Android device is connected; start an emulator, or connect a phone \
                        with USB debugging on"
                .into())
        }
        (None, several, _) => {
            return Err(format!("several Android devices are connected; choose one: {}", names(several)))
        }
    };
    match state {
        "device" => Ok(serial.into()),
        "unauthorized" | "authorizing" => Err(format!(
            "the device {serial} does not trust this computer yet; unlock it and allow USB debugging"
        )),
        "offline" => {
            Err(format!("the device {serial} is offline; it may still be starting, or connect it again"))
        }
        s => Err(format!("the device {serial} cannot be used: {s}")),
    }
}

/// The helper for the device, compiled if this is the first time. The error
/// says what is missing.
pub fn helper() -> Result<PathBuf, String> {
    let cache = flashc::backend::cache_dir().ok_or("there is no cache folder; set FLASH_CACHE_DIR")?;
    let mut hash = DefaultHasher::new();
    SOURCE.hash(&mut hash);
    let jar = cache.join(format!("flash-{:016x}.jar", hash.finish()));
    if !jar.exists() {
        let work = cache.join(format!("android-{}", std::process::id()));
        let done = compile(&work, &jar);
        let _ = std::fs::remove_dir_all(&work);
        done?;
    }
    Ok(jar)
}

/// Compiles in the folder `work`, then moves the result to `jar`.
fn compile(work: &Path, jar: &Path) -> Result<(), String> {
    let roots = roots();
    let newest = |folder: &str, file: &str| {
        let versions =
            roots.iter().filter_map(|r| std::fs::read_dir(r.join(folder)).ok()).flatten().flatten();
        let found = versions.map(|v| (version(&v.file_name().to_string_lossy()), v.path().join(file)));
        found.filter(|(_, path)| path.is_file()).max()
    };
    let (_, android) = newest("platforms", "android.jar")
        .filter(|(v, _)| v[0] >= OLDEST)
        .ok_or("the Android SDK has no platform (install `platforms;android-35`)")?;
    let (_, d8) = newest("build-tools", "lib/d8.jar")
        .ok_or("the Android SDK has no build tools (install `build-tools;35.0.0`)")?;
    let java = java().ok_or("there is no Java compiler (install a JDK, or set JAVA_HOME)")?;

    eprintln!("flash: compiling the Android helper, once");
    let write = |e| format!("cannot write to {}: {e}", work.display());
    std::fs::create_dir_all(work).map_err(write)?;
    let source = work.join("FlashDriver.java");
    std::fs::write(&source, SOURCE).map_err(write)?;
    let limit = Duration::from_secs(120);
    let tool = |command: &mut Command| {
        let o = run(command, limit)?;
        let text = String::from_utf8_lossy(&o.stderr);
        o.status.success().then_some(()).ok_or(format!("the helper does not compile: {}", text.trim()))
    };
    let classes = work.join("classes");
    tool(
        Command::new(java.join("javac"))
            .args(["--release", "11", "-encoding", "UTF-8", "-nowarn", "-cp"])
            .args([&android, Path::new("-d"), &classes, &source]),
    )?;
    let classes = std::fs::read_dir(&classes).map_err(write)?.flatten().map(|f| f.path());
    let out = work.join("helper.jar");
    tool(
        Command::new(java.join("java"))
            .arg("-cp")
            .arg(&d8)
            .args(["com.android.tools.r8.D8", "--release", "--min-api", &OLDEST.to_string(), "--lib"])
            .args([&android, Path::new("--output"), &out])
            .args(classes),
    )?;
    std::fs::rename(&out, jar).map_err(|e| format!("cannot write {}: {e}", jar.display()))
}

/// The numbers in a name such as `android-35-ext14` or `36.0.0-rc1`, to compare.
fn version(name: &str) -> [u32; 3] {
    let release = name.strip_prefix("android-").unwrap_or(name);
    let release = release.split('-').next().unwrap_or("");
    let mut numbers = release.split('.').map(|n| n.parse().unwrap_or(0));
    [(); 3].map(|()| numbers.next().unwrap_or(0))
}

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Where the Android SDK may be.
fn roots() -> Vec<PathBuf> {
    let home = |path| var("HOME").map(|h| h.join(path));
    let known =
        [var("ANDROID_HOME"), var("ANDROID_SDK_ROOT"), home("Library/Android/sdk"), home("Android/Sdk")];
    // An `adb` in the path is usually a part of an SDK.
    let adb =
        in_path("adb").into_iter().filter_map(|p| Some(p.canonicalize().ok()?.parent()?.parent()?.into()));
    known.into_iter().flatten().chain(adb).filter(|r: &PathBuf| r.is_dir()).collect()
}

fn in_path(program: &str) -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).map(|d| d.join(program)).filter(|p| p.is_file()).collect()
}

/// The `bin` folder of a JDK.
fn java() -> Option<PathBuf> {
    let studio = [
        "/Applications/Android Studio.app/Contents/jbr/Contents/Home",
        "/opt/android-studio/jbr",
        "/usr/local/android-studio/jbr",
    ];
    let known = var("JAVA_HOME").into_iter().chain(studio.map(PathBuf::from)).map(|d| d.join("bin"));
    let mut all = known.chain(in_path("javac").into_iter().filter_map(|p| Some(p.parent()?.to_path_buf())));
    all.find(|bin| {
        // Without a JDK, macOS has a `javac` that only opens a window.
        let stub = cfg!(target_os = "macos") && bin == Path::new("/usr/bin");
        let asks =
            || run(&mut Command::new("/usr/libexec/java_home"), LIMIT).is_ok_and(|o| o.status.success());
        bin.join("javac").is_file() && bin.join("java").is_file() && (!stub || asks())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "* daemon started successfully\nList of devices attached\n";

    #[test]
    fn chooses_a_device() {
        let choose = |list: &str, wanted| choose(&format!("{HEAD}{list}\n\n"), wanted);
        let two = "emulator-5554\tdevice\nR58\tdevice";
        assert_eq!(choose("R58\tdevice", None).unwrap(), "R58");
        assert_eq!(choose(two, Some("R58")).unwrap(), "R58");
        assert_eq!(choose("a\tunauthorized\nb\tdevice\nc\toffline", None).unwrap(), "b");
        for (list, wanted, part) in [
            ("", None, "no Android device is connected"),
            ("", Some("R58"), "connected: none"),
            (two, None, "choose one: emulator-5554, R58"),
            (two, Some("X"), "`X` is connected; connected: emulator-5554, R58"),
            ("R58\tunauthorized", None, "allow USB debugging"),
            ("R58\toffline", Some("R58"), "offline"),
            ("R58\tno permissions (missing udev rules?)", None, "no permissions"),
        ] {
            let e = choose(list, wanted).unwrap_err();
            assert!(e.contains(part), "{e}");
        }
    }

    #[test]
    fn quotes_for_the_shell() {
        for s in ["", "a b", "$(reboot)`x`\\", "it's; \"x\" &\n*", "''"] {
            let o = Command::new("sh").arg("-c").arg(format!("printf %s {}", quoted(s))).output().unwrap();
            assert_eq!(String::from_utf8(o.stdout).unwrap(), s);
        }
    }

    #[test]
    fn compares_versions() {
        assert_eq!(version("android-35-ext14"), [35, 0, 0]);
        assert_eq!(version("36.0.0-rc1"), [36, 0, 0]);
        assert_eq!(version("android-37.1"), [37, 1, 0]);
        assert_eq!(version("android-Baklava"), [0, 0, 0]);
        assert!(version("9.0.0") < version("34.0.0"));
    }
}
