//! Pruebas del WebM por trozos: el mismo flujo a trozos de cualquier tamano, lo que se salta sin
//! guardarlo, los limites y entradas hostiles.

use super::super::{
    ID_BLOCK, ID_BLOCK_DURATION, ID_CODEC_ID, ID_CONTENT_ENCODINGS, ID_DOCTYPE, ID_DURATION, ID_REFERENCE_BLOCK, ID_TIMESTAMP_SCALE, ID_TRACK_ENTRY,
    ID_TRACK_NUMBER, ID_TRACK_TYPE,
};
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

/// Cabecera de un elemento de tamano desconocido.
fn open(id: u32) -> Vec<u8> {
    let mut v = id_bytes(id);
    v.push(0xFF);
    v
}

fn track(n: u64, kind: u64, codec: &str) -> Vec<u8> {
    el(ID_TRACK_ENTRY, &[uel(ID_TRACK_NUMBER, n), uel(ID_TRACK_TYPE, kind), el(ID_CODEC_ID, codec.as_bytes())].concat())
}

fn simple(track: u8, rel: i16, key: bool, data: &[u8]) -> Vec<u8> {
    let mut b = vec![0x80 | track];
    b.extend_from_slice(&rel.to_be_bytes());
    b.push(if key { 0x80 } else { 0 });
    b.extend_from_slice(data);
    el(ID_SIMPLE_BLOCK, &b)
}

fn ebml() -> Vec<u8> {
    el(ID_EBML, &el(ID_DOCTYPE, b"webm"))
}

/// Segmento de inicializacion: escala de 1 ms, 5 s, VP9 en la pista 1 y Opus en la 2.
fn init_segment() -> Vec<u8> {
    let info = el(ID_INFO, &[uel(ID_TIMESTAMP_SCALE, 1_000_000), el(ID_DURATION, &5000f64.to_be_bytes())].concat());
    let tracks = el(ID_TRACKS, &[track(1, 1, "V_VP9"), track(2, 2, "A_OPUS")].concat());
    [ebml(), open(ID_SEGMENT), el(ID_VOID, &[0; 9]), info, tracks].concat()
}

/// Un cluster de tamano conocido en 1000 ms, unos `Cues` en medio y uno de tamano desconocido
/// en 2000 ms que cierra el siguiente cluster.
fn media_segments() -> Vec<u8> {
    let group = el(ID_BLOCK_GROUP, &[el(ID_BLOCK, &[0x81, 0, 40, 0, 7, 7]), uel(ID_BLOCK_DURATION, 20), uel(ID_REFERENCE_BLOCK, 1)].concat());
    let first = el(ID_CLUSTER, &[uel(ID_TIMESTAMP, 1000), simple(1, 0, true, &[1, 2, 3]), simple(2, 10, true, &[4]), group].concat());
    let cues = el(ID_CUES, &[9; 300]);
    let live = [open(ID_CLUSTER), uel(ID_TIMESTAMP, 2000), simple(1, -5, false, &[5; 1000])].concat();
    let last = el(ID_CLUSTER, &[uel(ID_TIMESTAMP, 3000), simple(1, 0, true, &[6])].concat());
    [first, cues, live, last].concat()
}

fn frame(track: u64, time_ms: i64, key: bool, duration_ms: Option<u64>, data: &[u8]) -> Item {
    Item::Frame(Frame {
        track,
        time_ns: time_ms * 1_000_000,
        duration_ns: duration_ms.map(|d| d * 1_000_000),
        keyframe: key,
        discard_padding_ns: 0,
        data: data.to_vec(),
    })
}

/// Todo lo que sale de `data` anadido en trozos de `chunk`, y lo pendiente mas alto.
fn run(p: &mut Parser, data: &[u8], chunk: usize) -> (Vec<Item>, usize) {
    let mut out = Vec::new();
    let mut most = 0;
    for c in data.chunks(chunk) {
        p.push(c);
        most = most.max(p.pending());
        while let Some(i) = p.next().unwrap() {
            out.push(i);
        }
    }
    (out, most)
}

