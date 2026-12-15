//! Medicion de conformidad con html5lib-tests (tokenizer y tree-construction).
//!
//! Los ficheros de pruebas no forman parte del repositorio: se indica su carpeta raiz con la
//! variable de entorno `RSM_HTML5LIB_DIR`. Sin ella la prueba no hace nada. Ejecutar con
//! `cargo test -p rsm-html --test html5lib -- --nocapture` para ver los porcentajes.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use rsm_dom::{Document, Namespace, NodeData, NodeId};
use rsm_html::tokenizer::{tokenize, State, Token};
use rsm_html::{parse_document, parse_fragment, ParserOptions};

// ------------------------------------------------------------------ JSON minimo

#[derive(Debug, Clone)]
enum Json {
    Null,
    Bool(bool),
    Num,
    Str(Option<String>),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, k: &str) -> Option<&Json> {
        match self {
            Json::Obj(v) => v.iter().find(|(a, _)| a == k).map(|(_, b)| b),
            _ => None,
        }
    }
    fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(v) => v,
            _ => &[],
        }
    }
    /// `None` si la cadena contiene sustitutos sueltos (no representables).
    fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => s.as_deref(),
            _ => None,
        }
    }
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn value(&mut self) -> Json {
        self.ws();
        match self.s[self.i] {
            b'{' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.s[self.i] == b'}' {
                        self.i += 1;
                        return Json::Obj(v);
                    }
                    if self.s[self.i] == b',' {
                        self.i += 1;
                        continue;
                    }
                    let k = match self.value() {
                        Json::Str(s) => s.unwrap_or_default(),
                        _ => String::new(),
                    };
                    self.ws();
                    self.i += 1; // ':'
                    let val = self.value();
                    v.push((k, val));
                }
            }
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.s[self.i] == b']' {
                        self.i += 1;
                        return Json::Arr(v);
                    }
                    if self.s[self.i] == b',' {
                        self.i += 1;
                        continue;
                    }
                    v.push(self.value());
                }
            }
            b'"' => {
                self.i += 1;
                let mut units: Vec<u16> = Vec::new();
                loop {
                    let c = self.s[self.i];
                    if c == b'"' {
                        self.i += 1;
                        break;
                    }
                    if c == b'\\' {
                        let e = self.s[self.i + 1];
                        self.i += 2;
                        match e {
                            b'n' => units.push(10),
                            b't' => units.push(9),
                            b'r' => units.push(13),
                            b'b' => units.push(8),
                            b'f' => units.push(12),
                            b'u' => {
                                let h = std::str::from_utf8(&self.s[self.i..self.i + 4]).unwrap();
                                units.push(u16::from_str_radix(h, 16).unwrap());
                                self.i += 4;
                            }
                            o => units.push(o as u16),
                        }
                        continue;
                    }
                    let rest = std::str::from_utf8(&self.s[self.i..]).unwrap();
                    let ch = rest.chars().next().unwrap();
                    let mut buf = [0u16; 2];
                    units.extend_from_slice(ch.encode_utf16(&mut buf));
                    self.i += ch.len_utf8();
                }
                Json::Str(String::from_utf16(&units).ok())
            }
            b't' => {
                self.i += 4;
                Json::Bool(true)
            }
            b'f' => {
                self.i += 5;
                Json::Bool(false)
            }
            b'n' => {
                self.i += 4;
                Json::Null
            }
            _ => {
                while self.i < self.s.len() && !b",]} \n".contains(&self.s[self.i]) {
                    self.i += 1;
                }
                Json::Num
            }
        }
    }
}

fn unescape_double(s: &str) -> Option<String> {
    let mut units = Vec::new();
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '\\' && i + 5 < b.len() && b[i + 1] == 'u' {
            let h: String = b[i + 2..i + 6].iter().collect();
            units.push(u16::from_str_radix(&h, 16).ok()?);
            i += 6;
        } else {
            let mut buf = [0u16; 2];
            units.extend_from_slice(b[i].encode_utf16(&mut buf));
            i += 1;
        }
    }
    String::from_utf16(&units).ok()
}

// ------------------------------------------------------------------ tokenizer

