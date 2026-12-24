//! Lo que todo mensaje a un renderer pasa antes de salir (que sea valido) y por que camino va.

use rsm_protocol::ToRenderer;
use rsm_sys::ipc::{AsyncChannel, IpcError};
use std::sync::atomic::{AtomicU64, Ordering};

/// Mensajes pequenos cuyo efecto alguien espera o que nadie volvera a mandar. Sin comodin: un
/// mensaje nuevo no compila hasta que se decide por donde va.
pub fn is_control(m: &ToRenderer) -> bool {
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
        // En su orden con la entrada: quien recibe una tecla sabe ya que tiene el foco.
        | R::FrameFocus { .. }
        | R::Resize { .. }
        | R::Visibility { .. }
        | R::Zoom { .. }
        | R::Screen { .. }
        | R::GlLayers { .. }
        | R::FrameRendered { .. }
        | R::Fullscreen { .. }
        | R::FrameFullscreen { .. }
        | R::PointerLock { .. }
        | R::PictureInPicture { .. }
        | R::MediaMenu { .. }
        | R::MediaButton { .. }
        | R::SetColorScheme { .. }
        // Quien lo espera tiene mensajes parados.
        | R::MessageCredit { .. }
        // Quien sube algo grande no manda mas hasta tenerlo.
        | R::UploadCredit { .. }
        // Como mucho uno por lectura pedida, y delante de lo que se envie despues.
        | R::CookiesChanged {}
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
        | R::HistoryList { .. }
        | R::TraversalLeaving { .. }
        // No pueden adelantar al documento que congelan o descongelan.
        | R::Freeze { .. }
        | R::Thaw { .. }
        | R::Stop { .. }
        | R::Find { .. }
        | R::StopFind { .. }
        | R::Edit { .. }
        // Los pixeles van delante de la orden o la respuesta que los describe.
        | R::ClipboardPixels { .. }
        | R::ClipboardReply { .. }
        // `Context` llega antes que su documento.
        | R::WindowState { .. }
        | R::Credentials { .. }
        | R::Device { .. }
        | R::AutofillFill { .. }
        | R::TestEval { .. }
        | R::FrameLoaded { .. }
        | R::FrameKept { .. }
        | R::FrameMessage { .. }
        | R::PortMessage { .. }
        // En orden con el mensaje del que es trozo.
        | R::MessagePart { .. }
        | R::Broadcast { .. }
        | R::Locks { .. }
        | R::PermissionReply { .. }
        // Detras de su `ScriptContext`, que dice lo mismo.
        | R::PermissionStates { .. }
        | R::Capture { .. }
        | R::CookieReply { .. }
        | R::StorageReply { .. }
        // Detras del contexto de los documentos a los que cuenta lo que cambio despues.
        | R::StorageChanged { .. }
        | R::Idb { .. }
        | R::Cache { .. }
        // El arranque del hilo va detras de su documento, y sus mensajes en orden.
        | R::ServiceWorker { .. }
        | R::StartServiceWorker { .. }
        // Lo mismo: el arranque, sus conexiones y los `error`, en orden con sus mensajes.
        | R::StartSharedWorker { .. }
        | R::SharedWorkerConnect { .. }
        // Delante del mensaje que los trae.
        | R::PortsArrive { .. }
        | R::SharedWorkerError { .. }
        | R::NetResponse { .. }
        | R::NetData { .. }
        | R::NetBlocked { .. }
        | R::WsOpened { .. }
        | R::WsMessage { .. }
        | R::WsPart { .. }
        | R::WsSent { .. }
        // Antes que la respuesta de su peticion.
        | R::UploadSent { .. }
        | R::WsFailed { .. }
        | R::WsClosed { .. }
        // Lo elegido y lo leido: en orden con los demas datos (quien espera lo leido lo recibe
        // del hilo lector).
        | R::FileChosen { .. }
        | R::FileData { .. }
        // El siguiente fotograma lo vuelve a pedir; las de WebGL se reenvian solas.
        | R::FrameTick { .. }
        | R::Gl { .. } => false,
    }
}

/// Mensajes que no salieron porque el renderer los habria rechazado.
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// Si `m` se puede mandar. El renderer termina al leer uno que no pasa su validacion, asi que es un
/// fallo del navegador: con `strict` (compilacion de depuracion) se detiene aqui con el motivo; sin
/// el, no sale, se cuenta y se dice.
fn sendable(m: &ToRenderer, strict: bool) -> bool {
    let Err(e) = m.validate() else { return true };
    assert!(!strict, "mensaje al renderer no valido: {e}");
    let n = REFUSED.fetch_add(1, Ordering::Relaxed) + 1;
    eprintln!("rsmium: mensaje al renderer descartado por no valido ({n} desde el arranque): {e}");
    false
}

/// [`sendable`] para lo que se manda sin pasar por aqui.
pub fn checked(m: &ToRenderer) -> bool {
    sendable(m, cfg!(debug_assertions))
}

/// Encola `m` sin bloquear, por el camino que le toca. Para los hilos, que solo mandan controles.
pub fn post(chan: &AsyncChannel, m: &ToRenderer) -> Result<(), IpcError> {
    if !checked(m) {
        return Ok(());
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_protocol::{Bytes, limits};

    /// Un mensaje que el renderer rechazaria no sale, y se cuenta.
    #[test]
    fn a_message_the_renderer_would_refuse_is_not_sent() {
        let bad = ToRenderer::FontData { file: limits::MAX_FONT_FILES, shared: None, frozen: false };
        let before = REFUSED.load(Ordering::Relaxed);
        assert!(!sendable(&bad, false));
        assert!(REFUSED.load(Ordering::Relaxed) > before);
        assert!(sendable(&data(1 << 16), true));
    }

    fn data(len: usize) -> ToRenderer {
        ToRenderer::NetData { page: 1, request: 1, data: Bytes(vec![0; len]) }
    }
}
