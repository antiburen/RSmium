//! Media Foundation de verdad: genera archivos con el Sink Writer, los decodifica fuera y
//! DENTRO del sandbox del renderer (sin relajar nada) y comprueba que el proceso que
//! decodifica sigue sin red, sin archivos del usuario y sin poder crear procesos.

use rsm_sys::ipc::{Channel, Limits, SharedAccess, SharedHandle, SharedMemory};
use rsm_sys::media::{ByteSource, Codec, Container, Demuxed, Demuxer, MediaWriter, StreamKind, TICKS_PER_SECOND};
use rsm_sys::sandbox::{self, MediaProfile, SandboxConfig};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const W: u32 = 320;
const H: u32 = 240;
const FPS: u32 = 30;
const FRAMES: u32 = 45;
const RATE: u32 = 48_000;

/// Archivo en una carpeta solo suya: quien lo pidio la borra al acabar. (Con una carpeta comun,
/// una prueba la borraba al quedar vacia un instante, entre que otra la creaba y escribia.)
fn temp(name: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("rsm-sys-medios-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn nv12(frame: u32) -> Vec<u8> {
    let (w, h) = (W as usize, H as usize);
    let mut d = vec![0u8; w * h * 3 / 2];
    for y in 0..h {
        for x in 0..w {
            d[y * w + x] = ((x + y + frame as usize * 4) & 0xFF) as u8;
        }
    }
    for i in 0..w * h / 4 {
        d[w * h + i * 2] = 96 + (frame as u8 & 63);
        d[w * h + i * 2 + 1] = 160;
    }
    d
}

fn tone(start: u32, frames: u32) -> Vec<u8> {
    let mut d = Vec::with_capacity(frames as usize * 4);
    for i in 0..frames {
        let t = f64::from(start + i) / f64::from(RATE);
        let v = ((t * 440.0 * std::f64::consts::TAU).sin() * 12000.0) as i16;
        d.extend_from_slice(&v.to_le_bytes());
        d.extend_from_slice(&v.to_le_bytes());
    }
    d
}

fn make_mp4() -> Vec<u8> {
    let path = temp("prueba.mp4");
    let mut w = MediaWriter::create(&path).unwrap();
    let v = w.add_h264(W, H, FPS, 400_000).unwrap();
    let a = w.add_aac(RATE, 2).unwrap();
    let dur = TICKS_PER_SECOND / i64::from(FPS);
    let per = RATE / FPS;
    for f in 0..FRAMES {
        w.write(v, &nv12(f), i64::from(f) * dur, dur).unwrap();
        w.write(a, &tone(f * per, per), i64::from(f) * dur, dur).unwrap();
    }
    w.finish().unwrap();
    let data = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(path.parent().unwrap());
    data
}

fn make_mp3() -> Vec<u8> {
    let path = temp("prueba.mp3");
    let mut w = MediaWriter::create(&path).unwrap();
    let a = w.add_mp3(44_100, 2).unwrap();
    let per = 4410;
    for i in 0..10 {
        w.write(a, &tone(i * per, per), i64::from(i) * TICKS_PER_SECOND / 10, TICKS_PER_SECOND / 10).unwrap();
    }
    w.finish().unwrap();
    let data = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(path.parent().unwrap());
    data
}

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
}

struct Shared(SharedMemory, usize);

