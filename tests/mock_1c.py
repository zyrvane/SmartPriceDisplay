#!/usr/bin/env python3
"""Имитация HTTP-сервиса 1С для проверки без реального сервера.
Запуск: python mock_1c.py [порт] [задержка_сек]   База: test, логин: demo, пароль: demo"""
import base64, json, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 8088
DELAY = float(sys.argv[2]) if len(sys.argv) > 2 else 0
AUTH = "Basic " + base64.b64encode(b"demo:demo").decode()
def item(code, bc, name, *p, remain=()):
    n = ["Розничная", "Главная", "Оптовая", "F1", "F12"]
    return dict(barcode=[bc], code=code, name=name, prices=[dict(price_name=a, price=b) for a, b in zip(n, p)],
                remain=[dict(ware_name=a, qty=q) for a, q in remain])
ITEMS = [
    item(1234, "4780001234567", "Молоко пастеризованное «Аланга» 3.2% 1л", 16490, 15990, 14500, 16200, 16400, remain=[("Магазин F-12", 24), ("Магазин F-3", 7), ("Магазин F-1", 0)]),
    item(77, "4006381333931", "Маркер", 12000.5, 11500.5),
    item(123, "2000000000008", "Сыр «Голландский» весовой", 120000, 115000),
    item(500, "96385074", "Набор подарочный кондитерских изделий «Праздничный», ассорти из тёмного и молочного шоколада с цельным фундуком, 1.25 кг, в металлической коробке", 1250000, 1199990),
    item(600, "5901234123457", "Товар без главной цены", 5000),
]
class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def out(self, code, body):
        b = body if isinstance(body, bytes) else ("\ufeff" + json.dumps(body, ensure_ascii=False)).encode()
        self.send_response(code); self.send_header("Content-Type", "application/json; charset=utf-8")
        if code == 401: self.send_header("WWW-Authenticate", "Basic")
        self.send_header("Content-Length", str(len(b))); self.end_headers(); self.wfile.write(b)
    def do_POST(self):
        d = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        time.sleep(DELAY)
        if self.path != "/test/hs/api/prod": return self.out(404, b"<h1>404</h1>")
        if self.headers.get("Authorization") != AUTH: return self.out(401, b"")
        q = json.loads(d)
        for i in ITEMS:
            if q.get("barcode") in i["barcode"] or q.get("code") == str(i["code"]): return self.out(200, dict(code="200", message="", result=i))
        self.out(200, dict(code="404", message="Товар не найден", result=None))
ThreadingHTTPServer(("0.0.0.0", PORT), H).serve_forever()
