//! HEVC (H.265) para decodificacion por hardware: todo lo que un decodificador DXVA necesita que
//! haga el anfitrion, en Rust seguro y sin nada del sistema.
//!
//! El hardware reconstruye los pixeles; aqui se analizan los conjuntos de parametros y las
//! cabeceras de corte ([`ps`]), se calcula el orden de las imagenes (POC), los conjuntos de
//! referencias y el bufer de imagenes decodificadas (DPB), y se decide en que superficie va
//! cada imagen y cuando se entrega en orden de presentacion. [`Decoder::feed`] devuelve una lista
//! de [`Event`] que el proceso de GPU ejecuta en orden: reconfigurar, decodificar (con las
//! estructuras de [`dxva`] ya escritas) o entregar una superficie.
//!
//! Entrada hostil: todo esta acotado; una entrada que no se entiende se salta (esa imagen) o da
//! un error, nunca un panico ni una reserva sin limite.

pub mod bits;
pub mod dxva;
pub mod ps;

use bits::{Nal, rbsp, split_annexb};
use ps::{Pps, SLICE_I, SliceHeader, Sps, parse_pps, parse_slice_header, parse_sps};
use std::sync::Arc;

/// Unidades NAL por unidad de acceso que se miran.
pub const MAX_NALS: usize = 600;
/// Bytes de RBSP que se leen de un conjunto de parametros y de una cabecera de corte.
const MAX_PS_RBSP: usize = 64 << 10;
const MAX_HEADER_RBSP: usize = 4 << 10;
/// Superficies como mucho (DPB de 16 mas la actual y margen).
pub const MAX_SURFACES: u8 = 20;

/// Color de la imagen segun la VUI de su SPS (`video_signal_type`): coeficientes de la matriz
/// (H.273) y rango.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VuiColor {
    /// `matrix_coeffs` si la VUI lo da.
    pub matrix_coeffs: Option<u8>,
    /// `video_full_range_flag`: 0..255 en vez de 16..235.
    pub full_range: bool,
}

impl VuiColor {
    /// Matriz de YUV a RGB que componer (0 BT.601, 1 BT.709, 2 BT.2020, como
    /// `rsm_protocol::gpu::FromGpu::VideoFrame`) para una imagen de `height` lineas visibles. Sin
    /// matriz, o con una que no se compone (GBR, YCgCo...), la de siempre: BT.709 en alta
    /// definicion y BT.601 si no (como Chrome).
    pub fn matrix(&self, height: u32) -> u8 {
        match self.matrix_coeffs {
            // BT.709 y SMPTE 240M (casi la misma).
            Some(1 | 7) => 1,
            // BT.470 BG, SMPTE 170M y FCC (casi la misma).
            Some(4..=6) => 0,
            // BT.2020 sin y con luminancia constante (esta, aproximada).
            Some(9 | 10) => 2,
            _ if height >= 720 => 1,
            _ => 0,
        }
    }
}

/// Lo que el decodificador de hardware tiene que hacer, en este orden.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// (Re)crear el decodificador: tamano codificado, 10 bits y numero de superficies. Las
    /// superficies anteriores dejan de valer.
    Configure {
        width: u32,
        height: u32,
        ten_bit: bool,
        surfaces: u8,
    },
    Decode(Job),
    /// Entregar la superficie `slot` (ya decodificada) con su tiempo; zona visible y color
    /// incluidos.
    Output {
        slot: u8,
        time: i64,
        duration: i64,
        crop: (u32, u32, u32, u32),
        color: VuiColor,
    },
}

/// Una imagen para el hardware.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub slot: u8,
    pub pic_params: Vec<u8>,
    pub qmatrix: Option<Vec<u8>>,
    pub bitstream: Vec<u8>,
    pub slices: Vec<u8>,
}

/// Por que no se puede decodificar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Perfil, formato de croma o profundidad que el hardware no hace por esta via.
    Unsupported(&'static str),
}

