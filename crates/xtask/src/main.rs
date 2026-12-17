//! Herramientas del proyecto: `cargo x <orden>` (alias en `.cargo/config.toml`).
//!
//! Todo en Rust y sin dependencias: comprobaciones, niveles de prueba, minimos de las suites
//! externas y vigilancia de los cambios en las pruebas. Ver `crates/xtask/README.md`.

#![forbid(unsafe_code)]

mod archivos;
mod comprobar;
mod diff;
mod ejecucion;
mod grafo;
mod minimos;
mod probar;
mod proceso;
mod protocolo;
mod rust;
mod suites;
mod toml;
mod vigilar;

use std::process::ExitCode;

const AYUDA: &str = "\
cargo x <orden>

  comprobar [--sin-formato] [--sin-clippy]
      Formato, clippy -D warnings, unsafe solo en crates/sys, dependencias solo por ruta,
      datos privados, etiquetas del protocolo, licencias, fichas de crates y tamano de archivos.

  probar humo                 Compila todo y ejecuta las pruebas de pruebas/humo.txt (< 1 min en caliente).
  probar afectado [rutas...]  Prueba los crates tocados y los que dependen de ellos. Sin rutas, lee
         [--diff] [--mostrar] de la entrada estandar una lista de rutas o un diff unificado.
                              Con --mostrar solo dice que crates probaria.
  probar completo             cargo test --workspace.
  probar nocturno [--exigir]  Completo y suites externas comparadas con pruebas/minimos.txt.

  Opciones de probar:
    --repetir N    Ejecuta cada orden N veces (RSM_PRUEBAS_REPETIR).
    --procesos N   Las pruebas de los paquetes que lanzan procesos (detectados en sus tests/) van
                   aparte, con N hilos y tras tomar una ranura de la maquina (RSM_PRUEBAS_PROCESOS).
    --ranuras N    Copias del proyecto que pueden ejecutar esas pruebas a la vez (por omision 1;
                   RSM_PRUEBAS_RANURAS).
  Lo que falla se repite a solas: 'FALLA SIEMPRE' o 'INESTABLE'. Una inestable sigue siendo
  un fallo. Salida: 0 bien, 1 fallo que se reproduce, 3 solo inestables.

  suites [--solo <suite>] [--salida <archivo>] [--exigir]
      Ejecuta las suites externas disponibles (variables RSM_TEST262_DIR, RSM_WPT_DIR,
      RSM_HTML5LIB_DIR) y compara con los minimos. Con --exigir falla si falta alguna.
  minimos comparar <resultados>
      Compara un archivo de resultados (`suite clave valor`) con pruebas/minimos.txt.

  vigilar-pruebas [archivo-diff]
      Lee un diff unificado (de la entrada estandar si no se da archivo) y senala lo que puede
      debilitar las pruebas. Sale con 1 si encuentra algo.

  formato-pendiente [--crear]
      Quita de pruebas/formato-pendiente.txt los archivos que ya tienen formato.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let raiz = proceso::raiz();
    let tiene = |f: &str| args.iter().any(|a| a == f);
    let valor = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let ok = match args.first().map(String::as_str) {
        Some("comprobar") => comprobar::ejecutar(&raiz, &comprobar::Opciones { formato: !tiene("--sin-formato"), clippy: !tiene("--sin-clippy") }),
        Some("probar") => {
            let op = match ejecucion::Opciones::de_argumentos(&args) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            let v = match args.get(1).map(String::as_str) {
                Some("humo") => probar::humo(&raiz, &op),
                Some("afectado") => probar::afectado(&raiz, &args[2..], &op),
                Some("completo") => probar::completo(&raiz, &op),
                Some("nocturno") => probar::nocturno(&raiz, tiene("--exigir"), &op),
                _ => {
                    eprint!("{AYUDA}");
                    return ExitCode::FAILURE;
                }
            };
            // 0 bien, 1 fallo que se reproduce, 3 solo fallos inestables (que tambien hay que arreglar).
            return match v {
                ejecucion::Veredicto::Bien => ExitCode::SUCCESS,
                ejecucion::Veredicto::Falla => ExitCode::FAILURE,
                ejecucion::Veredicto::Inestable => ExitCode::from(3),
            };
        }
        Some("suites") => probar::suites(&raiz, valor("--solo").as_deref(), valor("--salida").as_deref(), tiene("--exigir")),
        Some("minimos") if args.get(1).map(String::as_str) == Some("comparar") => comparar_minimos(&raiz, args.get(2)),
        Some("vigilar-pruebas") => vigilar_pruebas(&raiz, args.get(1)),
        Some("formato-pendiente") => comprobar::formato_pendiente(&raiz, tiene("--crear")),
        Some("ayuda" | "--help" | "-h") => {
            print!("{AYUDA}");
            true
        }
        _ => {
            eprint!("{AYUDA}");
            false
        }
    };
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn leer_entrada(archivo: Option<&String>) -> Result<String, String> {
    match archivo {
        Some(f) if f != "-" => std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}")),
        _ => std::io::read_to_string(std::io::stdin()).map_err(|e| format!("entrada estandar: {e}")),
    }
}

fn vigilar_pruebas(raiz: &std::path::Path, archivo: Option<&String>) -> bool {
    let texto = match leer_entrada(archivo) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e}");
            return false;
        }
    };
    let archivos = diff::leer(&texto);
    let h = vigilar::vigilar(&archivos, &|r| std::fs::read_to_string(raiz.join(r)).ok());
    print!("{}", vigilar::informe(&h));
    h.is_empty()
}

fn comparar_minimos(raiz: &std::path::Path, archivo: Option<&String>) -> bool {
    let r = leer_entrada(archivo).and_then(|t| minimos::leer(&t));
    let m = std::fs::read_to_string(raiz.join(minimos::ARCHIVO)).map_err(|e| e.to_string()).and_then(|t| minimos::leer(&t));
    match (m, r) {
        (Ok(mut m), Ok(r)) => {
            // Solo las suites que trae el archivo de resultados.
            m.retain(|(s, _), _| r.keys().any(|(rs, _)| rs == s));
            let c = minimos::comparar(&m, &r);
            print!("{}", c.informe());
            !c.falla()
        }
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("{e}");
            false
        }
    }
}
