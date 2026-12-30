//! Controls an iOS simulator.
//!
//! The work happens in `drivers/ios/helper.m`, a small process inside the
//! simulator. This side chooses and boots the simulator, builds the helper
//! once with the user's Xcode, passes messages on with a time limit, and does
//! what only the Mac can do: installing and stopping apps.

use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SOURCE: &str = include_str!("../../../drivers/ios/helper.m");

/// Serves requests until standard input ends. Problems, even with starting,
/// are the answer to a request, so that the program that asks sees them.
pub fn serve(device: Option<&str>) -> Result<(), String> {
    let mut driver = Driver { wanted: device, helper: None };
    let mut early = driver.start();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| format!("cannot read a request: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let answer = match std::mem::replace(&mut early, Ok(())) {
            Ok(()) => driver.answer(&line),
            Err(e) => Answer::Error(e),
        };
        let id = match Json::parse(&line).as_ref().and_then(|r| r.get("id")) {
            Some(Json::Number(n)) => n.to_string(),
            Some(Json::Text(t)) => quote(t),
            _ => "null".into(),
        };
        let text = match answer {
            Answer::Line(l) => l,
            Answer::Done => format!("{{\"id\":{id},\"result\":true}}"),
            Answer::Error(e) => format!("{{\"id\":{id},\"error\":{{\"message\":{}}}}}", quote(&e)),
        };
        let mut out = std::io::stdout().lock();
        writeln!(out, "{text}").and_then(|()| out.flush()).map_err(|e| format!("cannot answer: {e}"))?;
    }
    Ok(())
}

enum Answer {
    /// What the helper said, as it is.
    Line(String),
    Done,
    Error(String),
}

impl From<Result<(), String>> for Answer {
    fn from(r: Result<(), String>) -> Self {
        r.map_or_else(Answer::Error, |()| Answer::Done)
    }
}

struct Driver<'a> {
    wanted: Option<&'a str>,
    helper: Option<Helper>,
}

impl Driver<'_> {
    /// Makes sure that the helper runs, booting and building what is missing.
    fn start(&mut self) -> Result<(), String> {
        if self.helper.is_none() {
            let xcode = Xcode::find()?;
            let devices = xcode.devices()?;
            let device = choose(&devices, self.wanted)?;
            if !device.booted {
                eprintln!("flash: booting {} (iOS {})", device.name, device.version());
                let boot = ["bootstatus", &device.udid, "-b"];
                xcode.simctl(&boot, 300).map_err(|e| format!("cannot boot {}: {e}", device.name))?;
            }
            self.helper = Some(Helper::start(xcode, device)?);
        }
        Ok(())
    }

    fn answer(&mut self, line: &str) -> Answer {
        let request = match Json::parse(line) {
            Some(r @ Json::Object(_)) => r,
            _ => return Answer::Error("the request is not a JSON object".into()),
        };
        if !matches!(request.get("params"), None | Some(Json::Null | Json::Object(_))) {
            return Answer::Error("`params` must be an object".into());
        }
        if let Err(e) = self.start() {
            return Answer::Error(e);
        }
        let helper = self.helper.as_mut().unwrap();
        let param = |name| request.get("params").and_then(|p| p.get(name));
        let text = |name| param(name).and_then(Json::text).ok_or(format!("`{name}` must be text"));
        match request.get("method").and_then(Json::text) {
            Some("install") => return text("path").and_then(|p| helper.install(p)).into(),
            Some("stop") => return text("app").and_then(|a| helper.stop(a)).into(),
            _ => {}
        }
        // The helper has shorter limits of its own; this is for when it hangs.
        let typed = param("text").and_then(Json::text).map_or(0, str::len) as f64 / 100.0;
        let held = param("seconds").and_then(Json::number).unwrap_or(0.0);
        let limit = Duration::from_secs_f64(45.0 + typed + held.clamp(0.0, 60.0));
        let answer = match request.get("method").and_then(Json::text) {
            Some("shot") => text("path").map(|p| helper.shot(p, limit)),
            _ => Ok(helper.ask(line, limit).map(Answer::Line)),
        };
        match answer {
            Ok(Ok(a)) => a,
            Err(e) => Answer::Error(e),
            Ok(Err(lost)) => {
                self.helper = None; // The next request starts a new one.
                Answer::Error(lost)
            }
        }
    }
}

