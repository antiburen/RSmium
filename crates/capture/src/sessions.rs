//! Las peticiones de `getUserMedia`, desde que llegan hasta que su flujo se cierra, siempre en
//! este orden: permiso, indicador a la vista y solo entonces abrir el dispositivo.
//!
//! Aqui no hay paginas ni interfaz: cada documento es una clave `K`, y lo que haya que hacer
//! fuera (preguntar, poner el indicador, contestar a la pagina) sale como [`Act`].

use crate::broker::StreamEvent;
use crate::listing::Listing;
use crate::{CaptureError, Device};
use rsm_protocol::capture::MAX_STREAMS;
use std::collections::HashMap;
use std::hash::Hash;

/// Lo que tiene que hacer quien usa [`Sessions`].
#[derive(Debug, PartialEq)]
pub enum Act<K> {
    /// Preguntar al usuario (o contestar con lo ya decidido) y decirlo con [`Sessions::answer`].
    Ask {
        who: K,
        token: u64,
    },
    /// Poner el indicador y decir con [`Sessions::indicated`] si se ve.
    Indicate {
        who: K,
        token: u64,
    },
    /// El flujo `stream` ya captura de `device`: se le puede dar a su documento.
    Opened {
        who: K,
        request: u32,
        stream: u32,
        device: Device,
    },
    Failed {
        who: K,
        request: u32,
        error: CaptureError,
    },
    /// El flujo se cerro sin que su documento lo pidiera.
    Ended {
        who: K,
        stream: u32,
    },
    /// `who` ya no captura ni esta por hacerlo: su indicador sobra.
    Idle {
        who: K,
    },
}

enum State {
    Asking,
    /// Permitido; falta la lista de dispositivos. `asked`: ya se pidio.
    Listing {
        asked: bool,
    },
    Indicating {
        device: Device,
    },
    Opening {
        stream: u32,
        device: Device,
    },
    Live {
        stream: u32,
    },
}

struct Session<K> {
    who: K,
    request: u32,
    exact: String,
    ideal: String,
    /// El de su pregunta, que comparte con las que llegaron mientras estaba sin contestar.
    token: u64,
    state: State,
}

/// El indicador de un documento.
struct Indicator {
    token: u64,
    /// La interfaz confirmo que se ve.
    shown: bool,
}

pub struct Sessions<K> {
    list: Vec<Session<K>>,
    indicators: HashMap<K, Indicator>,
    last: u64,
}

impl<K> Default for Sessions<K> {
    fn default() -> Sessions<K> {
        Sessions { list: Vec::new(), indicators: HashMap::new(), last: 0 }
    }
}

impl<K: Copy + Eq + Hash> Sessions<K> {
    /// `getUserMedia` de `who`. `exact` e `ideal`: el `deviceId` pedido asi, o vacio.
    pub fn start(&mut self, who: K, request: u32, exact: String, ideal: String) -> Vec<Act<K>> {
        if self.list.iter().filter(|s| s.who == who).count() >= MAX_STREAMS {
            return vec![Act::Failed { who, request, error: CaptureError::NotReadable }];
        }
        // Una sola pregunta a la vez por documento.
        let asking = self.list.iter().find(|s| s.who == who && matches!(s.state, State::Asking)).map(|s| s.token);
        let (token, acts) = match asking {
            Some(token) => (token, Vec::new()),
            None => {
                self.last += 1;
                (self.last, vec![Act::Ask { who, token: self.last }])
            }
        };
        self.list.push(Session { who, request, exact, ideal, token, state: State::Asking });
        acts
    }

    /// El documento de la pregunta `token`, si sigue sin contestar.
    pub fn asking(&self, token: u64) -> Option<K> {
        self.list.iter().find(|s| s.token == token && matches!(s.state, State::Asking)).map(|s| s.who)
    }

