//! Pruebas de la forma comun de MP4 y WebM: pistas de WebM y duraciones estimadas como Chrome.

use super::*;

fn id_bytes(id: u32) -> Vec<u8> {
    let b = id.to_be_bytes();
    b[b.iter().position(|&x| x != 0).unwrap_or(3)..].to_vec()
}

fn el(id: u32, body: &[u8]) -> Vec<u8> {
    let mut v = id_bytes(id);
    let mut size = (body.len() as u64).to_be_bytes();
    size[0] = 0x01;
    v.extend_from_slice(&size);
    v.extend_from_slice(body);
    v
}

fn uel(id: u32, v: u64) -> Vec<u8> {
    el(id, &v.to_be_bytes())
}

fn track(n: u64, kind: u64, codec: &str, video: Option<(u64, u64)>) -> Vec<u8> {
    let mut b = [uel(0xD7, n), uel(0x83, kind), el(0x86, codec.as_bytes())].concat();
    if let Some((w, h)) = video {
        b.extend(el(0xE0, &[uel(0xB0, w), uel(0xBA, h)].concat()));
    }
    el(0xAE, &b)
}

fn init(tracks: &[Vec<u8>]) -> Vec<u8> {
    let ebml = el(0x1A45_DFA3, &el(0x4282, b"webm"));
    let mut segment = id_bytes(0x1853_8067);
    segment.push(0xFF);
    let info = el(0x1549_A966, &[uel(0x2A_D7B1, 1_000_000), el(0x4489, &2000f64.to_be_bytes())].concat());
    [ebml, segment, info, el(0x1654_AE6B, &tracks.concat())].concat()
}

fn simple(track: u8, rel: i16, key: bool, data: &[u8]) -> Vec<u8> {
    let mut b = vec![0x80 | track];
    b.extend_from_slice(&rel.to_be_bytes());
    b.push(if key { 0x80 } else { 0 });
    b.extend_from_slice(data);
    el(0xA3, &b)
}

fn cluster(time_ms: u64, blocks: &[Vec<u8>]) -> Vec<u8> {
    el(0x1F43_B675, &[uel(0xE7, time_ms), blocks.concat()].concat())
}

fn all(p: &mut StreamParser) -> Vec<Parsed> {
    let mut out = Vec::new();
    while let Some(i) = p.next().unwrap() {
        out.push(i);
    }
    out
}

/// (tiempo, duracion, clave, bytes) de las muestras en ms.
fn frames(items: &[Parsed]) -> Vec<(i64, i64, bool, Vec<u8>)> {
    items
        .iter()
        .filter_map(|i| match i {
            Parsed::Media { frames, data } => {
                Some(frames.iter().map(|f| (f.pts / 1_000_000, f.duration / 1_000_000, f.key, data[f.offset..f.offset + f.size].to_vec())).collect::<Vec<_>>())
            }
            Parsed::Init(_) => None,
        })
        .flatten()
        .collect()
}

#[test]
fn webm_vp9_init_segment() {
    let mut p = StreamParser::new(Kind::WebM);
    p.push(&init(&[track(1, 1, "V_VP9", Some((3840, 2160)))]));
    let items = all(&mut p);
    let [Parsed::Init(i)] = &items[..] else { panic!("{} cosas", items.len()) };
    assert_eq!(i.duration, Some(2.0));
    assert_eq!(
        i.tracks,
        [TrackDesc {
            id: 1,
            video: true,
            codec: MseCodec::Vp9,
            a: 3840,
            b: 2160,
            config: vec![],
            par: (1, 1),
            timescale: 1_000_000_000,
            language: "und".into()
        }]
    );
    // VP8, Vorbis sin sus cabeceras, Opus sin OpusHead o una pista sin tamano no se fingen.
    for bad in [
        init(&[track(1, 1, "V_VP9", Some((640, 360))), track(2, 2, "A_OPUS", None)]),
        init(&[track(1, 1, "V_VP9", Some((640, 360))), opus_track(2, 2, b"OpusHeax")]),
        init(&[track(2, 2, "A_VORBIS", None)]),
        init(&[track(1, 1, "V_VP8", Some((640, 360)))]),
        init(&[track(1, 1, "V_VP9", None)]),
    ] {
        let mut p = StreamParser::new(Kind::WebM);
        p.push(&bad);
        assert!(p.next().is_err());
    }
}

