//! Controls an Android device or emulator through `adb`.
//!
//! A small Java program (`drivers/android/FlashDriver.java`) runs on the
//! device and answers most requests itself, which takes milliseconds. Where it
//! cannot be compiled, `plain` does the same with the commands every device
//! has, which takes seconds.

mod json;
mod plain;
mod sdk;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use json::{parse, quote, Json};
use sdk::Adb;

/// For a request that should be quick.
const LIMIT: Duration = Duration::from_secs(15);
/// For starting the helper or an app.
const START_LIMIT: Duration = Duration::from_secs(30);
const INSTALL_LIMIT: Duration = Duration::from_secs(300);

/// Problems with the device are answers to requests, so that a program sees
/// them; each request tries again to connect.
pub fn serve(device: Option<&str>) -> Result<(), String> {
    let mut screen = connect(device);
    let mut fresh = true;
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| format!("cannot read the request: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        if screen.is_err() && !fresh {
            screen = connect(device);
        }
        fresh = false;
        let mut answer = answer(&mut screen, &line);
        if matches!(&screen, Ok(s) if s.is_gone()) {
            screen = Err("the connection to the device ended".into());
        }
        answer.push('\n');
        let mut out = std::io::stdout().lock();
        if out.write_all(answer.as_bytes()).and_then(|()| out.flush()).is_err() {
            break; // Nobody is listening any more.
        }
    }
    Ok(())
}

fn answer(screen: &mut Result<Screen, String>, line: &str) -> String {
    let request = parse(line);
    let id = request.as_ref().and_then(|r| r.get("id")).unwrap_or(&Json::Null).to_string();
    let result = match (&request, screen) {
        (None, _) => Err("the request is not JSON on one line".into()),
        (Some(r), _) if r.text("method").is_none() => Err("the request has no `method`".into()),
        (Some(_), Err(e)) => Err(e.clone()),
        (Some(r), Ok(s)) => {
            let none = Json::Object(Vec::new());
            s.answer(r.text("method").unwrap_or(""), r.get("params").unwrap_or(&none))
        }
    };
    match result {
        Ok(r) => format!("{{\"id\":{id},\"result\":{r}}}"),
        Err(e) => format!("{{\"id\":{id},\"error\":{{\"message\":{}}}}}", quote(&e)),
    }
}

struct Screen {
    adb: Adb,
    /// `None` if only the plain commands are there.
    helper: Option<Helper>,
}

fn connect(device: Option<&str>) -> Result<Screen, String> {
    let adb = Adb::find(device)?;
    let helper = match sdk::helper() {
        Ok(jar) => Some(Helper::start(&adb, &jar)?),
        Err(why) => {
            plain::check(&adb)?;
            eprintln!("flash: controlling Android with slow commands, because {why}");
            None
        }
    };
    Ok(Screen { adb, helper })
}

impl Screen {
    fn is_gone(&self) -> bool {
        self.helper.as_ref().is_some_and(|h| h.gone)
    }

    /// The result as JSON.
    fn answer(&mut self, method: &str, params: &Json) -> Result<String, String> {
        check(method, params)?;
        if method == "install" {
            let path = params.text("path").unwrap_or("");
            // -t: apps built for testing are fine.
            self.adb.run(&["install", "-r", "-t", path], INSTALL_LIMIT)?;
            return Ok("true".into());
        }
        let Some(helper) = &mut self.helper else {
            return plain::answer(&self.adb, method, params);
        };
        let seconds = Duration::from_secs_f64(params.number("seconds").unwrap_or(0.0));
        let limit = seconds + if method == "open" { START_LIMIT } else { LIMIT };
        let with_device = Json::Object(vec![("device".into(), Json::Text(self.adb.serial.clone()))]);
        let params = if method == "info" { &with_device } else { params };
        match helper.request(method, params, limit) {
            Ok(Reply::Text(t)) => Ok(t),
            Ok(Reply::Data(png)) => save(params, &png),
            Err(e) if helper.gone => Err(format!("{e}{}", self.adb.state())),
            Err(e) => Err(e),
        }
    }
}

