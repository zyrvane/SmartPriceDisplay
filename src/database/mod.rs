//! Локальная база SQLite: журнал сканирований и событий, ограниченный кэш товаров.
use crate::api::models::Product;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

const CACHE_MAX: i64 = 5000;

fn now() -> i64 { chrono::Local::now().timestamp() }

impl Db {
    pub fn open(path: &Path) -> Db {
        let c = Self::init(Connection::open(path)).or_else(|_| {
            // Повреждённая база не должна мешать запуску: журнал и кэш восстановимы.
            let _ = std::fs::rename(path, path.with_extension("db.broken"));
            Self::init(Connection::open(path))
        }).or_else(|_| Self::init(Connection::open_in_memory())).expect("SQLite");
        Db(Arc::new(Mutex::new(c)))
    }
    fn init(c: rusqlite::Result<Connection>) -> rusqlite::Result<Connection> {
        let c = c?;
        c.busy_timeout(std::time::Duration::from_secs(2))?;
        c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
            CREATE TABLE IF NOT EXISTS events(id INTEGER PRIMARY KEY, ts INTEGER NOT NULL, level INTEGER NOT NULL, text TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS scans(id INTEGER PRIMARY KEY, ts INTEGER NOT NULL, code TEXT NOT NULL, source TEXT NOT NULL, result TEXT NOT NULL, ms INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS scans_ts ON scans(ts);
            CREATE TABLE IF NOT EXISTS cache(key TEXT PRIMARY KEY, ts INTEGER NOT NULL, json TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS cache_ts ON cache(ts);")?;
        // Версия 1.1: результат сканирования (1 найден, 0 нет в базе, 2 ошибка, 3 прерван)
        let _ = c.execute("ALTER TABLE scans ADD COLUMN status INTEGER NOT NULL DEFAULT -1", []);
        Ok(c)
    }
    fn exec(&self, sql: &str, p: impl rusqlite::Params) {
        if let Ok(c) = self.0.lock() { let _ = c.execute(sql, p); }
    }
    /// level: 0 — сведения, 1 — предупреждение, 2 — ошибка.
    pub fn log(&self, level: i32, text: &str) {
        self.exec("INSERT INTO events(ts,level,text) VALUES(?,?,?)", params![now(), level, text]);
    }
    pub fn scan(&self, code: &str, source: &str, result: &str, ms: i64, status: i32) {
        self.exec("INSERT INTO scans(ts,code,source,result,ms,status) VALUES(?,?,?,?,?,?)", params![now(), code, source, result, ms, status]);
    }
    fn today() -> i64 {
        chrono::Local::now().date_naive().and_hms_opt(0, 0, 0).and_then(|d| d.and_local_timezone(chrono::Local).earliest()).map_or(0, |d| d.timestamp())
    }
    /// Сегодня: (всего, найдено, не найдено, ошибки, среднее время ответа мс)
    pub fn day_stats(&self) -> (i64, i64, i64, i64, i64) {
        let Ok(c) = self.0.lock() else { return Default::default() };
        c.query_row("SELECT COUNT(*), COALESCE(SUM(status=1),0), COALESCE(SUM(status=0),0), COALESCE(SUM(status=2),0),
            COALESCE(CAST(AVG(CASE WHEN status IN (0,1) THEN ms END) AS INTEGER),0) FROM scans WHERE ts>=? AND status<>3",
            [Self::today()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap_or_default()
    }
    /// Сканирования сегодня по часам 0..23
    pub fn hours(&self) -> Vec<i32> {
        let mut v = vec![0; 24];
        let Ok(c) = self.0.lock() else { return v };
        let mut q = || -> rusqlite::Result<()> {
            let mut st = c.prepare("SELECT CAST(strftime('%H', ts, 'unixepoch', 'localtime') AS INTEGER), COUNT(*) FROM scans WHERE ts>=? AND status<>3 GROUP BY 1")?;
            for r in st.query_map([Self::today()], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i32>(1)?)))? {
                let (h, n) = r?;
                if (0..24).contains(&h) { v[h as usize] = n }
            }
            Ok(())
        };
        let _ = q();
        v
    }
    /// Последние сканирования: (время, код, результат)
    pub fn recent_scans(&self, n: i64) -> Vec<(i64, String, String)> {
        let Ok(c) = self.0.lock() else { return vec![] };
        let q = || -> rusqlite::Result<Vec<_>> {
            let mut st = c.prepare("SELECT ts, code, result FROM scans WHERE status<>3 ORDER BY id DESC LIMIT ?")?;
            let r = st.query_map([n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect();
            r
        };
        q().unwrap_or_default()
    }
    /// Штрихкоды, которых нет в базе, за days дней: (код, сколько раз, когда последний)
    pub fn missing(&self, days: i64, n: i64) -> Vec<(String, i64, i64)> {
        let Ok(c) = self.0.lock() else { return vec![] };
        let q = || -> rusqlite::Result<Vec<_>> {
            let mut st = c.prepare("SELECT code, COUNT(*), MAX(ts) FROM scans WHERE status=0 AND ts>=? GROUP BY code ORDER BY 2 DESC, 3 DESC LIMIT ?")?;
            let r = st.query_map(params![now() - days * 86400, n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect();
            r
        };
        q().unwrap_or_default()
    }
    pub fn cleanup(&self, days: i32) {
        let t = now() - days as i64 * 86400;
        self.exec("DELETE FROM events WHERE ts<?", [t]);
        self.exec("DELETE FROM scans WHERE ts<?", [t]);
        self.exec("DELETE FROM events WHERE id <= (SELECT MAX(id) FROM events) - 50000", []);
        self.exec("DELETE FROM cache WHERE key NOT IN (SELECT key FROM cache ORDER BY ts DESC LIMIT ?)", [CACHE_MAX]);
    }
    pub fn clear_logs(&self) { self.exec("DELETE FROM events", []); self.exec("DELETE FROM scans", []); }
    pub fn clear_cache(&self) { self.exec("DELETE FROM cache", []); }

    /// Последние записи обоих журналов: (время, уровень, текст).
    pub fn recent(&self, limit: i64) -> Vec<(i64, i32, String)> {
        let Ok(c) = self.0.lock() else { return vec![] };
        let q = || -> rusqlite::Result<Vec<_>> {
            let mut st = c.prepare("SELECT ts,level,text FROM (SELECT ts,level,text FROM events ORDER BY id DESC LIMIT ?1)
                UNION ALL SELECT ts,3,code||'  →  '||result||'  ('||source||', '||ms||' мс)' FROM (SELECT * FROM scans ORDER BY id DESC LIMIT ?1) ORDER BY 1 DESC LIMIT ?1")?;
            let r = st.query_map([limit], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect();
            r
        };
        q().unwrap_or_default()
    }
    pub fn cache_put(&self, key: &str, p: &Product) {
        if let Ok(j) = serde_json::to_string(p) {
            self.exec("INSERT INTO cache(key,ts,json) VALUES(?,?,?) ON CONFLICT(key) DO UPDATE SET ts=excluded.ts, json=excluded.json", params![key, now(), j]);
        }
    }
    pub fn cache_get(&self, key: &str, max_hours: i32) -> Option<(i64, Product)> {
        let c = self.0.lock().ok()?;
        let (ts, j): (i64, String) = c.query_row("SELECT ts,json FROM cache WHERE key=? AND ts>=?", params![key, now() - max_hours as i64 * 3600], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok()??;
        Some((ts, serde_json::from_str(&j).ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let d = std::env::temp_dir().join(format!("spd-db-{}", std::process::id()));
        let _ = std::fs::remove_file(&d);
        let db = Db::open(&d);
        let p = Product { name: "X".into(), ..Default::default() };
        db.cache_put("1", &p);
        db.cache_put("1", &p);
        assert_eq!(db.cache_get("1", 1).unwrap().1, p);
        assert!(db.cache_get("2", 1).is_none());
        db.log(2, "ошибка");
        db.scan("1", "HID", "X", 5, 1);
        db.scan("2", "HID", "нет", 7, 0);
        assert_eq!(db.day_stats().0, 2);
        assert_eq!(db.missing(1, 10)[0].0, "2");
        assert_eq!(db.hours().iter().sum::<i32>(), 2);
        assert_eq!(db.recent(10).len(), 3);
        db.cleanup(1);
        assert_eq!(db.recent(10).len(), 3);
    }
    #[test]
    fn broken_file_recovers() {
        let d = std::env::temp_dir().join(format!("spd-bad-{}.db", std::process::id()));
        std::fs::write(&d, vec![7u8; 9000]).unwrap();
        Db::open(&d).log(0, "ok");
    }
}
