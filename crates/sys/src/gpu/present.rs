//! Presentacion en una ventana con DirectComposition: una cadena de intercambio de composicion
//! (modelo flip, alfa premultiplicado) como contenido de un visual sobre la ventana. DWM la
//! compone sin copiarla por la CPU; con suerte, como plano de superposicion del hardware.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::d3d::{DXGI_FORMAT_B8G8R8A8_UNORM, Device, IID_ID3D11TEXTURE2D, IID_IDXGIDEVICE, IID_IDXGIFACTORY2, Texture};
use crate::media::com::{ComPtr, GUID, com_call, guid, hr_check};
use crate::w32::{self, HANDLE, HRESULT, HWND, dll_api};
use crate::window::Window;
use std::cell::Cell;
use std::ffi::c_void;
use std::io;
use std::marker::PhantomData;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle};

dll_api! { struct Dcomp from "dcomp.dll" {
    fn DCompositionCreateDevice(dxgi: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT;
    fn DCompositionCreateSurfaceHandle(access: u32, security: *const c_void, out: *mut HANDLE) -> HRESULT;
}}

const IID_IDXGIFACTORYMEDIA: GUID = guid(0x41e7d1f2, 0xa591, 0x4f7b, [0xa2, 0xe5, 0xfa, 0x9c, 0x84, 0x3e, 0x1c, 0x12]);
/// COMPOSITIONOBJECT_READ | COMPOSITIONOBJECT_WRITE.
const COMPOSITIONOBJECT_ALL_ACCESS: u32 = 3;
const IID_IDCOMPOSITIONDEVICE: GUID = guid(0xc37ea93a, 0xe7aa, 0x450d, [0xb1, 0x6f, 0x97, 0x46, 0xcb, 0x04, 0x07, 0xf3]);
const DXGI_USAGE_RENDER_TARGET_OUTPUT: u32 = 0x20;
const DXGI_SCALING_STRETCH: u32 = 0;
const DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL: u32 = 3;
/// El contenido de la ventana es opaco: lo que el compositor deje transparente (la caja de un
/// video sin fotograma) se ve negro, nunca lo que hay detras del visual (lo que la ventana
/// pinto por GDI antes: otra pagina, otra pestana).
const DXGI_ALPHA_MODE_IGNORE: u32 = 3;

#[repr(C)]
struct SWAP_CHAIN_DESC1 {
    Width: u32,
    Height: u32,
    Format: u32,
    Stereo: i32,
    SampleCount: u32,
    SampleQuality: u32,
    BufferUsage: u32,
    BufferCount: u32,
    Scaling: u32,
    SwapEffect: u32,
    AlphaMode: u32,
    Flags: u32,
}

/// Contenido de una ventana presentado por DirectComposition.
pub struct Presenter {
    _dcomp: ComPtr,
    _target: ComPtr,
    _visual: ComPtr,
    swap: ComPtr,
    width: u32,
    height: u32,
    _not_sync: PhantomData<Cell<()>>,
}

/// Carga `dcomp.dll` y crea su dispositivo sobre `device`. Diagnostico para el sandbox: esa
/// biblioteca importa `user32`, de modo que no carga con win32k desactivado.
pub fn composition_device(device: &Device) -> io::Result<()> {
    let dxgi = device.raw().query(&IID_IDXGIDEVICE)?;
    let api = Dcomp::get()?;
    let mut d = std::ptr::null_mut();
    // SAFETY: dispositivo DXGI valido; `d` recibe una referencia.
    unsafe { ComPtr::from_out((api.DCompositionCreateDevice)(dxgi.as_ptr(), &IID_IDCOMPOSITIONDEVICE, &mut d), d) }.map(|_| ())
}

fn swap_desc(width: u32, height: u32) -> io::Result<SWAP_CHAIN_DESC1> {
    if width == 0 || height == 0 || width > super::MAX_TEXTURE_SIDE || height > super::MAX_TEXTURE_SIDE {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "tamano de superficie invalido"));
    }
    Ok(SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: 0,
        SampleCount: 1,
        SampleQuality: 0,
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: SWAP_BUFFERS,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: 0,
    })
}

fn factory(device: &Device) -> io::Result<ComPtr> {
    let dxgi = device.raw().query(&IID_IDXGIDEVICE)?;
    let (mut a, mut f) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: IDXGIDevice::GetAdapter es la posicion 7 e IDXGIObject::GetParent la 6; cada
    // salida recibe una referencia propia.
    unsafe {
        let adapter = ComPtr::from_out(com_call!(dxgi.as_ptr(), 7, fn(*mut *mut c_void) -> HRESULT, &mut a), a)?;
        ComPtr::from_out(com_call!(adapter.as_ptr(), 6, fn(*const GUID, *mut *mut c_void) -> HRESULT, &IID_IDXGIFACTORY2, &mut f), f)
    }
}

