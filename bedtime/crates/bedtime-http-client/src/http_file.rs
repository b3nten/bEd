//! Lossless `.http` / `.rest` file parser, span-based text edits, auth
//! helpers, and `http-client.env.json` environment loading.
//!
//! Every parsed piece keeps its UTF-8 byte span in the source text so Visual
//! mode can splice edits straight into a `TextBuffer` without disturbing
//! comments, formatting, or other requests in the file.
use crate::{Field, Method, Request, curl::parse_method, replace_query, split_query, substitute, substitute_preview};
use base64::Engine as _;
use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
};

/// A single replacement to apply to a `.http` document's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range<usize>,
    pub replacement: String,
}

impl TextEdit {
    /// Apply this edit to an in-memory string (used by tests and chained edits).
    pub fn apply_to(&self, text: &str) -> String {
        let mut out = String::with_capacity(
            text.len() - (self.range.end - self.range.start) + self.replacement.len(),
        );
        out.push_str(&text[..self.range.start]);
        out.push_str(&self.replacement);
        out.push_str(&text[self.range.end..]);
        out
    }
}

/// A parsed `.http` document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpFile {
    /// `@name = value` declarations in file order.
    pub variables: Vec<VarDecl>,
    /// Request blocks in file order. An empty file has zero requests.
    pub requests: Vec<HttpRequest>,
}

/// A `@name = value` (or commented-out `# @name = value`) declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarDecl {
    pub enabled: bool,
    pub name: String,
    pub value: String,
    /// Line span without its trailing newline.
    pub content_span: Range<usize>,
    /// Line span including its trailing newline (if any).
    pub line_span: Range<usize>,
}

/// One request block in a `.http` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    pub index: usize,
    /// Whole block span from `###` (or block start) up to the next `###` or EOF.
    pub block_span: Range<usize>,
    /// The `### ...` line (without newline), if this block has one.
    pub separator_span: Option<Range<usize>>,
    /// Title after `###`, trimmed (empty if unnamed).
    pub name: String,
    pub method: Method,
    /// Explicit method token span, or `None` when the method was omitted (`GET`).
    pub method_span: Option<Range<usize>>,
    /// Active URL (including any active multi-line `?`/`&` query lines combined).
    pub url: String,
    /// Span of the URL token on the request line.
    pub url_span: Range<usize>,
    /// Optional trailing HTTP version token (e.g. `HTTP/1.1`).
    pub http_version: Option<String>,
    /// Start of the request line to end of the request line (without newline).
    pub request_line_span: Range<usize>,
    /// End of the request line and all query continuation lines (without trailing newline).
    pub query_section_end: usize,
    /// Disabled `# ?key=val` / `# &key=val` continuation lines right after the request line.
    pub disabled_params: Vec<(String, String)>,
    /// Header lines (active and commented-out).
    pub headers: Vec<HeaderLine>,
    /// Byte offset at the end of the last header (or query section / request line)
    /// where a new header line or blank body separator can be inserted.
    pub headers_insert_pos: usize,
    /// Request body text (empty if no body).
    pub body: String,
    /// Exact byte span of the body (without trailing blank lines before next `###`).
    pub body_span: Option<Range<usize>>,
    /// Byte offset where the blank line before `body_span` begins (for clean deletion).
    pub body_separator_start: Option<usize>,
    /// Byte offset of the end of meaningful content in this block (request/headers/body).
    pub content_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderLine {
    pub enabled: bool,
    pub name: String,
    pub value: String,
    /// Line span without its trailing newline.
    pub content_span: Range<usize>,
    /// Line span including its trailing newline (if any).
    pub line_span: Range<usize>,
}

/// Auth mode derived from / written to the `Authorization` header.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Auth {
    #[default]
    None,
    Bearer(String),
    Basic {
        username: String,
        password: String,
    },
    Custom(String),
}

impl Auth {
    pub fn from_headers(headers: &[HeaderLine]) -> Self {
        let Some(header) = headers
            .iter()
            .find(|h| h.enabled && h.name.eq_ignore_ascii_case("authorization"))
        else {
            return Self::None;
        };
        let value = header.value.trim();
        if let Some(rest) = strip_prefix_ignore_ascii_case(value, "bearer ") {
            return Self::Bearer(rest.trim().to_owned());
        }
        if value.eq_ignore_ascii_case("bearer") {
            return Self::Bearer(String::new());
        }
        if let Some(rest) = strip_prefix_ignore_ascii_case(value, "basic ") {
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(rest.trim())
                && let Ok(decoded) = String::from_utf8(bytes)
            {
                let (username, password) = decoded
                    .split_once(':')
                    .map(|(u, p)| (u.to_owned(), p.to_owned()))
                    .unwrap_or((decoded, String::new()));
                return Self::Basic { username, password };
            }
            return Self::Custom(value.to_owned());
        }
        Self::Custom(value.to_owned())
    }

