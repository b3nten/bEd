# bedtime-http-client

Compose HTTP requests in standard `.http` / `.rest` files, send them, and read
the responses: the engine, lossless `.http` parser/editor, `curl` import/export,
`http-client.env.json` environments, and (feature `workbench`, on by default)
the HTTP client document viewer.

```rust,ignore
app.add_plugins(HttpClientPlugin);
```

Or the engine alone:

```rust,ignore
use bedtime_http_client::{Method, Options, Request, send};

let request = Request {
    method: Method::Post,
    url: "localhost:3000/users".into(), // http:// is assumed
    headers: vec![("Content-Type".into(), "application/json".into())],
    body: br#"{"name":"bed"}"#.to_vec(),
};
let response = send(&request, &Options::default(), || cancelled())?;
println!("{} {:?} in {:?}", response.status, response.reason, response.elapsed);
```

## The engine

`send` blocks, but the exchange runs on its own thread: the caller polls
`cancelled` and returns `Error::Cancelled` as soon as it's true, so a stalled
server never holds up a cancel or a quit. Any method may carry a body; an
empty body sends none. Every status is a `Response`; `Error` is for requests
that couldn't be made (`Invalid`), didn't finish in time (`TimedOut`), or
failed on the way (`Failed`).

`Options` sets one timeout for the whole exchange (30 s), a cap on the body
(16 MB; longer bodies are cut short and marked `truncated`), and whether to
follow redirects (up to 10; otherwise the redirect is the response).

TLS is rustls with Mozilla's roots (`webpki-roots`), so certificates trusted
only by the system keychain (a local development CA) aren't trusted yet.

## `.http` files and environments (`http_file`)

Requests live in plain-text `.http` / `.rest` files—committable, readable by
humans and agents, and editable in both Visual mode and the code editor:

```http
@base = http://localhost:3000

### List users
GET {{base}}/users?limit=20
Accept: application/json
# X-Debug: 1

### Create user
POST {{base}}/users
Content-Type: application/json

{"name": "ada"}
```

- Every parsed block, `@var = value`, header, and body keeps its UTF-8 byte
  span, so Visual edits splice directly into the shared `TextBuffer` without
  clobbering comments or other requests.
- Unchecking a header comments it out (`# Header: value`); unchecking a query
  param stores it as a commented `# &key=val` continuation line.
- `http-client.env.json` (committed) and `http-client.private.env.json`
  (gitignored) are discovered walking up from the `.http` file to workspace
  `Root`, with precedence `private env > shared env > file @var`.
- `curl::parse_curl` and `curl::to_curl` support pasting `curl` commands right
  into the URL bar and exporting any request back as `curl`.

## Reading a body

`content::decode(content_type, body)` says what a body is and reads it:

- **Text** for `text/*`, JSON, XML, JavaScript, YAML, TOML, forms and the
  like (`+json`, `+xml` and `+yaml` types too), with the language to colour it
  as. **Image** for `image/*`. Other types are **binary**.
- Without a type, or with `application/octet-stream`, the body decides: an
  image's signature, a BOM, NUL bytes (binary) or valid UTF-8 (text, JSON or
  HTML by how it starts).
- Text is decoded from its charset: a BOM, else the header's `charset`, else
  what an HTML `<meta>` or the `<?xml?>` declaration says, else UTF-8
  (`encoding_rs`, so `ISO-8859-1` reads as `windows-1252`, as in browsers).

`pretty_json` indents a JSON body two spaces a level, re-indenting the text
rather than parsing and printing it, so keys keep their order and numbers
their digits.

## The panel (feature `workbench`)

`HttpClientPanel` is the default viewer for `.http` and `.rest` files
(`TextBuffer`), while `EditorPanel` stays available via *Open With* / *Open to
the Side*. `File ▸ New HTTP Request` and `View ▸ HTTP Client` open an untitled
`.http` scratchpad ready to type into immediately.

- **Responsive split**: side-by-side (Request | Response) when wide, stacked
  when narrow, with a draggable divider.
- **Visual mode** (default): anchored Method / URL / Env / Send bar, compact
  `Body`, `Params`, `Headers`, and `Auth` tabs, a collapsible multi-request
  rail that stays hidden for 1-request files, a Variables & Environments
  popover, and floating `Visual | Source` and body format (`JSON`, `Format`)
  controls.
- **Source mode**: embeds the real `bedtime-code` editor (`draw_editor`) over
  the same `TextBuffer`—move the caret into any `###` block and press
  Cmd/Ctrl+Enter (or click the floating `Send` pill) to run it live against
  the Response pane beside it.
- **Response pane**: full-bleed `CodeView`, `DataTree`, `ImageView`, or
  `HexViewer` with a pinned floating status/tab/history pill and a top-right
  floating toolbar (`JSON | Raw | Tree`, `Wrap`, `Copy`, `Save`).

Requests run on `ManagedWork` tasks owned by the panel, so closing it or
quitting cancels them. Per-request response history (up to 10 responses) is
kept in memory.

Tests run against a local server; `cargo test -p bedtime-http-client --
--ignored` also checks HTTPS against example.com. `tests/automation/http_client.py`
drives the panel in bEd.
