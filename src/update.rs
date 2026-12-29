//! Обновление через GitHub.
//! 1) Манифест update.json в репозитории (raw.githubusercontent.com) — основной источник, без лимитов API.
//! 2) GitHub Releases (/releases/latest) — запасной, если манифест недоступен.
//! Файл скачивается во временную папку и проверяется по SHA-256; без совпадения ничего не устанавливается.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const REPO: &str = "zyrvane/SmartPriceDisplay";
pub const MANIFEST: &str = "https://raw.githubusercontent.com/zyrvane/SmartPriceDisplay/main/update.json";

#[derive(Clone, Debug, PartialEq)]
pub struct Info { pub version: String, pub notes: String, pub url: String, pub sha256: String, pub size: u64 }

pub fn parse_ver(s: &str) -> Vec<u32> {
    s.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).take(3).map(|x| x.parse().unwrap_or(0)).collect()
}
pub fn newer(remote: &str, local: &str) -> bool { parse_ver(remote) > parse_ver(local) }

/// Портативная версия: рядом с программой лежит portable.txt.
pub fn portable() -> bool {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("portable.txt").exists())).unwrap_or(false)
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().timeout(Duration::from_secs(30)).connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("SmartPriceDisplay/", env!("CARGO_PKG_VERSION"))).build().map_err(|e| e.to_string())
}

/// Разбор манифеста: {"version","notes","setup":{"url","sha256","size"},"portable":{...}}
pub fn from_manifest(v: &Value, portable: bool) -> Option<Info> {
    let pkg = &v[if portable { "portable" } else { "setup" }];
    let sha = pkg["sha256"].as_str()?.to_lowercase();
    (sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then_some(())?;
    let url = pkg["url"].as_str()?.to_string();
    url.starts_with("https://").then_some(())?;
    Some(Info { version: v["version"].as_str()?.to_string(), notes: v["notes"].as_str().unwrap_or("").to_string(), url, sha256: sha, size: pkg["size"].as_u64().unwrap_or(0) })
}

/// Разбор ответа /releases/latest. SHA-256 берётся из поля digest файла релиза.
pub fn from_release(v: &Value, portable: bool) -> Option<Info> {
    let want = if portable { "SmartPriceDisplay_Portable.zip" } else { "SmartPriceDisplay_Setup.exe" };
    let a = v["assets"].as_array()?.iter().find(|a| a["name"].as_str() == Some(want))?;
    let sha = a["digest"].as_str()?.strip_prefix("sha256:")?.to_lowercase();
    Some(Info {
        version: v["tag_name"].as_str()?.trim_start_matches('v').to_string(), notes: v["body"].as_str().unwrap_or("").to_string(),
        url: a["browser_download_url"].as_str()?.to_string(), sha256: sha, size: a["size"].as_u64().unwrap_or(0),
    })
}

/// None — установлена последняя версия.
pub async fn check(custom: &str) -> Result<Option<Info>, String> {
    let c = client()?;
    let p = portable();
    let get = |u: String| { let c = c.clone(); async move {
        c.get(&u).header("Accept", "application/json").send().await.and_then(|r| r.error_for_status()).map_err(|e| e.without_url().to_string())?
            .json::<Value>().await.map_err(|e| e.to_string())
    } };
    let url = if custom.trim().is_empty() { MANIFEST.to_string() } else { custom.trim().to_string() };
    let info = match get(url).await {
        Ok(v) => from_manifest(&v, p).ok_or("манифест обновления повреждён".to_string()),
        Err(e1) if custom.trim().is_empty() => {
            let v = get(format!("https://api.github.com/repos/{REPO}/releases/latest")).await.map_err(|e2| format!("GitHub недоступен: {e1}; {e2}"))?;
            from_release(&v, p).ok_or("в релизе нет нужного файла или его контрольной суммы".to_string())
        }
        Err(e) => Err(e),
    }?;
    Ok(newer(&info.version, env!("CARGO_PKG_VERSION")).then_some(info))
}

/// Скачивание с проверкой SHA-256. progress(0..1).
pub async fn download(info: &Info, dir: &Path, progress: impl Fn(f32)) -> Result<PathBuf, String> {
    let c = client()?;
    let mut r = c.get(&info.url).timeout(Duration::from_secs(1800)).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.without_url().to_string())?;
    let total = r.content_length().unwrap_or(info.size).max(1);
    let _ = std::fs::create_dir_all(dir);
    let name = if info.url.ends_with(".zip") { "SmartPriceDisplay_Portable.zip" } else { "SmartPriceDisplay_Setup.exe" };
    let path = dir.join(format!("{}-{name}", info.version));
    let mut f = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut got = 0u64;
    use std::io::Write;
    while let Some(chunk) = r.chunk().await.map_err(|e| e.to_string())? {
        h.update(&chunk);
        f.write_all(&chunk).map_err(|e| e.to_string())?;
        got += chunk.len() as u64;
        if got > 1 << 30 { return Err("файл слишком большой".into()) }
        progress((got as f32 / total as f32).min(1.0));
    }
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    let sum = hex::encode(h.finalize());
    if sum != info.sha256 {
        let _ = std::fs::remove_file(&path);
        return Err("контрольная сумма не совпала — файл повреждён или подменён, установка отменена".into());
    }
    Ok(path)
}

