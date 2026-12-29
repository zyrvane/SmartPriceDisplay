//! Числа и названия словами: русский, узбекский (латиница), английский.
use regex::{Captures, Regex};
use std::sync::LazyLock;

fn ru(n: u64, fem: bool) -> String {
    const H: [&str; 10] = ["", "сто", "двести", "триста", "четыреста", "пятьсот", "шестьсот", "семьсот", "восемьсот", "девятьсот"];
    const T: [&str; 10] = ["", "", "двадцать", "тридцать", "сорок", "пятьдесят", "шестьдесят", "семьдесят", "восемьдесят", "девяносто"];
    const U: [&str; 20] = ["", "один", "два", "три", "четыре", "пять", "шесть", "семь", "восемь", "девять", "десять", "одиннадцать", "двенадцать",
        "тринадцать", "четырнадцать", "пятнадцать", "шестнадцать", "семнадцать", "восемнадцать", "девятнадцать"];
    if n == 0 { return "ноль".into() }
    let mut out: Vec<String> = vec![];
    let groups = [(1_000_000_000_000, false, ["триллион", "триллиона", "триллионов"]), (1_000_000_000, false, ["миллиард", "миллиарда", "миллиардов"]),
        (1_000_000, false, ["миллион", "миллиона", "миллионов"]), (1000, true, ["тысяча", "тысячи", "тысяч"]), (1, fem, ["", "", ""])];
    for (d, f, names) in groups {
        let g = n / d % 1000;
        if g == 0 { continue }
        out.push(H[(g / 100) as usize].into());
        let r = g % 100;
        let (t, u) = if r < 20 { (0, r) } else { (r / 10, r % 10) };
        out.push(T[t as usize].into());
        out.push(match (u, f) { (1, true) => "одна", (2, true) => "две", _ => U[u as usize] }.into());
        out.push(names[plural(g)].into());
    }
    out.retain(|s| !s.is_empty());
    out.join(" ")
}
fn plural(n: u64) -> usize {
    match (n % 100, n % 10) { (11..=14, _) => 2, (_, 1) => 0, (_, 2..=4) => 1, _ => 2 }
}
fn uz(n: u64) -> String {
    const U: [&str; 10] = ["", "bir", "ikki", "uch", "to'rt", "besh", "olti", "yetti", "sakkiz", "to'qqiz"];
    const T: [&str; 10] = ["", "o'n", "yigirma", "o'ttiz", "qirq", "ellik", "oltmish", "yetmish", "sakson", "to'qson"];
    if n == 0 { return "nol".into() }
    let mut out = vec![];
    for (d, name) in [(1_000_000_000_000, "trillion"), (1_000_000_000, "milliard"), (1_000_000, "million"), (1000, "ming"), (1, "")] {
        let g = n / d % 1000;
        if g == 0 { continue }
        if g >= 100 { if g >= 200 || d > 1 || n >= 1000 { out.push(U[(g / 100) as usize]) } out.push("yuz") }
        out.push(T[(g / 10 % 10) as usize]);
        if !(d == 1000 && g == 1 && n < 2000) { out.push(U[(g % 10) as usize]) }
        out.push(name);
    }
    out.retain(|s| !s.is_empty());
    out.join(" ")
}
fn en(n: u64) -> String {
    const U: [&str; 20] = ["", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen",
        "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
    const T: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    if n == 0 { return "zero".into() }
    let mut out = vec![];
    for (d, name) in [(1_000_000_000_000, "trillion"), (1_000_000_000, "billion"), (1_000_000, "million"), (1000, "thousand"), (1, "")] {
        let g = n / d % 1000;
        if g == 0 { continue }
        if g >= 100 { out.push(U[(g / 100) as usize]); out.push("hundred") }
        let r = g % 100;
        if r < 20 { out.push(U[r as usize]) } else { out.push(T[(r / 10) as usize]); out.push(U[(r % 10) as usize]) }
        out.push(name);
    }
    out.retain(|s| !s.is_empty());
    out.join(" ")
}

pub fn number(n: u64, lang: i32) -> String {
    match lang { 1 => uz(n), 2 => en(n), _ => ru(n, false) }
}

/// Цена прописью с валютой: «пятнадцать тысяч девятьсот девяносто сум».
pub fn price(v: f64, currency: &str, lang: i32) -> String {
    let c = (v * 100.0).round().max(0.0) as u64;
    let (w, f) = (c / 100, c % 100);
    let cur = currency.trim();
    let is_sum = matches!(cur.to_lowercase().trim_end_matches('.'), "сум" | "so'm" | "soʻm" | "so‘m" | "sum" | "sum'" | "uzs" | "сўм");
    let cur = match (is_sum, lang) { (true, 1) => "so'm", (true, 2) => "soums", (true, _) => "сум", _ => cur };
    let mut s = format!("{} {cur}", number(w, lang));
    if f > 0 {
        s += &format!(" {}", if lang == 0 { ru(f, false) } else { number(f, lang) });
        s += match lang { 1 => " tiyin", 2 => " tiyin", _ => if is_sum { " тийин" } else { "" } };
    }
    s
}

static NUM_UNIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(\d+)(?:[.,](\d{1,3}))?\s*(%|кг|гр|мл|шт|см|мм|г|л|м)?([^\p{L}\d]|$)").unwrap());

fn unit_ru(u: &str, n: u64, frac: bool) -> &'static str {
    let f: [&'static str; 3] = match u {
        "%" => ["процент", "процента", "процентов"],
        "кг" => ["килограмм", "килограмма", "килограммов"],
        "г" | "гр" => ["грамм", "грамма", "грамм"],
        "мл" => ["миллилитр", "миллилитра", "миллилитров"],
        "л" => ["литр", "литра", "литров"],
        "шт" => ["штука", "штуки", "штук"],
        "м" => ["метр", "метра", "метров"],
        "см" => ["сантиметр", "сантиметра", "сантиметров"],
        "мм" => ["миллиметр", "миллиметра", "миллиметров"],
        _ => return "",
    };
    f[if frac { 1 } else { plural(n) }]
}

