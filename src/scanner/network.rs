//! Сетевые сканеры TCP/IP: программа подключается к сканеру (клиент) или ждёт подключения (сервер).
use super::{Shared, Splitter};
use std::io::{ErrorKind, Read};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

const NAME: &str = "TCP/IP";

fn read_loop(s: &Shared, mut t: TcpStream, src: &str) {
    let _ = t.set_nonblocking(false);
    let _ = t.set_read_timeout(Some(Duration::from_millis(150)));
    let (mut sp, mut buf) = (Splitter::default(), [0u8; 512]);
    while !s.stopped() {
        match t.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => sp.push(&buf[..n]).iter().for_each(|x| s.raw(x, src)),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if sp.pending() { if let Some(x) = sp.flush() { s.raw(&x, src) } }
            }
            Err(_) => break,
        }
    }
    if let Some(x) = sp.flush() { s.raw(&x, src) }
}

pub fn run(s: Arc<Shared>) {
    let c = s.cfg.clone();
    while !s.stopped() {
        if c.tcp_mode == 1 {
            match TcpListener::bind(("0.0.0.0", c.tcp_port as u16)) {
                Ok(l) => {
                    let _ = l.set_nonblocking(true);
                    s.set_status(NAME, format!("ожидает сканер на порту {}", c.tcp_port));
                    while !s.stopped() {
                        match l.accept() {
                            Ok((t, a)) => {
                                s.set_status(NAME, format!("подключён {}", a.ip()));
                                let s = s.clone();
                                std::thread::spawn(move || read_loop(&s, t, &format!("TCP {}", a.ip())));
                            }
                            Err(_) => std::thread::sleep(Duration::from_millis(80)),
                        }
                    }
                }
                Err(e) => s.set_status(NAME, format!("порт {} занят: {e}", c.tcp_port)),
            }
        } else {
            let addr = format!("{}:{}", c.tcp_host.trim(), c.tcp_port);
            let sock = addr.to_socket_addrs().ok().and_then(|mut a| a.next());
            match sock.and_then(|a| TcpStream::connect_timeout(&a, Duration::from_secs(3)).ok()) {
                Some(t) => {
                    s.set_status(NAME, format!("подключён к {addr}"));
                    read_loop(&s, t, NAME);
                    s.set_status(NAME, "связь потеряна, переподключение…");
                }
                None => s.set_status(NAME, format!("нет связи с {addr}")),
            }
        }
        s.sleep(2000);
    }
}