/// The running helper.
struct Helper {
    xcode: Xcode,
    udid: String,
    name: String,
    process: Child,
    input: ChildStdin,
    answers: Receiver<String>,
    /// The last thing it said on standard error.
    complaint: Arc<Mutex<String>>,
}

impl Helper {
    fn start(xcode: Xcode, device: &Device) -> Result<Self, String> {
        let program = xcode.helper()?;
        let mut process = Command::new(&xcode.simctl)
            .args(["spawn", &device.udid])
            .arg(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run simctl: {e}"))?;
        let input = process.stdin.take().unwrap();
        let (send, answers) = channel();
        let out = BufReader::new(process.stdout.take().unwrap());
        std::thread::spawn(move || out.lines().map_while(Result::ok).try_for_each(|l| send.send(l)));
        let complaint = Arc::new(Mutex::new(String::new()));
        let (err, last) = (BufReader::new(process.stderr.take().unwrap()), complaint.clone());
        std::thread::spawn(move || {
            // Apple's frameworks log lines like `t = 1.00s Tap`.
            for l in err.lines().map_while(Result::ok).filter(|l| !l.trim_start().starts_with("t =")) {
                *last.lock().unwrap() = l;
            }
        });
        let (udid, name) = (device.udid.clone(), device.name.clone());
        Ok(Helper { xcode, udid, name, process, input, answers, complaint })
    }

    /// Passes a request on. An error means that the helper is lost.
    fn ask(&mut self, line: &str, limit: Duration) -> Result<String, String> {
        let sent = writeln!(self.input, "{line}").and_then(|()| self.input.flush());
        let answer = match sent {
            Ok(()) => self.answers.recv_timeout(limit),
            Err(_) => Err(RecvTimeoutError::Disconnected),
        };
        answer.map_err(|e| {
            let booted =
                self.xcode.devices().is_ok_and(|d| d.iter().any(|d| d.udid == self.udid && d.booted));
            if !booted {
                return format!("the simulator {} was shut down", self.name);
            }
            if e == RecvTimeoutError::Timeout {
                return format!("{} did not answer within {:.0} seconds", self.name, limit.as_secs_f64());
            }
            let why = self.complaint.lock().unwrap();
            format!("the helper in {} stopped; the next request starts it again. {why}", self.name)
        })
    }

    /// The helper writes to the cache folder, and this side moves the picture,
    /// because simulators may not write everywhere the user can.
    fn shot(&mut self, path: &str, limit: Duration) -> Result<Answer, String> {
        let to = Path::new(path);
        if !to.is_absolute() {
            return Ok(Answer::Error(format!("`{path}` must be an absolute path")));
        }
        let from = match cache() {
            Ok(dir) => dir.join(format!("tmp-{}.png", std::process::id())),
            Err(e) => return Ok(Answer::Error(e)),
        };
        let params = quote(&from.to_string_lossy());
        let line =
            self.ask(&format!("{{\"id\":0,\"method\":\"shot\",\"params\":{{\"path\":{params}}}}}"), limit)?;
        let error =
            Json::parse(&line).and_then(|a| Some(a.get("error")?.get("message")?.text()?.to_string()));
        if let Some(e) = error {
            return Ok(Answer::Error(e));
        }
        let moved = std::fs::rename(&from, to).or_else(|_| {
            // Another disk.
            let copied = std::fs::copy(&from, to).map(|_| ());
            let _ = std::fs::remove_file(&from);
            copied
        });
        Ok(moved.map_err(|e| format!("cannot write {path}: {e}")).into())
    }

    fn install(&self, path: &str) -> Result<(), String> {
        if !Path::new(path).is_absolute() || !path.trim_end_matches('/').ends_with(".app") {
            return Err(format!("`{path}` must be the absolute path of an .app folder"));
        }
        if !Path::new(path).is_dir() {
            return Err(format!("there is no app at {path}"));
        }
        self.xcode.simctl(&["install", &self.udid, path], 180).map(|_| ())
    }

    fn stop(&self, app: &str) -> Result<(), String> {
        let valid = |c: char| c.is_ascii_alphanumeric() || ".-_".contains(c);
        if app.is_empty() || app.starts_with('-') || !app.chars().all(valid) {
            return Err(format!("`{app}` is not a bundle id"));
        }
        match self.xcode.simctl(&["terminate", &self.udid, app], 30) {
            Err(e) if !e.contains("found nothing to terminate") => Err(e),
            _ => Ok(()),
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn cache() -> Result<PathBuf, String> {
    flashc::backend::cache_dir()
        .ok_or("cannot create the cache folder; set FLASH_CACHE_DIR to a folder that can be written".into())
}

struct Xcode {
    /// `Xcode.app/Contents/Developer`.
    folder: PathBuf,
    simctl: PathBuf,
}

impl Xcode {
    fn find() -> Result<Self, String> {
        let missing =
            "controlling iOS needs Xcode, which is free in the App Store; after installing it, run \
                       `sudo xcode-select -s /Applications/Xcode.app`";
        let folder = match std::env::var_os("DEVELOPER_DIR").filter(|v| !v.is_empty()) {
            Some(d) => PathBuf::from(d),
            None => {
                let o = Command::new("xcode-select").arg("-p").output().map_err(|_| missing)?;
                PathBuf::from(String::from_utf8_lossy(&o.stdout).trim())
            }
        };
        // `DEVELOPER_DIR` may name the app itself.
        let inside = folder.join("Contents/Developer");
        let folder = if inside.is_dir() { inside } else { folder };
        let simctl = folder.join("usr/bin/simctl");
        if !simctl.exists() {
            return Err(missing.into());
        }
        Ok(Xcode { folder, simctl })
    }

    /// Runs `simctl`; the error is what it says.
    fn simctl(&self, args: &[&str], seconds: u64) -> Result<String, String> {
        run(Command::new(&self.simctl).args(args), Duration::from_secs(seconds))
    }

    fn devices(&self) -> Result<Vec<Device>, String> {
        parse_devices(&self.simctl(&["list", "-j", "devices"], 60)?)
            .ok_or("cannot understand the list of simulators from simctl".into())
    }

    /// The helper program, built if this Xcode has not built it yet.
    fn helper(&self) -> Result<PathBuf, String> {
        let version = std::fs::read(self.folder.join("../version.plist")).unwrap_or_default();
        let mut key = DefaultHasher::new();
        (SOURCE, &self.folder, version).hash(&mut key);
        let dir = cache()?;
        let path = dir.join(format!("ios-helper-{:016x}", key.finish()));
        if path.exists() {
            return Ok(path);
        }
        eprintln!("flash: building the iOS helper with Xcode; this happens once");
        let platform = self.folder.join("Platforms/iPhoneSimulator.platform/Developer");
        let base = dir.join(format!("tmp-{}-ios", std::process::id()));
        let (source, program) = (base.with_extension("m"), base.with_extension("out"));
        std::fs::write(&source, SOURCE).map_err(|e| format!("cannot write {}: {e}", source.display()))?;
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" };
        let mut clang = Command::new(self.folder.join("Toolchains/XcodeDefault.xctoolchain/usr/bin/clang"));
        clang.args(["-target", &format!("{arch}-apple-ios{MIN_IOS}.0-simulator"), "-fobjc-arc", "-O1"]);
        clang.arg("-isysroot").arg(platform.join("SDKs/iPhoneSimulator.sdk"));
        clang.arg("-F").arg(platform.join("Library/Frameworks"));
        for f in ["Foundation", "CoreGraphics", "UIKit", "XCTest", "XCUIAutomation"] {
            clang.args(["-framework", f]);
        }
        for d in ["Library/Frameworks", "Library/PrivateFrameworks", "usr/lib"] {
            clang.arg("-Xlinker").arg("-rpath").arg("-Xlinker").arg(platform.join(d));
        }
        let built = run(clang.arg(&source).arg("-o").arg(&program), Duration::from_secs(180));
        let _ = std::fs::remove_file(&source);
        built.map_err(|e| format!("cannot build the iOS helper with {}:\n{e}", self.folder.display()))?;
        std::fs::rename(&program, &path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        Ok(path)
    }
}

/// Runs a program without a shell and returns what it prints. The error is
/// what it says on standard error.
fn run(command: &mut Command, limit: Duration) -> Result<String, String> {
    let name =
        Path::new(command.get_program()).file_name().unwrap_or_default().to_string_lossy().into_owned();
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| format!("cannot run {name}: {e}"))?;
    fn read(mut from: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut data = Vec::new();
            let _ = from.read_to_end(&mut data);
            String::from_utf8_lossy(&data).trim().to_string()
        })
    }
    let (out, err) = (read(child.stdout.take().unwrap()), read(child.stderr.take().unwrap()));
    let end = Instant::now() + limit;
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| format!("cannot wait for {name}: {e}"))? {
            break s;
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{name} did not finish within {} seconds", limit.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    if status.success() {
        Ok(out)
    } else {
        Err(if err.is_empty() { format!("{name} failed ({status})") } else { err })
    }
}

/// Apple's automation framework in Xcode does not run on older versions.
const MIN_IOS: u32 = 17;

#[derive(Debug, PartialEq)]
struct Device {
    name: String,
    udid: String,
    ios: Vec<u32>,
    booted: bool,
}

impl Device {
    fn version(&self) -> String {
        self.ios.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
    }
}

/// Reads `simctl list -j devices`.
fn parse_devices(json: &str) -> Option<Vec<Device>> {
    let list = Json::parse(json)?;
    let Json::Object(runtimes) = list.get("devices")? else { return None };
    let mut devices = Vec::new();
    for (runtime, list) in runtimes {
        // Such as `com.apple.CoreSimulator.SimRuntime.iOS-26-3`.
        let Some((_, version)) = runtime.split_once(".iOS-") else { continue };
        let ios: Vec<u32> = version.split('-').filter_map(|n| n.parse().ok()).collect();
        let Json::List(list) = list else { return None };
        for d in list.iter().filter(|d| d.get("isAvailable") == Some(&Json::Bool(true))) {
            let text = |name| Some(d.get(name)?.text()?.to_string());
            let booted = text("state")? == "Booted";
            devices.push(Device { name: text("name")?, udid: text("udid")?, ios: ios.clone(), booted });
        }
    }
    Some(devices)
}

/// The device that the user means: a name or a UDID, or the one that runs.
fn choose<'d>(devices: &'d [Device], wanted: Option<&str>) -> Result<&'d Device, String> {
    let names = |list: &[&Device]| {
        let mut names: Vec<_> = list.iter().map(|d| format!("`{}`", d.name)).collect();
        names.sort();
        names.dedup();
        names.join(", ")
    };
    let all: Vec<_> = devices.iter().collect();
    let found: Vec<&Device> = match wanted {
        Some(w) => all
            .iter()
            .filter(|d| d.udid.eq_ignore_ascii_case(w) || d.name.eq_ignore_ascii_case(w))
            .copied()
            .collect(),
        None => all.iter().filter(|d| d.booted).copied().collect(),
    };
    let running: Vec<_> = found.iter().filter(|d| d.booted).copied().collect();
    let device = match (&running[..], wanted) {
        ([one], _) => one,
        ([], Some(w)) => found.iter().max_by_key(|d| &d.ios).ok_or_else(|| {
            format!(
                "no simulator is called `{w}`; there are {}. Real iPhones and iPads are not supported yet: \
                 they need a helper signed with your Apple developer identity",
                if all.is_empty() { "none, add one in Xcode".into() } else { names(&all) }
            )
        })?,
        ([], None) if all.is_empty() => return Err("there are no iOS simulators; add one in Xcode".into()),
        ([], None) => {
            let newest = all.iter().max_by_key(|d| &d.ios).unwrap();
            return Err(format!(
                "no iOS simulator is running; name one to start it, such as `flash driver ios \"{}\"`. There are {}",
                newest.name,
                names(&all)
            ));
        }
        (several, _) => {
            let list: Vec<_> =
                several.iter().map(|d| format!("{} (iOS {}) {}", d.name, d.version(), d.udid)).collect();
            return Err(format!("several simulators are running; choose one by its id: {}", list.join(", ")));
        }
    };
    if device.ios.first().is_some_and(|&v| v < MIN_IOS) {
        return Err(format!(
            "{} has iOS {}; iOS {MIN_IOS} or later is needed",
            device.name,
            device.version()
        ));
    }
    Ok(device)
}

