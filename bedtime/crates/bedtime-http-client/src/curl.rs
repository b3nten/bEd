//! Parse a pasted `curl` command into a request, and format a request back as
//! a copyable `curl` command.
use crate::{Method, Request};
use base64::Engine as _;

/// What `parse_curl` extracted from a pasted `curl ...` command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedCurl {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Parse a `curl` command (including multi-line backslash continuations and
/// quotes from browser DevTools or docs). Returns `None` if `input` doesn't
/// look like a `curl` invocation or has no URL.
pub fn parse_curl(input: &str) -> Option<ParsedCurl> {
    let trimmed = input.trim();
    let trimmed = trimmed.strip_prefix('$').map(str::trim_start).unwrap_or(trimmed);
    let tokens = tokenize(trimmed)?;
    let first = tokens.first()?.as_str();
    if !first.eq_ignore_ascii_case("curl") && !first.ends_with("/curl") {
        return None;
    }

    let mut method: Option<Method> = None;
    let mut force_get = false;
    let mut url: Option<String> = None;
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut data_parts: Vec<String> = Vec::new();
    let mut is_json = false;

    let mut i = 1;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        let next = |idx: &mut usize| -> Option<String> {
            if *idx + 1 < tokens.len() {
                *idx += 1;
                Some(tokens[*idx].clone())
            } else {
                None
            }
        };

        match tok {
            "-X" | "--request" => {
                if let Some(m) = next(&mut i).and_then(|s| parse_method(&s)) {
                    method = Some(m);
                }
            }
            s if s.starts_with("-X") && s.len() > 2 => {
                if let Some(m) = parse_method(&s[2..]) {
                    method = Some(m);
                }
            }
            "--url" => {
                if let Some(u) = next(&mut i) {
                    url = Some(u);
                }
            }
            "-H" | "--header" => {
                if let Some(h) = next(&mut i)
                    && let Some((name, value)) = h.split_once(':')
                {
                    let name = name.trim();
                    if !name.is_empty() {
                        headers.push((name.to_owned(), value.trim().to_owned()));
                    }
                }
            }
            "-A" | "--user-agent" => {
                if let Some(ua) = next(&mut i) {
                    headers.push(("User-Agent".to_owned(), ua));
                }
            }
            "-b" | "--cookie" => {
                if let Some(cookie) = next(&mut i) {
                    headers.push(("Cookie".to_owned(), cookie));
                }
            }
            "-u" | "--user" => {
                if let Some(creds) = next(&mut i) {
                    let encoded =
                        base64::engine::general_purpose::STANDARD.encode(creds.as_bytes());
                    headers.push(("Authorization".to_owned(), format!("Basic {encoded}")));
                }
            }
            "-d" | "--data" | "--data-raw" | "--data-binary" | "--data-ascii"
            | "--data-urlencode" => {
                if let Some(d) = next(&mut i) {
                    data_parts.push(d);
                }
            }
            "--json" => {
                if let Some(d) = next(&mut i) {
                    data_parts.push(d);
                    is_json = true;
                }
            }
            "-G" | "--get" => {
                force_get = true;
            }
            "-I" | "--head" => {
                method = Some(Method::Head);
            }
            // Common flags that take a value we don't map into the request.
            "-o" | "--output" | "-m" | "--max-time" | "--connect-timeout" | "-w"
            | "--write-out" | "-x" | "--proxy" | "--cacert" | "--cert" | "--key"
            | "-F" | "--form" | "-e" | "--referer" => {
                let _ = next(&mut i);
            }
            "--" => {
                if let Some(u) = next(&mut i)
                    && url.is_none()
                {
                    url = Some(u);
                }
            }
            s if s.starts_with('-') => {
                // Unknown short or long flag (e.g. -s, -L, -k, --compressed): ignore.
            }
            other => {
                if url.is_none() {
                    url = Some(other.to_owned());
                }
            }
        }
        i += 1;
    }

    let mut url = url?;
    if is_json {
        if !headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("content-type"))
        {
            headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
        }
        if !headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("accept"))
        {
            headers.push(("Accept".to_owned(), "application/json".to_owned()));
        }
    }

    let body = if force_get && !data_parts.is_empty() {
        let joined = data_parts.join("&");
        if url.contains('?') {
            url.push('&');
        } else {
            url.push('?');
        }
        url.push_str(&joined);
        String::new()
    } else {
        data_parts.join("&")
    };

    let method = if force_get {
        Method::Get
    } else if let Some(m) = method {
        m
    } else if !body.is_empty() || is_json {
        Method::Post
    } else {
        Method::Get
    };

    Some(ParsedCurl {
        method,
        url,
        headers,
        body,
    })
}

