//! Dispositivo Direct3D 11, texturas BGRA, sombreadores compilados con `d3dcompiler_47.dll` y
//! texturas compartidas por handle NT. Los metodos COM se llaman por su posicion en la tabla
//! virtual, como en `media::com`.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::{MAX_SHADER_SOURCE, MAX_TEXTURE_SIDE};
use crate::media::com::{ComPtr, GUID, com_call, guid, hr_check, hr_error};
use crate::w32::{self, HANDLE, HRESULT, dll_api, k32};
use std::cell::Cell;
use std::ffi::c_void;
use std::io;
use std::marker::PhantomData;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, OwnedHandle};

dll_api! { pub(crate) struct D3d11 from "d3d11.dll" {
    fn D3D11CreateDevice(adapter: *mut c_void, driver: u32, software: *mut c_void, flags: u32, levels: *const u32, count: u32, sdk: u32, device: *mut *mut c_void, level: *mut u32, context: *mut *mut c_void) -> HRESULT;
}}

dll_api! { pub(crate) struct D3dCompiler from "d3dcompiler_47.dll" {
    fn D3DCompile(src: *const c_void, len: usize, name: *const u8, defines: *const c_void, include: *mut c_void, entry: *const u8, target: *const u8, flags1: u32, flags2: u32, code: *mut *mut c_void, errors: *mut *mut c_void) -> HRESULT;
}}

pub(crate) const IID_IDXGIDEVICE: GUID = guid(0x54ec77fa, 0x1377, 0x44e6, [0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c]);
const IID_IDXGIADAPTER1: GUID = guid(0x29038f61, 0x3839, 0x4626, [0x91, 0xfd, 0x08, 0x68, 0x79, 0x01, 0x1a, 0x05]);
pub(crate) const IID_IDXGIFACTORY2: GUID = guid(0x50c83a1c, 0xe072, 0x4c48, [0x87, 0xb0, 0x36, 0x30, 0xfa, 0x36, 0xa6, 0xd0]);
const IID_IDXGIRESOURCE1: GUID = guid(0x30961379, 0x4609, 0x4a41, [0x99, 0x8e, 0x54, 0xfe, 0x56, 0x7e, 0xe0, 0xc1]);
const IID_ID3D11DEVICE1: GUID = guid(0xa04bfb29, 0x08ef, 0x43d6, [0xa4, 0x9c, 0xa9, 0xbd, 0xbd, 0xcb, 0xe6, 0x86]);
pub(crate) const IID_ID3D11TEXTURE2D: GUID = guid(0x6f15aaf2, 0xd208, 0x4e89, [0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c]);
const IID_ID3D10MULTITHREAD: GUID = guid(0x9b7e4e00, 0x342c, 0x4106, [0xa1, 0x9f, 0x4f, 0x27, 0x04, 0xf6, 0x89, 0xf0]);

const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
const D3D_DRIVER_TYPE_WARP: u32 = 5;
const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
const D3D11_CREATE_DEVICE_VIDEO_SUPPORT: u32 = 0x800;
const D3D11_SDK_VERSION: u32 = 7;
const FEATURE_LEVELS: [u32; 4] = [0xb100, 0xb000, 0xa100, 0xa000];
pub(crate) const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
pub(super) const DXGI_FORMAT_NV12: u32 = 103;
const D3D11_USAGE_DEFAULT: u32 = 0;
const D3D11_USAGE_STAGING: u32 = 3;
const D3D11_BIND_SHADER_RESOURCE: u32 = 0x8;
const D3D11_BIND_RENDER_TARGET: u32 = 0x20;
const D3D11_CPU_ACCESS_READ: u32 = 0x20000;
const D3D11_RESOURCE_MISC_SHARED: u32 = 0x2;
const D3D11_RESOURCE_MISC_SHARED_NTHANDLE: u32 = 0x800;
const D3D11_MAP_READ: u32 = 1;
const DXGI_SHARED_RESOURCE_READ: u32 = 0x8000_0000;
const DXGI_SHARED_RESOURCE_WRITE: u32 = 1;
const D3DCOMPILE_ENABLE_STRICTNESS: u32 = 1 << 11;
const D3DCOMPILE_OPTIMIZATION_LEVEL3: u32 = 1 << 15;
const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct TEXTURE2D_DESC {
    pub(super) Width: u32,
    pub(super) Height: u32,
    pub(super) MipLevels: u32,
    pub(super) ArraySize: u32,
    pub(super) Format: u32,
    pub(super) SampleCount: u32,
    pub(super) SampleQuality: u32,
    pub(super) Usage: u32,
    pub(super) BindFlags: u32,
    pub(super) CPUAccessFlags: u32,
    pub(super) MiscFlags: u32,
}

