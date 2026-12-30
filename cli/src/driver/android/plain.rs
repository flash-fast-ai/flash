//! The same driver without the helper, with commands that every device has.

use std::time::{Duration, Instant};

use super::json::{parse, quote, Json};
use super::sdk::{quoted, Adb, BOOTING};
use super::{save, LIMIT, START_LIMIT};

pub fn check(adb: &Adb) -> Result<(), String> {
    match adb.shell("getprop sys.boot_completed", LIMIT)?.trim() {
        "1" => Ok(()),
        _ => Err(BOOTING.into()),
    }
}

/// The result as JSON. The request is already checked.
pub fn answer(adb: &Adb, method: &str, params: &Json) -> Result<String, String> {
    let shell = |script: String, limit| adb.shell(&script, limit);
    let text = |name| params.text(name).unwrap_or("");
    let number = |name| params.number(name).unwrap_or(0.0);
    let milliseconds = (number("seconds") * 1000.0) as u64;
    let limit = LIMIT + Duration::from_millis(milliseconds);
    match method {
        "info" => {
            let name = shell("getprop ro.product.model; getprop ro.build.version.release".into(), LIMIT)?;
            let (name, os) = name.trim().split_once('\n').unwrap_or((name.trim(), ""));
            let (width, height) = size(adb)?;
            return Ok(format!(
                r#"{{"device":{},"name":{},"os":{},"width":{width},"height":{height},"app":{}}}"#,
                quote(&adb.serial),
                quote(name.trim()),
                quote(&format!("Android {}", os.trim())),
                quote(&front(adb)?)
            ));
        }
        "look" => {
            let elements: Vec<String> = dump(adb)?.iter().filter_map(Node::element).collect();
            return Ok(format!("[{}]", elements.join(",")));
        }
        "tap" | "swipe" => {
            let (width, height) = size(adb)?;
            let (x, y) = (number("x"), number("y"));
            let (to_x, to_y) = if method == "tap" { (x, y) } else { (number("to_x"), number("to_y")) };
            for (at, end) in [(x, width), (y, height), (to_x, width), (to_y, height)] {
                if !(0.0..end as f64).contains(&at) {
                    return Err(format!("{at} is outside the screen of {width} x {height}"));
                }
            }
            if let (Some(text), Some(id)) = (params.text("text"), params.text("id")) {
                let all = dump(adb)?.iter().filter_map(Node::element).collect::<Vec<_>>();
                if !all.iter().filter_map(|e| parse(e)).any(|e| is_there(&e, text, id, x, y)) {
                    let name = if text.is_empty() { id } else { text };
                    return Err(format!("moved: `{name}` is no longer at {x}, {y}"));
                }
            }
            if method == "tap" && milliseconds == 0 {
                shell(format!("input tap {x} {y}"), limit)?;
            } else {
                shell(format!("input swipe {x} {y} {to_x} {to_y} {milliseconds}"), limit)?;
            }
        }
        "type" => {
            let text = text("text");
            if !text.chars().all(|c| (' '..='~').contains(&c)) {
                return Err("only plain ASCII text can be typed without the helper; install a JDK and the \
                            Android build tools for the rest"
                    .into());
            }
            field(adb)?;
            // `input` turns %s into a space, so a real one goes in two parts.
            let parts: Vec<_> = text.split_inclusive('%').filter(|p| !p.is_empty()).collect();
            let script: Vec<_> =
                parts.iter().map(|p| format!("input text {}", quoted(&p.replace(' ', "%s")))).collect();
            shell(script.join(" && "), LIMIT)?;
        }
        "clear" => {
            let length = field(adb)?.get("text").chars().count();
            // To the end, then delete.
            shell(format!("input keyevent 123{}", " 67".repeat(length)), START_LIMIT)?;
        }
        "key" => {
            let code = match text("name") {
                "enter" => 66,
                "back" => 4,
                "home" => 3,
                "delete" => 67,
                "tab" => 61,
                k => return Err(format!("unknown key `{k}`; use enter, back, home, delete or tab")),
            };
            shell(format!("input keyevent {code}"), LIMIT)?;
        }
        "shot" => {
            let png = adb.run(&["exec-out", "screencap", "-p"], LIMIT)?;
            if !png.starts_with(b"\x89PNG") {
                return Err("the device gave no screenshot; the app may forbid them".into());
            }
            return save(params, &png);
        }
        "open" => open(adb, params)?,
        "rotate" => rotate(adb, text("to"))?,
        "stop" => {
            shell(format!("am force-stop {}", quoted(text("app"))), LIMIT)?;
        }
        m => return Err(format!("unknown method `{m}`")),
    }
    Ok("true".into())
}

