//! Comunicacion entre procesos: canal duplex enmarcado sobre una tuberia con nombre y
//! memoria compartida.
//!
//! Formato de trama: longitud `u32` little-endian seguida de los bytes del mensaje. El
//! receptor nunca reserva memoria segun la longitud declarada: crece por bloques a medida
//! que llegan los datos y corta en [`Limits::max_message`].

mod channel;
mod shm;

pub use channel::{AsyncChannel, Channel, IpcError, Limits, Patience};
pub use shm::{FrozenMemory, SharedAccess, SharedHandle, SharedMemory};

pub(crate) use channel::pipe_pair;
