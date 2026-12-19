//! Lo que ganaria la GPU, medido: coste por fotograma de presentar una superficie a pantalla
//! completa por GDI (lo actual) frente a DirectComposition, y CPU de decodificar H.264 por
//! software frente a DXVA.
//!
//! Uso: `cargo run --release -p rsm-sys --example medir_gpu -- [video.mp4]`. Sin archivo genera
//! un H.264 de 1080p30 a 8 Mb/s con contenido en movimiento y ruido. Abre una ventana propia sin
//! activarla durante unos segundos y la cierra al acabar.

use rsm_sys::gpu::{Device, Driver, Presenter, Program};
use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, MediaWriter, StreamKind, TICKS_PER_SECOND};
use rsm_sys::process::{cpu_cycles, current_process, cycles_per_second};
use rsm_sys::window::{Event, EventLoop, Frame, Window, WindowAttributes};
use std::sync::Arc;
use std::time::{Duration, Instant};

const FRAMES: u32 = 240;

struct Mem(Vec<u8>);

impl ByteSource for Mem {
    fn len(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = (pos as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - pos);
        buf[..n].copy_from_slice(&self.0[pos..pos + n]);
        Ok(n)
    }
    fn read_ready(&self, pos: u64, buf: &mut [u8]) -> Option<usize> {
        self.read_at(pos, buf).ok()
    }
}

fn hz() -> f64 {
    static HZ: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *HZ.get_or_init(|| cycles_per_second().unwrap())
}

/// Ms de CPU de todo el proceso (por ciclos, exacto) desde `c0`.
fn cpu_ms(c0: u64) -> f64 {
    (cpu_cycles(current_process()).unwrap() - c0) as f64 / hz() * 1000.0
}

/// Por fotograma de `f`, en ms: CPU de este proceso (todos sus hilos, tambien los del
/// controlador) y reloj. No incluye lo que gasta el compositor de ventanas (DWM).
fn measure(frames: u32, mut f: impl FnMut(u32)) -> (f64, f64) {
    let c0 = cpu_cycles(current_process()).unwrap();
    let t0 = Instant::now();
    for i in 0..frames {
        f(i);
    }
    (cpu_ms(c0) / f64::from(frames), t0.elapsed().as_secs_f64() * 1000.0 / f64::from(frames))
}

fn presentation() {
    let el = EventLoop::new().unwrap();
    let attrs = WindowAttributes {
        title: "rsm-medir-gpu".into(),
        size: (1920, 1080),
        position: Some((0, 0)),
        visible: true,
        activate: false,
        ..WindowAttributes::default()
    };
    let win = Window::new(&el, &attrs).unwrap();
    let (w, h) = win.inner_size();
    let mut pixels = vec![0xFF20_4060u32; (w * h) as usize];
    let dev = Device::create(Driver::Hardware, false).or_else(|_| Device::create(Driver::Warp, false)).unwrap();
    println!("superficie {w}x{h}, adaptador {:?}", dev.adapter().map(|a| a.description));
    let program = Program::blit(&dev).unwrap();
    let resident = dev.create_texture(w, h).unwrap();
    let bytes = |p: &[u32]| -> Vec<u8> { p.iter().flat_map(|v| v.to_le_bytes()).collect() };
    dev.upload(&resident, &bytes(&pixels), w as usize * 4).unwrap();
    let mut results: Vec<(&str, (f64, f64))> = Vec::new();
    let mut phase = 0;
    let timer = el.set_timer(Duration::from_millis(50)).unwrap();
    let mut presenter: Option<Presenter> = None;
    el.run(|e| {
        if !matches!(e, Event::Timer(_)) {
            return;
        }
        match phase {
            0 => {
                // Lo actual: copiar el fotograma entero a la DIB de la ventana y BitBlt.
                let r = measure(FRAMES, |i| {
                    let n = pixels.len();
                    pixels[(i as usize * 4099) % n] ^= 0x00FF_FFFF;
                    win.present(&Frame { width: w, height: h, stride: w as usize, pixels: &pixels }, &[]).unwrap();
                    let _ = el.wait_for_vblank();
                });
                results.push(("GDI: copia a la DIB + BitBlt", r));
            }
            1 => {
                let r = measure(FRAMES, |_| {
                    let _ = el.wait_for_vblank();
                });
                results.push(("nada (solo esperar al refresco)", r));
                presenter = Some(Presenter::new(&dev, &win, w, h).unwrap());
            }
            2 => {
                let p = presenter.as_ref().unwrap();
                let mut px = bytes(&pixels);
                let r = measure(FRAMES, |i| {
                    let n = px.len();
                    px[(i as usize * 4099 * 4) % n] ^= 0xFF;
                    let back = p.back_buffer().unwrap();
                    dev.upload(&back, &px, w as usize * 4).unwrap();
                    p.present(true).unwrap();
                });
                results.push(("DirectComposition: subir 8 MB + presentar", r));
            }
            3 => {
                let p = presenter.as_ref().unwrap();
                let r = measure(FRAMES, |_| {
                    let back = p.back_buffer().unwrap();
                    dev.copy(&back, &resident).unwrap();
                    p.present(true).unwrap();
                });
                results.push(("DirectComposition: textura ya en la GPU (copia) + presentar", r));
            }
            4 => {
                let p = presenter.as_ref().unwrap();
                let r = measure(FRAMES, |_| {
                    let back = p.back_buffer().unwrap();
                    dev.draw(&program, &resident, &back).unwrap();
                    p.present(true).unwrap();
                });
                results.push(("DirectComposition: sombreador (componer) + presentar", r));
            }
            _ => el.exit(),
        }
        phase += 1;
    })
    .unwrap();
    el.kill_timer(timer);
    drop(presenter);
    drop(win);
    println!("\nPresentar {w}x{h}, {FRAMES} fotogramas al ritmo del monitor:");
    println!("  {:<62} {:>8} {:>8}", "ms por fotograma", "CPU", "reloj");
    for (name, (cpu, wall)) in results {
        println!("  {name:<62} {cpu:8.3} {wall:8.2}");
    }
}

