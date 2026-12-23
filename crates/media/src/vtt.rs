//! WebVTT: el archivo (cabecera, bloques y ajustes de cada entrada) y el texto de una entrada
//! como arbol de sus etiquetas. La entrada es hostil: todo lleva tope y el coste es lineal.
//!
//! No soportado: los bloques `STYLE` y `REGION` (se saltan, como `region:` en los ajustes).

/// Entradas de un archivo, como mucho.
pub const MAX_CUES: usize = 4096;
/// Bytes de un archivo.
pub const MAX_FILE: usize = 4 << 20;
/// Bytes del texto de una entrada; lo que pase se corta.
pub const MAX_TEXT: usize = 8 << 10;
/// Etiquetas anidadas; las de mas adentro se quedan en su contenido.
const MAX_DEPTH: usize = 32;

/// Direccion de escritura de la entrada (`vertical`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vertical {
    #[default]
    Horizontal,
    /// `rl`
    RightToLeft,
    /// `lr`
    LeftToRight,
}

/// `align`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    Start,
    #[default]
    Center,
    End,
    Left,
    Right,
}

impl Align {
    pub const ALL: [(Align, &'static str); 5] =
        [(Align::Start, "start"), (Align::Center, "center"), (Align::End, "end"), (Align::Left, "left"), (Align::Right, "right")];

    pub fn name(self) -> &'static str {
        Align::ALL.iter().find(|x| x.0 == self).map_or("center", |x| x.1)
    }

    pub fn from_name(s: &str) -> Option<Align> {
        Align::ALL.iter().find(|x| x.1 == s).map(|x| x.0)
    }
}

/// Donde y como se ve una entrada. `None`: `auto`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub vertical: Vertical,
    pub snap_to_lines: bool,
    pub line: Option<f64>,
    pub position: Option<f64>,
    pub size: f64,
    pub align: Align,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { vertical: Vertical::Horizontal, snap_to_lines: true, line: None, position: None, size: 100.0, align: Align::Center }
    }
}

/// Una entrada del archivo. Tiempos en segundos.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub settings: Settings,
    pub text: String,
}

/// Las entradas de un archivo WebVTT, en su orden. `None`: no empieza como uno.
pub fn parse(data: &[u8]) -> Option<Vec<Cue>> {
    let data = &data[..data.len().min(MAX_FILE)];
    let text = String::from_utf8_lossy(data);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "\u{fffd}");
    let rest = text.strip_prefix("WEBVTT")?;
    if !rest.is_empty() && !rest.starts_with([' ', '\t', '\n']) {
        return None;
    }
    let mut lines = rest.split('\n').peekable();
    // El resto de la primera linea y la cabecera, hasta una linea vacia o una de tiempos.
    lines.next();
    while lines.peek().is_some_and(|l| !l.is_empty() && !l.contains("-->")) {
        lines.next();
    }
    let mut cues = Vec::new();
    let mut id = "";
    while let Some(line) = lines.next() {
        if cues.len() >= MAX_CUES {
            break;
        }
        if line.is_empty() {
            id = "";
            continue;
        }
        if let Some((from, rest)) = line.split_once("-->") {
            let timing = timestamp(from.trim_matches(space)).zip({
                // El final acaba donde dejan de verse cifras y separadores; lo demas son ajustes.
                let rest = rest.trim_start_matches(space);
                let end = rest.find(|c: char| !(c.is_ascii_digit() || c == ':' || c == '.')).unwrap_or(rest.len());
                timestamp(&rest[..end]).map(|t| (t, &rest[end..]))
            });
            let mut body = String::new();
            while let Some(l) = lines.peek().filter(|l| !l.is_empty() && !l.contains("-->")) {
                if body.len() < MAX_TEXT {
                    if !body.is_empty() {
                        body.push('\n');
                    }
                    body.push_str(l);
                }
                lines.next();
            }
            if let Some((start, (end, settings))) = timing {
                body.truncate(floor_char(&body, MAX_TEXT));
                let id = id.chars().take(256).collect();
                cues.push(Cue { id, start, end, settings: parse_settings(settings), text: body });
            }
            id = "";
            continue;
        }
        // Un bloque `NOTE`, `STYLE` o `REGION` se salta entero.
        let head = line.split(space).next().unwrap_or("");
        if id.is_empty() && matches!(head, "NOTE" | "STYLE" | "REGION") && !lines.peek().is_some_and(|l| l.contains("-->")) {
            while lines.peek().is_some_and(|l| !l.is_empty() && !l.contains("-->")) {
                lines.next();
            }
            continue;
        }
        id = line;
    }
    Some(cues)
}

fn space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\x0c')
}