#[test]
fn init_and_media_in_any_chunks() {
    let stream = [init_segment(), media_segments()].concat();
    let mut want: Option<Vec<Item>> = None;
    for chunk in [stream.len(), 1, 2, 3, 7, 64, 333] {
        let mut p = Parser::default();
        let (items, _) = run(&mut p, &stream, chunk);
        assert_eq!(p.pending(), 0, "trozos de {chunk}");
        match &want {
            None => want = Some(items),
            Some(w) => assert_eq!(&items, w, "trozos de {chunk}"),
        }
    }
    let items = want.unwrap();
    let Item::Init(init) = &items[0] else { panic!("{items:?}") };
    assert_eq!((init.timestamp_scale, init.duration_ns), (1_000_000, Some(5_000_000_000)));
    assert_eq!(
        init.tracks.iter().map(|t| (t.number, t.kind, t.codec)).collect::<Vec<_>>(),
        [(1, TrackKind::Video, Codec::Vp9), (2, TrackKind::Audio, Codec::Opus)]
    );
    assert_eq!(
        &items[1..],
        [
            Item::Cluster { time_ns: 1_000_000_000 },
            frame(1, 1000, true, None, &[1, 2, 3]),
            frame(2, 1010, true, None, &[4]),
            frame(1, 1040, false, Some(20), &[7, 7]),
            Item::ClusterEnd,
            Item::Cluster { time_ns: 2_000_000_000 },
            frame(1, 1995, false, None, &[5; 1000]),
            Item::ClusterEnd,
            Item::Cluster { time_ns: 3_000_000_000 },
            frame(1, 3000, true, None, &[6]),
            Item::ClusterEnd,
        ]
    );
}

/// Lo que no se lee (`Cues`, `Void`) se salta segun llega: nunca se guarda entero.
#[test]
fn skipped_elements_are_not_buffered() {
    let mut p = Parser::default();
    run(&mut p, &init_segment(), 4096);
    let mut big = id_bytes(ID_VOID);
    big.extend_from_slice(&[0x01, 0, 0, 0, 0, 0x10, 0, 0]); // 1 MiB
    let stream = [big, vec![0; 1 << 20], el(ID_CLUSTER, &[uel(ID_TIMESTAMP, 0), simple(1, 0, true, &[1])].concat())].concat();
    let (items, most) = run(&mut p, &stream, 4096);
    assert!(most <= 4096 + MAX_ELEMENT_HEADER, "{most}");
    assert_eq!(items, [Item::Cluster { time_ns: 0 }, frame(1, 0, true, None, &[1]), Item::ClusterEnd]);
}

fn first_error(data: &[u8]) -> Error {
    let mut p = Parser::default();
    p.push(data);
    loop {
        match p.next() {
            Ok(Some(_)) => {}
            Ok(None) => panic!("sin error"),
            Err(e) => return e,
        }
    }
}

fn message(e: Error) -> String {
    e.message()
}

#[test]
fn malformed_and_unsupported_streams() {
    let init = init_segment();
    let cluster = |body: Vec<u8>| el(ID_CLUSTER, &body);
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (el(ID_INFO, &[]), "no empieza por EBML"),
        ([ebml(), open(ID_SEGMENT), cluster(uel(ID_TIMESTAMP, 0))].concat(), "cluster sin inicializacion"),
        ([init.clone(), cluster(simple(1, 0, true, &[1]))].concat(), "bloque antes del Timestamp"),
        ([init.clone(), open(ID_CUES)].concat(), "elemento de tamano desconocido"),
        ([init.clone(), open(ID_CLUSTER), open(ID_BLOCK_GROUP)].concat(), "tamano desconocido en un cluster"),
        ([ebml(), open(ID_SEGMENT), el(ID_TRACKS, &track(1, 1, "V_MPEG4/ISO/AVC"))].concat(), "codec"),
        ([ebml(), open(ID_SEGMENT), el(ID_TRACKS, &[])].concat(), "sin pistas"),
        (
            [
                ebml(),
                open(ID_SEGMENT),
                el(
                    ID_TRACKS,
                    &el(ID_TRACK_ENTRY, &[uel(ID_TRACK_NUMBER, 1), uel(ID_TRACK_TYPE, 1), el(ID_CODEC_ID, b"V_VP9"), el(ID_CONTENT_ENCODINGS, &[])].concat()),
                ),
            ]
            .concat(),
            "cifrada",
        ),
        ([ebml(), open(ID_SEGMENT), el(ID_INFO, &uel(ID_TIMESTAMP_SCALE, 0))].concat(), "TimestampScale"),
        ([ebml(), open(ID_SEGMENT), open(ID_SEGMENT)].concat(), "Segment dentro"),
        ([ebml(), el(ID_INFO, &[])].concat(), "antes del segmento"),
        ([init.clone(), el(0x4321, &[])].concat(), "elemento desconocido"),
        (el(ID_EBML, &el(ID_DOCTYPE, b"mp4")), "tipo de documento"),
        // Cluster de 20 bytes: el bloque que empieza en el 17 no cabe.
        ([init.clone(), id_bytes(ID_CLUSTER), vec![0x01, 0, 0, 0, 0, 0, 0, 20], uel(ID_TIMESTAMP, 0), simple(1, 0, true, &[1])].concat(), "sale de su cluster"),
        ([init.clone(), vec![0; 12]].concat(), "cabecera de elemento"),
    ];
    for (data, want) in cases {
        let got = message(first_error(&data));
        assert!(got.contains(want), "{want}: {got}");
    }
}