/// Como Chrome: cada muestra dura hasta la siguiente de su pista y la ultima de un cluster, lo
/// mas largo visto (o 63 ms si no hay nada).
#[test]
fn webm_durations_like_chrome() {
    let mut p = StreamParser::new(Kind::WebM);
    p.push(&init(&[track(1, 1, "V_VP9", Some((640, 360)))]));
    assert!(matches!(all(&mut p)[..], [Parsed::Init(_)]));
    p.push(&cluster(1000, &[simple(1, 0, true, &[1]), simple(1, 40, false, &[2]), simple(1, 73, false, &[3])]));
    p.push(&cluster(2000, &[simple(1, 0, true, &[4])]));
    let got = frames(&all(&mut p));
    assert_eq!(got, [(1000, 40, true, vec![1]), (1040, 33, false, vec![2]), (1073, 40, false, vec![3]), (2000, 40, true, vec![4])]);
    // Una pista sin nada visto: 63 ms.
    let mut p = StreamParser::new(Kind::WebM);
    p.push(&[init(&[track(1, 1, "V_VP9", Some((640, 360)))]), cluster(0, &[simple(1, 0, true, &[9])])].concat());
    assert_eq!(frames(&all(&mut p)), [(0, 63, true, vec![9])]);
}

/// Lo ultimo de un cluster que aun no ha acabado espera: un cluster de tamano desconocido (un
/// directo) llega en varios `appendBuffer`.
#[test]
fn webm_frames_wait_for_their_duration() {
    let mut p = StreamParser::new(Kind::WebM);
    let mut live = id_bytes(0x1F43_B675);
    live.push(0xFF);
    live.extend([uel(0xE7, 0), simple(1, 0, true, &[1]), simple(1, 50, false, &[2])].concat());
    p.push(&[init(&[track(1, 1, "V_VP9", Some((640, 360)))]), live].concat());
    assert_eq!(frames(&all(&mut p)), [(0, 50, true, vec![1])]);
    p.push(&simple(1, 90, false, &[3]));
    assert_eq!(frames(&all(&mut p)), [(50, 40, false, vec![2])]);
    // El siguiente cluster cierra este: lo retenido sale con lo mas largo visto.
    p.push(&cluster(1000, &[]));
    assert_eq!(frames(&all(&mut p)), [(90, 50, false, vec![3])]);
}

/// Otro segmento de inicializacion detras de muestras: primero las muestras (lo retenido sale
/// estimado) y luego el segmento.
#[test]
fn webm_new_init_after_media() {
    let mut p = StreamParser::new(Kind::WebM);
    let first = init(&[track(1, 1, "V_VP9", Some((640, 360)))]);
    let mut live = id_bytes(0x1F43_B675);
    live.push(0xFF);
    live.extend([uel(0xE7, 0), simple(1, 0, true, &[1]), simple(1, 30, false, &[2])].concat());
    let second = init(&[track(1, 1, "V_VP9", Some((1280, 720)))]);
    p.push(&[first, live, second].concat());
    let items = all(&mut p);
    assert_eq!(items.len(), 3);
    assert!(matches!(items[0], Parsed::Init(_)));
    assert_eq!(frames(&items), [(0, 30, true, vec![1]), (30, 30, false, vec![2])]);
    let Parsed::Init(i) = &items[2] else { panic!("sin segmento de inicializacion") };
    assert_eq!((i.tracks[0].a, i.tracks[0].b), (1280, 720));
}

#[test]
fn kind_of_mime() {
    assert_eq!(Kind::of("video/webm; codecs=\"vp9\""), Kind::WebM);
    assert_eq!(Kind::of("VIDEO/WEBM"), Kind::WebM);
    assert_eq!(Kind::of("video/mp4; codecs=\"avc1.42E01E\""), Kind::Mp4);
    assert_eq!(Kind::of("audio/mp4"), Kind::Mp4);
    assert_eq!(Kind::of("Audio/MPEG"), Kind::Mp3);
    assert_eq!(Kind::of("audio/aac"), Kind::Adts);
    assert!(Kind::Mp3.generates_timestamps() && Kind::Adts.generates_timestamps());
    assert!(!Kind::Mp4.generates_timestamps() && !Kind::WebM.generates_timestamps());
}

/// La frecuencia y los canales de una pista Vorbis son los de su cabecera de identificacion, y su
/// configuracion las tres cabeceras tal como van en `CodecPrivate`.
#[test]
fn webm_vorbis_track() {
    let mut ident = b"\x01vorbis".to_vec();
    ident.extend_from_slice(&0u32.to_le_bytes());
    ident.push(6);
    ident.extend_from_slice(&44_100u32.to_le_bytes());
    ident.resize(30, 0);
    let private = [&[2, 30, 7][..], &ident, b"\x03vorbis", b"\x05vorbis"].concat();
    let entry = [uel(0xD7, 1), uel(0x83, 2), el(0x86, b"A_VORBIS"), el(0x63A2, &private)].concat();
    let mut p = StreamParser::new(Kind::WebM);
    p.push(&init(&[el(0xAE, &entry)]));
    let items = all(&mut p);
    let [Parsed::Init(i)] = &items[..] else { panic!("{} cosas", items.len()) };
    let t = &i.tracks[0];
    assert_eq!((t.video, t.codec, t.a, t.b), (false, MseCodec::Vorbis, 44_100, 6));
    assert_eq!(t.config, private);
}

