//! La tabla de cadenas internadas. Solo guarda identificadores (el texto esta en la arena de
//! cadenas), con su resumen: 8 bytes por hueco, frente a los 32 de un mapa que repite la cadena.

use rsm_js_base::strings::View;
use rsm_js_base::value::SeedBuild;
use std::hash::BuildHasher;

/// Tamano minimo de la tabla.
const MIN: usize = 16;
/// Desde este tamano crece por cuartos, en bloques de este tamano, en vez de doblar.
const BLOCK: usize = 1024;

/// Direccionamiento abierto con sondeo lineal. Cada hueco lleva el resumen en la mitad alta y el
/// identificador mas uno en la baja (0: libre). El sitio de un resumen es su parte proporcional
/// del tamano, que asi puede ser cualquiera. Se llena hasta las tres cuartas partes.
#[derive(Default)]
pub(crate) struct Interns {
    slots: Vec<u64>,
    len: usize,
    seed: SeedBuild,
}

fn pack(hash: u32, id: u32) -> u64 {
    u64::from(hash) << 32 | u64::from(id + 1)
}

fn hash_of(slot: u64) -> u32 {
    (slot >> 32) as u32
}

fn id_of(slot: u64) -> u32 {
    slot as u32 - 1
}

/// Tamano de una tabla con `slots` huecos o mas.
fn round(slots: usize) -> usize {
    if slots <= BLOCK { slots.next_power_of_two().max(MIN) } else { slots.next_multiple_of(BLOCK) }
}

/// El sitio de `hash` en una tabla de `size` huecos.
fn home(hash: u32, size: usize) -> usize {
    ((u64::from(hash) * size as u64) >> 32) as usize
}

/// Cuantos huecos hay de `from` a `to`, dando la vuelta.
fn distance(from: usize, to: usize, size: usize) -> usize {
    if to >= from { to - from } else { to + size - from }
}

impl Interns {
    pub fn len(&self) -> usize {
        self.len
    }

    /// El resumen de un texto, con la semilla del proceso.
    pub fn hash(&self, text: View<'_>) -> u32 {
        let h = match text {
            View::L1(b) => self.seed.hash_one(b),
            View::U16(b) => self.seed.hash_one(b),
        };
        (h >> 32) as u32 ^ h as u32
    }

    /// El identificador con ese resumen que `same` reconoce como el texto buscado.
    pub fn find(&self, hash: u32, same: impl Fn(u32) -> bool) -> Option<u32> {
        if self.len == 0 {
            return None;
        }
        let size = self.slots.len();
        let mut i = home(hash, size);
        loop {
            let slot = self.slots[i];
            if slot == 0 {
                return None;
            }
            if hash_of(slot) == hash && same(id_of(slot)) {
                return Some(id_of(slot));
            }
            i = self.next(i);
        }
    }

    /// Apunta `id`, cuyo texto no estaba.
    pub fn insert(&mut self, hash: u32, id: u32) {
        let size = self.slots.len();
        if (self.len + 1) * 4 > size * 3 {
            self.resize(round((size + size / 4).max(size + 1)));
        }
        self.place(pack(hash, id));
        self.len += 1;
    }

    fn next(&self, i: usize) -> usize {
        if i + 1 == self.slots.len() { 0 } else { i + 1 }
    }

    fn place(&mut self, slot: u64) {
        let mut i = home(hash_of(slot), self.slots.len());
        while self.slots[i] != 0 {
            i = self.next(i);
        }
        self.slots[i] = slot;
    }

    fn resize(&mut self, size: usize) {
        let old = std::mem::replace(&mut self.slots, vec![0; size]);
        for slot in old.into_iter().filter(|s| *s != 0) {
            self.place(slot);
        }
    }

    /// Borra la entrada de `id`, si esta.
    pub fn remove(&mut self, hash: u32, id: u32) {
        if self.len != 0 {
            let wanted = pack(hash, id);
            let mut i = home(hash, self.slots.len());
            while self.slots[i] != 0 && self.slots[i] != wanted {
                i = self.next(i);
            }
            if self.slots[i] == wanted {
                self.remove_at(i);
            }
        }
    }

