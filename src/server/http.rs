//! A small web server: one request, one answer.

use super::*;

const MAX_BODY_BYTES: usize = 42 * 1024 * 1024; // a 30 MB file as base64

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(if b[i] == b'+' { b' ' } else { b[i] }));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The value of `k` in an address's query; empty without one.
pub(super) fn query(query: &str, k: &str) -> String {
    query.split('&').filter_map(|part| part.split_once('=')).find(|(key, _)| url_decode(key) == k).map_or(String::new(), |(_, v)| url_decode(v))
}

pub struct Reply {
    pub code: u16,
    pub ctype: &'static str,
    pub body: Vec<u8>,
}

pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub origin: Option<&'a str>,
    pub host: Option<&'a str>,
    /// Which site's page asks, as the browser says it.
    pub site: Option<&'a str>,
    pub body: &'a [u8],
}

pub fn json_reply(code: u16, v: &Value) -> Reply {
    Reply { code, ctype: "application/json", body: v.to_string().into_bytes() }
}

pub fn answer(r: Result<Value>) -> Reply {
    match r {
        Ok(v) => json_reply(200, &v),
        Err(e) => json_reply(400, &json!({"error": e.to_string()})),
    }
}

/// A POST's JSON body, unless it comes from another website's page.
pub fn check_post(origin: Option<&str>, body: &[u8]) -> std::result::Result<Value, Reply> {
    let port = p().port;
    if origin.is_some_and(|o| o != format!("http://127.0.0.1:{port}") && o != format!("http://localhost:{port}")) {
        return Err(json_reply(403, &json!({"error": "forbidden"})));
    }
    serde_json::from_slice(body).map_err(|e| answer(Err(e.into())))
}

/// Answers one request with what `route` says.
pub fn handle(mut s: TcpStream, route: fn(&Request) -> Reply) -> std::io::Result<()> {
    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    let _ = s.set_write_timeout(Some(std::time::Duration::from_secs(30)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > 1 << 20 {
            return Ok(());
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or("/"));
    let headers: Vec<(&str, &str)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim(), v.trim())).collect();
    let header = |name: &str| headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1);
    let length = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0usize);
    let reply = if length > MAX_BODY_BYTES {
        json_reply(413, &json!({"error": "that is too big"}))
    } else {
        let mut body = buf[head_end..].to_vec();
        while body.len() < length {
            let n = s.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(length);
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        route(&Request { method, path, query, origin: header("origin"), host: header("host"), site: header("sec-fetch-site"), body: &body })
    };
    let reason = match reply.code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        413 => "Payload Too Large",
        _ => "Not Found",
    };
    let headers = format!(
        "HTTP/1.0 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n",
        reply.code,
        reply.ctype,
        reply.body.len()
    );
    s.write_all(headers.as_bytes())?;
    s.write_all(&reply.body)?;
    s.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_in_an_address() {
        assert_eq!(query("name=My+Skin%20%C3%A9&keys=7", "name"), "My Skin é");
        assert_eq!(query("name=100%&keys=7", "name"), "100%");
        assert_eq!((query("name=&keys=7", "name"), query("keys=7", "name")), (String::new(), String::new()));
    }
}
