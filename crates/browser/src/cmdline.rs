//! La linea de ordenes cuando pide algo de pruebas, de medida o de diagnostico: hace falta decir el
//! perfil y que se entienda todo lo pedido. Un argumento mal escrito no puede acabar escribiendo en
//! el perfil de quien usa el equipo.

use crate::app::Options;

/// Codigo de salida del arranque que se rechaza.
pub(crate) const REFUSED: i32 = 2;

pub(crate) const NO_PROFILE: &str = "rsmium: en modo de prueba hace falta --perfil=<carpeta>; el perfil por defecto no se usa";

/// Opciones solo de pruebas, de medida o de diagnostico.
const FOR_TESTS: [&str; 6] = ["--prueba", "--registro-red", "--ua", "--client-hints", "--window-chrome", "--perfil-js"];
/// Las que se entienden (ver [`crate::app::parse_args`]): con `=valor` y sin el. Una que falte aqui
/// se rechaza en modo de prueba.
const WITH_VALUE: [&str; 9] = ["--perfil", "--prueba", "--escala", "--tamano", "--lang", "--ua", "--client-hints", "--window-chrome", "--registro-red"];
const ALONE: [&str; 5] = ["--incognito", "--sin-gpu", "--sin-webgl2", "--consola", "--perfil-js"];

/// Por que no se arranca con estos argumentos; `None` si se puede. Sin ninguna opcion de pruebas
/// no se rechaza nada: Windows y otros programas pasan argumentos que no se conocen.
pub(crate) fn refusal(args: &[String]) -> Option<String> {
    let name = |a: &str| a.split_once('=').map_or(a.len(), |(n, _)| n.len());
    if !args.iter().any(|a| FOR_TESTS.contains(&&a[..name(a)])) {
        return None;
    }
    let known = |a: &String| match a.split_once('=') {
        Some((n, _)) => WITH_VALUE.contains(&n),
        None => ALONE.contains(&a.as_str()),
    };
    if let Some(a) = args.iter().find(|a| a.starts_with('-') && !known(a)) {
        return Some(format!("rsmium: argumento desconocido en modo de prueba: {a}"));
    }
    let profile = args.iter().any(|a| a.strip_prefix("--perfil=").is_some_and(|v| !v.is_empty()));
    (!profile).then(|| NO_PROFILE.into())
}

/// Lo mismo para quien arranca dentro del proceso: con guion y sin decir el perfil, no.
pub(crate) fn without_profile(opts: &Options) -> Option<i32> {
    (opts.test_script.is_some() && opts.profile_dir.is_none()).then(|| {
        eprintln!("{NO_PROFILE}");
        REFUSED
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(args: &[&str]) -> Option<String> {
        refusal(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn asking_for_anything_of_the_tests_needs_a_profile_and_no_unknown_argument() {
        for alone in ["--prueba=g.txt", "--ua=chrome", "--client-hints=no", "--window-chrome=si", "--perfil-js", "--registro-red=r"] {
            assert_eq!(said(&[alone]).as_deref(), Some(NO_PROFILE), "{alone}");
            assert_eq!(said(&["--perfil=p", alone]), None, "{alone}");
        }
        assert_eq!(said(&["--prueba=g.txt", "--perfil="]).as_deref(), Some(NO_PROFILE));
        for wrong in ["--profile=p", "--perfil", "-perfil=p", "--prueba", "--incognito=si"] {
            let why = said(&["--perfil=p", "--prueba=g.txt", wrong]).unwrap_or_default();
            assert!(why.ends_with(wrong), "{wrong}: {why}");
        }
        // Sin `=` sigue siendo pedir una prueba, y el guion no se toma por una direccion.
        assert!(said(&["--prueba", "g.txt"]).is_some());
        let all = ["--perfil=p", "--prueba=g", "--escala=1", "--tamano=8x8", "--lang=es", "--incognito", "--sin-gpu", "--sin-webgl2"];
        assert_eq!(said(&[&all[..], &["--consola", "http://127.0.0.1/"]].concat()), None);
        // Fuera del modo de prueba, como siempre.
        assert_eq!(said(&["--profile=p", "--single-argument", "-x", "--perfil", "--incognito"]), None);
    }
}