/// As much JSON as requests and `simctl` need.
#[derive(Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn parse(text: &str) -> Option<Json> {
        let mut rest = text;
        let value = Json::value(&mut rest, 0)?;
        rest.trim_start().is_empty().then_some(value)
    }

    fn value(rest: &mut &str, depth: usize) -> Option<Json> {
        *rest = rest.trim_start();
        if depth > 100 {
            return None;
        }
        for (word, value) in [("null", Json::Null), ("true", Json::Bool(true)), ("false", Json::Bool(false))]
        {
            if let Some(r) = rest.strip_prefix(word) {
                *rest = r;
                return Some(value);
            }
        }
        match rest.chars().next()? {
            '"' => Json::string(rest).map(Json::Text),
            '[' => {
                let mut list = Vec::new();
                Json::items(rest, ']', |r| {
                    list.push(Json::value(r, depth + 1)?);
                    Some(())
                })?;
                Some(Json::List(list))
            }
            '{' => {
                let mut fields = Vec::new();
                Json::items(rest, '}', |r| {
                    let name = Json::string(r)?;
                    *r = r.trim_start().strip_prefix(':')?;
                    fields.push((name, Json::value(r, depth + 1)?));
                    Some(())
                })?;
                Some(Json::Object(fields))
            }
            _ => {
                let end = rest.find(|c: char| !"+-.eE0123456789".contains(c)).unwrap_or(rest.len());
                let (number, r) = rest.split_at(end);
                *rest = r;
                number.parse().ok().map(Json::Number)
            }
        }
    }

    /// Reads what is between brackets, with commas in between.
    fn items(rest: &mut &str, close: char, mut item: impl FnMut(&mut &str) -> Option<()>) -> Option<()> {
        *rest = rest[1..].trim_start();
        if let Some(r) = rest.strip_prefix(close) {
            *rest = r;
            return Some(());
        }
        loop {
            *rest = rest.trim_start();
            item(rest)?;
            *rest = rest.trim_start();
            let next = rest.chars().next()?;
            *rest = &rest[next.len_utf8()..];
            if next == close {
                return Some(());
            }
            (next == ',').then_some(())?;
        }
    }

    fn string(rest: &mut &str) -> Option<String> {
        let mut units: Vec<u16> = Vec::new(); // `\u` escapes are UTF-16.
        let mut chars = rest.strip_prefix('"')?.chars();
        loop {
            let c = match chars.next()? {
                '"' => break,
                '\\' => match chars.next()? {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'u' => {
                        let hex = chars.as_str().get(..4)?;
                        units.push(u16::from_str_radix(hex, 16).ok()?);
                        chars = chars.as_str()[4..].chars();
                        continue;
                    }
                    c => c,
                },
                c => c,
            };
            units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        }
        *rest = chars.as_str();
        Some(String::from_utf16_lossy(&units))
    }

    fn get(&self, name: &str) -> Option<&Json> {
        let Json::Object(fields) = self else { return None };
        fields.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }
    fn text(&self) -> Option<&str> {
        if let Json::Text(t) = self {
            Some(t)
        } else {
            None
        }
    }
    fn number(&self) -> Option<f64> {
        if let Json::Number(n) = self {
            Some(*n)
        } else {
            None
        }
    }
}