    pub fn to_header_value(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Bearer(token) => Some(format!("Bearer {token}")),
            Self::Basic { username, password } => {
                let raw = format!("{username}:{password}");
                let encoded = base64::engine::general_purpose::STANDARD.encode(raw.as_bytes());
                Some(format!("Basic {encoded}"))
            }
            Self::Custom(value) => Some(value.clone()),
        }
    }
}

/// Body format selector in Visual mode (backed by `Content-Type` header).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    Json,
    Xml,
    Form,
    Text,
}

impl BodyKind {
    pub const ALL: [Self; 4] = [Self::Json, Self::Xml, Self::Form, Self::Text];

    pub fn label(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::Xml => "XML",
            Self::Form => "Form",
            Self::Text => "Text",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Json => "application/json",
            Self::Xml => "application/xml",
            Self::Form => "application/x-www-form-urlencoded",
            Self::Text => "text/plain",
        }
    }

    /// Infer body kind from active `Content-Type` header, falling back to body shape.
    pub fn detect(headers: &[HeaderLine], body: &str) -> Self {
        if let Some(ct) = headers
            .iter()
            .find(|h| h.enabled && h.name.eq_ignore_ascii_case("content-type"))
            .map(|h| h.value.to_ascii_lowercase())
        {
            if ct.contains("json") {
                return Self::Json;
            }
            if ct.contains("xml") {
                return Self::Xml;
            }
            if ct.contains("x-www-form-urlencoded") {
                return Self::Form;
            }
            return Self::Text;
        }
        let trimmed = body.trim_start();
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            Self::Json
        } else if trimmed.starts_with('<') {
            Self::Xml
        } else {
            Self::Text
        }
    }
}

/// Shared and private environments loaded from `http-client.env.json` and
/// `http-client.private.env.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Environments {
    /// Environment name -> merged variables (private overrides shared).
    pub envs: BTreeMap<String, Vec<Field>>,
    pub shared_path: Option<PathBuf>,
    pub private_path: Option<PathBuf>,
}

impl Environments {
    /// Walk up from `file_dir` to `workspace_root` looking for
    /// `http-client.env.json` and `http-client.private.env.json`.
    pub fn load(file_dir: Option<&Path>, workspace_root: Option<&Path>) -> Self {
        let shared_path = find_upward("http-client.env.json", file_dir, workspace_root);
        let private_path = find_upward("http-client.private.env.json", file_dir, workspace_root);

        let mut map: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        if let Some(path) = &shared_path {
            merge_env_file(path, &mut map);
        }
        if let Some(path) = &private_path {
            merge_env_file(path, &mut map);
        }

        let envs = map
            .into_iter()
            .map(|(env_name, vars)| {
                let fields = vars
                    .into_iter()
                    .map(|(k, v)| Field::new(k, v))
                    .collect();
                (env_name, fields)
            })
            .collect();

        Self {
            envs,
            shared_path,
            private_path,
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.envs.keys().cloned().collect()
    }

    pub fn variables(&self, env: Option<&str>) -> &[Field] {
        env.and_then(|name| self.envs.get(name))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

fn find_upward(filename: &str, start: Option<&Path>, stop_at: Option<&Path>) -> Option<PathBuf> {
    let mut dir = start.or(stop_at)?;
    loop {
        let candidate = dir.join(filename);
        if candidate.is_file() {
            return Some(candidate);
        }
        if stop_at.is_some_and(|root| dir == root) {
            break;
        }
        match dir.parent() {
            Some(parent) if parent != dir => dir = parent,
            _ => break,
        }
    }
    if let Some(root) = stop_at {
        let candidate = root.join(filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn merge_env_file(path: &Path, out: &mut BTreeMap<String, BTreeMap<String, String>>) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(serde_json::Value::Object(root)) = serde_json::from_str(&text) else {
        return;
    };
    for (env_name, value) in root {
        let serde_json::Value::Object(entries) = value else {
            continue;
        };
        let target = out.entry(env_name).or_default();
        for (k, v) in entries {
            let val = match v {
                serde_json::Value::String(s) => s,
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                serde_json::Value::Null => String::new(),
                other => other.to_string(),
            };
            target.insert(k, val);
        }
    }
}

#[derive(Clone, Copy)]
struct LineInfo<'a> {
    text: &'a str,
    start: usize,
    content_end: usize,
    line_end: usize,
}

fn lines_with_spans(src: &str) -> Vec<LineInfo<'_>> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let content_end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            out.push(LineInfo {
                text: &src[start..content_end],
                start,
                content_end,
                line_end: i + 1,
            });
            start = i + 1;
        }
        i += 1;
    }
    if start < bytes.len() {
        let content_end = if bytes.last() == Some(&b'\r') {
            bytes.len() - 1
        } else {
            bytes.len()
        };
        out.push(LineInfo {
            text: &src[start..content_end],
            start,
            content_end,
            line_end: bytes.len(),
        });
    }
    out
}