/// Buffers de cada cadena de intercambio.
const SWAP_BUFFERS: u32 = 2;

fn back_buffer(swap: &ComPtr) -> io::Result<Texture> {
    buffer(swap, 0)
}

/// Buffer `index` de la cadena: el 0 es donde se dibuja; en modelo flip secuencial, el ultimo es
/// el ultimo presentado, que solo se puede leer.
fn buffer(swap: &ComPtr, index: u32) -> io::Result<Texture> {
    let mut b = std::ptr::null_mut();
    // SAFETY: IDXGISwapChain::GetBuffer es la posicion 9; `index` menor que el numero de buffers
    // (si no, devuelve error); `b` recibe una referencia.
    let tex =
        unsafe { ComPtr::from_out(com_call!(swap.as_ptr(), 9, fn(u32, *const GUID, *mut *mut c_void) -> HRESULT, index, &IID_ID3D11TEXTURE2D, &mut b), b)? };
    Texture::from_raw(tex)
}

fn present(swap: &ComPtr, vsync: bool) -> io::Result<()> {
    // SAFETY: IDXGISwapChain::Present es la posicion 8.
    hr_check(unsafe { com_call!(swap.as_ptr(), 8, fn(u32, u32) -> HRESULT, u32::from(vsync), 0) })
}

/// Dispositivo de DirectComposition, objetivo sobre la ventana y un visual con `content`.
fn show_in_window(dxgi: Option<&ComPtr>, window: &Window, content: impl FnOnce(&ComPtr) -> io::Result<ComPtr>) -> io::Result<(ComPtr, ComPtr, ComPtr, ComPtr)> {
    let hwnd: HWND = window.raw_hwnd();
    let api = Dcomp::get()?;
    let (mut d, mut t, mut v) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: dispositivo DXGI valido o nulo (el dispositivo de composicion no dibuja nada
    // propio: solo muestra superficies ajenas); `d` recibe una referencia.
    let dcomp =
        unsafe { ComPtr::from_out((api.DCompositionCreateDevice)(dxgi.map_or(std::ptr::null_mut(), ComPtr::as_ptr), &IID_IDCOMPOSITIONDEVICE, &mut d), d)? };
    let content = content(&dcomp)?;
    // SAFETY: posiciones de IDCompositionDevice: CreateTargetForHwnd 6 (ventana propia, por
    // encima de su contenido GDI) y CreateVisual 7. IDCompositionVisual::SetContent es la 15
    // (tras los pares sobrecargados de OffsetX, OffsetY y Transform, TransformParent, Effect,
    // BitmapInterpolationMode, BorderMode y el par de Clip) e IDCompositionTarget::SetRoot la 3.
    // Commit es la 3 del dispositivo.
    unsafe {
        let target = ComPtr::from_out(com_call!(dcomp.as_ptr(), 6, fn(HWND, i32, *mut *mut c_void) -> HRESULT, hwnd, 1, &mut t), t)?;
        let visual = ComPtr::from_out(com_call!(dcomp.as_ptr(), 7, fn(*mut *mut c_void) -> HRESULT, &mut v), v)?;
        hr_check(com_call!(visual.as_ptr(), 15, fn(*mut c_void) -> HRESULT, content.as_ptr()))?;
        hr_check(com_call!(target.as_ptr(), 3, fn(*mut c_void) -> HRESULT, visual.as_ptr()))?;
        hr_check(com_call!(dcomp.as_ptr(), 3, fn() -> HRESULT,))?;
        Ok((dcomp, target, visual, content))
    }
}

/// Superficie que este proceso dibuja y que otro muestra en su ventana: el proceso de GPU
/// dibuja y el navegador, que no carga el controlador, la pone en su arbol de composicion.
pub struct SurfaceProducer {
    swap: ComPtr,
    handle: OwnedHandle,
    _not_sync: PhantomData<Cell<()>>,
}

impl SurfaceProducer {
    pub fn new(device: &Device, width: u32, height: u32) -> io::Result<SurfaceProducer> {
        let desc = swap_desc(width, height)?;
        let api = Dcomp::get()?;
        let mut h: HANDLE = std::ptr::null_mut();
        // SAFETY: sin descriptor de seguridad (DACL por defecto del token); `h` recibe un handle nuevo.
        hr_check(unsafe { (api.DCompositionCreateSurfaceHandle)(COMPOSITIONOBJECT_ALL_ACCESS, std::ptr::null(), &mut h) })?;
        let handle = w32::owned_or_null(h)?;
        let media = factory(device)?.query(&IID_IDXGIFACTORYMEDIA)?;
        let mut s = std::ptr::null_mut();
        // SAFETY: IDXGIFactoryMedia::CreateSwapChainForCompositionSurfaceHandle es la posicion 3;
        // `s` recibe una referencia.
        let swap = unsafe {
            ComPtr::from_out(
                com_call!(
                    media.as_ptr(),
                    3,
                    fn(*mut c_void, HANDLE, *const SWAP_CHAIN_DESC1, *mut c_void, *mut *mut c_void) -> HRESULT,
                    device.raw().as_ptr(),
                    handle.as_raw_handle(),
                    &desc,
                    std::ptr::null_mut(),
                    &mut s
                ),
                s,
            )?
        };
        Ok(SurfaceProducer { swap, handle, _not_sync: PhantomData })
    }

    /// Handle NT de la superficie, para duplicarlo al proceso que la muestra.
    pub fn handle(&self) -> BorrowedHandle<'_> {
        use std::os::windows::io::AsHandle;
        self.handle.as_handle()
    }

    pub fn back_buffer(&self) -> io::Result<Texture> {
        back_buffer(&self.swap)
    }

    pub fn present(&self, vsync: bool) -> io::Result<()> {
        present(&self.swap, vsync)
    }

    /// Lo ultimo presentado, para leerlo (como [`Presenter::presented`]). Sin ninguna
    /// presentacion con este tamano, su contenido no esta definido.
    pub fn presented(&self) -> io::Result<Texture> {
        buffer(&self.swap, SWAP_BUFFERS - 1)
    }

    /// Cambia el tamano de los buffers; el handle y quien lo muestra siguen igual. No puede
    /// quedar ninguna referencia a un buffer anterior.
    pub fn resize(&self, width: u32, height: u32) -> io::Result<()> {
        swap_desc(width, height)?;
        // SAFETY: IDXGISwapChain::ResizeBuffers es la posicion 13; 0 buffers y formato
        // desconocido conservan los actuales.
        hr_check(unsafe { com_call!(self.swap.as_ptr(), 13, fn(u32, u32, u32, u32, u32) -> HRESULT, 0, width, height, 0, 0) })
    }
}