fn floor_char(s: &str, mut at: usize) -> usize {
    at = at.min(s.len());
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn digits(s: &str) -> Option<u64> {
    (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// `[horas:]mm:ss.ttt`, en segundos.
pub fn timestamp(s: &str) -> Option<f64> {
    let (clock, millis) = s.split_once('.')?;
    let ms = digits(millis).filter(|_| millis.len() == 3)?;
    let mut parts = clock.split(':');
    let (a, b, c) = (parts.next()?, parts.next()?, parts.next());
    if parts.next().is_some() {
        return None;
    }
    let (h, m, sec) = match c {
        Some(c) => (digits(a)?, b, c),
        None => (0, a, b),
    };
    let two = |x: &str| digits(x).filter(|v| x.len() == 2 && *v < 60);
    Some(h as f64 * 3600.0 + (two(m)? * 60 + two(sec)?) as f64 + ms as f64 / 1000.0)
}

/// El numero de una linea: cifras, con signo menos y con decimales si los lleva.
fn number(s: &str) -> Option<f64> {
    let unsigned = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = unsigned.split_once('.').map_or((unsigned, None), |(a, b)| (a, Some(b)));
    let all = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
    if !all(int) || frac.is_some_and(|f| !all(f)) {
        return None;
    }
    // `-0` es 0.
    s.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v + 0.0)
}

/// Un porcentaje de 0 a 100 (`12%`, `12.5%`).
fn percent(s: &str) -> Option<f64> {
    let n = s.strip_suffix('%')?;
    let (int, frac) = n.split_once('.').map_or((n, None), |(a, b)| (a, Some(b)));
    let all = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
    if !all(int) || frac.is_some_and(|f| !all(f)) {
        return None;
    }
    n.parse::<f64>().ok().filter(|v| (0.0..=100.0).contains(v))
}

fn parse_settings(s: &str) -> Settings {
    let mut out = Settings::default();
    for part in s.split(space).filter(|p| !p.is_empty()) {
        let Some((key, value)) = part.split_once(':') else { continue };
        match key {
            "vertical" => match value {
                "rl" => out.vertical = Vertical::RightToLeft,
                "lr" => out.vertical = Vertical::LeftToRight,
                _ => {}
            },
            // Con una alineacion de linea o de columna que no existe, el ajuste entero no vale.
            "line" => {
                let (value, align) = value.split_once(',').map_or((value, None), |(v, a)| (v, Some(a)));
                if align.is_some_and(|a| !matches!(a, "start" | "center" | "end")) {
                } else if let Some(p) = percent(value) {
                    (out.line, out.snap_to_lines) = (Some(p), false);
                } else if let Some(n) = number(value) {
                    (out.line, out.snap_to_lines) = (Some(n), true);
                }
            }
            "position" => {
                let (value, align) = value.split_once(',').map_or((value, None), |(v, a)| (v, Some(a)));
                if align.is_none_or(|a| matches!(a, "line-left" | "center" | "line-right"))
                    && let Some(p) = percent(value)
                {
                    out.position = Some(p);
                }
            }
            "size" => out.size = percent(value).unwrap_or(out.size),
            "align" => out.align = Align::from_name(value).unwrap_or(out.align),
            _ => {}
        }
    }
    out
}

/// Etiquetas del texto de una entrada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    Class,
    Italic,
    Bold,
    Underline,
    Ruby,
    RubyText,
    Voice,
    Lang,
}

/// Un trozo del texto de una entrada.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Text(String),
    /// Marca de tiempo interior (karaoke), tal como esta escrita.
    Time(String),
    Element {
        tag: Tag,
        classes: Vec<String>,
        /// El nombre de `<v>` o el idioma de `<lang>`.
        annotation: String,
        children: Vec<Node>,
    },
}

/// Las marcas de tiempo interiores de `nodes`, en el orden del documento, anadidas a `out`.
pub fn cue_times(nodes: &[Node], out: &mut Vec<f64>) {
    for n in nodes {
        match n {
            Node::Time(t) => out.extend(timestamp(t)),
            Node::Element { children, .. } => cue_times(children, out),
            Node::Text(_) => {}
        }
    }
}

