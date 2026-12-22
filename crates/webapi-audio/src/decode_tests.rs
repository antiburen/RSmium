//! Pruebas de `decode.rs`.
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

/// Trama MPEG-1 de capa III a 44,1 kHz y 128 kb/s (`mono` o estereo) con una linea de
/// frecuencia en cada granulo y canal (la `line`-esima, de valor 1, con la tabla 1), o con la
/// tabla 4, que no existe (`broken`).
fn mp3_frame(mono: bool, line: usize, broken: bool) -> Vec<u8> {
    let mut bits: Vec<u8> = Vec::new();
    let put = |bits: &mut Vec<u8>, v: u32, n: u32| bits.extend((0..n).rev().map(|i| ((v >> i) & 1) as u8));
    put(&mut bits, 0xFFFB_9000 | if mono { 0xC0 } else { 0 }, 32);
    let ch = if mono { 1 } else { 2 };
    // Datos de un granulo: pares (0, 0) con codigo «1» hasta el de la linea, que es (1, 0)
    // («01») o (0, 1) («001»), y su signo.
    let pairs = line / 2 + 1;
    let main_bits = (pairs - 1) + if line.is_multiple_of(2) { 3 } else { 4 };
    put(&mut bits, 0, 9);
    put(&mut bits, 0, if mono { 5 } else { 3 });
    put(&mut bits, 0, 4 * ch);
    for _ in 0..2 * ch {
        put(&mut bits, main_bits as u32, 12);
        put(&mut bits, pairs as u32, 9);
        put(&mut bits, 160, 8);
        put(&mut bits, 0, 4);
        put(&mut bits, 0, 1);
        let t = if broken { 4 } else { 1 };
        put(&mut bits, t, 5);
        put(&mut bits, t, 5);
        put(&mut bits, t, 5);
        put(&mut bits, 15, 4);
        put(&mut bits, 7, 3);
        put(&mut bits, 0, 3);
    }
    for _ in 0..2 * ch {
        for _ in 0..pairs - 1 {
            put(&mut bits, 1, 1);
        }
        if line.is_multiple_of(2) {
            put(&mut bits, 0b010, 3);
        } else {
            put(&mut bits, 0b0010, 4);
        }
    }
    let mut f: Vec<u8> = bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | b << (7 - i))).collect();
    f.resize(417, 0);
    f
}

/// Trama Xing con la etiqueta de LAME: `delay` y `padding` de su codificador.
fn lame_frame(mono: bool, delay: u32, padding: u32) -> Vec<u8> {
    let mut f = mp3_frame(mono, 0, false);
    let at = 4 + if mono { 17 } else { 32 };
    // Con el numero de tramas (sin el, Chrome la toma por audio y no quita nada al final).
    f[at..at + 12].copy_from_slice(b"Xing\0\0\0\x01\0\0\0\x08");
    let mut lame = *b"LAME3.100\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    let v = (delay << 12 | padding).to_be_bytes();
    lame[21..24].copy_from_slice(&v[1..]);
    f[at + 12..at + 36].copy_from_slice(&lame);
    f
}

#[test]
fn mp3_reservoir_is_not_taken_across_junk() {
    // La trama `b` toma sus 20 primeros bytes de datos del final de `a` (deposito de bits).
    let k = 20;
    let a = mp3_frame(false, 7, false);
    let b = mp3_frame(false, 11, false);
    let c = mp3_frame(false, 15, false);
    let mut a_res = a.clone();
    a_res[417 - k..].copy_from_slice(&b[36..36 + k]);
    let mut b_res = b[..36].to_vec();
    b_res[4] = (k >> 1) as u8;
    b_res[5] |= ((k & 1) << 7) as u8;
    b_res.extend(&b[36 + k..]);
    b_res.resize(417, 0);
    // Seguidas, `b` sale como si no usara el deposito.
    let file = [a_res.clone(), b_res.clone(), c.clone()].concat();
    let want = mp3_direct(&[a.clone(), b.clone(), c.clone()]);
    assert_eq!(decode_all(&file, 1 << 17).unwrap().0.channels, want);
    // Con basura entre `a` y `b`, `b` no puede tomar los bytes de antes del salto: sus
    // granulos salen en silencio (y `c` sigue bien), como al olvidar el deposito. Delante va
    // otra trama: la primera tiene que tener otra detras para reconocer el archivo.
    let z = mp3_frame(false, 3, false);
    let junked = [z.clone(), a_res.clone(), vec![0x33; 50], b_res.clone(), c.clone()].concat();
    let got = decode_all(&junked, 1 << 17).unwrap().0.channels;
    let mut d = mp3::Decoder::new();
    let mut pcm = vec![0.0; mp3::MAX_FRAME_SAMPLES * 2];
    let mut expect = vec![Vec::new(); 2];
    for (i, f) in [&z, &a_res, &b_res, &c].into_iter().enumerate() {
        if i == 2 {
            d.forget_reservoir();
        }
        let n = d.decode(f, &mut pcm).unwrap();
        for (ch, o) in expect.iter_mut().enumerate() {
            o.extend((0..n).map(|j| pcm[j * 2 + ch]));
        }
    }
    assert_eq!(got, expect);
    assert_ne!(got, mp3_direct(&[z, a, b, c]));
}

#[test]
fn mp3_id3v1_is_left_out() {
    let frames: Vec<Vec<u8>> = (0..5).map(|i| mp3_frame(false, 2 + i, false)).collect();
    let mut file = frames.concat();
    file.extend(b"TAG");
    file.resize(file.len() + 125, 0xFF);
    assert_eq!(decode_all(&file, 1 << 17).unwrap().0.channels, mp3_direct(&frames));
}

#[test]
fn mp3_delay_beyond_the_end_is_an_error() {
    // Como Chrome (medido con 3 tramas, 3456 muestras): un retraso de LAME de 4000, o uno que
    // con los 529 del decodificador llega justo al final, no deja nada: `EncodingError`.
    let frames: Vec<Vec<u8>> = (0..3).map(|i| mp3_frame(false, 2 + i, false)).collect();
    for delay in [4000, 3456 - 529] {
        assert!(decode_all(&[lame_frame(false, delay, 0), frames.concat()].concat(), 1 << 17).is_none(), "{delay}");
    }
    // Retraso y relleno que juntos pasan del total, tambien.
    assert!(decode_all(&[lame_frame(false, 2000, 2000), frames.concat()].concat(), 1 << 17).is_none());
    let (d, _) = decode_all(&[lame_frame(false, 100, 0), frames.concat()].concat(), 1 << 17).unwrap();
    assert_eq!(d.channels[0].len(), 3456 - 629);
}

/// Lo que da `mp3::Decoder` con las tramas una tras otra: canales separados.
fn mp3_direct(frames: &[Vec<u8>]) -> Vec<Vec<f32>> {
    let mut d = mp3::Decoder::new();
    let mut pcm = vec![0.0; mp3::MAX_FRAME_SAMPLES * 2];
    let mut out: Vec<Vec<f32>> = Vec::new();
    for f in frames {
        let ch = mp3::Header::parse(f).unwrap().channels();
        out.resize(ch, Vec::new());
        let n = d.decode(f, &mut pcm).unwrap();
        for (c, o) in out.iter_mut().enumerate() {
            o.extend((0..n).map(|i| pcm[i * ch + c]));
        }
    }
    out
}

#[test]
fn mp3_matches_direct_decoding_and_lame_trims_both_ends() {
    for mono in [false, true] {
        let frames: Vec<Vec<u8>> = (0..8).map(|i| mp3_frame(mono, 3 + 7 * i, false)).collect();
        let file = [lame_frame(mono, 576, 1000), frames.concat()].concat();
        let (d, _) = decode_all(&file, 1 << 17).unwrap();
        assert_eq!((d.sample_rate, d.channels.len()), (44_100.0, if mono { 1 } else { 2 }));
        // Chrome: quita `retraso + 529` al principio y `relleno - 529` al final.
        let want = mp3_direct(&frames);
        assert!(want[0].iter().any(|v| v.abs() > 1e-6));
        for (got, all) in d.channels.iter().zip(&want) {
            assert_eq!(got.as_slice(), &all[576 + 529..all.len() - (1000 - 529)]);
        }
        // Sin etiqueta no se quita nada.
        let (d, _) = decode_all(&frames.concat(), 1 << 17).unwrap();
        assert_eq!(d.channels, want);
    }
}

#[test]
fn mp3_broken_frames_are_skipped_and_a_channel_change_ends_it() {
    let good: Vec<Vec<u8>> = (0..6).map(|i| mp3_frame(false, 5 + i, false)).collect();
    let mut file = good[..3].concat();
    file.extend(mp3_frame(false, 9, true));
    file.extend(good[3..].concat());
    let (d, _) = decode_all(&file, 1 << 17).unwrap();
    assert_eq!(d.channels, mp3_direct(&good));
    // A mitad pasa a mono: se acaba con lo que haya.
    let mut file = good[..4].concat();
    file.extend(mp3_frame(true, 9, false));
    file.extend(good[4..].concat());
    let (d, _) = decode_all(&file, 1 << 17).unwrap();
    assert_eq!(d.channels, mp3_direct(&good[..4]));
}

#[test]
fn mp3_work_is_counted_per_frame() {
    let frames: Vec<Vec<u8>> = (0..40).map(|i| mp3_frame(false, i, false)).collect();
    // Cada trama cuesta sus bytes y dos unidades por muestra y canal: con un paso de una
    // trama, 40 pasos (y uno mas para ver el final).
    let per_frame = 417 + 1152 * 2 * MP3_SAMPLE_WORK;
    let (_, steps) = decode_all(&frames.concat(), per_frame).unwrap();
    assert_eq!(steps, 41);
    // Y la memoria del decodificador se cuenta al empezar.
    let mut c = Compressed::open(&frames.concat()).unwrap();
    assert_eq!(c.step(&frames.concat(), 1, MP3_COST - 1), Step::Failed);
}

