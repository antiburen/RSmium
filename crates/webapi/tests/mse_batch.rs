//! Las muestras de un `appendBuffer` de muchos fragmentos van juntas al reproductor. Lo que queda
//! es lo mismo que anadiendo los fragmentos de uno en uno: las muestras mandadas, lo que el
//! reproductor guarda y `buffered`.

#![forbid(unsafe_code)]

mod common;

use common::*;
use rsm_webapi::{MseRequest, Window, WindowOptions};
use std::rc::Rc;

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

fn full(rest: &[u8]) -> Vec<u8> {
    [&[0u8; 4][..], rest].concat()
}

/// `ftyp` + `moov` con `tracks` pistas Opus, en milisegundos.
fn init(tracks: u32) -> Vec<u8> {
    let dops = bx(b"dOps", &[&[0u8, 2][..], &312u16.to_be_bytes(), &48_000u32.to_be_bytes(), &[0, 0, 0]].concat());
    let entry = bx(
        b"Opus",
        &[&[0; 6][..], &1u16.to_be_bytes(), &[0; 8], &2u16.to_be_bytes(), &16u16.to_be_bytes(), &[0; 4], &(48_000u32 << 16).to_be_bytes(), &dops].concat(),
    );
    let trak = |id: u32| {
        let tkhd = bx(b"tkhd", &full(&[&[0; 8][..], &id.to_be_bytes(), &[0; 68]].concat()));
        let mdhd = bx(b"mdhd", &full(&[&[0; 8][..], &1000u32.to_be_bytes(), &[0; 4], &[0x55, 0xc4], &[0; 2]].concat()));
        let hdlr = bx(b"hdlr", &full(&[&[0; 4][..], b"soun", &[0; 13]].concat()));
        let stsd = bx(b"stsd", &full(&[&1u32.to_be_bytes()[..], &entry].concat()));
        bx(b"trak", &[tkhd, bx(b"mdia", &[mdhd, hdlr, bx(b"minf", &bx(b"stbl", &stsd))].concat())].concat())
    };
    let mvhd = bx(b"mvhd", &full(&[&[0; 8][..], &1000u32.to_be_bytes(), &0u32.to_be_bytes(), &[0; 80]].concat()));
    let trex: Vec<u8> = (1..=tracks)
        .flat_map(|id| {
            bx(b"trex", &full(&[id.to_be_bytes(), 1u32.to_be_bytes(), 100u32.to_be_bytes(), 0u32.to_be_bytes(), 0x0001_0000u32.to_be_bytes()].concat()))
        })
        .collect();
    let traks: Vec<u8> = (1..=tracks).flat_map(trak).collect();
    let moov = bx(b"moov", &[mvhd, traks, bx(b"mvex", &trex)].concat());
    [bx(b"ftyp", b"iso6\0\0\0\0"), moov].concat()
}

/// Lo que se anade de una vez: unos bytes tal cual, o un `moof` con un `mdat` de `len` bytes de
/// relleno `fill` (lo compone la pagina).
#[derive(Clone)]
enum Piece {
    Raw(Vec<u8>),
    Fragment { moof: Vec<u8>, len: usize, fill: u8 },
}

/// Un fragmento con muestras de 100 ms y `size` bytes en cada pista, desde `at` ms. Son claves las
/// de la primera posicion y las pares.
fn fragment(tracks: u32, at: u32, samples: u32, size: u32, fill: u8) -> Piece {
    let word = |v: u32| v.to_be_bytes();
    let moof = |mut data_at: u32| {
        let trafs: Vec<u8> = (1..=tracks)
            .flat_map(|id| {
                let tfhd = bx(b"tfhd", &[word(0x02_0000), word(id)].concat());
                let tfdt = bx(b"tfdt", &full(&word(at)));
                let mut body = [word(0x0f01), word(samples), word(data_at)].concat();
                for i in 0..samples {
                    body.extend([word(100), word(size), word(if i % 2 == 0 { 0x0200_0000 } else { 0x0101_0000 }), word(0)].concat());
                }
                data_at += samples * size;
                bx(b"traf", &[tfhd, tfdt, bx(b"trun", &body)].concat())
            })
            .collect();
        bx(b"moof", &trafs)
    };
    let data_at = moof(0).len() as u32 + 8;
    Piece::Fragment { moof: moof(data_at), len: (tracks * samples * size) as usize, fill }
}

fn js_piece(p: &Piece) -> String {
    let list = |b: &[u8]| b.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    match p {
        Piece::Raw(b) => format!("[[{}],0,0]", list(b)),
        Piece::Fragment { moof, len, fill } => format!("[[{}],{len},{fill}]", list(moof)),
    }
}

/// Una muestra como la guarda el reproductor.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Sample {
    dts: i64,
    pts: i64,
    duration: i64,
    key: bool,
    data: Vec<u8>,
}

