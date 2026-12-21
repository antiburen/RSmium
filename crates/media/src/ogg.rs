//! Demultiplexor Ogg (RFC 3533) propio: paginas y paquetes de un flujo logico.
//!
//! Lee de memoria. Se queda con el primer flujo cuya cabecera (primer paquete de su pagina de
//! inicio) acepte quien llama, y devuelve sus paquetes en orden. Toda entrada es hostil: cada
//! pagina se comprueba con su CRC y, si no vale, se busca la siguiente; los paquetes tienen tope;
//! cada llamada avanza como mucho una pagina, para que quien llama pueda repartir el trabajo.
use std::collections::VecDeque;

/// Paquete mas grande que se junta (las paginas lo parten en trozos de hasta 255 bytes).
pub const MAX_PACKET: usize = 1 << 20;
/// Paginas de inicio que se miran buscando el flujo (todas van al principio del archivo).
pub const MAX_STREAMS: usize = 64;

const HEADER: usize = 27;
const FLAG_CONTINUED: u8 = 1;
const FLAG_BOS: u8 = 2;
const FLAG_EOS: u8 = 4;

/// Un paquete del flujo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub data: Vec<u8>,
    /// Posicion de granulo de la pagina, en el ultimo paquete que acaba en ella (si no, `None`;
    /// tambien si la pagina dice -1).
    pub granule: Option<i64>,
    /// Ultimo paquete de la pagina final del flujo.
    pub eos: bool,
}

/// Lo que da una llamada a [`Reader::next`].
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Packet(Packet),
    /// Se ha leido una pagina (o saltado bytes que no lo eran) sin acabar ningun paquete.
    Progress,
    /// Fin del flujo (pagina final o fin de los datos).
    End,
    /// Un paquete pasa de [`MAX_PACKET`].
    TooLarge,
}

struct Page {
    flags: u8,
    granule: i64,
    serial: u32,
    seq: u32,
    lacing: std::ops::Range<usize>,
    body: std::ops::Range<usize>,
}

/// CRC-32 de Ogg: polinomio 0x04C11DB7, sin reflejar, empezando en 0.
fn crc_table() -> &'static [u32; 256] {
    static T: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let mut r = (i as u32) << 24;
            for _ in 0..8 {
                r = if r & 0x8000_0000 != 0 { (r << 1) ^ 0x04C1_1DB7 } else { r << 1 };
            }
            *v = r;
        }
        t
    })
}

fn crc(parts: &[&[u8]]) -> u32 {
    let t = crc_table();
    let mut c = 0u32;
    for p in parts {
        for &b in *p {
            c = (c << 8) ^ t[((c >> 24) as u8 ^ b) as usize];
        }
    }
    c
}

/// CRC de una pagina entera (con el campo del CRC a cero), para quien escribe paginas.
pub fn page_crc(page: &[u8]) -> u32 {
    if page.len() < HEADER {
        return 0;
    }
    crc(&[&page[..22], &[0; 4], &page[26..]])
}

/// La pagina que empieza en `pos`, si es una pagina valida entera.
fn page_at(data: &[u8], pos: usize) -> Option<Page> {
    let h = data.get(pos..pos.checked_add(HEADER)?)?;
    if &h[..4] != b"OggS" || h[4] != 0 {
        return None;
    }
    let segs = usize::from(h[26]);
    let lacing = pos + HEADER..pos + HEADER + segs;
    let body_len: usize = data.get(lacing.clone())?.iter().map(|&b| usize::from(b)).sum();
    let body = lacing.end..lacing.end + body_len;
    data.get(body.clone())?;
    let stored = u32::from_le_bytes(h[22..26].try_into().ok()?);
    if crc(&[&h[..22], &[0; 4], &data[pos + 26..body.end]]) != stored {
        return None;
    }
    Some(Page {
        flags: h[5],
        granule: i64::from_le_bytes(h[6..14].try_into().ok()?),
        serial: u32::from_le_bytes(h[14..18].try_into().ok()?),
        seq: u32::from_le_bytes(h[18..22].try_into().ok()?),
        lacing,
        body,
    })
}

/// Siguiente sitio desde `from` donde empieza `OggS`.
fn find_capture(data: &[u8], from: usize) -> Option<usize> {
    data.get(from..)?.windows(4).position(|w| w == b"OggS").map(|i| from + i)
}

/// Paquetes de un flujo logico de un archivo Ogg en memoria.
pub struct Reader {
    serial: u32,
    pos: usize,
    partial: Vec<u8>,
    /// El paquete a medias perdio su principio (pagina perdida o danada): se descarta.
    broken: bool,
    queue: VecDeque<Packet>,
    ended: bool,
    /// Numero de la ultima pagina del flujo: un salto es una pagina perdida (o danada).
    seq: Option<u32>,
}