#[repr(C)]
struct MAPPED_SUBRESOURCE {
    pData: *mut c_void,
    RowPitch: u32,
    DepthPitch: u32,
}

#[repr(C)]
pub(super) struct VIEWPORT {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
    pub(super) min_depth: f32,
    pub(super) max_depth: f32,
}

#[repr(C)]
pub(super) struct SAMPLER_DESC {
    pub(super) Filter: u32,
    pub(super) AddressU: u32,
    pub(super) AddressV: u32,
    pub(super) AddressW: u32,
    pub(super) MipLODBias: f32,
    pub(super) MaxAnisotropy: u32,
    pub(super) ComparisonFunc: u32,
    pub(super) BorderColor: [f32; 4],
    pub(super) MinLOD: f32,
    pub(super) MaxLOD: f32,
}

#[repr(C)]
struct ADAPTER_DESC1 {
    Description: [u16; 128],
    VendorId: u32,
    DeviceId: u32,
    SubSysId: u32,
    Revision: u32,
    DedicatedVideoMemory: usize,
    DedicatedSystemMemory: usize,
    SharedSystemMemory: usize,
    LuidLow: u32,
    LuidHigh: i32,
    Flags: u32,
}

pub(super) fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what)
}

/// Tipo de dispositivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    /// La GPU real, con el controlador del fabricante.
    Hardware,
    /// WARP: el rasterizador por software de Microsoft (genera codigo en tiempo de ejecucion).
    Warp,
}

/// Datos del adaptador de un dispositivo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterInfo {
    pub description: String,
    /// 0x10DE NVIDIA, 0x1002 AMD, 0x8086 Intel, 0x1414 Microsoft (WARP).
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_video_memory: u64,
    pub software: bool,
    /// Version del controlador de modo usuario (cuatro numeros de 16 bits, como
    /// 32.0.16.2147), o 0 si el sistema no la da.
    pub driver_version: u64,
}

/// Dispositivo Direct3D 11 con su contexto inmediato. El contexto no admite hilos a la vez:
/// el tipo se puede mover de hilo pero no compartir.
pub struct Device {
    pub(super) device: ComPtr,
    pub(super) context: ComPtr,
    level: u32,
    _not_sync: PhantomData<Cell<()>>,
}

/// Textura 2D BGRA de 8 bits.
pub struct Texture {
    pub(crate) tex: ComPtr,
    width: u32,
    height: u32,
}

impl Texture {
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }

    pub(crate) fn from_raw(tex: ComPtr) -> io::Result<Texture> {
        let d = desc(&tex);
        Ok(Texture { tex, width: d.Width, height: d.Height })
    }
}

pub(super) fn desc(tex: &ComPtr) -> TEXTURE2D_DESC {
    let mut d = TEXTURE2D_DESC::default();
    // SAFETY: ID3D11Texture2D::GetDesc es la posicion 10 (DeviceChild 3-6, Resource 7-9).
    unsafe { com_call!(tex.as_ptr(), 10, fn(*mut TEXTURE2D_DESC), &mut d) };
    d
}

/// Textura creada para compartirse con otro dispositivo u otro proceso.
pub struct SharedTexture {
    pub texture: Texture,
    /// Handle NT del recurso: se duplica al otro proceso y este lo abre con
    /// [`Device::open_shared`].
    pub handle: OwnedHandle,
}

/// Etapa de un sombreador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShaderStage {
    Vertex,
    Pixel,
}

