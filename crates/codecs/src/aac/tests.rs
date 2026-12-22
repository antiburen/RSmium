//! Pruebas del decodificador AAC-LC.
use super::synthetic::{ALL, Gen, NONE, Pce, Rng, Tools, W};
use super::*;
use rsm_media::adts;
use rsm_sys::media::{ByteSource, Container, Demuxed, Demuxer, MediaWriter, StreamKind, TICKS_PER_SECOND};
use std::sync::Arc;
use std::time::Duration;

/// Decodifica un flujo ADTS entero: canales y muestras por canal.
fn decode_adts(data: &[u8]) -> Result<Vec<Vec<f32>>, Error> {
    let mut demux = adts::Demuxer::open(data).ok_or(Error::Invalid)?;
    let h = demux.first;
    let mut dec = Decoder::new(Config::from_adts(h.object, h.rate_index, h.channels)?);
    let mut out: Vec<Vec<f32>> = Vec::new();
    loop {
        match demux.next(data) {
            adts::Event::Frame(range, _) => {
                let used = dec.decode(&data[range.clone()])?;
                assert_eq!(used, range.len(), "trama entera");
                out.resize(dec.channels(), Vec::new());
                for (c, o) in out.iter_mut().enumerate() {
                    o.extend_from_slice(dec.channel(c));
                }
            }
            adts::Event::Progress => {}
            adts::Event::End => return Ok(out),
        }
    }
}

#[test]
fn every_tool_and_configuration_decodes() {
    for configuration in 1..=7u8 {
        for seed in 0..40 {
            let rate_index = (seed as usize + usize::from(configuration)) % 13;
            let data = Gen::new(seed * 97 + u32::from(configuration), rate_index, ALL).adts(configuration, 12);
            let out = decode_adts(&data).unwrap_or_else(|e| panic!("configuracion {configuration} semilla {seed}: {e:?}"));
            let channels = [1, 2, 3, 4, 5, 6, 8][usize::from(configuration) - 1];
            assert_eq!(out.len(), channels);
            assert!(out.iter().all(|c| c.len() == 12 * FRAME && c.iter().all(|v| v.is_finite())));
        }
    }
}

/// Con `RSM_AAC_VOLCADO=<carpeta>`: escribe flujos sinteticos y lo que se decodifica de ellos,
/// para compararlos fuera con otro decodificador.
#[test]
fn dump_streams_on_request() {
    let Some(dir) = std::env::var_os("RSM_AAC_VOLCADO") else { return };
    let dir = std::path::PathBuf::from(dir);
    for (name, rate_index, configuration, seed, tools, frames) in volcado() {
        let data = Gen::new(seed, rate_index, tools).adts(configuration, frames);
        std::fs::write(dir.join(format!("{name}.aac")), &data).expect("flujo");
        let out = decode_adts(&data).expect("decodifica");
        let bytes: Vec<u8> = out.iter().flat_map(|c| c.iter().flat_map(|v| v.to_le_bytes())).collect();
        std::fs::write(dir.join(format!("{name}.f32")), bytes).expect("muestras");
    }
    for (i, (name, pce, _)) in Pce::layouts().into_iter().enumerate() {
        let data = Gen::new(300 + i as u32, 3, Tools { noise: false, ..ALL }).adts_pce(&pce, 8);
        std::fs::write(dir.join(format!("{name}.aac")), &data).expect("flujo");
        let out = decode_adts(&data).expect("decodifica");
        let bytes: Vec<u8> = out.iter().flat_map(|c| c.iter().flat_map(|v| v.to_le_bytes())).collect();
        std::fs::write(dir.join(format!("{name}.f32")), bytes).expect("muestras");
    }
    // Una trama rota en medio de un flujo bueno: para ver que hace el otro.
    let mut data = Vec::new();
    let mut stream = Gen::new(55, 3, NONE);
    for i in 0..10 {
        let mut block = stream.block(2);
        if i == 4 {
            // Elemento de acoplamiento.
            block[0] = 0x40;
        }
        data.extend(super::synthetic::adts_frame(2, 3, 2, &block));
    }
    std::fs::write(dir.join("rota.aac"), &data).expect("flujo");
    let mut data = Vec::new();
    let mut stream = Gen::new(55, 3, NONE);
    for i in 0..10 {
        let mut block = stream.block(2);
        if i == 4 {
            block.truncate(block.len() / 2);
        }
        data.extend(super::synthetic::adts_frame(2, 3, 2, &block));
    }
    std::fs::write(dir.join("cortada.aac"), &data).expect("flujo");
}

/// Los flujos del volcado: nombre, frecuencia, configuracion, semilla, herramientas y tramas.
fn volcado() -> Vec<(String, usize, u8, u32, Tools, usize)> {
    let long = NONE;
    let each = [
        ("largas", long),
        ("kbd", Tools { kbd: true, ..NONE }),
        ("cortas", Tools { short: true, kbd: true, ..NONE }),
        ("escapes", Tools { escapes: true, ..NONE }),
        ("pulsos", Tools { pulses: true, ..NONE }),
        ("tns", Tools { tns: true, short: true, ..NONE }),
        ("ms", Tools { mid_side: true, common_window: true, short: true, ..NONE }),
        ("is", Tools { mid_side: true, intensity: true, common_window: true, short: true, ..NONE }),
        ("comun", Tools { common_window: true, short: true, ..NONE }),
        ("extras", Tools { extras: true, ..NONE }),
        ("todo", Tools { noise: false, ..ALL }),
        ("ruido", Tools { noise: true, ..NONE }),
    ];
    let mut list: Vec<(String, usize, u8, u32, Tools, usize)> =
        each.iter().enumerate().map(|(i, &(n, t))| (n.to_string(), 3, 2, 11 + i as u32, t, 24)).collect();
    for c in 1..=7u8 {
        list.push((format!("canales{c}"), 3, c, 100 + u32::from(c), Tools { noise: false, ..ALL }, 10));
    }
    for r in [0usize, 2, 4, 5, 6, 8, 11] {
        list.push((format!("frecuencia{r}"), r, 2, 200 + r as u32, Tools { noise: false, ..ALL }, 16));
    }
    list
}

// ---- configuracion ----