impl HttpFile {
    /// Parse `.http` source text into variables and request blocks with exact spans.
    pub fn parse(src: &str) -> Self {
        let lines = lines_with_spans(src);
        let mut variables = Vec::new();
        let mut requests = Vec::new();

        // Split lines into sections delimited by `###`.
        let mut sections: Vec<(Option<usize>, usize, usize)> = Vec::new();
        let mut cur_sep: Option<usize> = None;
        let mut cur_start: usize = 0;
        for (idx, line) in lines.iter().enumerate() {
            if is_separator(line.text) {
                if idx > cur_start || cur_sep.is_some() {
                    sections.push((cur_sep, cur_start, idx));
                }
                cur_sep = Some(idx);
                cur_start = idx + 1;
            }
        }
        if cur_start < lines.len() || cur_sep.is_some() {
            sections.push((cur_sep, cur_start, lines.len()));
        }

        for (sep_idx, start_line, end_line) in sections {
            let block_start = sep_idx
                .map(|i| lines[i].start)
                .or_else(|| lines.get(start_line).map(|l| l.start))
                .unwrap_or(0);
            let block_end = if end_line < lines.len() {
                lines[end_line].start
            } else {
                src.len()
            };
            let (separator_span, name) = match sep_idx {
                Some(i) => {
                    let line = lines[i];
                    let title = line.text.trim().trim_start_matches('#').trim().to_owned();
                    (Some(line.start..line.content_end), title)
                }
                None => (None, String::new()),
            };

            let mut i = start_line;
            // Scan preamble: blank lines, comments, and `@var = val` declarations.
            while i < end_line {
                let line = lines[i];
                let trimmed = line.text.trim();
                if trimmed.is_empty() {
                    i += 1;
                    continue;
                }
                if let Some(var) = parse_var_decl(line) {
                    variables.push(var);
                    i += 1;
                    continue;
                }
                if is_comment(trimmed) {
                    i += 1;
                    continue;
                }
                break;
            }

            if i >= end_line {
                // If there was an explicit `###` separator with no request line yet,
                // keep it as an empty request block so users can edit it in Visual mode.
                if let Some(sep_span) = separator_span {
                    let insert = lines
                        .get(sep_idx.unwrap())
                        .map(|l| l.content_end)
                        .unwrap_or(block_end);
                    requests.push(HttpRequest {
                        index: requests.len(),
                        block_span: block_start..block_end,
                        separator_span: Some(sep_span),
                        name,
                        method: Method::Get,
                        method_span: None,
                        url: String::new(),
                        url_span: insert..insert,
                        http_version: None,
                        request_line_span: insert..insert,
                        query_section_end: insert,
                        disabled_params: Vec::new(),
                        headers: Vec::new(),
                        headers_insert_pos: insert,
                        body: String::new(),
                        body_span: None,
                        body_separator_start: None,
                        content_end: insert,
                    });
                }
                continue;
            }

            // Parse the request line: `[METHOD] URL [HTTP/x.y]`.
            let req_line = lines[i];
            let (method, method_span, mut url, url_span, http_version) =
                parse_request_line(req_line);
            let request_line_span = req_line.start..req_line.content_end;
            let mut query_section_end = req_line.content_end;
            let mut disabled_params = Vec::new();
            i += 1;

            // Parse optional multi-line query continuations (`?k=v`, `&k=v`, `# &k=v`).
            let mut extra_params: Vec<(String, String)> = Vec::new();
            while i < end_line {
                let line = lines[i];
                let trimmed = line.text.trim();
                if trimmed.starts_with('?') || trimmed.starts_with('&') {
                    let pair = &trimmed[1..];
                    let (k, v) = split_pair(pair);
                    extra_params.push((k, v));
                    query_section_end = line.content_end;
                    i += 1;
                } else if let Some((k, v)) = parse_commented_param(trimmed) {
                    disabled_params.push((k, v));
                    query_section_end = line.content_end;
                    i += 1;
                } else {
                    break;
                }
            }
            if !extra_params.is_empty() {
                let (_, mut existing, _) = split_query(&url);
                existing.extend(extra_params);
                url = replace_query(&url, &existing);
            }

            // Parse headers until first blank line.
            let mut headers = Vec::new();
            let mut headers_insert_pos = query_section_end;
            while i < end_line {
                let line = lines[i];
                let trimmed = line.text.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some(header) = parse_header_line(line) {
                    headers.push(header);
                    headers_insert_pos = line.content_end;
                } else if is_comment(trimmed) {
                    // Keep comments inside the header section untouched.
                    headers_insert_pos = line.content_end;
                } else {
                    // Doesn't look like a header: stop before blank line.
                    break;
                }
                i += 1;
            }

            // Skip blank separator line(s) before body.
            let mut body_separator_start = None;
            if i < end_line && lines[i].text.trim().is_empty() {
                body_separator_start = Some(lines[i].start);
                i += 1;
                while i < end_line && lines[i].text.trim().is_empty() {
                    i += 1;
                }
            }

            // Body: remaining lines up to the last non-blank line in the block.
            let mut body_end_line = end_line;
            while body_end_line > i && lines[body_end_line - 1].text.trim().is_empty() {
                body_end_line -= 1;
            }
            let (body, body_span, content_end) = if i < body_end_line {
                let b_start = lines[i].start;
                let b_end = lines[body_end_line - 1].content_end;
                let text = src[b_start..b_end].replace("\r\n", "\n");
                (text, Some(b_start..b_end), b_end)
            } else {
                (String::new(), None, headers_insert_pos)
            };

            requests.push(HttpRequest {
                index: requests.len(),
                block_span: block_start..block_end,
                separator_span,
                name,
                method,
                method_span,
                url,
                url_span,
                http_version,
                request_line_span,
                query_section_end,
                disabled_params,
                headers,
                headers_insert_pos,
                body,
                body_span,
                body_separator_start,
                content_end,
            });
        }

        Self {
            variables,
            requests,
        }
    }

