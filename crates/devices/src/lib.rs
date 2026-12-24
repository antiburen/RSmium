//! El lado del navegador de los dispositivos del equipo: quien puede pedir, que esta en marcha y
//! para quien, y lo que se manda a cada renderer. Sin procesos ni E/S: el integrador (`rsm-host`)
//! dice que paginas se ven y manda lo que se deja para enviar.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod location;