/// Segmentos de inicializacion que cambian de numero de pista: la lista de duraciones vistas no
/// crece (solo las pistas del segmento en curso).
#[test]
fn longest_durations_only_for_current_tracks() {
    let mut p = StreamParser::new(Kind::WebM);
    for n in 1..=40u8 {
        p.push(
            &[
                init(&[track(u64::from(n), 1, "V_VP9", Some((640, 360)))]),
                cluster(u64::from(n) * 1000, &[simple(n, 0, true, &[1]), simple(n, 40, false, &[2])]),
            ]
            .concat(),
        );
        while p.next().unwrap().is_some() {}
    }
    let Inner::WebM(w) = &p.inner else { panic!("WebM") };
    assert!(w.longest.len() <= 1, "{:?}", w.longest);
}

/// Pista Opus con canales y `OpusHead`.
fn opus_track(n: u64, channels: u64, head: &[u8]) -> Vec<u8> {
    let b = [uel(0xD7, n), uel(0x83, 2), el(0x86, b"A_OPUS"), el(0x63A2, head), el(0xE1, &uel(0x9F, channels))].concat();
    el(0xAE, &b)
}

/// Opus junto a VP9 (el itag 251 de YouTube va solo): la pista de audio a 48 kHz con su
/// `OpusHead`, y cada paquete dura lo que dice su TOC aunque el bloque no lo diga, como Chrome.
#[test]
fn webm_opus_track_and_durations() {
    let head = b"OpusHead\x01\x02\x38\x01\x80\xbb\x00\x00\x00\x00\x00".to_vec();
    let mut p = StreamParser::new(Kind::WebM);
    p.push(&init(&[track(1, 1, "V_VP9", Some((640, 360))), opus_track(2, 2, &head)]));
    let items = all(&mut p);
    let [Parsed::Init(i)] = &items[..] else { panic!("{} cosas", items.len()) };
    assert_eq!(
        i.tracks[1],
        TrackDesc {
            id: 2,
            video: false,
            codec: MseCodec::Opus,
            a: 48_000,
            b: 2,
            config: head.clone(),
            par: (1, 1),
            timescale: 1_000_000_000,
            language: "und".into()
        }
    );
    // CELT de 20 ms y de 10 ms: salen sin esperar a la siguiente ni al fin del cluster.
    p.push(&cluster(1000, &[simple(2, 0, true, &[0xFC, 1]), simple(2, 20, true, &[0xF4, 2])]));
    assert_eq!(frames(&all(&mut p)), [(1000, 20, true, vec![0xFC, 1]), (1020, 10, true, vec![0xF4, 2])]);
    // Un paquete que no dice su duracion se trata como antes: hasta el siguiente.
    p.push(&cluster(2000, &[simple(2, 0, true, &[0x63]), simple(2, 30, true, &[0xFC])]));
    assert_eq!(frames(&all(&mut p)), [(2000, 30, true, vec![0x63]), (2030, 20, true, vec![0xFC])]);
    // El ultimo paquete en un BlockGroup con DiscardPadding (en ns, con signo): lo que sobra al
    // final pasa tal cual; uno negativo (relleno al principio, que Chrome tampoco usa), como 0.
    let group = |rel: i16, pad: i64| {
        let block = [vec![0x82], rel.to_be_bytes().to_vec(), vec![0, 0xFC]].concat();
        el(0xA0, &[el(0xA1, &block), el(0x75A2, &pad.to_be_bytes())].concat())
    };
    p.push(&cluster(3000, &[simple(2, 0, true, &[0xFC]), group(20, 6_500_000), group(40, -1_000_000)]));
    let discard: Vec<(i64, i64)> = all(&mut p)
        .iter()
        .flat_map(|i| match i {
            Parsed::Media { frames, .. } => frames.iter().map(|f| (f.pts / 1_000_000, f.discard)).collect(),
            Parsed::Init(_) => Vec::new(),
        })
        .collect();
    assert_eq!(discard, [(3000, 0), (3020, 6_500_000), (3040, 0)]);
    // Solo audio.
    let mut p = StreamParser::new(Kind::WebM);
    p.push(&init(&[opus_track(1, 1, &head)]));
    assert!(matches!(&all(&mut p)[..], [Parsed::Init(i)] if i.tracks.len() == 1 && !i.tracks[0].video));
}
