//! Сетевой мониторинг: GET /status отдаёт JSON с состоянием терминала.
//! Только чтение; ни цен, ни адресов, ни паролей в ответе нет.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub static SNAPSHOT: Mutex<String> = Mutex::new(String::new());
static GEN: AtomicU64 = AtomicU64::new(0);

pub fn stop() { GEN.fetch_add(1, Ordering::SeqCst); }

pub fn start(rt: &tokio::runtime::Handle, port: u16, on_error: impl Fn(String) + Send + 'static) {
    let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    rt.spawn(async move {
        let l = match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
            Ok(l) => l,
            Err(e) => return on_error(e.to_string()),
        };
        loop {
            let acc = tokio::time::timeout(std::time::Duration::from_secs(1), l.accept()).await;
            if GEN.load(Ordering::SeqCst) != gen { return }
            let Ok(Ok((mut s, _))) = acc else { continue };
            tokio::spawn(async move {
                let mut b = [0u8; 1024];
                let n = tokio::time::timeout(std::time::Duration::from_secs(3), s.read(&mut b)).await.ok().and_then(|r| r.ok()).unwrap_or(0);
                let req = String::from_utf8_lossy(&b[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("");
                let (code, body) = if req.starts_with("GET ") && (path == "/status" || path.starts_with("/status?")) {
                    ("200 OK", SNAPSHOT.lock().map(|s| if s.is_empty() { "{}".into() } else { s.clone() }).unwrap_or_default())
                } else { ("404 Not Found", "{\"error\":\"not found\"}".to_string()) };
                let r = format!("HTTP/1.1 {code}\r\nContent-Type: application/json; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = s.write_all(r.as_bytes()).await;
            });
        }
    });
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn serves_status() {
        *super::SNAPSHOT.lock().unwrap() = "{\"ok\":1}".into();
        super::start(&tokio::runtime::Handle::current(), 39311, |_| {});
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let mut s = tokio::net::TcpStream::connect("127.0.0.1:39311").await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        s.write_all(b"GET /status HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 200") && out.ends_with("{\"ok\":1}"), "{out}");
        super::stop();
    }
}
