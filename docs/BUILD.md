# Сборка

**На Windows:** установите Rust (stable) и Visual Studio Build Tools (C++), затем
```
cargo test
cargo build --release
"C:\Program Files (x86)\Inno Setup 6\ISCC.exe" installer\setup.iss
```
Готовый установщик — `dist\SmartPriceDisplay_Setup.exe`.

**На Linux (кросс-сборка):** `mingw-w64`, `rustup target add x86_64-pc-windows-gnu`, `cargo build --release --target x86_64-pc-windows-gnu`; путь к exe передайте установщику ключом `/DExe=…`.

**Проверка без сервера 1С:** `python tests/mock_1c.py` — адрес `127.0.0.1:8088`, база `test`, логин и пароль `demo`, штрихкод `4780001234567`.

## Устройство
| Папка | Назначение |
|---|---|
| `src/api` | запросы к 1С, разбор ответа, выбор цены |
| `src/scanner` | Scanner Manager: HID, COM/SPP, TCP |
| `src/media` | фото, видео, фон |
| `src/audio` | текст прописью (рус/узб/англ), очередь речи |
| `src/platform/win` | Raw Input, DPAPI, SAPI, Media Foundation, сторож, автозапуск |
| `src/settings`, `src/database` | настройки, профили; SQLite: журнал и кэш |
| `src/app.rs`, `ui/` | логика экранов и интерфейс Slint |

Интерфейс — Slint, лицензия Royalty-free 2.0: значок Slint в разделе «Обзор» удалять нельзя.

Шрифт Inter — SIL Open Font License, текст в `ui/fonts/LICENSE-Inter.txt`.