/// Muestra en una ventana propia la superficie que otro proceso produce con
/// [`SurfaceProducer`]. No crea dispositivo Direct3D: este proceso no carga el controlador.
pub struct SurfaceView {
    _dcomp: ComPtr,
    _target: ComPtr,
    _visual: ComPtr,
    _surface: ComPtr,
}

impl SurfaceView {
    pub fn new(window: &Window, surface: BorrowedHandle<'_>) -> io::Result<SurfaceView> {
        let (dcomp, target, visual, surface) = show_in_window(None, window, |dcomp| {
            let mut s = std::ptr::null_mut();
            // SAFETY: IDCompositionDevice::CreateSurfaceFromHandle es la posicion 10; no toma
            // posesion del handle; `s` recibe una referencia.
            unsafe { ComPtr::from_out(com_call!(dcomp.as_ptr(), 10, fn(HANDLE, *mut *mut c_void) -> HRESULT, surface.as_raw_handle(), &mut s), s) }
        })?;
        Ok(SurfaceView { _dcomp: dcomp, _target: target, _visual: visual, _surface: surface })
    }
}

impl Presenter {
    /// Pone sobre el area cliente de `window` una superficie de `width` x `height` pixeles.
    pub fn new(device: &Device, window: &Window, width: u32, height: u32) -> io::Result<Presenter> {
        let desc = swap_desc(width, height)?;
        let factory = factory(device)?;
        let dxgi = device.raw().query(&IID_IDXGIDEVICE)?;
        let (dcomp, target, visual, swap) = show_in_window(Some(&dxgi), window, |_| {
            let mut s = std::ptr::null_mut();
            // SAFETY: IDXGIFactory2::CreateSwapChainForComposition es la posicion 24; sin salida
            // restringida; `s` recibe una referencia.
            unsafe {
                ComPtr::from_out(
                    com_call!(
                        factory.as_ptr(),
                        24,
                        fn(*mut c_void, *const SWAP_CHAIN_DESC1, *mut c_void, *mut *mut c_void) -> HRESULT,
                        device.raw().as_ptr(),
                        &desc,
                        std::ptr::null_mut(),
                        &mut s
                    ),
                    s,
                )
            }
        })?;
        Ok(Presenter { _dcomp: dcomp, _target: target, _visual: visual, swap, width, height, _not_sync: PhantomData })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Buffer en el que se dibuja el proximo fotograma (en modelo flip, siempre el 0).
    pub fn back_buffer(&self) -> io::Result<Texture> {
        back_buffer(&self.swap)
    }

    /// Entrega el buffer dibujado. `vsync`: esperar al refresco (si no, el siguiente que
    /// llegue antes sustituye a este).
    pub fn present(&self, vsync: bool) -> io::Result<()> {
        present(&self.swap, vsync)
    }

    /// Lo ultimo presentado (de solo lectura): para comprobarlo sin depender de que la ventana
    /// se vea en pantalla.
    pub fn presented(&self) -> io::Result<Texture> {
        buffer(&self.swap, SWAP_BUFFERS - 1)
    }
}