#[test]
fn webm_opus_matches_direct_decoding_and_trims_both_ends() {
    let mut r = Rng(7);
    let packets: Vec<Vec<u8>> = (0..10).map(|_| frame(&mut r, true)).collect();
    let head = opus_head(2, 0, 0, 1, 1, &[]);
    let want = direct(&head, &packets);
    assert!(want[0].iter().any(|&v| v.abs() > 1e-3), "las tramas al azar suenan");
    // CodecDelay de 6,5 ms, que con la unidad de 1 ms del archivo son 7 ms (336 muestras, como
    // Chrome), y 100 de relleno al final.
    let f = webm("A_OPUS", &head, 6_500_000, 2, &packets, 100 * 1_000_000_000 / 48_000 + 1);
    let (d, _) = decode_all(&f, usize::MAX).unwrap();
    assert_eq!(d.sample_rate, 48_000.0);
    assert_eq!(d.channels.len(), 2);
    for c in 0..2 {
        assert_eq!(d.channels[c], want[c][336..9600 - 100]);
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
    // Una cabecera de Vorbis que no vale se ve en el primer paso.
    let mut f = Vec::new();
    ogg::write_page(&mut f, 1, 0, ogg::BOS, 0, b"\x01vorbis");
    assert!(decode_all(&f, usize::MAX).is_none());
    assert!(Compressed::open(b"ID3\x04 no es nada").is_none());
    assert!(Compressed::open(b"fLaC").is_none());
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
        let start = start_cost(&Head::parse(&head).unwrap());
        assert_eq!(run(need + start), Some(need));
        assert_eq!(run(need + start - 8), None);
        assert_eq!(run(start - 1), None);
        assert_eq!(run(usize::MAX), Some(need));
    }
}

#[test]
fn webm_start_trim_matches_chrome() {
    // Medido en Chrome: (CodecDelay, unidad de tiempo, pre-skip) y muestras quitadas.
    for (delay, scale, pre, want) in [
        (6_500_000, 1_000_000, 312, 336),
        (6_400_000, 1_000_000, 312, 312),
        (6_600_000, 1_000_000, 312, 336),
        (6_500_000, 100_000, 312, 312),
        (6_550_000, 100_000, 312, 317),
        (6_500_000, 1_000_000, 0, 336),
        (0, 1_000_000, 312, 312),
        (1_000_000, 1_000_000, 312, 312),
        (20_000_000, 1_000_000, 312, 960),
    ] {
        assert_eq!(webm_skip(delay, scale, pre), want, "{delay} {scale} {pre}");
    }
    // Una unidad hostil no desborda.
    assert_eq!(webm_skip(u64::MAX, u64::MAX, 0), webm_skip(u64::MAX, u64::MAX, 0));
    assert_eq!(webm_skip(5, 0, 0), 0);
}

#[test]
fn more_streams_than_channels_are_refused_and_streams_are_counted() {
    let mut r = Rng(41);
    let ok = opus_head(2, 0, 1, 2, 0, &[0, 1]);
    let packets: Vec<Vec<u8>> = (0..3).map(|_| multistream(&mut r, 2, 0)).collect();
    assert!(decode_all(&ogg_file(&ok, &packets, 3 * 960), usize::MAX).is_some());
    // Tres flujos para dos canales: ningun archivo real lo hace, y cada flujo cuesta su estado.
    let many = opus_head(2, 0, 1, 3, 0, &[0, 1]);
    let packets: Vec<Vec<u8>> = (0..3).map(|_| multistream(&mut r, 3, 0)).collect();
    assert!(decode_all(&ogg_file(&many, &packets, 3 * 960), usize::MAX).is_none());
    assert!(decode_all(&webm("A_OPUS", &many, 0, 2, &packets, 0), usize::MAX).is_none());
    // El estado de 8 flujos cuenta 8 veces el de uno.
    let one = Head::parse(&opus_head(8, 0, 1, 1, 0, &[0; 8])).unwrap();
    let eight = Head::parse(&opus_head(8, 0, 1, 8, 0, &[0, 1, 2, 3, 4, 5, 6, 7])).unwrap();
    assert!(start_cost(&eight) - start_cost(&one) >= 7 * (MultiDecoder::bytes_for(&one) - MultiDecoder::bytes_for(&Head { streams: 0, ..one.clone() })));
    let mut c = Compressed::open(&webm("A_OPUS", &opus_head(8, 0, 1, 8, 0, &[0, 1, 2, 3, 4, 5, 6, 7]), 0, 8, &[], 0)).unwrap();
    let _ = c.step(&[], 1, usize::MAX);
    assert!(c.bytes() >= MultiDecoder::bytes_for(&eight));
}

#[test]
fn work_counts_every_decoded_stream() {
    let mut r = Rng(43);
    // Dos canales: de un flujo acoplado, o de dos acoplados (cuatro canales decodificados).
    let one = opus_head(2, 0, 1, 1, 1, &[0, 1]);
    let two = opus_head(2, 0, 1, 2, 2, &[0, 1]);
    let p1: Vec<Vec<u8>> = (0..30).map(|_| multistream(&mut r, 1, 1)).collect();
    let p2: Vec<Vec<u8>> = (0..30).map(|_| multistream(&mut r, 2, 2)).collect();
    let (_, s1) = decode_all(&ogg_file(&one, &p1, 30 * 960), 10_000).unwrap();
    let (_, s2) = decode_all(&ogg_file(&two, &p2, 30 * 960), 10_000).unwrap();
    assert!(s2 > s1 + s1 / 4, "{s1} {s2}");
}

#[test]
fn a_second_packet_that_is_not_opus_tags_is_refused() {
    let mut r = Rng(47);
    let head = opus_head(1, 0, 0, 1, 0, &[]);
    let packets: Vec<Vec<u8>> = (0..5).map(|_| frame(&mut r, false)).collect();
    let mut f = Vec::new();
    ogg::write_page(&mut f, 5, 0, ogg::BOS, 0, &head);
    for (i, p) in packets.iter().enumerate() {
        ogg::write_page(&mut f, 5, i as u32 + 1, 0, (i as i64 + 1) * 960, p);
    }
    assert!(decode_all(&f, usize::MAX).is_none());
}

#[test]
fn container_work_is_counted_too() {
    let mut r = Rng(53);
    let head = opus_head(1, 0, 0, 1, 0, &[]);
    let packets: Vec<Vec<u8>> = (0..3).map(|_| frame(&mut r, false)).collect();
    // Ogg: capturas falsas que dicen tener casi 64 KiB, cada una comprobada con su CRC.
    let good = ogg_file(&head, &packets, 3 * 960);
    let fake = [b"OggS\0".as_slice(), &[0u8; 21], &[255u8; 256]].concat();
    let mut f = good[..good.len() / 2].to_vec();
    let cut = f.len();
    for _ in 0..600 {
        f.extend_from_slice(&fake);
    }
    f.extend_from_slice(&good[cut..]);
    let (_, steps) = decode_all(&f, 1 << 17).unwrap();
    assert!(steps >= 100, "{steps} pasos");
    // WebM: miles de `Void` vacios en el cluster, antes del primer bloque.
    let w = webm("A_OPUS", &head, 0, 1, &packets, 0);
    let at = w.windows(4).position(|x| x == [0x1F, 0x43, 0xB6, 0x75]).unwrap() + 4 + 8 + uel(0xE7, 0).len();
    let voids: Vec<u8> = (0..100_000).flat_map(|_| [0xEC, 0x80]).collect();
    let fix = |v: &mut Vec<u8>, pos: usize, add: usize| {
        let n = u64::from_be_bytes(v[pos + 1..pos + 9].try_into().unwrap()) & ((1 << 56) - 1);
        v[pos + 1..pos + 9].copy_from_slice(&((n + add as u64) | (1 << 56)).to_be_bytes());
        v[pos + 1] = 1;
    };
    let mut w2 = w.clone();
    w2.splice(at..at, voids.iter().copied());
    // Tallas del segmento y del cluster.
    let seg = w2.windows(4).position(|x| x == [0x18, 0x53, 0x80, 0x67]).unwrap() + 3;
    fix(&mut w2, seg, voids.len());
    let cl = w2.windows(4).position(|x| x == [0x1F, 0x43, 0xB6, 0x75]).unwrap() + 3;
    fix(&mut w2, cl, voids.len());
    let (d, steps) = decode_all(&w2, 1 << 17).unwrap();
    assert_eq!(d.channels[0].len(), 3 * 960);
    assert!(steps >= 100_000 * 16 / (1 << 17), "{steps} pasos");
}

/// Bloque `STREAMINFO` (con su cabecera) de un flujo FLAC de 16 bits.
fn streaminfo(rate: u64, channels: u64, max_block: u16, total: u64, last: bool) -> Vec<u8> {
    let mut b = vec![if last { 0x80 } else { 0 }, 0, 0, 34];
    b.extend(16u16.to_be_bytes());
    b.extend(max_block.to_be_bytes());
    b.extend([0; 6]);
    b.extend(((rate << 44) | ((channels - 1) << 41) | (15 << 36) | total).to_be_bytes());
    b.extend([0; 16]);
    b
}

/// Trama FLAC de 16 bits con subtramas literales (`num` < 128).
fn flac_frame(num: u8, chans: &[Vec<i16>]) -> Vec<u8> {
    let n = chans[0].len();
    let mut f = vec![0xFF, 0xF8, 0x70, ((chans.len() as u8 - 1) << 4) | 0x08, num];
    f.extend(((n - 1) as u16).to_be_bytes());
    f.push(flac::crc8(&f));
    for c in chans {
        // Cabecera de subtrama (literal) y las muestras, alineadas a byte.
        f.push(0x02);
        for v in c {
            f.extend(v.to_be_bytes());
        }
    }
    let crc = flac::crc16(&f);
    f.extend(crc.to_be_bytes());
    f
}

/// `frames` tramas de `n` muestras y `ch` canales al azar.
fn flac_frames(r: &mut Rng, frames: usize, n: usize, ch: usize) -> Vec<Vec<Vec<i16>>> {
    (0..frames).map(|_| (0..ch).map(|_| (0..n).map(|_| r.next() as i16).collect()).collect()).collect()
}

fn flac_file(frames: &[Vec<Vec<i16>>], total: u64) -> Vec<u8> {
    let ch = frames[0].len() as u64;
    let mut f = b"fLaC".to_vec();
    f.extend(streaminfo(44_100, ch, 1024, total, false));
    // Un bloque de relleno al final de los metadatos.
    f.extend([0x81, 0, 0, 5, 0, 0, 0, 0, 0]);
    for (i, fr) in frames.iter().enumerate() {
        f.extend(flac_frame(i as u8, fr));
    }
    f
}

