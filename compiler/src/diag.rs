//! Diagnostics: one data model, rendered for people or as JSON.

use std::fmt::Write;

/// A half-open byte range in the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Span { start: start as u32, end: end as u32 }
    }
    pub fn to(self, other: Span) -> Span {
        Span { start: self.start, end: other.end.max(self.end) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// A machine-applicable edit: replace `span` with `text`.
#[derive(Clone, Debug)]
pub struct Fix {
    pub span: Span,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Diag {
    pub code: &'static str,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    pub help: Option<String>,
    pub fix: Option<Fix>,
    pub related: Vec<(Span, String)>,
}

impl Diag {
    pub fn error(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Diag {
            code,
            severity: Severity::Error,
            message: message.into(),
            span,
            help: None,
            fix: None,
            related: Vec::new(),
        }
    }
    pub fn warning(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Diag { severity: Severity::Warning, ..Diag::error(code, span, message) }
    }
    pub fn help(mut self, text: impl Into<String>) -> Self {
        self.help = Some(text.into());
        self
    }
    pub fn fix(mut self, span: Span, text: impl Into<String>) -> Self {
        self.fix = Some(Fix { span, text: text.into() });
        self
    }
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
    fn severity_str(&self) -> &'static str {
        match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// A source file with a line index.
pub struct Source {
    pub path: String,
    /// The program, followed by the standard library.
    pub text: String,
    /// Length of the program alone.
    pub user_len: usize,
    line_starts: Vec<usize>,
}

impl Source {
    /// The program without the standard library.
    pub fn user_text(&self) -> &str {
        &self.text[..self.user_len]
    }

    pub fn new(path: impl Into<String>, text: impl Into<String>) -> Self {
        let mut text = text.into();
        let user_len = text.len();
        text.push('\n');
        text.push_str(crate::STD);
        let mut line_starts = vec![0];
        line_starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Source { path: path.into(), text, user_len, line_starts }
    }

    /// 1-based line and column; columns count Unicode scalar values.
    pub fn line_col(&self, offset: u32) -> (u32, u32) {
        let offset = (offset as usize).min(self.text.len());
        let line = self.line_starts.partition_point(|&s| s <= offset) - 1;
        let col = self.text[self.line_starts[line]..offset].chars().count();
        (line as u32 + 1, col as u32 + 1)
    }

    /// Applies the fixes of these errors to the program. Those that overlap
    /// another are left for the next check. Also gives a line about each.
    pub fn apply_fixes(&self, diags: &[Diag]) -> (String, Vec<String>) {
        let text = self.user_text();
        let mut fixes: Vec<&Fix> =
            diags.iter().filter(|d| d.is_error()).filter_map(|d| d.fix.as_ref()).collect();
        fixes.sort_by_key(|f| f.span.start);
        // From the end: a fix inside another comes first.
        let mut limit = text.len();
        fixes.reverse();
        fixes.retain(|f| {
            let (a, b) = (f.span.start as usize, f.span.end as usize);
            let fits = b <= limit && a <= b;
            limit = if fits { a } else { limit };
            fits
        });
        let (mut out, mut log, mut at) = (String::new(), Vec::new(), 0);
        for f in fixes.iter().rev() {
            let (a, b) = (f.span.start as usize, f.span.end as usize);
            out.push_str(&text[at..a]);
            out.push_str(&f.text);
            at = b;
            log.push(describe(self.line_col(f.span.start).0, &text[a..b], &f.text));
        }
        out.push_str(&text[at..]);
        (out, log)
    }

    fn line_text(&self, line: u32) -> &str {
        self.text[self.line_starts[line as usize - 1]..].lines().next().unwrap_or("")
    }

    /// Renders one diagnostic for a terminal.
    pub fn render(&self, d: &Diag) -> String {
        let mut out = String::new();
        let (line, col) = self.line_col(d.span.start);
        let (end_line, end_col) = self.line_col(d.span.end);
        let text = self.line_text(line);
        let width = if end_line == line {
            end_col.saturating_sub(col).max(1) as usize
        } else {
            (text.chars().count() + 1).saturating_sub(col as usize).max(1)
        };
        let num = line.to_string();
        let pad = " ".repeat(num.len());
        let _ = writeln!(out, "{}[{}]: {}", d.severity_str(), d.code, d.message);
        let _ = writeln!(out, "{pad}--> {}:{line}:{col}", self.path);
        let _ = writeln!(out, "{pad} |\n{num} | {text}");
        let _ = writeln!(out, "{pad} | {}{}", " ".repeat(col as usize - 1), "^".repeat(width));
        if let Some(h) = &d.help {
            let _ = writeln!(out, "{pad} = help: {h}");
        }
        for (span, note) in &d.related {
            let (l, c) = self.line_col(span.start);
            let _ = writeln!(out, "{pad} = note: {}:{l}:{c}: {note}", self.path);
        }
        out
    }

    fn json_span(&self, s: Span) -> String {
        let (l, c) = self.line_col(s.start);
        let (el, ec) = self.line_col(s.end);
        format!(
            "{{\"start\":{},\"end\":{},\"line\":{l},\"column\":{c},\"end_line\":{el},\"end_column\":{ec}}}",
            s.start, s.end
        )
    }

    /// Renders all diagnostics as one JSON object (schema: docs/diagnostics.md).
    pub fn render_json(&self, diags: &[Diag]) -> String {
        let items: Vec<String> = diags
            .iter()
            .map(|d| {
                let help = d.help.as_ref().map_or("null".into(), |h| json_str(h));
                let fix = d.fix.as_ref().map_or("null".into(), |f| {
                    format!(
                        "{{\"span\":{},\"replacement\":{}}}",
                        self.json_span(f.span),
                        json_str(&f.text)
                    )
                });
                let related: Vec<String> = d
                    .related
                    .iter()
                    .map(|(s, m)| {
                        format!("{{\"span\":{},\"message\":{}}}", self.json_span(*s), json_str(m))
                    })
                    .collect();
                format!(
                    "{{\"code\":\"{}\",\"severity\":\"{}\",\"message\":{},\"span\":{},\"help\":{help},\"fix\":{fix},\"related\":[{}]}}",
                    d.code,
                    d.severity_str(),
                    json_str(&d.message),
                    self.json_span(d.span),
                    related.join(",")
                )
            })
            .collect();
        format!(
            "{{\"version\":1,\"file\":{},\"ok\":{},\"diagnostics\":[{}]}}",
            json_str(&self.path),
            !diags.iter().any(Diag::is_error),
            items.join(",")
        )
    }
}

/// One applied fix, on one line.
fn describe(line: u32, old: &str, new: &str) -> String {
    let short = |s: &str| {
        let s = s.trim();
        let first: String = s.lines().next().unwrap_or("").chars().take(60).collect();
        format!("`{first}{}`", if first.len() < s.len() { " ..." } else { "" })
    };
    match (old.trim().is_empty(), new.trim().is_empty()) {
        (true, true) => format!("{line}: changed spaces"),
        (_, true) => format!("{line}: removed {}", short(old)),
        (true, _) => format!("{line}: added {}", short(new)),
        _ => format!("{line}: replaced {} with {}", short(old), short(new)),
    }
}

/// Text as a JSON string.
pub fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
