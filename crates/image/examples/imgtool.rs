//! Herramienta de pruebas.
//!   imgtool info <archivo>
//!   imgtool decode <archivo> <salida.rgba> [denominador]   (imprime "ancho alto completo")
//!   imgtool anim <archivo> <prefijo>                       (escribe <prefijo>N.rgba, imprime retardos)
//!   imgtool bench <archivo> [repeticiones]
//!   imgtool benchdir <directorio> [repeticiones]           (todas las imagenes: MP/s y errores)
//!   imgtool compare <a> <b>                                (PSNR en dB entre dos imagenes del mismo tamano)
//!   imgtool png <ancho> <alto> <entrada.rgba> <salida.png>
#![forbid(unsafe_code)]
use rsm_image::*;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let lim = Limits::default();
    match a.get(1).map(String::as_str) {
        Some("info") => {
            let d = std::fs::read(&a[2]).unwrap_or_default();
            println!("{:?}", read_info(&d));
        }
        Some("decode") => {
            let d = std::fs::read(&a[2]).unwrap_or_default();
            let den: u8 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(1);
            match decode_scaled(&d, &lim, den) {
                Ok(img) => {
                    println!("{} {} {}", img.width, img.height, img.complete as u8);
                    std::fs::write(&a[3], &img.rgba).unwrap_or_default();
                }
                Err(e) => println!("ERROR {e:?}"),
            }
        }
        Some("anim") => {
            let d = std::fs::read(&a[2]).unwrap_or_default();
            let mut an = match Animation::new(&d, &lim) {
                Ok(x) => x,
                Err(e) => {
                    println!("ERROR {e:?}");
                    return;
                }
            };
            println!("{} {} loops {}", an.width(), an.height(), an.loop_count());
            let mut n = 0;
            while let Ok(Some(f)) = an.next_frame() {
                println!("delay {}", f.delay_ms);
                std::fs::write(format!("{}{}.rgba", a[3], n), f.rgba).unwrap_or_default();
                n += 1;
                if n > 500 {
                    break;
                }
            }
        }
        Some("bench") => {
            let d = std::fs::read(&a[2]).unwrap_or_default();
            let reps: u32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(5);
            let t = Instant::now();
            let mut px = 0u64;
            for _ in 0..reps {
                if let Ok(i) = decode(&d, &lim) {
                    px += i.width as u64 * i.height as u64;
                }
            }
            let s = t.elapsed().as_secs_f64();
            println!("{:.1} MP/s ({} bytes de entrada, {:.1} ms por imagen)", px as f64 / s / 1e6, d.len(), s * 1000.0 / reps as f64);
        }
        Some("benchdir") => {
            let reps: u32 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(3);
            let mut names: Vec<_> = std::fs::read_dir(&a[2]).map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).collect()).unwrap_or_default();
            names.sort();
            let (mut px, mut secs, mut bytes, mut ok) = (0u64, 0f64, 0u64, 0u32);
            let mut errors = std::collections::BTreeMap::<String, u32>::new();
            for p in names {
                let d = std::fs::read(&p).unwrap_or_default();
                if detect(&d).is_none() {
                    continue;
                }
                match decode(&d, &lim) {
                    Ok(i) => {
                        let t = Instant::now();
                        for _ in 0..reps {
                            let _ = decode(&d, &lim);
                        }
                        secs += t.elapsed().as_secs_f64();
                        px += i.width as u64 * i.height as u64 * reps as u64;
                        bytes += d.len() as u64 * reps as u64;
                        ok += 1;
                    }
                    Err(e) => *errors.entry(format!("{e:?}")).or_default() += 1,
                }
            }
            println!(
                "{ok} imagenes: {:.1} MP/s, {:.1} ns/px, {:.2} ms/KB",
                px as f64 / secs / 1e6,
                secs * 1e9 / px as f64,
                secs * 1e3 / (bytes as f64 / 1024.0)
            );
            for (e, n) in errors {
                println!("  {n} con {e}");
            }
        }
        Some("compare") => {
            let x = decode(&std::fs::read(&a[2]).unwrap_or_default(), &lim);
            let y = decode(&std::fs::read(&a[3]).unwrap_or_default(), &lim);
            match (x, y) {
                (Ok(a), Ok(b)) if (a.width, a.height) == (b.width, b.height) => {
                    let se: f64 = a.rgba.iter().zip(&b.rgba).map(|(x, y)| (*x as f64 - *y as f64).powi(2)).sum();
                    let db = if se == 0.0 { 99.0 } else { 10.0 * (255.0f64.powi(2) * a.rgba.len() as f64 / se).log10() };
                    println!("{db:.1} dB {}x{}", a.width, a.height);
                }
                (Ok(a), Ok(b)) => println!("TAMANO {}x{} {}x{}", a.width, a.height, b.width, b.height),
                (a, b) => println!("ERROR {:?} {:?}", a.err(), b.err()),
            }
        }
        Some("png") => {
            let (w, h): (u32, u32) = (a[2].parse().unwrap_or(0), a[3].parse().unwrap_or(0));
            let d = std::fs::read(&a[4]).unwrap_or_default();
            let t = Instant::now();
            let r = encode_png(w, h, &d, PixelFormat::Straight);
            eprintln!("codificado en {:?}", t.elapsed());
            if let Ok(p) = r {
                std::fs::write(&a[5], p).unwrap_or_default();
            }
        }
        _ => eprintln!("uso: imgtool info|decode|anim|bench|png ..."),
    }
}