#[test]
fn audio_specific_config() {
    let ok = |asc: &[u8], rate: u32, channels: usize| {
        let c = Config::parse(asc).unwrap();
        assert_eq!((c.sample_rate(), c.channels()), (rate, Some(channels)), "{asc:02x?}");
    };
    ok(&[0x12, 0x10], 44_100, 2);
    ok(&[0x11, 0x88], 48_000, 1);
    ok(&[0x11, 0xB0], 48_000, 6);
    ok(&[0x11, 0xB8], 48_000, 8);
    // La extension de senalizacion dice que no hay SBR: es LC.
    ok(&[0x13, 0x10, 0x56, 0xE5, 0x00], 24_000, 2);
    let err = |asc: &[u8], e: Error| assert_eq!(Config::parse(asc).err(), Some(e), "{asc:02x?}");
    // SBR (5) y PS (29) declarados, y SBR senalado al final de una configuracion LC.
    err(&[0x2B, 0x11, 0x88, 0x00], Error::HighEfficiency);
    err(&[0xEB, 0x11, 0x88, 0x00], Error::HighEfficiency);
    err(&[0x13, 0x10, 0x56, 0xE5, 0x98], Error::HighEfficiency);
    // Main, SSR, tipo escapado, tramas de 960, codificador base, frecuencia explicita,
    // configuraciones reservadas.
    err(&[0x0A, 0x10], Error::Unsupported);
    err(&[0x1A, 0x10], Error::Unsupported);
    err(&[0xF8, 0x44, 0x20], Error::Unsupported);
    err(&[0x12, 0x14], Error::Unsupported);
    err(&[0x12, 0x12], Error::Unsupported);
    err(&[0x17, 0x80, 0x5D, 0xC0, 0x10], Error::Unsupported);
    err(&[0x12, 0x40], Error::Unsupported);
    // Indice de frecuencia reservado y configuracion cortada.
    err(&[0x16, 0x90], Error::Invalid);
    err(&[0x12], Error::Invalid);
    // ADTS.
    assert!(Config::from_adts(2, 4, 2).is_ok());
    assert_eq!(Config::from_adts(1, 4, 2).err(), Some(Error::Unsupported));
    assert_eq!(Config::from_adts(2, 13, 2).err(), Some(Error::Invalid));
}

/// Configuracion 0: el `program_config_element` va en el `AudioSpecificConfig`.
#[test]
fn a_program_config_in_the_audio_specific_config() {
    for (name, pce, channels) in Pce::layouts() {
        let mut w = W::default();
        // Objeto 2, 48 kHz, configuracion 0, GASpecificConfig a cero.
        w.put(2, 5);
        w.put(3, 4);
        w.put(0, 4);
        w.put(0, 3);
        pce.write(&mut w, 3);
        let config = Config::parse(&w.out).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(config.channels(), Some(channels), "{name}");
        // Y decodifica bloques sin PCE propio.
        let mut dec = Decoder::new(config);
        let mut with = Gen::new(5, 3, NONE);
        let block = with.pce_block(&pce);
        assert_eq!(dec.decode(&block), Ok(block.len()), "{name}");
        assert_eq!((dec.channels(), dec.samples()), (channels, FRAME));
    }
}

#[test]
fn every_program_config_layout_decodes() {
    for (i, (name, pce, channels)) in Pce::layouts().into_iter().enumerate() {
        let data = Gen::new(40 + i as u32, 4, ALL).adts_pce(&pce, 6);
        let out = decode_adts(&data).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(out.len(), channels, "{name}");
    }
}

// ---- contra Chrome ----

/// Lo que da `decodeAudioData` de Chrome con los flujos de [`volcado`] y de [`Pce::layouts`]
/// (salvo los de PNS, cuyo ruido es propio de cada decodificador): muestras por canal y, por
/// canal, la suma de los cuadrados y la de cada muestra por un peso `(i % 97 + 1) / 97`.
type Digest = (&'static str, usize, &'static [(f64, f64)]);