/// Finds mistakes in a request before it reaches the device.
fn check(method: &str, params: &Json) -> Result<(), String> {
    let text = |name| params.text(name).ok_or(format!("`{method}` needs `{name}`, a text"));
    let number = |name| params.number(name).ok_or(format!("`{method}` needs `{name}`, a number"));
    let package = |name: &str| {
        let ok = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '_';
        if name.starts_with(|c: char| c.is_ascii_alphabetic()) && name.chars().all(ok) {
            return Ok(());
        }
        Err(format!("`{name}` is not the package name of an app, like `com.android.settings`"))
    };
    let absolute = |path: &str| {
        let ok = Path::new(path).is_absolute();
        ok.then_some(()).ok_or(format!("`{path}` is not an absolute path"))
    };
    if params.get("seconds").is_some() && !(0.0..=60.0).contains(&number("seconds")?) {
        return Err("`seconds` must be from 0 to 60".into());
    }
    match method {
        "info" | "look" | "clear" => Ok(()),
        "tap" => {
            number("x").and(number("y"))?;
            if params.get("text").is_some() || params.get("id").is_some() {
                text("text").and(text("id"))?;
            }
            Ok(())
        }
        "rotate" => match text("to")? {
            "portrait" | "landscape" => Ok(()),
            to => Err(format!("cannot rotate to `{to}`; use portrait or landscape")),
        },
        "swipe" => {
            ["x", "y", "to_x", "to_y", "seconds"].into_iter().try_for_each(|name| number(name).map(|_| ()))
        }
        "type" => text("text").map(|_| ()),
        "key" => text("name").map(|_| ()),
        "shot" => absolute(text("path")?),
        "stop" => package(text("app")?),
        "install" => {
            let path = text("path")?;
            absolute(path)?;
            if !Path::new(path).is_file() {
                return Err(format!("there is no file {path}"));
            }
            Ok(())
        }
        "open" => match (params.text("app"), params.text("url")) {
            (Some(app), None) => package(app),
            (None, Some(url)) => {
                let scheme = url.split_once(':').map_or("", |(s, _)| s);
                let ok = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                    && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
                    && !url.contains(char::is_control);
                ok.then_some(()).ok_or(format!("`{url}` is not a URL, like `https://example.com`"))
            }
            _ => Err("`open` needs either `app` or `url`".into()),
        },
        m => Err(format!("unknown method `{m}`; see docs/drivers.md")),
    }
}

fn save(params: &Json, png: &[u8]) -> Result<String, String> {
    let path = params.text("path").unwrap_or("");
    std::fs::write(path, png).map_err(|e| format!("cannot write {path}: {e}"))?;
    Ok("true".into())
}

/// The program on the device.
struct Helper {
    process: Child,
    replies: Receiver<(String, Vec<u8>)>,
    /// The end of what it wrote to standard error.
    noise: Arc<Mutex<String>>,
    next: u64,
    gone: bool,
}

enum Reply {
    Text(String),
    Data(Vec<u8>),
}

impl Helper {
    /// `jar` is copied to the device if it is not there yet.
    fn start(adb: &Adb, jar: &Path) -> Result<Helper, String> {
        // The name is `flash-` and a hash, so it is safe in a command.
        let name = jar.file_name().and_then(|n| n.to_str()).ok_or("bad cache folder")?;
        let there = format!("/data/local/tmp/{name}");
        let start = format!(
            "[ \"$(getprop sys.boot_completed)\" = 1 ] || {{ echo booting; exit; }}; \
             [ -f {there} ] || {{ echo missing; exit; }}; \
             CLASSPATH={there} exec app_process / FlashDriver"
        );
        let (mut helper, mut first) = Helper::spawn(adb, &start)?;
        if first == "missing" {
            // Under another name first, so that a broken copy is never used.
            let part = format!("{there}.{}", std::process::id());
            let from = jar.to_str().ok_or("the path of the cache folder is not UTF-8")?;
            adb.run(&["push", from, &part], START_LIMIT)?;
            adb.shell(&format!("rm -f /data/local/tmp/flash-*.jar; mv {part} {there}"), LIMIT)?;
            (helper, first) = Helper::spawn(adb, &start)?;
        }
        if first == "booting" {
            return Err(sdk::BOOTING.into());
        }
        let line = parse(&first);
        if line.as_ref().is_some_and(|l| l.get("ready").is_some()) {
            return Ok(helper);
        }
        let why = line.as_ref().and_then(|l| l.text("error")).unwrap_or(&first).to_string();
        Err(format!("cannot control the device: {why}{}", helper.last_words()))
    }

