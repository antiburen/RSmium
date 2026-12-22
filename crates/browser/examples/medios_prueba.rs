//! Genera un video de prueba y lo sirve para medir la reproduccion.
//! Uso: `cargo run --release -p rsmium --example medios_prueba -- <archivo.mp4> <puerto>
//! [ancho alto fps segundos [hevc]]`. Escucha solo en 127.0.0.1 y admite peticiones de rango.
//! Rutas: `/` (video en bucle y en silencio a su tamano), `/controles`, `/v.mp4` y `/salir`.
#![forbid(unsafe_code)]

use rsm_sys::media::{MediaWriter, TICKS_PER_SECOND};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::path::Path;

fn generate(path: &Path, (w, h, fps, seconds): (u32, u32, u32, u32), hevc: bool) -> std::io::Result<()> {
    let (mut out, v) = if hevc {
        // Windows no trae codificador HEVC por software: el de la GPU.
        let mut out = MediaWriter::create_with_hardware(path)?;
        let v = out.add_hevc(w, h, fps, 8_000_000)?;
        (out, v)
    } else {
        let mut out = MediaWriter::create(path)?;
        let v = out.add_h264(w, h, fps, 8_000_000)?;
        (out, v)
    };
    let a = out.add_aac(48_000, 2)?;
    let dur = TICKS_PER_SECOND / i64::from(fps);
    let (wu, hu) = (w as usize, h as usize);
    let mut frame = vec![0u8; wu * hu * 3 / 2];
    let mut s = 0x1234_5678_9ABC_DEF1u64;
    for f in 0..fps * seconds {
        // Degradado que se mueve, ruido de baja amplitud y un cuadro que recorre la imagen.
        for y in 0..hu {
            let row = &mut frame[y * wu..(y + 1) * wu];
            for (x, p) in row.iter_mut().enumerate() {
                s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                *p = 60 + (((x + y * 2 + f as usize * 6) / 8) & 127) as u8 + ((s >> 60) as u8 & 7);
            }
        }
        let (bx, by) = (f as usize * 9 % (wu - 200), hu / 3);
        for y in by..by + 160 {
            frame[y * wu + bx..y * wu + bx + 200].fill(230);
        }
        for (i, c) in frame[wu * hu..].as_chunks_mut::<2>().0.iter_mut().enumerate() {
            *c = [(100 + (i / 4 + f as usize) % 56) as u8, (110 + (i / 900) % 40) as u8];
        }
        out.write(v, &frame, i64::from(f) * dur, dur)?;
        let per = 48_000 / fps;
        let pcm: Vec<u8> = (f * per..(f + 1) * per)
            .flat_map(|i| {
                let b = (((f64::from(i) / 48_000.0 * 330.0 * std::f64::consts::TAU).sin() * 8_000.0) as i16).to_le_bytes();
                [b[0], b[1], b[0], b[1]]
            })
            .collect();
        out.write(a, &pcm, i64::from(f) * dur, dur)?;
    }
    out.finish()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = args.first().cloned().unwrap_or_else(|| "prueba.mp4".into());
    let port: u16 = args.get(1).and_then(|p| p.parse().ok()).unwrap_or(8766);
    let n = |i: usize, d: u32| args.get(i).and_then(|v| v.parse().ok()).unwrap_or(d);
    let size = (n(2, 1920), n(3, 1080), n(4, 30), n(5, 30));
    if !Path::new(&file).exists() {
        generate(Path::new(&file), size, args.get(6).is_some_and(|c| c == "hevc")).expect("generar");
    }
    let l = TcpListener::bind(("127.0.0.1", port)).expect("puerto");
    println!("escuchando en 127.0.0.1:{port}");
    for s in l.incoming() {
        let Ok(mut s) = s else { continue };
        let file = file.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut b = [0u8; 4096];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut b) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&b[..n]),
                }
                if buf.first() == Some(&0x16) || buf.len() > 65_536 {
                    return;
                }
            }
            let req = String::from_utf8_lossy(&buf).to_string();
            let path = req.split_whitespace().nth(1).unwrap_or("/");
            let (w, h, ..) = size;
            let html = |attrs: &str| {
                format!(
                    "<!DOCTYPE html><title>medios</title><body style='margin:0;background:#222'><video {attrs} src=/v.mp4 width={w} height={h} style='display:block'></video>"
                )
            };
            let page = match path {
                "/" => Some(html("muted autoplay loop")),
                "/controles" => Some(html("controls muted autoplay loop")),
                "/salir" => std::process::exit(0),
                "/v.mp4" => None,
                _ => {
                    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
            };
            if let Some(p) = page {
                let _ = s
                    .write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{p}", p.len()).as_bytes());
                return;
            }
            let Ok(mut f) = std::fs::File::open(&file) else { return };
            let len = f.metadata().map_or(0, |m| m.len());
            let from = req
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string))
                .and_then(|r| r.split('-').next()?.parse::<u64>().ok())
                .filter(|r| *r < len);
            let head = match from {
                Some(r) => format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {r}-{}/{len}\r\n", len - 1),
                None => "HTTP/1.1 200 OK\r\n".to_string(),
            };
            let at = from.unwrap_or(0);
            let _ = f.seek(SeekFrom::Start(at));
            let head = format!("{head}Content-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", len - at);
            let _ = s.write_all(head.as_bytes());
            let _ = std::io::copy(&mut f, &mut s);
        });
    }
}