#[rustfmt::skip]
const CHROME: &[Digest] = &[
    ("canales1", 10240, &[(4.013256994e+02, -5.854327631e-01)]),
    ("canales2", 10240, &[(2.213630734e+00, -7.559675618e-01), (3.460669121e+02, 9.179322953e-01)]),
    ("canales3", 10240, &[(3.223979086e+02, -5.115674317e+00), (3.479633719e-01, 3.399488292e-01), (4.832491537e+02, -7.090077707e-02)]),
    ("canales4", 10240, &[(3.628236721e-01, 5.566609328e-02), (7.315660244e-02, -2.274769224e-01), (2.874612370e+00, -7.243239227e-02), (1.936137565e-02, -6.733773067e-02)]),
    ("canales5", 10240, &[(1.466765914e-01, -8.740791432e-02), (2.559492965e-02, 1.546961075e-02), (8.373301537e+02, 9.377261740e-01), (7.175778692e-02, 9.253585347e-02), (5.951118911e+03, 7.689846814e+00)]),
    ("canales6", 10240, &[(2.206294301e+03, 1.698272814e-01), (3.045300254e+03, 3.010024386e-01), (3.086573739e-01, 1.147090424e-01), (1.690591117e-02, 1.033704026e-01), (5.790889830e+03, 4.134419303e+01), (5.784933097e+03, 4.179359249e+01)]),
    ("canales7", 10240, &[(8.209215276e-02, 3.837730761e-02), (5.231193710e-01, 1.811171342e-01), (6.211910017e-01, 6.879753705e-01), (7.646095122e-05, 3.052663962e-02), (1.052397773e-02, 6.464504823e-02), (7.712010711e-03, -7.684472074e-02), (1.421029314e+03, -2.885569052e+01), (1.420694525e+03, -2.807846408e+01)]),
    ("comun", 24576, &[(1.463813513e-01, 2.696520529e-01), (5.946689546e-02, 2.994784345e-01)]),
    ("cortas", 24576, &[(7.680088659e-02, 1.291988258e-01), (1.137479382e-01, -3.350770248e-01)]),
    ("escapes", 24576, &[(5.736987916e+03, -6.390111872e-01), (9.662726629e+03, 5.146223835e+01)]),
    ("extras", 24576, &[(1.834481542e-02, 3.924105803e-01), (7.173956881e-02, 6.058878608e-02)]),
    ("frecuencia0", 16384, &[(1.833592176e+04, 1.517032551e+01), (1.751121693e+00, -1.419591111e+00)]),
    ("frecuencia11", 16384, &[(3.553786052e+04, 3.431939728e-01), (2.587864449e+02, -8.691469067e+00)]),
    ("frecuencia2", 16384, &[(3.740849442e+02, 5.269780492e-01), (3.803425611e+02, 1.032760273e+00)]),
    ("frecuencia4", 16384, &[(9.099574553e+04, 5.457093113e+00), (1.095310175e+04, -6.991448538e-01)]),
    ("frecuencia5", 16384, &[(5.334408438e+03, -9.703178421e+00), (8.758963809e-02, -1.318101884e-01)]),
    ("frecuencia6", 16384, &[(3.820447198e+04, 3.950062322e+01), (3.819080534e+04, -4.139581419e+01)]),
    ("frecuencia8", 16384, &[(6.228993438e+03, 4.047133089e+00), (6.486479274e+03, 1.115838906e+01)]),
    ("is", 24576, &[(1.032432947e-01, -1.440504683e-01), (1.209622118e-01, -2.154982860e-01)]),
    ("kbd", 24576, &[(9.743096715e-03, -9.780785146e-02), (2.348490579e-02, 1.129352971e-01)]),
    ("largas", 24576, &[(5.328724731e-02, 1.405387307e-02), (3.720992694e-03, 1.234311149e-01)]),
    ("ms", 24576, &[(2.921355918e-01, -2.383514310e-01), (3.980377408e-01, 1.526255105e-01)]),
    ("pce_30", 8192, &[(2.661102542e-01, -2.005290030e-01), (1.676379950e+02, 1.316160188e-01), (2.542383182e+02, -4.304889184e-01)]),
    ("pce_40", 8192, &[(6.905777136e-02, 4.155222429e-01), (2.248496222e-02, 1.900717594e-01), (7.425419305e-03, -7.356007855e-02), (3.798417644e+00, -5.532761109e-02)]),
    ("pce_51", 8192, &[(1.193902431e-01, 1.271638140e-01), (1.717228637e+02, 5.522767195e-01), (1.352953253e+00, -2.611639001e-01), (4.301790059e-03, 2.013888235e-02), (9.114728395e+01, 9.507267533e-03), (1.309843283e+04, 1.886102829e+00)]),
    ("pce_71", 8192, &[(3.187723098e-01, 2.386532503e-01), (1.079912682e+00, 4.766072421e-02), (1.602504638e-01, -1.686225616e-01), (8.424674558e-01, -2.210449848e-02), (4.837228737e+05, 1.705670478e+01), (4.844590680e+05, 1.643821314e+01), (1.354858782e-01, 9.319591676e-02), (4.496420222e-02, -1.126216630e-01)]),
    ("pce_cuatro", 8192, &[(1.168624530e+02, 2.292732153e+00), (8.476955147e+02, -1.587651521e+02), (1.924191513e+04, -1.502419040e+01), (5.671253360e-02, -1.465752659e-01)]),
    ("pce_dual", 8192, &[(6.793001991e-01, 2.672531908e-02), (4.208209728e-03, 2.332803053e-02)]),
    ("pce_estereo", 8192, &[(3.058254486e-02, -5.115090893e-02), (9.578723934e-02, 5.492923576e-02)]),
    ("pulsos", 24576, &[(2.165390737e-02, 4.306291521e-02), (2.237106348e-02, -7.281224516e-02)]),
    ("tns", 24576, &[(1.171620304e-01, -2.061887080e-01), (2.110559668e-01, 1.742700915e-01)]),
    ("todo", 24576, &[(1.457936329e+03, -1.867347357e+00), (2.150767210e+03, -1.848541180e+00)]),
];

#[test]
fn matches_chrome_on_synthetic_streams() {
    let mut streams: Vec<(String, Vec<u8>)> =
        volcado().into_iter().map(|(name, rate, c, seed, tools, frames)| (name, Gen::new(seed, rate, tools).adts(c, frames))).collect();
    for (i, (name, pce, _)) in Pce::layouts().into_iter().enumerate() {
        streams.push((name.to_string(), Gen::new(300 + i as u32, 3, Tools { noise: false, ..ALL }).adts_pce(&pce, 8)));
    }
    let mut checked = 0;
    for (name, data) in &streams {
        let Some(&(_, samples, want)) = CHROME.iter().find(|d| d.0 == name) else { continue };
        let out = decode_adts(data).unwrap();
        assert_eq!(out.len(), want.len(), "{name}");
        for (c, (channel, &(energy, weighted))) in out.iter().zip(want).enumerate() {
            assert_eq!(channel.len(), samples, "{name}");
            let e: f64 = channel.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
            let w: f64 = channel.iter().enumerate().map(|(i, &v)| f64::from(v) * (((i % 97) + 1) as f64 / 97.0)).sum();
            // Lo que permite una diferencia 94 dB por debajo de la senal.
            assert!((e - energy).abs() <= 4e-5 * energy, "{name} canal {c}: energia {e} y no {energy}");
            let tolerance = 2e-5 * (energy * samples as f64 / 3.0).sqrt() + 1e-9;
            assert!((w - weighted).abs() <= tolerance, "{name} canal {c}: {w} y no {weighted}");
        }
        checked += 1;
    }
    assert_eq!(checked, CHROME.len());
}

/// El ruido de PNS es propio de cada decodificador, pero su energia no: por bloques, la media del
/// valor eficaz frente al de Chrome (0,0032 a lo largo del flujo "ruido").
#[test]
fn noise_has_the_requested_energy() {
    for energy in [20i16, 40] {
        let mut w = W::default();
        // SCE, larga, 40 bandas de ruido; la primera energia en PCM y el resto iguales.
        w.put(0, 3);
        w.put(0, 4);
        w.put(100, 8);
        w.put(0, 4);
        w.put(40, 6);
        w.put(0, 1);
        w.put(13, 4);
        w.put(31, 5);
        w.put(9, 5);
        w.put((i32::from(energy) - (100 - 90) + 256) as u32, 9);
        for _ in 1..40 {
            w.put(0, 1);
        }
        w.put(0, 3);
        w.put(7, 3);
        w.align();
        let mut dec = Decoder::new(Config::from_adts(2, 3, 1).unwrap());
        dec.decode(&w.out).unwrap();
        let spec = &dec.channels[0].spec;
        let offsets = super::tables::SWB_LONG[3];
        for b in 0..40 {
            let band = &spec[usize::from(offsets[b])..usize::from(offsets[b + 1])];
            let e: f32 = band.iter().map(|v| v * v).sum();
            let want = (f32::from(energy) * 0.5).exp2();
            assert!((e / want - 1.0).abs() < 1e-4, "banda {b}: {e} y no {want}");
        }
    }
}