/// Is this the element that the caller saw at x, y?
fn is_there(e: &Json, text: &str, id: &str, x: f64, y: f64) -> bool {
    let away = |name, at: f64| e.number(name).unwrap_or(f64::MAX) - at;
    e.text("text") == Some(text) && e.text("id") == Some(id) && away("x", x).hypot(away("y", y)) < 3.0
}

fn rotate(adb: &Adb, to: &str) -> Result<(), String> {
    let wide = to == "landscape";
    let dump = adb.shell("dumpsys window displays", LIMIT)?;
    let (w, h) = find_size(&dump, "init=").ok_or("the device does not tell the size of its screen")?;
    let turn = u8::from(wide != (w > h));
    let set = "settings put system";
    adb.shell(&format!("{set} accelerometer_rotation 0; {set} user_rotation {turn}"), LIMIT)?;
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let (w, h) = size(adb)?;
        if (w > h) == wide {
            return Ok(());
        }
        if Instant::now() > end {
            return Err(format!("`{}` in front does not turn to {to}", front(adb)?));
        }
    }
}

fn open(adb: &Adb, params: &Json) -> Result<(), String> {
    let script = match params.text("app") {
        Some(app) => {
            let main = "-a android.intent.action.MAIN -c android.intent.category.LAUNCHER";
            let all =
                adb.shell(&format!("cmd package query-activities --brief {main} {}", quoted(app)), LIMIT)?;
            let activity =
                all.lines().map(str::trim).find(|l| l.contains('/') && l.split('/').next() == Some(app));
            let activity = activity.ok_or(format!("no app `{app}` that can be opened is installed"))?;
            format!("am start -W {main} -n {} 2>&1", quoted(activity))
        }
        None => {
            let url = quoted(params.text("url").unwrap_or(""));
            format!("am start -W -a android.intent.action.VIEW -d {url} 2>&1")
        }
    };
    // 224 wakes the screen up. `am` can fail with a status or only say so.
    let said =
        adb.shell(&format!("input keyevent 224; cmd statusbar collapse; {script}; true"), START_LIMIT)?;
    if said.contains("unable to resolve Intent") {
        return Err(format!("no app can open {}", params.text("url").unwrap_or("")));
    }
    if let Some(at) = said.find("Error") {
        return Err(format!("cannot open it: {}", said[at..].trim()));
    }
    let activity = said.split_once("Activity: ").and_then(|(_, a)| a.split_once('/')).map_or("", |(p, _)| p);
    let wanted = params.text("app").unwrap_or(activity);
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let front = front(adb)?;
        if front == wanted || front.ends_with(".permissioncontroller") {
            return Ok(());
        }
        if Instant::now() > end {
            return Err(format!("started `{wanted}`, but `{front}` is in front"));
        }
    }
}

/// The package of the app in front, or "".
fn front(adb: &Adb) -> Result<String, String> {
    Ok(resumed(&adb.shell("dumpsys activity activities", LIMIT)?).into())
}

/// Finds `ResumedActivity: ActivityRecord{1a2b u0 the.package/.Activity t5}`.
fn resumed(dump: &str) -> &str {
    let line = dump.lines().find(|l| l.contains("ResumedActivity") && l.contains('/')).unwrap_or("");
    line.split('/').next().and_then(|l| l.rsplit(' ').next()).unwrap_or("")
}

