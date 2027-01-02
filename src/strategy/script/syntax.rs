//! QXS is deliberately data-only. Bound expressions are passed to the Rust
//! compiler. No filesystem, network, dynamic evaluation or arbitrary loops.
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

pub(super) struct Line {
    pub n: usize,
    pub end: usize,
    pub text: String,
}

pub(super) fn lines(source: &str) -> Result<Vec<Line>> {
    ensure!(source.len() <= 262_144, "策略源码超过 256 KiB");
    let mut result = Vec::new();
    let mut buf = String::new();
    let mut start = 0;
    let mut delimiters = Vec::new();
    for (i, raw) in source.trim_start_matches('\u{feff}').lines().enumerate() {
        let n = i + 1;
        ensure!(n <= 4096, "源文件最多 4096 行");
        let mut quote = false;
        let mut escaped = false;
        let mut s = raw;
        for (j, ch) in raw.char_indices() {
            if quote {
                if escaped {
                    escaped = false
                } else if ch == '\\' {
                    escaped = true
                } else if ch == '"' {
                    quote = false
                }
            } else if ch == '#' || raw[j..].starts_with("//") {
                s = &raw[..j];
                break;
            } else {
                match ch {
                    '"' => quote = true,
                    '(' => delimiters.push(')'),
                    '[' => delimiters.push(']'),
                    '{' => delimiters.push('}'),
                    ')' | ']' | '}' => {
                        ensure!(delimiters.pop() == Some(ch), "第 {n} 行的括号不匹配")
                    }
                    _ => {}
                }
                ensure!(delimiters.len() <= 48, "第 {n} 行的嵌套层级过深");
            }
        }
        ensure!(!quote, "第 {n} 行的字符串缺少结束引号");
        let s = s.trim();
        if s.is_empty() {
            continue;
        }
        if buf.is_empty() {
            start = n
        } else {
            buf.push(' ')
        }
        buf.push_str(s);
        if delimiters.is_empty() {
            ensure!(result.len() < 1024, "策略最多 1024 条语句");
            result.push(Line {
                n: start,
                end: n,
                text: std::mem::take(&mut buf),
            });
        }
    }
    ensure!(delimiters.is_empty(), "第 {start} 行的语句缺少右括号");
    ensure!(
        result.first().is_some_and(|l| l.text == "qxs 1"),
        "首条语句须为 qxs 1"
    );
    Ok(result)
}

pub(super) fn head(s: &str) -> (&str, &str) {
    let (a, b) = s.split_once(char::is_whitespace).unwrap_or((s, ""));
    (a, b.trim())
}
pub(super) fn assignment(s: &str) -> Result<(&str, &str)> {
    let mut quote = false;
    let mut escaped = false;
    for (offset, c) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if quote => escaped = true,
            '"' => quote = !quote,
            '=' if !quote => {
                let (a, b) = (s[..offset].trim(), s[offset + 1..].trim());
                ensure!(!a.is_empty() && !b.is_empty(), "赋值语句不完整");
                return Ok((a, b));
            }
            _ => {}
        }
    }
    bail!("需要 = 表达式")
}
pub(super) fn ident(s: &str) -> Result<String> {
    ensure!(
        (1..=32).contains(&s.len())
            && s.as_bytes()[0].is_ascii_alphabetic()
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "无效标识符 {s}"
    );
    Ok(s.to_ascii_uppercase())
}
pub(super) fn title(s: &str, default: &str) -> Result<String> {
    if s.is_empty() {
        return Ok(default.to_owned());
    }
    let name = serde_json::from_str::<String>(s).context("名称须使用双引号")?;
    ensure!(crate::domain::valid_name(&name), "名称无效");
    Ok(name)
}
pub(super) fn scalar(raw: &str) -> Result<Value> {
    if raw.starts_with('.') {
        return Ok(serde_json::from_str(&format!("0{raw}"))?);
    }
    serde_json::from_str(raw).context("须为数字、布尔值或有效的 JSON 值")
}
