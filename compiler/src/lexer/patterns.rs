//! Regular expressions in `"..."`, where `\d` is no escape and `{4}` inserts
//! the number 4.

/// Is `\c` something that only a pattern has?
pub fn is_escape(c: u8) -> bool {
    b"dwsDWSbB.+*?()[]|^$/-".contains(&c)
}

/// `{4}`, `{2,}` or `{2,3}`: a value nobody inserts, but a common repetition.
pub fn is_count(inner: &str) -> bool {
    let mut parts = inner.split(',');
    let digits = |p: Option<&str>| p.is_none_or(|p| p.bytes().all(|b| b.is_ascii_digit()));
    inner.bytes().any(|b| b.is_ascii_digit())
        && digits(parts.next())
        && digits(parts.next())
        && parts.next().is_none()
}

/// Rewrites the source of a `"..."` literal so that its pattern escapes and
/// counts mean what they say: between `"""` if possible, or with more
/// backslashes. `None` if that is not certain.
pub fn rewrite(literal: &str) -> Option<String> {
    let body = literal.strip_prefix('"')?.strip_suffix('"')?;
    let (mut raw, mut escaped) = (Some(String::new()), String::new());
    let mut rest = body;
    while let Some(c) = rest.chars().next() {
        let mut len = c.len_utf8();
        match c {
            '\\' => {
                let next = rest[1..].chars().next()?;
                len += next.len_utf8();
                let plain = match next {
                    '\\' | '"' | '\'' | '{' | '}' => &rest[1..len],
                    _ if next.is_ascii() && is_escape(next as u8) => {
                        escaped.push('\\');
                        &rest[..len]
                    }
                    _ => {
                        raw = None;
                        ""
                    }
                };
                raw = raw.map(|r| r + plain);
                escaped.push_str(&rest[..len]);
            }
            '{' => {
                len = rest.find('}')? + 1;
                let inner = &rest[1..len - 1];
                if is_count(inner) {
                    raw = raw.map(|r| r + &rest[..len]);
                    escaped.push_str(&format!("\\{{{inner}\\}}"));
                } else if inner.contains(['"', '\\', '{']) {
                    return None;
                } else {
                    raw = None;
                    escaped.push_str(&rest[..len]);
                }
            }
            _ => {
                raw = raw.map(|r| r + &rest[..len]);
                escaped.push(c);
            }
        }
        rest = &rest[len..];
    }
    let raw = raw.filter(|r| !r.contains("\"\"\"") && !r.ends_with('"'));
    Some(raw.map_or(format!("\"{escaped}\""), |r| format!("\"\"\"{r}\"\"\"")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites() {
        for (from, to) in [
            (r#""\d+""#, r#""""\d+""""#),
            (r#""\\d{4}""#, r#""""\d{4}""""#),
            (r#""[a-z]{2,3}""#, r#""""[a-z]{2,3}""""#),
            (r#""{name}: \d{2}""#, r#""{name}: \\d\{2\}""#),
            (r#""\d\n""#, r#""\\d\n""#),
            (r#""\"\w+\"""#, r#""\"\\w+\"""#),
        ] {
            assert_eq!(rewrite(from).as_deref(), Some(to), "{from}");
        }
        assert_eq!(rewrite(r#""{f("a")} \d""#), None);
        assert!(is_count("3") && is_count("3,") && is_count(",3") && !is_count(",") && !is_count("n"));
    }
}