fn make_video() -> Vec<u8> {
    let (w, h, n) = (1920usize, 1080usize, 300u32);
    let dir = std::env::temp_dir().join(format!("rsm-medir-gpu-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("video.mp4");
    let mut wr = MediaWriter::create(&path).unwrap();
    let v = wr.add_h264(w as u32, h as u32, 30, 8_000_000).unwrap();
    let dur = TICKS_PER_SECOND / 30;
    let mut seed = 0x1234_5678u32;
    let mut frame = vec![128u8; w * h * 3 / 2];
    for f in 0..n {
        let s = f as usize * 6;
        for y in 0..h {
            for x in 0..w {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 27) as usize;
                frame[y * w + x] = (((x + s) ^ (y + s / 2)) as u8 & 0xF0).wrapping_add(noise as u8);
            }
        }
        for i in 0..w * h / 4 {
            frame[w * h + 2 * i] = (96 + ((i + s) / 512) % 64) as u8;
            frame[w * h + 2 * i + 1] = (160 - ((i / w + f as usize) % 64)) as u8;
        }
        wr.write(v, &frame, i64::from(f) * dur, dur).unwrap();
    }
    wr.finish().unwrap();
    let data = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
    data
}

fn decode(data: &[u8], device: Option<&Device>) -> (u32, f64, f64) {
    let demux = Demuxer::open(Arc::new(Mem(data.to_vec())), Container::Mp4, Duration::from_secs(20)).unwrap();
    let v = demux.streams().iter().find(|s| s.kind == StreamKind::Video).map(|s| s.index).unwrap();
    demux.select(v, true).unwrap();
    let mut dec = match device {
        Some(d) => demux.video_decoder_gpu(v, d).unwrap(),
        None => demux.video_decoder(v).unwrap(),
    };
    let c0 = cpu_cycles(current_process()).unwrap();
    let t0 = Instant::now();
    let mut frames = 0u32;
    loop {
        match demux.read().unwrap() {
            Demuxed::Packet(p) => loop {
                let pushed = dec.push(&p).unwrap();
                while dec.pull().unwrap().is_some() {
                    frames += 1;
                }
                if pushed {
                    break;
                }
            },
            Demuxed::StreamEnd(_) => break,
            _ => {}
        }
    }
    dec.drain();
    while dec.pull().unwrap().is_some() {
        frames += 1;
    }
    let n = f64::from(frames.max(1));
    (frames, cpu_ms(c0) / n, t0.elapsed().as_secs_f64() * 1000.0 / n)
}

fn decoding(file: Option<String>) {
    let data = match file {
        Some(f) => std::fs::read(f).unwrap(),
        None => {
            println!("\ngenerando H.264 1080p30 de 10 s...");
            make_video()
        }
    };
    println!("video de {:.1} MB", data.len() as f64 / 1e6);
    let mut rows = Vec::new();
    for _ in 0..3 {
        rows.push(("software", decode(&data, None)));
        if let Ok(dev) = Device::create(Driver::Hardware, true) {
            rows.push(("DXVA", decode(&data, Some(&dev))));
        }
    }
    println!("\nDecodificar lo mas rapido posible (3 tandas), sin copiar los fotogramas:");
    for (name, (n, cpu, wall)) in rows {
        println!("  {name:<9} {n} fotogramas  CPU {cpu:6.3} ms/fotograma ({:5.2} % de un nucleo a 30 fps)  reloj {wall:5.2} ms", cpu * 30.0 / 10.0);
    }
}

fn main() {
    let file = std::env::args().nth(1);
    for _ in 0..3 {
        presentation();
    }
    decoding(file);
}
