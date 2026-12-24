//! Llamadas al sistema operativo: FFI propia a Win32 tras APIs seguras (uno de los crates con unsafe)
pub mod alloc;
pub mod capture;
pub mod crypto;
pub mod gamepad;
pub mod gpu;
pub mod ipc;
pub mod location;
pub mod media;
pub mod net;
pub mod process;
pub mod replace;
pub mod sandbox;
pub mod scratch;
pub mod sensors;
pub mod system;
pub mod time;
pub mod tls;
mod w32;
pub mod wait;
pub mod webauthn;
pub mod window;
#[cfg(windows)]
mod winrt;