/// Lo que se mando: las muestras de cada pista en orden de envio, y lo que un reproductor tendria
/// guardado tras aplicarlo todo (como `rsm-mediaproc`).
#[derive(Default, PartialEq, Eq, Debug)]
struct Player {
    sent: [Vec<Sample>; 2],
    kept: [Vec<Sample>; 2],
}

fn player(requests: &[MseRequest]) -> Player {
    let mut p = Player::default();
    for r in requests {
        match r {
            MseRequest::Samples { track, samples, data } => {
                let k = (*track > 1) as usize;
                let mut used = 0;
                for s in samples {
                    let sample = Sample { dts: s.dts, pts: s.pts, duration: s.duration, key: s.key, data: data[used..used + s.size as usize].to_vec() };
                    used += s.size as usize;
                    let at = p.kept[k].partition_point(|f| f.dts <= s.dts);
                    p.kept[k].insert(at, sample.clone());
                    p.sent[k].push(sample);
                }
                assert_eq!(used, data.len(), "bytes sin muestra");
            }
            MseRequest::Remove { track, start, end } => {
                let kept = &mut p.kept[(*track > 1) as usize];
                let mut gone = vec![false; kept.len()];
                let mut last = None;
                for (i, f) in kept.iter().enumerate() {
                    if f.pts >= *start && f.pts < *end {
                        (gone[i], last) = (true, Some(i));
                    }
                }
                if let Some(l) = last {
                    for i in l + 1..kept.len() {
                        if kept[i].key {
                            break;
                        }
                        gone[i] = true;
                    }
                }
                let mut gone = gone.into_iter();
                kept.retain(|_| !gone.next().unwrap_or(false));
            }
            _ => {}
        }
    }
    p
}

/// Ejecuta tareas hasta que no quede ninguna lista.
fn settle(w: &mut Window) {
    while w.run_tasks(1000) > 0 {}
}

/// Anade `appends`, uno detras de otro, tras preparar el `SourceBuffer` con `setup`. Devuelve lo
/// mandado y el estado final visible a la pagina.
fn run(setup: &str, appends: &[Vec<Piece>]) -> (Rc<Shared>, String) {
    let opts = WindowOptions { url: "https://example.test/pagina".into(), ..Default::default() };
    let (mut w, sh) = window_with("<audio></audio>", opts);
    let appends = appends.iter().map(|a| format!("[{}]", a.iter().map(js_piece).collect::<Vec<_>>().join(","))).collect::<Vec<_>>().join(",");
    check(
        &mut w,
        &format!(
            r#"
      const build = pieces => {{
        const parts = [];
        for (const [head, len, fill] of pieces) {{
          parts.push(new Uint8Array(head));
          if (len) {{
            const mdat = new Uint8Array(len + 8).fill(fill);
            new DataView(mdat.buffer).setUint32(0, len + 8);
            mdat.set([109, 100, 97, 116], 4);
            parts.push(mdat);
          }}
        }}
        const all = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
        parts.reduce((at, p) => (all.set(p, at), at + p.length), 0);
        return all;
      }};
      const queue = [{appends}].map(build);
      const ms = self.ms = new MediaSource(); self.url = URL.createObjectURL(ms);
      self.done = 0;
      ms.onsourceopen = () => {{
        const sb = self.sb = ms.addSourceBuffer('audio/mp4; codecs="opus"');
        {setup};
        const next = () => {{ if (queue.length && ms.readyState !== 'closed') try {{ sb.appendBuffer(queue.shift()); }} catch (e) {{ self.refused = e.name; }} }};
        sb.addEventListener('updateend', () => {{ done++; next(); }});
        next();
      }};
    "#
        ),
    );
    // Como el motor al elegir esa URL para el elemento.
    let audio = {
        let d = w.document();
        d.descendants(d.root()).find(|x| d.element(*x).is_some_and(|e| e.is_html("audio"))).expect("audio")
    };
    let url = js(&mut w, "url");
    assert!(w.media_source_attach(&url, audio), "no se adjunto");
    settle(&mut w);
    let state = js(
        &mut w,
        "const b = []; for (let i = 0; i < sb.buffered.length; i++) b.push(sb.buffered.start(i).toFixed(3) + '-' + sb.buffered.end(i).toFixed(3));
         [b.join(' '), sb.timestampOffset.toFixed(3), sb.updating, ms.readyState].join(' | ')",
    );
    (sh, state)
}