fn flac_ogg(frames: &[Vec<u8>], ch: u64, comment: bool, final_granule: i64) -> Vec<u8> {
    let mut first = b"\x7fFLAC\x01\x00\x00\x01fLaC".to_vec();
    first.extend(streaminfo(44_100, ch, 1024, 0, false));
    let mut f = Vec::new();
    ogg::write_page(&mut f, 9, 0, ogg::BOS, 0, &first);
    let mut seq = 1;
    if comment {
        ogg::write_page(&mut f, 9, 1, 0, 0, &[0x04, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0]);
        // Otro bloque de metadatos, que se salta.
        ogg::write_page(&mut f, 9, 2, 0, 0, &[0x81, 0, 0, 2, 0, 0]);
        seq = 3;
    }
    for (i, p) in frames.iter().enumerate() {
        let last = i + 1 == frames.len();
        ogg::write_page(&mut f, 9, seq, if last { ogg::EOS } else { 0 }, if last { final_granule } else { 0 }, p);
        seq += 1;
    }
    f
}

/// Lo que deberia salir de unas tramas FLAC de 16 bits.
fn flac_want(frames: &[Vec<Vec<i16>>]) -> Vec<Vec<f32>> {
    (0..frames[0].len())
        .map(|c| frames.iter().flat_map(|f| f[c].iter().map(|&v| (f64::from(v) / if v < 0 { 32_768.0 } else { 32_767.0 }) as f32)).collect())
        .collect()
}

#[test]
fn flac_samples_scale_like_chrome() {
    // Medido en Chrome (`getChannelData` de archivos de 8, 12, 16 y 20 bits): hasta 16 bits,
    // positivos entre 32 767 y negativos entre 32 768 tras llevarlos a 16; con mas, simetrico.
    let f = |v: i64, bits| (v as f64 * flac_scale(bits)[usize::from(v >= 0)]) as f32;
    assert_eq!(f(3, 8), 0.023_438_215_3_f64 as f32);
    assert_eq!(f(-50, 8), -0.390_625);
    assert_eq!(f(51, 12), 0.024_903_103_7_f64 as f32);
    assert_eq!(f(7795, 16), 0.237_891_778_f64 as f32);
    assert_eq!((f(32_767, 16), f(-32_768, 16), f(0, 16)), (1.0, -1.0, 0.0));
    assert_eq!(f(13_138, 20), 0.025_058_746_3_f64 as f32);
    // Igual que el WAV de 16 bits con todos los valores.
    let all: Vec<u8> = (i16::MIN..=i16::MAX).flat_map(|v| v.to_le_bytes()).collect();
    let mut w = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x44\xac\0\0\x88\x58\x01\0\x02\0\x10\0data".to_vec();
    w.extend((all.len() as u32).to_le_bytes());
    w.extend(&all);
    let wav = rsm_webaudio::wav::decode(&w).unwrap();
    let ours: Vec<f32> = (i16::MIN..=i16::MAX).map(|v| f(i64::from(v), 16)).collect();
    assert_eq!(wav.channels[0], ours);
}

#[test]
fn flac_files_decode_exactly_and_skip_broken_frames() {
    let mut r = Rng(29);
    let frames = flac_frames(&mut r, 6, 1000, 3);
    let want = flac_want(&frames);
    // El total de `STREAMINFO` no recorta nada, como en Chrome.
    let f = flac_file(&frames, 2500);
    let (d, _) = decode_all(&f, usize::MAX).unwrap();
    assert_eq!(d.sample_rate, 44_100.0);
    assert_eq!(d.channels, want);
    // Tras una etiqueta ID3v2 vale; tras otra basura, no.
    let mut id3 = b"ID3\x04\x00\x00\x00\x00\x00\x05abcde".to_vec();
    id3.extend(&f);
    assert_eq!(decode_all(&id3, usize::MAX).unwrap().0.channels, want);
    let mut junk = vec![0u8; 7];
    junk.extend(&f);
    assert!(Compressed::open(&junk).is_none());
    // Una trama rota se salta, con basura entre tramas; la ultima cortada no sale.
    let mut g = flac_file(&frames[..2], 0);
    let mut broken = flac_frame(2, &frames[2]);
    broken[100] ^= 0x40;
    g.extend(broken);
    g.extend([0xFF, 0xF8, 0x12, 0x34, 0, 0, 0]);
    for (i, fr) in frames.iter().enumerate().skip(3) {
        g.extend(flac_frame(i as u8, fr));
    }
    g.truncate(g.len() - 3);
    let (d, _) = decode_all(&g, usize::MAX).unwrap();
    let kept = [&frames[..2], &frames[3..5]].concat();
    assert_eq!(d.channels, flac_want(&kept));
    // Tramas que no cuadran con el flujo (otros canales): nada que dar.
    let mut h = flac_file(&frames[..1], 0);
    h.truncate(h.len() - flac_frame(0, &frames[0]).len());
    h.extend(flac_frame(0, &frames[0][..2]));
    assert!(decode_all(&h, usize::MAX).is_none());
    // Solo cabeceras, o metadatos que no acaban.
    assert!(decode_all(&flac_file(&frames, 0)[..4 + 38 + 9], usize::MAX).is_none());
    let mut open_meta = b"fLaC".to_vec();
    open_meta.extend(streaminfo(44_100, 3, 1024, 0, false));
    open_meta.extend(flac_frame(0, &frames[0]));
    assert!(Compressed::open(&open_meta).is_none());
}

#[test]
fn flac_in_ogg_and_webm_uses_every_frame() {
    let mut r = Rng(31);
    let frames = flac_frames(&mut r, 5, 700, 2);
    let want = flac_want(&frames);
    let mut packets: Vec<Vec<u8>> = frames.iter().enumerate().map(|(i, f)| flac_frame(i as u8, f)).collect();
    // Un CRC-16 mal no impide usar la trama, como en Chrome.
    *packets[1].last_mut().unwrap() ^= 0xFF;
    // La posicion de granulo final no recorta.
    let (d, _) = decode_all(&flac_ogg(&packets, 2, true, 100), usize::MAX).unwrap();
    assert_eq!((d.sample_rate, &d.channels), (44_100.0, &want));
    // Sin `VORBIS_COMMENT` tras la primera cabecera no vale (como en Chrome).
    assert!(decode_all(&flac_ogg(&packets, 2, false, 0), usize::MAX).is_none());
    let mut private = b"fLaC".to_vec();
    private.extend(streaminfo(44_100, 2, 1024, 0, true));
    let (d, _) = decode_all(&webm("A_FLAC", &private, 0, 2, &packets, 0), usize::MAX).unwrap();
    assert_eq!((d.sample_rate, &d.channels), (44_100.0, &want));
    // Sin `fLaC` en `CodecPrivate`, no.
    assert!(Compressed::open(&webm("A_FLAC", &private[4..], 0, 2, &packets, 0)).is_none());
    // Una trama que no se puede leer se salta.
    packets[2].truncate(20);
    let (d, _) = decode_all(&flac_ogg(&packets, 2, true, 0), usize::MAX).unwrap();
    assert_eq!(d.channels, flac_want(&[&frames[..2], &frames[3..]].concat()));
}

/// Trama FLAC de 16 bits de `ch` canales constantes `v` y `n` muestras: pocos bytes y
/// muchas muestras.
fn flac_constant(num: u8, n: usize, ch: usize, v: i16) -> Vec<u8> {
    let mut f = vec![0xFF, 0xF8, 0x70, ((ch as u8 - 1) << 4) | 0x08, num];
    f.extend(((n - 1) as u16).to_be_bytes());
    f.push(flac::crc8(&f));
    for _ in 0..ch {
        f.push(0x00);
        f.extend(v.to_be_bytes());
    }
    let crc = flac::crc16(&f);
    f.extend(crc.to_be_bytes());
    f
}

#[test]
fn flac_headers_are_checked() {
    let mut r = Rng(41);
    let frames = flac_frames(&mut r, 3, 500, 2);
    let want = flac_want(&frames);
    let f = flac_file(&frames, 0);
    // ID3v2 con pie: 10 bytes mas; un tamano que no es «syncsafe» no es una etiqueta.
    let mut id3 = b"ID3\x04\x00\x10\x00\x00\x00\x05abcde3DI\x04\x00\x10\x00\x00\x00\x05".to_vec();
    id3.extend(&f);
    assert_eq!(decode_all(&id3, usize::MAX).unwrap().0.channels, want);
    let mut bad = b"ID3\x04\x00\x00\x00\x00\x00\x85".to_vec();
    bad.resize(10 + 0x85, 0);
    bad.extend(&f);
    assert!(Compressed::open(&bad).is_none());
    let packets: Vec<Vec<u8>> = frames.iter().enumerate().map(|(i, fr)| flac_frame(i as u8, fr)).collect();
    let good = flac_ogg(&packets, 2, true, 0);
    assert_eq!(decode_all(&good, usize::MAX).unwrap().0.channels, want);
    // En Ogg, solo la version 1 de la correspondencia y un primer bloque `STREAMINFO`.
    for (off, v) in [(5, 2u8), (13, 0x01)] {
        let mut first = b"\x7fFLAC\x01\x00\x00\x01fLaC".to_vec();
        first.extend(streaminfo(44_100, 2, 1024, 0, false));
        first[off] = v;
        let mut g = Vec::new();
        ogg::write_page(&mut g, 9, 0, ogg::BOS, 0, &first);
        ogg::write_page(&mut g, 9, 1, 0, 0, &[0x84, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0]);
        for (i, p) in packets.iter().enumerate() {
            ogg::write_page(&mut g, 9, 2 + i as u32, 0, 0, p);
        }
        assert!(decode_all(&g, usize::MAX).is_none(), "{off}");
    }
    // En WebM, solo `A_FLAC`.
    let mut private = b"fLaC".to_vec();
    private.extend(streaminfo(44_100, 2, 1024, 0, true));
    assert!(Compressed::open(&webm("A_ALAC", &private, 0, 2, &packets, 0)).is_none());
}