impl Reader {
    /// Busca, entre las paginas de inicio del principio del archivo, el primer flujo cuyo primer
    /// paquete acepte `accept`. `None` si no es Ogg o no hay ninguno.
    pub fn open(data: &[u8], accept: impl Fn(&[u8]) -> bool) -> Option<Reader> {
        let mut pos = 0;
        for _ in 0..MAX_STREAMS {
            let p = page_at(data, pos)?;
            if p.flags & FLAG_BOS == 0 {
                return None;
            }
            // El primer paquete de una pagina de inicio va entero en ella.
            let lacing = &data[p.lacing.clone()];
            let first = lacing.iter().position(|&l| l < 255).map(|i| lacing[..=i].iter().map(|&l| usize::from(l)).sum::<usize>());
            if let Some(n) = first
                && accept(&data[p.body.start..p.body.start + n])
            {
                return Some(Reader { serial: p.serial, pos, partial: Vec::new(), broken: false, queue: VecDeque::new(), ended: false, seq: None });
            }
            pos = p.body.end;
        }
        None
    }

    /// Bytes del archivo ya recorridos.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// Siguiente paquete del flujo; avanza como mucho una pagina por llamada.
    pub fn next(&mut self, data: &[u8]) -> Event {
        if let Some(p) = self.queue.pop_front() {
            return Event::Packet(p);
        }
        if self.ended {
            return Event::End;
        }
        let Some(page) = page_at(data, self.pos) else {
            // No hay pagina valida aqui: la siguiente que empiece por `OggS`, o el final.
            match find_capture(data, self.pos + 1) {
                Some(next) => {
                    self.pos = next;
                    return Event::Progress;
                }
                None => {
                    self.ended = true;
                    self.pos = data.len();
                    return Event::End;
                }
            }
        };
        self.pos = page.body.end;
        if page.serial != self.serial {
            return Event::Progress;
        }
        let lost = self.seq.is_some_and(|s| page.seq != s.wrapping_add(1));
        self.seq = Some(page.seq);
        if lost {
            // Lo que quedase a medias perdio un trozo.
            self.partial.clear();
            self.broken = true;
        }
        if page.flags & FLAG_CONTINUED == 0 {
            // Empieza un paquete nuevo: el que quedase a medias no tiene final.
            self.partial.clear();
            self.broken = false;
        } else if self.partial.is_empty() {
            // Continua un paquete cuyo principio no se ha visto.
            self.broken = true;
        }
        let mut at = page.body.start;
        let mut done = Vec::new();
        for &l in &data[page.lacing.clone()] {
            let l = usize::from(l);
            if !self.broken {
                if self.partial.len() + l > MAX_PACKET {
                    self.ended = true;
                    return Event::TooLarge;
                }
                self.partial.extend_from_slice(&data[at..at + l]);
            }
            at += l;
            if l < 255 {
                if !self.broken {
                    done.push(std::mem::take(&mut self.partial));
                }
                self.broken = false;
                self.partial.clear();
            }
        }
        let eos = page.flags & FLAG_EOS != 0;
        let n = done.len();
        for (i, d) in done.into_iter().enumerate() {
            let last = i + 1 == n;
            let granule = (last && page.granule != -1).then_some(page.granule);
            self.queue.push_back(Packet { data: d, granule, eos: last && eos });
        }
        if eos {
            self.ended = true;
        }
        match self.queue.pop_front() {
            Some(p) => Event::Packet(p),
            None => Event::Progress,
        }
    }
}