// ---- herramientas, con bloques escritos a mano ----

/// Un `ics_info` largo (seno) de `bands` bandas.
fn long_info(w: &mut W, bands: u32) {
    w.put(0, 4);
    w.put(bands, 6);
    w.put(0, 1);
}

/// Un canal: ganancia, una seccion del libro `book` que cubre `bands` bandas, factores de escala
/// iguales, pulsos `(posicion desde la banda 0, amplitud)` y la tupla de ceros en todo.
fn flat_channel(w: &mut W, info: bool, book: u32, bands: u32, gain: u32, pulses: &[(u32, u32)]) {
    w.put(gain, 8);
    if info {
        long_info(w, bands);
    }
    w.put(book, 4);
    w.put(bands, 5);
    for _ in 0..bands {
        // Diferencia cero.
        w.put(0, 1);
    }
    w.put(u32::from(!pulses.is_empty()), 1);
    if !pulses.is_empty() {
        w.put(pulses.len() as u32 - 1, 2);
        w.put(0, 6);
        let mut at = 0;
        for &(position, amp) in pulses {
            w.put(position - at, 5);
            w.put(amp, 4);
            at = position;
        }
    }
    // Sin TNS ni control de ganancia; cada tupla de ceros del libro 1 es un bit a cero.
    w.put(0, 2);
    for _ in 0..bands {
        w.put(0, 1);
    }
}

/// El espectro de cada canal tras decodificar `w` (mono o par) a 48 kHz.
fn spectrum_of(mut w: W, channels: u8) -> Vec<Vec<f32>> {
    w.put(7, 3);
    w.align();
    let mut dec = Decoder::new(Config::from_adts(2, 3, channels).unwrap());
    assert_eq!(dec.decode(&w.out), Ok(w.out.len()));
    dec.channels.iter().map(|c| c.spec[..16].to_vec()).collect()
}

#[test]
fn pulses_add_to_the_quantized_lines() {
    let mut w = W::default();
    w.put(0, 3);
    w.put(0, 4);
    // Ganancia 104: 2^1. Dos pulsos en las lineas 1 y 6.
    flat_channel(&mut w, true, 1, 3, 104, &[(1, 3), (6, 8)]);
    let got = spectrum_of(w, 1).remove(0);
    // 8^(4/3) = 16.
    assert!((got[1] + 2.0 * 4.326_749).abs() < 1e-5 && got[6] == -32.0, "{} {}", got[1], got[6]);
    assert_eq!(got.iter().filter(|&&v| v != 0.0).count(), 2);
}

#[test]
fn mid_side_and_intensity_stereo() {
    // Par con ventana comun, `ms_used` en la primera banda: L = M + S, R = M - S.
    let mut w = W::default();
    w.put(1, 3);
    w.put(0, 4);
    w.put(1, 1);
    long_info(&mut w, 2);
    w.put(1, 2);
    w.put(0b10, 2);
    flat_channel(&mut w, false, 1, 2, 100, &[(0, 8), (4, 8)]);
    flat_channel(&mut w, false, 1, 2, 100, &[(0, 1), (4, 1)]);
    let got = spectrum_of(w, 2);
    assert_eq!((got[0][0], got[1][0]), (-17.0, -15.0));
    assert_eq!((got[0][4], got[1][4]), (-16.0, -1.0));
    // Intensidad: la banda derecha es la izquierda por 2^(-pos/4), con el signo del libro (15 en
    // fase, 14 en contra), que `ms_used` invierte.
    for (book, present, sign) in [(15, 0, 1.0), (14, 0, -1.0), (15, 1, -1.0), (14, 1, 1.0), (15, 2, -1.0)] {
        let mut w = W::default();
        w.put(1, 3);
        w.put(0, 4);
        w.put(1, 1);
        long_info(&mut w, 1);
        w.put(present, 2);
        if present == 1 {
            w.put(1, 1);
        }
        flat_channel(&mut w, false, 1, 1, 100, &[(0, 8)]);
        // Canal derecho: libro de intensidad, posicion +4 (la mitad).
        w.put(100, 8);
        w.put(book, 4);
        w.put(1, 5);
        let (code, len) = super::huffman::tests::by_symbol(super::tables::SCALE)[64];
        w.put(code, u32::from(len));
        w.put(0, 3);
        let got = spectrum_of(w, 2);
        assert_eq!((got[0][0], got[1][0]), (-16.0, sign * -8.0), "libro {book}, ms {present}");
    }
}

/// El filtro de TNS frente a la recursion escrita directamente, en los dos sentidos.
#[test]
fn tns_is_the_all_pole_filter_of_its_coefficients() {
    for backward in [false, true] {
        let mut w = W::default();
        w.put(0, 3);
        w.put(0, 4);
        w.put(100, 8);
        long_info(&mut w, 4);
        w.put(1, 4);
        w.put(4, 5);
        w.put(0, 4);
        w.put(0, 1);
        // TNS: un filtro de 49 bandas (todas), orden 2, indices de 4 bits 3 y -2.
        w.put(1, 1);
        w.put(1, 2);
        w.put(1, 1);
        w.put(49, 6);
        w.put(2, 5);
        w.put(u32::from(backward), 1);
        w.put(0, 1);
        w.put(3, 4);
        w.put(14, 4);
        w.put(0, 1);
        // Espectro: ceros. Las lineas salen de pulsos, asi que aqui se filtra un impulso.
        w.put(0, 4);
        let mut dec = Decoder::new(Config::from_adts(2, 3, 1).unwrap());
        w.put(7, 3);
        w.align();
        dec.decode(&w.out).unwrap();
        let mut spec = [0f32; FRAME];
        spec[if backward { 15 } else { 0 }] = 1.0;
        super::tools::tns(&dec.channels[0].ics, 3, &mut spec);
        let k = |c: f32, half: f32| (c * std::f32::consts::FRAC_PI_2 / half).sin();
        let (k1, k2) = (k(3.0, 7.5), k(-2.0, 8.5));
        let (a1, a2) = (k1 + k2 * k1, k2);
        let mut want = vec![1.0f32, -a1];
        for n in 2..16 {
            want.push(-a1 * want[n - 1] - a2 * want[n - 2]);
        }
        let got: Vec<f32> = if backward { spec[..16].iter().rev().copied().collect() } else { spec[..16].to_vec() };
        for (n, (g, w)) in got.iter().zip(&want).enumerate() {
            assert!((g - w).abs() < 1e-6, "{backward} {n}: {g} y no {w}");
        }
    }
}