#[derive(Clone, Copy, Debug)]
struct Pic {
    slot: u8,
    poc: i32,
    is_ref: bool,
    long_term: bool,
    output: bool,
    time: i64,
    duration: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Config {
    width: u32,
    height: u32,
    ten_bit: bool,
    surfaces: u8,
}

/// Estado del decodificador.
pub struct Decoder {
    sps: Vec<Option<Arc<Sps>>>,
    pps: Vec<Option<Arc<Pps>>>,
    config: Option<Config>,
    crop: (u32, u32, u32, u32),
    color: VuiColor,
    dpb: Vec<Pic>,
    /// La siguiente IRAP empieza el flujo (inicio, tras un salto o un fin de secuencia).
    first: bool,
    /// Tras un salto, hasta la primera IRAP no se decodifica nada.
    need_irap: bool,
    /// Las RASL de la IRAP actual no se pueden decodificar.
    skip_rasl: bool,
    prev_tid0_poc: i32,
    feedback: u32,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Imagen en curso: sus cortes.
struct Building<'a> {
    nal_type: u8,
    tid: u8,
    first: SliceHeader,
    intra: bool,
    slices: Vec<&'a [u8]>,
}

impl Decoder {
    pub fn new() -> Self {
        Decoder {
            sps: vec![None; 16],
            pps: vec![None; 64],
            config: None,
            crop: (0, 0, 0, 0),
            color: VuiColor::default(),
            dpb: Vec::new(),
            first: true,
            need_irap: true,
            skip_rasl: false,
            prev_tid0_poc: 0,
            feedback: 0,
        }
    }

    /// Superficies que hace falta reservar ahora (0 si aun no se sabe).
    pub fn surfaces(&self) -> u8 {
        self.config.map_or(0, |c| c.surfaces)
    }

    /// Una unidad de acceso (codigos de inicio, como la entrega el demultiplexador) con el tiempo
    /// de su muestra.
    pub fn feed(&mut self, au: &[u8], time: i64, duration: i64) -> Result<Vec<Event>, Error> {
        let mut out = Vec::new();
        let mut cur: Option<Building> = None;
        for nal in split_annexb(au, MAX_NALS) {
            if nal.layer != 0 {
                continue;
            }
            match nal.kind {
                33 => {
                    if let Some(s) = parse_sps(&rbsp(nal.data, MAX_PS_RBSP)) {
                        let id = usize::from(s.id);
                        self.sps[id] = Some(Arc::new(s));
                    }
                }
                34 => {
                    if let Some(p) = parse_pps(&rbsp(nal.data, MAX_PS_RBSP)) {
                        let id = usize::from(p.id);
                        self.pps[id] = Some(Arc::new(p));
                    }
                }
                36 => {
                    // Fin de secuencia: la siguiente IRAP vuelve a empezar.
                    if let Some(b) = cur.take() {
                        self.picture(b, time, duration, &mut out)?;
                    }
                    self.first = true;
                }
                0..=9 | 16..=21 => self.slice(nal, &mut cur, time, duration, &mut out)?,
                _ => {}
            }
        }
        if let Some(b) = cur.take() {
            self.picture(b, time, duration, &mut out)?;
        }
        Ok(out)
    }

    fn ps(&self, pps_id: u8) -> Option<(Arc<Sps>, Arc<Pps>)> {
        let pps = self.pps.get(usize::from(pps_id))?.clone()?;
        let sps = self.sps.get(usize::from(pps.sps_id))?.clone()?;
        // Lo que el PPS da por supuesto del SPS.
        if pps.tiles {
            let ctb = 1u32 << sps.ctb_log2();
            let (cols, rows) = (sps.width.div_ceil(ctb), sps.height.div_ceil(ctb));
            if u32::from(pps.num_tile_columns_minus1) >= cols || u32::from(pps.num_tile_rows_minus1) >= rows {
                return None;
            }
            if !pps.uniform_spacing
                && (pps.column_width_minus1.iter().map(|w| u32::from(*w) + 1).sum::<u32>() >= cols
                    || pps.row_height_minus1.iter().map(|h| u32::from(*h) + 1).sum::<u32>() >= rows)
            {
                return None;
            }
        }
        Some((sps, pps))
    }

    fn slice<'a>(&mut self, nal: Nal<'a>, cur: &mut Option<Building<'a>>, time: i64, duration: i64, out: &mut Vec<Event>) -> Result<(), Error> {
        let Some(h) = parse_slice_header(&rbsp(nal.data, MAX_HEADER_RBSP), nal.kind, |id| self.ps(id)) else {
            // Cabecera ilegible: esa imagen no se decodifica.
            *cur = None;
            return Ok(());
        };
        if h.first_slice_in_pic {
            if let Some(b) = cur.take() {
                self.picture(b, time, duration, out)?;
            }
            *cur = Some(Building { nal_type: nal.kind, tid: nal.tid, intra: h.slice_type == SLICE_I, first: h, slices: vec![nal.data] });
            return Ok(());
        }
        if let Some(b) = cur.as_mut() {
            if b.slices.len() >= 600 {
                return Ok(());
            }
            if !h.dependent && h.slice_type != SLICE_I {
                b.intra = false;
            }
            b.slices.push(nal.data);
        }
        Ok(())
    }

    /// Entrega las imagenes pendientes en orden de POC.
    fn bump_all(&mut self, out: &mut Vec<Event>) {
        while self.bump(out) {}
        self.dpb.retain(|p| p.is_ref || p.output);
    }