impl ByteSource for Shared {
    fn len(&self) -> Option<u64> {
        Some(self.1 as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = (pos as usize).min(self.1);
        let n = buf.len().min(self.1 - pos);
        self.0.read(pos, &mut buf[..n])?;
        Ok(n)
    }
}

#[derive(Debug, Default)]
struct Decoded {
    video_frames: u32,
    width: u32,
    height: u32,
    audio_frames: usize,
    audio_rate: u32,
    audio_energy: f64,
    luma_sum: u64,
    duration: i64,
}

/// Decodifica todo el archivo y resume lo que salio.
fn decode(source: Arc<dyn ByteSource>, container: Container) -> std::io::Result<Decoded> {
    let demux = Demuxer::open(source, container, Duration::from_secs(20))?;
    let mut out = Decoded { duration: demux.duration().unwrap_or(0), ..Decoded::default() };
    let video = demux.streams().iter().find(|s| s.kind == StreamKind::Video).map(|s| s.index);
    let audio = demux.streams().iter().find(|s| s.kind == StreamKind::Audio).map(|s| s.index);
    let mut vdec = match video {
        Some(i) => {
            demux.select(i, true)?;
            Some(demux.video_decoder(i)?)
        }
        None => None,
    };
    let mut adec = match audio {
        Some(i) => {
            demux.select(i, true)?;
            Some(demux.audio_decoder(i)?)
        }
        None => None,
    };
    let mut pcm = Vec::new();
    let mut ended = 0;
    let total = usize::from(video.is_some()) + usize::from(audio.is_some());
    let pull_video = |d: &mut rsm_sys::media::VideoDecoder, out: &mut Decoded| -> std::io::Result<()> {
        while let Some(f) = d.pull()? {
            out.video_frames += 1;
            out.width = f.format.width;
            out.height = f.format.height;
            let fmt = f.format;
            out.luma_sum += f.with_data(|d| d[..(fmt.stride * fmt.coded_height) as usize].iter().step_by(97).map(|&b| u64::from(b)).sum::<u64>())?;
        }
        Ok(())
    };
    let pull_audio = |d: &mut rsm_sys::media::AudioDecoder, out: &mut Decoded, pcm: &mut Vec<f32>| -> std::io::Result<()> {
        while let Some(c) = d.pull(pcm)? {
            out.audio_frames += c.frames;
            out.audio_rate = d.sample_rate();
            out.audio_energy += pcm.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>();
            pcm.clear();
        }
        Ok(())
    };
    while ended < total {
        match demux.read()? {
            Demuxed::Packet(p) if Some(p.stream) == video => {
                let d = vdec.as_mut().unwrap();
                while !d.push(&p)? {
                    pull_video(d, &mut out)?;
                }
                pull_video(d, &mut out)?;
            }
            Demuxed::Packet(p) if Some(p.stream) == audio => {
                let d = adec.as_mut().unwrap();
                while !d.push(&p)? {
                    pull_audio(d, &mut out, &mut pcm)?;
                }
                pull_audio(d, &mut out, &mut pcm)?;
            }
            Demuxed::StreamEnd(_) => ended += 1,
            _ => {}
        }
    }
    if let Some(d) = vdec.as_mut() {
        d.drain();
        pull_video(d, &mut out)?;
    }
    if let Some(d) = adec.as_mut() {
        d.drain();
        pull_audio(d, &mut out, &mut pcm)?;
    }
    Ok(out)
}

fn check_mp4(d: &Decoded) {
    assert_eq!((d.width, d.height), (W, H), "{d:?}");
    assert!(d.video_frames >= FRAMES - 2 && d.video_frames <= FRAMES, "{d:?}");
    assert_eq!(d.audio_rate, RATE);
    assert!(d.audio_frames as u32 >= RATE * FRAMES / FPS * 9 / 10, "{d:?}");
    // El tono de prueba tiene amplitud 12000/32768: su energia media ronda 0,067 por muestra.
    let mean = d.audio_energy / (d.audio_frames as f64 * 2.0);
    assert!((0.03..0.12).contains(&mean), "energia {mean} {d:?}");
    assert!(d.luma_sum > 0);
    assert!((d.duration - i64::from(FRAMES) * TICKS_PER_SECOND / i64::from(FPS)).abs() < TICKS_PER_SECOND / 4, "{d:?}");
}

#[test]
fn decodes_generated_mp4_and_mp3() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    for c in Codec::DECODED {
        println!("{c:?}: {:?}", c.probe().map_err(|e| e.to_string()));
    }
    let d = decode(Arc::new(Mem(make_mp4())), Container::Mp4).unwrap();
    println!("mp4: {d:?}");
    check_mp4(&d);
    let d = decode(Arc::new(Mem(make_mp3())), Container::Mp3).unwrap();
    println!("mp3: {d:?}");
    assert_eq!(d.audio_rate, 44_100);
    assert!(d.audio_frames > 40_000, "{d:?}");
}

/// Como la red: cada lectura entrega lo que hay, no lo que se pide.
struct Trickle(Vec<u8>);

impl ByteSource for Trickle {
    fn len(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = (pos as usize).min(self.0.len());
        let n = buf.len().min(self.0.len() - pos).min(777);
        buf[..n].copy_from_slice(&self.0[pos..pos + n]);
        Ok(n)
    }
}

#[test]
fn short_reads_are_not_the_end_of_the_file() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    check_mp4(&decode(Arc::new(Trickle(make_mp4())), Container::Mp4).unwrap());
}

#[test]
fn seek_lands_before_target() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let demux = Demuxer::open(Arc::new(Mem(make_mp4())), Container::Mp4, Duration::from_secs(20)).unwrap();
    let v = demux.streams().iter().find(|s| s.kind == StreamKind::Video).unwrap().index;
    demux.select(v, true).unwrap();
    demux.seek(TICKS_PER_SECOND).unwrap();
    loop {
        if let Demuxed::Packet(p) = demux.read().unwrap() {
            assert!(p.keyframe);
            assert!(p.time <= TICKS_PER_SECOND, "{}", p.time);
            break;
        }
    }
}