/// Elementos que no se admiten y errores: el estado no cambia.
#[test]
fn refused_and_broken_frames_leave_the_state_alone() {
    let mut stream = Gen::new(77, 3, Tools { short: true, ..NONE });
    let blocks: Vec<Vec<u8>> = (0..3).map(|_| stream.block(2)).collect();
    let run = |bad: Option<(&[u8], Error)>| {
        let mut dec = Decoder::new(Config::from_adts(2, 3, 2).unwrap());
        dec.decode(&blocks[0]).unwrap();
        if let Some((bad, want)) = bad {
            assert_eq!(dec.decode(bad), Err(want));
            assert_eq!(dec.samples(), 0);
        }
        dec.decode(&blocks[1]).unwrap();
        [dec.channel(0).to_vec(), dec.channel(1).to_vec()]
    };
    let clean = run(None);
    // FIL con SBR (13 y 14).
    for extension in [13, 14] {
        let mut w = W::default();
        w.put(6, 3);
        w.put(2, 4);
        w.put(extension, 4);
        w.put(0, 12);
        assert_eq!(run(Some((&w.out, Error::HighEfficiency))), clean);
    }
    // Acoplamiento, cortada, vacia, un elemento que no esta en la disposicion y repetidos.
    assert_eq!(run(Some((&[0x40, 0, 0], Error::Unsupported))), clean);
    assert_eq!(run(Some((&blocks[2][..blocks[2].len() / 2], Error::Invalid))), clean);
    assert_eq!(run(Some((&[], Error::Invalid))), clean);
    assert_eq!(run(Some((&[0x00, 0, 0, 0], Error::Invalid))), clean);
    let mut twice = W::default();
    let mut other = Gen::new(1, 3, NONE);
    other.pair(&mut twice, 0, 0);
    other.pair(&mut twice, 1, 1);
    twice.put(7, 3);
    twice.align();
    assert_eq!(run(Some((&twice.out, Error::Invalid))), clean);
    // Solo END: no hay audio en la trama.
    let mut dec = Decoder::new(Config::from_adts(2, 3, 2).unwrap());
    assert_eq!((dec.decode(&[0xE0]), dec.samples()), (Ok(1), 0));
}

/// La longitud de un `FIL` con `count` 15 es `15 + esc_count - 1`: con `esc_count` 0 son 14 bytes
/// (al17 de los vectores de conformidad).
#[test]
fn fill_element_lengths() {
    for (count, escape, bytes) in [(0, None, 0), (14, None, 14), (15, Some(0), 14), (15, Some(1), 15), (15, Some(255), 269)] {
        let mut w = W::default();
        w.put(6, 3);
        w.put(count, 4);
        if let Some(e) = escape {
            w.put(e, 8);
        }
        for _ in 0..bytes {
            w.put(0, 8);
        }
        w.put(7, 3);
        w.align();
        let mut dec = Decoder::new(Config::from_adts(2, 3, 2).unwrap());
        assert_eq!(dec.decode(&w.out), Ok(w.out.len()), "{count} {escape:?}");
    }
}

/// Un `FIL` lleva varios `extension_payload`: SBR se ve tambien detras de la compresion de rango
/// dinamico (DRC) o de datos auxiliares.
#[test]
fn sbr_behind_other_extensions_is_still_high_efficiency() {
    // `dynamic_range_info` corto: sin nada opcional, una banda.
    let short_drc = |w: &mut W| {
        w.put(11, 4);
        w.put(0, 4);
        w.put(0x55, 8);
    };
    // Con todo: etiqueta de PCE, dos grupos de canales excluidos, tres bandas y nivel.
    let full_drc = |w: &mut W| {
        w.put(11, 4);
        w.put(1, 1);
        w.put(0xAB, 8);
        w.put(1, 1);
        w.put(0x7F, 7);
        w.put(1, 1);
        w.put(0x7F, 7);
        w.put(0, 1);
        w.put(1, 1);
        w.put(2, 4);
        w.put(0, 4);
        w.put(0xDD_DDDD, 24);
        w.put(1, 1);
        w.put(0xDD, 8);
        w.put(0xDD_DDDD, 24);
    };
    let ancillary = |w: &mut W| {
        w.put(2, 4);
        w.put(0, 4);
        w.put(2, 8);
        w.put(0xDDDD, 16);
    };
    let sbr = |w: &mut W, kind: u32| {
        w.put(kind, 4);
        w.put(0, 4);
    };
    let frame = |payload: &dyn Fn(&mut W)| {
        let mut inner = W::default();
        payload(&mut inner);
        inner.align();
        let mut w = W::default();
        w.put(6, 3);
        w.put(inner.out.len() as u32, 4);
        for &b in &inner.out {
            w.put(u32::from(b), 8);
        }
        w.put(7, 3);
        w.align();
        Decoder::new(Config::from_adts(2, 3, 2).unwrap()).decode(&w.out).map(|used| assert_eq!(used, w.out.len()))
    };
    for drc in [&short_drc as &dyn Fn(&mut W), &full_drc, &ancillary] {
        assert_eq!(frame(drc), Ok(()));
        for kind in [13, 14] {
            let both = |w: &mut W| {
                drc(w);
                sbr(w, kind);
            };
            assert_eq!(frame(&both), Err(Error::HighEfficiency));
        }
    }
    // Uno que dice mas de lo que hay en su relleno no lee lo que viene despues.
    assert_eq!(
        frame(&|w: &mut W| {
            w.put(11, 4);
            w.put(2, 4);
            w.put(0xF0, 8);
        }),
        Ok(())
    );
}