    /// Starts it, and waits for its first line.
    fn spawn(adb: &Adb, script: &str) -> Result<(Helper, String), String> {
        let mut process = adb
            .command(&["shell", "-T", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run adb: {e}"))?;
        let (send, replies) = channel();
        let mut out = BufReader::new(process.stdout.take().unwrap());
        thread::spawn(move || while read(&mut out).is_some_and(|r| send.send(r).is_ok()) {});
        let noise = Arc::new(Mutex::new(String::new()));
        let (mut err, copy) = (process.stderr.take().unwrap(), noise.clone());
        thread::spawn(move || {
            let mut some = [0; 1024];
            while let Ok(n @ 1..) = err.read(&mut some) {
                let mut all = copy.lock().unwrap();
                all.push_str(&String::from_utf8_lossy(&some[..n]));
                let extra = all.chars().count().saturating_sub(1000);
                *all = all.chars().skip(extra).collect();
            }
        });
        let mut helper = Helper { process, replies, noise, next: 0, gone: false };
        match helper.replies.recv_timeout(START_LIMIT) {
            Ok((line, _)) => Ok((helper, line)),
            Err(RecvTimeoutError::Timeout) => {
                Err(format!("the device did not answer in {} s{}", START_LIMIT.as_secs(), adb.state()))
            }
            Err(_) => {
                let words = helper.last_words();
                Err(format!("cannot start on the device{words}{}", adb.state()))
            }
        }
    }

    fn last_words(&mut self) -> String {
        let _ = self.process.kill();
        let _ = self.process.wait();
        thread::sleep(Duration::from_millis(20)); // For the thread that reads them.
        let noise = self.noise.lock().unwrap();
        if noise.trim().is_empty() {
            String::new()
        } else {
            format!(": {}", noise.trim())
        }
    }

    fn request(&mut self, method: &str, params: &Json, limit: Duration) -> Result<Reply, String> {
        self.next += 1;
        let line = format!("{{\"id\":{},\"method\":{},\"params\":{params}}}\n", self.next, quote(method));
        // If this fails, so does reading the reply.
        let sent = self.process.stdin.as_mut().map(|to| to.write_all(line.as_bytes()));
        let reply = match sent {
            Some(Ok(())) => self.replies.recv_timeout(limit),
            _ => Err(RecvTimeoutError::Disconnected),
        };
        let (line, data) = reply.map_err(|e| {
            self.gone = true;
            match e {
                RecvTimeoutError::Timeout => format!("no answer to `{method}` in {} s", limit.as_secs()),
                RecvTimeoutError::Disconnected => format!("the driver on the device ended during `{method}`"),
            }
        })?;
        let rest = line.strip_prefix(&format!("{{\"id\":{},", self.next)).and_then(|r| r.strip_suffix('}'));
        let Some(rest) = rest else {
            self.gone = true;
            return Err(format!("the driver on the device gave a wrong answer: {line}"));
        };
        if rest.starts_with("\"bytes\":") {
            return Ok(Reply::Data(data));
        }
        if let Some(result) = rest.strip_prefix("\"result\":") {
            return Ok(Reply::Text(result.into()));
        }
        let error = parse(&line).and_then(|l| l.get("error")?.text("message").map(String::from));
        Err(error.unwrap_or(line))
    }
}

impl Drop for Helper {
    /// The helper ends when its input does.
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// A line, and the data that follows it if it says so.
fn read(from: &mut impl BufRead) -> Option<(String, Vec<u8>)> {
    let mut line = String::new();
    from.read_line(&mut line).ok()?;
    let line = line.strip_suffix('\n')?.trim_end_matches('\r').to_string();
    let size =
        line.split_once(",\"bytes\":").filter(|(id, _)| id.starts_with("{\"id\":") && !id.contains(','));
    let size: usize = size.and_then(|(_, n)| n.strip_suffix('}')?.parse().ok()).unwrap_or(0);
    let mut data = Vec::new();
    from.take(size as u64).read_to_end(&mut data).ok()?;
    (data.len() == size).then_some((line, data))
}

/// Runs a command, and ends it if it takes longer than `limit`.
fn run(command: &mut Command, limit: Duration) -> Result<Output, String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {name}: {e}"))?;
    let (send, receive) = channel();
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let other = send.clone();
    thread::spawn(move || {
        let mut all = Vec::new();
        let _ = out.read_to_end(&mut all);
        let _ = send.send((true, all));
    });
    thread::spawn(move || {
        let mut all = Vec::new();
        let _ = err.read_to_end(&mut all);
        let _ = other.send((false, all));
    });
    let end = Instant::now() + limit;
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    for _ in 0..2 {
        match receive.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok((true, all)) => stdout = all,
            Ok((false, all)) => stderr = all,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name} did not finish in {} s", limit.as_secs()));
            }
        }
    }
    let status = child.wait().map_err(|e| format!("cannot run {name}: {e}"))?;
    Ok(Output { status, stdout, stderr })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_checked() {
        let check = |method: &str, params: &str| check(method, &parse(params).unwrap());
        for (method, params) in [
            ("look", "{}"),
            ("tap", r#"{"x":1,"y":2.5,"seconds":1}"#),
            ("tap", r#"{"x":1,"y":2,"text":"a","id":""}"#),
            ("rotate", r#"{"to":"landscape"}"#),
            ("open", r#"{"app":"com.android.settings"}"#),
            ("open", r#"{"url":"https://example.com/?a=1&b='$(reboot)'"}"#),
            ("shot", r#"{"path":"/tmp/a b.png"}"#),
        ] {
            assert_eq!(check(method, params), Ok(()), "{method} {params}");
        }
        for (method, params) in [
            ("tap", r#"{"x":1}"#),
            ("tap", r#"{"x":"1","y":2}"#),
            ("tap", r#"{"x":1,"y":2,"seconds":-1}"#),
            ("tap", r#"{"x":1,"y":2,"seconds":1e9}"#),
            ("tap", r#"{"x":1,"y":2,"text":"a"}"#),
            ("rotate", r#"{"to":"left"}"#),
            ("open", "{}"),
            ("open", r#"{"app":"-W"}"#),
            ("open", r#"{"app":"a;reboot"}"#),
            ("open", r#"{"app":"a/b"}"#),
            ("open", r#"{"url":"--user"}"#),
            ("open", r#"{"app":"a","url":"b:c"}"#),
            ("stop", r#"{"app":"$(reboot)"}"#),
            ("shot", r#"{"path":"a.png"}"#),
            ("install", r#"{"path":"/nothing/here.apk"}"#),
            ("reboot", "{}"),
        ] {
            assert!(check(method, params).is_err(), "{method} {params}");
        }
    }

    #[test]
    fn answers_keep_the_id() {
        let mut none = Err("no \"device\"".to_string());
        let expect = r#"{"id":"a\"b","error":{"message":"no \"device\""}}"#;
        assert_eq!(answer(&mut none, r#"{"id":"a\"b","method":"look"}"#), expect);
        assert!(answer(&mut none, "hello").starts_with(r#"{"id":null,"error":"#));
        assert!(answer(&mut none, r#"{"id":7}"#).starts_with(r#"{"id":7,"error":"#));
    }

    #[test]
    fn data_follows_its_line() {
        let mut from = &b"{\"id\":3,\"bytes\":4}\na\nb\0{\"id\":4,\"result\":\",\\\"bytes\\\":9}\"}\nx"[..];
        assert_eq!(read(&mut from), Some((r#"{"id":3,"bytes":4}"#.into(), b"a\nb\0".to_vec())));
        assert_eq!(read(&mut from).unwrap().1, b"");
        assert_eq!(read(&mut from), None);
        assert_eq!(read(&mut &b"{\"id\":3,\"bytes\":4}\nab"[..]), None);
    }

    #[test]
    fn commands_have_a_limit() {
        let start = Instant::now();
        assert!(run(Command::new("sleep").arg("20"), Duration::from_millis(50)).is_err());
        assert!(start.elapsed() < Duration::from_secs(10));
        let o = run(Command::new("echo").arg("$HOME;"), LIMIT).unwrap();
        assert_eq!(o.stdout, b"$HOME;\n");
    }
}
