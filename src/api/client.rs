//! HTTP-клиент: POST {адрес}/{база}/hs/api/prod, Basic-авторизация, тело {"barcode": …} или {"code": …}.
use super::models::*;
use crate::ui::ServerCfg;
use serde_json::json;
use std::time::Duration;

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    url: Result<reqwest::Url, ApiError>,
    login: String,
    password: String,
    lookup: i32,
    upc: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Barcode,
    Code,
}

/// Собирает адрес сервиса. Допускаются «192.168.1.5», «192.168.1.5:8080», «http://…», «https://…/».
pub fn build_url(c: &ServerCfg) -> Result<reqwest::Url, ApiError> {
    let s = c.server.trim().trim_end_matches('/');
    let base = c.base.trim().trim_matches('/');
    if s.is_empty() || base.is_empty() || c.login.trim().is_empty() {
        return Err(ApiError::NotConfigured);
    }
    let low = s.to_lowercase();
    let full = if low.starts_with("http://") || low.starts_with("https://") { s.to_string() }
        else if s.contains("://") { return Err(ApiError::BadUrl) }
        else { format!("{}://{s}", if c.https { "https" } else { "http" }) };
    let url = reqwest::Url::parse(&format!("{full}/{base}/hs/api/prod")).map_err(|_| ApiError::BadUrl)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) || !url.username().is_empty() {
        return Err(ApiError::BadUrl);
    }
    Ok(url)
}

fn map_err(e: reqwest::Error) -> ApiError {
    let mut chain = e.to_string();
    let mut src = std::error::Error::source(&e);
    while let Some(s) = src {
        chain.push_str(&format!(" | {s}"));
        src = s.source();
    }
    let low = chain.to_lowercase();
    if e.is_timeout() { ApiError::Timeout }
    else if low.contains("certificate") || low.contains("ssl") || low.contains("schannel") || low.contains("tls") { ApiError::Tls }
    else if e.is_connect() || e.is_request() { ApiError::Unreachable }
    else { ApiError::BadResponse(e.without_url().to_string()) }
}