fn tok_json(tokens: &[Token]) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = String::new();
    let q = |s: &str| format!("{s:?}");
    for t in tokens {
        match t {
            Token::Chars(s) => chars.push_str(s),
            Token::Null => chars.push('\0'),
            other => {
                if !chars.is_empty() {
                    out.push(format!("Character {}", q(&chars)));
                    chars.clear();
                }
                match other {
                    Token::StartTag(t) => {
                        let mut a: Vec<_> = t.attrs.iter().map(|a| format!("{}={}", q(&a.name), q(&a.value))).collect();
                        a.sort();
                        out.push(format!("StartTag {} {{{}}} {}", q(&t.name), a.join(","), t.self_closing));
                    }
                    Token::EndTag(t) => out.push(format!("EndTag {}", q(&t.name))),
                    Token::Comment(c) => out.push(format!("Comment {}", q(c))),
                    Token::ProcessingInstruction { target, data } => {
                        out.push(format!("PI {} {}", q(target), q(data)))
                    }
                    Token::Doctype(d) => out.push(format!(
                        "DOCTYPE {:?} {:?} {:?} {}",
                        d.name, d.public_id, d.system_id, !d.force_quirks
                    )),
                    _ => {}
                }
            }
        }
    }
    if !chars.is_empty() {
        out.push(format!("Character {}", q(&chars)));
    }
    out
}

fn expected_json(out: &Json, double: bool) -> Option<Vec<String>> {
    let s = |j: &Json| -> Option<String> {
        let v = j.str()?;
        if double { unescape_double(v) } else { Some(v.to_owned()) }
    };
    let q = |s: &str| format!("{s:?}");
    let mut res = Vec::new();
    for t in out.arr() {
        let a = t.arr();
        let kind = a[0].str()?;
        res.push(match kind {
            "Character" => format!("Character {}", q(&s(&a[1])?)),
            "Comment" => format!("Comment {}", q(&s(&a[1])?)),
            "EndTag" => format!("EndTag {}", q(&s(&a[1])?)),
            "ProcessingInstruction" => format!("PI {} {}", q(&s(&a[1])?), q(&s(&a[2])?)),
            "StartTag" => {
                let mut attrs = Vec::new();
                if let Json::Obj(o) = &a[2] {
                    for (k, v) in o {
                        let k = if double { unescape_double(k)? } else { k.clone() };
                        attrs.push(format!("{}={}", q(&k), q(&s(v)?)));
                    }
                }
                attrs.sort();
                let sc = matches!(a.get(3), Some(Json::Bool(true)));
                format!("StartTag {} {{{}}} {}", q(&s(&a[1])?), attrs.join(","), sc)
            }
            "DOCTYPE" => {
                let o = |j: &Json| -> Option<Option<String>> {
                    match j {
                        Json::Null => Some(None),
                        j => Some(Some(s(j)?)),
                    }
                };
                let ok = matches!(a[4], Json::Bool(true));
                format!("DOCTYPE {:?} {:?} {:?} {}", o(&a[1])?, o(&a[2])?, o(&a[3])?, ok)
            }
            _ => return None,
        });
    }
    // Agrupar caracteres adyacentes como hace la salida esperada.
    let mut merged: Vec<String> = Vec::new();
    for r in res {
        if let (Some(last), true) = (merged.last_mut(), r.starts_with("Character "))
            && last.starts_with("Character ")
        {
            {
                let a: String = parse_quoted(&last[10..]);
                let b: String = parse_quoted(&r[10..]);
                *last = format!("Character {:?}", a + &b);
                continue;
            }
        }
        merged.push(r);
    }
    Some(merged)
}

