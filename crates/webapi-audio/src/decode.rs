//! `decodeAudioData` de audio comprimido, por pasos: contenedor (WebM/Matroska u Ogg) y codec
//! (Opus), con decodificadores propios.
//!
//! Como Chrome: se decodifica la primera pista de audio; se quitan las muestras de relleno del
//! principio (`CodecDelay` de WebM o `pre-skip` de `OpusHead`) y del final (`DiscardPadding` de
//! WebM, posicion de granulo de la pagina final de Ogg); un paquete que no se puede decodificar
//! acaba la decodificacion con lo que haya (sin nada, es un error). Lo decodificado crece solo
//! dentro del margen de memoria que da quien llama, y cada paso hace un trabajo acotado.
use rsm_codecs::opus::{self, Head, MultiDecoder};
use rsm_media::{ogg, webm};
use rsm_webaudio::AudioData;

/// Los bytes del archivo como fuente del demultiplexor WebM.
struct Mem<'a>(&'a [u8]);

impl webm::Source for Mem<'_> {
    fn len(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        webm::Source::read_at(self.0, pos, buf)
    }
}

/// Frecuencia de salida de Opus.
pub const OPUS_RATE: f32 = 48_000.0;
/// Tramas que se reservan de una vez al empezar (un segundo de Opus).
const FIRST_FRAMES: usize = 48_000;
/// Lo que se cuenta por el estado de los decodificadores (hasta 8 flujos), de sobra.
const DECODER_BYTES: usize = 256 << 10;

/// Memoria de un decodificador de `channels` canales recien empezado.
fn start_cost(channels: usize) -> usize {
    opus::MAX_PACKET_SAMPLES * channels * 4 + DECODER_BYTES
}

/// Orden de canales de la familia 1 de Opus (el de Vorbis) al de WAV, que es el de Web Audio
/// (L, R, C, LFE, traseros, laterales): `ORDER[n][i]` es el canal de Opus que va en el `i`.
const ORDER: [&[usize]; 9] =
    [&[], &[0], &[0, 1], &[0, 2, 1], &[0, 1, 2, 3], &[0, 2, 1, 3, 4], &[0, 2, 1, 5, 3, 4], &[0, 2, 1, 6, 5, 3, 4], &[0, 2, 1, 7, 5, 6, 3, 4]];

/// Lo que da un paso.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    More,
    Done,
    /// No se puede decodificar (o no cabe en la memoria).
    Failed,
}

enum Container {
    WebM { demux: webm::Demuxer, track: u64 },
    Ogg { reader: ogg::Reader, headers: usize },
}

/// Una decodificacion a medias.
pub struct Compressed {
    container: Container,
    /// Sin cabecera leida todavia, `None`.
    dec: Option<MultiDecoder>,
    /// Cabecera (y muestras que quitar al principio) de un decodificador que se crea en el primer
    /// paso, donde se cuenta su memoria.
    pending: Option<(Head, u64)>,
    /// Canal de Opus de cada canal de salida.
    order: Vec<usize>,
    /// Muestras entrelazadas de un paquete.
    pcm: Vec<f32>,
    out: Vec<Vec<f32>>,
    /// Muestras que quedan por quitar al principio.
    skip: usize,
    /// Muestras decodificadas, con las quitadas (la cuenta de la posicion de granulo de Ogg).
    raw: u64,
    done: bool,
}

/// Cabecera de una pista Opus sin `CodecPrivate`: uno o dos canales, familia 0.
fn plain_head(channels: usize) -> Option<Head> {
    (1..=2).contains(&channels).then(|| Head {
        channels,
        pre_skip: 0,
        output_gain_q8: 0,
        family: 0,
        streams: 1,
        coupled: channels - 1,
        mapping: (0..channels as u8).collect(),
    })
}

/// Muestras a 48 kHz de `ns` nanosegundos, redondeadas.
fn ns_to_samples(ns: u64) -> u64 {
    ((u128::from(ns) * 48_000 + 500_000_000) / 1_000_000_000).min(u128::from(u64::MAX)) as u64
}