fn size(adb: &Adb) -> Result<(u32, u32), String> {
    let dump = adb.shell("dumpsys window displays", LIMIT)?;
    find_size(&dump, "cur=").ok_or("the device does not tell the size of its screen".into())
}

/// Finds `init=1080x2400`, or `cur=2400x1080`, which follows the rotation.
fn find_size(dump: &str, name: &str) -> Option<(u32, u32)> {
    let (w, h) = dump.split_once(name)?.1.split_whitespace().next()?.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// The focused field; waits a little for one.
fn field(adb: &Adb) -> Result<Node, String> {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        let found = dump(adb)?.into_iter().find(|n| n.is("focused") && n.is_field());
        if let Some(n) = found {
            return Ok(n);
        }
        if Instant::now() > end {
            return Err("no field has the focus; tap one first".into());
        }
    }
}

fn dump(adb: &Adb) -> Result<Vec<Node>, String> {
    let all = adb.run(&["exec-out", "uiautomator", "dump", "/dev/tty"], START_LIMIT)?;
    let all = String::from_utf8_lossy(&all);
    let end = all.rfind("</hierarchy>").ok_or_else(|| {
        format!("the device cannot describe its screen: {}", all.lines().next().unwrap_or("no answer"))
    })?;
    Ok(nodes(&all[..end]))
}

/// A `<node …>` of `uiautomator dump`.
struct Node {
    attributes: Vec<(String, String)>,
    in_list: bool,
}

/// Reads the nodes in order. The XML comes from Android, so it is well formed.
fn nodes(xml: &str) -> Vec<Node> {
    let mut all = Vec::new();
    let mut lists = Vec::new(); // For each open node: is it a list?
    for tag in xml.split('<').skip(1) {
        if tag.starts_with("/node") {
            lists.pop();
        }
        let Some(rest) = tag.strip_prefix("node ") else { continue };
        let mut attributes = Vec::new();
        let mut rest = rest;
        while let Some((name, after)) = rest.split_once('=') {
            // Single quotes are used around a value with double ones.
            let quote = if after.starts_with('\'') { '\'' } else { '"' };
            let Some((value, after)) = after.get(1..).unwrap_or("").split_once(quote) else { break };
            attributes.push((name.trim().into(), unescape(value)));
            rest = after;
        }
        let node = Node { attributes, in_list: lists.last() == Some(&true) };
        if !rest.trim_start().starts_with('/') {
            lists.push(node.is("scrollable"));
        }
        all.push(node);
    }
    all
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let (name, after) = after.split_once(';').unwrap_or((after, ""));
        let code = name.strip_prefix('#').and_then(|n| match n.strip_prefix('x') {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => n.parse().ok(),
        });
        out.push(match name {
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "amp" => '&',
            _ => code.and_then(char::from_u32).unwrap_or('\u{fffd}'),
        });
        rest = after;
    }
    out + rest
}

impl Node {
    fn get(&self, name: &str) -> &str {
        self.attributes.iter().find(|(k, _)| k == name).map_or("", |(_, v)| v)
    }
    fn is(&self, name: &str) -> bool {
        self.get(name) == "true"
    }
    fn is_field(&self) -> bool {
        self.get("class").ends_with("EditText")
    }