/// Format a resolved `Request` as a clean, POSIX-escaped `curl` command.
pub fn to_curl(request: &Request) -> String {
    let mut parts = vec!["curl".to_owned()];
    let has_body = !request.body.is_empty();
    let default_method = if has_body { Method::Post } else { Method::Get };
    if request.method != default_method {
        parts.push(format!("-X {}", request.method.as_str()));
    }
    let url = if request.url.contains("://") {
        request.url.clone()
    } else {
        format!("http://{}", request.url)
    };
    parts.push(shell_quote(&url));

    let mut lines = vec![parts.join(" ")];
    for (name, value) in &request.headers {
        lines.push(format!("  -H {}", shell_quote(&format!("{name}: {value}"))));
    }
    if has_body {
        let body = String::from_utf8_lossy(&request.body);
        lines.push(format!("  -d {}", shell_quote(&body)));
    }
    lines.join(" \\\n")
}

fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub(crate) fn parse_method(text: &str) -> Option<Method> {
    match text.trim().to_ascii_uppercase().as_str() {
        "GET" => Some(Method::Get),
        "POST" => Some(Method::Post),
        "PUT" => Some(Method::Put),
        "PATCH" => Some(Method::Patch),
        "DELETE" => Some(Method::Delete),
        "HEAD" => Some(Method::Head),
        "OPTIONS" => Some(Method::Options),
        _ => None,
    }
}

/// Shell-like tokenizer supporting `'...'`, `"..."`, `$'...'`, and `\` escapes
/// (including `\\\n` line continuations).
fn tokenize(input: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.peek().copied() {
                Some('\n') => {
                    chars.next();
                }
                Some('\r') => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                }
                Some(next) => {
                    chars.next();
                    cur.push(next);
                    in_token = true;
                }
                None => {}
            },
            c if c.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            '\'' => {
                in_token = true;
                for ch in chars.by_ref() {
                    if ch == '\'' {
                        break;
                    }
                    cur.push(ch);
                }
            }
            '"' => {
                in_token = true;
                while let Some(ch) = chars.next() {
                    if ch == '"' {
                        break;
                    }
                    if ch == '\\' {
                        match chars.peek().copied() {
                            Some(esc @ ('"' | '\\' | '$' | '`')) => {
                                chars.next();
                                cur.push(esc);
                            }
                            Some('\n') => {
                                chars.next();
                            }
                            _ => cur.push('\\'),
                        }
                    } else {
                        cur.push(ch);
                    }
                }
            }
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                in_token = true;
                while let Some(ch) = chars.next() {
                    if ch == '\'' {
                        break;
                    }
                    if ch == '\\' {
                        match chars.next() {
                            Some('n') => cur.push('\n'),
                            Some('r') => cur.push('\r'),
                            Some('t') => cur.push('\t'),
                            Some('\\') => cur.push('\\'),
                            Some('\'') => cur.push('\''),
                            Some('"') => cur.push('"'),
                            Some(other) => {
                                cur.push('\\');
                                cur.push(other);
                            }
                            None => break,
                        }
                    } else {
                        cur.push(ch);
                    }
                }
            }
            other => {
                cur.push(other);
                in_token = true;
            }
        }
    }
    if in_token {
        tokens.push(cur);
    }
    (!tokens.is_empty()).then_some(tokens)
}
