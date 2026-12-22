//! Como le llegan a un renderer los mensajes del navegador, por su canal y sin bloquear nunca la
//! interfaz:
//!
//! - los **datos en bloque** de la red ([`broker::send`]) solo se encolan mientras lo pendiente no
//!   llegue a [`BULK_CEILING`], y esperan en su hilo;
//! - los **controles**, pequenos y que nadie repite, entran tambien con la cola llena
//!   ([`AsyncChannel::send_control`]);
//! - el renderer que **no recoge** se expulsa.
//!
//! [`broker::send`]: super::broker::send

use super::{PageEvent, Processes, storage_out};
use rsm_protocol::ToRenderer;
use rsm_sys::ipc::{AsyncChannel, IpcError};

/// Techo de la cola del canal para los datos en bloque. Queda por debajo de la parte de IndexedDB
/// y Cache Storage ([`storage_out::CHANNEL_SHARE`]): con el mismo techo, una descarga que sature el
/// canal no les dejaria sitio nunca.
pub(crate) const BULK_CEILING: usize = storage_out::CHANNEL_SHARE / 2;

const NOT_READING: &str = "el renderer no recoge sus mensajes";

/// Mensajes pequenos cuyo efecto alguien espera o que nadie volvera a mandar. Sin comodin: un
/// mensaje nuevo no compila hasta que se decide por donde va.
fn is_control(m: &ToRenderer) -> bool {
    use ToRenderer as R;
    match m {
        R::Ping { .. }
        | R::Shutdown {}
        | R::FontData { .. }
        | R::MediaFormats { .. }
        | R::MediaEvent { .. }
        | R::CreatePage { .. }
        | R::ClosePage { .. }
        | R::Surface { .. }
        | R::SurfaceAck { .. }
        | R::Input { .. }
        | R::Resize { .. }
        | R::Visibility { .. }
        | R::Zoom { .. }
        | R::Screen { .. }
        | R::GlLayers { .. }
        | R::FrameRendered { .. }
        | R::Fullscreen { .. }
        | R::FrameFullscreen { .. }
        | R::SetColorScheme { .. }
        | R::Freeze { .. }
        | R::Thaw { .. }
        | R::BeforeUnload { .. }
        // Hay script parado esperandola.
        | R::DialogReply { .. } => true,
        // El de una peticion rechazada: no hay datos suyos que no deba adelantar.
        R::NetEnd { error, body, .. } => error.is_some() && body.is_none(),
        // Documentos, datos y respuestas: en su orden y sin reserva.
        R::Init { .. }
        | R::Environment { .. }
        | R::ScriptContext { .. }
        | R::FrameContext { .. }
        | R::FrameTree { .. }
        | R::LoadDocument { .. }
        | R::DocumentData { .. }
        | R::DocumentTiming { .. }
        | R::DocumentEnd { .. }
        | R::RestoreSameDocument { .. }
        | R::Stop { .. }
        | R::Find { .. }
        | R::StopFind { .. }
        | R::Edit { .. }
        | R::AutofillFill { .. }
        | R::TestEval { .. }
        | R::FrameLoaded { .. }
        | R::FrameMessage { .. }
        | R::PortMessage { .. }
        | R::Broadcast { .. }
        | R::Locks { .. }
        | R::PermissionReply { .. }
        | R::CookieReply { .. }
        | R::StorageReply { .. }
        | R::Idb { .. }
        | R::Cache { .. }
        | R::NetResponse { .. }
        | R::NetData { .. }
        | R::NetBlocked { .. }
        | R::WsOpened { .. }
        | R::WsMessage { .. }
        | R::WsSent { .. }
        | R::WsFailed { .. }
        | R::WsClosed { .. }
        // El siguiente fotograma lo vuelve a pedir; las de WebGL se reenvian solas.
        | R::FrameTick { .. }
        | R::Gl { .. } => false,
    }
}

/// Encola `m` sin bloquear, por el camino que le toca.
pub(crate) fn post(chan: &AsyncChannel, m: &ToRenderer) -> Result<(), IpcError> {
    let bytes = m.encode();
    if !is_control(m) {
        return chan.send(bytes);
    }
    match chan.send_control(bytes.clone()) {
        // Un texto de entrada muy largo no cabe como control: va como los demas, sin partirlo.
        Err(IpcError::TooLarge { .. }) => chan.send(bytes),
        r => r,
    }
}

