//! Servidor local con formularios para probar el gestor de contrasenas extremo a extremo.
//! Uso: `cargo run -p rsmium --example formulario_prueba -- <puerto> <segundos>`: escucha solo en
//! 127.0.0.1 y termina a los `segundos`.
//! Rutas: `/login` (usuario y contrasena), `/entrar` (respuesta del envio: el titulo dice que
//! llego, sin mostrar la contrasena), `/registro` (contrasena nueva con confirmacion), `/cambio`,
//! `/direccion` y `/marco` (el formulario de `/login` dentro de un marco de otro origen).
#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

const LOGIN: &str = r#"<!doctype html><html lang="es"><head><meta charset="utf-8"><title>Entrar</title>
<style>body{font:16px sans-serif;margin:40px}input{display:block;margin:8px 0 16px;width:260px;height:28px;font-size:16px}</style></head>
<body><h1>Entrar en el sitio de prueba</h1>
<form method="post" action="/entrar">
<label>Usuario<input name="usuario" id="usuario" autocomplete="username"></label>
<label>Contraseña<input type="password" name="clave" id="clave"></label>
<button>Entrar</button></form></body></html>"#;

const SIGNUP: &str = r#"<!doctype html><html lang="es"><head><meta charset="utf-8"><title>Registro</title>
<style>body{font:16px sans-serif;margin:40px}input{display:block;margin:8px 0 16px;width:260px;height:28px;font-size:16px}</style></head>
<body><h1>Crear cuenta</h1>
<form method="post" action="/entrar">
<label>Usuario<input name="usuario" autocomplete="username"></label>
<label>Contraseña nueva<input type="password" name="clave" autocomplete="new-password"></label>
<label>Repítela<input type="password" name="clave2" autocomplete="new-password"></label>
<button>Crear</button></form></body></html>"#;

const ADDRESS: &str = r#"<!doctype html><html lang="es"><head><meta charset="utf-8"><title>Envío</title>
<style>body{font:16px sans-serif;margin:40px}input{display:block;margin:8px 0 16px;width:260px;height:28px;font-size:16px}</style></head>
<body><h1>Dirección de envío</h1>
<form method="post" action="/entrar">
<label>Nombre<input name="nombre" autocomplete="name"></label>
<label>Dirección<input name="direccion" autocomplete="street-address"></label>
<label>Ciudad<input name="ciudad"></label>
<label>Código postal<input name="cp" autocomplete="postal-code"></label>
<label>Tarjeta<input name="tarjeta" autocomplete="cc-number"></label>
</form></body></html>"#;

fn field(body: &str, name: &str) -> String {
    body.split('&').find_map(|kv| kv.strip_prefix(&format!("{name}="))).map(|v| v.replace('+', " ")).unwrap_or_default()
}

fn main() {
    let port: u16 = std::env::args().nth(1).and_then(|p| p.parse().ok()).unwrap_or(8766);
    let secs: u64 = std::env::args().nth(2).and_then(|p| p.parse().ok()).unwrap_or(120);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(secs));
        std::process::exit(0);
    });
    let l = TcpListener::bind(("127.0.0.1", port)).expect("puerto");
    println!("escuchando en 127.0.0.1:{port}");
    for s in l.incoming() {
        let Ok(mut s) = s else { continue };
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut b = [0u8; 4096];
            let head_end = loop {
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
                match s.read(&mut b) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&b[..n]),
                }
                if buf.first() == Some(&0x16) || buf.len() > 65536 {
                    return;
                }
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let len = head
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                .unwrap_or(0)
                .min(65536);
            while buf.len() < head_end + len {
                match s.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&b[..n]),
                }
            }
            let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
            let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
            let page = match path.as_str() {
                "/login" => LOGIN.to_string(),
                "/registro" => SIGNUP.to_string(),
                "/direccion" => ADDRESS.to_string(),
                "/marco" => format!(
                    "<!doctype html><title>Marco</title><h1>Marco de otro origen</h1><iframe src=\"http://localhost:{port}/login\" width=500 height=400></iframe>"
                ),
                "/entrar" => {
                    let user = field(&body, "usuario");
                    let n = field(&body, "clave").chars().count();
                    format!(
                        "<!doctype html><meta charset=utf-8><title>Recibido {user} con clave de {n}</title><h1>Recibido: {user}, clave de {n} caracteres</h1>"
                    )
                }
                _ => "<!doctype html><title>no encontrado</title>".into(),
            };
            let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
            let _ = s.write_all(out.as_bytes());
        });
    }
}