    /// Which request block contains byte offset `byte` (e.g. the editor caret).
    pub fn request_at_offset(&self, byte: usize) -> Option<usize> {
        if self.requests.is_empty() {
            return None;
        }
        self.requests
            .iter()
            .position(|r| byte >= r.block_span.start && byte <= r.block_span.end)
            .or_else(|| {
                // Before the first block (in preamble): point to the first request.
                if byte < self.requests[0].block_span.start {
                    Some(0)
                } else {
                    Some(self.requests.len() - 1)
                }
            })
    }

    /// Combined variables: file `@vars` first, then active environment overrides
    /// (since `substitute` uses the last matching enabled variable).
    pub fn effective_variables(&self, env_vars: &[Field]) -> Vec<Field> {
        let mut out: Vec<Field> = self
            .variables
            .iter()
            .map(|v| Field {
                enabled: v.enabled,
                name: v.name.clone(),
                value: v.value.clone(),
            })
            .collect();
        out.extend(env_vars.iter().cloned());
        out
    }

    /// Resolve request `index` into a sendable `Request` using file `@vars` and
    /// active environment variables.
    pub fn resolve(&self, index: usize, env_vars: &[Field]) -> Result<Request, String> {
        let req = self
            .requests
            .get(index)
            .ok_or_else(|| "No request to send".to_owned())?;
        let vars = self.effective_variables(env_vars);
        req.resolve(&vars)
    }
}