/// Портативная версия: новый exe из архива встаёт на место текущего (работающий файл переименовывается в .old).
pub fn swap_portable(zip_path: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let f = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let idx = (0..z.len()).find(|&i| z.by_index(i).map(|e| e.name().replace('\\', "/").ends_with("/SmartPriceDisplay.exe") || e.name() == "SmartPriceDisplay.exe").unwrap_or(false))
        .ok_or("в архиве нет SmartPriceDisplay.exe")?;
    let new = exe.with_extension("exe.new");
    {
        let mut e = z.by_index(idx).map_err(|e| e.to_string())?;
        let mut out = std::fs::File::create(&new).map_err(|e| e.to_string())?;
        std::io::copy(&mut e, &mut out).map_err(|e| e.to_string())?;
    }
    let old = exe.with_extension("exe.old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old).map_err(|e| format!("не удалось заменить программу: {e}"))?;
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return Err(format!("не удалось заменить программу: {e}"));
    }
    Ok(())
}

/// Остатки прошлого обновления.
pub fn cleanup(dir: &Path) {
    if let Ok(exe) = std::env::current_exe() { let _ = std::fs::remove_file(exe.with_extension("exe.old")); }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() { let _ = std::fs::remove_file(e.path()); }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        assert!(newer("1.0.1", "1.0.0") && newer("v1.10.0", "1.9.9") && !newer("1.0.0", "1.0.0") && !newer("0.9", "1.0.0"));
    }
    #[test]
    fn manifest_and_release() {
        let sha = "a".repeat(64);
        let m = serde_json::json!({"version":"1.1.0","notes":"Новое","setup":{"url":"https://x/s.exe","sha256":sha,"size":10},"portable":{"url":"https://x/p.zip","sha256":sha}});
        assert_eq!(from_manifest(&m, false).unwrap().url, "https://x/s.exe");
        assert_eq!(from_manifest(&m, true).unwrap().url, "https://x/p.zip");
        let bad = serde_json::json!({"version":"1.1.0","setup":{"url":"http://x","sha256":sha}});
        assert!(from_manifest(&bad, false).is_none());
        let r = serde_json::json!({"tag_name":"v1.2.0","body":"b","assets":[{"name":"SmartPriceDisplay_Setup.exe","digest":format!("sha256:{sha}"),"browser_download_url":"https://g/s.exe","size":5}]});
        assert_eq!(from_release(&r, false).unwrap().version, "1.2.0");
        assert!(from_release(&r, true).is_none());
    }
    #[tokio::test]
    async fn download_checks_hash() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        tokio::spawn(async move { loop { let (mut s, _) = l.accept().await.unwrap(); let mut b = [0; 512]; let _ = s.read(&mut b).await;
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello").await; } });
        let dir = std::env::temp_dir().join(format!("spd-up-{}", std::process::id()));
        let good = hex::encode(Sha256::digest(b"hello"));
        let i = Info { version: "9.9.9".into(), notes: "".into(), url: format!("http://{a}/s.exe"), sha256: good, size: 5 };
        assert!(download(&i, &dir, |_| {}).await.is_ok());
        let i = Info { sha256: "0".repeat(64), ..i };
        assert!(download(&i, &dir, |_| {}).await.unwrap_err().contains("контрольная сумма"));
    }
}