#[test]
fn flac_work_counts_samples_and_broken_frames() {
    // Tramas de pocos bytes y 2 x 1024 muestras: el trabajo son las muestras.
    let mut f = flac_file(&flac_frames(&mut Rng(43), 1, 1024, 2), 0);
    for i in 1..40 {
        f.extend(flac_constant(i, 1024, 2, 100));
    }
    let (d, steps) = decode_all(&f, 5000).unwrap();
    assert_eq!(d.channels[0].len(), 40 * 1024);
    assert!(steps >= 12, "{steps} pasos");
    // Una trama rota cuesta como una entera aunque sea corta.
    let mut g = flac_file(&flac_frames(&mut Rng(47), 1, 1024, 2), 0);
    for i in 1..40 {
        let mut b = flac_constant(i, 1024, 2, 100);
        *b.last_mut().unwrap() ^= 1;
        g.extend(b);
    }
    let (d, steps) = decode_all(&g, 5000).unwrap();
    assert_eq!(d.channels[0].len(), 1024);
    assert!(steps >= 12, "{steps} pasos");
}

/// Trama FLAC mono de 16 bits y 1024 muestras con una subtrama LPC de orden 32 (todo a cero).
fn flac_lpc32(num: u8) -> Vec<u8> {
    let mut f = vec![0xFF, 0xF8, 0x70, 0x08, num];
    f.extend(1023u16.to_be_bytes());
    f.push(flac::crc8(&f));
    let mut bits: Vec<u8> = Vec::new();
    let put = |bits: &mut Vec<u8>, v: u64, n: u32| bits.extend((0..n).rev().map(|i| ((v >> i) & 1) as u8));
    put(&mut bits, 0, 1);
    put(&mut bits, 63, 6);
    put(&mut bits, 0, 1);
    // 32 muestras iniciales de 16 bits, precision 15, desplazamiento 0, 32 coeficientes.
    bits.extend(std::iter::repeat_n(0, 16 * 32));
    put(&mut bits, 14, 4);
    put(&mut bits, 0, 5);
    bits.extend(std::iter::repeat_n(0, 15 * 32));
    // Rice, orden de particion 0, parametro 0: un «1» por residuo 0.
    put(&mut bits, 0, 2);
    put(&mut bits, 0, 4);
    put(&mut bits, 0, 4);
    bits.extend(std::iter::repeat_n(1, 1024 - 32));
    f.extend(bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | b << (7 - i))));
    let crc = flac::crc16(&f);
    f.extend(crc.to_be_bytes());
    f
}

#[test]
fn flac_lpc_work_counts_its_order() {
    // Cada muestra de una subtrama LPC de orden 32 cuesta 3 (1 + 32 / 16): 20 tramas de 1024
    // muestras y unos 260 bytes, con pasos de 5000, van de dos en dos (contando 1 por
    // muestra irian de cuatro en cuatro).
    let mut file = b"fLaC".to_vec();
    file.extend(streaminfo(44_100, 1, 1024, 0, true));
    for i in 0..20 {
        file.extend(flac_lpc32(i));
    }
    let (d, steps) = decode_all(&file, 5000).unwrap();
    assert_eq!(d.channels[0].len(), 20 * 1024);
    assert!(d.channels[0].iter().all(|&v| v == 0.0));
    assert!(steps >= 9, "{steps} pasos");
}

#[test]
fn flac_steps_are_bounded_and_grow_within_the_room() {
    let mut r = Rng(37);
    let frames = flac_frames(&mut r, 40, 1024, 2);
    let f = flac_file(&frames, 0);
    // 2048 muestras por trama: con un trabajo de 5000, dos tramas por paso como mucho.
    let (d, steps) = decode_all(&f, 5000).unwrap();
    assert_eq!(d.channels, flac_want(&frames));
    assert!(steps >= 20, "{steps} pasos");
    // Basura larga: la busqueda de la siguiente trama tambien va por pasos.
    let mut g = flac_file(&frames[..1], 0);
    g.extend(vec![0x55; 1 << 20]);
    g.extend(flac_frame(1, &frames[1]));
    let (d, steps) = decode_all(&g, 5000).unwrap();
    assert_eq!(d.channels[0].len(), 2048);
    assert!(steps >= (1 << 20) / 5000, "{steps} pasos");
    let need = 40 * 1024 * 2 * 4;
    let start = flac_cost(&flac::parse_metadata(&f[4..], 8).unwrap().0);
    let run = |room: usize| {
        let mut c = Compressed::open(&f).unwrap();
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
    assert_eq!(run(need + start), Some(need));
    assert_eq!(run(need + start - 8), None);
    assert_eq!(run(start - 1), None);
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
        flac_file(&flac_frames(&mut r, 4, 300, 2), 0),
        flac_ogg(&flac_frames(&mut r, 4, 300, 1).iter().enumerate().map(|(i, f)| flac_frame(i as u8, f)).collect::<Vec<_>>(), 1, true, 0),
        [lame_frame(false, 100, 900), (0..10).map(|i| mp3_frame(i % 4 == 3, i, i % 5 == 4)).collect::<Vec<_>>().concat()].concat(),
        opus_mp4(2, 100, &packets, Some((11_000, 200))),
        vorbis_ogg(&vorbis_headers(2, 44_100), &vorbis_packets(&mut r, 2, 12), 0, 0),
        webm("A_VORBIS", &xiph(&vorbis_headers(3, 22_050)), 1_000_000, 3, &vorbis_packets(&mut r, 3, 8), 300_000),
    ];
    for (b, base) in bases.iter().enumerate() {
        // Vorbis, como Chrome, puede dar valores no finitos (libros con valores enormes).
        let vorbis = b >= bases.len() - 2;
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
            assert!(vorbis || d.channels.iter().all(|ch| ch.iter().all(|v| v.is_finite())));
        }
    }
}

/// Escritor de bits de Vorbis (del menos significativo al mas).
#[derive(Default)]
struct Lsb {
    out: Vec<u8>,
    bit: usize,
}

impl Lsb {
    fn put(&mut self, v: u64, n: u32) {
        for i in 0..n {
            if self.bit.is_multiple_of(8) {
                self.out.push(0);
            }
            if (v >> i) & 1 == 1 {
                *self.out.last_mut().unwrap() |= 1 << (self.bit % 8);
            }
            self.bit += 1;
        }
    }
}

/// Cabeceras de un Vorbis sencillo con bloques de 64: un libro escalar de dos entradas (valores
/// -1 y 1), suelo 1 de dos puntos, residuo 1 de una particion de 32 y un modo.
fn vorbis_headers(channels: usize, rate: u32) -> [Vec<u8>; 3] {
    let mut id = b"\x01vorbis\0\0\0\0".to_vec();
    id.push(channels as u8);
    id.extend(rate.to_le_bytes());
    id.extend([0; 12]);
    id.extend([0x66, 1]);
    let comment = b"\x03vorbis\0\0\0\0\0\0\0\0\x01".to_vec();
    let mut w = Lsb::default();
    for &b in b"\x05vorbis" {
        w.put(u64::from(b), 8);
    }
    w.put(0, 8);
    // Libro: dimension 1, dos entradas de longitud 1, valores -1 + 2 * (0 o 1).
    w.put(0x56_4342, 24);
    w.put(1, 16);
    w.put(2, 24);
    w.put(0, 1);
    w.put(0, 1);
    w.put(0, 5);
    w.put(0, 5);
    w.put(1, 4);
    w.put(0x8000_0000 | 788 << 21 | 1, 32);
    w.put(789 << 21 | 1, 32);
    w.put(0, 4);
    w.put(0, 1);
    w.put(0, 1);
    w.put(1, 1);
    // Transformadas de tiempo: una, a cero.
    w.put(0, 6);
    w.put(0, 16);
    // Suelo 1 sin particiones, multiplicador 1, X de 6 bits.
    w.put(0, 6);
    w.put(1, 16);
    w.put(0, 5);
    w.put(0, 2);
    w.put(6, 4);
    // Residuo 1: de 0 a 32, particion de 32, una clase, libro de clases 0, pasada 0 con el 0.
    w.put(0, 6);
    w.put(1, 16);
    w.put(0, 24);
    w.put(32, 24);
    w.put(31, 24);
    w.put(0, 6);
    w.put(0, 8);
    w.put(1, 3);
    w.put(0, 1);
    w.put(0, 8);
    // Un mapeo sin acoplar, un submapa; un modo corto.
    w.put(0, 6);
    w.put(0, 16);
    w.put(0, 1);
    w.put(0, 1);
    w.put(0, 2);
    w.put(0, 8);
    w.put(0, 8);
    w.put(0, 8);
    w.put(0, 6);
    w.put(0, 1);
    w.put(0, 16);
    w.put(0, 16);
    w.put(0, 8);
    w.put(1, 1);
    [id, comment, w.out]
}

/// Paquetes de audio al azar para [`vorbis_headers`]: 32 muestras cada uno (el primero, ninguna).
fn vorbis_packets(r: &mut Rng, channels: usize, n: usize) -> Vec<Vec<u8>> {
    (0..n)
        .map(|_| {
            let mut w = Lsb::default();
            w.put(0, 1);
            for _ in 0..channels {
                w.put(1, 1);
                w.put(u64::from(150 + r.next() % 100), 8);
                w.put(u64::from(150 + r.next() % 100), 8);
            }
            for _ in 0..channels {
                w.put(0, 1);
                w.put(u64::from(r.next()), 32);
            }
            w.out
        })
        .collect()
}

/// Lo que da `vorbis::Decoder` con los paquetes uno tras otro: canales en el orden de Vorbis.
fn vorbis_direct(h: &[Vec<u8>; 3], packets: &[Vec<u8>]) -> Vec<Vec<f32>> {
    let id = vorbis::Ident::parse(&h[0]).unwrap();
    let mut d = vorbis::Decoder::new(id, vorbis::Setup::parse(&id, &h[2]).unwrap());
    let mut out = vec![Vec::new(); id.channels];
    for p in packets {
        let n = d.decode(p).unwrap_or(0);
        for (c, o) in out.iter_mut().enumerate() {
            o.extend_from_slice(&d.channel(c)[..n]);
        }
    }
    out
}

/// Ogg Vorbis con una pagina por paquete: granulos con las muestras de cada uno mas `offset`, y
/// `end` mas en la ultima.
fn vorbis_ogg(h: &[Vec<u8>; 3], packets: &[Vec<u8>], offset: i64, end: i64) -> Vec<u8> {
    let mut f = Vec::new();
    for (i, x) in h.iter().enumerate() {
        ogg::write_page(&mut f, 3, i as u32, if i == 0 { ogg::BOS } else { 0 }, 0, x);
    }
    for (i, p) in packets.iter().enumerate() {
        let last = i + 1 == packets.len();
        let g = 32 * i as i64 + offset + if last { end } else { 0 };
        ogg::write_page(&mut f, 3, 3 + i as u32, if last { ogg::EOS } else { 0 }, g, p);
    }
    f
}

