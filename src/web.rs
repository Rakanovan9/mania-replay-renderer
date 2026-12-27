//! The addresses this program answers.

use crate::osu;
use crate::server::{self, answer, json_reply, Reply, Request};
use serde_json::json;
use std::path::PathBuf;
use std::sync::OnceLock;

const PAGE: &str = include_str!("page.html");
const SETUP: &str = include_str!("setup.html");

/// cache/ and the port.
static HERE: OnceLock<(PathBuf, u16)> = OnceLock::new();

pub fn set(cache: PathBuf, port: u16) {
    let _ = HERE.set((cache, port));
}

fn file(ctype: &'static str, body: Vec<u8>) -> Reply {
    Reply { code: 200, ctype, body }
}

fn not_found() -> Reply {
    json_reply(404, &json!({"error": "not found"}))
}

/// Only addressed as this computer: a website can't reach the program through a name of its own.
fn local(host: Option<&str>, port: u16) -> bool {
    host.is_some_and(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"))
}

pub fn route(r: &Request) -> Reply {
    let Some((cache, port)) = HERE.get() else { return not_found() };
    // nor may its page load anything from here
    if !local(r.host, *port) || matches!(r.site, Some("cross-site" | "same-site")) {
        return json_reply(403, &json!({"error": "forbidden"}));
    }
    match (r.method, r.path) {
        ("GET", "/") => {
            let html = if osu::found() { PAGE } else { SETUP };
            file("text/html; charset=utf-8", html.into())
        }
        ("GET", "/api/replays") => answer(server::list_replays()),
        ("GET", "/api/skins") => answer(server::skin_list(r.query)),
        ("GET", "/api/skin_picture") => server::skin_picture_reply(r.query),
        ("GET", "/api/job") => json_reply(200, &server::job_info()),
        ("GET", p) if p.strip_prefix("/previews/") == Some(server::STILL) => {
            std::fs::read(cache.join("previews").join(server::STILL)).map_or_else(|_| not_found(), |b| file("image/png", b))
        }
        ("POST", path) => {
            let body = match server::check_post(r.origin, r.body) {
                Ok(v) => v,
                Err(reply) => return reply,
            };
            answer(match path {
                "/api/gameplay/info" => server::info(&body),
                "/api/gameplay/preview" => server::preview(&body),
                "/api/gameplay/make" => server::make(&body),
                "/api/replay/add" => server::add_replay(&body),
                "/api/cancel" => Ok(server::cancel()),
                "/api/reveal" => server::reveal(&body),
                "/api/play" => server::play(&body),
                "/api/osu" => osu::choose(cache, body["folder"].as_str().unwrap_or("")).map(|_| json!({"ok": true})),
                _ => return not_found(),
            })
        }
        _ => not_found(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_computers_address_is_answered() {
        assert!(local(Some("127.0.0.1:8770"), 8770) && local(Some("localhost:8770"), 8770));
        for wrong in [None, Some("example.com:8770"), Some("127.0.0.1:8771"), Some("127.0.0.1")] {
            assert!(!local(wrong, 8770), "{wrong:?}");
        }
    }
}
