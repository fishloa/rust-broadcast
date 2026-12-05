use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

#[doc = "Test-only item."]
pub async fn exchange(addr: SocketAddr, request: &str, deadline: Duration) -> String {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(deadline, s.read_to_end(&mut buf)).await;
    String::from_utf8_lossy(&buf).into_owned()
}

#[cfg(all(any(feature = "whip", feature = "whep"), feature = "test-hooks"))]
#[doc = "Test-only item."]
pub const EXCHANGE_DEADLINE: Duration = Duration::from_secs(5);

#[cfg(all(any(feature = "whip", feature = "whep"), feature = "test-hooks"))]
#[doc = "Test-only item."]
pub struct Resp {
    #[doc = "Test-only item."]
    pub status: u16,
    #[cfg(test)]
    #[doc = "Test-only item."]
    pub headers: Vec<(String, String)>,
    #[doc = "Test-only item."]
    pub body: String,
}

#[cfg(test)]
impl Resp {
    #[doc = "Test-only item."]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

#[cfg(all(any(feature = "whip", feature = "whep"), feature = "test-hooks"))]
#[doc = "Test-only item."]
pub async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Resp {
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    let text = exchange(addr, &req, EXCHANGE_DEADLINE).await;
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or_else(|| panic!("no status line in {text:?}"));
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Resp {
        status,
        headers,
        body: body.to_string(),
    }
}