/// Text as JSON.
fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if (c as u32) < 0x20 => _ = write!(out, "\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out + "\""
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"{ "devices" : {
        "com.apple.CoreSimulator.SimRuntime.iOS-18-2" : [
            {"udid":"A-1","isAvailable":true,"state":"Shutdown","name":"iPhone 16"},
            {"udid":"A-2","isAvailable":true,"state":"Shutdown","name":"iPhone 17"},
            {"udid":"A-3","isAvailable":false,"state":"Shutdown","name":"iPhone 5"}],
        "com.apple.CoreSimulator.SimRuntime.iOS-26-3" : [
            {"udid":"B-1","isAvailable":true,"state":"Shutdown","name":"iPhone 17"},
            {"udid":"B-2","isAvailable":true,"state":"Shutdown","name":"iPad (\u0041\/16) \ud83d\ude00"}],
        "com.apple.CoreSimulator.SimRuntime.iOS-16-4" : [
            {"udid":"C-1","isAvailable":true,"state":"Shutdown","name":"iPhone 8"}],
        "com.apple.CoreSimulator.SimRuntime.watchOS-11-2" : [
            {"udid":"W-1","isAvailable":true,"state":"Booted","name":"Apple Watch"}] } }"#;

    fn boot(udids: &[&str]) -> Vec<Device> {
        let mut devices = parse_devices(LIST).unwrap();
        devices.iter_mut().for_each(|d| d.booted = udids.contains(&d.udid.as_str()));
        devices
    }

    #[test]
    fn reads_the_list_of_simctl() {
        let devices = parse_devices(LIST).unwrap();
        assert_eq!(devices.len(), 5, "no watch, nothing unavailable");
        let ipad = devices.iter().find(|d| d.udid == "B-2").unwrap();
        assert_eq!((ipad.name.as_str(), ipad.version().as_str()), ("iPad (A/16) 😀", "26.3"));
        assert_eq!(parse_devices("{}"), None);
        assert_eq!(parse_devices("no such command"), None);
    }

    #[test]
    fn chooses_a_device() {
        let id = |booted: &[&str], wanted| choose(&boot(booted), wanted).map(|d| d.udid.clone());
        let error = |booted: &[&str], wanted| id(booted, wanted).unwrap_err();
        assert_eq!(id(&["A-1"], None).unwrap(), "A-1");
        assert_eq!(id(&[], Some("iphone 16")).unwrap(), "A-1");
        assert_eq!(id(&[], Some("a-2")).unwrap(), "A-2");
        assert_eq!(id(&[], Some("iPhone 17")).unwrap(), "B-1", "the newest iOS");
        assert_eq!(id(&["A-2"], Some("iPhone 17")).unwrap(), "A-2", "the running one");
        assert!(error(&[], None).contains("flash driver ios \""));
        assert!(error(&["A-1", "B-1"], None).contains("iPhone 16 (iOS 18.2) A-1, iPhone 17 (iOS 26.3) B-1"));
        assert!(error(&["A-2", "B-1"], Some("iPhone 17")).contains("choose one by its id"));
        assert!(error(&[], Some("My phone")).contains("Real iPhones"));
        assert!(error(&[], Some("iPhone 8")).contains("iOS 17 or later"));
        assert!(choose(&[], None).unwrap_err().contains("add one in Xcode"));
    }

    #[test]
    fn reads_and_writes_json() {
        let text = |t: &str| Json::parse(t).and_then(|j| j.text().map(str::to_string));
        for t in ["", "plain", "a\"b\\c\n\t\u{1}", "日本 👩‍👩‍👧 é", "$(id) `id` ; '"] {
            assert_eq!(text(&quote(t)).as_deref(), Some(t));
        }
        let request = Json::parse(r#" {"id": 1, "params": {"x": -1.5e2, "list": [1, [], {}], "no": null}} "#);
        let params = request.as_ref().and_then(|r| r.get("params")).unwrap();
        assert_eq!(params.get("x").and_then(Json::number), Some(-150.0));
        for bad in
            ["", "{", "[1,]", "[1 2]", "{\"a\"}", "\"x", "\"\\u12\"", "\"\\u日本\"", "tru", "1 2", "{,}"]
        {
            assert_eq!(Json::parse(bad), None, "{bad}");
        }
        assert_eq!(Json::parse(&"[".repeat(100_000)), None);
    }

    #[test]
    fn programs_have_a_time_limit_and_no_shell() {
        let run = |args: &[&str], ms| run(Command::new(args[0]).args(&args[1..]), Duration::from_millis(ms));
        assert_eq!(run(&["echo", "$(id); `id`"], 5000).unwrap(), "$(id); `id`");
        assert!(run(&["sleep", "10"], 50).unwrap_err().contains("did not finish"));
        assert!(run(&["ls", "/no/such/folder"], 5000).unwrap_err().contains("No such file"));
        assert!(run(&["no-such-program"], 5000).unwrap_err().contains("cannot run no-such-program"));
    }
}
