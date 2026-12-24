//! La lista de dispositivos que se tiene y quien la espera: cuando hay que volver a leerla y a
//! quien hay que contestar o avisar (`devicechange`). Lo que cada documento puede ver lo decide
//! quien lo usa; aqui cada uno es solo una clave `K`.

use crate::Device;
use crate::broker::{Broker, Reading, Waker};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::time::{Duration, Instant};

/// Cuanto vale la lista leida mientras no se avise de cambios.
const FRESH: Duration = Duration::from_secs(2);
/// `enumerateDevices` a la espera de la lista, como mucho: las de mas se contestan vacias.
const MAX_WAITING: usize = 256;

/// Las clases que un documento puede ver: (audio, video).
pub type Exposure = (bool, bool);

/// Lo que hay que mandar tras un [`Listing::poll`].
pub struct Update<K> {
    /// `enumerateDevices` que se contestan ya con `devices`: (quien, peticion).
    pub answers: Vec<(K, u32)>,
    /// Quienes esperan `devicechange` y quiza tengan que oirlo, cada uno con lo que podia ver
    /// cuando cambio la lista: lo oye si lo que ve de `before` y de `devices` difiere.
    pub changed: Vec<(K, Exposure)>,
    pub devices: Vec<Device>,
    pub before: Vec<Device>,
}

pub struct Listing<K> {
    broker: Broker,
    waker: Waker,
    /// La ultima lista leida: (generacion, cuando, dispositivos).
    list: Option<(u64, Instant, Vec<Device>)>,
    /// Con la que se compara para `devicechange`, mientras alguien lo espere: (generacion,
    /// dispositivos). Aparte de la anterior, que cualquier `enumerateDevices` renueva.
    announced: Option<(u64, Vec<Device>)>,
    /// `enumerateDevices` sin contestar.
    waiting: Vec<(K, u32)>,
    /// Quienes esperan `devicechange`.
    watchers: HashSet<K>,
    /// Lo que cada uno podia ver cuando cambio la lista: se juzga con eso, aunque el permiso
    /// cambie mientras se lee la nueva.
    noticed: HashMap<K, Exposure>,
    /// Generacion cuya lectura fallo: no se repite por su cuenta.
    failed: Option<u64>,
}

impl<K: Copy + Eq + Hash> Listing<K> {
    /// `waker` avisa, desde otro hilo, de que hay que llamar a [`Listing::poll`].
    pub fn new(broker: Broker, waker: Waker) -> Listing<K> {
        Listing { broker, waker, list: None, announced: None, waiting: Vec::new(), watchers: HashSet::new(), noticed: HashMap::new(), failed: None }
    }

    /// El proceso de captura, para abrir y cerrar flujos: es el mismo que da la lista.
    pub fn broker(&mut self) -> &mut Broker {
        &mut self.broker
    }

    /// Pide la lista sin que nadie espere una respuesta: se mira despues con [`Listing::latest`].
    pub fn read(&mut self) {
        self.broker.read(&self.waker);
    }

    /// Lo mismo que [`Broker::open`], avisando a quien lleva esta lista.
    pub fn open(&mut self, device: &str) -> std::io::Result<u32> {
        self.broker.open(device, &self.waker)
    }

    /// La ultima lista leida, si no ha cambiado desde entonces (por vieja que sea).
    pub fn latest(&self) -> Option<&[Device]> {
        let now = self.broker.generation();
        self.list.as_ref().filter(|l| l.0 == now).map(|l| l.2.as_slice())
    }

    /// Pruebas: cambia las camaras de la fuente inventada.
    pub fn simulate_cameras(&mut self, count: u32) {
        self.broker.simulate_cameras(count);
    }

    /// La ultima lista leida, si sigue valiendo: (generacion, dispositivos).
    pub(crate) fn current(&self) -> Option<(u64, &Vec<Device>)> {
        let now = self.broker.generation();
        self.list.as_ref().filter(|l| l.0 == now && l.1.elapsed() < FRESH).map(|l| (l.0, &l.2))
    }

    /// `enumerateDevices` de `who`. Devuelve la lista si se puede contestar ya; si no, la
    /// respuesta llega con [`Listing::poll`].
    pub fn enumerate(&mut self, who: K, request: u32) -> Option<Vec<Device>> {
        if let Some((_, list)) = self.current() {
            return Some(list.clone());
        }
        if self.waiting.len() >= MAX_WAITING {
            return Some(Vec::new());
        }
        self.waiting.push((who, request));
        self.broker.read(&self.waker);
        None
    }

    /// `who` quiere saber cuando cambia la lista.
    pub fn watch(&mut self, who: K) {
        self.watchers.insert(who);
        if self.announced.is_some() {
            return;
        }
        // La lista de ahora, para saber despues si cambia.
        match self.current().map(|(generation, list)| (generation, list.clone())) {
            Some(known) => self.announced = Some(known),
            None => self.broker.read(&self.waker),
        }
    }

    /// Olvida a quienes ya no estan.
    pub fn retain(&mut self, alive: impl Fn(&K) -> bool) {
        self.waiting.retain(|(who, _)| alive(who));
        self.watchers.retain(&alive);
        self.noticed.retain(|who, _| alive(who));
        if self.watchers.is_empty() {
            self.announced = None;
        }
    }

    /// Recoge la lectura que haya acabado y pide la siguiente si la lista cambio y alguien espera
    /// `devicechange`. `exposure`: lo que cada uno puede ver ahora.
    pub fn poll(&mut self, exposure: impl Fn(K) -> Exposure) -> Update<K> {
        let mut update = Update { answers: Vec::new(), changed: Vec::new(), devices: Vec::new(), before: Vec::new() };
        if let Some(reading) = self.broker.poll() {
            self.read_done(reading, &exposure, &mut update);
        }
        let generation = self.broker.generation();
        if self.announced.as_ref().is_none_or(|a| a.0 == generation) {
            self.noticed.clear();
        } else if self.failed != Some(generation) {
            for &who in &self.watchers {
                self.noticed.entry(who).or_insert_with(|| exposure(who));
            }
            self.broker.read(&self.waker);
        }
        update
    }

    /// Ha llegado una lista, o no: entonces quien la esperaba recibe una vacia.
    fn read_done(&mut self, reading: Reading, exposure: &impl Fn(K) -> Exposure, update: &mut Update<K>) {
        update.answers = std::mem::take(&mut self.waiting);
        let Some(devices) = reading.devices else {
            self.failed = Some(reading.generation);
            return;
        };
        self.failed = None;
        self.list = Some((reading.generation, Instant::now(), devices.clone()));
        update.devices = devices.clone();
        if self.watchers.is_empty() {
            return;
        }
        // Se compara la lista y no solo la generacion: el predeterminado puede cambiar sin aviso
        // y verse en cualquier lectura posterior.
        let Some((_, before)) = self.announced.replace((reading.generation, devices)) else { return };
        if before == update.devices {
            return;
        }
        let mut noticed = std::mem::take(&mut self.noticed);
        update.changed = self.watchers.iter().map(|&who| (who, noticed.remove(&who).unwrap_or_else(|| exposure(who)))).collect();
        update.before = before;
    }
}
