//! Выбор главной цены, дополнительных цен и остатков, форматирование.
use super::models::*;
use crate::ui::PriceCfg;
use regex::Regex;
use std::sync::LazyLock;

static STORE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)F-?(\d+)").unwrap());

pub fn same(a: &str, b: &str) -> bool { norm(a) == norm(b) }

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Номер магазина из названия вида «Магазин F-12».
pub fn store_number(name: &str) -> Option<String> {
    STORE.captures(name).map(|c| c[1].to_string())
}

/// Цена магазина: категория «F12» или «Fx12».
pub fn price_for_store<'a>(prices: &'a [ProductPrice], store: &str) -> Option<&'a ProductPrice> {
    let t = store.trim();
    let n = store_number(t).or_else(|| (!t.is_empty() && t.chars().all(|c| c.is_ascii_digit())).then(|| t.to_string()))?;
    let re = Regex::new(&format!(r"(?i)F[x]?{n}(\b|\s|$)")).ok()?;
    prices.iter().find(|p| re.is_match(&p.price_name))
}

#[derive(Debug, PartialEq)]
pub enum MainPrice<'a> {
    Found(&'a ProductPrice),
    /// Нужной категории в ответе нет.
    Missing,
}

pub fn select_main<'a>(prices: &'a [ProductPrice], c: &PriceCfg) -> MainPrice<'a> {
    let first = prices.first();
    let found = match c.mode {
        1 => {
            let want = norm(&c.category);
            prices.iter().find(|p| norm(&p.price_name) == want)
        }
        2 => price_for_store(prices, &c.store),
        _ => first,
    };
    let found = found.filter(|p| p.price > 0.0).or(if c.fallback_first { first } else { None });
    match found {
        Some(p) if p.price > 0.0 => MainPrice::Found(p),
        _ => MainPrice::Missing,
    }
}

/// Скидка: обычная цена из категории сравнения выше главной. Возвращает (обычная цена, процент).
pub fn discount(prices: &[ProductPrice], main: Option<&ProductPrice>, c: &PriceCfg) -> Option<(f64, i64)> {
    let m = main?.price;
    if !c.compare_on || m <= 0.0 { return None }
    let want = norm(&c.compare_category);
    let base = prices.iter().find(|p| !want.is_empty() && norm(&p.price_name) == want)?.price;
    let pct = ((base - m) / base * 100.0).round() as i64;
    (base > m && pct >= 1).then_some((base, pct))
}

fn filter_list(s: &str) -> Vec<String> {
    s.split([',', ';', '\n']).map(norm).filter(|x| !x.is_empty()).collect()
}

/// Дополнительные цены: пустой фильтр — все, иначе только перечисленные и в заданном порядке.
pub fn extras<'a>(prices: &'a [ProductPrice], main: Option<&ProductPrice>, c: &PriceCfg) -> Vec<&'a ProductPrice> {
    if !c.show_extra {
        return vec![];
    }
    let others = || prices.iter().filter(|p| p.price > 0.0 && !main.is_some_and(|m| std::ptr::eq(m, *p)));
    let f = filter_list(&c.extra_filter);
    let mut v: Vec<_> = if f.is_empty() {
        others().collect()
    } else {
        f.iter().filter_map(|w| others().find(|p| norm(&p.price_name) == *w)).collect()
    };
    v.truncate(c.max_rows as usize);
    v
}

pub fn remains<'a>(all: &'a [ProductRemain], c: &PriceCfg) -> Vec<&'a ProductRemain> {
    if !c.show_remains {
        return vec![];
    }
    let mut v: Vec<_> = all.iter().filter(|r| !c.hide_zero || r.quantity > 0.0).collect();
    let f = filter_list(&c.remain_filter);
    if !f.is_empty() {
        v = f.iter().flat_map(|w| v.iter().filter(move |r| norm(&r.location).contains(w.as_str())).copied()).collect();
        let mut seen: Vec<*const ProductRemain> = vec![];
        v.retain(|r| { let p = *r as *const _; if seen.contains(&p) { false } else { seen.push(p); true } });
    } else {
        match c.remain_sort {
            0 => v.sort_by_key(|r| (store_number(&r.location).and_then(|n| n.parse::<u64>().ok()).unwrap_or(u64::MAX), r.location.clone())),
            2 => v.sort_by_key(|r| r.location.to_lowercase()),
            _ => {}
        }
    }
    v.truncate(c.max_rows as usize);
    v
}

/// «15 990» / «15 990,50». decimals: 0 — авто, 1 — без копеек, 2 — всегда два знака.
pub fn format_price(v: f64, decimals: i32) -> String {
    let cents = (v * 100.0).round() as i64;
    let (whole, frac) = match decimals {
        1 => ((v + 1e-9).round() as i64, None),
        2 => (cents / 100, Some(cents % 100)),
        _ => (cents / 100, Some(cents % 100).filter(|f| *f != 0)),
    };
    let d = whole.abs().to_string();
    let mut out = String::new();
    for (i, ch) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push('\u{a0}');
        }
        out.push(ch);
    }
    if let Some(f) = frac {
        out.push_str(&format!(",{:02}", f.abs()));
    }
    if v < 0.0 { format!("-{out}") } else { out }
}

pub fn format_qty(q: f64) -> String {
    if (q - q.round()).abs() < 1e-6 { format_price(q, 1) } else { format!("{:.3}", q).trim_end_matches('0').replace('.', ",") }
}