/// Un filtro de TNS sobre un impulso decae sin fin: su cola se corta a cero antes de llegar a los
/// subnormales, que la CPU calcula decenas de veces mas despacio. 7.1 a 48 kHz, cada canal con un
/// pulso en la linea 0 y un filtro de orden 12 sobre las 49 bandas.
#[test]
fn a_decaying_tns_filter_leaves_no_subnormals() {
    let channel = |w: &mut W| {
        w.put(100, 8);
        long_info(w, 49);
        // Libro 1 en la primera banda, ninguno en las otras 48 (31 + 17).
        w.put(1, 4);
        w.put(1, 5);
        w.put(0, 4);
        w.put(31, 5);
        w.put(17, 5);
        // Diferencia de factor de escala cero; un pulso de 15 en la linea 0.
        w.put(0, 1);
        w.put(1, 1);
        w.put(0, 2);
        w.put(0, 6);
        w.put(0, 5);
        w.put(15, 4);
        // TNS: un filtro de 49 bandas, orden 12, indices de 4 bits 3 y once ceros.
        w.put(1, 1);
        w.put(1, 2);
        w.put(1, 1);
        w.put(49, 6);
        w.put(12, 5);
        w.put(0, 2);
        w.put(3, 4);
        for _ in 1..12 {
            w.put(0, 4);
        }
        // Sin control de ganancia; la tupla de ceros.
        w.put(0, 1);
        w.put(0, 1);
    };
    let mut w = W::default();
    for (id, tag, channels) in [(0, 0, 1), (1, 0, 2), (1, 1, 2), (1, 2, 2), (3, 0, 1)] {
        w.put(id, 3);
        w.put(tag, 4);
        if id == 1 {
            w.put(0, 1);
        }
        for _ in 0..channels {
            channel(&mut w);
        }
    }
    w.put(7, 3);
    w.align();
    let mut silent = W::default();
    silent.put(7, 3);
    silent.align();
    let mut dec = Decoder::new(Config::from_adts(2, 3, 7).unwrap());
    // La del filtro y dos calladas detras, por lo que quede en el solapamiento.
    for block in [&w.out, &silent.out, &silent.out] {
        assert_eq!(dec.decode(block), Ok(block.len()));
        assert_eq!(dec.channels(), 8);
        for (c, ch) in dec.channels.iter().enumerate() {
            let values = ch.spec.iter().chain(ch.overlap.iter()).chain(ch.out.iter());
            assert_eq!(values.filter(|v| v.is_subnormal()).count(), 0, "canal {c}");
        }
    }
    // El filtro actuo: la segunda linea no es cero.
    dec.decode(&w.out).unwrap();
    assert!(dec.channels.iter().all(|ch| ch.spec[1] != 0.0 && ch.spec[FRAME / 2] == 0.0));
}

/// Un PCE que no se admite solo detiene el flujo cuando hace falta para saber los canales.
#[test]
fn an_unusable_program_config_only_matters_when_the_layout_comes_from_it() {
    // Dos LFE: no hay donde ponerlos.
    let mut w = W::default();
    w.put(5, 3);
    Pce { front: vec![(true, 0)], side: vec![], back: vec![], lfe: vec![0, 1], comment: 0 }.write(&mut w, 3);
    w.put(7, 3);
    w.align();
    let mut known = Decoder::new(Config::from_adts(2, 3, 2).unwrap());
    assert!(known.decode(&w.out).is_ok());
    assert_eq!(known.channels(), 2);
    let mut unknown = Decoder::new(Config::from_adts(2, 3, 0).unwrap());
    assert_eq!(unknown.decode(&w.out), Err(Error::Unsupported));
}

/// Las secuencias de escape hasta 8191 y ni una mas.
#[test]
fn escapes_reach_8191_and_no_further() {
    for ones in [0u32, 8, 9] {
        let mut w = W::default();
        w.put(0, 3);
        w.put(0, 4);
        w.put(100, 8);
        long_info(&mut w, 1);
        w.put(11, 4);
        w.put(1, 5);
        w.put(0, 1);
        w.put(0, 3);
        let words = super::huffman::tests::by_symbol(super::tables::SPECTRAL[10]);
        let (code, len) = words[16 * 17];
        w.put(code, u32::from(len));
        w.put(0, 1);
        // Escape: `ones` unos, un cero y `ones + 4` unos.
        w.put((1 << (ones + 1)) - 2, ones + 1);
        w.put((1 << (ones + 4)) - 1, ones + 4);
        w.put(words[0].0, u32::from(words[0].1));
        w.put(7, 3);
        w.align();
        let mut dec = Decoder::new(Config::from_adts(2, 3, 1).unwrap());
        let got = dec.decode(&w.out);
        if ones > 8 {
            assert_eq!(got, Err(Error::Invalid));
        } else {
            assert_eq!(got, Ok(w.out.len()));
            let want = ((1u32 << (ones + 5)) - 1) as f32;
            let want = f64::from(want).powf(4.0 / 3.0) as f32;
            assert_eq!(dec.channels[0].spec[0], want);
        }
    }
}

// ---- entrada hostil ----

