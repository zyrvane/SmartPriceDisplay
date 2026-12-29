//! Сканеры через COM-порт: USB COM, RS232, Bluetooth SPP. Переподключение автоматическое.
use super::{Shared, Splitter};
use serialport::{DataBits, Parity, SerialPortType};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

/// Имя порта и описание для списка в настройках.
pub fn list() -> Vec<(String, String)> {
    serialport::available_ports().unwrap_or_default().into_iter().map(|p| {
        let kind = match p.port_type {
            SerialPortType::UsbPort(u) => u.product.unwrap_or_else(|| "USB COM".into()),
            SerialPortType::BluetoothPort => "Bluetooth SPP".into(),
            SerialPortType::PciPort => "RS232".into(),
            SerialPortType::Unknown => "COM".into(),
        };
        (p.port_name, kind)
    }).collect()
}

pub fn run(s: Arc<Shared>, port: String) {
    let c = s.cfg.clone();
    let bits = if c.data_bits == 7 { DataBits::Seven } else { DataBits::Eight };
    let parity = match c.parity { 1 => Parity::Odd, 2 => Parity::Even, _ => Parity::None };
    while !s.stopped() {
        let opened = serialport::new(&port, c.baud.max(300) as u32).data_bits(bits).parity(parity)
            .timeout(Duration::from_millis(100)).open();
        let mut dev = match opened {
            Ok(d) => d,
            Err(e) => {
                s.set_status(&port, format!("нет связи: {e}"));
                s.sleep(2000);
                continue;
            }
        };
        let _ = dev.write_data_terminal_ready(true);
        let _ = dev.write_request_to_send(true);
        s.set_status(&port, "подключён");
        let (mut sp, mut buf) = (Splitter::default(), [0u8; 512]);
        while !s.stopped() {
            match dev.read(&mut buf) {
                Ok(0) => std::thread::sleep(Duration::from_millis(20)),
                Ok(n) => sp.push(&buf[..n]).iter().for_each(|x| s.raw(x, &port)),
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    if let Some(x) = sp.flush() { s.raw(&x, &port) }
                }
                Err(e) => {
                    s.set_status(&port, format!("связь потеряна: {e}"));
                    break;
                }
            }
        }
        drop(dev);
        s.sleep(1000);
    }
}