/// Весовой штрихкод EAN-13: префикс(2) + код + вес в граммах(5) + контрольная цифра.
/// Возвращает код товара и вес в килограммах.
pub fn parse_weight(barcode: &str, c: &PriceCfg) -> Option<(String, f64)> {
    if !c.weight_on || barcode.len() != 13 || !barcode.bytes().all(|b| b.is_ascii_digit()) || !crate::scanner::ean_ok(barcode) {
        return None;
    }
    let pre: u32 = barcode[..2].parse().ok()?;
    let hit = c.weight_prefix.split([',', ';', ' ']).filter(|s| !s.trim().is_empty()).any(|part| match part.trim().split_once('-') {
        Some((a, b)) => matches!((a.trim().parse::<u32>(), b.trim().parse::<u32>()), (Ok(a), Ok(b)) if (a..=b).contains(&pre)),
        None => part.trim().parse() == Ok(pre),
    });
    if !hit {
        return None;
    }
    let n = c.weight_code_len.clamp(4, 6) as usize;
    let code = &barcode[2..2 + n];
    let grams: f64 = barcode[2 + n..12].parse().ok()?;
    let code = if c.weight_strip_zero { code.trim_start_matches('0') } else { code };
    (!code.is_empty() && grams > 0.0).then(|| (code.to_string(), grams / 1000.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn p(n: &str, v: f64) -> ProductPrice { ProductPrice { price_name: n.into(), price: v } }
    fn cfg() -> PriceCfg { Settings::default().cfg.price }

    #[test]
    fn main_price_modes() {
        let v = [p("Розничная", 100.0), p("Главная", 90.0), p("Цена F1", 80.0), p("Fx12 акция", 70.0)];
        let mut c = cfg();
        assert_eq!(select_main(&v, &c), MainPrice::Found(&v[0]));
        c.mode = 1;
        c.category = "  главная ".into();
        assert_eq!(select_main(&v, &c), MainPrice::Found(&v[1]));
        c.category = "Нет такой".into();
        assert_eq!(select_main(&v, &c), MainPrice::Missing);
        c.fallback_first = true;
        assert_eq!(select_main(&v, &c), MainPrice::Found(&v[0]));
        c.mode = 2;
        c.fallback_first = false;
        for s in ["Магазин F-12", "f12", "12"] {
            c.store = s.into();
            assert_eq!(select_main(&v, &c), MainPrice::Found(&v[3]), "{s}");
        }
        c.store = "F-1".into();
        assert_eq!(select_main(&v, &c), MainPrice::Found(&v[2]));
        c.store = "F-2".into();
        assert_eq!(select_main(&v, &c), MainPrice::Missing);
        assert_eq!(select_main(&[], &c), MainPrice::Missing);
    }
    #[test]
    fn zero_price_is_missing() {
        assert_eq!(select_main(&[p("A", 0.0)], &cfg()), MainPrice::Missing);
    }
    #[test]
    fn extras_order_and_remains() {
        let v = [p("А", 1.0), p("Б", 2.0), p("В", 3.0)];
        let mut c = cfg();
        c.show_extra = true;
        assert_eq!(extras(&v, Some(&v[0]), &c).len(), 2);
        c.extra_filter = "в, б".into();
        assert_eq!(extras(&v, Some(&v[0]), &c).iter().map(|x| x.price as i32).collect::<Vec<_>>(), [3, 2]);
        c.show_remains = true;
        let r: Vec<_> = [("Склад", 1.0), ("F-10", 2.0), ("F-2", 3.0), ("F-3", 0.0)].iter()
            .map(|x| ProductRemain { location: x.0.into(), quantity: x.1 }).collect();
        assert_eq!(remains(&r, &c).iter().map(|x| x.location.as_str()).collect::<Vec<_>>(), ["F-2", "F-10", "Склад"]);
    }
    #[test]
    fn discounts() {
        let v = [p("Акция", 15990.0), p("Розничная", 17490.0), p("Опт", 15000.0)];
        let mut c = cfg();
        assert_eq!(discount(&v, Some(&v[0]), &c), None);
        c.compare_on = true;
        c.compare_category = "розничная".into();
        assert_eq!(discount(&v, Some(&v[0]), &c), Some((17490.0, 9)));
        c.compare_category = "Опт".into();
        assert_eq!(discount(&v, Some(&v[0]), &c), None);
    }
    #[test]
    fn formats() {
        assert_eq!(format_price(15990.0, 0), "15\u{a0}990");
        assert_eq!(format_price(1234567.5, 0), "1\u{a0}234\u{a0}567,50");
        assert_eq!(format_price(999.0, 2), "999,00");
        assert_eq!(format_price(999.6, 1), "1\u{a0}000");
        assert_eq!(format_qty(1.25), "1,25");
    }
    #[test]
    fn weight_barcode() {
        let mut c = cfg();
        // 22 00123 01250 + контрольная
        let body = "220012301250";
        let bc = format!("{body}{}", crate::scanner::ean_check(body));
        assert_eq!(parse_weight(&bc, &c), None);
        c.weight_on = true;
        assert_eq!(parse_weight(&bc, &c), Some(("123".into(), 1.25)));
        c.weight_prefix = "25".into();
        assert_eq!(parse_weight(&bc, &c), None);
    }
}