/// Compila HLSL a codigo intermedio con el compilador del sistema. El error lleva el texto
/// del compilador. Perfiles de modelo 4 (validos desde el nivel 10_0).
pub fn compile(source: &str, entry: &str, stage: ShaderStage) -> Result<Vec<u8>, String> {
    if source.len() > MAX_SHADER_SOURCE {
        return Err("sombreador demasiado grande".into());
    }
    if entry.is_empty() || entry.len() > 64 || !entry.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err("punto de entrada invalido".into());
    }
    let api = D3dCompiler::get().map_err(|e| e.to_string())?;
    let entry_z = format!("{entry}\0");
    let target: &[u8] = match stage {
        ShaderStage::Vertex => b"vs_4_0\0",
        ShaderStage::Pixel => b"ps_4_0\0",
    };
    let (mut code, mut errors) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: fuente de `len` bytes; nombre, entrada y perfil terminados en NUL; sin macros ni
    // includes (el compilador no abre archivos); las salidas reciben blobs con referencia propia.
    let hr = unsafe {
        (api.D3DCompile)(
            source.as_ptr().cast(),
            source.len(),
            c"rsmium".as_ptr().cast(),
            std::ptr::null(),
            std::ptr::null_mut(),
            entry_z.as_ptr(),
            target.as_ptr(),
            D3DCOMPILE_ENABLE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            &mut errors,
        )
    };
    // SAFETY: referencias cedidas por D3DCompile (o nulas).
    let (code, errors) = unsafe { (ComPtr::from_raw(code), ComPtr::from_raw(errors)) };
    let msg = errors.map(|e| String::from_utf8_lossy(blob(&e)).trim_end_matches('\0').trim().to_string()).unwrap_or_default();
    match code {
        Some(c) if hr >= 0 => Ok(blob(&c).to_vec()),
        _ => Err(format!("0x{:08X} {msg}", hr as u32)),
    }
}

fn blob(b: &ComPtr) -> &[u8] {
    // SAFETY: ID3DBlob::GetBufferPointer y GetBufferSize son las posiciones 3 y 4; el blob vive
    // mientras `b` y no cambia de tamano.
    unsafe {
        let p = com_call!(b.as_ptr(), 3, fn() -> *const u8,);
        let n = com_call!(b.as_ptr(), 4, fn() -> usize,);
        if p.is_null() { &[] } else { std::slice::from_raw_parts(p, n) }
    }
}

/// Duplica en este proceso un handle de textura compartida que otro proceso nombra con `value`.
/// `process` necesita PROCESS_DUP_HANDLE (lo tiene el padre sobre sus hijos aislados). Lo que se
/// obtiene solo sirve si luego [`Device::open_shared`] lo acepta: un valor ajeno no da nada que
/// el otro proceso no tuviera ya.
pub fn receive_shared_handle(process: BorrowedHandle<'_>, value: u64) -> io::Result<OwnedHandle> {
    let raw = usize::try_from(value).map_err(|_| invalid("handle fuera de rango"))? as HANDLE;
    if raw.is_null() || raw == w32::INVALID_HANDLE_VALUE {
        return Err(invalid("handle nulo"));
    }
    let mut out: HANDLE = std::ptr::null_mut();
    // SAFETY: `process` es valido; el handle se copia con su mismo acceso, no heredable.
    w32::check(unsafe { k32::DuplicateHandle(process.as_raw_handle(), raw, k32::GetCurrentProcess(), &mut out, 0, 0, k32::DUPLICATE_SAME_ACCESS) })?;
    w32::owned_or_null(out)
}

impl Device {
    /// Crea un dispositivo. `video`: con soporte de decodificacion (DXVA) y protegido para
    /// usarse desde los hilos de Media Foundation.
    pub fn create(driver: Driver, video: bool) -> io::Result<Device> {
        let api = D3d11::get()?;
        let kind = match driver {
            Driver::Hardware => D3D_DRIVER_TYPE_HARDWARE,
            Driver::Warp => D3D_DRIVER_TYPE_WARP,
        };
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | if video { D3D11_CREATE_DEVICE_VIDEO_SUPPORT } else { 0 };
        let mut last = hr_error(0x8000_4005u32 as i32);
        // Un runtime sin 11_1 rechaza la lista entera con E_INVALIDARG: se repite sin el.
        for levels in [&FEATURE_LEVELS[..], &FEATURE_LEVELS[1..]] {
            let (mut dev, mut ctx, mut level) = (std::ptr::null_mut(), std::ptr::null_mut(), 0u32);
            // SAFETY: adaptador por defecto; lista de niveles valida; salidas escribibles.
            let hr = unsafe {
                (api.D3D11CreateDevice)(
                    std::ptr::null_mut(),
                    kind,
                    std::ptr::null_mut(),
                    flags,
                    levels.as_ptr(),
                    levels.len() as u32,
                    D3D11_SDK_VERSION,
                    &mut dev,
                    &mut level,
                    &mut ctx,
                )
            };
            // SAFETY: referencias cedidas (o nulas si fallo).
            let (dev, ctx) = unsafe { (ComPtr::from_raw(dev), ComPtr::from_raw(ctx)) };
            match (hr, dev, ctx) {
                (hr, Some(device), Some(context)) if hr >= 0 => {
                    let d = Device { device, context, level, _not_sync: PhantomData };
                    if video {
                        let mt = d.device.query(&IID_ID3D10MULTITHREAD)?;
                        // SAFETY: ID3D10Multithread::SetMultithreadProtected es la posicion 5.
                        unsafe { com_call!(mt.as_ptr(), 5, fn(i32) -> i32, 1) };
                    }
                    return Ok(d);
                }
                (hr, ..) => last = hr_error(hr),
            }
        }
        Err(last)
    }