/// `CodecPrivate` de Matroska con las tres cabeceras (encaje de Xiph).
fn xiph(h: &[Vec<u8>; 3]) -> Vec<u8> {
    let mut v = vec![2u8];
    for x in &h[..2] {
        v.extend(std::iter::repeat_n(255, x.len() / 255));
        v.push((x.len() % 255) as u8);
    }
    for x in h {
        v.extend(x);
    }
    v
}

#[test]
fn vorbis_in_ogg_matches_direct_decoding_and_granules_trim_like_chrome() {
    let mut r = Rng(31);
    let h = vorbis_headers(2, 44_100);
    let packets = vorbis_packets(&mut r, 2, 20);
    let all = vorbis_direct(&h, &packets);
    assert_eq!(all[0].len(), 19 * 32);
    assert!(all[0].iter().any(|v| v.abs() > 1e-3));
    let got = |offset, end| decode_all(&vorbis_ogg(&h, &packets, offset, end), usize::MAX).map(|(d, _)| d);
    let d = got(0, 0).unwrap();
    assert_eq!((d.sample_rate, &d.channels), (44_100.0, &all));
    // Medido en Chrome: la ultima posicion de granulo quita del final, como mucho el ultimo
    // paquete; una mayor no anade nada.
    assert_eq!(got(0, -20).unwrap().channels[0], all[0][..all[0].len() - 20]);
    assert_eq!(got(0, -1000).unwrap().channels[0], all[0][..all[0].len() - 32]);
    assert_eq!(got(0, 700).unwrap().channels, all);
    // La primera, si es menor que lo decodificado, quita del principio (aunque pase del primer
    // paquete con muestras); si es mayor no cambia nada.
    assert_eq!(got(-40, 0).unwrap().channels[1], all[1][40..]);
    assert_eq!(got(-300, 0).unwrap().channels[1], all[1][300..]);
    assert_eq!(got(1000, 0).unwrap().channels, all);
    assert!(got(-10_000, 0).is_none());
}

#[test]
fn vorbis_in_webm_trims_codec_delay_and_discard_padding_at_its_rate() {
    let mut r = Rng(37);
    let h = vorbis_headers(1, 22_050);
    let packets = vorbis_packets(&mut r, 1, 30);
    let all = vorbis_direct(&h, &packets);
    let got = |delay, pad| decode_all(&webm("A_VORBIS", &xiph(&h), delay, 1, &packets, pad), usize::MAX).unwrap().0;
    let d = got(0, 0);
    assert_eq!((d.sample_rate, &d.channels), (22_050.0, &all));
    // Medido en Chrome: redondeado a la muestra mas cercana a la frecuencia del flujo (sin
    // pasar por la escala de tiempo del archivo, al contrario que Opus).
    let ns = |n: f64| (n * 1e9 / 22_050.0) as u64;
    assert_eq!(got(ns(10.4), 0).channels[0], all[0][10..]);
    assert_eq!(got(ns(10.6), 0).channels[0], all[0][11..]);
    assert_eq!(got(0, ns(7.0) as i64 + 1).channels[0], all[0][..all[0].len() - 7]);
    // Los canales y la frecuencia son los de la cabecera, no los de la pista.
    let w = webm("A_VORBIS", &xiph(&h), 0, 2, &packets, 0);
    assert_eq!(decode_all(&w, usize::MAX).unwrap().0.channels, all);
}

#[test]
fn vorbis_channels_go_in_chrome_order() {
    let mut r = Rng(41);
    for ch in 1..=8 {
        let h = vorbis_headers(ch, 48_000);
        let packets = vorbis_packets(&mut r, ch, 6);
        let all = vorbis_direct(&h, &packets);
        let d = decode_all(&vorbis_ogg(&h, &packets, 0, 0), usize::MAX).unwrap().0;
        for (i, o) in d.channels.iter().enumerate() {
            assert_eq!(o, &all[ORDER[ch][i]], "{ch} {i}");
        }
    }
    // Seis: L, C, R, traseros y LFE de Vorbis pasan a L, R, C, LFE y traseros.
    assert_eq!(ORDER[6], [0, 2, 1, 5, 3, 4]);
}

#[test]
fn vorbis_headers_and_broken_packets() {
    let mut r = Rng(43);
    let h = vorbis_headers(2, 44_100);
    let mut packets = vorbis_packets(&mut r, 2, 10);
    let all = vorbis_direct(&h, &packets);
    // Un paquete vacio, uno que no es de audio y uno cortado: los dos primeros se saltan sin
    // cambiar el estado y el ultimo da lo que se pueda leer (como Chrome).
    packets.insert(4, Vec::new());
    packets.insert(6, vec![1, 2, 3]);
    let d = decode_all(&vorbis_ogg(&h, &packets, 0, 0), usize::MAX).unwrap().0;
    assert_eq!(d.channels, all);
    // Comentario o configuracion que no valen, configuracion que no cabe y encaje roto.
    let mut bad = h.clone();
    bad[1][0] = 4;
    assert!(decode_all(&vorbis_ogg(&bad, &packets, 0, 0), usize::MAX).is_none());
    let mut bad = h.clone();
    bad[2].truncate(20);
    assert!(decode_all(&vorbis_ogg(&bad, &packets, 0, 0), usize::MAX).is_none());
    let f = vorbis_ogg(&h, &packets, 0, 0);
    // Un byte menos de lo que ocupan bloques, estado y configuracion.
    let id = vorbis::Ident::parse(&h[0]).unwrap();
    let need = vorbis::Decoder::bytes_for(&id) + VORBIS_FIXED + vorbis::Setup::parse(&id, &h[2]).unwrap().bytes();
    let mut c = Compressed::open(&f).unwrap();
    while c.step(&f, usize::MAX, need - 1) == Step::More {}
    assert!(c.finish().channels.is_empty());
    let mut x = xiph(&h);
    x[1] = 200;
    assert!(decode_all(&webm("A_VORBIS", &x, 0, 2, &packets, 0), usize::MAX).is_none());
    assert!(Compressed::open(&webm("A_VORBIS", &x[..3], 0, 2, &packets, 0)).is_none());
}

#[test]
fn vorbis_work_counts_blocks_and_setup() {
    let mut r = Rng(47);
    let h = vorbis_headers(8, 44_100);
    let packets = vorbis_packets(&mut r, 8, 40);
    let f = vorbis_ogg(&h, &packets, 0, 0);
    // Cada paquete, al menos 8 canales por 32 muestras: con 1000 de trabajo, como mucho cuatro
    // por paso.
    let (d, steps) = decode_all(&f, 1000).unwrap();
    assert_eq!(d.channels[0].len(), 39 * 32);
    assert!(steps >= 10, "{steps} pasos");
    // Su memoria se cuenta al crearlo: bloques y configuracion (las muestras pasan del
    // decodificador a la salida sin copia); y crearlo es trabajo (el paso acaba ahi, sin
    // decodificar).
    let mut c = Compressed::open(&f).unwrap();
    while c.bytes() == 0 {
        assert_eq!(c.step(&f, 1000, usize::MAX), Step::More);
    }
    assert_eq!(c.out.frames_in(), 0);
    let id = vorbis::Ident::parse(&h[0]).unwrap();
    let setup = vorbis::Setup::parse(&id, &h[2]).unwrap().bytes();
    assert!(c.bytes() >= vorbis::Decoder::bytes_for(&id) + setup);
    assert_eq!(c.pcm.capacity(), 0);
    // En WebM tambien: la configuracion va en `CodecPrivate` y se crea en el primer paso.
    let w = webm("A_VORBIS", &xiph(&h), 0, 8, &packets, 0);
    let mut c = Compressed::open(&w).unwrap();
    assert_eq!(c.step(&w, 1000, usize::MAX), Step::More);
    assert!(c.bytes() > 0);
    assert_eq!(c.out.frames_in(), 0);
}

#[test]
fn vorbis_needs_exactly_the_room_it_counts() {
    let mut r = Rng(53);
    let h = vorbis_headers(2, 44_100);
    let packets = vorbis_packets(&mut r, 2, 4);
    for f in [vorbis_ogg(&h, &packets, 0, 0), webm("A_VORBIS", &xiph(&h), 0, 2, &packets, 0)] {
        // Con `room`, si el decodificador cabe o no (sin desbordar nunca la resta).
        let starts = |room: usize| {
            let mut c = Compressed::open(&f).unwrap();
            while c.bytes() == 0 {
                if c.step(&f, 1, room) != Step::More || c.bytes() > 0 {
                    break;
                }
            }
            c.bytes()
        };
        assert!(starts(usize::MAX) > 0);
        // El menor sitio con el que empieza; alrededor, ni un byte de mas ni restas que se pasen.
        let (mut lo, mut hi) = (0, 64 << 20);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if starts(mid) > 0 { hi = mid } else { lo = mid }
        }
        let id = vorbis::Ident::parse(&h[0]).unwrap();
        let setup = vorbis::Setup::parse(&id, &h[2]).unwrap().bytes();
        assert_eq!(hi, vorbis::Decoder::bytes_for(&id) + VORBIS_FIXED + setup);
        for room in hi - 3000..hi + 3000 {
            assert_eq!(starts(room) > 0, room >= hi, "{room}");
        }
    }
}

/// Decodifica `bytes` (remuestreado a `rate` si se da) por pasos de `work` con `room` bytes
/// de margen en total: lo decodificado, lo que llego a ocupar y lo mas que ocupo aparte de la
/// salida (el estado, un paquete y la ventana del remuestreo).
fn decode_peak(bytes: &[u8], rate: Option<f32>, work: usize, room: usize) -> Option<(AudioData, usize, usize)> {
    let mut c = Compressed::open(bytes)?;
    if let Some(r) = rate {
        c = c.resample_to(r);
    }
    let (mut peak, mut extra) = (0, 0);
    for _ in 0..1_000_000 {
        let st = c.step(bytes, work, room.saturating_sub(c.bytes()));
        peak = peak.max(c.bytes());
        extra = extra.max(c.bytes() - c.out.chans.iter().map(Vec::capacity).sum::<usize>());
        match st {
            Step::More => {}
            Step::Done => {
                let d = c.into_decoded();
                // Sin capacidad de mas al acabar.
                assert!(d.channels.iter().all(|c| c.capacity() == c.len() && c.len() == d.frames * 4));
                let channels = d.channels.iter().map(|c| c.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()).collect();
                return Some((AudioData { sample_rate: d.rate, channels }, peak, extra));
            }
            Step::Failed => return None,
        }
    }
    panic!("no acaba");
}