/// Flujos mutados (bits, trozos quitados, repetidos o cruzados) y ruido: ni panicos ni valores no
/// finitos, y el consumo nunca pasa del bloque.
#[test]
fn mutated_streams_never_panic() {
    let mut r = Rng(0xAAC);
    let mut pool = Vec::new();
    for c in 1..=7u8 {
        let mut g = Gen::new(900 + u32::from(c), usize::from(c) % 13, ALL);
        pool.push((c, usize::from(c) % 13, (0..8).map(|_| g.block(c)).collect::<Vec<_>>()));
    }
    let (mut good, mut bad) = (0, 0);
    for round in 0..3000 {
        let (configuration, rate, blocks) = &pool[r.below(pool.len() as u32) as usize];
        let mut dec = Decoder::new(Config::from_adts(2, *rate as u8, if round % 5 == 0 { 0 } else { *configuration }).unwrap());
        for _ in 0..6 {
            let mut b = blocks[r.below(blocks.len() as u32) as usize].clone();
            match r.below(6) {
                0 => {
                    for _ in 0..1 + r.below(8) {
                        let at = r.below(b.len() as u32) as usize;
                        b[at] ^= 1 << r.below(8);
                    }
                }
                1 => b.truncate(r.below(b.len() as u32) as usize),
                2 => {
                    let at = r.below(b.len() as u32) as usize;
                    let other = &blocks[r.below(blocks.len() as u32) as usize];
                    b.truncate(at);
                    b.extend_from_slice(&other[r.below(other.len() as u32) as usize..]);
                }
                3 => b = (0..r.below(400)).map(|_| r.below(256) as u8).collect(),
                4 => {
                    // Un PCE al azar delante.
                    let mut p = vec![0xA0 | r.below(32) as u8];
                    p.extend((0..r.below(40)).map(|_| r.below(256) as u8));
                    p.extend(b);
                    b = p;
                }
                _ => {}
            }
            let _ = dec.learn_layout(&b);
            match dec.decode(&b) {
                Ok(used) => {
                    good += 1;
                    assert!(used <= b.len());
                    for c in 0..dec.channels() {
                        assert!(dec.channel(c).iter().all(|v| v.is_finite()));
                    }
                }
                Err(_) => bad += 1,
            }
            assert!(dec.channels() <= MAX_CHANNELS);
        }
    }
    assert!(good > 2000 && bad > 2000, "{good} {bad}");
    for _ in 0..4000 {
        let asc: Vec<u8> = (0..r.below(20)).map(|_| r.below(256) as u8).collect();
        let _ = Config::parse(&asc);
    }
}

// ---- contra el codificador y el decodificador del sistema ----

/// Un tono por canal, un barrido y golpes secos cada cuarto de segundo (bloques cortos).
fn signal(rate: u32, channels: u32, frames: u32) -> Vec<i16> {
    let mut out = Vec::with_capacity((frames * channels) as usize);
    let mut x = 1u32;
    for i in 0..frames {
        let t = f64::from(i) / f64::from(rate);
        for c in 0..channels {
            let f = 330.0 * (1.0 + 0.5 * f64::from(c));
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let mut v = 0.3 * (std::f64::consts::TAU * f * t).sin();
            v += 0.1 * (std::f64::consts::TAU * (500.0 + 3000.0 * t) * t).sin();
            v += 0.01 * (f64::from(x >> 16) / 32768.0 - 1.0);
            if i % (rate / 4) < 60 {
                v += if (i / 3) % 2 == 0 { 0.4 } else { -0.4 };
            }
            out.push((v * 32767.0) as i16);
        }
    }
    out
}

/// AAC-LC de `tenths` decimas de segundo con el codificador del sistema, en el contenedor de
/// `extension`.
fn encode(rate: u32, channels: u32, tenths: u32, extension: &str) -> std::io::Result<Vec<u8>> {
    // Una carpeta por llamada: las pruebas corren a la vez y cada una borra la suya.
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("rsm-codecs-aac-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{rate}-{channels}.{extension}"));
    let per = rate / 10;
    let pcm = signal(rate, channels, per * tenths);
    let r = (|| {
        let mut w = MediaWriter::create(&path)?;
        let a = w.add_aac(rate, channels)?;
        for (i, chunk) in pcm.chunks((per * channels) as usize).enumerate() {
            let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
            w.write(a, &bytes, i as i64 * TICKS_PER_SECOND / 10, TICKS_PER_SECOND / 10)?;
        }
        w.finish()?;
        std::fs::read(&path)
    })();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
    r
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

/// Lo que decodifica Windows: muestras entrelazadas.
fn mf_decode(data: &[u8], container: Container) -> std::io::Result<(usize, Vec<f32>)> {
    let demux = Demuxer::open(Arc::new(Mem(data.to_vec())), container, Duration::from_secs(60))?;
    let audio = demux.streams().iter().find(|s| s.kind == StreamKind::Audio).map(|s| s.index).ok_or(std::io::ErrorKind::InvalidData)?;
    demux.select(audio, true)?;
    let mut dec = demux.audio_decoder(audio)?;
    let mut all = Vec::new();
    let mut pcm = Vec::new();
    let mut pull = |d: &mut rsm_sys::media::AudioDecoder, all: &mut Vec<f32>| -> std::io::Result<()> {
        while d.pull(&mut pcm)?.is_some() {
            all.append(&mut pcm);
        }
        Ok(())
    };
    loop {
        match demux.read()? {
            Demuxed::Packet(p) if p.stream == audio => {
                while !dec.push(&p)? {
                    pull(&mut dec, &mut all)?;
                }
                pull(&mut dec, &mut all)?;
            }
            Demuxed::StreamEnd(_) => break,
            _ => {}
        }
    }
    dec.drain();
    pull(&mut dec, &mut all)?;
    Ok((dec.channels() as usize, all))
}

/// Todas las tramas de un MP4, sin recortar, y por canal y bloque si la trama lleva PNS.
fn decode_mp4(data: &[u8]) -> (Vec<Vec<f32>>, Vec<Vec<bool>>) {
    let mut demux = rsm_media::mp4::Demuxer::open(data).expect("MP4");
    let rsm_media::mp4::Codec::Aac(asc) = &demux.track.codec else { panic!("no es AAC") };
    let mut dec = Decoder::new(Config::parse(asc).expect("configuracion"));
    let mut out = vec![Vec::new(); dec.channels()];
    let mut noisy = vec![Vec::new(); dec.channels()];
    while let Some(range) = demux.next(data) {
        dec.decode(&data[range]).expect("trama");
        for (c, o) in out.iter_mut().enumerate() {
            o.extend_from_slice(dec.channel(c));
            let ics = &dec.channels[c].ics;
            noisy[c].push(ics.book[..ics.info.groups * ics.info.max_sfb].contains(&super::ics::NOISE_HCB));
        }
    }
    (out, noisy)
}

