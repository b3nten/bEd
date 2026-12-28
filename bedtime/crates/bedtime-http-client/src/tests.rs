use crate::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// A request as the server read it.
struct Received {
    head: String,
    body: Vec<u8>,
}

impl Received {
    fn request_line(&self) -> &str {
        self.head.lines().next().unwrap()
    }
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (n, v) = line.split_once(':')?;
            n.eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }
}

/// A server on a free local port that answers each connection with the next
/// of `replies` (raw HTTP), and reports each request it read.
fn serve(replies: Vec<Vec<u8>>) -> (String, mpsc::Receiver<Received>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = sender.send(read_request(&mut stream));
            let _ = stream.write_all(&reply);
        }
    });
    (address, receiver)
}

fn read_request(stream: &mut TcpStream) -> Received {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        head.push_str(&line);
    }
    let received = Received {
        head,
        body: Vec::new(),
    };
    let length: usize = received
        .header("content-length")
        .map_or(0, |n| n.parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    Received { body, ..received }
}

fn reply(status: &str, headers: &[&str], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n", body.len());
    for header in headers {
        out.push_str(header);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    let mut out = out.into_bytes();
    out.extend_from_slice(body);
    out
}

fn get(url: &str) -> Request {
    Request {
        url: url.into(),
        ..Default::default()
    }
}

fn never() -> bool {
    false
}

#[test]
fn get_reads_status_headers_and_body() {
    let (url, received) = serve(vec![reply(
        "200 OK",
        &["Content-Type: application/json", "X-Thing: one"],
        br#"{"ok":true}"#,
    )]);
    let request = Request {
        headers: vec![("Accept".into(), "application/json".into())],
        ..get(&format!("{url}/users?limit=10"))
    };
    let response = send(&request, &Options::default(), never).unwrap();

    assert_eq!(response.status, 200);
    assert_eq!(response.reason, Some("OK"));
    assert_eq!(response.header("content-type"), Some("application/json"));
    assert_eq!(response.header("x-thing"), Some("one"));
    assert_eq!(response.body, br#"{"ok":true}"#);
    assert!(!response.truncated);
    assert_eq!(response.url, format!("{url}/users?limit=10"));

    let received = received.recv().unwrap();
    assert_eq!(received.request_line(), "GET /users?limit=10 HTTP/1.1");
    assert_eq!(received.header("accept"), Some("application/json"));
    assert!(
        received
            .header("user-agent")
            .unwrap()
            .starts_with("bedtime-http-client/")
    );
    assert_eq!(received.header("content-length"), None);
}

#[test]
fn post_sends_the_body() {
    let (url, received) = serve(vec![reply("201 Created", &[], b"")]);
    let request = Request {
        method: Method::Post,
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: br#"{"name":"bed"}"#.to_vec(),
        ..get(&url)
    };
    let response = send(&request, &Options::default(), never).unwrap();
    assert_eq!(response.status, 201);

    let received = received.recv().unwrap();
    assert_eq!(received.request_line(), "POST / HTTP/1.1");
    assert_eq!(received.header("content-type"), Some("application/json"));
    assert_eq!(received.body, br#"{"name":"bed"}"#);
}

#[test]
fn a_get_can_have_a_body() {
    let (url, received) = serve(vec![reply("200 OK", &[], b"")]);
    let request = Request {
        body: b"query".to_vec(),
        ..get(&url)
    };
    send(&request, &Options::default(), never).unwrap();
    assert_eq!(received.recv().unwrap().body, b"query");
}

#[test]
fn a_user_agent_header_replaces_the_default() {
    let (url, received) = serve(vec![reply("200 OK", &[], b"")]);
    let request = Request {
        headers: vec![("User-Agent".into(), "mine".into())],
        ..get(&url)
    };
    send(&request, &Options::default(), never).unwrap();
    let received = received.recv().unwrap();
    assert_eq!(received.header("user-agent"), Some("mine"));
    assert_eq!(received.head.matches("user-agent").count(), 1);
}

#[test]
fn an_error_status_is_a_response() {
    let (url, _received) = serve(vec![reply("404 Not Found", &[], b"nope")]);
    let response = send(&get(&url), &Options::default(), never).unwrap();
    assert_eq!(response.status, 404);
    assert_eq!(response.reason, Some("Not Found"));
    assert_eq!(response.body, b"nope");
}

#[test]
fn a_url_without_a_scheme_is_http() {
    let (url, received) = serve(vec![reply("200 OK", &[], b"")]);
    let bare = url.strip_prefix("http://").unwrap();
    let response = send(&get(&format!("{bare}/x")), &Options::default(), never).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(received.recv().unwrap().request_line(), "GET /x HTTP/1.1");
}

#[test]
fn redirects_are_followed_unless_turned_off() {
    let (url, _) = serve(vec![
        reply("302 Found", &["Location: /there"], b""),
        reply("200 OK", &[], b"arrived"),
        reply("302 Found", &["Location: /there"], b""),
    ]);
    let response = send(&get(&url), &Options::default(), never).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"arrived");
    assert_eq!(response.url, format!("{url}/there"));

    let options = Options {
        follow_redirects: false,
        ..Default::default()
    };
    let response = send(&get(&url), &options, never).unwrap();
    assert_eq!(response.status, 302);
    assert_eq!(response.header("location"), Some("/there"));
}

#[test]
fn a_long_body_is_cut_short() {
    let (url, _) = serve(vec![reply("200 OK", &[], &[b'x'; 1000])]);
    let options = Options {
        max_body: 100,
        ..Default::default()
    };
    let response = send(&get(&url), &options, never).unwrap();
    assert_eq!(response.body.len(), 100);
    assert!(response.truncated);
}

#[test]
fn a_body_exactly_at_the_limit_is_whole() {
    let (url, _) = serve(vec![reply("200 OK", &[], &[b'x'; 100])]);
    let options = Options {
        max_body: 100,
        ..Default::default()
    };
    let response = send(&get(&url), &options, never).unwrap();
    assert_eq!(response.body.len(), 100);
    assert!(!response.truncated);
}

/// A server that accepts a connection and never answers.
fn stall() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        thread::sleep(Duration::from_secs(10));
        drop(stream);
    });
    url
}

