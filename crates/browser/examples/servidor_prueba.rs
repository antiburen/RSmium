//! Servidor HTTP local para probar el navegador extremo a extremo.
//! Uso: `cargo run -p rsmium --example servidor_prueba -- <puerto> [ip...]` (por defecto 127.0.0.1;
//! varias IP de bucle local, como 127.0.0.2, sirven como sitios distintos).
//! Rutas: `/`, `/texto.txt`, `/imagen.png`, `/descarga.zip`, `/largo.txt`, `/lento`.
#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

fn png() -> Vec<u8> {
    let (w, h) = (160u32, 90u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, 200, 255]);
        }
    }
    rsm_image::encode_png(w, h, &rgba, rsm_image::PixelFormat::Straight).unwrap_or_default()
}

fn main() {
    let port: u16 = std::env::args().nth(1).and_then(|p| p.parse().ok()).unwrap_or(8765);
    let mut ips: Vec<String> = std::env::args().skip(2).collect();
    if ips.is_empty() {
        ips.push("127.0.0.1".into());
    }
    let handles: Vec<_> = ips.into_iter().map(|ip| std::thread::spawn(move || serve(&ip, port))).collect();
    for h in handles {
        let _ = h.join();
    }
}

fn serve(ip: &str, port: u16) {
    let l = TcpListener::bind((ip, port)).expect("puerto");
    println!("escuchando en {ip}:{port}");
    for s in l.incoming() {
        let Ok(mut s) = s else { continue };
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut b = [0u8; 4096];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut b) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&b[..n]),
                }
                // Un ClientHello de TLS (HTTPS primero): este servidor solo habla HTTP.
                if buf.first() == Some(&0x16) || buf.len() > 65536 {
                    return;
                }
            }
            let req = String::from_utf8_lossy(&buf).to_string();
            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
            let mut extra = String::new();
            let (ct, body): (&str, Vec<u8>) = match path.as_str() {
                "/" => (
                    "text/html; charset=utf-8",
                    "<!doctype html>\n<html lang=\"es\">\n<head>\n  <meta charset=\"utf-8\">\n  <title>Página de prueba local</title>\n</head>\n<body>\n  <h1>Hola desde el servidor local</h1>\n  <p>Esta página la sirve servidor_prueba en 127.0.0.1 por HTTP sin cifrar.</p>\n  <a href=\"/texto.txt\">Texto</a> · <a href=\"/imagen.png\">Imagen</a>\n</body>\n</html>\n"
                        .as_bytes()
                        .to_vec(),
                ),
                "/texto.txt" => ("text/plain; charset=utf-8", "Texto plano de prueba.\nSegunda línea con acentos: áéíóú ñ.\n\tTercera con tabulador.\n".as_bytes().to_vec()),
                "/imagen.png" => ("image/png", png()),
                "/descarga.zip" => {
                    extra = "Content-Disposition: attachment; filename=\"archivo de prueba.zip\"\r\n".into();
                    ("application/zip", vec![0x50, 0x4B, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
                }
                "/largo.txt" => ("text/plain", (0..3000).map(|i| format!("Línea {i}: el veloz murciélago hindú comía feliz cardillo y kiwi.\n")).collect::<String>().into_bytes()),
                "/lento" => {
                    std::thread::sleep(Duration::from_secs(20));
                    ("text/plain", b"por fin".to_vec())
                }
                _ => ("text/plain", b"no encontrado".to_vec()),
            };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n", body.len());
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(&body);
        });
    }
}
