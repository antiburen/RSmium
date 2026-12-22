//! Pruebas de Opus: entradas hostiles siempre; conformidad con los vectores oficiales de RFC 8251
//! si se indica su carpeta en `RSM_OPUS_VECTORES` (nunca se guardan en el repositorio).

use super::*;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Paquetes de un `.bit` de opus_demo: longitud y estado final del codificador en big endian.
pub(super) fn read_bit_file(data: &[u8]) -> Vec<(Vec<u8>, u32)> {
    let mut out = Vec::new();
    let mut p = 0;
    while p + 8 <= data.len() {
        let len = u32::from_be_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
        let rng = u32::from_be_bytes([data[p + 4], data[p + 5], data[p + 6], data[p + 7]]);
        p += 8;
        if p + len > data.len() {
            break;
        }
        out.push((data[p..p + len].to_vec(), rng));
        p += len;
    }
    out
}

/// Medida de calidad de la herramienta de comparacion de RFC 6716 (100 = identico, menos de 0
/// falla), reescrita aqui. `reference` es estereo a 48 kHz; `test` tiene `channels` canales.
pub(super) fn quality(reference: &[i16], test: &[i16], channels: usize) -> f64 {
    const BANDS: [usize; 22] = [0, 2, 4, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 40, 48, 56, 68, 80, 96, 120, 156, 200];
    const NB: usize = 21;
    const NF: usize = 240;
    const WIN: usize = 480;
    const STEP: usize = 120;
    let nref = reference.len() / 2;
    let x: Vec<f32> = if channels == 1 {
        (0..nref).map(|i| 0.5 * (f32::from(reference[2 * i]) + f32::from(reference[2 * i + 1]))).collect()
    } else {
        reference.iter().map(|&v| f32::from(v)).collect()
    };
    let y: Vec<f32> = test.iter().map(|&v| f32::from(v)).collect();
    let len = (x.len() / channels).min(y.len() / channels);
    if len < WIN {
        return -100.0;
    }
    let nframes = (len - WIN + STEP) / STEP;
    let band_energy = |input: &[f32], out: Option<&mut Vec<f32>>, ps: &mut Vec<f32>| {
        let window: Vec<f32> = (0..WIN).map(|j| 0.5 - 0.5 * ((2.0 * std::f32::consts::PI / (WIN - 1) as f32) * j as f32).cos()).collect();
        let c: Vec<f32> = (0..WIN).map(|j| ((2.0 * std::f32::consts::PI / WIN as f32) * j as f32).cos()).collect();
        let s: Vec<f32> = (0..WIN).map(|j| ((2.0 * std::f32::consts::PI / WIN as f32) * j as f32).sin()).collect();
        let mut out = out;
        let mut xw = vec![0f32; channels * WIN];
        for xi in 0..nframes {
            for ci in 0..channels {
                for k in 0..WIN {
                    xw[ci * WIN + k] = window[k] * input[(xi * STEP + k) * channels + ci];
                }
            }
            let mut xj = 0;
            for bi in 0..NB {
                let mut p = [0f32; 2];
                while xj < BANDS[bi + 1] {
                    for ci in 0..channels {
                        let (mut re, mut im) = (0f32, 0f32);
                        let mut ti = 0;
                        for k in 0..WIN {
                            re += c[ti] * xw[ci * WIN + k];
                            im -= s[ti] * xw[ci * WIN + k];
                            ti += xj;
                            if ti >= WIN {
                                ti -= WIN;
                            }
                        }
                        let v = re * re + im * im + 100000.0;
                        ps[(xi * NF + xj) * channels + ci] = v;
                        p[ci] += v;
                    }
                    xj += 1;
                }
                if let Some(o) = out.as_deref_mut() {
                    for ci in 0..channels {
                        o[(xi * NB + bi) * channels + ci] = p[ci] / (BANDS[bi + 1] - BANDS[bi]) as f32;
                    }
                }
            }
        }
    };
    let mut xb = vec![0f32; nframes * NB * channels];
    let mut xs = vec![0f32; nframes * NF * channels];
    let mut ys = vec![0f32; nframes * NF * channels];
    band_energy(&x, Some(&mut xb), &mut xs);
    band_energy(&y, None, &mut ys);
    for xi in 0..nframes {
        for bi in 1..NB {
            for ci in 0..channels {
                xb[(xi * NB + bi) * channels + ci] += 0.1 * xb[(xi * NB + bi - 1) * channels + ci];
            }
        }
        for bi in (0..NB - 1).rev() {
            for ci in 0..channels {
                xb[(xi * NB + bi) * channels + ci] += 0.03 * xb[(xi * NB + bi + 1) * channels + ci];
            }
        }
        if xi > 0 {
            for bi in 0..NB {
                for ci in 0..channels {
                    xb[(xi * NB + bi) * channels + ci] += 0.5 * xb[((xi - 1) * NB + bi) * channels + ci];
                }
            }
        }
        if channels == 2 {
            for bi in 0..NB {
                let l = xb[(xi * NB + bi) * 2];
                let r = xb[(xi * NB + bi) * 2 + 1];
                xb[(xi * NB + bi) * 2] += 0.01 * r;
                xb[(xi * NB + bi) * 2 + 1] += 0.01 * l;
            }
        }
        for bi in 0..NB {
            for xj in BANDS[bi]..BANDS[bi + 1] {
                for ci in 0..channels {
                    let v = 0.1 * xb[(xi * NB + bi) * channels + ci];
                    xs[(xi * NF + xj) * channels + ci] += v;
                    ys[(xi * NF + xj) * channels + ci] += v;
                }
            }
        }
    }
    for xj in 0..BANDS[NB] {
        for ci in 0..channels {
            let mut xt = xs[xj * channels + ci];
            let mut yt = ys[xj * channels + ci];
            for xi in 1..nframes {
                let x2 = xs[(xi * NF + xj) * channels + ci];
                let y2 = ys[(xi * NF + xj) * channels + ci];
                xs[(xi * NF + xj) * channels + ci] += xt;
                ys[(xi * NF + xj) * channels + ci] += yt;
                xt = x2;
                yt = y2;
            }
        }
    }
    let mut err = 0f64;
    for xi in 0..nframes {
        let mut ef = 0f64;
        for bi in 0..NB {
            let mut eb = 0f64;
            for xj in BANDS[bi]..BANDS[bi + 1] {
                for ci in 0..channels {
                    let re = ys[(xi * NF + xj) * channels + ci] / xs[(xi * NF + xj) * channels + ci];
                    let mut im = re - re.ln() - 1.0;
                    if (79..=81).contains(&xj) {
                        im *= 0.1;
                    }
                    if xj == 80 {
                        im *= 0.1;
                    }
                    eb += f64::from(im);
                }
            }
            eb /= ((BANDS[bi + 1] - BANDS[bi]) * channels) as f64;
            ef += eb * eb;
        }
        ef /= NB as f64;
        ef *= ef;
        err += ef * ef;
    }
    let err = (err / nframes as f64).powf(1.0 / 16.0);
    100.0 * (1.0 - 0.5 * (1.0 + err).ln() / 1.13f64.ln())
}