#[test]
fn cancelling_returns_promptly() {
    let url = stall();
    let started = Instant::now();
    let result = send(&get(&url), &Options::default(), || {
        started.elapsed() > Duration::from_millis(100)
    });
    assert_eq!(result, Err(Error::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_silent_server_times_out() {
    let url = stall();
    let options = Options {
        timeout: Duration::from_millis(200),
        ..Default::default()
    };
    assert_eq!(send(&get(&url), &options, never), Err(Error::TimedOut));
}

#[test]
fn a_closed_port_fails() {
    // Bind and drop to find a port nothing listens on.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let result = send(
        &get(&format!("http://127.0.0.1:{port}")),
        &Options::default(),
        never,
    );
    assert!(matches!(result, Err(Error::Failed(_))), "{result:?}");
}

#[test]
fn bad_requests_are_invalid() {
    let invalid = |request: Request| {
        let result = send(&request, &Options::default(), never);
        assert!(matches!(result, Err(Error::Invalid(_))), "{result:?}");
    };
    invalid(get(""));
    invalid(get("http://exa mple.com"));
    invalid(Request {
        headers: vec![("Bad Name".into(), "x".into())],
        ..get("http://localhost")
    });
    invalid(Request {
        headers: vec![("X".into(), "line\nbreak".into())],
        ..get("http://localhost")
    });
}

/// Needs the network: `cargo test -p bedtime-http-client -- --ignored`.
#[test]
#[ignore]
fn https_works() {
    let response = send(&get("https://example.com"), &Options::default(), never).unwrap();
    assert_eq!(response.status, 200);
    assert!(!response.body.is_empty());
}

// Saved requests.

fn variables() -> Vec<Field> {
    vec![
        Field::new("base", "http://localhost:3000"),
        Field::new("token", "secret"),
        Field {
            enabled: false,
            ..Field::new("off", "nope")
        },
    ]
}

#[test]
fn variables_are_filled_in() {
    let filled = substitute("{{base}}/users?t={{ token }}", &variables()).unwrap();
    assert_eq!(filled, "http://localhost:3000/users?t=secret");
    // Unclosed braces are left alone.
    assert_eq!(substitute("a {{b", &variables()).unwrap(), "a {{b");
}

#[test]
fn an_unknown_or_disabled_variable_is_an_error() {
    assert_eq!(
        substitute("{{nope}}", &variables()).unwrap_err(),
        "Unknown variable {{nope}}"
    );
    assert!(substitute("{{off}}", &variables()).is_err());
}

#[test]
fn params_are_added_to_the_query_encoded() {
    let params = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect()
    };
    assert_eq!(
        with_query("example.com/s", &params(&[("q", "a b&c"), ("n", "1")])),
        "example.com/s?q=a%20b%26c&n=1"
    );
    assert_eq!(
        with_query("example.com/s?x=1#top", &params(&[("y", "é")])),
        "example.com/s?x=1&y=%C3%A9#top"
    );
    assert_eq!(
        with_query("example.com/s?", &params(&[("y", "2")])),
        "example.com/s?y=2"
    );
    assert_eq!(with_query("example.com", &[]), "example.com");
}

#[test]
fn a_saved_request_resolves_with_only_its_enabled_fields() {
    let request = SavedRequest {
        method: Method::Post,
        url: " {{base}}/users ".into(),
        params: vec![
            Field::new("page", "2"),
            Field {
                enabled: false,
                ..Field::new("skip", "me")
            },
            Field::new("", "unnamed"),
        ],
        headers: vec![Field::new("Authorization", "Bearer {{token}}")],
        body: r#"{"token":"{{token}}"}"#.into(),
        ..Default::default()
    };
    let resolved = request.resolve(&variables()).unwrap();
    assert_eq!(resolved.method, Method::Post);
    assert_eq!(resolved.url, "http://localhost:3000/users?page=2");
    assert_eq!(
        resolved.headers,
        vec![("Authorization".to_owned(), "Bearer secret".to_owned())]
    );
    assert_eq!(resolved.body, br#"{"token":"secret"}"#);
}

#[test]
fn requests_are_added_duplicated_and_removed() {
    let mut collection = Collection::default();
    let a = collection.add(SavedRequest {
        name: "A".into(),
        ..Default::default()
    });
    let b = collection.add(SavedRequest::default());
    assert_ne!(a, b);
    assert_eq!(collection.get(b).unwrap().label(), "Untitled");

    let copy = collection.duplicate(a).unwrap();
    let names: Vec<_> = collection.requests.iter().map(|r| r.label()).collect();
    assert_eq!(names, ["A", "A copy", "Untitled"]);

    // Removing selects what takes its place, else the one before.
    assert_eq!(collection.remove(copy), Some(b));
    assert_eq!(collection.remove(b), Some(a));
    assert_eq!(collection.remove(a), None);
    assert!(collection.requests.is_empty());
}

#[test]
fn json_is_indented_keeping_order_and_strings() {
    let body = br#"{"z":1,"a":[1,2.50,{}],"s":"a, {b}: \"c\"","e":[]}"#;
    assert_eq!(
        pretty_json(body).unwrap(),
        "{\n  \"z\": 1,\n  \"a\": [\n    1,\n    2.50,\n    {}\n  ],\n  \"s\": \"a, {b}: \\\"c\\\"\",\n  \"e\": []\n}"
    );
    assert_eq!(pretty_json(b"not json"), None);
    assert_eq!(pretty_json(b"42").unwrap(), "42");
}

// `.http` file parsing, span edits, auth, environments, and cURL.

mod http_file_tests {
    use crate::http_file::{self, Auth, BodyKind, Environments, HttpFile};
    use crate::{Field, Method, curl};

    #[test]
    fn parses_multi_request_http_file_with_vars_headers_comments_and_bodies() {
        let src = "\
@base = http://localhost:3000
# @disabled_var = ignored

### List users
# A prose comment that must stay untouched
GET {{base}}/users?limit=20 HTTP/1.1
Accept: application/json
# X-Debug: 1

### Create user
POST {{base}}/users
Content-Type: application/json

{\"name\": \"ada\"}
";
        let file = HttpFile::parse(src);
        assert_eq!(file.variables.len(), 2);
        assert!(file.variables[0].enabled);
        assert_eq!(file.variables[0].name, "base");
        assert_eq!(file.variables[0].value, "http://localhost:3000");
        assert!(!file.variables[1].enabled);
        assert_eq!(file.variables[1].name, "disabled_var");

        assert_eq!(file.requests.len(), 2);

        let r0 = &file.requests[0];
        assert_eq!(r0.name, "List users");
        assert_eq!(r0.method, Method::Get);
        assert_eq!(r0.url, "{{base}}/users?limit=20");
        assert_eq!(r0.http_version.as_deref(), Some("HTTP/1.1"));
        assert_eq!(r0.headers.len(), 2);
        assert!(r0.headers[0].enabled);
        assert_eq!(r0.headers[0].name, "Accept");
        assert_eq!(r0.headers[0].value, "application/json");
        assert!(!r0.headers[1].enabled);
        assert_eq!(r0.headers[1].name, "X-Debug");
        assert_eq!(r0.headers[1].value, "1");
        assert!(r0.body.is_empty());

        let r1 = &file.requests[1];
        assert_eq!(r1.name, "Create user");
        assert_eq!(r1.method, Method::Post);
        assert_eq!(r1.url, "{{base}}/users");
        assert_eq!(r1.body, "{\"name\": \"ada\"}");

        let resolved = file.resolve(0, &[]).unwrap();
        assert_eq!(resolved.url, "http://localhost:3000/users?limit=20");
        assert_eq!(
            resolved.headers,
            vec![("Accept".into(), "application/json".into())]
        );
    }

    #[test]
    fn single_request_without_separator_and_implicit_get() {
        let src = "https://example.com/ping\nAccept: text/plain\n";
        let file = HttpFile::parse(src);
        assert_eq!(file.requests.len(), 1);
        assert_eq!(file.requests[0].method, Method::Get);
        assert_eq!(file.requests[0].url, "https://example.com/ping");
        assert_eq!(file.requests[0].headers.len(), 1);

        // Changing method inserts explicit method token cleanly.
        let edited = http_file::edit_method(src, &file, 0, Method::Post).apply_to(src);
        assert_eq!(edited, "POST https://example.com/ping\nAccept: text/plain\n");
    }

    #[test]
    fn span_edits_preserve_comments_and_other_requests() {
        let src = "\
@host = https://api.test
# top comment

### First
GET {{host}}/one
# keep this comment
Accept: application/json

### Second
POST {{host}}/two
Content-Type: application/json

{\"k\": 1}
";
        let file = HttpFile::parse(src);

        // Toggle header off -> commented out, prose comment untouched.
        let src = http_file::edit_header(&file, 0, 0, false, "Accept", "application/json")
            .unwrap()
            .apply_to(src);
        assert!(src.contains("# keep this comment\n# Accept: application/json\n"));
        assert!(src.contains("{\"k\": 1}"));

        // Edit body of Second -> First untouched.
        let file = HttpFile::parse(&src);
        let src = http_file::edit_body(&src, &file, 1, "{\"k\": 2}").apply_to(&src);
        assert!(src.contains("# top comment"));
        assert!(src.contains("GET {{host}}/one"));
        assert!(src.contains("{\"k\": 2}"));

        // Clear body cleanly removes separator line too.
        let file = HttpFile::parse(&src);
        let src = http_file::edit_body(&src, &file, 1, "").apply_to(&src);
        let file = HttpFile::parse(&src);
        assert!(file.requests[1].body.is_empty());
        assert!(file.requests[1].body_span.is_none());
    }

    #[test]
    fn params_sync_preserves_template_vars_and_disabled_params() {
        let src = "GET {{base}}/search?q={{term}}&page=1\nAccept: application/json\n";
        let file = HttpFile::parse(src);
        let mut params = file.requests[0].params();
        assert_eq!(params.len(), 2);
        assert_eq!(params[0].name, "q");
        assert_eq!(params[0].value, "{{term}}");
        // Disable `page=1` and add `limit=10`.
        params[1].enabled = false;
        params.push(Field::new("limit", "10"));

        let edited = http_file::edit_params(src, &file, 0, &params).apply_to(src);
        assert!(edited.contains("GET {{base}}/search?q={{term}}&limit=10\n"));
        assert!(edited.contains("# &page=1\n"));
        assert!(edited.contains("Accept: application/json\n"));

        let reparsed = HttpFile::parse(&edited);
        let back = reparsed.requests[0].params();
        assert_eq!(back.len(), 3);
        assert!(back[0].enabled && back[0].value == "{{term}}");
        assert!(back[1].enabled && back[1].name == "limit");
        assert!(!back[2].enabled && back[2].name == "page" && back[2].value == "1");
    }

    #[test]
    fn request_at_offset_tracks_caret_in_source_mode() {
        let src = "@a = 1\n\n### One\nGET /one\n\n### Two\nPOST /two\n";
        let file = HttpFile::parse(src);
        assert_eq!(file.request_at_offset(0), Some(0));
        assert_eq!(file.request_at_offset(src.find("GET /one").unwrap()), Some(0));
        assert_eq!(file.request_at_offset(src.find("POST /two").unwrap()), Some(1));
    }

    #[test]
    fn auth_round_trips_bearer_and_basic_headers() {
        let src = "GET https://example.com\nAuthorization: Bearer my-secret\n";
        let file = HttpFile::parse(src);
        assert_eq!(
            Auth::from_headers(&file.requests[0].headers),
            Auth::Bearer("my-secret".into())
        );

        let basic = Auth::Basic {
            username: "ada".into(),
            password: "p@ss:word".into(),
        };
        let val = basic.to_header_value().unwrap();
        let src2 = http_file::upsert_header(src, &file, 0, "Authorization", &val).apply_to(src);
        let file2 = HttpFile::parse(&src2);
        assert_eq!(Auth::from_headers(&file2.requests[0].headers), basic);
    }

    #[test]
    fn body_kind_detection() {
        let f = HttpFile::parse("POST /x\nContent-Type: application/json; charset=utf-8\n\n{}");
        assert_eq!(BodyKind::detect(&f.requests[0].headers, &f.requests[0].body), BodyKind::Json);
        let f2 = HttpFile::parse("POST /x\n\n<root/>");
        assert_eq!(BodyKind::detect(&f2.requests[0].headers, &f2.requests[0].body), BodyKind::Xml);
    }

    #[test]
    fn environments_load_shared_and_private_with_override_precedence() {
        let dir = std::env::temp_dir().join(format!("bed_http_env_{}", std::process::id()));
        let sub = dir.join("api");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            dir.join("http-client.env.json"),
            r#"{"local": {"base": "http://localhost:3000", "token": "shared"}, "prod": {"base": "https://prod.example"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("http-client.private.env.json"),
            r#"{"local": {"token": "secret-private"}}"#,
        )
        .unwrap();

        let envs = Environments::load(Some(&sub), Some(&dir));
        assert_eq!(envs.names(), vec!["local", "prod"]);

        let file = HttpFile::parse("@base = http://fallback\nGET {{base}}/me\nAuthorization: Bearer {{token}}\n");
        let resolved = file.resolve(0, envs.variables(Some("local"))).unwrap();
        assert_eq!(resolved.url, "http://localhost:3000/me");
        assert_eq!(
            resolved.headers,
            vec![("Authorization".into(), "Bearer secret-private".into())]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_and_format_curl_commands() {
        let cmd = r#"
        $ curl -X POST 'https://api.example.com/users' \
          -H 'Content-Type: application/json' \
          -H "Authorization: Bearer tok123" \
          --data-raw '{"name":"ada"}'
        "#;
        let parsed = curl::parse_curl(cmd).unwrap();
        assert_eq!(parsed.method, Method::Post);
        assert_eq!(parsed.url, "https://api.example.com/users");
        assert_eq!(
            parsed.headers,
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("Authorization".into(), "Bearer tok123".into()),
            ]
        );
        assert_eq!(parsed.body, r#"{"name":"ada"}"#);

        // Plain URL is not parsed as curl.
        assert!(curl::parse_curl("https://example.com/users").is_none());

        // --json shorthand implies POST + json headers.
        let j = curl::parse_curl("curl --json '{\"ok\":true}' https://example.com/j").unwrap();
        assert_eq!(j.method, Method::Post);
        assert!(j.headers.iter().any(|(n, v)| n == "Content-Type" && v == "application/json"));

        // Export back to curl and re-parse.
        let req = crate::Request {
            method: Method::Patch,
            url: "https://example.com/items/1".into(),
            headers: vec![("X-Key".into(), "a'b".into())],
            body: br#"{"x":1}"#.to_vec(),
        };
        let exported = curl::to_curl(&req);
        let roundtrip = curl::parse_curl(&exported).unwrap();
        assert_eq!(roundtrip.method, Method::Patch);
        assert_eq!(roundtrip.url, "https://example.com/items/1");
        assert_eq!(roundtrip.headers, vec![("X-Key".into(), "a'b".into())]);
        assert_eq!(roundtrip.body, r#"{"x":1}"#);
    }
}

#[cfg(feature = "workbench")]
mod panel {
    use super::*;
    use crate::panel::tests::{TestIntent, intend, settle};
    use bedtime_code::CodePlugin;
    use bedtime_document::{MemorySource, TextBuffer};
    use bedtime_workbench::{
        BedtimeWorldExt, DocumentId, DocumentReference, OpenOptions, Target, ViewerId,
        WorkbenchCorePlugins,
    };
    use bevy::prelude::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((WorkbenchCorePlugins, CodePlugin, HttpClientPlugin));
        app.update();
        app
    }

    fn open_http(app: &mut App, content: &str) -> (Entity, DocumentId) {
        let world = app.world_mut();
        let layout = world.bedtime_mut().layouts_mut().create("Test").unwrap();
        let area = world.bedtime().layouts().destination_area(layout).unwrap();
        let source = MemorySource::new("test.http", TextBuffer::from(content));
        let panel = world
            .bedtime_mut()
            .open_document(
                source,
                OpenOptions {
                    target: Target::New,
                    place: Some(bedtime_workbench::Placement::In(area)),
                    viewer: Some(ViewerId::of::<HttpClientPanel>()),
                    ..default()
                },
            )
            .unwrap();
        let doc_id = world
            .get::<DocumentReference>(panel)
            .unwrap()
            .document();
        app.update();
        (panel, doc_id)
    }

    #[test]
    fn sending_shows_the_response_and_tracks_history() {
        let (address, received) = serve(vec![
            reply(
                "200 OK",
                &["Content-Type: application/json"],
                br#"{"b":1,"a":2}"#,
            ),
            reply(
                "201 Created",
                &["Content-Type: application/json"],
                br#"{"b":2}"#,
            ),
        ]);
        let mut app = app();
        let (panel, doc_id) = open_http(
            &mut app,
            &format!("@base = {address}\n\nGET {{{{base}}}}/items?q=a%20b\n"),
        );

        intend(&mut app, panel, TestIntent::Send(0));
        settle(&mut app);

        assert_eq!(
            received.recv().unwrap().request_line(),
            "GET /items?q=a%20b HTTP/1.1"
        );
        let exchanges = app.world().resource::<Exchanges>();
        let Some(Exchange::Done(Ok(got))) = exchanges.latest(doc_id, 0) else {
            panic!("no response");
        };
        assert_eq!(got.response.status, 200);
        assert_eq!(got.text.as_ref().unwrap().text, r#"{"b":1,"a":2}"#);
        assert_eq!(
            got.pretty.as_ref().unwrap().text,
            "{\n  \"b\": 1,\n  \"a\": 2\n}"
        );
        let Some(tree) = &got.tree else {
            panic!("no tree");
        };
        let keys: Vec<_> = match &**tree {
            bedtime_ui::data::Value::Table(entries) => {
                entries.iter().map(|(k, _)| k.as_str()).collect()
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(keys, ["b", "a"]);

        // Sending again pushes into response history.
        intend(&mut app, panel, TestIntent::Send(0));
        settle(&mut app);
        let slot = app.world().resource::<Exchanges>().entry(doc_id, 0).unwrap();
        assert_eq!(slot.history.len(), 2);
        assert_eq!(slot.history[0].result.as_ref().unwrap().response.status, 201);
        assert_eq!(slot.history[1].result.as_ref().unwrap().response.status, 200);
    }

    #[test]
    fn latin_1_html_shows_as_text_not_binary() {
        let (address, _received) = serve(vec![reply(
            "200 OK",
            &["Content-Type: text/html; charset=ISO-8859-1"],
            b"<p>Fran\xe7ais</p>",
        )]);
        let mut app = app();
        let (panel, doc_id) = open_http(&mut app, &format!("GET {address}\n"));
        intend(&mut app, panel, TestIntent::Send(0));
        settle(&mut app);
        let exchanges = app.world().resource::<Exchanges>();
        let Some(Exchange::Done(Ok(got))) = exchanges.latest(doc_id, 0) else {
            panic!("no response");
        };
        assert_eq!(got.text.as_ref().unwrap().text, "<p>Français</p>");
        assert_eq!(
            got.content.kind,
            crate::content::Kind::Text {
                language: Some("html")
            }
        );
        assert_eq!(got.content.charset, Some("windows-1252"));
        assert!(got.pretty.is_none());
        assert!(got.tree.is_none());
    }

    #[test]
    fn an_image_body_is_decoded_on_the_request_thread() {
        const PNG: &[u8] = b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x02\x00\x00\x00\x03\x08\x06\x00\x00\x00\xb9\xea\xde\x81\x00\x00\x00\x11\x49\x44\x41\x54\x78\x9c\x63\xf8\xcf\xc0\xf0\x1f\x84\x19\x30\x18\x00\xa1\x79\x0b\xf5\x4d\xc4\x9a\x07\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82";
        let (address, _received) = serve(vec![reply("200 OK", &["Content-Type: image/png"], PNG)]);
        let mut app = app();
        let (panel, doc_id) = open_http(&mut app, &format!("GET {address}\n"));
        intend(&mut app, panel, TestIntent::Send(0));
        settle(&mut app);
        let exchanges = app.world().resource::<Exchanges>();
        let Some(Exchange::Done(Ok(got))) = exchanges.latest(doc_id, 0) else {
            panic!("no response");
        };
        assert_eq!(got.content.kind, crate::content::Kind::Image);
        assert!(got.text.is_none());
        let Some(Ok(picture)) = &got.image else {
            panic!("not decoded");
        };
        assert_eq!(picture.size, [2, 3]);
        assert_eq!(&picture.frames[0].rgba[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn an_unknown_variable_fails_without_sending() {
        let mut app = app();
        let (panel, doc_id) = open_http(&mut app, "GET {{nowhere}}/x\n");
        intend(&mut app, panel, TestIntent::Send(0));
        settle(&mut app);
        let exchanges = app.world().resource::<Exchanges>();
        assert!(matches!(
            exchanges.latest(doc_id, 0),
            Some(Exchange::Done(Err(Error::Invalid(why)))) if why == "Unknown variable {{nowhere}}"
        ));
    }

    #[test]
    fn cancelling_or_closing_the_panel_stops_a_request() {
        let mut app = app();
        let (panel, doc_id) = open_http(&mut app, &format!("GET {}\n", stall()));
        intend(&mut app, panel, TestIntent::Send(0));
        app.update();
        intend(&mut app, panel, TestIntent::Cancel(0));
        app.update();
        assert!(matches!(
            app.world().resource::<Exchanges>().latest(doc_id, 0),
            Some(Exchange::Done(Err(Error::Cancelled)))
        ));

        let (panel2, doc_id2) = open_http(&mut app, &format!("GET {}\n", stall()));
        intend(&mut app, panel2, TestIntent::Send(0));
        app.update();
        app.world_mut().despawn(panel2);
        settle(&mut app);
        assert!(matches!(
            app.world().resource::<Exchanges>().latest(doc_id2, 0),
            Some(Exchange::Done(Err(Error::Cancelled)))
        ));
    }

    #[test]
    fn new_duplicate_and_delete_edit_the_http_text_and_undo_cleanly() {
        let mut app = app();
        let (panel, doc_id) = open_http(&mut app, "### First\nGET https://example.com/a\n");
        let read_file = |app: &App| {
            let handle = app
                .world()
                .bedtime()
                .cast_document::<TextBuffer>(doc_id)
                .unwrap();
            let text = app
                .world()
                .bedtime()
                .read_document(handle)
                .unwrap()
                .to_string();
            crate::http_file::HttpFile::parse(&text)
        };

        intend(&mut app, panel, TestIntent::NewRequest);
        app.update();
        assert_eq!(read_file(&app).requests.len(), 2);
        assert_eq!(app.world().get::<HttpClientPanel>(panel).unwrap().selected, 1);

        intend(&mut app, panel, TestIntent::Duplicate(0));
        app.update();
        assert_eq!(read_file(&app).requests.len(), 3);
        assert_eq!(read_file(&app).requests[1].name, "First copy");

        intend(&mut app, panel, TestIntent::Delete(1));
        app.update();
        assert_eq!(read_file(&app).requests.len(), 2);

        // Undo restores the duplicated block on the shared TextBuffer.
        app.world_mut()
            .bedtime_mut()
            .undo_document(doc_id)
            .unwrap();
        assert_eq!(read_file(&app).requests.len(), 3);
        assert_eq!(read_file(&app).requests[1].name, "First copy");

        // Redo removes it again.
        app.world_mut()
            .bedtime_mut()
            .redo_document(doc_id)
            .unwrap();
        assert_eq!(read_file(&app).requests.len(), 2);

        // DocumentReference stays attached.
        assert_eq!(
            app.world()
                .get::<DocumentReference>(panel)
                .unwrap()
                .document(),
            doc_id
        );
    }
}
