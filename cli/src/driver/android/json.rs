//! The little JSON that the driver needs.

use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// As written, so that nothing is lost.
    Number(String),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, name: &str) -> Option<&Json> {
        match self {
            Json::Object(all) => all.iter().find(|(k, _)| k == name).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn text(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Json::Text(s) => Some(s),
            _ => None,
        }
    }
    pub fn number(&self, name: &str) -> Option<f64> {
        match self.get(name)? {
            Json::Number(n) => n.parse().ok().filter(|n: &f64| n.is_finite()),
            _ => None,
        }
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(b) => write!(f, "{b}"),
            Json::Number(n) => f.write_str(n),
            Json::Text(s) => f.write_str(&quote(s)),
            Json::List(all) => {
                f.write_str("[")?;
                for (i, v) in all.iter().enumerate() {
                    write!(f, "{}{v}", if i > 0 { "," } else { "" })?;
                }
                f.write_str("]")
            }
            Json::Object(all) => {
                f.write_str("{")?;
                for (i, (k, v)) in all.iter().enumerate() {
                    write!(f, "{}{}:{v}", if i > 0 { "," } else { "" }, quote(k))?;
                }
                f.write_str("}")
            }
        }
    }
}

pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `None` if the text is not one JSON value.
pub fn parse(text: &str) -> Option<Json> {
    let mut p = Parser { text, at: 0 };
    let v = p.value(0)?;
    p.space();
    (p.at == text.len()).then_some(v)
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }
    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.at += 1;
        }
    }
    /// Skips spaces and `word`, if it is next.
    fn eat(&mut self, word: &str) -> Option<()> {
        self.space();
        self.text[self.at..].starts_with(word).then(|| self.at += word.len())
    }
    fn value(&mut self, depth: usize) -> Option<Json> {
        self.space();
        if depth > 100 {
            return None;
        }
        match self.peek()? {
            b'n' => self.eat("null").map(|()| Json::Null),
            b't' => self.eat("true").map(|()| Json::Bool(true)),
            b'f' => self.eat("false").map(|()| Json::Bool(false)),
            b'"' => self.string().map(Json::Text),
            b'[' => {
                self.at += 1;
                let mut all = Vec::new();
                while self.eat("]").is_none() {
                    if !all.is_empty() {
                        self.eat(",")?;
                    }
                    all.push(self.value(depth + 1)?);
                }
                Some(Json::List(all))
            }
            b'{' => {
                self.at += 1;
                let mut all = Vec::new();
                while self.eat("}").is_none() {
                    if !all.is_empty() {
                        self.eat(",")?;
                    }
                    self.space();
                    let name = self.string()?;
                    self.eat(":")?;
                    all.push((name, self.value(depth + 1)?));
                }
                Some(Json::Object(all))
            }
            _ => {
                let start = self.at;
                while matches!(self.peek(), Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')) {
                    self.at += 1;
                }
                let n = &self.text[start..self.at];
                n.parse::<f64>().ok()?;
                Some(Json::Number(n.into()))
            }
        }
    }
    fn string(&mut self) -> Option<String> {
        if self.peek()? != b'"' {
            return None;
        }
        self.at += 1;
        let mut out = String::new();
        loop {
            let c = self.text[self.at..].chars().next()?;
            self.at += c.len_utf8();
            match c {
                '"' => return Some(out),
                '\\' => {
                    let c = self.peek()?;
                    self.at += 1;
                    out.push(match c {
                        b'n' => '\n',
                        b't' => '\t',
                        b'r' => '\r',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'u' => self.unicode()?,
                        b'"' | b'\\' | b'/' => c as char,
                        _ => return None,
                    });
                }
                c if c < ' ' => return None,
                c => out.push(c),
            }
        }
    }
    fn hex(&mut self) -> Option<u32> {
        let digits = self.text.get(self.at..self.at + 4)?;
        self.at += 4;
        digits.bytes().all(|b| b.is_ascii_hexdigit()).then(|| u32::from_str_radix(digits, 16).ok())?
    }
    /// After `\u`: one character, which may take a second `\u`.
    fn unicode(&mut self) -> Option<char> {
        let first = self.hex()?;
        if !(0xd800..0xdc00).contains(&first) {
            return Some(char::from_u32(first).unwrap_or('\u{fffd}'));
        }
        let rest = &self.text[self.at..];
        if !rest.starts_with("\\u") {
            return Some('\u{fffd}');
        }
        self.at += 2;
        let second = self.hex()?;
        let c = 0x10000 + ((first - 0xd800) << 10) + second.wrapping_sub(0xdc00);
        Some(if (0xdc00..0xe000).contains(&second) { char::from_u32(c)? } else { '\u{fffd}' })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes() {
        let text = r#"{"id":1.50,"a":[true,null,{"b":"x\"\\\u000a"}],"c":{}}"#;
        assert_eq!(parse(text).unwrap().to_string(), text);
        let v = parse(r#" { "s" : "\u00e9\ud83d\ude00é😀\/" , "n" : -2e1 } "#).unwrap();
        assert_eq!(v.text("s"), Some("é😀é😀/"));
        assert_eq!(v.number("n"), Some(-20.0));
        assert_eq!(v.text("n"), None);
    }

    #[test]
    fn refuses_what_is_not_json() {
        for bad in
            ["", "{", "[1 2]", "[,1]", "\"\\x\"", "\"\n\"", "{\"a\" 1}", "1 2", "nul", "\"\\u12", "1e999x"]
        {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(parse(&"[".repeat(100_000)), None);
        assert_eq!(parse(r#""\ud83d!""#), Some(Json::Text("\u{fffd}!".into())));
    }
}