impl Compressed {
    /// Empieza a decodificar `bytes` si es un contenedor y un codec que se admiten: lee las
    /// cabeceras (acotadas por los demultiplexores).
    pub fn open(bytes: &[u8]) -> Option<Compressed> {
        let (container, head, pre_skip) = if bytes.starts_with(b"OggS") {
            let reader = ogg::Reader::open(bytes, |p| p.starts_with(b"OpusHead"))?;
            // La cabecera es el primer paquete: se lee en el primer paso.
            (Container::Ogg { reader, headers: 0 }, None, 0)
        } else if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
            let demux = webm::Demuxer::open(&Mem(bytes)).ok()?;
            let t = demux.tracks.iter().find(|t| t.kind == webm::TrackKind::Audio)?;
            if t.codec != webm::Codec::Opus || t.encoded {
                return None;
            }
            let head = if t.codec_private.is_empty() { plain_head(t.channels as usize)? } else { Head::parse(&t.codec_private)? };
            let pre_skip = if t.codec_delay_ns > 0 { ns_to_samples(t.codec_delay_ns) } else { head.pre_skip as u64 };
            let track = t.number;
            (Container::WebM { demux, track }, Some(head), pre_skip)
        } else {
            return None;
        };
        // El decodificador se crea en el primer paso (en Ogg, al leer la cabecera).
        let pending = head.map(|h| (h, pre_skip));
        Some(Compressed { container, dec: None, pending, order: Vec::new(), pcm: Vec::new(), out: Vec::new(), skip: 0, raw: 0, done: false })
    }

    /// Crea el decodificador si su memoria cabe en `room` (y la descuenta).
    fn start(&mut self, head: Head, pre_skip: u64, room: &mut usize) -> bool {
        let n = head.channels;
        let cost = start_cost(n);
        if cost > *room {
            return false;
        }
        *room -= cost;
        self.order = if head.family == 1 && n < ORDER.len() { ORDER[n].to_vec() } else { (0..n).collect() };
        self.pcm = vec![0.0; opus::MAX_PACKET_SAMPLES * n];
        self.out = vec![Vec::new(); n];
        self.skip = usize::try_from(pre_skip).unwrap_or(usize::MAX);
        self.dec = Some(MultiDecoder::new(head));
        true
    }

    /// Memoria que ocupa (la que se cuenta en el tope de la pagina).
    pub fn bytes(&self) -> usize {
        let started = if self.dec.is_some() { DECODER_BYTES } else { 0 };
        (self.pcm.capacity() + self.out.iter().map(Vec::capacity).sum::<usize>()) * 4 + started
    }

    /// Un paso de unas `work` unidades (muestras decodificadas y bytes leidos), creciendo como
    /// mucho `room` bytes.
    pub fn step(&mut self, bytes: &[u8], work: usize, mut room: usize) -> Step {
        if self.done {
            return Step::Done;
        }
        if let Some((h, skip)) = self.pending.take()
            && !self.start(h, skip, &mut room)
        {
            return self.fail();
        }
        let mut spent = 0usize;
        while spent < work {
            // Siguiente paquete: datos, muestras de relleno al final y posicion de granulo final.
            let (data, padding, end_granule) = match &mut self.container {
                Container::WebM { demux, track } => match demux.next(&Mem(bytes)) {
                    Ok(Some(f)) if f.track == *track => {
                        let pad = u64::try_from(f.discard_padding_ns).map_or(0, ns_to_samples);
                        (f.data, pad, None)
                    }
                    Ok(Some(f)) => {
                        spent += f.data.len().max(1);
                        continue;
                    }
                    // Un error del contenedor acaba con lo que haya, como uno del codec.
                    Ok(None) | Err(_) => return self.end(),
                },
                Container::Ogg { reader, headers } => {
                    let before = reader.position();
                    match reader.next(bytes) {
                        ogg::Event::Packet(p) => {
                            let read = reader.position() - before;
                            spent += read.max(1);
                            if *headers < 2 {
                                // `OpusHead` y luego `OpusTags`.
                                *headers += 1;
                                if *headers == 1 {
                                    let Some(h) = Head::parse(&p.data) else { return self.fail() };
                                    let skip = h.pre_skip as u64;
                                    if !self.start(h, skip, &mut room) {
                                        return self.fail();
                                    }
                                } else if !p.data.starts_with(b"OpusTags") {
                                    return self.fail();
                                }
                                continue;
                            }
                            (p.data, 0, p.eos.then_some(p.granule).flatten())
                        }
                        ogg::Event::Progress => {
                            spent += (reader.position() - before).max(1);
                            continue;
                        }
                        ogg::Event::End => return self.end(),
                        ogg::Event::TooLarge => return self.end(),
                    }
                }
            };
            let ch = self.order.len();
            let Some(dec) = &mut self.dec else { return self.fail() };
            let Ok(n) = dec.decode(&data, &mut self.pcm) else { return self.end() };
            spent += n * ch + data.len();
            self.raw = self.raw.saturating_add(n as u64);
            let mut keep = n;
            if let Some(g) = end_granule {
                // La pagina final dice cuantas muestras tiene el flujo (con las del principio).
                let excess = self.raw.saturating_sub(u64::try_from(g).unwrap_or(0));
                keep = keep.saturating_sub(usize::try_from(excess).unwrap_or(usize::MAX));
            }
            keep = keep.saturating_sub(usize::try_from(padding).unwrap_or(usize::MAX));
            let from = self.skip.min(keep);
            self.skip -= self.skip.min(n);
            if from < keep && !self.push(from, keep, &mut room) {
                return self.fail();
            }
            if end_granule.is_some() {
                return self.end();
            }
        }
        Step::More
    }

    /// Anade las muestras `from..to` del paquete; false si no caben en `room`.
    fn push(&mut self, from: usize, to: usize, room: &mut usize) -> bool {
        let ch = self.out.len();
        let len = self.out[0].len();
        let need = len + (to - from);
        let cap = self.out[0].capacity();
        if need > cap {
            // Se dobla (con un minimo), y si eso no cabe, lo justo.
            let grown = need.max(cap.saturating_mul(2)).max(FIRST_FRAMES);
            let cost = |c: usize| (c - cap).saturating_mul(4 * ch);
            let target = if cost(grown) <= *room { grown } else { need };
            if cost(target) > *room {
                return false;
            }
            *room -= cost(target);
            for o in &mut self.out {
                o.reserve_exact(target - o.len());
            }
        }
        for (i, o) in self.out.iter_mut().enumerate() {
            let c = self.order[i];
            o.extend((from..to).map(|s| self.pcm[s * ch + c]));
        }
        true
    }

    fn end(&mut self) -> Step {
        self.done = true;
        if self.out.first().is_some_and(|o| !o.is_empty()) { Step::Done } else { Step::Failed }
    }

    fn fail(&mut self) -> Step {
        self.done = true;
        self.out.clear();
        Step::Failed
    }

    /// Lo decodificado.
    pub fn finish(mut self) -> AudioData {
        // Lo que se reservo de mas no se cuenta en `AudioData::bytes`: se devuelve.
        for o in &mut self.out {
            o.shrink_to_fit();
        }
        AudioData { sample_rate: OPUS_RATE, channels: self.out }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0
        }
    }

    /// Trama CELT de banda completa de 20 ms (960 muestras) con contenido al azar: el decodificador
    /// de rango acepta cualquier byte, asi que suena a algo.
    fn frame(r: &mut Rng, stereo: bool) -> Vec<u8> {
        let mut p = vec![(31 << 3) | (u8::from(stereo) << 2)];
        p.extend((0..80).map(|_| r.next() as u8));
        p
    }

    /// Paquete de varios flujos: todos menos el ultimo con su longitud delante (autodelimitados).
    fn multistream(r: &mut Rng, streams: usize, coupled: usize) -> Vec<u8> {
        let mut p = Vec::new();
        for s in 0..streams {
            let f = frame(r, s < coupled);
            p.push(f[0]);
            if s + 1 < streams {
                p.push((f.len() - 1) as u8);
            }
            p.extend_from_slice(&f[1..]);
        }
        p
    }

    fn opus_head(channels: u8, pre_skip: u16, family: u8, streams: u8, coupled: u8, mapping: &[u8]) -> Vec<u8> {
        let mut h = b"OpusHead".to_vec();
        h.push(1);
        h.push(channels);
        h.extend_from_slice(&pre_skip.to_le_bytes());
        h.extend_from_slice(&48_000u32.to_le_bytes());
        h.extend_from_slice(&0i16.to_le_bytes());
        h.push(family);
        if family != 0 {
            h.push(streams);
            h.push(coupled);
            h.extend_from_slice(mapping);
        }
        h
    }

    /// Decodifica `packets` directamente: canales en el orden de Opus.
    fn direct(head: &[u8], packets: &[Vec<u8>]) -> Vec<Vec<f32>> {
        let head = Head::parse(head).unwrap();
        let ch = head.channels;
        let mut d = MultiDecoder::new(head);
        let mut pcm = vec![0.0; opus::MAX_PACKET_SAMPLES * ch];
        let mut out = vec![Vec::new(); ch];
        for p in packets {
            let n = d.decode(p, &mut pcm).unwrap();
            for (c, o) in out.iter_mut().enumerate() {
                o.extend((0..n).map(|i| pcm[i * ch + c]));
            }
        }
        out
    }

    fn vint(n: usize) -> Vec<u8> {
        assert!(n < (1 << 56) - 1);
        let mut b = (n as u64 | 1 << 56).to_be_bytes().to_vec();
        b[0] = 1;
        b
    }

    fn el(id: u32, body: &[u8]) -> Vec<u8> {
        let mut v: Vec<u8> = id.to_be_bytes().into_iter().skip_while(|&b| b == 0).collect();
        v.extend(vint(body.len()));
        v.extend_from_slice(body);
        v
    }

    fn uel(id: u32, n: u64) -> Vec<u8> {
        el(id, &n.to_be_bytes())
    }

    /// WebM con una pista Opus (o del codec `codec`), un bloque por paquete y `DiscardPadding` en
    /// el ultimo.
    fn webm(codec: &str, private: &[u8], delay_ns: u64, channels: u64, packets: &[Vec<u8>], padding_ns: i64) -> Vec<u8> {
        let mut track = [uel(0xD7, 1), uel(0x83, 2), el(0x86, codec.as_bytes()), el(0x63A2, private)].concat();
        if delay_ns > 0 {
            track.extend(uel(0x56AA, delay_ns));
        }
        track.extend(el(0xE1, &[el(0xB5, &48_000f64.to_be_bytes()), uel(0x9F, channels)].concat()));
        let mut cluster = uel(0xE7, 0);
        for (i, p) in packets.iter().enumerate() {
            let mut block = vec![0x81];
            block.extend_from_slice(&((i * 20) as i16).to_be_bytes());
            if i + 1 == packets.len() && padding_ns != 0 {
                block.push(0);
                block.extend_from_slice(p);
                cluster.extend(el(0xA0, &[el(0xA1, &block), el(0x75A2, &padding_ns.to_be_bytes())].concat()));
            } else {
                block.push(0x80);
                block.extend_from_slice(p);
                cluster.extend(el(0xA3, &block));
            }
        }
        let segment = [el(0x1549_A966, &uel(0x2A_D7B1, 1_000_000)), el(0x1654_AE6B, &el(0xAE, &track)), el(0x1F43_B675, &cluster)].concat();
        [el(0x1A45_DFA3, &[el(0x4282, b"webm"), uel(0x4285, 2)].concat()), el(0x1853_8067, &segment)].concat()
    }

    fn ogg_file(head: &[u8], packets: &[Vec<u8>], final_granule: i64) -> Vec<u8> {
        let mut f = Vec::new();
        ogg::write_page(&mut f, 5, 0, ogg::BOS, 0, head);
        ogg::write_page(&mut f, 5, 1, 0, 0, b"OpusTags\0\0\0\0\0\0\0\0");
        for (i, p) in packets.iter().enumerate() {
            let last = i + 1 == packets.len();
            let g = if last { final_granule } else { (i as i64 + 1) * 960 };
            ogg::write_page(&mut f, 5, i as u32 + 2, if last { ogg::EOS } else { 0 }, g, p);
        }
        f
    }

    fn decode_all(bytes: &[u8], work: usize) -> Option<(AudioData, usize)> {
        let mut c = Compressed::open(bytes)?;
        for steps in 1..1_000_000 {
            match c.step(bytes, work, usize::MAX) {
                Step::More => {}
                Step::Done => return Some((c.finish(), steps)),
                Step::Failed => return None,
            }
        }
        panic!("no acaba");
    }

    #[test]
    fn webm_opus_matches_direct_decoding_and_trims_both_ends() {
        let mut r = Rng(7);
        let packets: Vec<Vec<u8>> = (0..10).map(|_| frame(&mut r, true)).collect();
        let head = opus_head(2, 0, 0, 1, 1, &[]);
        let want = direct(&head, &packets);
        assert!(want[0].iter().any(|&v| v.abs() > 1e-3), "las tramas al azar suenan");
        // 312 muestras de CodecDelay (6,5 ms) y 100 de relleno al final.
        let f = webm("A_OPUS", &head, 6_500_000, 2, &packets, 100 * 1_000_000_000 / 48_000 + 1);
        let (d, _) = decode_all(&f, usize::MAX).unwrap();
        assert_eq!(d.sample_rate, 48_000.0);
        assert_eq!(d.channels.len(), 2);
        for c in 0..2 {
            assert_eq!(d.channels[c], want[c][312..9600 - 100]);
        }
        // Sin CodecDelay vale el pre-skip de OpusHead.
        let head = opus_head(2, 500, 0, 1, 1, &[]);
        let (d, _) = decode_all(&webm("A_OPUS", &head, 0, 2, &packets, 0), usize::MAX).unwrap();
        assert_eq!(d.channels[1], want[1][500..]);
        // Sin CodecPrivate: uno o dos canales, como dice la pista.
        let mono: Vec<Vec<u8>> = (0..3).map(|_| frame(&mut r, false)).collect();
        let (d, _) = decode_all(&webm("A_OPUS", &[], 0, 1, &mono, 0), usize::MAX).unwrap();
        assert_eq!(d.channels, direct(&opus_head(1, 0, 0, 1, 0, &[]), &mono));
        assert!(decode_all(&webm("A_OPUS", &[], 0, 3, &mono, 0), usize::MAX).is_none());
    }

    #[test]
    fn ogg_opus_trims_pre_skip_and_the_final_granule() {
        let mut r = Rng(11);
        let packets: Vec<Vec<u8>> = (0..6).map(|_| frame(&mut r, false)).collect();
        let head = opus_head(1, 312, 0, 1, 0, &[]);
        let want = direct(&head, &packets);
        // El flujo dice 5000 muestras con las del pre-skip: quedan 4688.
        let (d, _) = decode_all(&ogg_file(&head, &packets, 5000), usize::MAX).unwrap();
        assert_eq!(d.channels[0], want[0][312..5000]);
        // Sin pagina final que recorte: todo menos el pre-skip.
        let mut f = ogg_file(&head, &packets, 6 * 960);
        let (d, _) = decode_all(&f, usize::MAX).unwrap();
        assert_eq!(d.channels[0].len(), 6 * 960 - 312);
        // Sin OpusTags no es un flujo Opus valido.
        let mut bad = Vec::new();
        ogg::write_page(&mut bad, 5, 0, ogg::BOS, 0, &head);
        ogg::write_page(&mut bad, 5, 1, 0, 0, &packets[0]);
        assert!(decode_all(&bad, usize::MAX).is_none());
        // Truncado: lo que haya entero.
        f.truncate(f.len() - 30);
        let (d, _) = decode_all(&f, usize::MAX).unwrap();
        assert_eq!(d.channels[0].len(), 5 * 960 - 312);
    }

    #[test]
    fn surround_comes_out_in_web_audio_order() {
        let mut r = Rng(3);
        // 5.1 de la familia 1: cuatro flujos, dos acoplados (L/R y Ls/Rs), C y LFE sueltos.
        let mapping = [0, 4, 1, 2, 3, 5];
        let head = opus_head(6, 0, 1, 4, 2, &mapping);
        let packets: Vec<Vec<u8>> = (0..3).map(|_| multistream(&mut r, 4, 2)).collect();
        let want = direct(&head, &packets);
        let (d, _) = decode_all(&ogg_file(&head, &packets, 3 * 960), usize::MAX).unwrap();
        // Opus (Vorbis): L C R Ls Rs LFE; Web Audio: L R C LFE Ls Rs.
        for (i, &from) in [0, 2, 1, 5, 3, 4].iter().enumerate() {
            assert_eq!(d.channels[i], want[from], "canal {i}");
        }
    }

    #[test]
    fn a_bad_packet_ends_the_decoding_with_what_there_is() {
        let mut r = Rng(5);
        let mut packets: Vec<Vec<u8>> = (0..4).map(|_| frame(&mut r, false)).collect();
        // Codigo 3 con 0 tramas: no es un paquete Opus.
        packets[2] = vec![0xFB, 0];
        let head = opus_head(1, 0, 0, 1, 0, &[]);
        let (d, _) = decode_all(&ogg_file(&head, &packets, 4 * 960), usize::MAX).unwrap();
        assert_eq!(d.channels[0].len(), 2 * 960);
        // Si es el primero, no hay nada: error.
        assert!(decode_all(&ogg_file(&head, &packets[2..], 2 * 960), usize::MAX).is_none());
    }

    #[test]
    fn other_formats_are_not_taken() {
        let mut r = Rng(9);
        let p: Vec<Vec<u8>> = (0..2).map(|_| frame(&mut r, false)).collect();
        assert!(Compressed::open(&webm("A_VORBIS", b"x", 0, 1, &p, 0)).is_none());
        let mut f = Vec::new();
        ogg::write_page(&mut f, 1, 0, ogg::BOS, 0, b"\x01vorbis");
        assert!(Compressed::open(&f).is_none());
        assert!(Compressed::open(b"ID3\x04 no es nada").is_none());
        assert!(Compressed::open(&[]).is_none());
    }

    #[test]
    fn each_step_does_bounded_work() {
        let mut r = Rng(13);
        let packets: Vec<Vec<u8>> = (0..50).map(|_| frame(&mut r, true)).collect();
        let head = opus_head(2, 0, 0, 1, 1, &[]);
        for f in [webm("A_OPUS", &head, 0, 2, &packets, 0), ogg_file(&head, &packets, 50 * 960)] {
            // Cada paquete son 1920 muestras: con un trabajo de 4000, dos paquetes por paso como mucho.
            let (d, steps) = decode_all(&f, 4000).unwrap();
            assert_eq!(d.channels[0].len(), 50 * 960);
            assert!(steps >= 25, "{steps} pasos");
            let (_, one) = decode_all(&f, usize::MAX).unwrap();
            assert_eq!(one, 1);
        }
    }

    #[test]
    fn growth_stays_within_the_room() {
        let mut r = Rng(17);
        let packets: Vec<Vec<u8>> = (0..200).map(|_| frame(&mut r, true)).collect();
        let head = opus_head(2, 0, 0, 1, 1, &[]);
        // 192 000 tramas de 2 canales: 1,5 MB. Con menos sitio falla; con el justo, cabe.
        let need = 200 * 960 * 2 * 4;
        for f in [ogg_file(&head, &packets, 200 * 960), webm("A_OPUS", &head, 0, 2, &packets, 0)] {
            let run = |room: usize| {
                let mut c = Compressed::open(&f).unwrap();
                // Abrir no reserva nada: todo se cuenta en los pasos.
                assert_eq!(c.bytes(), 0);
                loop {
                    let left = room.saturating_sub(c.bytes());
                    match c.step(&f, 1, left) {
                        Step::More => assert!(c.bytes() <= room, "{} > {room}", c.bytes()),
                        Step::Done => return Some(c.finish().bytes()),
                        Step::Failed => return None,
                    }
                }
            };
            // El decodificador tambien cuenta.
            let start = start_cost(2);
            assert_eq!(run(need + start), Some(need));
            assert_eq!(run(need + start - 8), None);
            assert_eq!(run(start - 1), None);
            assert_eq!(run(usize::MAX), Some(need));
        }
    }

    #[test]
    fn hostile_files_never_panic_and_always_end() {
        let mut r = Rng(23);
        let packets: Vec<Vec<u8>> = (0..12).map(|_| frame(&mut r, true)).collect();
        let head = opus_head(2, 100, 0, 1, 1, &[]);
        let surround = opus_head(6, 0, 1, 4, 2, &[0, 4, 1, 2, 3, 5]);
        let ms: Vec<Vec<u8>> = (0..4).map(|_| multistream(&mut r, 4, 2)).collect();
        let bases = [
            webm("A_OPUS", &head, 3_000_000, 2, &packets, 5_000_000),
            ogg_file(&head, &packets, 11_000),
            ogg_file(&surround, &ms, 4000),
            webm("A_OPUS", &surround, 0, 6, &ms, 0),
        ];
        for base in &bases {
            for _ in 0..1500 {
                let mut f = base.clone();
                for _ in 0..(r.next() % 6 + 1) {
                    let at = r.next() as usize % f.len();
                    f[at] = r.next() as u8;
                }
                if r.next().is_multiple_of(3) {
                    f.truncate(r.next() as usize % f.len());
                }
                let Some(mut c) = Compressed::open(&f) else { continue };
                let mut steps = 0;
                while c.step(&f, 1 + r.next() as usize % 5000, 64 << 20) == Step::More {
                    steps += 1;
                    assert!(steps < 100_000);
                }
                let d = c.finish();
                assert!(d.channels.iter().all(|ch| ch.iter().all(|v| v.is_finite())));
            }
        }
    }
}
