//! Fotogramas de VP9: tres planos de 8 bits con el tamano decodificado (multiplo de 64).

/// Un plano de muestras.
#[derive(Clone)]
pub struct Plane {
    pub data: Vec<u8>,
    pub stride: usize,
    /// Ancho y alto visibles.
    pub width: usize,
    pub height: usize,
}

/// Fotograma decodificado (YUV 4:2:0, 4:2:2, 4:4:0 o 4:4:4 en 8 bits).
#[derive(Clone)]
pub struct Frame {
    pub planes: [Plane; 3],
    pub width: usize,
    pub height: usize,
    pub ss_x: usize,
    pub ss_y: usize,
    /// Espacio de color (0..7 como en la especificacion) y rango (0 limitado, 1 completo).
    pub color_space: u8,
    pub color_range: u8,
}

impl Frame {
    /// Reserva un fotograma de `width` x `height` visibles, alineado a 64 muestras de luma.
    pub fn new(width: usize, height: usize, ss_x: usize, ss_y: usize) -> Frame {
        let aw = (width + 63) & !63;
        let ah = (height + 63) & !63;
        let plane = |w: usize, h: usize, vw: usize, vh: usize| Plane { data: vec![0; w * h], stride: w, width: vw, height: vh };
        Frame {
            planes: [
                plane(aw, ah, width, height),
                plane(aw >> ss_x, ah >> ss_y, (width + ss_x) >> ss_x, (height + ss_y) >> ss_y),
                plane(aw >> ss_x, ah >> ss_y, (width + ss_x) >> ss_x, (height + ss_y) >> ss_y),
            ],
            width,
            height,
            ss_x,
            ss_y,
            color_space: 0,
            color_range: 0,
        }
    }

    /// Filas visibles de un plano, sin el relleno de la derecha.
    pub fn rows(&self, plane: usize) -> impl Iterator<Item = &[u8]> {
        let p = &self.planes[plane];
        p.data.chunks(p.stride).take(p.height).map(move |r| &r[..p.width])
    }
}