    /// As the protocol describes it. `None` for what is left out.
    fn element(&self) -> Option<String> {
        let id = self.get("resource-id");
        let id = id.split_once(":id/").map_or(id, |(_, name)| name);
        let class = self.get("class");
        let content = if self.is("password") { "" } else { self.get("text") };
        // Older versions do not tell a placeholder from text.
        let hint = self.get("hint");
        let value = if self.is_field() && content != hint { content } else { "" };
        let text =
            [content, self.get("content-desc"), hint].into_iter().find(|t| !t.is_empty()).unwrap_or("");
        let click = self.is("clickable") || self.is("long-clickable");
        let usable = click || self.is("checkable") || self.is("scrollable") || self.is_field();
        if text.is_empty() && id.is_empty() && !usable {
            return None;
        }
        let kind = match () {
            () if self.is_field() => "field",
            () if self.is("checkable") => "switch",
            () if class.ends_with("Button") => "button",
            () if self.is("scrollable") => "list",
            () if self.in_list && click => "cell",
            () if click => "button",
            () if class.ends_with("ImageView") || class.ends_with(".Image") => "image",
            () if !text.is_empty() => "text",
            () => "other",
        };
        // [left,top][right,bottom]
        let mut edges = self.get("bounds").split(['[', ']', ',']).filter_map(|n| n.parse::<i32>().ok());
        let (left, top, right, bottom) = (edges.next()?, edges.next()?, edges.next()?, edges.next()?);
        if right <= left || bottom <= top {
            return None;
        }
        Some(format!(
            r#"{{"text":{},"id":{},"kind":"{kind}","x":{},"y":{},"w":{},"h":{},"enabled":{},"focused":{},"checked":{},"value":{}}}"#,
            quote(text),
            quote(id),
            (left + right) / 2,
            (top + bottom) / 2,
            right - left,
            bottom - top,
            self.is("enabled"),
            self.is("focused"),
            self.is("checked"),
            quote(value)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_dump() {
        let node = |class: &str, more: &str, end: &str| {
            format!(
                r#"<node class="android.widget.{class}" bounds="[10,20][110,60]" enabled="true" {more} {end}>"#
            )
        };
        let xml = [
            "<?xml version='1.0' ?><hierarchy rotation=\"0\">".to_string(),
            node("FrameLayout", "", ""),
            node("ListView", r#"scrollable="true""#, ""),
            node("LinearLayout", r#"clickable="true""#, ""),
            node("TextView", r#"text="a &lt;b&gt; &quot;&amp;amp;&#128512; it's > x=1""#, "/"),
            "</node></node>".into(),
            node(
                "EditText",
                r#"text="••••" password="true" content-desc="Code" resource-id="a.b:id/pin""#,
                "/",
            ),
            node("EditText", r#"text='"me" x=1' focused="true""#, "/"),
            node("Switch", r#"checkable="true" checked="true" text="On""#, "/"),
            "</node>".into(),
        ]
        .concat();
        let found: Vec<Json> =
            nodes(&xml).iter().filter_map(Node::element).map(|e| parse(&e).unwrap()).collect();
        let part = |name| found.iter().map(|e| e.text(name).unwrap()).collect::<Vec<_>>();
        assert_eq!(part("kind"), ["list", "cell", "text", "field", "field", "switch"]);
        assert_eq!(part("text"), ["", "", "a <b> \"&amp;😀 it's > x=1", "Code", "\"me\" x=1", "On"]);
        assert_eq!(part("value"), ["", "", "", "", "\"me\" x=1", ""]);
        assert_eq!(part("id"), ["", "", "", "pin", "", ""]);
        let numbers = ["x", "y", "w", "h"].map(|n| found[0].number(n).unwrap());
        assert_eq!(numbers, [60.0, 40.0, 100.0, 40.0]);
    }

    #[test]
    fn reads_what_dumpsys_says() {
        let line = "x\n  mResumedActivity: ActivityRecord{1a u0 com.android.settings/.Settings t5}\n";
        assert_eq!(resumed(line), "com.android.settings");
        assert_eq!(resumed("  mResumedActivity: null"), "");
        let sizes = "init=1080x2400 420dpi cur=2400x1080 app=1";
        assert_eq!(find_size(sizes, "cur="), Some((2400, 1080)));
        assert_eq!(find_size(sizes, "init="), Some((1080, 2400)));
        assert_eq!(find_size("nothing", "cur="), None);
        let e = parse(r#"{"text":"Go","id":"b","x":10,"y":20}"#).unwrap();
        assert!(is_there(&e, "Go", "b", 12.0, 20.0));
        assert!(!is_there(&e, "Go", "b", 10.0, 23.0) && !is_there(&e, "Go", "", 10.0, 20.0));
    }
}
