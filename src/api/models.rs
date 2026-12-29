//! Модель товара и разбор ответа сервера.
//! Ответ: {"code","message","result":{"barcode":[..],"code","name","prices":[{"price_name","price"}],"remain":[{"ware_name","qty"}]}}
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Product {
    pub barcodes: Vec<String>,
    pub code: Option<String>,
    pub name: String,
    pub prices: Vec<ProductPrice>,
    pub remains: Vec<ProductRemain>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProductPrice {
    pub price_name: String,
    pub price: f64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProductRemain {
    pub location: String,
    pub quantity: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ApiError {
    NotConfigured,
    BadUrl,
    Auth,
    NotPublished,
    Http(u16),
    Unreachable,
    Timeout,
    Tls,
    BadResponse(String),
    NotFound(String),
}

impl ApiError {
    /// Пояснение для администратора и журнала.
    pub fn admin_text(&self) -> String {
        match self {
            Self::NotConfigured => "Сервер не настроен: укажите адрес, имя базы и логин".into(),
            Self::BadUrl => "Неверный адрес сервера".into(),
            Self::Auth => "Ошибка авторизации: проверьте логин и пароль".into(),
            Self::NotPublished => "Сервис не найден (HTTP 404): проверьте имя базы и публикацию HTTP-сервиса 1С".into(),
            Self::Http(c) => format!("Сервер вернул ошибку HTTP {c}"),
            Self::Unreachable => "Сервер недоступен: проверьте IP-адрес, порт и сеть".into(),
            Self::Timeout => "Превышено время ожидания ответа сервера".into(),
            Self::Tls => "Ошибка HTTPS: сертификат сервера не принят".into(),
            Self::BadResponse(e) => format!("Непонятный ответ сервера: {e}"),
            Self::NotFound(m) => if m.is_empty() { "Товар не найден".into() } else { m.clone() },
        }
    }
    /// Сбой связи (а не «товара нет»): уместны повтор и показ сохранённой цены.
    pub fn is_connection(&self) -> bool {
        matches!(self, Self::Unreachable | Self::Timeout | Self::Http(500..=599))
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Число или строка вида «15 990,00» (пробелы, в том числе неразрывные).
pub fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t: String = s.chars().filter(|c| !c.is_whitespace() && *c != '\'').collect();
            t.replace(',', ".").parse().ok()
        }
        _ => None,
    }.filter(|x: &f64| x.is_finite())
}

fn list(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(a) => a.iter().collect(),
        Value::Null => vec![],
        other => vec![other],
    }
}

pub fn parse_response(body: &str) -> Result<Product, ApiError> {
    let body = body.trim_start_matches('\u{feff}').trim();
    if body.is_empty() {
        return Err(ApiError::BadResponse("пустой ответ".into()));
    }
    let v: Value = serde_json::from_str(body).map_err(|e| ApiError::BadResponse(e.to_string()))?;
    let Value::Object(ref o) = v else { return Err(ApiError::BadResponse("ожидался объект JSON".into())) };
    let r = match v.get("result") {
        Some(r @ Value::Object(m)) if !m.is_empty() => r,
        _ => {
            // Как в исходном приложении: result == null означает, что товара нет; текст — в message.
            if o.contains_key("result") || o.contains_key("message") || o.contains_key("code") {
                return Err(ApiError::NotFound(v.get("message").and_then(text).unwrap_or_default()));
            }
            return Err(ApiError::BadResponse("нет поля result".into()));
        }
    };
    let get = |k: &str| r.get(k).unwrap_or(&Value::Null);
    let p = Product {
        barcodes: list(get("barcode")).into_iter().filter_map(text).collect(),
        code: text(get("code")),
        name: text(get("name")).unwrap_or_default(),
        prices: list(get("prices")).into_iter().filter(|x| x.is_object()).map(|x| ProductPrice {
            price_name: x.get("price_name").and_then(text).unwrap_or_default(),
            price: x.get("price").and_then(number).unwrap_or(0.0),
        }).collect(),
        remains: list(get("remain")).into_iter().filter(|x| x.is_object()).map(|x| ProductRemain {
            location: x.get("ware_name").and_then(text).unwrap_or_default(),
            quantity: x.get("qty").and_then(number).unwrap_or(0.0),
        }).collect(),
    };
    if p.name.is_empty() && p.prices.is_empty() {
        return Err(ApiError::NotFound(v.get("message").and_then(text).unwrap_or_default()));
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_response_with_bom() {
        let p = parse_response("\u{feff}{\"code\":\"200\",\"message\":\"\",\"result\":{\"barcode\":[\"4780001234567\"],\"code\":1234,\"name\":\"Молоко 3.2%\",\
            \"prices\":[{\"price_name\":\"Главная\",\"price\":15990},{\"price_name\":\"F12\",\"price\":\"16\u{a0}490,50\"}],\"remain\":[{\"ware_name\":\"Магазин F-12\",\"qty\":7}]}}").unwrap();
        assert_eq!(p.code.as_deref(), Some("1234"));
        assert_eq!(p.prices[1].price, 16490.5);
        assert_eq!(p.remains[0].quantity, 7.0);
    }
    #[test]
    fn not_found_and_bad() {
        assert_eq!(parse_response(r#"{"code":"404","message":"Нет товара","result":null}"#), Err(ApiError::NotFound("Нет товара".into())));
        assert_eq!(parse_response(r#"{"message":null}"#), Err(ApiError::NotFound(String::new())));
        assert!(matches!(parse_response("<html>"), Err(ApiError::BadResponse(_))));
        assert!(matches!(parse_response(""), Err(ApiError::BadResponse(_))));
        assert!(matches!(parse_response("[]"), Err(ApiError::BadResponse(_))));
    }
    #[test]
    fn nulls_tolerated() {
        let p = parse_response(r#"{"result":{"barcode":"123","code":"00-7","name":"X","prices":[{"price_name":null,"price":null}],"remain":null}}"#).unwrap();
        assert_eq!((p.barcodes.len(), p.code.as_deref(), p.prices[0].price), (1, Some("00-7"), 0.0));
    }
}