impl Processes {
    /// Expulsa a los renderers que dejaron de recoger sus mensajes.
    pub(super) fn evict_unread(&mut self, out: &mut Vec<PageEvent>) {
        let unread: Vec<u32> = self.hosts.iter().filter(|(_, h)| h.chan.stalled()).map(|(&id, _)| id).collect();
        for id in unread {
            self.violation(id, NOT_READING.into(), out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::broker;
    use super::*;
    use rsm_protocol::{Bytes, ColorScheme, InputEvent, NetErrorCode};
    use rsm_sys::ipc::{Channel, Limits, Patience};
    use std::time::{Duration, Instant};

    /// Un canal con los topes del navegador y su otro extremo, que no lee.
    fn unread() -> (AsyncChannel, Channel) {
        let limits = Limits { max_message: 8 << 20, max_queued_bytes: 64 << 20, write_timeout: None, read_timeout: None };
        let (a, b) = Channel::pair_with(limits).unwrap();
        (a.spawn(|_| {}).unwrap(), b)
    }

    fn data(len: usize) -> ToRenderer {
        ToRenderer::NetData { page: 1, request: 1, data: Bytes(vec![0; len]) }
    }

    #[test]
    fn los_controles_entran_con_la_cola_llena() {
        let (a, _b) = unread();
        for _ in 0..8 {
            a.send(vec![0; 8 << 20]).unwrap();
        }
        let controls = [
            ToRenderer::Ping { seq: 1 },
            ToRenderer::Shutdown {},
            ToRenderer::CreatePage { page: 1, width: 1, height: 1, scale: 1.0, zoom: 1.0, visible: true },
            ToRenderer::ClosePage { page: 1 },
            ToRenderer::Surface { page: 1, surface: 1, handle: 1, width: 1, height: 1 },
            ToRenderer::SurfaceAck { page: 1, surface: 1, buffer: 0 },
            ToRenderer::Input { page: 1, event: InputEvent::MouseLeave {} },
            ToRenderer::Resize { page: 1, width: 1, height: 1, scale: 1.0 },
            ToRenderer::Visibility { page: 1, visible: false },
            ToRenderer::SetColorScheme { scheme: ColorScheme::Dark },
            ToRenderer::Freeze { page: 1 },
            ToRenderer::Thaw { page: 1 },
            ToRenderer::BeforeUnload { page: 1, request: 1 },
            ToRenderer::DialogReply { page: 1, dialog: 1, accepted: true, text: None },
            ToRenderer::Fullscreen { page: 1, doc: 1, request: 0, on: false },
            ToRenderer::FrameFullscreen { page: 1, doc: 1, frame: 1, on: false },
            ToRenderer::NetEnd { page: 1, request: 1, error: Some(NetErrorCode::Blocked), body: None },
        ];
        for m in &controls {
            assert!(post(&a, m).is_ok(), "{m:?}");
        }
        // Los datos, lo que va en orden detras de ellos y el texto que no cabe como control, no.
        let others = [
            data(1),
            ToRenderer::DocumentEnd { page: 1, doc: 1, error: None },
            ToRenderer::NetEnd { page: 1, request: 1, error: None, body: None },
            ToRenderer::Input { page: 1, event: InputEvent::Text { text: "a".repeat(8 << 10) } },
        ];
        for m in &others {
            assert!(matches!(post(&a, m), Err(IpcError::QueueFull)), "{m:?}");
        }
        assert!(!a.stalled());
    }

    #[test]
    fn una_descarga_deja_sitio_al_almacen() {
        let (a, _b) = unread();
        let mut sent = 0;
        // Con la espera ya agotada, `send` falla en cuanto no tiene sitio.
        let spent = || {
            let mut p = Patience::new(Instant::now());
            p.round(Duration::from_secs(3600), Instant::now());
            Some(p)
        };
        while broker::send(&a, &data(1 << 20), &mut spent()) {
            sent += 1;
            assert!(sent < 64);
        }
        assert!(a.queued_bytes() < BULK_CEILING + (2 << 20), "{}", a.queued_bytes());
        let mut out = storage_out::StorageOut::default();
        out.push_idb(rsm_idb::Client { host: 1, page: 1, doc: 1, ctx: 0 }, vec![7; 10]);
        out.pump(&a);
        assert!(out.is_empty(), "el almacen no tiene sitio");
    }
}