/// Un bloque o una cabecera que declaran mas del limite fallan en cuanto llega su cabecera, sin
/// esperar (ni guardar) el cuerpo.
#[test]
fn oversized_elements_fail_at_their_header() {
    for (id, max) in [(ID_SIMPLE_BLOCK, MAX_BLOCK), (ID_BLOCK_GROUP, MAX_BLOCK_GROUP), (ID_TIMESTAMP, 8)] {
        let mut v = [init_segment(), open(ID_CLUSTER), uel(ID_TIMESTAMP, 0), id_bytes(id)].concat();
        v.push(0x01);
        v.extend_from_slice(&(max + 1).to_be_bytes()[1..]);
        assert!(message(first_error(&v)).contains("demasiado grande"), "{id:x}");
        // Justo en el limite se espera al cuerpo.
        let mut p = Parser::default();
        let mut ok = [init_segment(), open(ID_CLUSTER), uel(ID_TIMESTAMP, 0), id_bytes(id)].concat();
        ok.push(0x01);
        ok.extend_from_slice(&max.to_be_bytes()[1..]);
        p.push(&ok);
        while p.next().unwrap().is_some() {}
    }
    for id in [ID_INFO, ID_TRACKS] {
        let mut v = [ebml(), open(ID_SEGMENT), id_bytes(id)].concat();
        v.push(0x01);
        v.extend_from_slice(&(MAX_HEADER_ELEMENT + 1).to_be_bytes()[1..]);
        assert!(message(first_error(&v)).contains("demasiado grande"), "{id:x}");
    }
}

#[test]
fn reset_and_a_new_init_segment() {
    let mut p = Parser::default();
    run(&mut p, &init_segment(), 100);
    // A medias de un cluster: `abort()` lo olvida y lo siguiente puede ser otro cluster.
    p.push(&[open(ID_CLUSTER), uel(ID_TIMESTAMP, 5)].concat());
    p.push(&simple(1, 0, true, &[1; 50])[..20]);
    while p.next().unwrap().is_some() {}
    p.reset();
    assert_eq!(p.pending(), 0);
    let (items, _) = run(&mut p, &el(ID_CLUSTER, &[uel(ID_TIMESTAMP, 9), simple(1, 0, true, &[2])].concat()), 5);
    assert_eq!(items, [Item::Cluster { time_ns: 9_000_000 }, frame(1, 9, true, None, &[2]), Item::ClusterEnd]);
    // Otro segmento de inicializacion (otra calidad) con otra escala: cuenta para lo que sigue.
    let other = [ebml(), open(ID_SEGMENT), el(ID_INFO, &uel(ID_TIMESTAMP_SCALE, 1000)), el(ID_TRACKS, &track(1, 1, "V_VP8"))].concat();
    let (items, _) = run(&mut p, &[other, el(ID_CLUSTER, &[uel(ID_TIMESTAMP, 7), simple(1, 1, true, &[3])].concat())].concat(), 9);
    let Item::Init(i) = &items[0] else { panic!("{items:?}") };
    assert_eq!((i.timestamp_scale, i.duration_ns, i.tracks[0].codec), (1000, None, Codec::Vp8));
    assert_eq!(items[1..], [Item::Cluster { time_ns: 7000 }, frame(1, 0, true, None, &[3]).with_time(8000), Item::ClusterEnd]);
    // Sin inicializacion, tras `reset()` hace falta la cabecera EBML.
    let mut fresh = Parser::default();
    fresh.push(&[1, 2]);
    fresh.reset();
    assert!(!fresh.has_init());
    fresh.push(&el(ID_INFO, &[]));
    assert!(fresh.next().unwrap_err().message().contains("no empieza por EBML"));
}

impl Item {
    fn with_time(mut self, ns: i64) -> Item {
        if let Item::Frame(f) = &mut self {
            f.time_ns = ns;
        }
        self
    }
}

/// Flujos mutados con semilla fija: nunca un panico y lo pendiente acotado por el elemento mas
/// grande que se lee.
#[test]
fn hostile_streams_are_bounded() {
    let base = [init_segment(), media_segments()].concat();
    let mut seed = 0xB10C_5EEDu64;
    let mut next = || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize
    };
    for _ in 0..3000 {
        let mut v = base.clone();
        for _ in 0..1 + next() % 4 {
            let at = next() % v.len();
            v[at] = next() as u8;
        }
        let chunk = 1 + next() % 200;
        let mut p = Parser::default();
        'feed: for c in v.chunks(chunk) {
            p.push(c);
            assert!(p.pending() <= MAX_BLOCK_GROUP as usize + MAX_ELEMENT_HEADER + chunk);
            loop {
                match p.next() {
                    Ok(Some(Item::Frame(f))) => assert!(f.data.len() <= MAX_BLOCK as usize),
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => break 'feed,
                }
            }
        }
    }
}