/// Escribe paginas Ogg (para pruebas y herramientas): un paquete por pagina, de menos de
/// 255 * 255 bytes (si no, la pagina no vale).
pub fn write_page(out: &mut Vec<u8>, serial: u32, seq: u32, flags: u8, granule: i64, packet: &[u8]) {
    let mut lacing = vec![255u8; packet.len() / 255];
    lacing.push((packet.len() % 255) as u8);
    let start = out.len();
    out.extend_from_slice(b"OggS");
    out.push(0);
    out.push(flags);
    out.extend_from_slice(&granule.to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.push(lacing.len() as u8);
    out.extend_from_slice(&lacing);
    out.extend_from_slice(packet);
    let c = page_crc(&out[start..]);
    out[start + 22..start + 26].copy_from_slice(&c.to_le_bytes());
}

/// Banderas de [`write_page`].
pub const BOS: u8 = FLAG_BOS;
pub const EOS: u8 = FLAG_EOS;
pub const CONTINUED: u8 = FLAG_CONTINUED;

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(data: &[u8], accept: impl Fn(&[u8]) -> bool) -> Option<Vec<Packet>> {
        let mut r = Reader::open(data, accept)?;
        let mut out = Vec::new();
        for _ in 0..100_000 {
            match r.next(data) {
                Event::Packet(p) => out.push(p),
                Event::Progress => {}
                Event::End => return Some(out),
                Event::TooLarge => return None,
            }
        }
        panic!("no acaba");
    }

    #[test]
    fn crc_matches_the_reference_value() {
        // CRC de "123456789" con el polinomio de Ogg (CRC-32/MPEG-2 sin el inicial ni el final).
        assert_eq!(crc(&[b"123456789"]), 0x89A1_897F);
    }

    #[test]
    fn packets_of_the_chosen_stream_in_order() {
        let mut f = Vec::new();
        write_page(&mut f, 7, 0, BOS, 0, b"otro");
        write_page(&mut f, 9, 0, BOS, 0, b"Head");
        write_page(&mut f, 7, 1, 0, 5, b"ajeno");
        write_page(&mut f, 9, 1, 0, 0, b"uno");
        let big: Vec<u8> = (0..700).map(|i| i as u8).collect();
        write_page(&mut f, 9, 2, EOS, 1234, &big);
        write_page(&mut f, 9, 3, 0, 0, b"tras el final");
        let p = read_all(&f, |h| h == b"Head").unwrap();
        let datas: Vec<&[u8]> = p.iter().map(|p| p.data.as_slice()).collect();
        assert_eq!(datas, [b"Head".as_slice(), b"uno", &big]);
        assert_eq!((p[2].granule, p[2].eos), (Some(1234), true));
        assert!(read_all(&f, |h| h == b"nada").is_none());
    }

    #[test]
    fn packets_span_pages_and_damage_is_skipped() {
        // Un paquete de 600 bytes partido en dos paginas, con basura y una pagina danada en medio.
        let pkt: Vec<u8> = (0..600).map(|i| (i * 7) as u8).collect();
        let mut f = Vec::new();
        write_page(&mut f, 1, 0, BOS, 0, b"H");
        // Primera parte: 510 bytes en dos segmentos de 255, sin final.
        let mut a = Vec::new();
        write_page(&mut a, 1, 1, 0, -1, &pkt[..510]);
        // `write_page` cierra el paquete con un segmento de 0: se quita para dejarlo abierto.
        let segs = usize::from(a[26]);
        assert_eq!(a[27 + segs - 1], 0);
        a.remove(27 + segs - 1);
        a[26] -= 1;
        let c = page_crc(&a);
        a[22..26].copy_from_slice(&c.to_le_bytes());
        f.extend_from_slice(&a);
        f.extend_from_slice(b"basura OggS no");
        write_page(&mut f, 1, 2, CONTINUED, 99, &pkt[510..]);
        let mut bad = Vec::new();
        write_page(&mut bad, 1, 3, 0, 0, b"danada");
        bad[30] ^= 1;
        f.extend_from_slice(&bad);
        write_page(&mut f, 1, 4, 0, 0, b"fin");
        let p = read_all(&f, |h| h == b"H").unwrap();
        assert_eq!(p.len(), 3);
        assert_eq!(p[1].data, pkt);
        assert_eq!(p[1].granule, Some(99));
        assert_eq!(p[2].data, b"fin");
        // Una continuacion sin principio se descarta entera.
        let mut g = Vec::new();
        write_page(&mut g, 1, 0, BOS, 0, b"H");
        write_page(&mut g, 1, 1, CONTINUED, 0, b"sin principio");
        write_page(&mut g, 1, 2, 0, 0, b"bien");
        let p = read_all(&g, |h| h == b"H").unwrap();
        assert_eq!(p.iter().map(|p| p.data.as_slice()).collect::<Vec<_>>(), [b"H".as_slice(), b"bien"]);
    }

    #[test]
    fn packets_have_a_cap() {
        let mut f = Vec::new();
        write_page(&mut f, 1, 0, BOS, 0, b"H");
        // Paginas de 255 segmentos de 255 bytes que nunca cierran el paquete.
        let chunk = vec![1u8; 255 * 255];
        for seq in 1..40u32 {
            let mut a = Vec::new();
            write_page(&mut a, 1, seq, if seq > 1 { CONTINUED } else { 0 }, -1, &chunk);
            // Quita el segmento de cierre (0) y deja 255 segmentos.
            a.remove(27 + 255);
            a[26] = 255;
            let c = page_crc(&a);
            a[22..26].copy_from_slice(&c.to_le_bytes());
            f.extend_from_slice(&a);
        }
        let mut r = Reader::open(&f, |h| h == b"H").unwrap();
        let mut too_large = false;
        for _ in 0..1000 {
            match r.next(&f) {
                Event::TooLarge => too_large = true,
                Event::End => break,
                _ => {}
            }
        }
        assert!(too_large);
    }

    #[test]
    fn hostile_bytes_never_panic_and_always_advance() {
        let mut seed = 0x1234_5678u32;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let mut base = Vec::new();
        write_page(&mut base, 3, 0, BOS, 0, b"H");
        for i in 1..20 {
            write_page(&mut base, 3, i, 0, i64::from(i) * 960, &vec![i as u8; (i as usize) * 37]);
        }
        for _ in 0..2000 {
            let mut f = base.clone();
            for _ in 0..(rnd() % 8 + 1) {
                let at = rnd() as usize % f.len();
                f[at] = rnd() as u8;
            }
            let cut = rnd() as usize % (f.len() + 1);
            f.truncate(cut);
            if let Some(mut r) = Reader::open(&f, |_| true) {
                let mut last = r.position();
                for _ in 0..10_000 {
                    match r.next(&f) {
                        Event::End | Event::TooLarge => break,
                        _ => {}
                    }
                    assert!(r.position() >= last);
                    last = r.position();
                }
                assert!(matches!(r.next(&f), Event::End | Event::Packet(_) | Event::TooLarge));
            }
        }
    }
}