fn parse_quoted(s: &str) -> String {
    // Inversa de `{:?}` para cadenas que este mismo fichero produjo.
    let mut out = String::new();
    let b: Vec<char> = s[1..s.len() - 1].chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '\\' {
            match b[i + 1] {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '0' => out.push('\0'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                'u' => {
                    let end = i + 3 + b[i + 3..].iter().position(|&c| c == '}').unwrap();
                    let h: String = b[i + 3..end].iter().collect();
                    out.push(char::from_u32(u32::from_str_radix(&h, 16).unwrap()).unwrap());
                    i = end + 1;
                    continue;
                }
                c => out.push(c),
            }
            i += 2;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

fn run_tokenizer(dir: &Path) -> (usize, usize, usize) {
    let (mut pass, mut total, mut skipped) = (0, 0, 0);
    let mut files: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    for f in files.iter().filter(|f| f.extension().is_some_and(|e| e == "test")) {
        let text = fs::read_to_string(f).unwrap();
        let json = P { s: text.as_bytes(), i: 0 }.value();
        let tests = json.get("tests").or_else(|| json.get("xmlViolationTests")).map(Json::arr).unwrap_or(&[]);
        if json.get("xmlViolationTests").is_some() {
            continue;
        }
        let (mut fp, mut ft) = (0, 0);
        for t in tests {
            let double = matches!(t.get("doubleEscaped"), Some(Json::Bool(true)));
            let input = t.get("input").and_then(Json::str).and_then(|s| {
                if double { unescape_double(s) } else { Some(s.to_owned()) }
            });
            let expected = t.get("output").and_then(|o| expected_json(o, double));
            let (Some(input), Some(expected)) = (input, expected) else {
                skipped += 1;
                continue;
            };
            let last = t.get("lastStartTag").and_then(Json::str);
            let states: Vec<String> = match t.get("initialStates") {
                Some(Json::Arr(v)) => v.iter().filter_map(|s| s.str().map(str::to_owned)).collect(),
                _ => vec!["Data state".to_owned()],
            };
            for st in states {
                let state = match st.as_str() {
                    "PLAINTEXT state" => State::Plaintext,
                    "RCDATA state" => State::Rcdata,
                    "RAWTEXT state" => State::Rawtext,
                    "Script data state" => State::ScriptData,
                    "CDATA section state" => State::CdataSection,
                    _ => State::Data,
                };
                let got = tok_json(&tokenize(&input, state, last));
                ft += 1;
                if got == expected {
                    fp += 1;
                } else if std::env::var("RSM_HTML5LIB_VERBOSE").is_ok() {
                    println!("FAIL {:?} [{st}]\n  got {got:?}\n  exp {expected:?}", t.get("description"));
                }
            }
        }
        println!("tokenizer {}: {fp}/{ft}", f.file_name().unwrap().to_string_lossy());
        pass += fp;
        total += ft;
    }
    (pass, total, skipped)
}

// ------------------------------------------------------------ tree-construction

fn dump(doc: &Document, node: NodeId, depth: usize, out: &mut String) {
    // Recorrido iterativo: (nodo, profundidad).
    let mut stack: Vec<(NodeId, usize)> = doc.children(node).map(|c| (c, depth)).collect();
    stack.reverse();
    while let Some((n, d)) = stack.pop() {
        let pad = format!("| {}", "  ".repeat(d));
        let Some(nd) = doc.get(n) else { continue };
        match &nd.data {
            NodeData::Doctype { name, public_id, system_id } => {
                if public_id.is_empty() && system_id.is_empty() {
                    out.push_str(&format!("{pad}<!DOCTYPE {name}>\n"));
                } else {
                    out.push_str(&format!("{pad}<!DOCTYPE {name} \"{public_id}\" \"{system_id}\">\n"));
                }
            }
            NodeData::Comment(c) => out.push_str(&format!("{pad}<!-- {c} -->\n")),
            NodeData::ProcessingInstruction { target, data } => {
                out.push_str(&format!("{pad}<?{target} {data}>\n"))
            }
            NodeData::Text(t) => out.push_str(&format!("{pad}\"{t}\"\n")),
            NodeData::Element(e) => {
                let prefix = match e.namespace {
                    Namespace::Html => "",
                    Namespace::Svg => "svg ",
                    Namespace::MathMl => "math ",
                };
                out.push_str(&format!("{pad}<{prefix}{}>\n", e.name));
                let mut attrs: Vec<String> = e
                    .attributes
                    .iter()
                    .map(|a| match a.prefix {
                        Some(p) => format!("{p} {}=\"{}\"", a.name, a.value),
                        None => format!("{}=\"{}\"", a.name, a.value),
                    })
                    .collect();
                attrs.sort();
                for a in attrs {
                    out.push_str(&format!("| {}{a}\n", "  ".repeat(d + 1)));
                }
                if let Some(c) = e.template_contents {
                    out.push_str(&format!("| {}content\n", "  ".repeat(d + 1)));
                    let mut sub = String::new();
                    dump(doc, c, d + 2, &mut sub);
                    out.push_str(&sub);
                }
                let kids: Vec<_> = doc.children(n).collect();
                for k in kids.into_iter().rev() {
                    stack.push((k, d + 1));
                }
            }
            _ => {}
        }
    }
}

fn run_trees(dir: &Path) -> (usize, usize) {
    let (mut pass, mut total) = (0, 0);
    let mut files: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    let mut by_file = BTreeMap::new();
    for f in files.iter().filter(|f| f.extension().is_some_and(|e| e == "dat")) {
        let text = fs::read_to_string(f).unwrap();
        let (mut fp, mut ft) = (0, 0);
        for case in text.split("\n\n#data\n") {
            let case = case.strip_prefix("#data\n").unwrap_or(case);
            let mut sections: BTreeMap<&str, String> = BTreeMap::new();
            let mut cur = "#data";
            let mut buf = String::new();
            for line in case.split('\n') {
                if matches!(
                    line,
                    "#errors" | "#document" | "#document-fragment" | "#script-on" | "#script-off" | "#new-errors"
                ) {
                    sections.insert(cur, std::mem::take(&mut buf));
                    cur = match line {
                        "#errors" => "#errors",
                        "#new-errors" => "#new-errors",
                        "#document" => "#document",
                        "#document-fragment" => "#document-fragment",
                        "#script-on" => "#script-on",
                        "#script-off" => "#script-off",
                        _ => "#other",
                    };
                    continue;
                }
                buf.push_str(line);
                buf.push('\n');
            }
            sections.insert(cur, buf);
            let Some(data) = sections.get("#data") else { continue };
            let data = data.strip_suffix('\n').unwrap_or(data);
            let Some(expected) = sections.get("#document") else { continue };
            let expected = expected.trim_end_matches('\n').to_owned() + "\n";
            let scripting = sections.contains_key("#script-on");
            let mut got = String::new();
            if let Some(ctx) = sections.get("#document-fragment") {
                let ctx = ctx.trim();
                let (ns, name) = match ctx.split_once(' ') {
                    Some(("svg", n)) => (Namespace::Svg, n),
                    Some(("math", n)) => (Namespace::MathMl, n),
                    _ => (Namespace::Html, ctx),
                };
                let mut doc = Document::new();
                let c = doc.create(NodeData::Element(rsm_dom::Element::new(ns, name)));
                let frag = parse_fragment(&mut doc, c, data, scripting);
                dump(&doc, frag, 0, &mut got);
            } else {
                let doc = parse_document(data, ParserOptions { scripting, ..ParserOptions::default() });
                dump(&doc, doc.root(), 0, &mut got);
            }
            ft += 1;
            if got == expected {
                fp += 1;
            } else if std::env::var("RSM_HTML5LIB_VERBOSE").is_ok() {
                println!("FAIL {}:\n{data}\n--- got\n{got}--- expected\n{expected}", f.display());
            }
        }
        by_file.insert(f.file_name().unwrap().to_string_lossy().to_string(), (fp, ft));
        pass += fp;
        total += ft;
    }
    for (f, (p, t)) in by_file {
        println!("tree {f}: {p}/{t}");
    }
    (pass, total)
}

#[test]
fn html5lib_conformance() {
    let Ok(root) = std::env::var("RSM_HTML5LIB_DIR") else { return };
    let root = PathBuf::from(root);
    let tok_dir = root.join("tokenizer");
    if tok_dir.is_dir() {
        let (p, t, s) = run_tokenizer(&tok_dir);
        println!("TOKENIZER: {p}/{t} ({:.2}%), {s} pruebas omitidas", 100.0 * p as f64 / t.max(1) as f64);
    }
    let tree_dir = root.join("tree-construction");
    if tree_dir.is_dir() {
        let (p, t) = run_trees(&tree_dir);
        println!("TREE: {p}/{t} ({:.2}%)", 100.0 * p as f64 / t.max(1) as f64);
    }
}