/// Подготовка названия товара к чтению. Полная расшифровка чисел и единиц — для русского.
pub fn name(s: &str, lang: i32, expand: bool) -> String {
    let clean: String = s.chars().map(|c| if "\"«»*_/\\|()[]{}<>#".contains(c) { ' ' } else { c }).collect();
    if lang != 0 || !expand {
        return clean.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let t = NUM_UNIT.replace_all(&clean, |c: &Captures| {
        if c[1].len() > 9 { return c[0].to_string() }
        let w: u64 = c[1].parse().unwrap_or(0);
        let u = c.get(3).map(|m| m.as_str().to_lowercase()).unwrap_or_default();
        let fem = u == "шт";
        let num = match c.get(2).map(|m| m.as_str()) {
            Some(f) => {
                let fv: u64 = f.parse().unwrap_or(0);
                let whole = if w % 10 == 1 && w % 100 != 11 { "целая" } else { "целых" };
                let one = fv % 10 == 1 && fv % 100 != 11;
                let part = match (f.len(), one) { (1, true) => "десятая", (1, _) => "десятых", (2, true) => "сотая", (2, _) => "сотых", (_, true) => "тысячная", _ => "тысячных" };
                format!("{} {whole} {} {part}", ru(w, true), ru(fv, true))
            }
            None => ru(w, fem),
        };
        let tail = c.get(4).map(|m| m.as_str()).unwrap_or("");
        format!(" {num} {}{tail}", unit_ru(&u, w, c.get(2).is_some()))
    });
    t.split_whitespace().collect::<Vec<_>>().join(" ").replace(" .", ".").replace(" ,", ",")
}

pub fn price_intro(lang: i32) -> &'static str {
    match lang { 1 => "Narxi", 2 => "Price", _ => "Стоимость" }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn russian() {
        assert_eq!(price(15990.0, "сум", 0), "пятнадцать тысяч девятьсот девяносто сум");
        assert_eq!(price(1_002_001.5, "сум", 0), "один миллион две тысячи один сум пятьдесят тийин");
        assert_eq!(price(21000.0, "сум", 0), "двадцать одна тысяча сум");
        assert_eq!(name("Молоко 3.2%", 0, true), "Молоко три целых две десятых процента");
        assert_eq!(name("Масло \"Аланга\" 500г 0,5л", 0, true), "Масло Аланга пятьсот грамм ноль целых пять десятых литра");
        assert_eq!(name("Яйцо 10шт.", 0, true), "Яйцо десять штук.");
        assert_eq!(name("Витамин B12x", 0, true), "Витамин B12x");
    }
    #[test]
    fn uzbek_english() {
        assert_eq!(price(15990.0, "сум", 1), "o'n besh ming to'qqiz yuz to'qson so'm");
        assert_eq!(price(1100.0, "сум", 1), "ming bir yuz so'm");
        assert_eq!(price(250.0, "so'm", 1), "ikki yuz ellik so'm");
        assert_eq!(price(15990.0, "UZS", 2), "fifteen thousand nine hundred ninety soums");
    }
}
