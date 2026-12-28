//! An HTTP client for `.http` / `.rest` files.
//!
//! `send` makes one request and reads its response on the calling thread, with
//! cooperative cancellation. `http_file` parses `.http` files losslessly with
//! UTF-8 byte spans, edits them in place, and loads `http-client.env.json`
//! environments. `curl` parses pasted `curl` commands and exports requests as
//! `curl`. With the `workbench` feature, `HttpClientPanel` is the default
//! viewer for `.http` / `.rest` documents, with Visual mode and live Source
//! editing via `bedtime-code`.
mod collection;
pub mod content;
pub mod curl;
mod engine;
pub mod http_file;
mod json;
#[cfg(feature = "workbench")]
mod panel;

pub use collection::*;
pub use engine::*;
pub use json::pretty as pretty_json;
#[cfg(feature = "workbench")]
pub use panel::{
    ClientMode, EXTENSIONS, Exchange, ExchangeEntry, ExchangeKey, Exchanges, HTTP,
    HttpClientPanel, HttpClientPlugin, HttpClientSystems, HttpClientView, NewHttpRequest,
    Received, RequestExchanges, Shown, ToggleHttpSource,
};

#[cfg(test)]
mod tests;