fn to_i16(pcm: &[f32]) -> impl Iterator<Item = i16> + '_ {
    pcm.iter().map(|&v| (v * 32768.0).round().clamp(-32768.0, 32767.0) as i16)
}

/// Decodifica todos los paquetes y comprueba el estado final de cada uno.
fn decode_all(packets: &[(Vec<u8>, u32)], channels: usize, name: &str) -> Vec<i16> {
    let mut dec = OpusDecoder::new(channels);
    let mut pcm = vec![0f32; MAX_PACKET_SAMPLES * 2];
    let mut out = Vec::new();
    for (k, (p, rng)) in packets.iter().enumerate() {
        let n = dec.decode(p, &mut pcm).unwrap_or_else(|e| panic!("{name}: paquete {k}: {e:?}"));
        assert_eq!(dec.final_range(), *rng, "{name}: estado final distinto en el paquete {k} (de {})", packets.len());
        out.extend(to_i16(&pcm[..n * channels]));
    }
    out
}

#[test]
fn official_vectors() {
    let Ok(dir) = std::env::var("RSM_OPUS_VECTORES") else { return };
    let dir = std::path::PathBuf::from(dir);
    let mut failed = Vec::new();
    let mut passed = 0;
    for i in 1..=12 {
        let name = format!("testvector{i:02}");
        let Ok(bit) = std::fs::read(dir.join(format!("{name}.bit"))) else { continue };
        let packets = read_bit_file(&bit);
        let refs: Vec<Vec<i16>> = ["", "m"]
            .iter()
            .filter_map(|s| std::fs::read(dir.join(format!("{name}{s}.dec"))).ok())
            .map(|d| d.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]])).collect())
            .collect();
        for channels in [2usize, 1] {
            let out = decode_all(&packets, channels, &name);
            let q = refs.iter().map(|r| quality(r, &out, channels)).fold(f64::MIN, f64::max);
            println!("{name} ({channels} canales): {} paquetes, calidad {q:.1}", packets.len());
            if q < 0.0 {
                failed.push(format!("{name}/{channels}: {q:.1}"));
            } else {
                passed += 1;
            }
        }
    }
    // Cifra para `pruebas/minimos.txt` (la recoge `cargo x suites`): vector y canales que pasan.
    println!("SUITE codec-opus vectores {passed}");
    assert!(failed.is_empty(), "no pasan: {failed:?}");
}