    pub(crate) fn raw(&self) -> &ComPtr {
        &self.device
    }

    /// Nivel de funciones (0xb000 = 11_0).
    pub fn feature_level(&self) -> u32 {
        self.level
    }

    /// Por que se perdio el dispositivo (reinicio del controlador, GPU retirada...), o `None`
    /// si sigue sano. Tras perderlo hay que crear otro o volver a software.
    pub fn removed_reason(&self) -> Option<io::Error> {
        // SAFETY: GetDeviceRemovedReason es la posicion 39 de ID3D11Device.
        let hr = unsafe { com_call!(self.device.as_ptr(), 39, fn() -> HRESULT,) };
        (hr != 0).then(|| hr_error(hr))
    }

    pub fn adapter(&self) -> io::Result<AdapterInfo> {
        let dxgi = self.device.query(&IID_IDXGIDEVICE)?;
        let mut a = std::ptr::null_mut();
        // SAFETY: IDXGIDevice::GetAdapter es la posicion 7; `a` recibe una referencia.
        let adapter = unsafe { ComPtr::from_out(com_call!(dxgi.as_ptr(), 7, fn(*mut *mut c_void) -> HRESULT, &mut a), a)? };
        let adapter = adapter.query(&IID_IDXGIADAPTER1)?;
        // SAFETY: estructura de datos simples; a cero es valida.
        let mut d: ADAPTER_DESC1 = unsafe { std::mem::zeroed() };
        // SAFETY: IDXGIAdapter1::GetDesc1 es la posicion 10.
        hr_check(unsafe { com_call!(adapter.as_ptr(), 10, fn(*mut ADAPTER_DESC1) -> HRESULT, &mut d) })?;
        let mut version = 0i64;
        // SAFETY: IDXGIAdapter::CheckInterfaceSupport es la posicion 9; con IDXGIDevice devuelve
        // la version del controlador de modo usuario.
        let hr = unsafe { com_call!(adapter.as_ptr(), 9, fn(*const GUID, *mut i64) -> HRESULT, &IID_IDXGIDEVICE, &mut version) };
        Ok(AdapterInfo {
            driver_version: if hr >= 0 { version as u64 } else { 0 },
            description: w32::from_wide(&d.Description),
            vendor_id: d.VendorId,
            device_id: d.DeviceId,
            dedicated_video_memory: d.DedicatedVideoMemory as u64,
            software: d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE != 0 || d.VendorId == 0x1414,
        })
    }