    /// Entrega la de menor POC pendiente. `false` si no habia ninguna.
    fn bump(&mut self, out: &mut Vec<Event>) -> bool {
        let Some(i) = self.dpb.iter().enumerate().filter(|(_, p)| p.output).min_by_key(|(_, p)| p.poc).map(|(i, _)| i) else { return false };
        let p = &mut self.dpb[i];
        p.output = false;
        out.push(Event::Output { slot: p.slot, time: p.time, duration: p.duration, crop: self.crop, color: self.color });
        if !p.is_ref {
            self.dpb.remove(i);
        }
        true
    }

    fn picture(&mut self, b: Building, time: i64, duration: i64, out: &mut Vec<Event>) -> Result<(), Error> {
        let Some((sps, pps)) = self.ps(b.first.pps_id) else { return Ok(()) };
        if sps.chroma_format_idc != 1 || sps.separate_colour_plane {
            return Err(Error::Unsupported("solo 4:2:0"));
        }
        if sps.bit_depth_luma_minus8 != sps.bit_depth_chroma_minus8 || sps.bit_depth_luma_minus8 > 2 || sps.bit_depth_luma_minus8 == 1 {
            return Err(Error::Unsupported("solo 8 o 10 bits"));
        }
        let kind = b.nal_type;
        let irap = (16..=23).contains(&kind);
        let idr = kind == 19 || kind == 20;
        if self.need_irap && !irap {
            return Ok(());
        }
        let no_rasl_output = irap && (idr || (16..=18).contains(&kind) || self.first);
        if irap {
            self.skip_rasl = no_rasl_output;
            self.need_irap = false;
        }
        if (kind == 8 || kind == 9) && self.skip_rasl {
            // Sus referencias son anteriores a la IRAP desde la que se empezo: no existen.
            return Ok(());
        }
        // Tamano y superficies: un cambio exige recrear el decodificador (solo en una IRAP).
        let surfaces = (sps.max_dec_pic_buffering_minus1 + 4).min(MAX_SURFACES);
        let config = Config { width: sps.width, height: sps.height, ten_bit: sps.is_10bit(), surfaces };
        if self.config != Some(config) {
            if !irap {
                return Ok(());
            }
            self.bump_all(out);
            self.dpb.clear();
            self.config = Some(config);
            out.push(Event::Configure { width: config.width, height: config.height, ten_bit: config.ten_bit, surfaces });
        }
        let (l, r, t, bm) = sps.crop;
        self.crop = (l, t, sps.width - l - r, sps.height - t - bm);
        self.color = sps.color;
        // POC (8.3.1).
        let max_lsb = sps.max_poc_lsb();
        let lsb = if idr { 0 } else { b.first.poc_lsb };
        let msb = if irap && no_rasl_output {
            0
        } else {
            let prev_lsb = self.prev_tid0_poc.rem_euclid(max_lsb);
            let prev_msb = self.prev_tid0_poc - prev_lsb;
            if lsb < prev_lsb && prev_lsb - lsb >= max_lsb / 2 {
                prev_msb.saturating_add(max_lsb)
            } else if lsb > prev_lsb && lsb - prev_lsb > max_lsb / 2 {
                prev_msb.saturating_sub(max_lsb)
            } else {
                prev_msb
            }
        };
        let poc = msb.saturating_add(lsb);
        let sub_layer_non_ref = kind <= 14 && kind.is_multiple_of(2);
        if b.tid == 0 && !(6..=9).contains(&kind) && !sub_layer_non_ref {
            self.prev_tid0_poc = poc;
        }
        // Conjuntos de referencias (8.3.2) y marcado.
        let (mut before, mut after, mut foll) = (Vec::new(), Vec::new(), Vec::new());
        // Largo plazo: (POC o sus bits bajos, si es el POC entero).
        let mut lt_curr: Vec<(i32, bool)> = Vec::new();
        let mut lt_foll: Vec<(i32, bool)> = Vec::new();
        if irap && no_rasl_output {
            // Las anteriores no se usan mas: se entregan (o se descartan) y se olvidan.
            if !self.first {
                if b.first.no_output_of_prior_pics {
                    self.dpb.clear();
                } else {
                    self.bump_all(out);
                }
            }
            self.dpb.clear();
        } else if !idr {
            for (d, used) in &b.first.st_rps.s0 {
                if *used { before.push(poc + d) } else { foll.push(poc + d) }
            }
            for (d, used) in &b.first.st_rps.s1 {
                if *used { after.push(poc + d) } else { foll.push(poc + d) }
            }
            for (lsb_lt, used, msb_cycle) in &b.first.lt {
                let (value, full) = match msb_cycle {
                    Some(c) => (
                        (i64::from(poc) - c * i64::from(max_lsb) - i64::from(poc.rem_euclid(max_lsb)) + i64::from(*lsb_lt))
                            .clamp(i32::MIN.into(), i32::MAX.into()) as i32,
                        true,
                    ),
                    None => (*lsb_lt, false),
                };
                if *used { lt_curr.push((value, full)) } else { lt_foll.push((value, full)) }
            }
            let matches_lt = |p: &Pic, (v, full): &(i32, bool)| if *full { p.poc == *v } else { p.poc.rem_euclid(max_lsb) == *v };
            for p in &mut self.dpb {
                if !p.is_ref {
                    continue;
                }
                if lt_curr.iter().chain(&lt_foll).any(|l| matches_lt(p, l)) {
                    p.long_term = true;
                } else if p.long_term || !before.iter().chain(&after).chain(&foll).any(|x| *x == p.poc) {
                    p.is_ref = false;
                    p.long_term = false;
                }
            }
        }
        self.first = false;
        // Antes de decodificar (C.5.2.2): fuera lo que no sirve y se entrega lo que sobra.
        self.dpb.retain(|p| p.is_ref || p.output);
        let capacity = usize::from(sps.max_dec_pic_buffering_minus1) + 1;
        let reorder = usize::from(sps.max_num_reorder_pics);
        while self.dpb.iter().filter(|p| p.output).count() > reorder || self.dpb.len() >= capacity {
            if !self.bump(out) {
                break;
            }
        }
        // Flujo roto (mas referencias de las que caben): se olvida la mas antigua.
        while self.dpb.len() >= usize::from(surfaces) - 1 {
            let Some(i) = self.dpb.iter().enumerate().min_by_key(|(_, p)| p.poc).map(|(i, _)| i) else { break };
            self.dpb.remove(i);
        }
        let Some(slot) = (0..surfaces).find(|s| !self.dpb.iter().any(|p| p.slot == *s)) else { return Ok(()) };
        // Lista de referencias para DXVA: todas las que siguen siendo referencia.
        let refs: Vec<dxva::RefEntry> =
            self.dpb.iter().filter(|p| p.is_ref).take(15).map(|p| dxva::RefEntry { slot: p.slot, long_term: p.long_term, poc: p.poc }).collect();
        let index = |want: &dyn Fn(&dxva::RefEntry) -> bool| refs.iter().position(want).map(|i| i as u8);
        let st_idx = |pocs: &[i32]| -> Vec<u8> { pocs.iter().filter_map(|x| index(&|r: &dxva::RefEntry| !r.long_term && r.poc == *x)).take(8).collect() };
        let before_idx = st_idx(&before);
        let after_idx = st_idx(&after);
        let lt_idx: Vec<u8> = lt_curr
            .iter()
            .filter_map(|(v, full)| index(&|r: &dxva::RefEntry| r.long_term && if *full { r.poc == *v } else { r.poc.rem_euclid(max_lsb) == *v }))
            .take(8)
            .collect();
        self.feedback = self.feedback.wrapping_add(1).max(1);
        let current = dxva::Current {
            slot,
            poc,
            irap,
            idr,
            intra: b.intra,
            st_rps_bits: b.first.st_rps.bits,
            st_rps_ref_num_delta_pocs: b.first.st_rps.ref_num_delta_pocs,
            refs: &refs,
            before: &before_idx,
            after: &after_idx,
            lt_curr: &lt_idx,
            feedback: self.feedback,
        };
        let pic_params = dxva::pic_params(&sps, &pps, &current);
        let lists = if sps.scaling_list_enabled { pps.scaling_lists.as_ref().or(sps.scaling_lists.as_ref()) } else { None };
        let (bitstream, slices) = dxva::bitstream(&b.slices);
        out.push(Event::Decode(Job { slot, pic_params, qmatrix: lists.map(dxva::qmatrix), bitstream, slices }));
        self.dpb.push(Pic { slot, poc, is_ref: true, long_term: false, output: b.first.pic_output, time, duration });
        // Despues de decodificar (C.5.2.3).
        while self.dpb.iter().filter(|p| p.output).count() > reorder {
            if !self.bump(out) {
                break;
            }
        }
        Ok(())
    }

    /// Fin de la entrada: entrega todo lo pendiente en orden.
    pub fn drain(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        self.bump_all(&mut out);
        self.dpb.clear();
        self.first = true;
        self.need_irap = true;
        out
    }

    /// Salto: se olvida todo sin entregarlo; se espera a la siguiente IRAP.
    pub fn flush(&mut self) {
        self.dpb.clear();
        self.first = true;
        self.need_irap = true;
    }
}

#[cfg(test)]
mod tests;