/// Paquetes aleatorios y mutados de cada configuracion: ni panicos ni bucles.
#[test]
fn hostile_packets() {
    let mut rng = Rng(0x0BAD_5EED);
    let mut pcm = vec![0f32; MAX_PACKET_SAMPLES * 2];
    for channels in [1usize, 2] {
        let mut dec = OpusDecoder::new(channels);
        for i in 0..20000u32 {
            let len = (rng.next() % 300) as usize;
            let mut p: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            if let Some(b) = p.first_mut() {
                *b = ((i % 32) << 3) as u8 | (rng.next() as u8 & 7);
            }
            let _ = dec.decode(&p, &mut pcm);
            if i % 97 == 0 {
                let _ = dec.decode_lost(960, &mut pcm);
            }
            for v in &pcm {
                assert!(v.is_finite(), "muestra no finita");
            }
        }
    }
    let Ok(dir) = std::env::var("RSM_OPUS_VECTORES") else { return };
    let dir = std::path::PathBuf::from(dir);
    for i in 1..=12 {
        let Ok(bit) = std::fs::read(dir.join(format!("testvector{i:02}.bit"))) else { continue };
        let packets = read_bit_file(&bit);
        let mut dec = OpusDecoder::new(2);
        for (k, (p, _)) in packets.iter().enumerate() {
            let mut q = p.clone();
            if !q.is_empty() && k % 2 == 0 {
                let at = (rng.next() as usize) % q.len();
                q[at] ^= 1 << (rng.next() % 8);
                if k % 6 == 0 {
                    q.truncate((rng.next() as usize) % q.len().max(1) + 1);
                }
            }
            let _ = dec.decode(&q, &mut pcm);
            assert!(pcm.iter().all(|v| v.is_finite()), "muestra no finita");
        }
    }
}

#[test]
fn packet_parsing() {
    let mut frames = Vec::new();
    // Codigo 1 con longitud impar: invalido.
    assert!(parse_packet(&[0x01, 1, 2, 3], &mut frames).is_err());
    // Codigo 3 con relleno que no cabe.
    assert!(parse_packet(&[0x03, 0x41, 255, 255], &mut frames).is_err());
    // Codigo 2 bien formado.
    let t = parse_packet(&[0xFA, 2, 9, 9, 8], &mut frames).unwrap();
    assert_eq!(frames, vec![2..4, 4..5]);
    assert_eq!(t.frame_size, 960);
    assert!(parse_packet(&[], &mut frames).is_err());
}

/// Multiflujo (tramas autodelimitadas salvo la ultima): el tamano de la ultima trama de un
/// flujo cuenta los bytes de su propio tamano. Antes, un paquete de 10 bytes leia hasta el 11 y
/// el proceso de medios caia (hallado en revision).
#[test]
fn self_delimited_sizes_stay_inside_the_packet() {
    let head = Head::parse(&[b"OpusHead".as_slice(), &[1, 2, 0, 0, 0x80, 0xBB, 0, 0, 0, 0, 1, 2, 0, 0, 1]].concat()).unwrap();
    let mut dec = MultiDecoder::new(head);
    let mut pcm = vec![0f32; MAX_PACKET_SAMPLES * 2];
    assert!(dec.decode(&[0xFA, 0x01, 0x07, 0, 0, 0, 0, 0, 0, 0], &mut pcm).is_err());
    let mut frames = Vec::new();
    // Codigo 2: 1 + 1 (s0) + 1 (tamano autodelimitado) + 1 + 7 no caben en 10.
    assert!(parse_packet_ext(&[0xFA, 0x01, 0x07, 0, 0, 0, 0, 0, 0, 0], &mut frames, true).is_err());
    let used = parse_packet_ext(&[0xFA, 0x01, 0x06, 0, 0, 0, 0, 0, 0, 0], &mut frames, true).unwrap().1;
    assert_eq!((frames.clone(), used), (vec![3..4, 4..10], 10), "justo cabe");
    // Codigo 0 y codigo 3 VBR, igual.
    assert!(parse_packet_ext(&[0xF8, 0x04, 0, 0, 0], &mut frames, true).is_err());
    assert_eq!(parse_packet_ext(&[0xF8, 0x03, 0, 0, 0], &mut frames, true).unwrap().1, 5);
    assert!(parse_packet_ext(&[0xFB, 0x82, 0x01, 0x04, 0, 0, 0, 0], &mut frames, true).is_err());
    assert_eq!(parse_packet_ext(&[0xFB, 0x82, 0x01, 0x03, 0, 0, 0, 0], &mut frames, true).unwrap().1, 8);
    for v in 0..=255u8 {
        for len in 2..16 {
            let p: Vec<u8> = (0..len).map(|i| if i == 0 { 0xF8 | (v & 3) } else { v.wrapping_mul(i as u8 + 7) }).collect();
            if let Ok((_, used)) = parse_packet_ext(&p, &mut frames, true) {
                assert!(used <= p.len() && frames.iter().all(|r| r.end <= p.len()), "{p:?}");
            }
        }
    }
}