impl HttpRequest {
    /// Display name for lists/tabs: explicit `### Name`, else URL, else `"Untitled"`.
    pub fn label(&self) -> &str {
        [self.name.trim(), self.url.trim()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("Untitled")
    }

    /// All query params: active ones from `self.url`, followed by disabled `# &k=v` lines.
    pub fn params(&self) -> Vec<Field> {
        let (_, active, _) = split_query(&self.url);
        let mut out: Vec<Field> = active
            .into_iter()
            .map(|(k, v)| Field::new(k, v))
            .collect();
        for (k, v) in &self.disabled_params {
            out.push(Field {
                enabled: false,
                name: k.clone(),
                value: v.clone(),
            });
        }
        out
    }

    /// Preview the URL with known variables filled in, plus any missing variable
    /// names referenced across URL, enabled headers, and body.
    pub fn preview(&self, vars: &[Field]) -> (String, Vec<String>) {
        let (url_preview, mut missing) = substitute_preview(self.url.trim(), vars);
        let mut seen: HashSet<String> = missing.iter().cloned().collect();
        for h in self.headers.iter().filter(|h| h.enabled && !h.name.trim().is_empty()) {
            let (_, m1) = substitute_preview(&h.name, vars);
            let (_, m2) = substitute_preview(&h.value, vars);
            for m in m1.into_iter().chain(m2) {
                if seen.insert(m.clone()) {
                    missing.push(m);
                }
            }
        }
        let (_, m_body) = substitute_preview(&self.body, vars);
        for m in m_body {
            if seen.insert(m.clone()) {
                missing.push(m);
            }
        }
        (url_preview, missing)
    }

    /// Turn this request into an engine `Request` with `{{vars}}` substituted.
    pub fn resolve(&self, vars: &[Field]) -> Result<Request, String> {
        let url = substitute(self.url.trim(), vars)?;
        if url.trim().is_empty() {
            return Err("Enter a URL to send".to_owned());
        }
        let mut headers = Vec::new();
        for h in self.headers.iter().filter(|h| h.enabled && !h.name.trim().is_empty()) {
            headers.push((substitute(&h.name, vars)?, substitute(&h.value, vars)?));
        }
        let body = substitute(&self.body, vars)?.into_bytes();
        Ok(Request {
            method: self.method,
            url,
            headers,
            body,
        })
    }
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

fn is_separator(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with("###")
}

fn is_comment(trimmed: &str) -> bool {
    trimmed.starts_with('#') || trimmed.starts_with("//")
}

fn strip_comment(trimmed: &str) -> Option<&str> {
    if let Some(rest) = trimmed.strip_prefix("//") {
        Some(rest.trim_start())
    } else if let Some(rest) = trimmed.strip_prefix('#') {
        if rest.starts_with("##") {
            return None;
        }
        Some(rest.trim_start())
    } else {
        None
    }
}

fn parse_var_decl(line: LineInfo<'_>) -> Option<VarDecl> {
    let trimmed = line.text.trim();
    let (enabled, body) = if let Some(rest) = trimmed.strip_prefix('@') {
        (true, rest)
    } else if let Some(commented) = strip_comment(trimmed)
        && let Some(rest) = commented.strip_prefix('@')
    {
        (false, rest)
    } else {
        return None;
    };
    let (name, value) = body.split_once('=')?;
    let name = name.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    Some(VarDecl {
        enabled,
        name: name.to_owned(),
        value: value.trim().to_owned(),
        content_span: line.start..line.content_end,
        line_span: line.start..line.line_end,
    })
}

fn parse_request_line(
    line: LineInfo<'_>,
) -> (Method, Option<Range<usize>>, String, Range<usize>, Option<String>) {
    let text = line.text;
    let lead = text.len() - text.trim_start().len();
    let trimmed = text[lead..].trim_end();
    let trimmed_start = line.start + lead;

    // Split optional first token as method.
    let (method, method_span, rest_start, rest) = match trimmed.find(char::is_whitespace) {
        Some(ws) => {
            let first = &trimmed[..ws];
            if let Some(m) = parse_method(first) {
                let after_method = &trimmed[ws..];
                let gap = after_method.len() - after_method.trim_start().len();
                (
                    m,
                    Some(trimmed_start..trimmed_start + ws),
                    trimmed_start + ws + gap,
                    after_method.trim_start(),
                )
            } else {
                (Method::Get, None, trimmed_start, trimmed)
            }
        }
        None => {
            if let Some(m) = parse_method(trimmed) {
                let end = trimmed_start + trimmed.len();
                return (m, Some(trimmed_start..end), String::new(), end..end, None);
            }
            (Method::Get, None, trimmed_start, trimmed)
        }
    };

    // Strip optional trailing `HTTP/1.1` / `HTTP/2` version token.
    let (url_str, http_version) = match rest.rfind(char::is_whitespace) {
        Some(ws) => {
            let tail = rest[ws..].trim();
            if tail.starts_with("HTTP/") {
                (rest[..ws].trim_end(), Some(tail.to_owned()))
            } else {
                (rest, None)
            }
        }
        None => (rest, None),
    };
    let url_span = rest_start..rest_start + url_str.len();
    (method, method_span, url_str.to_owned(), url_span, http_version)
}

fn parse_commented_param(trimmed: &str) -> Option<(String, String)> {
    let rest = strip_comment(trimmed)?;
    if rest.starts_with('?') || rest.starts_with('&') {
        Some(split_pair(&rest[1..]))
    } else {
        None
    }
}

fn split_pair(pair: &str) -> (String, String) {
    match pair.split_once('=') {
        Some((k, v)) => (crate::percent_decode(k), crate::percent_decode(v)),
        None => (crate::percent_decode(pair), String::new()),
    }
}

fn parse_header_line(line: LineInfo<'_>) -> Option<HeaderLine> {
    let trimmed = line.text.trim();
    let (enabled, body) = if let Some(commented) = strip_comment(trimmed) {
        (false, commented)
    } else {
        (true, trimmed)
    };
    let (name, value) = body.split_once(':')?;
    let name = name.trim();
    if !is_valid_header_name(name) {
        return None;
    }
    // Avoid mistaking `# https://example.com` for a header named `https`.
    if !enabled && (value.starts_with("//") || name.eq_ignore_ascii_case("http") || name.eq_ignore_ascii_case("https")) {
        return None;
    }
    Some(HeaderLine {
        enabled,
        name: name.to_owned(),
        value: value.trim().to_owned(),
        content_span: line.start..line.content_end,
        line_span: line.start..line.line_end,
    })
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
        })
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Span-based TextEdit builders
// ---------------------------------------------------------------------------

/// Build an edit changing request `index`'s HTTP method.
pub fn edit_method(src: &str, file: &HttpFile, index: usize, method: Method) -> TextEdit {
    let Some(req) = file.requests.get(index) else {
        return insert_initial_request(src, method, "");
    };
    if let Some(span) = &req.method_span {
        TextEdit {
            range: span.clone(),
            replacement: method.as_str().to_owned(),
        }
    } else if req.request_line_span.is_empty() {
        TextEdit {
            range: req.request_line_span.clone(),
            replacement: format!("\n{} ", method.as_str()),
        }
    } else {
        TextEdit {
            range: req.url_span.start..req.url_span.start,
            replacement: format!("{} ", method.as_str()),
        }
    }
}

/// Build an edit changing request `index`'s URL (and replacing any active
/// multi-line query continuation lines, while keeping disabled `# &k=v` lines).
pub fn edit_url(src: &str, file: &HttpFile, index: usize, new_url: &str) -> TextEdit {
    let Some(req) = file.requests.get(index) else {
        return insert_initial_request(src, Method::Get, new_url);
    };
    if req.request_line_span.is_empty() {
        return TextEdit {
            range: req.request_line_span.clone(),
            replacement: format!("\n{} {}", req.method.as_str(), new_url),
        };
    }
    let mut replacement = if req.method_span.is_none() && !new_url.is_empty() {
        format!("{} {}", req.method.as_str(), new_url)
    } else {
        new_url.to_owned()
    };
    if let Some(ver) = &req.http_version {
        replacement.push(' ');
        replacement.push_str(ver);
    }
    for (k, v) in &req.disabled_params {
        replacement.push_str(&format!("\n# &{k}={v}"));
    }
    let start = if req.method_span.is_none() {
        req.request_line_span.start
    } else if req.url_span.is_empty() && req.url_span.start == req.method_span.as_ref().unwrap().end
    {
        // `GET` with no trailing space yet: insert a space too.
        replacement.insert(0, ' ');
        req.url_span.start
    } else {
        req.url_span.start
    };
    TextEdit {
        range: start..req.query_section_end,
        replacement,
    }
}

/// Build an edit updating request `index`'s `### Name` title.
pub fn edit_name(src: &str, file: &HttpFile, index: usize, new_name: &str) -> TextEdit {
    let Some(req) = file.requests.get(index) else {
        let mut out = String::new();
        if !src.is_empty() && !src.ends_with('\n') {
            out.push('\n');
        }
        if !src.trim().is_empty() {
            out.push('\n');
        }
        out.push_str("### ");
        out.push_str(new_name.trim());
        out.push_str("\nGET ");
        return TextEdit {
            range: src.len()..src.len(),
            replacement: out,
        };
    };
    let title = new_name.trim();
    if let Some(span) = &req.separator_span {
        TextEdit {
            range: span.clone(),
            replacement: if title.is_empty() {
                "###".to_owned()
            } else {
                format!("### {title}")
            },
        }
    } else {
        TextEdit {
            range: req.request_line_span.start..req.request_line_span.start,
            replacement: if title.is_empty() {
                "###\n".to_owned()
            } else {
                format!("### {title}\n")
            },
        }
    }
}

/// Build an edit updating request `index`'s query parameters (enabled params go
/// onto the URL, disabled ones live as `# &key=val` continuation lines).
pub fn edit_params(src: &str, file: &HttpFile, index: usize, params: &[Field]) -> TextEdit {
    let active: Vec<(String, String)> = params
        .iter()
        .filter(|p| p.enabled && (!p.name.is_empty() || !p.value.is_empty()))
        .map(|p| (p.name.clone(), p.value.clone()))
        .collect();
    let disabled: Vec<(String, String)> = params
        .iter()
        .filter(|p| !p.enabled && (!p.name.is_empty() || !p.value.is_empty()))
        .map(|p| (p.name.clone(), p.value.clone()))
        .collect();

    let Some(req) = file.requests.get(index) else {
        let new_url = replace_query("", &active);
        return insert_initial_request(src, Method::Get, &new_url);
    };
    let new_url = replace_query(&req.url, &active);
    let mut replacement = if req.request_line_span.is_empty() {
        format!("\n{} {}", req.method.as_str(), new_url)
    } else if req.method_span.is_none() {
        format!("{} {}", req.method.as_str(), new_url)
    } else {
        new_url
    };
    if let Some(ver) = &req.http_version {
        replacement.push(' ');
        replacement.push_str(ver);
    }
    for (k, v) in &disabled {
        replacement.push_str(&format!("\n# &{k}={v}"));
    }
    let start = if req.request_line_span.is_empty() || req.method_span.is_none() {
        req.request_line_span.start
    } else if req.url_span.is_empty() && req.url_span.start == req.method_span.as_ref().unwrap().end
    {
        replacement.insert(0, ' ');
        req.url_span.start
    } else {
        req.url_span.start
    };
    TextEdit {
        range: start..req.query_section_end,
        replacement,
    }
}

/// Edit an existing header line in place.
pub fn edit_header(
    file: &HttpFile,
    index: usize,
    header_index: usize,
    enabled: bool,
    name: &str,
    value: &str,
) -> Option<TextEdit> {
    let header = file.requests.get(index)?.headers.get(header_index)?;
    let prefix = if enabled { "" } else { "# " };
    Some(TextEdit {
        range: header.content_span.clone(),
        replacement: format!("{prefix}{name}: {value}"),
    })
}

/// Add a new header line to request `index`.
pub fn add_header(src: &str, file: &HttpFile, index: usize, name: &str, value: &str) -> TextEdit {
    let Some(req) = file.requests.get(index) else {
        let mut edit = insert_initial_request(src, Method::Get, "");
        edit.replacement.push_str(&format!("\n{name}: {value}"));
        return edit;
    };
    if req.request_line_span.is_empty() {
        return TextEdit {
            range: req.request_line_span.clone(),
            replacement: format!("\n{} \n{name}: {value}", req.method.as_str()),
        };
    }
    TextEdit {
        range: req.headers_insert_pos..req.headers_insert_pos,
        replacement: format!("\n{name}: {value}"),
    }
}

/// Remove a header line from request `index`.
pub fn remove_header(file: &HttpFile, index: usize, header_index: usize) -> Option<TextEdit> {
    let header = file.requests.get(index)?.headers.get(header_index)?;
    Some(TextEdit {
        range: header.line_span.clone(),
        replacement: String::new(),
    })
}

/// Update an existing header matching `name` (case-insensitive) or add it.
pub fn upsert_header(
    src: &str,
    file: &HttpFile,
    index: usize,
    name: &str,
    value: &str,
) -> TextEdit {
    if let Some(req) = file.requests.get(index)
        && let Some(h_idx) = req
            .headers
            .iter()
            .position(|h| h.name.eq_ignore_ascii_case(name))
        && let Some(edit) = edit_header(file, index, h_idx, true, name, value)
    {
        return edit;
    }
    add_header(src, file, index, name, value)
}

/// Remove the first header matching `name` (case-insensitive).
pub fn remove_header_by_name(file: &HttpFile, index: usize, name: &str) -> Option<TextEdit> {
    let req = file.requests.get(index)?;
    let h_idx = req
        .headers
        .iter()
        .position(|h| h.name.eq_ignore_ascii_case(name))?;
    remove_header(file, index, h_idx)
}

/// Edit or insert request `index`'s body.
pub fn edit_body(src: &str, file: &HttpFile, index: usize, new_body: &str) -> TextEdit {
    let Some(req) = file.requests.get(index) else {
        let mut edit = insert_initial_request(src, Method::Post, "");
        if !new_body.is_empty() {
            edit.replacement.push_str("\n\n");
            edit.replacement.push_str(new_body);
        }
        return edit;
    };
    if let Some(body_span) = &req.body_span {
        if new_body.is_empty() {
            let start = req.body_separator_start.unwrap_or(body_span.start);
            // Also trim the newline before the separator if cleanly after headers.
            let start = if start > 0 && src.as_bytes()[start - 1] == b'\n' {
                start - 1
            } else {
                start
            };
            TextEdit {
                range: start..body_span.end,
                replacement: String::new(),
            }
        } else {
            TextEdit {
                range: body_span.clone(),
                replacement: new_body.to_owned(),
            }
        }
    } else if new_body.is_empty() {
        TextEdit {
            range: req.headers_insert_pos..req.headers_insert_pos,
            replacement: String::new(),
        }
    } else {
        let pos = req.headers_insert_pos;
        let needs_trailing_nl = pos < src.len() && !src[pos..].starts_with('\n');
        let mut rep = if req.request_line_span.is_empty() {
            format!("\n{} \n\n{new_body}", req.method.as_str())
        } else {
            format!("\n\n{new_body}")
        };
        if needs_trailing_nl {
            rep.push('\n');
        }
        TextEdit {
            range: pos..pos,
            replacement: rep,
        }
    }
}

/// Replace an entire request's method, URL, headers, and body (keeping its `### Name`).
/// Used when pasting a `curl` command.
pub fn replace_request(
    src: &str,
    file: &HttpFile,
    index: usize,
    method: Method,
    url: &str,
    headers: &[(String, String)],
    body: &str,
) -> TextEdit {
    let mut formatted = format!("{} {url}", method.as_str());
    for (name, value) in headers {
        formatted.push_str(&format!("\n{name}: {value}"));
    }
    if !body.is_empty() {
        formatted.push_str("\n\n");
        formatted.push_str(body);
    }
    let Some(req) = file.requests.get(index) else {
        let mut out = String::new();
        if !src.is_empty() && !src.ends_with('\n') {
            out.push('\n');
        }
        if !src.trim().is_empty() {
            out.push('\n');
        }
        out.push_str(&formatted);
        return TextEdit {
            range: src.len()..src.len(),
            replacement: out,
        };
    };
    if req.request_line_span.is_empty() {
        return TextEdit {
            range: req.request_line_span.clone(),
            replacement: format!("\n{formatted}"),
        };
    }
    TextEdit {
        range: req.request_line_span.start..req.content_end,
        replacement: formatted,
    }
}

/// Append a new request block at the end of the file.
pub fn append_request(src: &str, file: &HttpFile, method: Method, url: &str, name: &str) -> TextEdit {
    let header = if name.trim().is_empty() {
        "###".to_owned()
    } else {
        format!("### {}", name.trim())
    };
    if file.requests.is_empty() {
        let mut out = String::new();
        if !src.is_empty() && !src.ends_with('\n') {
            out.push('\n');
        }
        if !src.trim().is_empty() {
            out.push('\n');
        }
        if !name.trim().is_empty() {
            out.push_str(&header);
            out.push('\n');
        }
        out.push_str(method.as_str());
        out.push(' ');
        out.push_str(url);
        return TextEdit {
            range: src.len()..src.len(),
            replacement: out,
        };
    }
    // Ensure a blank line before the new `###` separator.
    let trimmed_end = src.trim_end().len();
    let replacement = format!("\n\n{header}\n{} {url}\n", method.as_str());
    TextEdit {
        range: trimmed_end..src.len(),
        replacement,
    }
}

/// Duplicate request `index` immediately after it.
pub fn duplicate_request(src: &str, file: &HttpFile, index: usize) -> Option<TextEdit> {
    let req = file.requests.get(index)?;
    let body_text = if req.request_line_span.is_empty() {
        format!("{} ", req.method.as_str())
    } else {
        src[req.request_line_span.start..req.content_end].to_owned()
    };
    let copy_name = format!("{} copy", req.label());
    let insert_at = req.block_span.end;
    let needs_lead = insert_at > 0 && !src[..insert_at].ends_with('\n');
    let mut rep = String::new();
    if needs_lead {
        rep.push('\n');
    }
    if insert_at > 0 && !src[..insert_at].ends_with("\n\n") {
        rep.push('\n');
    }
    rep.push_str(&format!("### {copy_name}\n{body_text}\n"));
    if insert_at < src.len() && !src[insert_at..].starts_with('\n') {
        rep.push('\n');
    }
    Some(TextEdit {
        range: insert_at..insert_at,
        replacement: rep,
    })
}

/// Delete request `index`'s entire block.
pub fn delete_request(src: &str, file: &HttpFile, index: usize) -> Option<TextEdit> {
    let req = file.requests.get(index)?;
    let mut start = req.block_span.start;
    let end = req.block_span.end;
    // If deleting the last block, trim preceding blank lines cleanly.
    if end == src.len() {
        while start > 0 && src.as_bytes()[start - 1] == b'\n' {
            if start >= 2 && src.as_bytes()[start - 2] == b'\n' {
                start -= 1;
            } else {
                break;
            }
        }
    }
    Some(TextEdit {
        range: start..end,
        replacement: String::new(),
    })
}

/// Edit a file `@var = value` declaration in place.
pub fn edit_var(
    file: &HttpFile,
    var_index: usize,
    enabled: bool,
    name: &str,
    value: &str,
) -> Option<TextEdit> {
    let var = file.variables.get(var_index)?;
    let prefix = if enabled { "@" } else { "# @" };
    Some(TextEdit {
        range: var.content_span.clone(),
        replacement: format!("{prefix}{name} = {value}"),
    })
}

/// Add a new `@name = value` declaration near the top of the file.
pub fn add_var(src: &str, file: &HttpFile, name: &str, value: &str) -> TextEdit {
    if let Some(last) = file.variables.last() {
        TextEdit {
            range: last.content_span.end..last.content_span.end,
            replacement: format!("\n@{name} = {value}"),
        }
    } else if src.is_empty() {
        TextEdit {
            range: 0..0,
            replacement: format!("@{name} = {value}\n"),
        }
    } else {
        TextEdit {
            range: 0..0,
            replacement: format!("@{name} = {value}\n\n"),
        }
    }
}

/// Remove a `@var = value` declaration.
pub fn remove_var(file: &HttpFile, var_index: usize) -> Option<TextEdit> {
    let var = file.variables.get(var_index)?;
    Some(TextEdit {
        range: var.line_span.clone(),
        replacement: String::new(),
    })
}

fn insert_initial_request(src: &str, method: Method, url: &str) -> TextEdit {
    let mut out = String::new();
    if !src.is_empty() && !src.ends_with('\n') {
        out.push('\n');
    }
    if !src.trim().is_empty() {
        out.push('\n');
    }
    out.push_str(method.as_str());
    out.push(' ');
    out.push_str(url);
    TextEdit {
        range: src.len()..src.len(),
        replacement: out,
    }
}