/// Con la longitud que dice el contenedor, la salida se reserva de una vez: lo mas que ocupa es
/// la salida y el estado (no el doble al crecer). Sin longitud, crece doblando.
#[test]
fn the_declared_length_is_reserved_once() {
    let mut r = Rng(41);
    let frames = flac_frames(&mut r, 40, 1000, 2);
    let out = 40_000 * 2 * 4;
    let (d, peak, extra) = decode_peak(&flac_file(&frames, 40_000), None, 1 << 12, usize::MAX).unwrap();
    assert_eq!(d.channels, flac_want(&frames));
    assert!(peak <= out + extra && extra < 64 << 10, "{peak} {extra}");
    // Sin total en `STREAMINFO`: dobla desde un segundo (48 000 tramas), mas que la salida.
    let (d, peak, extra) = decode_peak(&flac_file(&frames, 0), None, 1 << 12, usize::MAX).unwrap();
    assert_eq!(d.channels, flac_want(&frames));
    assert!(peak - extra >= 48_000 * 2 * 4, "{peak}");
    // Ogg: la posicion de granulo de la ultima pagina, sin el pre-skip.
    let mut r = Rng(43);
    let packets: Vec<Vec<u8>> = (0..30).map(|_| frame(&mut r, false)).collect();
    let head = opus_head(1, 312, 0, 1, 0, &[]);
    let f = ogg_file(&head, &packets, 30 * 960);
    assert_eq!(last_granule(&f), Some(30 * 960));
    let (d, peak, extra) = decode_peak(&f, None, 1 << 12, usize::MAX).unwrap();
    assert_eq!(d.channels[0].len(), 30 * 960 - 312);
    assert_eq!(peak - extra, (30 * 960 - 312) * 4);
    // MP3 con LAME: lo que quedara tras recortar.
    let f = [lame_frame(false, 576, 0), (0..8).map(|i| mp3_frame(false, 2 + i, false)).collect::<Vec<_>>().concat()].concat();
    let (d, peak, extra) = decode_peak(&f, None, 1 << 12, usize::MAX).unwrap();
    assert_eq!(peak - extra, d.channels[0].len() * 2 * 4);
}

/// Una longitud que dice mucho mas de lo que hay no se reserva entera: como mucho
/// `MAX_HINT_FRAMES_PER_BYTE` tramas por byte del archivo, y nunca mas que el margen.
#[test]
fn declared_lengths_that_overstate_are_capped() {
    let mut r = Rng(47);
    let frames = flac_frames(&mut r, 4, 1000, 2);
    let f = flac_file(&frames, (1 << 36) - 1);
    let cap = f.len() * MAX_HINT_FRAMES_PER_BYTE as usize * 2 * 4;
    let (d, peak, extra) = decode_peak(&f, None, 1 << 12, usize::MAX).unwrap();
    assert_eq!(d.channels, flac_want(&frames));
    assert!(peak - extra <= cap && peak - extra > 4000 * 2 * 4, "{peak} {cap}");
    // Con poco margen, lo que quepa: lo justo de cada vez.
    let room = 200_000;
    let (d, peak, _) = decode_peak(&f, None, 1 << 12, room).unwrap();
    assert_eq!(d.channels, flac_want(&frames));
    assert!(peak <= room, "{peak}");
    // Lo mismo con la ultima pagina de un Ogg.
    let mut r = Rng(53);
    let packets: Vec<Vec<u8>> = (0..10).map(|_| frame(&mut r, false)).collect();
    let head = opus_head(1, 0, 0, 1, 0, &[]);
    let f = ogg_file(&head, &packets, i64::MAX / 2);
    let cap = f.len() * MAX_HINT_FRAMES_PER_BYTE as usize * 4;
    let (d, peak, extra) = decode_peak(&f, None, 1 << 12, usize::MAX).unwrap();
    assert_eq!(d.channels[0].len(), 10 * 960);
    assert!(peak - extra <= cap, "{peak} {cap}");
    // Subiendo de frecuencia (de 1000 a 48 000 Hz, 48 veces), el tope es de tramas de salida.
    let frames = flac_frames(&mut r, 1, 100, 1);
    let mut f = flac_file(&frames, (1 << 36) - 1);
    let info = ((1000u64 << 44) | (15 << 36) | ((1 << 36) - 1)).to_be_bytes();
    f[18..26].copy_from_slice(&info);
    let cap = f.len() * MAX_HINT_FRAMES_PER_BYTE as usize * 4;
    let (d, peak, extra) = decode_peak(&f, Some(48_000.0), 1 << 12, usize::MAX).unwrap();
    assert_eq!((d.sample_rate, d.channels[0].len()), (48_000.0, 4800));
    assert!(peak - extra <= cap, "{peak} {cap}");
}

/// Remuestrear mientras se decodifica da lo mismo, bit a bit, que remuestrear lo decodificado
/// entero, con los recortes del principio y del final (que nunca se remuestrean antes de
/// saberse), y de la entrada solo queda la ventana del nucleo.
#[test]
fn resampling_while_decoding_matches_resampling_after() {
    let whole = |d: &AudioData, to: f32| -> Vec<Vec<f32>> {
        let r = Resampler::new(d.sample_rate, to, d.frames()).unwrap();
        d.channels
            .iter()
            .map(|c| {
                let mut o = vec![0.0; r.out_len()];
                r.fill(c, 0, &mut o);
                o
            })
            .collect()
    };
    let mut r = Rng(59);
    let frames = flac_frames(&mut r, 30, 1000, 2);
    let mp3 = [lame_frame(false, 700, 1500), (0..8).map(|i| mp3_frame(false, 2 + i, false)).collect::<Vec<_>>().concat()].concat();
    let packets: Vec<Vec<u8>> = (0..40).map(|_| frame(&mut r, true)).collect();
    let opus = ogg_file(&opus_head(2, 312, 0, 1, 1, &[]), &packets, 40 * 960 - 500);
    // Vorbis en Ogg con la primera posicion de granulo tras cinco paquetes, que quita 100
    // muestras del principio (ya decodificadas).
    let h = vorbis_headers(2, 44_100);
    let vp = vorbis_packets(&mut r, 2, 20);
    let mut vorbis = Vec::new();
    for (i, x) in h.iter().enumerate() {
        ogg::write_page(&mut vorbis, 3, i as u32, if i == 0 { ogg::BOS } else { 0 }, 0, x);
    }
    for (i, p) in vp.iter().enumerate() {
        let last = i + 1 == vp.len();
        let g = if i < 5 { -1 } else { 32 * i as i64 - 100 };
        ogg::write_page(&mut vorbis, 3, 3 + i as u32, if last { ogg::EOS } else { 0 }, g, p);
    }
    assert_eq!(decode_all(&vorbis, usize::MAX).unwrap().0.channels[0], vorbis_direct(&h, &vp)[0][100..]);
    for f in [flac_file(&frames, 30_000), flac_file(&frames, 0), mp3, opus, vorbis] {
        let (plain, _, _) = decode_peak(&f, None, 1 << 12, usize::MAX).unwrap();
        for to in [48_000.0, 22_050.0, 96_000.0, 44_100.0] {
            for work in [1 << 10, 1 << 17] {
                let (d, _, extra) = decode_peak(&f, Some(to), work, usize::MAX).unwrap();
                let want = if to == plain.sample_rate { plain.channels.clone() } else { whole(&plain, to) };
                assert_eq!(d.sample_rate, to);
                assert_eq!(d.channels.len(), want.len());
                for (a, b) in d.channels.iter().zip(&want) {
                    assert!(a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits()), "{to} {work}");
                }
                // Estado, un paquete y la ventana (unas decenas de miles de muestras).
                assert!(extra < 512 << 10, "{extra}");
            }
        }
    }
}

/// Una caja de MP4.
fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(body);
    b
}

/// Una caja completa (version y banderas delante).
fn mp4_full(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![version, 0, 0, 0];
    v.extend_from_slice(body);
    mp4_box(kind, &v)
}

/// MP4 con una pista Opus de `packets` (de 960 muestras cada uno) en un solo bloque, como los
/// que se le dieron a Chrome (escalas de 48 kHz): `dOps` con `pre_skip` y, si hay, una lista de
/// edicion con su duracion y su `media_time`.
fn opus_mp4(channels: u8, pre_skip: u16, packets: &[Vec<u8>], edit: Option<(u32, i32)>) -> Vec<u8> {
    let be = |v: u32| v.to_be_bytes();
    let n = packets.len() as u32;
    let mut dops = vec![0, channels];
    dops.extend_from_slice(&pre_skip.to_be_bytes());
    dops.extend_from_slice(&be(48_000));
    dops.extend_from_slice(&[0, 0, 0]);
    let mut entry = vec![0; 6];
    entry.extend_from_slice(&[0, 1]);
    entry.extend_from_slice(&[0; 8]);
    entry.extend_from_slice(&[0, channels, 0, 16, 0, 0, 0, 0]);
    entry.extend_from_slice(&be(48_000 << 16));
    entry.extend(mp4_box(b"dOps", &dops));
    let stsd = mp4_full(b"stsd", 0, &[be(1).as_slice(), &mp4_box(b"Opus", &entry)].concat());
    let stts = mp4_full(b"stts", 0, &[be(1), be(n), be(960)].concat());
    let stsc = mp4_full(b"stsc", 0, &[be(1), be(1), be(n), be(1)].concat());
    let mut sizes = [be(0), be(n)].concat();
    for p in packets {
        sizes.extend_from_slice(&be(p.len() as u32));
    }
    let stsz = mp4_full(b"stsz", 0, &sizes);
    let moov = |off: u32| {
        let stco = mp4_full(b"stco", 0, &[be(1), be(off)].concat());
        let stbl = mp4_box(b"stbl", &[stsd.clone(), stts.clone(), stsc.clone(), stsz.clone(), stco].concat());
        let minf = mp4_box(b"minf", &[mp4_full(b"smhd", 0, &[0; 4]), stbl].concat());
        let hdlr = mp4_full(b"hdlr", 0, &[&[0; 4], b"soun".as_slice(), &[0; 13]].concat());
        let mdhd = mp4_full(b"mdhd", 0, &[be(0), be(0), be(48_000), be(n * 960), be(0)].concat());
        let mdia = mp4_box(b"mdia", &[mdhd, hdlr, minf].concat());
        let edts = edit.map_or(Vec::new(), |(dur, mt)| mp4_box(b"edts", &mp4_full(b"elst", 0, &[be(1), be(dur), mt.to_be_bytes(), be(0x10000)].concat())));
        let trak = mp4_box(b"trak", &[edts, mdia].concat());
        let mvhd = mp4_full(b"mvhd", 0, &[[be(0), be(0), be(48_000), be(n * 960)].concat(), vec![0; 80]].concat());
        mp4_box(b"moov", &[mvhd, trak].concat())
    };
    let ftyp = mp4_box(b"ftyp", b"isom\0\0\x02\0isomopus");
    let off = (ftyp.len() + moov(0).len() + 8) as u32;
    let mut f = [ftyp, moov(off)].concat();
    f.extend(mp4_box(b"mdat", &packets.concat()));
    f
}