/// Diagnostico (no es una prueba normal): primer paquete que se aparta de la referencia.
#[test]
#[ignore]
fn diagnose_vectors() {
    let Ok(dir) = std::env::var("RSM_OPUS_VECTORES") else { return };
    let dir = std::path::PathBuf::from(dir);
    for i in 1..=12 {
        let name = format!("testvector{i:02}");
        let Ok(bit) = std::fs::read(dir.join(format!("{name}.bit"))) else { continue };
        let packets = read_bit_file(&bit);
        let reference: Vec<i16> =
            std::fs::read(dir.join(format!("{name}.dec"))).unwrap().as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        let mut dec = OpusDecoder::new(2);
        let mut pcm = vec![0f32; MAX_PACKET_SAMPLES * 2];
        let mut pos = 0usize;
        let mut hist = std::collections::BTreeMap::new();
        let mut reported = 0;
        for (k, (p, _)) in packets.iter().enumerate() {
            let n = dec.decode(p, &mut pcm).unwrap();
            let toc = if p.is_empty() { None } else { Some(parse_toc(p[0])) };
            if let Some(t) = toc {
                *hist.entry(format!("{:?}/{:?}/{}/{}", t.mode, t.bandwidth, t.frame_size, t.stereo)).or_insert(0) += 1;
            }
            let (mut e, mut d) = (1f64, 1f64);
            for (j, v) in to_i16(&pcm[..n * 2]).enumerate() {
                let r = f64::from(*reference.get(pos + j).unwrap_or(&0));
                e += r * r;
                d += (r - f64::from(v)).powi(2);
            }
            pos += n * 2;
            let snr = 10.0 * (e / d).log10();
            if snr < 20.0 && e > 1e6 && reported < 3 {
                println!("{name}: paquete {k} {:?} snr {snr:.1} dB", toc.map(|t| (t.mode, t.bandwidth, t.frame_size, t.stereo)));
                reported += 1;
            }
        }
        println!("{name}: {hist:?}");
    }
}

#[test]
#[ignore]
fn diagnose_scale() {
    let Ok(dir) = std::env::var("RSM_OPUS_VECTORES") else { return };
    let dir = std::path::PathBuf::from(dir);
    let bit = std::fs::read(dir.join("testvector11.bit")).unwrap();
    let packets = read_bit_file(&bit);
    let reference: Vec<i16> =
        std::fs::read(dir.join("testvector11.dec")).unwrap().as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    let mut dec = OpusDecoder::new(2);
    let mut pcm = vec![0f32; MAX_PACKET_SAMPLES * 2];
    let mut pos = 0;
    for (k, (p, _)) in packets.iter().enumerate().take(4) {
        let n = dec.decode(p, &mut pcm).unwrap();
        let ours: Vec<i16> = to_i16(&pcm[..n * 2]).collect();
        let r = &reference[pos..pos + n * 2];
        let ma = ours.iter().map(|v| v.unsigned_abs()).max().unwrap();
        let mb = r.iter().map(|v| v.unsigned_abs()).max().unwrap();
        let corr: f64 = ours.iter().zip(r).map(|(a, b)| f64::from(*a) * f64::from(*b)).sum();
        println!("paquete {k}: max nuestro {ma} referencia {mb} correlacion {corr:.3e} primeros {:?} / {:?}", &ours[400..408], &r[400..408]);
        pos += n * 2;
    }
}