impl Client {
    pub fn new(c: &ServerCfg, password: String) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(c.timeout_s.min(5) as u64))
            .timeout(Duration::from_secs(c.timeout_s as u64))
            .pool_idle_timeout(Duration::from_secs(60))
            .tcp_keepalive(Duration::from_secs(30))
            .tls_danger_accept_invalid_certs(c.insecure_tls)
            .user_agent(concat!("SmartPriceDisplay/", env!("CARGO_PKG_VERSION")))
            .build().expect("HTTP-клиент");
        Client { http, url: build_url(c), login: c.login.trim().to_string(), password, lookup: c.lookup, upc: c.upc_variants }
    }

    pub fn url(&self) -> Result<&reqwest::Url, ApiError> {
        self.url.as_ref().map_err(|e| e.clone())
    }

    async fn once(&self, key: Key, value: &str) -> Result<Product, ApiError> {
        let body = match key {
            Key::Barcode => json!({ "barcode": value }),
            Key::Code => json!({ "code": value }),
        };
        let r = self.http.post(self.url()?.clone()).basic_auth(&self.login, Some(&self.password)).json(&body)
            .send().await.map_err(map_err)?;
        let status = r.status();
        let text = r.text().await.map_err(map_err)?;
        if status.is_success() {
            return parse_response(&text);
        }
        match status.as_u16() {
            401 | 403 => Err(ApiError::Auth),
            // 404 с телом в формате сервиса — «товар не найден», иначе сервис не опубликован.
            404 => match parse_response(&text) {
                Err(e @ ApiError::NotFound(_)) => Err(e),
                _ => Err(ApiError::NotPublished),
            },
            c => Err(ApiError::Http(c)),
        }
    }

    /// Запрос с одним быстрым повтором при обрыве связи.
    async fn request(&self, key: Key, value: &str) -> Result<Product, ApiError> {
        match self.once(key, value).await {
            Err(ApiError::Unreachable) => {
                tokio::time::sleep(Duration::from_millis(300)).await;
                self.once(key, value).await
            }
            r => r,
        }
    }

    /// Поиск товара. manual — код введён вручную: короткие значения сначала ищутся как внутренний код.
    pub async fn find(&self, value: &str, manual: bool) -> Result<Product, ApiError> {
        let mut plan: Vec<(Key, String)> = vec![];
        let digits = value.bytes().all(|b| b.is_ascii_digit());
        let mut barcodes = vec![value.to_string()];
        if self.upc && digits {
            // UPC-A и EAN-13 с ведущим нулём — один и тот же код; сканеры передают его по-разному.
            if value.len() == 12 { barcodes.push(format!("0{value}")); }
            if value.len() == 13 && value.starts_with('0') { barcodes.push(value[1..].to_string()); }
        }
        if self.lookup != 2 { plan.extend(barcodes.into_iter().map(|b| (Key::Barcode, b))); }
        if self.lookup != 1 {
            let c = (Key::Code, value.to_string());
            if manual && value.len() < 8 { plan.insert(0, c) } else { plan.push(c) }
        }
        let mut last = ApiError::NotFound(String::new());
        for (k, v) in plan {
            match self.request(k, &v).await {
                Err(ApiError::NotFound(m)) => {
                    if last == ApiError::NotFound(String::new()) { last = ApiError::NotFound(m) }
                }
                r => return r,
            }
        }
        Err(last)
    }

    pub async fn find_code(&self, code: &str) -> Result<Product, ApiError> {
        self.request(Key::Code, code).await
    }

    #[cfg_attr(not(test), allow(dead_code))]
    /// Проверка соединения реальным запросом. «Товар не найден» — тоже успех: связь и авторизация работают.
    pub async fn test(&self, sample: &str) -> Result<Option<Product>, ApiError> {
        let v = if sample.trim().is_empty() { "0000000000000" } else { sample.trim() };
        match self.find(v, false).await {
            Ok(p) => Ok(Some(p)),
            Err(ApiError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Пошаговая диагностика. После каждого шага вызывает report со всеми шагами:
    /// (название, состояние 0 ожидает · 1 идёт · 2 успешно · 3 внимание · 4 ошибка, пояснение).
    pub async fn diagnose(&self, sample: &str, mut report: impl FnMut(Vec<(String, i32, String)>)) -> Option<Product> {
        let names = ["Адрес", "Сеть", "HTTP-сервис 1С", "Авторизация", "Данные о товаре"];
        let mut st: Vec<(String, i32, String)> = names.iter().map(|n| (n.to_string(), 0, String::new())).collect();
        macro_rules! set { ($i:expr, $s:expr, $d:expr) => {{ st[$i].1 = $s; st[$i].2 = $d.to_string(); if $i + 1 < st.len() && $s == 2 { st[$i + 1].1 = 1 } report(st.clone()); }} }
        st[0].1 = 1;
        report(st.clone());
        let url = match self.url() {
            Ok(u) => u.clone(),
            Err(e) => { set!(0, 4, e.admin_text()); return None }
        };
        set!(0, 2, url.as_str());
        let (Some(h), Some(port)) = (url.host_str(), url.port_or_known_default()) else { set!(1, 4, "в адресе нет имени сервера"); return None };
        let t = std::time::Instant::now();
        match tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect((h.trim_matches(['[', ']']).to_string(), port))).await {
            Ok(Ok(_)) => set!(1, 2, format!("{h}:{port} отвечает, {} мс", t.elapsed().as_millis())),
            Ok(Err(e)) => { set!(1, 4, format!("{h}:{port} не принимает соединения: {e}")); return None }
            Err(_) => { set!(1, 4, format!("{h}:{port} не ответил за 5 с — проверьте IP, сеть и брандмауэр")); return None }
        }
        let code = if sample.is_empty() { "0000000000000" } else { sample };
        let t = std::time::Instant::now();
        let r = self.find(code, false).await;
        let ms = t.elapsed().as_millis();
        match &r {
            Err(ApiError::NotPublished) => { set!(2, 4, "HTTP 404: проверьте имя базы и публикацию HTTP-сервиса api/prod"); return None }
            Err(ApiError::Http(c)) => { set!(2, 4, format!("сервер вернул HTTP {c}")); return None }
            Err(ApiError::Timeout) => { set!(2, 4, "сервис не ответил вовремя: увеличьте время ожидания или проверьте нагрузку 1С"); return None }
            Err(ApiError::Tls) => { set!(2, 4, "сертификат HTTPS не принят"); return None }
            Err(ApiError::Unreachable) => { set!(2, 4, "соединение оборвалось"); return None }
            _ => set!(2, 2, format!("отвечает за {ms} мс")),
        }
        if r == Err(ApiError::Auth) { set!(3, 4, "логин или пароль не подходят (HTTP 401)"); return None }
        set!(3, 2, "вход выполнен");
        match r {
            Ok(p) => { set!(4, 2, format!("«{}»: категорий цен {}, магазинов {}", p.name, p.prices.len(), p.remains.len())); Some(p) }
            Err(ApiError::NotFound(_)) if sample.is_empty() => { set!(4, 3, "сервис работает. Укажите штрихкод товара, чтобы увидеть его цены"); None }
            Err(ApiError::NotFound(m)) => { set!(4, 3, if m.is_empty() { format!("товар «{sample}» не найден") } else { m }); None }
            Err(e) => { set!(4, 4, e.admin_text()); None }
        }
    }

    /// Лёгкая проверка доступности: только TCP-соединение, без запроса к 1С (не занимает лицензию).
    pub async fn ping(&self) -> bool {
        let Ok(u) = self.url() else { return false };
        let (Some(h), Some(p)) = (u.host_str(), u.port_or_known_default()) else { return false };
        let addr = (h.trim_matches(['[', ']']).to_string(), p);
        matches!(tokio::time::timeout(Duration::from_secs(4), tokio::net::TcpStream::connect(addr)).await, Ok(Ok(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn cfg(server: &str) -> ServerCfg {
        let mut c = Settings::default().cfg.server;
        c.server = server.into();
        c.base = "/new/".into();
        c.login = "Оператор".into();
        c.timeout_s = 2;
        c
    }

    #[test]
    fn urls() {
        let u = |s: &str| build_url(&cfg(s)).map(|u| u.to_string());
        assert_eq!(u("192.168.1.5"), Ok("http://192.168.1.5/new/hs/api/prod".into()));
        assert_eq!(u(" 192.168.1.5:8080/ "), Ok("http://192.168.1.5:8080/new/hs/api/prod".into()));
        assert_eq!(u("https://srv.local/"), Ok("https://srv.local/new/hs/api/prod".into()));
        assert_eq!(u(""), Err(ApiError::NotConfigured));
        assert_eq!(u("192.168.1.5:99999"), Err(ApiError::BadUrl));
        assert_eq!(u("ftp://x"), Err(ApiError::BadUrl));
        let mut c = cfg("srv");
        c.https = true;
        assert_eq!(build_url(&c).unwrap().scheme(), "https");
    }

    /// Мини-сервер: отвечает функцией от (заголовки, тело).
    async fn serve(f: fn(&str, &str) -> (u16, String)) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![];
                    loop {
                        let mut b = [0u8; 4096];
                        let n = s.read(&mut b).await.unwrap_or(0);
                        if n == 0 { return }
                        buf.extend_from_slice(&b[..n]);
                        let t = String::from_utf8_lossy(&buf).to_string();
                        let Some((h, body)) = t.split_once("\r\n\r\n") else { continue };
                        let len: usize = h.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length: ").and_then(|x| x.trim().parse().ok())).unwrap_or(0);
                        if body.len() < len { continue }
                        let (code, out) = f(h, body);
                        let _ = s.write_all(format!("HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len()).as_bytes()).await;
                        return;
                    }
                });
            }
        });
        a
    }

    #[tokio::test]
    async fn protocol_matches_server() {
        let a = serve(|h, b| {
            assert!(h.starts_with("POST /new/hs/api/prod HTTP/1.1"), "{h}");
            // «Оператор:тайна» в UTF-8 → Base64
            let want = { use base64::Engine; base64::engine::general_purpose::STANDARD.encode("Оператор:тайна") };
            if !h.contains(&format!("Basic {want}")) { return (401, String::new()) }
            assert!(h.to_lowercase().contains("content-type: application/json"));
            match b {
                r#"{"barcode":"4780001"}"# => (200, r#"{"result":{"name":"Хлеб","prices":[{"price_name":"A","price":5000}]}}"#.into()),
                r#"{"code":"77"}"# => (200, r#"{"result":{"name":"По коду","prices":[]}}"#.into()),
                r#"{"barcode":"0123456789012"}"# => (200, r#"{"result":{"name":"UPC","prices":[]}}"#.into()),
                _ => (200, r#"{"message":"Не найден","result":null}"#.into()),
            }
        }).await;
        let c = Client::new(&cfg(&a), "тайна".into());
        assert_eq!(c.find("4780001", false).await.unwrap().prices[0].price, 5000.0);
        assert_eq!(c.find("77", false).await.unwrap().name, "По коду");
        assert_eq!(c.find("123456789012", false).await.unwrap().name, "UPC");
        assert_eq!(c.find("555", false).await, Err(ApiError::NotFound("Не найден".into())));
        assert_eq!(c.test("").await, Ok(None));
        assert!(c.ping().await);
        let mut last = vec![];
        let p = c.diagnose("4780001", |s| last = s).await;
        assert_eq!(p.unwrap().name, "Хлеб");
        assert!(last.iter().all(|x| x.1 == 2), "{last:?}");
        assert_eq!(Client::new(&cfg(&a), "нет".into()).test("").await, Err(ApiError::Auth));
    }

    #[tokio::test]
    async fn errors() {
        let a = serve(|_, _| (404, "<h1>404</h1>".into())).await;
        assert_eq!(Client::new(&cfg(&a), "".into()).test("").await, Err(ApiError::NotPublished));
        let mut last = vec![];
        Client::new(&cfg(&a), "".into()).diagnose("", |s| last = s).await;
        assert_eq!(last.iter().map(|x| x.1).collect::<Vec<_>>(), [2, 2, 4, 0, 0]);
        let a = serve(|_, _| (500, "".into())).await;
        assert_eq!(Client::new(&cfg(&a), "".into()).test("").await, Err(ApiError::Http(500)));
        // Windows повторяет попытку соединения с закрытым портом ~2 с, поэтому там это может быть и таймаут.
        let r = Client::new(&cfg("127.0.0.1:1"), "".into()).test("").await;
        assert!(matches!(r, Err(ApiError::Unreachable | ApiError::Timeout)), "{r:?}");
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        assert_eq!(Client::new(&cfg(&l.local_addr().unwrap().to_string()), "".into()).test("").await, Err(ApiError::Timeout));
    }
}