/// Los fragmentos en un solo `appendBuffer` (tras el de inicializacion, que va con ellos) frente a
/// uno por fragmento: lo mismo. Devuelve lo de juntos.
fn same(tracks: u32, setup: &str, fragments: &[Piece]) -> (Vec<MseRequest>, Player, String) {
    let whole = vec![[vec![Piece::Raw(init(tracks))], fragments.to_vec()].concat()];
    let split: Vec<Vec<Piece>> = std::iter::once(Piece::Raw(init(tracks))).chain(fragments.iter().cloned()).map(|p| vec![p]).collect();
    let (a, state_a) = run(setup, &whole);
    let (b, state_b) = run(setup, &split);
    let requests = a.mse.borrow().clone();
    let (together, apart) = (player(&requests), player(&b.mse.borrow()));
    assert_eq!(state_a, state_b, "{setup}");
    assert_eq!(together.sent, apart.sent, "{setup}");
    assert_eq!(together.kept, apart.kept, "{setup}");
    (requests, together, state_a)
}

fn count(requests: &[MseRequest]) -> (usize, usize) {
    let samples = requests.iter().filter(|r| matches!(r, MseRequest::Samples { .. })).count();
    let removes = requests.iter().filter(|r| matches!(r, MseRequest::Remove { .. })).count();
    (samples, removes)
}

#[test]
fn contiguous_fragments_go_in_one_batch_per_track() {
    for tracks in [1, 2] {
        let fragments: Vec<Piece> = (0..10).map(|i| fragment(tracks, i * 400, 4, 6, i as u8)).collect();
        let (requests, player, state) = same(tracks, "", &fragments);
        assert!(state.starts_with("0.000-4.000 |"), "{state}");
        assert_eq!(player.kept[0].len(), 40);
        let (samples, removes) = count(&requests);
        assert_eq!(samples, tracks as usize, "una tanda por pista");
        assert!(removes <= tracks as usize, "{removes}");
    }
}

#[test]
fn gaps_overlaps_the_window_and_sequence_mode_give_the_same_result() {
    // Un hueco (otro grupo), vuelta atras sobre lo ya anadido y un solape dentro de un grupo.
    let mixed: Vec<Piece> =
        [0, 400, 800, 5000, 5400, 200, 600, 1000, 900, 1300].into_iter().enumerate().map(|(i, at)| fragment(2, at, 4, 5, i as u8 + 1)).collect();
    let (_, player, _) = same(2, "", &mixed);
    assert!(player.kept[0].len() < player.sent[0].len(), "nada se sustituyo");
    let (_, player, state) = same(1, "sb.appendWindowStart = 0.35; sb.appendWindowEnd = 2.05", &mixed);
    assert!(!state.starts_with("0.000"), "{state}");
    assert!(player.sent[0].iter().all(|s| s.pts >= 3_500_000 && s.pts + s.duration <= 20_500_000));
    let (_, player, state) = same(2, "sb.mode = 'sequence'", &mixed);
    assert_eq!(player.sent[0].len(), 40, "{state}");
    same(1, "sb.timestampOffset = 1.5", &mixed);
}

#[test]
fn what_precedes_a_parse_error_still_arrives() {
    let mut fragments: Vec<Piece> = (0..3).map(|i| fragment(1, i * 400, 4, 6, i as u8 + 1)).collect();
    // Una caja mas corta que su cabecera.
    fragments.push(Piece::Raw([&4u32.to_be_bytes()[..], b"moof"].concat()));
    let (requests, player, _) = same(1, "", &fragments);
    assert_eq!(player.sent[0].len(), 12);
    assert!(requests.iter().any(|r| matches!(r, MseRequest::Error(3, _))), "sin error de decodificacion");
}

/// Una vez que empieza a analizar lo anadido no corre ningun script hasta el final (los sucesos
/// van en cola): `abort()` solo llega antes, en `updatestart`, y entonces no sale nada.
#[test]
fn an_abort_before_the_data_is_read_sends_nothing() {
    let fragments: Vec<Piece> = (0..3).map(|i| fragment(1, i * 400, 4, 6, i as u8)).collect();
    let whole = vec![[vec![Piece::Raw(init(1))], fragments].concat()];
    let (sh, state) = run("sb.onupdatestart = () => sb.abort()", &whole);
    assert_eq!(count(&sh.mse.borrow()), (0, 0), "{state}");
    assert!(state.starts_with(" |"), "{state}");
}

#[test]
fn a_huge_append_is_split_by_bytes() {
    // 40 fragmentos de 160 KiB: 6,25 MiB en un `appendBuffer`.
    let fragments: Vec<Piece> = (0..40).map(|i| fragment(1, i * 400, 4, 40 << 10, i as u8)).collect();
    let (requests, player, _) = same(1, "", &fragments);
    let sizes: Vec<usize> = requests.iter().filter_map(|r| if let MseRequest::Samples { data, .. } = r { Some(data.len()) } else { None }).collect();
    assert_eq!(sizes.len(), 2, "{sizes:?}");
    assert!(sizes.iter().all(|n| *n <= (4 << 20) + (40 << 10)), "{sizes:?}");
    assert_eq!(sizes.iter().sum::<usize>(), (40 * 160) << 10);
    assert_eq!(player.kept[0].len(), 160);
}