    /// Si no hay nada pedido ni abierto.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty() && self.indicators.is_empty()
    }

    /// La respuesta a la pregunta `token`.
    pub fn answer(&mut self, token: u64, granted: bool) -> Vec<Act<K>> {
        let mut acts = Vec::new();
        self.list.retain_mut(|s| {
            if s.token != token || !matches!(s.state, State::Asking) {
                return true;
            }
            if granted {
                s.state = State::Listing { asked: false };
            } else {
                acts.push(Act::Failed { who: s.who, request: s.request, error: CaptureError::NotAllowed });
            }
            granted
        });
        acts
    }

    /// La interfaz dice si el indicador `token` se ve. Solo si se ve se abre algo.
    pub fn indicated(&mut self, token: u64, shown: bool, listing: &mut Listing<K>) -> Vec<Act<K>> {
        let Some((&who, indicator)) = self.indicators.iter_mut().find(|(_, i)| i.token == token) else { return Vec::new() };
        let mut acts = Vec::new();
        if shown {
            indicator.shown = true;
            self.open(who, listing, &mut acts);
        } else {
            self.indicators.remove(&who);
            self.list.retain(|s| {
                let waiting = s.who == who && matches!(s.state, State::Indicating { .. });
                if waiting {
                    acts.push(Act::Failed { who, request: s.request, error: CaptureError::NotAllowed });
                }
                !waiting
            });
        }
        self.idle(&mut acts);
        acts
    }

    /// Abre lo que `who` tenga esperando al indicador, que ya se ve.
    fn open(&mut self, who: K, listing: &mut Listing<K>, acts: &mut Vec<Act<K>>) {
        self.list.retain_mut(|s| {
            let State::Indicating { device } = &s.state else { return true };
            if s.who != who {
                return true;
            }
            match listing.open(&device.system_id) {
                Ok(stream) => {
                    s.state = State::Opening { stream, device: device.clone() };
                    true
                }
                Err(_) => {
                    acts.push(Act::Failed { who, request: s.request, error: CaptureError::NotReadable });
                    false
                }
            }
        });
    }

    /// Lo que haya cambiado en el proceso de captura: hay que llamarlo despues de
    /// [`Listing::poll`]. `select`: el dispositivo de la lista que le toca a un documento, con el
    /// `deviceId` pedido `exact` e `ideal`.
    pub fn advance(&mut self, listing: &mut Listing<K>, select: impl Fn(K, &[Device], &str, &str) -> Result<Device, CaptureError>) -> Vec<Act<K>> {
        let mut acts = Vec::new();
        for (stream, event) in listing.broker().take_stream_events() {
            self.stream_event(stream, event, &mut acts);
        }
        let mut chosen = Vec::new();
        self.list.retain_mut(|s| {
            let State::Listing { asked } = &mut s.state else { return true };
            let known = match *asked {
                false => listing.current().map(|(_, list)| list.as_slice()),
                true => listing.latest(),
            };
            let Some(devices) = known else {
                // Sin lista y sin lectura en curso tras pedirla: no se pudo leer.
                let lost = *asked && !listing.broker().reading();
                if lost {
                    acts.push(Act::Failed { who: s.who, request: s.request, error: CaptureError::NotReadable });
                } else {
                    listing.read();
                    *asked = true;
                }
                return !lost;
            };
            match select(s.who, devices, &s.exact, &s.ideal) {
                Ok(device) => {
                    s.state = State::Indicating { device };
                    chosen.push(s.who);
                    true
                }
                Err(error) => {
                    acts.push(Act::Failed { who: s.who, request: s.request, error });
                    false
                }
            }
        });
        for who in chosen {
            match self.indicators.get(&who) {
                Some(i) if i.shown => self.open(who, listing, &mut acts),
                Some(_) => {}
                None => {
                    self.last += 1;
                    self.indicators.insert(who, Indicator { token: self.last, shown: false });
                    acts.push(Act::Indicate { who, token: self.last });
                }
            }
        }
        self.idle(&mut acts);
        acts
    }

    fn stream_event(&mut self, stream: u32, event: StreamEvent, acts: &mut Vec<Act<K>>) {
        let found = self.list.iter().position(|s| match s.state {
            State::Opening { stream: id, .. } | State::Live { stream: id } => id == stream,
            _ => false,
        });
        let Some(at) = found else { return };
        let (who, request) = (self.list[at].who, self.list[at].request);
        match (event, &self.list[at].state) {
            (StreamEvent::Started, State::Opening { device, .. }) => {
                acts.push(Act::Opened { who, request, stream, device: device.clone() });
                self.list[at].state = State::Live { stream };
            }
            (StreamEvent::Started, _) => {}
            (event, state) => {
                acts.push(match state {
                    State::Live { .. } => Act::Ended { who, stream },
                    _ => {
                        let denied = event == StreamEvent::Failed { denied: true };
                        let error = if denied { CaptureError::NotAllowed } else { CaptureError::NotReadable };
                        Act::Failed { who, request, error }
                    }
                });
                self.list.remove(at);
            }
        }
    }

    /// El documento `who` ya no usa el flujo `stream`.
    pub fn stop(&mut self, who: K, stream: u32, listing: &mut Listing<K>) -> Vec<Act<K>> {
        let found = self.list.iter().position(|s| s.who == who && matches!(s.state, State::Live { stream: id } if id == stream));
        if let Some(at) = found {
            self.list.remove(at);
            listing.broker().close(stream);
        }
        let mut acts = Vec::new();
        self.idle(&mut acts);
        acts
    }

    /// Cierra todo lo de los documentos que cumplen `which` (permiso revocado, detenido por el
    /// usuario): lo abierto acaba y lo pendiente falla.
    pub fn revoke(&mut self, which: impl Fn(K) -> bool, listing: Option<&mut Listing<K>>) -> Vec<Act<K>> {
        let mut acts = Vec::new();
        let mut streams = Vec::new();
        self.list.retain(|s| {
            if !which(s.who) {
                return true;
            }
            let (who, request) = (s.who, s.request);
            match s.state {
                State::Live { stream } => {
                    streams.push(stream);
                    acts.push(Act::Ended { who, stream });
                }
                State::Opening { stream, .. } => {
                    streams.push(stream);
                    acts.push(Act::Failed { who, request, error: CaptureError::NotAllowed });
                }
                _ => acts.push(Act::Failed { who, request, error: CaptureError::NotAllowed }),
            }
            false
        });
        if let Some(listing) = listing {
            for stream in streams {
                listing.broker().close(stream);
            }
        }
        self.idle(&mut acts);
        acts
    }

    /// Olvida los documentos que ya no estan (navegaron, se cerraron, cayo su proceso) y cierra
    /// sus flujos.
    pub fn retain(&mut self, alive: impl Fn(K) -> bool, listing: Option<&mut Listing<K>>) -> Vec<Act<K>> {
        let mut acts = self.revoke(|who| !alive(who), listing);
        // A quien no esta no hay que contestarle.
        acts.retain(|a| matches!(a, Act::Idle { .. }));
        acts
    }

    /// Quita los indicadores que sobran.
    fn idle(&mut self, acts: &mut Vec<Act<K>>) {
        let list = &self.list;
        self.indicators.retain(|who, _| {
            let used = list.iter().any(|s| s.who == *who && !matches!(s.state, State::Asking));
            if !used {
                acts.push(Act::Idle { who: *who });
            }
            used
        });
    }

    /// Si algun documento que cumple `which` tiene el indicador puesto.
    pub fn indicating(&self, which: impl Fn(K) -> bool) -> bool {
        self.indicators.keys().any(|&who| which(who))
    }

    /// Los flujos de `who` que estan capturando.
    pub fn live(&self, who: K) -> impl Iterator<Item = u32> + '_ {
        self.list.iter().filter(move |s| s.who == who).filter_map(|s| match s.state {
            State::Live { stream } => Some(stream),
            _ => None,
        })
    }
}