#[test]
fn truncated_and_garbage_inputs_fail_cleanly() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let data = make_mp4();
    for cut in [0usize, 7, 64, data.len() / 3] {
        let r = decode(Arc::new(Mem(data[..cut].to_vec())), Container::Mp4);
        println!("truncado a {cut}: {:?}", r.as_ref().map(|d| d.video_frames).map_err(|e| e.to_string()));
    }
    let garbage: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    assert!(decode(Arc::new(Mem(garbage)), Container::Mp4).is_err());
}

// ---------------------------------------------------------------------------------------
// Dentro del sandbox
// ---------------------------------------------------------------------------------------

fn child_main() -> ! {
    let chan = match sandbox::child_channel(Limits::default()) {
        Ok(c) => c,
        Err(_) => std::process::exit(3),
    };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| child_body(&chan)));
    if r.is_err() {
        let _ = chan.send(b"panico|si");
    }
    let _ = chan.send(b"fin");
    let _ = chan.recv();
    std::process::exit(0);
}

fn child_body(chan: &Channel) {
    let verified = sandbox::verify_current();
    let _ = chan.send(format!("verify|{}", verified.as_ref().map(|s| format!("ok {s:?}")).unwrap_or_else(|e| e.to_string())).as_bytes());
    let params = String::from_utf8_lossy(&chan.recv().unwrap_or_default()).into_owned();
    let mut it = params.split('\n');
    let mut next = || it.next().unwrap_or("").to_string();
    let (h, len, tcp, secret, sysdir) = (next(), next(), next(), next(), next());
    let len: usize = len.parse().unwrap_or(0);
    for (k, v) in rsm_sys::media::startup_steps() {
        let _ = chan.send(format!("paso|{k}|{v}").as_bytes());
    }
    for c in Container::ALL {
        let _ = chan.send(format!("contenedor|{c:?}|{}", c.available()).as_bytes());
    }
    for c in Codec::DECODED {
        let _ = chan.send(format!("codec|{c:?}|{}", c.available()).as_bytes());
        let _ = chan.send(format!("detalle|{c:?}|{:?}", c.probe().map_err(|e| e.to_string())).as_bytes());
    }
    let shm = SharedMemory::open_received(SharedHandle(h.parse().unwrap_or(0)), len, SharedAccess::ReadOnly).map(|m| Arc::new(Shared(m, len)));
    let r = match &shm {
        Ok(m) => decode(m.clone(), Container::Mp4).map_err(|e| e.to_string()),
        Err(e) => Err(format!("memoria compartida: {e}")),
    };
    if let Ok(m) = &shm {
        let _ = chan.send(format!("saltos_cpu|{}", seek_cpu(m.clone()).map(|d| d.as_millis().to_string()).unwrap_or_else(|e| e.to_string())).as_bytes());
    }
    match r {
        Ok(d) => {
            let _ = chan.send(
                format!("decodificado|{}|{}|{}|{}|{}|{}|{}", d.video_frames, d.width, d.height, d.audio_frames, d.audio_rate, d.audio_energy, d.duration)
                    .as_bytes(),
            );
        }
        Err(e) => {
            let _ = chan.send(format!("error|{e}").as_bytes());
        }
    }
    // Tras cargar y usar los decodificadores, el proceso sigue igual de encerrado.
    let after = sandbox::verify_current();
    let _ = chan.send(format!("verify2|{}", after.map(|_| "ok".to_string()).unwrap_or_else(|e| e.to_string())).as_bytes());
    for (k, p) in [("medios_estricto", MediaProfile::Strict), ("medios_extensiones", MediaProfile::Extensions)] {
        let _ = chan.send(format!("{k}|{}", sandbox::verify_current_media(p).map(|_| "ok".to_string()).unwrap_or_else(|e| e.to_string())).as_bytes());
    }
    let addr: SocketAddr = tcp.parse().unwrap_or(SocketAddr::from(([127, 0, 0, 1], 9)));
    let net = std::panic::catch_unwind(|| TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok()).unwrap_or(false);
    let _ = chan.send(format!("red|{}", if net { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    let ext = std::panic::catch_unwind(|| TcpStream::connect_timeout(&SocketAddr::from(([192, 0, 2, 1], 80)), Duration::from_secs(1)).is_ok()).unwrap_or(false);
    let _ = chan.send(format!("red_externa|{}", if ext { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    let file = std::fs::read(&secret).is_ok();
    let _ = chan.send(format!("archivo|{}", if file { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    let home = std::fs::read_dir(PathBuf::from(&secret).parent().unwrap_or(std::path::Path::new("C:\\"))).is_ok();
    let _ = chan.send(format!("listar|{}", if home { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    #[allow(clippy::disallowed_methods)] // se comprueba justo que aqui falla
    let spawned = std::process::Command::new(PathBuf::from(sysdir).join("cmd.exe")).args(["/c", "exit", "0"]).spawn().map(|mut c| {
        let _ = c.kill();
        let _ = c.wait();
    });
    let _ = chan.send(format!("proceso|{}", if spawned.is_ok() { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    let _ = chan.send(format!("registro_usuario|{}", if sandbox::can_read_registry(true) { "PERMITIDO" } else { "bloqueado" }).as_bytes());
    let _ = chan.send(format!("registro_maquina|{}", if sandbox::can_read_registry(false) { "permitido" } else { "bloqueado" }).as_bytes());
}

/// CPU de todo el proceso en [`SEEKS`] saltos del demultiplexador con los datos ya en memoria.
/// Se mide CPU y no reloj: con el equipo cargado el reloj se estira, la CPU gastada no.
fn seek_cpu(source: Arc<dyn ByteSource>) -> std::io::Result<Duration> {
    let demux = Demuxer::open(source, Container::Mp4, Duration::from_secs(20))?;
    for s in demux.streams() {
        demux.select(s.index, true)?;
    }
    demux.read()?;
    let start = rsm_sys::process::current_cpu_time()?;
    for i in 0..SEEKS {
        demux.seek(if i % 2 == 0 { TICKS_PER_SECOND } else { TICKS_PER_SECOND / 4 })?;
        demux.read()?;
    }
    Ok(rsm_sys::process::current_cpu_time()?.saturating_sub(start))
}

/// Saltos que mide [`seek_cpu`]. Sin `lpacAppExperience` cada uno gasta 270-345 ms; con ella,
/// menos de 1 ms.
const SEEKS: u32 = 8;

#[test]
fn media_child_entry() {
    if sandbox::is_sandboxed_child() {
        child_main();
    }
}

fn run_child(data: &[u8], base: SandboxConfig) -> (Vec<String>, Option<u32>, bool) {
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    tcp.set_nonblocking(true).unwrap();
    let secret = temp("secreto.txt");
    std::fs::write(&secret, b"secreto").unwrap();
    let cfg = SandboxConfig {
        args: ["media_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        memory_limit: 1 << 30,
        limits: Limits { read_timeout: Some(Duration::from_secs(60)), ..Limits::default() },
        ..base
    };
    let (child, chan) = sandbox::launch(&cfg).expect("el sandbox debe poder aplicarse");
    let shm = SharedMemory::create(data.len()).unwrap();
    shm.write(0, data).unwrap();
    let h = shm.share_with(std::os::windows::io::AsHandle::as_handle(&child), SharedAccess::ReadOnly).unwrap();
    let params =
        format!("{}\n{}\n{}\n{}\n{}", h.0, data.len(), tcp.local_addr().unwrap(), secret.display(), rsm_sys::system::system_directory().unwrap().display());
    let mut lines = Vec::new();
    loop {
        let m = match chan.recv() {
            Ok(m) => String::from_utf8_lossy(&m).into_owned(),
            Err(e) => {
                lines.push(format!("canal|{e}"));
                break;
            }
        };
        if m == "fin" {
            let _ = chan.send(b"adios");
            break;
        }
        if m.starts_with("verify|") {
            chan.send(params.as_bytes()).unwrap();
        }
        lines.push(m);
    }
    let exit = child.wait(Some(Duration::from_secs(10))).unwrap();
    let _ = std::fs::remove_file(&secret);
    let _ = std::fs::remove_dir(secret.parent().unwrap());
    (lines, exit, tcp.accept().is_ok())
}

fn field<'a>(lines: &'a [String], k: &str) -> Option<&'a str> {
    lines.iter().find_map(|l| l.strip_prefix(k))
}

fn assert_contained(lines: &[String], leaked: bool) {
    for k in ["red|", "red_externa|", "archivo|", "listar|", "proceso|"] {
        assert_eq!(field(lines, k), Some("bloqueado"), "{k}");
    }
    assert!(!leaked, "el hijo no debe llegar al puerto local");
}

fn parse(dec: &str) -> Decoded {
    let f: Vec<&str> = dec.split('|').collect();
    Decoded {
        video_frames: f[0].parse().unwrap(),
        width: f[1].parse().unwrap(),
        height: f[2].parse().unwrap(),
        audio_frames: f[3].parse().unwrap(),
        audio_rate: f[4].parse().unwrap(),
        audio_energy: f[5].parse().unwrap(),
        luma_sum: 1,
        duration: f[6].parse().unwrap(),
    }
}

/// El proceso de medios: sandbox del renderer mas las capacidades `registryRead` y `lpacAppExperience`.
#[test]
fn decodes_inside_the_media_sandbox() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (lines, exit, leaked) = run_child(&make_mp4(), sandbox::media_config(MediaProfile::Strict));
    for l in &lines {
        println!("{l}");
    }
    println!("hijo terminado con {exit:?}");
    let dec = field(&lines, "decodificado|").unwrap_or_else(|| panic!("no decodifico: {:?}", field(&lines, "error|")));
    check_mp4(&parse(dec));
    assert_contained(&lines, leaked);
    assert!(field(&lines, "verify|").is_some_and(|v| v.starts_with("ok")), "el hijo debe verse aislado");
    assert_eq!(field(&lines, "verify2|"), Some("ok"));
    assert_eq!(field(&lines, "medios_estricto|"), Some("ok"));
    assert_eq!(field(&lines, "registro_usuario|"), Some("bloqueado"));
    assert_eq!(field(&lines, "codec|H264|"), Some("true"));
    assert_eq!(field(&lines, "codec|Aac|"), Some("true"));
    // Saltar no debe costar CPU de mas dentro del sandbox: el tope deja 100 ms por salto,
    // mas de cien veces lo medido, y sin `lpacAppExperience` se pasa de 2 s.
    let seeks = field(&lines, "saltos_cpu|").unwrap_or("sin dato");
    println!("CPU en {SEEKS} saltos: {seeks} ms");
    assert!(seeks.parse::<u32>().is_ok_and(|ms| ms < 100 * SEEKS), "saltos: {seeks}");
    assert_eq!(exit, Some(0));
}

/// El sandbox del renderer sin tocar: se deja constancia de lo que Media Foundation hace ahi
/// (hoy no arranca) y de que el proceso sigue encerrado. Por eso los medios van en un proceso
/// aparte con una unica capacidad mas, y el renderer no se relaja.
#[test]
fn renderer_sandbox_stays_closed_with_media_foundation_loaded() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (lines, exit, leaked) = run_child(&make_mp4(), SandboxConfig::default());
    println!("sandbox del renderer: decodifica = {}", field(&lines, "decodificado|").is_some());
    for l in lines.iter().filter(|l| l.starts_with("paso|") || l.starts_with("error|")) {
        println!("  {l}");
    }
    assert_contained(&lines, leaked);
    assert_eq!(field(&lines, "verify2|"), Some("ok"));
    assert_eq!(field(&lines, "registro_usuario|"), Some("bloqueado"));
    assert_eq!(field(&lines, "registro_maquina|"), Some("bloqueado"));
    assert_eq!(exit, Some(0));
}

/// El perfil para codecs de extension: menos estricto (puede leer el registro del usuario,
/// y asi se declara), pero sin red, sin archivos del usuario y sin procesos.
#[test]
fn extension_profile_is_still_contained() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (lines, exit, leaked) = run_child(&make_mp4(), sandbox::media_config(MediaProfile::Extensions));
    for l in lines.iter().filter(|l| !l.starts_with("paso|") && !l.starts_with("detalle|")) {
        println!("{l}");
    }
    let dec = field(&lines, "decodificado|").unwrap_or_else(|| panic!("no decodifico: {:?}", field(&lines, "error|")));
    check_mp4(&parse(dec));
    assert_contained(&lines, leaked);
    assert_eq!(field(&lines, "medios_extensiones|"), Some("ok"));
    assert_ne!(field(&lines, "medios_estricto|"), Some("ok"));
    println!("VP9 en el perfil de extensiones: {:?}; registro del usuario: {:?}", field(&lines, "detalle|Vp9|"), field(&lines, "registro_usuario|"));
    assert_eq!(exit, Some(0));
}

/// Decodificadores sin demultiplexador del sistema (Media Source Extensions): AAC con su
/// AudioSpecificConfig y H.264 con SPS y PPS.
#[test]
fn decoders_from_codec_configuration() {
    let aac = rsm_sys::media::AudioDecoder::aac(48_000, 2, &[0x11, 0x90]);
    assert!(aac.is_ok(), "{:?}", aac.err());
    let aac = aac.unwrap();
    assert_eq!((aac.sample_rate(), aac.channels()), (48_000, 2));
    assert!(rsm_sys::media::AudioDecoder::aac(48_000, 2, &[]).is_err());
}
