//! Тексты для покупателя: 0 — русский, 1 — узбекский, 2 — английский.
macro_rules! t { ($name:ident, $ru:expr, $uz:expr, $en:expr) => { pub fn $name(l: i32) -> &'static str { match l { 1 => $uz, 2 => $en, _ => $ru } } } }
t!(idle_title, "Узнайте цену", "Narxni biling", "Check the price");
t!(idle_sub, "Поднесите штрихкод товара к сканеру", "Mahsulot shtrix-kodini skanerga tuting", "Hold the barcode up to the scanner");
t!(next_hint, "Чтобы узнать цену другого товара, отсканируйте его штрихкод", "Boshqa mahsulot narxini bilish uchun uning shtrix-kodini skanerlang", "Scan another barcode to check its price");
t!(loading, "Ищем товар…", "Mahsulot qidirilmoqda…", "Looking up the product…");
t!(not_found, "Товар не найден", "Mahsulot topilmadi", "Product not found");
t!(not_found_sub, "Попробуйте ещё раз или обратитесь к сотруднику магазина", "Qaytadan urinib ko‘ring yoki do‘kon xodimiga murojaat qiling", "Please try again or ask a staff member");
t!(offline, "Нет связи с сервером", "Server bilan aloqa yo‘q", "No connection to the server");
t!(offline_sub, "Цену подскажет сотрудник магазина", "Narxni do‘kon xodimidan so‘rang", "A staff member will help you with the price");
t!(setup, "Терминал не настроен", "Terminal sozlanmagan", "The terminal is not set up");
t!(no_price, "Уточните цену у продавца", "Narxni sotuvchidan so‘rang", "Please ask staff for the price");
t!(pcs, " шт", " dona", " pcs");
t!(ready, "Готов к сканированию", "Skanerlashga tayyor", "Ready to scan");
t!(offline_short, "Нет связи с сервером", "Server bilan aloqa yo‘q", "Server offline");
t!(none, "Нет в наличии", "Mavjud emas", "Out of stock");
t!(per_kg, "/ кг", "/ kg", "/ kg");
pub fn stale(l: i32, when: &str) -> String {
    match l {
        1 => format!("Narx {when} holatiga ko‘ra, o‘zgargan bo‘lishi mumkin"),
        2 => format!("Price as of {when}, may have changed"),
        _ => format!("Цена на {when}, могла измениться"),
    }
}
pub fn weight(l: i32, kg: &str, sum: &str, cur: &str) -> String {
    match l {
        1 => format!("Og‘irligi {kg} kg  ·  Jami {sum} {cur}"),
        2 => format!("Weight {kg} kg  ·  Total {sum} {cur}"),
        _ => format!("Вес {kg} кг  ·  Сумма {sum} {cur}"),
    }
}
