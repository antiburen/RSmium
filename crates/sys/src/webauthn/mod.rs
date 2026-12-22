//! Claves de acceso (WebAuthn): lo que se le pide a un autenticador y lo que responde.
//!
//! El proveedor esta detras de [`Authenticator`]. El de Windows ([`system`]) usa
//! `webauthn.dll`, cuyo dialogo es del sistema; las pruebas ponen otro. Quien llama ya ha
//! decidido el origen, el `rp.id` y el `clientDataJSON`: aqui no se comprueba nada de eso.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

#[cfg(windows)]
mod system;

/// Transportes de un autenticador (los bits de `webauthn.h`).
pub const TRANSPORT_USB: u32 = 0x1;
pub const TRANSPORT_NFC: u32 = 0x2;
pub const TRANSPORT_BLE: u32 = 0x4;
pub const TRANSPORT_INTERNAL: u32 = 0x10;
pub const TRANSPORT_HYBRID: u32 = 0x20;
pub const TRANSPORT_SMART_CARD: u32 = 0x40;

/// Cuanto pide el sitio algo que el autenticador puede hacer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requirement {
    Required,
    Preferred,
    Discouraged,
}

/// Que autenticador se admite al registrar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attachment {
    Any,
    Platform,
    CrossPlatform,
}

/// Atestacion que pide el sitio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conveyance {
    None,
    Indirect,
    Direct,
}

/// Credencial ya conocida (para excluirla o para limitar con cuales se puede firmar).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    pub id: Vec<u8>,
    /// Bits `TRANSPORT_*` por donde se la puede buscar.
    pub transports: u32,
}

/// Alta de una credencial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MakeRequest {
    pub rp_id: String,
    pub rp_name: String,
    pub user_id: Vec<u8>,
    pub user_name: String,
    pub user_display_name: String,
    /// Algoritmos COSE por orden de preferencia.
    pub algorithms: Vec<i32>,
    pub client_data_json: Vec<u8>,
    pub timeout_ms: u32,
    pub attachment: Attachment,
    pub resident_key: Requirement,
    pub user_verification: Requirement,
    pub attestation: Conveyance,
    pub exclude: Vec<Credential>,
    /// Perfil que no deja rastro: el sistema avisa de que la clave si queda.
    pub private_mode: bool,
}

/// Firma con una credencial existente.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GetRequest {
    pub rp_id: String,
    pub client_data_json: Vec<u8>,
    pub timeout_ms: u32,
    pub allow: Vec<Credential>,
    pub user_verification: Requirement,
    pub private_mode: bool,
}

/// Credencial recien creada.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attested {
    pub credential_id: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub attestation_object: Vec<u8>,
    /// Transporte usado (un bit `TRANSPORT_*`, o 0 si no se sabe).
    pub used_transport: u32,
    /// Todos los transportes del autenticador, si el sistema los dice.
    pub transports: Option<u32>,
    /// La clave se puede encontrar sin dar su id, si el sistema lo dice.
    pub resident_key: Option<bool>,
}

/// Firma obtenida.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Asserted {
    pub credential_id: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub signature: Vec<u8>,
    /// Vacio si el autenticador no lo devuelve.
    pub user_handle: Vec<u8>,
    pub used_transport: u32,
}

/// Por que no hubo resultado (las clases de error que distingue Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// El usuario cancelo, se acabo el tiempo o no hay autenticador.
    NotAllowed,
    /// El autenticador ya tiene una de las credenciales excluidas.
    InvalidState,
    Constraint,
    NotSupported,
    Unknown,
}

/// Ventana a la que se ata el dialogo del sistema.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Owner(pub(crate) usize);

impl Owner {
    /// Sin ventana: el proveedor de Windows no muestra nada y falla.
    pub const NONE: Owner = Owner(0);
}

type Hook = Box<dyn Fn() + Send>;

#[derive(Default)]
struct CancelState {
    cancelled: AtomicBool,
    hook: Mutex<Option<Hook>>,
}

/// Permite abortar desde otro hilo una operacion en marcha.
#[derive(Clone, Default)]
pub struct Cancel(Arc<CancelState>);

impl Cancel {
    pub fn cancel(&self) {
        let hook = self.0.hook.lock().unwrap_or_else(PoisonError::into_inner);
        self.0.cancelled.store(true, Ordering::SeqCst);
        if let Some(h) = hook.as_ref() {
            h();
        }
    }

    pub fn cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::SeqCst)
    }

    /// El proveedor deja aqui como abortar la llamada que va a hacer. `None` si ya se cancelo
    /// y no debe hacerla. Al soltar el resultado se olvida.
    pub fn arm(&self, hook: impl Fn() + Send + 'static) -> Option<Armed<'_>> {
        let mut slot = self.0.hook.lock().unwrap_or_else(PoisonError::into_inner);
        if self.cancelled() {
            return None;
        }
        *slot = Some(Box::new(hook));
        Some(Armed(self))
    }
}

/// Mientras vive, [`Cancel::cancel`] llama al aviso del proveedor.
pub struct Armed<'a>(&'a Cancel);

impl Drop for Armed<'_> {
    fn drop(&mut self) {
        *self.0.0.hook.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// Un proveedor de claves de acceso. Las dos operaciones bloquean hasta que el usuario
/// responde: se llaman desde un hilo propio.
pub trait Authenticator: Send + Sync + std::fmt::Debug {
    /// Hay un autenticador integrado que verifica al usuario (Windows Hello) y se puede usar
    /// desde un perfil de esta clase.
    fn platform_available(&self, private_mode: bool) -> bool;

    fn make_credential(&self, owner: Owner, req: &MakeRequest, cancel: &Cancel) -> Result<Attested, Failure>;

    fn get_assertion(&self, owner: Owner, req: &GetRequest, cancel: &Cancel) -> Result<Asserted, Failure>;
}

/// El proveedor del sistema, o `None` si no lo tiene (sin `webauthn.dll` o demasiado antigua).
pub fn system() -> Option<Arc<dyn Authenticator>> {
    #[cfg(windows)]
    {
        system::WindowsAuthenticator::load().map(|a| Arc::new(a) as Arc<dyn Authenticator>)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn cancelling_calls_the_armed_hook_once_and_blocks_later_arming() {
        let c = Cancel::default();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let armed = c.arm(move || {
            h.fetch_add(1, Ordering::SeqCst);
        });
        assert!(armed.is_some());
        c.cancel();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        drop(armed);
        c.cancel();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(c.cancelled());
        assert!(c.arm(|| {}).is_none());
    }
}