/// El texto de una entrada como arbol. Lo que no es una etiqueta conocida se descarta y su
/// contenido se queda.
pub fn cue_tree(text: &str) -> Vec<Node> {
    // La pila de elementos abiertos: cada uno con los hijos que lleva.
    let mut open: Vec<(Tag, Vec<String>, String, Vec<Node>)> = Vec::new();
    let mut root = Vec::new();
    let mut buf = String::new();
    let mut rest = text;
    let flush = |buf: &mut String, open: &mut Vec<(Tag, Vec<String>, String, Vec<Node>)>, root: &mut Vec<Node>| {
        if !buf.is_empty() {
            let into = open.last_mut().map_or(root, |e| &mut e.3);
            into.push(Node::Text(std::mem::take(buf)));
        }
    };
    let close = |open: &mut Vec<(Tag, Vec<String>, String, Vec<Node>)>, root: &mut Vec<Node>| {
        if let Some((tag, classes, annotation, children)) = open.pop() {
            let into = open.last_mut().map_or(root, |e| &mut e.3);
            into.push(Node::Element { tag, classes, annotation, children });
        }
    };
    while let Some(c) = rest.chars().next() {
        match c {
            '&' => {
                let (ch, used) = reference(rest);
                buf.push(ch);
                rest = &rest[used..];
            }
            '<' => {
                let end = rest.find('>').unwrap_or(rest.len());
                let inside = &rest[1..end];
                rest = &rest[(end + 1).min(rest.len())..];
                flush(&mut buf, &mut open, &mut root);
                if let Some(name) = inside.strip_prefix('/') {
                    let top = open.last().map(|e| e.0);
                    // `</ruby>` cierra tambien un `<rt>` abierto.
                    if top == Some(Tag::RubyText) && name == "ruby" {
                        close(&mut open, &mut root);
                        close(&mut open, &mut root);
                    } else if top.is_some_and(|t| tag(name) == Some(t)) {
                        close(&mut open, &mut root);
                    }
                } else if inside.starts_with(|c: char| c.is_ascii_digit()) {
                    if timestamp(inside).is_some() {
                        let into = open.last_mut().map_or(&mut root, |e| &mut e.3);
                        into.push(Node::Time(inside.to_string()));
                    }
                } else {
                    let (head, annotation) = inside.split_once([' ', '\t', '\n']).unwrap_or((inside, ""));
                    let mut parts = head.split('.');
                    let Some(t) = parts.next().and_then(tag) else { continue };
                    if open.len() >= MAX_DEPTH || (t == Tag::RubyText && open.last().is_none_or(|e| e.0 != Tag::Ruby)) {
                        continue;
                    }
                    let classes = parts.filter(|c| !c.is_empty()).take(16).map(str::to_string).collect();
                    let annotation = if matches!(t, Tag::Voice | Tag::Lang) { decode(annotation) } else { String::new() };
                    open.push((t, classes, annotation, Vec::new()));
                }
            }
            _ => {
                buf.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    flush(&mut buf, &mut open, &mut root);
    while !open.is_empty() {
        close(&mut open, &mut root);
    }
    root
}

fn tag(name: &str) -> Option<Tag> {
    Some(match name {
        "c" => Tag::Class,
        "i" => Tag::Italic,
        "b" => Tag::Bold,
        "u" => Tag::Underline,
        "ruby" => Tag::Ruby,
        "rt" => Tag::RubyText,
        "v" => Tag::Voice,
        "lang" => Tag::Lang,
        _ => return None,
    })
}

/// La anotacion de una etiqueta: referencias resueltas y espacios juntos.
fn decode(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if c == '&' {
            let (ch, used) = reference(rest);
            out.push(ch);
            rest = &rest[used..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

/// La referencia de caracter al principio de `s` (que empieza por `&`): el caracter y los bytes
/// que ocupa. Las numericas y las que usan los subtitulos; cualquier otra se queda como esta.
fn reference(s: &str) -> (char, usize) {
    const NAMED: [(&str, char); 8] =
        [("amp;", '&'), ("lt;", '<'), ("gt;", '>'), ("quot;", '"'), ("apos;", '\''), ("nbsp;", '\u{a0}'), ("lrm;", '\u{200e}'), ("rlm;", '\u{200f}')];
    let body = &s[1..];
    if let Some((name, c)) = NAMED.iter().find(|(n, _)| body.starts_with(n)) {
        return (*c, 1 + name.len());
    }
    if let Some(num) = body.strip_prefix('#') {
        let (radix, digits) = num.strip_prefix(['x', 'X']).map_or((10, num), |d| (16, d));
        let n = digits.chars().take(8).take_while(|c| c.is_digit(radix)).count();
        if n > 0 && digits[n..].starts_with(';') {
            let c = u32::from_str_radix(&digits[..n], radix).ok().filter(|c| *c != 0).and_then(char::from_u32);
            return (c.unwrap_or('\u{fffd}'), s.len() - digits.len() + n + 1);
        }
    }
    ('&', 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_and_settings() {
        let vtt = "\u{feff}WEBVTT - prueba\r\nKind: captions\r\n\r\nNOTE\r\nun comentario\r\n\r\nSTYLE\r\n::cue { color: red }\r\n\r\nuno\r\n00:01.000 --> 00:02.500 line:10% position:20%,line-left size:40% align:start\r\nHola\r\nmundo\r\n\r\n01:00:00.000 --> 01:00:01.000 vertical:rl line:-2\r\nfin\r\n00:03.000 --> 00:04.000 line:auto size:101% align:medio\r\nseguido\r\n\r\nmal --> 00:01.000\r\nno cuenta\r\n";
        let cues = parse(vtt.as_bytes()).unwrap();
        assert_eq!(cues.len(), 3);
        assert_eq!((cues[0].id.as_str(), cues[0].start, cues[0].end, cues[0].text.as_str()), ("uno", 1.0, 2.5, "Hola\nmundo"));
        let s = cues[0].settings;
        assert_eq!((s.line, s.snap_to_lines, s.position, s.size, s.align), (Some(10.0), false, Some(20.0), 40.0, Align::Start));
        assert_eq!((cues[1].start, cues[1].settings.vertical, cues[1].settings.line), (3600.0, Vertical::RightToLeft, Some(-2.0)));
        assert_eq!((cues[2].text.as_str(), cues[2].settings), ("seguido", Settings::default()));
        assert_eq!(parse(b"WEBVTT"), Some(Vec::new()));
        for bad in [&b""[..], b"WEBVT", b"WEBVTTX\n", b" WEBVTT\n"] {
            assert_eq!(parse(bad), None);
        }
    }

    #[test]
    fn timestamps() {
        assert_eq!(timestamp("00:01.500"), Some(1.5));
        assert_eq!(timestamp("100:00:00.000"), Some(360_000.0));
        for bad in ["1.000", "00:60.000", "60:00.000", "0:01.000", "00:01.00", "00:01", "a:00:01.000", "00:00:00:01.000", "00:01.0000"] {
            assert_eq!(timestamp(bad), None, "{bad}");
        }
    }

    #[test]
    fn settings_with_bad_parts_and_long_hours() {
        let file = "WEBVTT\n\n1234567:00:00.000 --> 1234567890:00:00.000align:end line:-0\nuno\n\n00:00.000 --> 00:01.000 line:1,middle position:10%,izquierda line:1.5\ndos\n";
        let cues = parse(file.as_bytes()).unwrap();
        assert_eq!((cues[0].start, cues[0].end), (1_234_567.0 * 3600.0, 1_234_567_890.0 * 3600.0));
        assert_eq!((cues[0].settings.align, cues[0].settings.line.map(f64::to_bits)), (Align::End, Some(0)));
        assert_eq!((cues[1].settings.line, cues[1].settings.position, cues[1].settings.snap_to_lines), (Some(1.5), None, true));
    }

    #[test]
    fn cue_text_tree() {
        let text = |s: &str| Node::Text(s.to_string());
        let el = |tag, classes: &[&str], annotation: &str, children| Node::Element {
            tag,
            classes: classes.iter().map(|c| c.to_string()).collect(),
            annotation: annotation.to_string(),
            children,
        };
        assert_eq!(
            cue_tree("<v.alto Ana &amp; Eva>Hola <i>a <b>todos</b></i></v> &lt;fin&gt; &#x41;&#66;&zz;"),
            [
                el(
                    Tag::Voice,
                    &["alto"],
                    "Ana & Eva",
                    vec![text("Hola "), el(Tag::Italic, &[], "", vec![text("a "), el(Tag::Bold, &[], "", vec![text("todos")])])]
                ),
                text(" <fin> AB&zz;"),
            ]
        );
        // Sin cerrar, cierres de mas, etiquetas desconocidas y `rt` fuera de `ruby`.
        assert_eq!(cue_tree("<i>a</b><nope>b"), [el(Tag::Italic, &[], "", vec![text("a"), text("b")])]);
        assert_eq!(cue_tree("<ruby>x<rt>y</ruby>z"), [el(Tag::Ruby, &[], "", vec![text("x"), el(Tag::RubyText, &[], "", vec![text("y")])]), text("z")]);
        assert_eq!(cue_tree("<rt>y<00:01.000>"), [text("y"), Node::Time("00:01.000".into())]);
        assert_eq!(cue_tree("a<"), [text("a")]);
        // Anidamiento sin fin: con tope.
        let deep = "<i>".repeat(10_000);
        let mut depth = 0;
        let mut at = cue_tree(&deep);
        while let Some(Node::Element { children, .. }) = at.pop() {
            (depth, at) = (depth + 1, children);
        }
        assert_eq!(depth, MAX_DEPTH);
    }
}
