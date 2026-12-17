//! Unico crate con unsafe: FFI propia a Win32 tras APIs seguras
pub mod crypto;
pub mod gpu;
pub mod tls;
pub mod ipc;
pub mod media;
pub mod process;
pub mod sandbox;
#[cfg(target_arch = "x86_64")]
pub mod simd;
pub mod system;
pub mod time;
pub mod window;
mod w32;