/// Relacion senal/ruido en dB de `ours` frente a `theirs` (entrelazado, sin desplazamiento), en
/// los bloques sin PNS y en los que lo llevan (ellos o el anterior, que se solapa), sin los dos
/// primeros ni el ultimo; y cuantos hay de cada clase.
fn snr(ours: &[Vec<f32>], noisy: &[Vec<bool>], theirs: &[f32]) -> [(usize, f64); 2] {
    let channels = ours.len();
    let mut sums = [(0usize, 0f64, 0f64); 2];
    for (c, channel) in ours.iter().enumerate() {
        for b in 2..channel.len().min(theirs.len() / channels) / FRAME - 1 {
            let kind = &mut sums[usize::from(noisy[c][b] || noisy[c][b - 1])];
            kind.0 += 1;
            for (i, &v) in channel.iter().enumerate().skip(b * FRAME).take(FRAME) {
                let a = f64::from(theirs[i * channels + c]);
                kind.1 += a * a;
                kind.2 += (a - f64::from(v)) * (a - f64::from(v));
            }
        }
    }
    sums.map(|(n, signal, noise)| (n, 10.0 * (signal.max(1e-20) / noise.max(1e-20)).log10()))
}

/// Con archivos del codificador de Windows, lo mismo que su decodificador (que no recorta nada:
/// sin desplazamiento). El umbral: aunque Windows diera PCM de 16 bits, el redondeo solo deja la
/// relacion en unos 80 dB para una senal como esta; con un margen para su aritmetica, 60 dB
/// siguen muy por encima de cualquier error de sintaxis o de herramienta, que la deja por debajo
/// de 30. En los bloques con PNS cada decodificador pone su propio ruido (Chrome tambien difiere
/// ahi de Windows lo mismo que nosotros): 30 dB.
#[test]
fn matches_media_foundation_on_its_own_encoder() {
    for (rate, channels) in [(48_000, 2), (44_100, 2), (44_100, 1), (48_000, 1), (48_000, 6)] {
        let data = match encode(rate, channels, 15, "mp4") {
            Ok(d) => d,
            // El codificador 5.1 no esta en todos los Windows.
            Err(_) if channels == 6 => continue,
            Err(e) => panic!("sin codificador AAC: {e}"),
        };
        let (ours, noisy) = decode_mp4(&data);
        assert_eq!(ours.len(), channels as usize);
        let (got, theirs) = mf_decode(&data, Container::Mp4).expect("Media Foundation");
        assert_eq!(got, channels as usize);
        assert_eq!(theirs.len(), ours[0].len() * got, "{rate} {channels}");
        let [(clean, db), (with_noise, db_noise)] = snr(&ours, &noisy, &theirs);
        println!("{rate} Hz, {channels} canales: {clean} bloques a {db:.1} dB, {with_noise} con PNS a {db_noise:.1} dB");
        assert!(clean >= 8 && db > 60.0, "{rate} {channels}: {db:.1} dB en {clean} bloques");
        assert!(with_noise == 0 || db_noise > 30.0, "{rate} {channels}: {db_noise:.1} dB con PNS");
    }
}

// ---- vectores publicos de conformidad, si se dan ----

/// Con `RSM_AAC_VECTORES=<carpeta>` de `.mp4` (vectores de conformidad AAC-LC de ISO/IEC
/// 14496-26) con su salida de referencia `.s16` (16 bits entrelazados): la diferencia maxima en
/// pasos de 16 bits de cada uno. Los de ruido (PNS) solo se listan. No van en el repositorio.
#[test]
fn conformance_vectors_if_given() {
    let Some(dir) = std::env::var_os("RSM_AAC_VECTORES") else { return };
    let mut files: Vec<_> = std::fs::read_dir(dir).expect("carpeta").map(|e| e.expect("entrada").path()).collect();
    files.sort();
    let mut failed = Vec::new();
    for path in files.iter().filter(|p| p.extension().is_some_and(|e| e == "mp4")) {
        let name = path.file_stem().expect("nombre").to_string_lossy().into_owned();
        let data = std::fs::read(path).expect("vector");
        let Some(mut demux) = rsm_media::mp4::Demuxer::open(&data) else {
            println!("{name}: sin pista AAC");
            continue;
        };
        let rsm_media::mp4::Codec::Aac(asc) = &demux.track.codec else { continue };
        let config = match Config::parse(asc) {
            Ok(c) => c,
            Err(e) => {
                println!("{name}: {e:?}");
                continue;
            }
        };
        let mut dec = Decoder::new(config);
        let mut out: Vec<Vec<f32>> = Vec::new();
        let (mut noise, mut error) = (false, None);
        while let Some(range) = demux.next(&data) {
            if let Err(e) = dec.decode(&data[range]) {
                error = Some(e);
                break;
            }
            out.resize(dec.channels(), Vec::new());
            for (c, o) in out.iter_mut().enumerate() {
                o.extend_from_slice(dec.channel(c));
                noise |= dec.channels[c].ics.book.contains(&super::ics::NOISE_HCB);
            }
        }
        if let Some(e) = error {
            println!("{name}: {e:?} tras {} muestras", out.first().map_or(0, Vec::len));
            continue;
        }
        let Ok(reference) = std::fs::read(path.with_extension("s16")) else {
            println!("{name}: decodificado, sin referencia");
            continue;
        };
        let n = out.len();
        let reference: Vec<f32> = reference.as_chunks::<2>().0.iter().map(|b| f32::from(i16::from_le_bytes(*b))).collect();
        let frames = out[0].len().min(reference.len() / n);
        // Cada canal contra el de la referencia que mas se le parece (su orden puede ser otro).
        let worst = out
            .iter()
            .map(|channel| {
                (0..n)
                    .map(|r| {
                        (0..frames).map(|i| ((channel[i] * 32_768.0).round().clamp(-32_768.0, 32_767.0) - reference[i * n + r]).abs()).fold(0f32, f32::max)
                    })
                    .fold(f32::INFINITY, f32::min)
            })
            .fold(0f32, f32::max);
        let lengths = (out[0].len(), reference.len() / n);
        println!("{name}: {n} canales, {lengths:?} muestras, diferencia maxima {worst}{}", if noise { " (PNS)" } else { "" });
        if !noise && worst > 2.0 {
            failed.push(name);
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}