    /// Vacia el hueco `at` y acerca a su sitio a los que le seguian, para no dejar marcas.
    fn remove_at(&mut self, at: usize) {
        let size = self.slots.len();
        let (mut hole, mut i) = (at, at);
        loop {
            i = self.next(i);
            let slot = self.slots[i];
            if slot == 0 {
                break;
            }
            // Puede bajar al hueco si su sitio no queda entre el hueco y donde esta.
            let from = home(hash_of(slot), size);
            if distance(from, i, size) >= distance(hole, i, size) {
                self.slots[hole] = slot;
                hole = i;
            }
        }
        self.slots[hole] = 0;
        self.len -= 1;
    }

    /// Deja solo las entradas cuyo identificador cumple `keep`.
    pub fn retain(&mut self, keep: impl Fn(u32) -> bool) {
        for i in 0..self.slots.len() {
            // Al vaciar un hueco puede caer en el otra que tampoco se queda. Lo que se mueve desde
            // el principio de la tabla al final ya se miro y se queda.
            while self.slots[i] != 0 && !keep(id_of(self.slots[i])) {
                self.remove_at(i);
            }
        }
    }

    pub fn shrink_to_fit(&mut self) {
        let size = if self.len == 0 { 0 } else { round(self.len * 3 / 2) };
        if size + size / 8 < self.slots.len() {
            self.resize(size);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Contra un mapa: altas, bajas, podas y ajustes en cualquier orden, con resumenes que chocan
    /// (pocos valores distintos) para llenar racimos que dan la vuelta a la tabla.
    #[test]
    fn behaves_like_a_map_under_collisions() {
        let mut table = Interns::default();
        let mut model = BTreeMap::new();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for step in 0..60_000u32 {
            match next(100) {
                0..55 => {
                    // Resumenes cuyo sitio es el final de la tabla (racimos que dan la vuelta) y
                    // otros repartidos.
                    let hash = if next(2) == 0 { u32::MAX - next(40) as u32 } else { (next(64) as u32).wrapping_mul(0x0421_0841) };
                    table.insert(hash, step);
                    model.insert(step, hash);
                }
                55..90 => {
                    if let Some((&id, &hash)) = model.iter().nth(next(model.len().max(1) as u64) as usize) {
                        table.remove(hash, id);
                        model.remove(&id);
                    }
                }
                90..91 => {
                    let m = next(7) as u32 + 2;
                    table.retain(|id| id % m != 0);
                    model.retain(|id, _| id % m != 0);
                }
                91..93 => table.shrink_to_fit(),
                _ => {}
            }
            assert_eq!(table.len(), model.len(), "paso {step}");
            if step % 97 == 0 {
                for (&id, &hash) in &model {
                    assert_eq!(table.find(hash, |x| x == id), Some(id), "paso {step}");
                }
                assert_eq!(table.find(u32::MAX - 1, |_| false), None);
            }
        }
    }

    /// Un nombre de mas no puede costar otra vez la tabla: pasado el primer bloque crece como
    /// mucho por cuartos (redondeando a bloques).
    #[test]
    fn grows_by_blocks_not_by_doubling() {
        let mut table = Interns::default();
        let mut size = 0;
        for id in 0..100_000u32 {
            table.insert(id.wrapping_mul(0x9e37_79b9), id);
            let now = table.slots.len();
            if now != size && size >= BLOCK {
                assert!(now <= size + size / 4 + BLOCK, "{size} -> {now}");
                assert_eq!(now % BLOCK, 0);
            }
            size = now;
            assert!(table.len * 4 <= size * 3);
        }
        for id in (0..100_000u32).step_by(997) {
            assert_eq!(table.find(id.wrapping_mul(0x9e37_79b9), |x| x == id), Some(id));
        }
    }
}