/// Opus en MP4 recorta como Chrome (Chrome 159 con estos mismos archivos, de 200 paquetes y
/// pre-skip 312): la ventana de la lista de edicion de lo decodificado, y de ella el pre-skip.
#[test]
fn opus_in_mp4_trims_the_edit_list_and_pre_skip_like_chrome() {
    let mut r = Rng(29);
    let packets: Vec<Vec<u8>> = (0..200).map(|_| frame(&mut r, true)).collect();
    let all = direct(&opus_head(2, 0, 0, 1, 1, &[]), &packets);
    let n = 200 * 960;
    // (pre-skip, lista de edicion, longitud de Chrome, primera muestra que queda).
    for (pre, edit, len, first) in [
        (312, None, 191_688, 312),
        (312, Some((n - 312, 312)), 191_376, 624),
        (312, Some((n - 1312, 312)), 190_376, 624),
        (312, Some((n, 0)), 191_688, 312),
        (0, Some((n - 500, 500)), 191_500, 500),
        (0, None, 192_000, 0),
    ] {
        let f = opus_mp4(2, pre, &packets, edit);
        let (d, _) = decode_all(&f, 1 << 12).unwrap_or_else(|| panic!("{pre} {edit:?}"));
        assert_eq!(d.sample_rate, 48_000.0);
        for c in 0..2 {
            assert_eq!(d.channels[c].len(), len, "{pre} {edit:?}");
            assert!(d.channels[c] == all[c][first..first + len], "{pre} {edit:?}");
        }
    }
    // Un MP4 con otro codec no vale (ni se toma por MP3).
    let mut f = opus_mp4(2, 0, &packets, None);
    let at = f.windows(4).position(|w| w == b"Opus").unwrap();
    f[at..at + 4].copy_from_slice(b"Opux");
    assert!(decode_all(&f, usize::MAX).is_none());
}

/// Los nucleos del remuestreo se descuentan del margen al crearlos: con cualquier margen, o no
/// cabe (y falla) o lo que ocupa no pasa de el, aun decodificandolo todo en un solo paso (donde
/// el margen no se vuelve a calcular).
#[test]
fn resampler_kernels_count_against_the_room() {
    let mut r = Rng(61);
    let frames = flac_frames(&mut r, 2, 1000, 2);
    let f = flac_file(&frames, 2000);
    let (_, need, _) = decode_peak(&f, Some(48_000.0), 1 << 12, usize::MAX).unwrap();
    let mut ok = 0;
    for room in (0..need + 4096).step_by(512) {
        if let Some((d, peak, _)) = decode_peak(&f, Some(48_000.0), usize::MAX, room) {
            assert!(peak <= room, "{peak} > {room}");
            assert_eq!(d.channels[0].len(), 2176);
            ok += 1;
        }
    }
    assert!(ok > 0);
    // Y cuenta los nucleos: sin remuestreo ocupa menos.
    let (_, plain, _) = decode_peak(&f, None, 1 << 12, usize::MAX).unwrap();
    assert!(need > plain + Resampler::streaming(44_100.0, 48_000.0).unwrap().bytes() / 2);
}

/// Si lo que dice el contenedor no cabe, la salida crece por tramos y no paquete a paquete (cada
/// vez se copia entera), sigue admitiendo todo lo que cabe y su memoria se cuenta al byte.
#[test]
fn output_that_outgrows_the_room_does_not_copy_per_packet() {
    let mut o = Output::new(2, 48_000.0, None);
    o.set_hint(10_000_000, u64::MAX);
    let total = 1usize << 20;
    let mut room = total;
    let (mut grows, mut cap, mut packets) = (0, 0, 0);
    while o.push(960, |_| std::iter::repeat(0.5), &mut room) {
        packets += 1;
        let c = o.chans[0].capacity();
        grows += usize::from(c != cap);
        cap = c;
        assert_eq!(total - room, o.chans.iter().map(Vec::capacity).sum::<usize>());
    }
    assert_eq!(packets, total / 8 / 960);
    assert!(grows <= 20, "{grows} reservas");
}

// ---- AAC-LC (con el decodificador propio encendido) ----

/// Un bloque AAC-LC mono o estereo (dos SCE o un CPE) con una sola linea por canal, puesta con un
/// pulso sobre una tupla de ceros: el libro 1 la codifica con un bit, y la diferencia cero de
/// factor de escala, con otro. `line` de 0 a 3.
fn aac_block(stereo: bool, line: u32) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    let mut put = |v: u32, n: u32| (0..n).rev().for_each(|i| bits.push((v >> i) & 1 == 1));
    put(u32::from(stereo), 3);
    put(0, 4);
    if stereo {
        // Sin ventana comun.
        put(0, 1);
    }
    for channel in 0..1 + u32::from(stereo) {
        // `global_gain`; `ics_info` larga, seno, una banda; una seccion del libro 1.
        put(160, 8);
        put(0, 4);
        put(1, 6);
        put(0, 1);
        put(1, 4);
        put(1, 5);
        put(0, 1);
        // Un pulso: banda 0, posicion y amplitud.
        put(1, 1);
        put(0, 2);
        put(0, 6);
        put((line + channel) % 4, 5);
        put(3 + line + 4 * channel, 4);
        // Sin TNS ni control de ganancia; la tupla de ceros.
        put(0, 1);
        put(0, 1);
        put(0, 1);
    }
    put(7, 3);
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    bits.chunks(8).map(|c| c.iter().fold(0, |a, &b| (a << 1) | u8::from(b))).collect()
}

fn aac_blocks(stereo: bool, n: u32) -> Vec<Vec<u8>> {
    (0..n).map(|i| aac_block(stereo, i * 7 % 4)).collect()
}

/// Cabecera ADTS sin CRC de AAC-LC a 48 kHz.
fn adts_file(channels: u8, blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut f = Vec::new();
    for b in blocks {
        let len = b.len() + 7;
        f.extend([0xFF, 0xF1, 0x4C | (channels >> 2), (channels & 3) << 6 | (len >> 11) as u8, (len >> 3) as u8, ((len & 7) << 5) as u8 | 0x1F, 0xFC]);
        f.extend(b);
    }
    f
}

fn bx(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    [&(body.len() as u32 + 8).to_be_bytes(), &kind[..], &body].concat()
}

fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_be_bytes()).collect()
}

/// Lo que dice un MP4 de las muestras que sobran.
#[derive(Clone, Default)]
struct Trim {
    /// Entradas de `elst`: (duracion en la escala de la pelicula, comienzo).
    edits: Vec<(u32, i32)>,
    /// `iTunSMPB`: retraso, relleno y longitud.
    smpb: Option<(u32, u32, u32)>,
    /// Escala de la pelicula (0: la de la pista).
    movie: u32,
    /// Duracion de la ultima trama (0: 1024).
    last: u32,
}

/// M4A a 48 kHz con `asc` y los bloques en un solo trozo.
fn m4a(asc: &[u8], blocks: &[Vec<u8>], trim: &Trim) -> Vec<u8> {
    let n = blocks.len() as u32;
    let movie = if trim.movie == 0 { 48_000 } else { trim.movie };
    let last = if trim.last == 0 { 1024 } else { trim.last };
    let desc = |tag: u8, body: &[u8]| [&[tag, body.len() as u8][..], body].concat();
    let dcd = [&[0x40, 0x15, 0, 0, 0][..], &words(&[128_000, 128_000]), &desc(5, asc)].concat();
    let es = [&[0, 1, 0][..], &desc(4, &dcd), &desc(6, &[2])].concat();
    let esds = bx(b"esds", &[&[0; 4], &desc(3, &es)]);
    let mp4a = bx(b"mp4a", &[&[0; 6], &[0, 1], &[0; 8], &[0, 2, 0, 16, 0, 0, 0, 0], &words(&[48_000 << 16]), &esds]);
    let sizes: Vec<u32> = blocks.iter().map(|b| b.len() as u32).collect();
    let moov = |offset: u32| {
        let stbl = bx(
            b"stbl",
            &[
                &bx(b"stsd", &[&words(&[0, 1]), &mp4a]),
                &bx(b"stts", &[&words(&[0, 2, n - 1, 1024, 1, last])]),
                &bx(b"stsc", &[&words(&[0, 1, 1, n, 1])]),
                &bx(b"stsz", &[&words(&[0, 0, n]), &words(&sizes)]),
                &bx(b"stco", &[&words(&[0, 1, offset])]),
            ],
        );
        let mdia = bx(
            b"mdia",
            &[
                &bx(b"mdhd", &[&words(&[0, 0, 0, 48_000, (n - 1) * 1024 + last, 0])]),
                &bx(b"hdlr", &[&words(&[0, 0]), b"soun", &[0; 13]]),
                &bx(b"minf", &[&stbl]),
            ],
        );
        let edts = if trim.edits.is_empty() {
            Vec::new()
        } else {
            let entries: Vec<u32> = trim.edits.iter().flat_map(|&(d, m)| [d, m as u32, 0x1_0000]).collect();
            bx(b"edts", &[&bx(b"elst", &[&words(&[0, trim.edits.len() as u32]), &words(&entries)])])
        };
        let udta = trim.smpb.map_or(Vec::new(), |(delay, padding, length)| {
            let text = format!(" 00000000 {delay:08X} {padding:08X} {length:016X} 00000000");
            let item = bx(b"----", &[&bx(b"name", &[&[0; 4], b"iTunSMPB"]), &bx(b"data", &[&words(&[1, 0]), text.as_bytes()])]);
            bx(b"udta", &[&bx(b"meta", &[&[0; 4], &bx(b"hdlr", &[&[0; 25]]), &bx(b"ilst", &[&item])])])
        });
        let mvhd = bx(b"mvhd", &[&words(&[0, 0, 0, movie, 0]), &[0; 80]]);
        bx(b"moov", &[&mvhd, &bx(b"trak", &[&edts, &mdia]), &udta])
    };
    let ftyp = bx(b"ftyp", &[b"M4A ", &[0; 4], b"M4A mp42"]);
    let offset = (ftyp.len() + moov(0).len() + 8) as u32;
    [ftyp, moov(offset), bx(b"mdat", &[&blocks.concat()])].concat()
}

