//! Generador de flujos Vorbis validos con contenido al azar (solo pruebas): cabeceras con libros,
//! suelos (0 y 1), residuos (0, 1 y 2), acoplamientos, submapas y modos al azar dentro de lo que
//! admite la especificacion, y paquetes de audio que siguen esa configuracion. Sirve para comparar
//! con otro decodificador caminos que libvorbis no usa (suelo 0, residuo 0, libros de tipo 2,
//! varios submapas).
// Los campos se escriben en el orden de la especificacion: los indices son mas claros que
// iteradores encadenados.
#![allow(clippy::needless_range_loop)]
use super::bits::ilog;

pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
    pub(crate) fn below(&mut self, n: u32) -> u32 {
        self.next() % n.max(1)
    }
    fn range(&mut self, lo: u32, hi: u32) -> u32 {
        lo + self.below(hi - lo + 1)
    }
    pub(crate) fn chance(&mut self, k: u32) -> bool {
        self.below(k) == 0
    }
}

/// Bits del menos significativo al mas.
#[derive(Default)]
pub(crate) struct W {
    pub(crate) out: Vec<u8>,
    bit: usize,
}

impl W {
    pub(crate) fn put(&mut self, v: u64, n: u32) {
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

struct Book {
    dims: usize,
    /// Longitud de cada entrada (0: sin usar) y su palabra (del primer bit al ultimo).
    lens: Vec<u32>,
    codes: Vec<u32>,
    used: Vec<usize>,
}

impl Book {
    fn write_entry(&self, w: &mut W, e: usize) {
        if self.used.len() == 1 {
            // Un libro de una entrada consume un bit.
            w.put(0, 1);
            return;
        }
        let (c, l) = (self.codes[e], self.lens[e]);
        for i in (0..l).rev() {
            w.put(u64::from((c >> i) & 1), 1);
        }
    }
    fn random_entry(&self, r: &mut Rng) -> usize {
        self.used[r.below(self.used.len() as u32) as usize]
    }
}

/// Longitudes de un arbol completo de `leaves` hojas al azar.
fn tree(r: &mut Rng, leaves: usize) -> Vec<u32> {
    let mut l = vec![0u32];
    while l.len() < leaves {
        let i = r.below(l.len() as u32) as usize;
        if l[i] >= 20 {
            continue;
        }
        l[i] += 1;
        let d = l[i];
        l.insert(i + 1, d);
    }
    if leaves == 1 {
        // Como Chrome, una entrada sola solo con longitud 1.
        l[0] = 1;
    }
    l
}

/// Palabras de la seccion 3.2.1 (`None` si el orden no admite el arbol).
fn assign(lens: &[u32]) -> Option<Vec<u32>> {
    let mut avail = [0u64; 33];
    let mut codes = vec![0u32; lens.len()];
    let mut first = true;
    for (e, &len) in lens.iter().enumerate() {
        if len == 0 {
            continue;
        }
        if first {
            first = false;
            for i in 1..=len as usize {
                avail[i] = 1u64 << (32 - i);
            }
            codes[e] = 0;
            continue;
        }
        let mut z = len as usize;
        while z > 0 && avail[z] == 0 {
            z -= 1;
        }
        if z == 0 {
            return None;
        }
        let res = avail[z];
        avail[z] = 0;
        for y in (z + 1..=len as usize).rev() {
            avail[y] = res + (1u64 << (32 - y));
        }
        codes[e] = (res >> (32 - len)) as u32;
    }
    Some(codes)
}

/// Escribe un libro al azar de `entries` entradas usadas (o todas, `full`) y lo devuelve.
fn book(r: &mut Rng, w: &mut W, dims: usize, used_count: usize, vq: bool, full: bool) -> Book {
    let lens_used = loop {
        let mut l = tree(r, used_count);
        // Otro orden de las hojas (el algoritmo de la norma no admite todos).
        if !full && r.chance(2) {
            for i in (1..l.len()).rev() {
                let j = r.below(i as u32 + 1) as usize;
                l.swap(i, j);
            }
        }
        if assign(&l).is_some() {
            break l;
        }
    };
    let ordered = !full && used_count > 1 && r.chance(4);
    let sparse = !full && !ordered && r.chance(3);
    let mut lens = Vec::new();
    if ordered {
        lens = lens_used.clone();
        lens.sort();
    } else {
        for &l in &lens_used {
            while sparse && r.chance(3) {
                lens.push(0);
            }
            lens.push(l);
        }
    }
    let codes = assign(&lens).unwrap();
    let entries = lens.len();
    w.put(0x56_4342, 24);
    w.put(dims as u64, 16);
    w.put(entries as u64, 24);
    w.put(u64::from(ordered), 1);
    if ordered {
        let mut cur = 0usize;
        let mut len = lens[0];
        w.put(u64::from(len - 1), 5);
        while cur < entries {
            let number = lens[cur..].iter().take_while(|&&l| l == len).count();
            w.put(number as u64, ilog((entries - cur) as u32));
            cur += number;
            len += 1;
        }
    } else {
        w.put(u64::from(sparse), 1);
        for &l in &lens {
            if sparse {
                w.put(u64::from(l > 0), 1);
                if l > 0 {
                    w.put(u64::from(l - 1), 5);
                }
            } else {
                w.put(u64::from(l - 1), 5);
            }
        }
    }
    if vq {
        let kind = r.range(1, 2);
        w.put(u64::from(kind), 4);
        // Minimo entre -1,5 y 0 y paso pequeno: valores moderados.
        let float = |w: &mut W, neg: bool, m: u32, e: u32| w.put(u64::from(u32::from(neg) << 31 | e << 21 | m), 32);
        float(w, r.chance(2), r.range(1 << 19, 3 << 19), 768);
        float(w, false, r.range(1 << 19, 1 << 20), 762);
        let bits = r.range(1, 6);
        w.put(u64::from(bits - 1), 4);
        w.put(u64::from(r.chance(3)), 1);
        let values = if kind == 1 { super::codebook::lookup1_values(entries, dims) } else { entries * dims };
        for _ in 0..values {
            w.put(u64::from(r.below(1 << bits)), bits);
        }
    } else {
        w.put(0, 4);
    }
    let used: Vec<usize> = (0..entries).filter(|&e| lens[e] > 0).collect();
    Book { dims, lens, codes, used }
}

struct Floor1 {
    partitions: Vec<usize>,
    /// Dimensiones, bits de subclase, libro maestro y libros de subclase.
    classes: Vec<(usize, u32, usize, [i32; 8])>,
    multiplier: u32,
}

enum Floor {
    Zero { amplitude_bits: u32, books: Vec<usize>, order: usize },
    One(Floor1),
}

struct Residue {
    kind: u32,
    begin: usize,
    end: usize,
    psize: usize,
    classes: usize,
    classbook: usize,
    books: Vec<[i32; 8]>,
}

struct Mapping {
    submaps: Vec<(usize, usize)>,
    mux: Vec<usize>,
    coupling: Vec<(usize, usize)>,
}

/// Un flujo: las tres cabeceras y los paquetes de audio, con las muestras que da cada uno.
pub(crate) struct Stream {
    pub(crate) headers: [Vec<u8>; 3],
    pub(crate) packets: Vec<Vec<u8>>,
    pub(crate) channels: usize,
    pub(crate) rate: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Opts {
    pub(crate) channels: usize,
    pub(crate) floor0: bool,
    pub(crate) floor1: bool,
    /// Tipos de residuo que se pueden usar (bits 0, 1, 2).
    pub(crate) residues: u32,
    /// Paquetes cortados al azar.
    pub(crate) cut: bool,
}

pub(crate) fn stream(r: &mut Rng, o: Opts, packets: usize) -> Stream {
    let ch = o.channels;
    let rate = [8000, 22050, 44100, 48000][r.below(4) as usize];
    let b0 = r.range(6, 9);
    let b1 = r.range(b0, 11);
    let mut id = W::default();
    for &b in b"\x01vorbis" {
        id.put(u64::from(b), 8);
    }
    id.put(0, 32);
    id.put(ch as u64, 8);
    id.put(u64::from(rate), 32);
    id.put(0, 32);
    id.put(128_000, 32);
    id.put(0, 32);
    id.put(u64::from(b0), 4);
    id.put(u64::from(b1), 4);
    id.put(1, 1);
    let mut comment = W::default();
    for &b in b"\x03vorbis\x00\x00\x00\x00\x00\x00\x00\x00\x01" {
        comment.put(u64::from(b), 8);
    }
    let mut w = W::default();
    for &b in b"\x05vorbis" {
        w.put(u64::from(b), 8);
    }
    // Libros: escalares para clases y suelo 1, vectoriales para residuos y suelo 0.
    let mut books = Vec::new();
    let mut bw = W::default();
    let scalar_count = r.range(2, 4) as usize;
    for _ in 0..scalar_count {
        let n = if r.chance(8) { 1 } else { r.range(2, 40) as usize };
        books.push(book(r, &mut bw, 1, n, false, false));
    }
    let vq_count = r.range(2, 5) as usize;
    for _ in 0..vq_count {
        let dims = r.range(1, 4) as usize;
        let n = r.range(2, 30) as usize;
        books.push(book(r, &mut bw, dims, n, true, false));
    }
    // Los suelos y residuos se generan antes de escribir la lista de libros (los residuos anaden
    // sus libros de clases): van a otros escritores.
    let mut fw = W::default();
    let n_floors = r.range(1, 3) as usize;
    let mut floors = Vec::new();
    for _ in 0..n_floors {
        let zero = o.floor0 && (!o.floor1 || r.chance(2));
        if zero {
            fw.put(0, 16);
            let order = r.range(1, 16) as usize;
            fw.put(order as u64, 8);
            fw.put(u64::from(rate), 16);
            fw.put(u64::from(r.range(64, 256)), 16);
            let amplitude_bits = r.range(4, 8);
            fw.put(u64::from(amplitude_bits), 6);
            fw.put(u64::from(r.range(10, 40)), 8);
            let nb = r.range(1, 3) as usize;
            fw.put(nb as u64 - 1, 4);
            let list: Vec<usize> = (0..nb).map(|_| scalar_count + r.below(vq_count as u32) as usize).collect();
            for &b in &list {
                fw.put(b as u64, 8);
            }
            floors.push(Floor::Zero { amplitude_bits, books: list, order });
        } else {
            fw.put(1, 16);
            let nparts = r.range(0, 6) as usize;
            let nclasses = r.range(1, 3) as usize;
            let partitions: Vec<usize> = (0..nparts).map(|_| r.below(nclasses as u32) as usize).collect();
            fw.put(nparts as u64, 5);
            for &p in &partitions {
                fw.put(p as u64, 4);
            }
            let max_class = partitions.iter().copied().max().map_or(0, |m| m + 1);
            let mut classes = Vec::new();
            for _ in 0..max_class {
                let dims = r.range(1, 4) as usize;
                let sub = r.range(0, 2);
                fw.put(dims as u64 - 1, 3);
                fw.put(u64::from(sub), 2);
                let master = if sub > 0 {
                    let m = r.below(scalar_count as u32) as usize;
                    fw.put(m as u64, 8);
                    m
                } else {
                    0
                };
                let mut sb = [-1i32; 8];
                for j in 0..1usize << sub {
                    let b = if r.chance(4) { -1 } else { r.below(scalar_count as u32) as i32 };
                    fw.put((b + 1) as u64, 8);
                    sb[j] = b;
                }
                classes.push((dims, sub, master, sb));
            }
            let multiplier = r.range(1, 4);
            fw.put(u64::from(multiplier - 1), 2);
            // Al menos 128 X posibles: caben de sobra los 24 puntos como mucho.
            let range_bits = r.range(7, 10);
            fw.put(u64::from(range_bits), 4);
            let mut xs = vec![0u32, 1 << range_bits];
            for &p in &partitions {
                for _ in 0..classes[p].0 {
                    let x = loop {
                        let x = r.below(1 << range_bits);
                        if !xs.contains(&x) {
                            break x;
                        }
                    };
                    xs.push(x);
                    fw.put(u64::from(x), range_bits);
                }
            }
            floors.push(Floor::One(Floor1 { partitions, classes, multiplier }));
        }
    }
    // Residuos, cada uno con su libro de clases completo (todas las combinaciones existen).
    let n_res = r.range(1, 3) as usize;
    let mut residues = Vec::new();
    let mut rw = W::default();
    let mut class_books = Vec::new();
    let mut class_writer = W::default();
    for _ in 0..n_res {
        let kinds: Vec<u32> = (0..3).filter(|k| o.residues & (1 << k) != 0).collect();
        let kind = kinds[r.below(kinds.len() as u32) as usize];
        let classes = r.range(1, 4) as usize;
        let per_word = r.range(1, 2) as usize;
        let entries = classes.pow(per_word as u32);
        let classbook = books.len() + class_books.len();
        class_books.push(book(r, &mut class_writer, per_word, entries, false, true));
        let half = 1usize << (b1 - 1);
        let psize = r.range(2, 48) as usize;
        let begin = r.below(half as u32 / 4) as usize;
        let end = begin + r.below(half as u32 * 2) as usize;
        rw.put(u64::from(kind), 16);
        rw.put(begin as u64, 24);
        rw.put(end as u64, 24);
        rw.put(psize as u64 - 1, 24);
        rw.put(classes as u64 - 1, 6);
        rw.put(classbook as u64, 8);
        let mut list = Vec::new();
        for _ in 0..classes {
            let mut cascade = 0u32;
            for p in 0..8 {
                if r.chance(if p < 3 { 2 } else { 6 }) {
                    cascade |= 1 << p;
                }
            }
            rw.put(u64::from(cascade & 7), 3);
            let high = cascade >> 3;
            rw.put(u64::from(high != 0), 1);
            if high != 0 {
                rw.put(u64::from(high), 5);
            }
            list.push(cascade);
        }
        let mut b = Vec::new();
        for c in list {
            let mut slots = [-1i32; 8];
            for p in 0..8 {
                if c & (1 << p) != 0 {
                    let n = scalar_count + r.below(vq_count as u32) as usize;
                    rw.put(n as u64, 8);
                    slots[p] = n as i32;
                }
            }
            b.push(slots);
        }
        residues.push(Residue { kind, begin, end, psize, classes, classbook, books: b });
    }
    // Ya se sabe cuantos libros hay: se escribe todo.
    let total_books = books.len() + class_books.len();
    books.extend(class_books);
    w.put(total_books as u64 - 1, 8);
    append(&mut w, &bw);
    append(&mut w, &class_writer);
    w.put(0, 6);
    w.put(0, 16);
    w.put(n_floors as u64 - 1, 6);
    append(&mut w, &fw);
    w.put(n_res as u64 - 1, 6);
    append(&mut w, &rw);
    // Mapeos.
    let n_maps = r.range(1, 2) as usize;
    w.put(n_maps as u64 - 1, 6);
    let mut mappings = Vec::new();
    for _ in 0..n_maps {
        w.put(0, 16);
        let submaps = if ch > 1 && r.chance(2) { r.range(2, ch.min(3) as u32) as usize } else { 1 };
        w.put(u64::from(submaps > 1), 1);
        if submaps > 1 {
            w.put(submaps as u64 - 1, 4);
        }
        let mut coupling = Vec::new();
        if ch > 1 && !r.chance(3) {
            let steps = r.range(1, 3) as usize;
            w.put(1, 1);
            w.put(steps as u64 - 1, 8);
            for _ in 0..steps {
                let m = r.below(ch as u32) as usize;
                let a = (m + 1 + r.below(ch as u32 - 1) as usize) % ch;
                w.put(m as u64, ilog(ch as u32 - 1));
                w.put(a as u64, ilog(ch as u32 - 1));
                coupling.push((m, a));
            }
        } else {
            w.put(0, 1);
        }
        w.put(0, 2);
        let mux: Vec<usize> = (0..ch).map(|_| r.below(submaps as u32) as usize).collect();
        if submaps > 1 {
            for &m in &mux {
                w.put(m as u64, 4);
            }
        }
        let mut list = Vec::new();
        for _ in 0..submaps {
            w.put(0, 8);
            let (f, res) = (r.below(n_floors as u32) as usize, r.below(n_res as u32) as usize);
            w.put(f as u64, 8);
            w.put(res as u64, 8);
            list.push((f, res));
        }
        mappings.push(Mapping { submaps: list, mux, coupling });
    }
    let n_modes = r.range(2, 4) as usize;
    w.put(n_modes as u64 - 1, 6);
    let mut modes = Vec::new();
    for i in 0..n_modes {
        let long = if i < 2 { i == 1 } else { r.chance(2) };
        let mapping = r.below(n_maps as u32) as usize;
        w.put(u64::from(long), 1);
        w.put(0, 16);
        w.put(0, 16);
        w.put(mapping as u64, 8);
        modes.push((long, mapping));
    }
    w.put(1, 1);
    // Paquetes.
    let blocks = [1usize << b0, 1usize << b1];
    let mut out = Vec::new();
    let mut prev_long = false;
    let mut modes_seq: Vec<usize> = (0..packets).map(|_| r.below(n_modes as u32) as usize).collect();
    modes_seq.push(0);
    for p in 0..packets {
        let mode = modes_seq[p];
        let (long, mi) = modes[mode];
        let next_long = modes[modes_seq[p + 1]].0;
        let mut pw = W::default();
        pw.put(0, 1);
        pw.put(mode as u64, ilog(n_modes as u32 - 1));
        if long {
            pw.put(u64::from(prev_long), 1);
            pw.put(u64::from(next_long), 1);
        }
        prev_long = long;
        let n = blocks[usize::from(long)];
        let map = &mappings[mi];
        let mut used = vec![false; ch];
        for c in 0..ch {
            match &floors[map.submaps[map.mux[c]].0] {
                Floor::Zero { amplitude_bits, books: fb, order } => {
                    if r.chance(5) {
                        pw.put(0, *amplitude_bits);
                        continue;
                    }
                    used[c] = true;
                    pw.put(u64::from(r.range(1, (1 << amplitude_bits) - 1)), *amplitude_bits);
                    let bn = r.below(fb.len() as u32) as usize;
                    pw.put(bn as u64, ilog(fb.len() as u32));
                    let b = &books[fb[bn]];
                    let mut filled = 0;
                    while filled < *order {
                        b.write_entry(&mut pw, b.random_entry(r));
                        filled += b.dims;
                    }
                }
                Floor::One(f) => {
                    if r.chance(5) {
                        pw.put(0, 1);
                        continue;
                    }
                    used[c] = true;
                    pw.put(1, 1);
                    let range = [256u32, 128, 86, 64][f.multiplier as usize - 1];
                    pw.put(u64::from(r.below(range)), ilog(range - 1));
                    pw.put(u64::from(r.below(range)), ilog(range - 1));
                    for &part in &f.partitions {
                        let (dims, sub, master, sb) = f.classes[part];
                        let mut cval = 0usize;
                        if sub > 0 {
                            let e = books[master].random_entry(r);
                            books[master].write_entry(&mut pw, e);
                            cval = e;
                        }
                        for _ in 0..dims {
                            let b = sb[cval & ((1 << sub) - 1)];
                            cval >>= sub;
                            if b >= 0 {
                                let book = &books[b as usize];
                                book.write_entry(&mut pw, book.random_entry(r));
                            }
                        }
                    }
                }
            }
        }
        for &(m, a) in &map.coupling {
            if used[m] || used[a] {
                used[m] = true;
                used[a] = true;
            }
        }
        for (i, &(_, ri)) in map.submaps.iter().enumerate() {
            let members: Vec<usize> = (0..ch).filter(|&c| map.mux[c] == i).collect();
            if members.is_empty() {
                continue;
            }
            let res = &residues[ri];
            let mut dnd: Vec<bool> = members.iter().map(|&c| !used[c]).collect();
            let mut size = n / 2;
            if res.kind == 2 {
                if dnd.iter().all(|&d| d) {
                    continue;
                }
                size *= members.len();
                dnd = vec![false];
            }
            let begin = res.begin.min(size);
            let end = res.end.min(size);
            if end <= begin {
                continue;
            }
            let parts = (end - begin) / res.psize;
            if parts == 0 {
                continue;
            }
            let cb = &books[res.classbook];
            let per_word = cb.dims;
            let mut classes = vec![0usize; dnd.len() * parts];
            for pass in 0..8 {
                let mut pc = 0;
                while pc < parts {
                    if pass == 0 {
                        for j in 0..dnd.len() {
                            if dnd[j] {
                                continue;
                            }
                            // Clases de las siguientes particiones: la entrada que las da.
                            let mut entry = 0usize;
                            for i in 0..per_word {
                                let c = r.below(res.classes as u32) as usize;
                                entry = entry * res.classes + c;
                                if pc + i < parts {
                                    classes[j * parts + pc + i] = c;
                                }
                            }
                            cb.write_entry(&mut pw, entry);
                        }
                    }
                    for _ in 0..per_word {
                        if pc >= parts {
                            break;
                        }
                        for j in 0..dnd.len() {
                            if dnd[j] {
                                continue;
                            }
                            let b = res.books[classes[j * parts + pc]][pass];
                            if b < 0 {
                                continue;
                            }
                            let book = &books[b as usize];
                            let count = res.psize / book.dims;
                            for _ in 0..count {
                                book.write_entry(&mut pw, book.random_entry(r));
                            }
                        }
                        pc += 1;
                    }
                }
            }
        }
        let mut data = pw.out;
        if o.cut && r.chance(4) {
            let keep = r.below(data.len() as u32 + 1) as usize;
            data.truncate(keep);
        }
        out.push(data);
    }
    Stream { headers: [id.out, comment.out, w.out], packets: out, channels: ch, rate }
}

fn append(w: &mut W, o: &W) {
    for i in 0..o.bit {
        w.put(u64::from((o.out[i / 8] >> (i % 8)) & 1), 1);
    }
}
