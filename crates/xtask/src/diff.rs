//! Lector de diffs unificados (el formato de `git diff` y `diff -u`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tipo {
    Contexto,
    Anadida,
    Quitada,
}

#[derive(Debug, Clone)]
pub struct Linea {
    pub tipo: Tipo,
    pub texto: String,
    /// Numero de linea en el archivo viejo (quitadas y contexto) o en el nuevo (anadidas).
    pub num: usize,
    /// Posicion en el archivo nuevo: su linea (anadidas y contexto) o donde estaba (quitadas).
    pub pos_nueva: usize,
    /// Indice del trozo (`@@`) dentro del archivo.
    pub trozo: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Archivo {
    /// Ruta vieja, `None` si el archivo es nuevo.
    pub viejo: Option<String>,
    /// Ruta nueva, `None` si el archivo se borra.
    pub nuevo: Option<String>,
    /// Encabezados de los trozos (lo que sigue al segundo `@@`, que suele ser la funcion).
    pub contextos: Vec<String>,
    /// Primera linea nueva de cada trozo.
    pub inicios: Vec<usize>,
    pub lineas: Vec<Linea>,
}

impl Archivo {
    /// La ruta con la que se informa: la nueva o, si se borra, la vieja.
    pub fn ruta(&self) -> &str {
        self.nuevo.as_deref().or(self.viejo.as_deref()).unwrap_or("")
    }
    pub fn borrado(&self) -> bool {
        self.nuevo.is_none() && self.viejo.is_some()
    }
}

/// Lee un diff unificado con uno o varios archivos. Lo que no entiende lo salta.
pub fn leer(texto: &str) -> Vec<Archivo> {
    let mut out: Vec<Archivo> = Vec::new();
    let mut actual: Option<Archivo> = None;
    // Lineas que faltan en el trozo actual (viejas, nuevas) y numeros de linea en curso.
    let (mut faltan_v, mut faltan_n) = (0usize, 0usize);
    let (mut num_v, mut num_n) = (0usize, 0usize);
    let lineas: Vec<&str> = texto.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut i = 0;
    while i < lineas.len() {
        let l = lineas[i];
        i += 1;
        if faltan_v > 0 || faltan_n > 0 {
            let Some(a) = actual.as_mut() else { continue };
            let trozo = a.contextos.len().saturating_sub(1);
            match l.as_bytes().first() {
                Some(b'+') if faltan_n > 0 => {
                    a.lineas.push(Linea { tipo: Tipo::Anadida, texto: l[1..].to_string(), num: num_n, pos_nueva: num_n, trozo });
                    num_n += 1;
                    faltan_n -= 1;
                }
                Some(b'-') if faltan_v > 0 => {
                    a.lineas.push(Linea { tipo: Tipo::Quitada, texto: l[1..].to_string(), num: num_v, pos_nueva: num_n, trozo });
                    num_v += 1;
                    faltan_v -= 1;
                }
                Some(b'\\') => {}
                // Contexto (tambien la linea vacia que algunos editores dejan sin el espacio).
                Some(b' ') | None if faltan_v > 0 && faltan_n > 0 => {
                    a.lineas.push(Linea { tipo: Tipo::Contexto, texto: l.get(1..).unwrap_or("").to_string(), num: num_v, pos_nueva: num_n, trozo });
                    num_v += 1;
                    num_n += 1;
                    faltan_v -= 1;
                    faltan_n -= 1;
                }
                _ => {
                    // Trozo mal contado: se deja y se sigue leyendo encabezados.
                    faltan_v = 0;
                    faltan_n = 0;
                    i -= 1;
                }
            }
            continue;
        }
        if let Some(resto) = l.strip_prefix("diff --git ") {
            if let Some(a) = actual.take() {
                out.push(a);
            }
            let mut a = Archivo::default();
            if let Some((v, n)) = partir_diff_git(resto) {
                a.viejo = Some(v);
                a.nuevo = Some(n);
            }
            actual = Some(a);
        } else if let Some(resto) = l.strip_prefix("--- ") {
            // Diff sin encabezado `diff --git`: cada `---` empieza un archivo.
            let empieza = actual.as_ref().is_none_or(|a| !a.lineas.is_empty() || !a.contextos.is_empty());
            if empieza {
                if let Some(a) = actual.take() {
                    out.push(a);
                }
                actual = Some(Archivo::default());
            }
            if let Some(a) = actual.as_mut() {
                a.viejo = ruta(resto);
            }
        } else if let Some(resto) = l.strip_prefix("+++ ") {
            if let Some(a) = actual.as_mut() {
                a.nuevo = ruta(resto);
            }
        } else if l.starts_with("new file mode") {
            if let Some(a) = actual.as_mut() {
                a.viejo = None;
            }
        } else if l.starts_with("deleted file mode") {
            if let Some(a) = actual.as_mut() {
                a.nuevo = None;
            }
        } else if let Some(r) = l.strip_prefix("rename from ") {
            if let Some(a) = actual.as_mut() {
                a.viejo = Some(r.to_string());
            }
        } else if let Some(r) = l.strip_prefix("rename to ") {
            if let Some(a) = actual.as_mut() {
                a.nuevo = Some(r.to_string());
            }
        } else if l.starts_with("@@ ") {
            let Some(a) = actual.as_mut() else { continue };
            let Some((v0, vn, n0, nn, ctx)) = cabecera_trozo(l) else { continue };
            num_v = v0;
            num_n = n0;
            faltan_v = vn;
            faltan_n = nn;
            a.contextos.push(ctx);
            a.inicios.push(n0);
        }
    }
    if let Some(a) = actual.take() {
        out.push(a);
    }
    out
}

fn sin_comillas(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') { s[1..s.len() - 1].replace("\\\"", "\"").replace("\\\\", "\\") } else { s.to_string() }
}

fn ruta(s: &str) -> Option<String> {
    // `diff -u` anade la fecha tras un tabulador.
    let s = sin_comillas(s.split('\t').next().unwrap_or(""));
    if s == "/dev/null" {
        return None;
    }
    Some(quitar_prefijo(&s))
}

fn quitar_prefijo(s: &str) -> String {
    for p in ["a/", "b/", "i/", "w/", "c/", "o/"] {
        if let Some(r) = s.strip_prefix(p) {
            return r.replace('\\', "/");
        }
    }
    s.replace('\\', "/")
}

fn partir_diff_git(resto: &str) -> Option<(String, String)> {
    // `a/x b/x`: si las dos mitades coinciden, se parte por la mitad (rutas con espacios).
    let resto = resto.trim();
    if let Some(i) = resto.find(" b/") {
        let (v, n) = (&resto[..i], &resto[i + 1..]);
        return Some((quitar_prefijo(&sin_comillas(v)), quitar_prefijo(&sin_comillas(n))));
    }
    let (v, n) = resto.split_once(' ')?;
    Some((quitar_prefijo(&sin_comillas(v)), quitar_prefijo(&sin_comillas(n))))
}

/// `@@ -a,b +c,d @@ contexto`
fn cabecera_trozo(l: &str) -> Option<(usize, usize, usize, usize, String)> {
    let resto = l.strip_prefix("@@ ")?;
    let (rangos, ctx) = resto.split_once(" @@").unwrap_or((resto, ""));
    let mut it = rangos.split_whitespace();
    let v = it.next()?.strip_prefix('-')?;
    let n = it.next()?.strip_prefix('+')?;
    let par = |s: &str| -> Option<(usize, usize)> {
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let (v0, vn) = par(v)?;
    let (n0, nn) = par(n)?;
    Some((v0, vn, n0, nn, ctx.trim().to_string()))
}

/// Rutas tocadas por un diff (las viejas y las nuevas).
pub fn rutas(archivos: &[Archivo]) -> Vec<String> {
    let mut v: Vec<String> = archivos.iter().flat_map(|a| a.viejo.iter().chain(a.nuevo.iter()).cloned()).collect();
    v.sort();
    v.dedup();
    v
}

#[cfg(test)]
mod pruebas {
    use super::*;

    const DIFF: &str = "diff --git a/crates/x/src/lib.rs b/crates/x/src/lib.rs
index 111..222 100644
--- a/crates/x/src/lib.rs
+++ b/crates/x/src/lib.rs
@@ -10,4 +10,5 @@ fn uno() {
 a
-b
+c
+d
 e
@@ -40,2 +41,2 @@ mod tests {
--- doble guion quitado
+++ doble mas anadido
 x
diff --git a/viejo.rs b/viejo.rs
deleted file mode 100644
--- a/viejo.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-uno
-dos
diff --git a/nuevo.txt b/nuevo.txt
new file mode 100644
--- /dev/null
+++ b/nuevo.txt
@@ -0,0 +1 @@
+hola
\\ No newline at end of file
";

    #[test]
    fn lee_archivos_trozos_y_numeros() {
        let a = leer(DIFF);
        assert_eq!(a.len(), 3);
        assert_eq!(a[0].ruta(), "crates/x/src/lib.rs");
        assert_eq!(a[0].contextos, ["fn uno() {", "mod tests {"]);
        let l = &a[0].lineas;
        assert_eq!((l[1].tipo, l[1].texto.as_str(), l[1].num), (Tipo::Quitada, "b", 11));
        assert_eq!((l[2].tipo, l[2].texto.as_str(), l[2].num), (Tipo::Anadida, "c", 11));
        assert_eq!((l[3].tipo, l[3].num), (Tipo::Anadida, 12));
        // Dentro de un trozo, `---` y `+++` son lineas del archivo.
        assert_eq!((l[5].tipo, l[5].texto.as_str(), l[5].num, l[5].trozo), (Tipo::Quitada, "-- doble guion quitado", 40, 1));
        assert_eq!((l[6].tipo, l[6].num), (Tipo::Anadida, 41));
        assert!(a[1].borrado());
        assert_eq!(a[1].lineas.len(), 2);
        assert_eq!(a[2].viejo, None);
        assert_eq!(a[2].ruta(), "nuevo.txt");
        assert_eq!(rutas(&a), ["crates/x/src/lib.rs", "nuevo.txt", "viejo.rs"]);
    }

    #[test]
    fn diff_u_sin_git_y_crlf() {
        let d = "--- a/f.rs\t2026-01-01\r\n+++ b/f.rs\t2026-01-02\r\n@@ -1 +1 @@\r\n-x\r\n+y\r\n";
        let a = leer(d);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].ruta(), "f.rs");
        assert_eq!(a[0].lineas[1].texto, "y");
    }

    #[test]
    fn entrada_rota_no_falla() {
        for d in ["@@ -1 +1 @@\n-x", "diff --git\n@@ -a +b @@", "--- \n+++ \n@@ -1,5 +1,5 @@\n x", "+++ b/x\n@@ -0,0 +1,3 @@\n+a\n"] {
            let _ = leer(d);
        }
    }
}