    fn texture_desc(&self, width: u32, height: u32, misc: u32) -> io::Result<TEXTURE2D_DESC> {
        if width == 0 || height == 0 || width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE {
            return Err(invalid("tamano de textura invalido"));
        }
        Ok(TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleCount: 1,
            SampleQuality: 0,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
            CPUAccessFlags: 0,
            MiscFlags: misc,
        })
    }

    pub(super) fn new_texture(&self, d: &TEXTURE2D_DESC) -> io::Result<Texture> {
        let mut t = std::ptr::null_mut();
        // SAFETY: CreateTexture2D es la posicion 5; sin datos iniciales; `t` recibe una referencia.
        let tex = unsafe {
            ComPtr::from_out(
                com_call!(self.device.as_ptr(), 5, fn(*const TEXTURE2D_DESC, *const c_void, *mut *mut c_void) -> HRESULT, d, std::ptr::null(), &mut t),
                t,
            )?
        };
        Ok(Texture { tex, width: d.Width, height: d.Height })
    }

    /// Textura que se puede dibujar, muestrear y copiar.
    pub fn create_texture(&self, width: u32, height: u32) -> io::Result<Texture> {
        let d = self.texture_desc(width, height, 0)?;
        self.new_texture(&d)
    }

    /// Textura con handle NT para otro dispositivo u otro proceso.
    pub fn create_shared_texture(&self, width: u32, height: u32) -> io::Result<SharedTexture> {
        let d = self.texture_desc(width, height, D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE)?;
        let texture = self.new_texture(&d)?;
        let res = texture.tex.query(&IID_IDXGIRESOURCE1)?;
        let mut h: HANDLE = std::ptr::null_mut();
        // SAFETY: IDXGIResource1::CreateSharedHandle es la posicion 13; sin nombre y con la DACL
        // por defecto del token (en un hijo aislado, la que fija el sandbox).
        hr_check(unsafe {
            com_call!(
                res.as_ptr(),
                13,
                fn(*const c_void, u32, *const u16, *mut HANDLE) -> HRESULT,
                std::ptr::null(),
                DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE,
                std::ptr::null(),
                &mut h
            )
        })?;
        Ok(SharedTexture { texture, handle: w32::owned_or_null(h)? })
    }

    /// Abre una textura compartida por handle NT. Se valida como si viniera de un proceso
    /// hostil: debe ser una textura 2D BGRA de un solo nivel y de tamano admitido.
    pub fn open_shared(&self, handle: BorrowedHandle<'_>) -> io::Result<Texture> {
        let d1 = self.device.query(&IID_ID3D11DEVICE1)?;
        let mut t = std::ptr::null_mut();
        // SAFETY: ID3D11Device1::OpenSharedResource1 es la posicion 48; no toma posesion del handle.
        let tex = unsafe {
            ComPtr::from_out(
                com_call!(d1.as_ptr(), 48, fn(HANDLE, *const GUID, *mut *mut c_void) -> HRESULT, handle.as_raw_handle(), &IID_ID3D11TEXTURE2D, &mut t),
                t,
            )?
        };
        let d = desc(&tex);
        if d.Width == 0
            || d.Height == 0
            || d.Width > MAX_TEXTURE_SIDE
            || d.Height > MAX_TEXTURE_SIDE
            || d.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || d.MipLevels != 1
            || d.ArraySize != 1
            || d.SampleCount != 1
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "textura compartida no admitida"));
        }
        Ok(Texture { tex, width: d.Width, height: d.Height })
    }

    /// Sube pixeles BGRA (`stride` bytes por fila) a toda la textura.
    pub fn upload(&self, tex: &Texture, pixels: &[u8], stride: usize) -> io::Result<()> {
        let row = tex.width as usize * 4;
        let need = stride.checked_mul(tex.height as usize - 1).and_then(|n| n.checked_add(row));
        if stride < row || u32::try_from(stride).is_err() || need.is_none_or(|n| pixels.len() < n) {
            return Err(invalid("bufer de pixeles corto"));
        }
        // SAFETY: UpdateSubresource es la posicion 48 del contexto; sin caja = toda la textura,
        // que ocupa `need` bytes de `pixels` con este paso.
        unsafe {
            com_call!(
                self.context.as_ptr(),
                48,
                fn(*mut c_void, u32, *const c_void, *const c_void, u32, u32),
                tex.tex.as_ptr(),
                0,
                std::ptr::null(),
                pixels.as_ptr().cast(),
                stride as u32,
                0
            )
        };
        Ok(())
    }

    /// Sube a `tex` la zona `(x, y, w, h)` de una imagen BGRA que esta en memoria compartida a
    /// partir de `offset`, con `stride` bytes por fila (la imagen entera es del tamano de la
    /// textura). Otro proceso puede estar escribiendo: como mucho salen pixeles mezclados.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_rect_shared(
        &self,
        tex: &Texture,
        shm: &crate::ipc::SharedMemory,
        offset: usize,
        stride: usize,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
    ) -> io::Result<()> {
        if w == 0 || h == 0 {
            return Ok(());
        }
        let (r, b) = (x.checked_add(w), y.checked_add(h));
        if r.is_none_or(|r| r > tex.width) || b.is_none_or(|b| b > tex.height) || stride < tex.width as usize * 4 || u32::try_from(stride).is_err() {
            return Err(invalid("zona fuera de la textura"));
        }
        let first = offset.checked_add(y as usize * stride + x as usize * 4).ok_or_else(|| invalid("desplazamiento"))?;
        let span = (h as usize - 1) * stride + w as usize * 4;
        shm.check_range(first, span)?;
        #[repr(C)]
        struct Box3 {
            left: u32,
            top: u32,
            front: u32,
            right: u32,
            bottom: u32,
            back: u32,
        }
        let bx = Box3 { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
        // SAFETY: UpdateSubresource (48) lee `h` filas de `w * 4` bytes con paso `stride` desde
        // `first`, rango comprobado dentro de la vista mapeada, que vive mientras `shm`. La GPU
        // solo copia bytes: que otro proceso los cambie a la vez no rompe nada en este.
        unsafe {
            com_call!(
                self.context.as_ptr(),
                48,
                fn(*mut c_void, u32, *const Box3, *const c_void, u32, u32),
                tex.tex.as_ptr(),
                0,
                &bx,
                shm.base_ptr().add(first).cast(),
                stride as u32,
                0
            )
        };
        Ok(())
    }

    /// Copia `src` en `dst` (mismo tamano).
    pub fn copy(&self, dst: &Texture, src: &Texture) -> io::Result<()> {
        if (dst.width, dst.height) != (src.width, src.height) {
            return Err(invalid("texturas de distinto tamano"));
        }
        // SAFETY: CopyResource es la posicion 47; recursos del mismo tamano y formato.
        unsafe { com_call!(self.context.as_ptr(), 47, fn(*mut c_void, *mut c_void), dst.tex.as_ptr(), src.tex.as_ptr()) };
        Ok(())
    }

    /// Rellena la textura con un color BGRA en 0..1.
    pub fn clear(&self, tex: &Texture, rgba: [f32; 4]) -> io::Result<()> {
        let rtv = self.render_target(tex)?;
        // SAFETY: ClearRenderTargetView es la posicion 50.
        unsafe { com_call!(self.context.as_ptr(), 50, fn(*mut c_void, *const f32), rtv.as_ptr(), rgba.as_ptr()) };
        Ok(())
    }

    /// Envia al controlador lo pendiente (necesario antes de que otro dispositivo lea una
    /// textura compartida sin mutex).
    pub fn flush(&self) {
        // SAFETY: Flush es la posicion 111 del contexto.
        unsafe { com_call!(self.context.as_ptr(), 111, fn(),) };
    }

    /// Lee toda la textura (BGRA, filas seguidas). Espera a que la GPU termine.
    pub fn read_back(&self, tex: &Texture) -> io::Result<Vec<u8>> {
        let mut d = self.texture_desc(tex.width, tex.height, 0)?;
        d.Usage = D3D11_USAGE_STAGING;
        d.BindFlags = 0;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        let staging = self.new_texture(&d)?;
        // SAFETY: CopyResource es la posicion 47.
        unsafe { com_call!(self.context.as_ptr(), 47, fn(*mut c_void, *mut c_void), staging.tex.as_ptr(), tex.tex.as_ptr()) };
        let mut m = MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        // SAFETY: Map es la posicion 14; lectura del subrecurso 0 de una textura de staging.
        hr_check(unsafe {
            com_call!(
                self.context.as_ptr(),
                14,
                fn(*mut c_void, u32, u32, u32, *mut MAPPED_SUBRESOURCE) -> HRESULT,
                staging.tex.as_ptr(),
                0,
                D3D11_MAP_READ,
                0,
                &mut m
            )
        })?;
        let row = tex.width as usize * 4;
        let mut out = Vec::with_capacity(row * tex.height as usize);
        if !m.pData.is_null() && m.RowPitch as usize >= row {
            for y in 0..tex.height as usize {
                // SAFETY: la vista mapeada tiene `height` filas de `RowPitch` bytes.
                out.extend_from_slice(unsafe { std::slice::from_raw_parts(m.pData.cast::<u8>().add(y * m.RowPitch as usize), row) });
            }
        }
        // SAFETY: Unmap es la posicion 15; cierra el Map anterior.
        unsafe { com_call!(self.context.as_ptr(), 15, fn(*mut c_void, u32), staging.tex.as_ptr(), 0) };
        if out.len() != row * tex.height as usize {
            return Err(io::Error::other("lectura de textura incompleta"));
        }
        Ok(out)
    }

    /// Lee el subrecurso `sub` de una textura NV12 (fotograma de un decodificador DXVA de este
    /// dispositivo): plano Y y plano UV seguidos, `width` bytes por fila. Espera a la GPU.
    pub(crate) fn read_back_nv12(&self, tex: &ComPtr, sub: u32) -> io::Result<(Vec<u8>, u32, u32)> {
        let src = desc(tex);
        if src.Format != DXGI_FORMAT_NV12
            || src.Width == 0
            || src.Height == 0
            || src.Width > MAX_TEXTURE_SIDE
            || src.Height > MAX_TEXTURE_SIDE
            || !src.Width.is_multiple_of(2)
            || !src.Height.is_multiple_of(2)
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "no es una textura NV12 admitida"));
        }
        let d = TEXTURE2D_DESC { MipLevels: 1, ArraySize: 1, SampleCount: 1, Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ, ..src };
        let d = TEXTURE2D_DESC { BindFlags: 0, MiscFlags: 0, ..d };
        let staging = self.new_texture(&d)?;
        // SAFETY: CopySubresourceRegion es la posicion 46: subrecurso `sub` del origen al 0 del
        // destino, en (0, 0), sin caja (todo). Mismo formato y tamano.
        unsafe {
            com_call!(
                self.context.as_ptr(),
                46,
                fn(*mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const c_void),
                staging.tex.as_ptr(),
                0,
                0,
                0,
                0,
                tex.as_ptr(),
                sub,
                std::ptr::null()
            )
        };
        let mut m = MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        // SAFETY: Map (14) de lectura del subrecurso 0 de una textura de staging.
        hr_check(unsafe {
            com_call!(
                self.context.as_ptr(),
                14,
                fn(*mut c_void, u32, u32, u32, *mut MAPPED_SUBRESOURCE) -> HRESULT,
                staging.tex.as_ptr(),
                0,
                D3D11_MAP_READ,
                0,
                &mut m
            )
        })?;
        let (w, h) = (src.Width as usize, src.Height as usize);
        let mut out = Vec::with_capacity(w * h * 3 / 2);
        if !m.pData.is_null() && m.RowPitch as usize >= w {
            // NV12: h filas de Y y h/2 de UV con el mismo paso.
            for y in 0..h + h / 2 {
                // SAFETY: la vista mapeada de una textura NV12 tiene h * 3 / 2 filas de RowPitch bytes.
                out.extend_from_slice(unsafe { std::slice::from_raw_parts(m.pData.cast::<u8>().add(y * m.RowPitch as usize), w) });
            }
        }
        // SAFETY: Unmap (15) del Map anterior.
        unsafe { com_call!(self.context.as_ptr(), 15, fn(*mut c_void, u32), staging.tex.as_ptr(), 0) };
        if out.len() != w * h * 3 / 2 {
            return Err(io::Error::other("lectura de textura incompleta"));
        }
        Ok((out, src.Width, src.Height))
    }

    pub(super) fn render_target(&self, tex: &Texture) -> io::Result<ComPtr> {
        let mut v = std::ptr::null_mut();
        // SAFETY: CreateRenderTargetView es la posicion 9; descripcion nula = la del recurso.
        unsafe {
            ComPtr::from_out(
                com_call!(self.device.as_ptr(), 9, fn(*mut c_void, *const c_void, *mut *mut c_void) -> HRESULT, tex.tex.as_ptr(), std::ptr::null(), &mut v),
                v,
            )
        }
    }

    /// Crea un programa con codigo ya compilado por [`compile`].
    pub fn program(&self, vertex: &[u8], pixel: &[u8]) -> io::Result<Program> {
        let (mut vs, mut ps, mut s) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: CreateVertexShader (12) y CreatePixelShader (15) validan el codigo que reciben
        // con su longitud; sin enlace de clases.
        let vs = unsafe {
            ComPtr::from_out(
                com_call!(
                    self.device.as_ptr(),
                    12,
                    fn(*const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT,
                    vertex.as_ptr().cast(),
                    vertex.len(),
                    std::ptr::null_mut(),
                    &mut vs
                ),
                vs,
            )?
        };
        // SAFETY: igual que arriba.
        let ps = unsafe {
            ComPtr::from_out(
                com_call!(
                    self.device.as_ptr(),
                    15,
                    fn(*const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT,
                    pixel.as_ptr().cast(),
                    pixel.len(),
                    std::ptr::null_mut(),
                    &mut ps
                ),
                ps,
            )?
        };
        let sd = SAMPLER_DESC {
            Filter: 0x15,
            AddressU: 3,
            AddressV: 3,
            AddressW: 3,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: 1,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        // SAFETY: CreateSamplerState es la posicion 23; filtro lineal y bordes fijos.
        let sampler = unsafe { ComPtr::from_out(com_call!(self.device.as_ptr(), 23, fn(*const SAMPLER_DESC, *mut *mut c_void) -> HRESULT, &sd, &mut s), s)? };
        Ok(Program { vs, ps, sampler })
    }

    /// Dibuja `src` escalada sobre toda `dst` con `program` (un triangulo que cubre la
    /// textura; el sombreador de vertices genera las posiciones con `SV_VertexID`).
    pub fn draw(&self, program: &Program, src: &Texture, dst: &Texture) -> io::Result<()> {
        if std::ptr::eq(src.tex.as_ptr(), dst.tex.as_ptr()) {
            return Err(invalid("origen y destino iguales"));
        }
        let mut srv = std::ptr::null_mut();
        // SAFETY: CreateShaderResourceView es la posicion 7; descripcion nula = la del recurso.
        let srv = unsafe {
            ComPtr::from_out(
                com_call!(self.device.as_ptr(), 7, fn(*mut c_void, *const c_void, *mut *mut c_void) -> HRESULT, src.tex.as_ptr(), std::ptr::null(), &mut srv),
                srv,
            )?
        };
        let rtv = self.render_target(dst)?;
        let vp = VIEWPORT { x: 0.0, y: 0.0, w: dst.width as f32, h: dst.height as f32, min_depth: 0.0, max_depth: 1.0 };
        let c = self.context.as_ptr();
        let (rtv_p, srv_p, smp_p) = (rtv.as_ptr(), srv.as_ptr(), program.sampler.as_ptr());
        let null: *mut c_void = std::ptr::null_mut();
        // SAFETY: posiciones de ID3D11DeviceContext: OMSetRenderTargets 33, RSSetViewports 44,
        // IASetInputLayout 17, IASetPrimitiveTopology 24, VSSetShader 11, PSSetShader 9,
        // PSSetShaderResources 8, PSSetSamplers 10, Draw 13. Los objetos viven durante la
        // llamada y al final se desligan para no retener la textura de origen.
        unsafe {
            com_call!(c, 33, fn(u32, *const *mut c_void, *mut c_void), 1, &rtv_p, std::ptr::null_mut());
            com_call!(c, 44, fn(u32, *const VIEWPORT), 1, &vp);
            com_call!(c, 17, fn(*mut c_void), std::ptr::null_mut());
            com_call!(c, 24, fn(u32), 4);
            com_call!(c, 11, fn(*mut c_void, *const *mut c_void, u32), program.vs.as_ptr(), std::ptr::null(), 0);
            com_call!(c, 9, fn(*mut c_void, *const *mut c_void, u32), program.ps.as_ptr(), std::ptr::null(), 0);
            com_call!(c, 8, fn(u32, u32, *const *mut c_void), 0, 1, &srv_p);
            com_call!(c, 10, fn(u32, u32, *const *mut c_void), 0, 1, &smp_p);
            com_call!(c, 13, fn(u32, u32), 3, 0);
            com_call!(c, 8, fn(u32, u32, *const *mut c_void), 0, 1, &null);
            com_call!(c, 33, fn(u32, *const *mut c_void, *mut c_void), 0, std::ptr::null(), std::ptr::null_mut());
        }
        Ok(())
    }
}

/// Sombreadores de vertices y pixeles con su muestreador.
pub struct Program {
    vs: ComPtr,
    ps: ComPtr,
    sampler: ComPtr,
}

/// Programa de copia escalada: lo minimo de un compositor.
pub const BLIT_HLSL: &str = r"
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
V vs(uint id : SV_VertexID) {
    V o;
    o.uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(o.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}
Texture2D t : register(t0);
SamplerState s : register(s0);
float4 ps(V i) : SV_Target { return t.Sample(s, i.uv); }
";

impl Program {
    /// Compila y crea el programa de copia escalada.
    pub fn blit(device: &Device) -> io::Result<Program> {
        let vs = compile(BLIT_HLSL, "vs", ShaderStage::Vertex).map_err(io::Error::other)?;
        let ps = compile(BLIT_HLSL, "ps", ShaderStage::Pixel).map_err(io::Error::other)?;
        device.program(&vs, &ps)
    }
}