/// AAC-LC a 48 kHz y `channels` canales.
fn asc(channels: u8) -> [u8; 2] {
    [0x11, 0x80 | channels << 3]
}

/// Decodifica los bloques directamente.
fn aac_direct(channels: u8, blocks: &[Vec<u8>]) -> Vec<Vec<f32>> {
    let mut d = aac::Decoder::new(aac::Config::parse(&asc(channels)).unwrap());
    let mut out = vec![Vec::new(); usize::from(channels)];
    for b in blocks {
        d.decode(b).unwrap();
        for (c, o) in out.iter_mut().enumerate() {
            o.extend_from_slice(d.channel(c));
        }
    }
    out
}

fn aac_all(bytes: &[u8], work: usize) -> Option<(AudioData, usize)> {
    let mut c = Compressed::open_with(bytes, true)?;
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
fn aac_is_taken_only_with_its_switch() {
    let blocks = aac_blocks(true, 4);
    for file in [adts_file(2, &blocks), m4a(&asc(2), &blocks, &Trim::default())] {
        assert_eq!(Compressed::open(&file).is_some(), OWN_AAC);
        assert!(Compressed::open_with(&file, false).is_none());
        assert!(Compressed::open_with(&file, true).is_some());
    }
}

#[test]
fn aac_in_adts_and_mp4_matches_direct_decoding() {
    for stereo in [false, true] {
        let channels = 1 + u8::from(stereo);
        // En estereo el bloque lleva un CPE.
        let blocks = aac_blocks(stereo, 30);
        let want = aac_direct(channels, &blocks);
        assert!(want.iter().all(|c| c.iter().any(|v| v.abs() > 1e-3)));
        for file in [adts_file(channels, &blocks), m4a(&asc(channels), &blocks, &Trim::default())] {
            let (got, _) = aac_all(&file, 1 << 20).unwrap();
            assert_eq!(got.sample_rate, 48_000.0);
            assert_eq!(got.channels, want);
        }
    }
}

/// Lo que queda de 24 tramas segun la lista de edicion, `iTunSMPB` y la duracion de las tablas:
/// (comienzo, longitud) medidos con `decodeAudioData` de Chrome sobre los mismos casos.
#[test]
fn aac_mp4_trimming_matches_chrome() {
    const N: u32 = 24 * 1024;
    let edits = |e: &[(u32, i32)]| Trim { edits: e.to_vec(), ..Trim::default() };
    let smpb = |d, p, l| Trim { smpb: Some((d, p, l)), ..Trim::default() };
    let cases: [(Trim, usize, usize); 20] = [
        (Trim::default(), 0, 24_576),
        (edits(&[(N - 1024, 1024)]), 1024, 23_552),
        (edits(&[(10_000, 2112)]), 2112, 10_000),
        (smpb(2112, 300, N - 2412), 2112, 22_164),
        (Trim { edits: vec![(9000, 1024)], ..smpb(2112, 300, N - 2412) }, 2112, 7912),
        (edits(&[(5000, -1), (10_000, 1024)]), 1024, 10_000),
        (Trim { movie: 1000, ..edits(&[(200, 2112)]) }, 2112, 9600),
        (Trim { movie: 600, ..edits(&[(101, 1500)]) }, 1500, 8080),
        (edits(&[(3 * N, 1024)]), 1024, 23_552),
        (Trim { last: 500, ..Trim::default() }, 0, 24_052),
        (Trim { last: 500, ..edits(&[(N - 1548, 1024)]) }, 1024, 23_028),
        (Trim { edits: vec![(9000, 3000)], ..smpb(2112, 300, N - 2412) }, 3000, 9000),
        (Trim { edits: vec![(9000, 1024)], ..smpb(500, 300, N - 2412) }, 1024, 9000),
        (smpb(2112, 300, 7000), 2112, 22_164),
        (smpb(2112, 5000, N - 2412), 2112, 17_464),
        (smpb(2112, 300, N), 2112, 22_464),
        (smpb(20_000, 0, 1000), 0, 24_576),
        (smpb(0, 300, 7000), 0, 24_276),
        (smpb(2112, 30_000, 7000), 2112, 22_464),
        (smpb(100, 3000, 5000), 100, 21_476),
    ];
    let blocks = aac_blocks(false, 24);
    let want = aac_direct(1, &blocks);
    for (i, (trim, from, len)) in cases.iter().enumerate() {
        let (got, _) = aac_all(&m4a(&asc(1), &blocks, trim), 1 << 20).unwrap_or_else(|| panic!("caso {i}"));
        assert_eq!(got.channels[0].len(), *len, "caso {i}");
        assert_eq!(got.channels[0], want[0][*from..from + len], "caso {i}");
    }
}

/// Como Chrome: una trama rota acaba con lo decodificado hasta ella, y sin nada es un error.
#[test]
fn a_broken_aac_frame_ends_the_decoding() {
    let good = aac_blocks(true, 10);
    let want = aac_direct(2, &good);
    for broken in [0, 1, 4] {
        let mut blocks = good.clone();
        blocks[broken].truncate(3);
        for file in [adts_file(2, &blocks), m4a(&asc(2), &blocks, &Trim::default())] {
            let got = aac_all(&file, 1 << 20).map(|g| g.0.channels);
            let expect = (broken > 0).then(|| want.iter().map(|c| c[..broken * 1024].to_vec()).collect::<Vec<_>>());
            assert_eq!(got, expect, "trama {broken}");
        }
    }
}

/// HE-AAC, declarado o escondido en el relleno de una trama cualquiera, hace fallar todo: nunca
/// se entrega solo la mitad grave.
#[test]
fn he_aac_is_never_decoded_as_lc() {
    let blocks = aac_blocks(true, 6);
    // Objeto 5 (SBR) y 29 (PS), y la senalizacion al final de una configuracion LC.
    for asc in [&[0x2B, 0x11, 0x88, 0x00][..], &[0xEB, 0x11, 0x88, 0x00], &[0x13, 0x10, 0x56, 0xE5, 0x98]] {
        assert!(Compressed::open_with(&m4a(asc, &blocks, &Trim::default()), true).is_none());
    }
    // `FIL` con `EXT_SBR_DATA` delante del `END` de la quinta trama.
    let mut hidden = blocks.clone();
    hidden[4] = {
        let mut b = vec![0b1100_0101, 0b1010_0000, 0x00];
        b.extend(&blocks[4]);
        b
    };
    for file in [adts_file(2, &hidden), m4a(&asc(2), &hidden, &Trim::default())] {
        assert!(aac_all(&file, 1 << 20).is_none());
        assert!(aac_all(&file, 1).is_none());
    }
}

#[test]
fn aac_work_per_step_is_bounded_and_resampling_matches() {
    let blocks = aac_blocks(true, 60);
    let file = adts_file(2, &blocks);
    let (whole, one) = aac_all(&file, 1 << 24).unwrap();
    let (split, steps) = aac_all(&file, 1 << 13).unwrap();
    assert_eq!(whole.channels, split.channels);
    // Cada trama cuesta al menos sus 2048 muestras por `AAC_SAMPLE_WORK`.
    assert!(one == 1 && steps >= 60 / 3, "{one} {steps}");
    let mut c = Compressed::open_with(&file, true).unwrap().resample_to(44_100.0);
    let mut n = 0;
    while c.step(&file, 1 << 16, usize::MAX) == Step::More {
        n += 1;
        assert!(n < 10_000);
    }
    let d = c.finish();
    assert_eq!(d.sample_rate, 44_100.0);
    assert!(d.channels[0].len().abs_diff(60 * 1024 * 441 / 480) <= 2, "{}", d.channels[0].len());
}

/// Un M4A que dice tener cuatro mil millones de tramas no reserva por ello mas que unas pocas
/// decenas de tramas por byte del archivo (aqui 7.1, lo que mas ocupa cada una).
#[test]
fn a_declared_sample_count_does_not_reserve_memory() {
    let mut file = m4a(&asc(7), &aac_blocks(true, 2000), &Trim::default());
    assert!((35_000..45_000).contains(&file.len()), "{}", file.len());
    let find = |f: &[u8], k: &[u8]| f.windows(4).position(|w| w == k).unwrap();
    // `stts`: version, entradas y la primera cuenta. `stsz`: version, tamano fijo y cuenta.
    let at = find(&file, b"stts") + 12;
    file[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    let at = find(&file, b"stsz") + 8;
    file[at..at + 8].copy_from_slice(&words(&[aac_block(true, 0).len() as u32, u32::MAX]));
    let mut c = Compressed::open_with(&file, true).unwrap();
    assert_eq!(c.step(&file, 1 << 17, usize::MAX), Step::More);
    assert!(c.out.frames_out() > 0 && c.bytes() < 32 << 20, "{}", c.bytes());
}

/// Sin margen de memoria no hay salida, y ninguna entrada recortada da un panico.
#[test]
fn aac_stays_within_the_room_and_survives_cut_files() {
    let blocks = aac_blocks(true, 12);
    for file in [adts_file(2, &blocks), m4a(&asc(2), &blocks, &Trim::default())] {
        let mut c = Compressed::open_with(&file, true).unwrap();
        assert_eq!(c.step(&file, 1 << 20, 1000), Step::Failed);
        let mut r = Rng(9);
        for cut in (0..file.len()).step_by(7) {
            let _ = aac_all(&file[..cut], 1 << 16);
            let mut bad = file.clone();
            bad[cut] ^= 1 << (r.next() % 8);
            let _ = aac_all(&bad, 1 << 16);
        }
    }
}
