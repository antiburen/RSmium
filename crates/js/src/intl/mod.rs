//! `Intl` (ECMA-402) con datos de CLDR para un conjunto reducido de idiomas.
//!
//! Los datos ([`data`]) van en el ejecutable y se leen sin copiarlos. Los idiomas sin datos
//! caen al incluido mas cercano o al idioma por defecto, como pide la especificacion, y
//! `supportedLocalesOf` no los anuncia. Solo hay calendario gregoriano, digitos latinos y la
//! zona horaria local que el anfitrion dio a `Date` (mas UTC y los desplazamientos fijos).

pub(crate) use crate::builtins::*;
pub(crate) use std::rc::Rc;

pub(crate) mod collator;
pub(crate) mod data;
pub(crate) mod datetime;
mod duration;
pub(crate) mod locale;
mod locale_info;
mod misc;
pub(crate) mod number;
mod plural;
mod segmenter;

use data::Node;
use locale::Tag;

/// Estado interno de un objeto de `Intl`.
pub(crate) struct IntlData {
    /// Valor del heap asociado: la funcion `format` o `compare` ya enlazada, o la cadena
    /// que se esta segmentando.
    pub held: Value,
    pub state: State,
}

pub(crate) enum State {
    Locale(Rc<Tag>),
    Collator(Rc<collator::Collator>),
    Number(Rc<number::NumberFormat>),
    Plural(Rc<plural::PluralRules>),
    Date(Rc<datetime::DateFormat>),
    Duration(Rc<duration::DurationFormat>),
    Relative(Rc<misc::Relative>),
    List(Rc<misc::ListFormat>),
    Display(Rc<misc::DisplayNames>),
    Segmenter(Rc<segmenter::Segmenter>),
    /// Granularidad de los segmentos de la cadena retenida.
    Segments(u8),
    /// Granularidad y posicion del iterador sobre la cadena retenida.
    SegmentIter(u8, usize),
}

/// Idioma resuelto para un servicio.
pub(crate) struct Resolved {
    /// Idioma cuyos datos se usan.
    pub node: Node,
    /// Etiqueta que se anuncia en `resolvedOptions().locale`.
    pub locale: String,
    pub lang: String,
    pub region: String,
    /// Etiqueta de los datos (`es`, `en-GB`...).
    pub data: &'static str,
}

/// Clave de extension Unicode que admite un servicio.
pub(crate) struct KeyReq {
    pub key: &'static str,
    /// Valores admitidos; el primero es el del idioma.
    pub supported: Vec<&'static str>,
    /// Valor pedido en las opciones.
    pub option: Option<String>,
    pub value: &'static str,
}

impl KeyReq {
    pub fn new(key: &'static str, supported: &[&'static str], option: Option<String>) -> KeyReq {
        KeyReq { key, supported: supported.to_vec(), option, value: supported.first().copied().unwrap_or("") }
    }
}

/// Region mas probable de un idioma incluido (`es` -> `ES`).
fn likely_region(lang: &str) -> String {
    let mut t = Tag { lang: lang.to_string(), ..Tag::default() };
    t.maximize();
    t.region
}

/// Idioma con datos que corresponde a una etiqueta sin extensiones: (anunciado, datos).
pub(crate) fn best_available(tag: &str) -> Option<(String, &'static str)> {
    let mut cand = tag.to_string();
    loop {
        if let Some(l) = data::LOCALES.iter().find(|l| **l == cand) {
            return Some((cand, l));
        }
        if let Some(p) = data::table("parents").get_str(&cand)
            && let Some(l) = data::LOCALES.iter().find(|l| **l == p)
        {
            return Some((cand, l));
        }
        // `es-ES` es el contenido por defecto de `es`.
        if let Some((lang, region)) = cand.split_once('-')
            && let Some(l) = data::LOCALES.iter().find(|l| **l == lang)
            && region.len() <= 3
            && likely_region(lang) == region
        {
            return Some((cand, l));
        }
        let cut = cand.rfind('-')?;
        cand.truncate(cut);
        if cand.len() >= 2 && cand.as_bytes()[cand.len() - 2] == b'-' {
            cand.truncate(cand.len() - 2);
        }
    }
}

/// Parte de una etiqueta anterior a la extension `u` (y a las demas).
fn without_extensions(tag: &str) -> String {
    Tag::parse(tag).map_or_else(|| tag.to_string(), |t| t.base_name())
}

pub(crate) type Part = (&'static str, String);

impl Runtime {
    pub(crate) fn intl_state(&self, v: Value) -> Option<&State> {
        match v.as_obj().map(|o| &self.heap.obj(o).kind) {
            Some(Kind::Intl(d)) => Some(&d.state),
            _ => None,
        }
    }
    pub(crate) fn intl_object(&mut self, proto: Value, state: State) -> ObjId {
        self.heap.charge(256);
        self.new_obj_proto(proto, Kind::Intl(Box::new(IntlData { held: Value::UNDEFINED, state })))
    }
    /// Constructor colgado del objeto `Intl`.
    pub(crate) fn intl_ctor(&mut self, intl: ObjId, name: &str, len: u32, f: NativeFn, proto: ObjId) -> ObjId {
        let c = self.native_fn(name, len, f);
        self.heap.obj_mut(c).flags |= oflags::CTOR;
        self.heap.add_prop(c, atom::PROTOTYPE, 0, Value::obj(proto));
        self.def(proto, atom::CONSTRUCTOR, Value::obj(c), A_WC);
        let k = self.key(name);
        self.def(intl, k, Value::obj(c), A_WC);
        // `Intl.Locale` no es un servicio: no lo tiene.
        if name != "Locale" {
            self.method(c, "supportedLocalesOf", 1, supported_locales_of);
        }
        c
    }

    /// Idioma por defecto: el que anuncia el anfitrion, si hay datos para el.
    pub(crate) fn default_locale(&self) -> (String, &'static str) {
        locale::canonical(&self.default_locale).and_then(|c| best_available(&without_extensions(&c))).unwrap_or(("en-US".to_string(), "en"))
    }

    // ---- opciones ----
    /// GetOptionsObject.
    pub(crate) fn opts_object(&mut self, v: Value) -> Res<Option<ObjId>> {
        if v.is_undefined() {
            return Ok(None);
        }
        match v.as_obj() {
            Some(o) => Ok(Some(o)),
            None => Err(self.type_err("Options must be an object")),
        }
    }
    /// CoerceOptionsToObject.
    pub(crate) fn coerce_opts(&mut self, v: Value) -> Res<Option<ObjId>> {
        if v.is_undefined() { Ok(None) } else { self.to_object(v).map(Some) }
    }
    pub(crate) fn opt_get(&mut self, o: Option<ObjId>, name: &str) -> Res<Value> {
        match o {
            Some(o) => {
                let k = self.key(name);
                self.get_o(o, k)
            }
            None => Ok(Value::UNDEFINED),
        }
    }
    pub(crate) fn opt_string(&mut self, o: Option<ObjId>, name: &str) -> Res<Option<String>> {
        let v = self.opt_get(o, name)?;
        if v.is_undefined() { Ok(None) } else { self.to_rust_string(v).map(Some) }
    }
    /// Opcion de cadena limitada a unos valores.
    pub(crate) fn opt_enum(&mut self, o: Option<ObjId>, name: &str, allowed: &[&'static str]) -> Res<Option<&'static str>> {
        let Some(s) = self.opt_string(o, name)? else { return Ok(None) };
        match allowed.iter().find(|a| **a == s) {
            Some(a) => Ok(Some(a)),
            None => Err(self.range_err(&format!("Value {} out of range for Intl option {name}", s.chars().take(64).collect::<String>()))),
        }
    }
    pub(crate) fn opt_enum_or(&mut self, o: Option<ObjId>, name: &str, allowed: &[&'static str], default: &'static str) -> Res<&'static str> {
        Ok(self.opt_enum(o, name, allowed)?.unwrap_or(default))
    }
    pub(crate) fn opt_bool(&mut self, o: Option<ObjId>, name: &str) -> Res<Option<bool>> {
        let v = self.opt_get(o, name)?;
        Ok(if v.is_undefined() { None } else { Some(self.truthy(v)) })
    }
    /// DefaultNumberOption.
    pub(crate) fn num_option(&mut self, v: Value, min: f64, max: f64, name: &str) -> Res<Option<f64>> {
        if v.is_undefined() {
            return Ok(None);
        }
        let n = self.to_number(v)?;
        if n.is_nan() || n < min || n > max {
            return Err(self.range_err(&format!("{name} value is out of range")));
        }
        Ok(Some(n.floor()))
    }
    /// GetNumberOption.
    pub(crate) fn opt_num(&mut self, o: Option<ObjId>, name: &str, min: f64, max: f64) -> Res<Option<f64>> {
        let v = self.opt_get(o, name)?;
        self.num_option(v, min, max, name)
    }
    pub(crate) fn opt_matcher(&mut self, o: Option<ObjId>) -> Res<()> {
        self.opt_enum(o, "localeMatcher", &["lookup", "best fit"]).map(|_| ())
    }

    // ---- idiomas ----
    /// CanonicalizeLocaleList.
    pub(crate) fn canonical_locales(&mut self, v: Value) -> Res<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        if v.is_undefined() {
            return Ok(out);
        }
        let one = |rt: &mut Runtime, v: Value| -> Res<String> {
            if !v.is_string() && !v.is_object() {
                return Err(rt.type_err("Language tag must be a string or an object"));
            }
            if let Some(State::Locale(t)) = rt.intl_state(v) {
                return Ok(t.to_string());
            }
            let s = rt.to_rust_string(v)?;
            match locale::canonical(&s) {
                Some(c) => Ok(c),
                None => Err(rt.range_err(&format!("Incorrect locale information provided: {}", s.chars().take(64).collect::<String>()))),
            }
        };
        if v.is_string() || matches!(self.intl_state(v), Some(State::Locale(_))) {
            return Ok(vec![one(self, v)?]);
        }
        let o = self.to_object(v)?;
        let len = self.length_of(o)?;
        for i in 0..len {
            self.tick()?;
            let k = self.index_key(i);
            if self.has(o, k)? {
                let item = self.get_o(o, k)?;
                let tag = one(self, item)?;
                if !out.contains(&tag) {
                    out.push(tag);
                }
            }
        }
        Ok(out)
    }

    /// ResolveLocale con busqueda por recorte. Rellena el valor de cada clave de `keys`.
    pub(crate) fn resolve_locale(&mut self, requested: &[String], keys: &mut [KeyReq]) -> Resolved {
        let mut found: Option<(String, &'static str, Tag)> = None;
        for r in requested {
            let Some(tag) = Tag::parse(r) else { continue };
            if let Some((loc, data)) = best_available(&tag.base_name()) {
                found = Some((loc, data, tag));
                break;
            }
        }
        let (loc, data_tag, tag) = found.unwrap_or_else(|| {
            let (l, d) = self.default_locale();
            let t = Tag::parse(&l).unwrap_or_default();
            (l, d, Tag { lang: t.lang, script: t.script, region: t.region, ..Tag::default() })
        });
        let mut out = Tag::parse(&loc).unwrap_or_default();
        for k in keys.iter_mut() {
            let mut value = k.supported.first().copied().unwrap_or("");
            let mut in_ext = false;
            if let Some(req) = tag.keyword(k.key) {
                let req = if req.is_empty() { "true" } else { req };
                if let Some(s) = k.supported.iter().find(|s| **s == req) {
                    value = s;
                    in_ext = true;
                }
            }
            if let Some(opt) = &k.option
                && let Some(s) = k.supported.iter().find(|s| **s == opt)
                && *s != value
            {
                value = s;
                in_ext = false;
            }
            if in_ext {
                out.set_keyword(k.key, if value == "true" { "" } else { value });
            }
            k.value = value;
        }
        let region = if tag.region.is_empty() { likely_region(&tag.lang) } else { tag.region.clone() };
        Resolved { node: data::locale(data_tag), locale: out.to_string(), lang: tag.lang.clone(), region, data: data_tag }
    }

    /// Objeto con propiedades de datos, en orden.
    pub(crate) fn plain(&mut self, props: &[(&str, Value)]) -> Res<Value> {
        let o = self.new_object();
        for (k, v) in props {
            if !v.is_undefined() {
                let key = self.key(k);
                self.create_data(o, key, *v)?;
            }
        }
        Ok(Value::obj(o))
    }
    pub(crate) fn str_array(&mut self, items: &[String]) -> Value {
        let v: Vec<Value> = items.iter().map(|s| self.str(s)).collect();
        Value::obj(self.new_array(v))
    }
    /// Array de `{ type, value }` (mas `extra` si se indica) a partir de las partes.
    pub(crate) fn parts_array(&mut self, parts: &[Part], extra: Option<(&str, &[&str])>) -> Res<Value> {
        self.charge(parts.len() * 96)?;
        let mut out = Vec::with_capacity(parts.len());
        for (i, (t, v)) in parts.iter().enumerate() {
            let tv = self.str(t);
            let vv = self.str(v);
            let o = self.plain(&[("type", tv), ("value", vv)])?;
            if let (Some((name, vals)), Some(ob)) = (extra, o.as_obj())
                && let Some(x) = vals.get(i).filter(|x| !x.is_empty())
            {
                let xv = self.str(x);
                let k = self.key(name);
                self.create_data(ob, k, xv)?;
            }
            out.push(o);
        }
        Ok(Value::obj(self.new_array(out)))
    }
    /// Funcion enlazada al objeto (`format`, `compare`), creada la primera vez.
    pub(crate) fn bound_fn(&mut self, this: Value, len: u32, f: NativeFn) -> Res<Value> {
        let Some(o) = this.as_obj() else { return Ok(Value::UNDEFINED) };
        if let Kind::Intl(d) = &self.heap.obj(o).kind
            && !d.held.is_undefined()
        {
            return Ok(d.held);
        }
        let func = Value::obj(self.native_data("", len, f, 0, this));
        if let Kind::Intl(d) = &mut self.heap.obj_mut(o).kind {
            d.held = func;
        }
        Ok(func)
    }
}

/// Une las partes en una cadena.
pub(crate) fn join(parts: &[Part]) -> String {
    parts.iter().map(|p| p.1.as_str()).collect()
}

/// Trozo de un patron de CLDR: texto fijo o argumento `{n}`.
pub(crate) enum Piece<'a> {
    Lit(&'a str),
    Arg(usize),
}

/// Divide un patron de CLDR en texto fijo y argumentos `{0}`, `{1}`...
pub(crate) fn pieces(pattern: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        let Some(j) = rest[i..].find('}') else { break };
        if i > 0 {
            out.push(Piece::Lit(&rest[..i]));
        }
        if let Ok(n) = rest[i + 1..i + j].parse::<usize>() {
            out.push(Piece::Arg(n));
        }
        rest = &rest[i + j + 1..];
    }
    if !rest.is_empty() {
        out.push(Piece::Lit(rest));
    }
    out
}

/// Sustituye los argumentos de un patron por cadenas.
pub(crate) fn fill_str(pattern: &str, args: &[&str]) -> String {
    let mut s = String::new();
    for p in pieces(pattern) {
        match p {
            Piece::Lit(l) => s.push_str(l),
            Piece::Arg(i) => s.push_str(args.get(i).copied().unwrap_or("")),
        }
    }
    s
}

fn supported_locales_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let list = rt.canonical_locales(rt.arg(&a, 0))?;
    let opts = rt.coerce_opts(rt.arg(&a, 1))?;
    rt.opt_matcher(opts)?;
    let ok: Vec<String> = list.into_iter().filter(|l| best_available(&without_extensions(l)).is_some()).collect();
    Ok(rt.str_array(&ok))
}

fn get_canonical_locales(rt: &mut Runtime, a: Args) -> Res<Value> {
    let list = rt.canonical_locales(rt.arg(&a, 0))?;
    Ok(rt.str_array(&list))
}

fn supported_values_of(rt: &mut Runtime, a: Args) -> Res<Value> {
    let key = rt.to_rust_string(rt.arg(&a, 0))?;
    let mut v: Vec<String> = match key.as_str() {
        "calendar" => vec!["gregory".into(), "iso8601".into()],
        "collation" => Vec::new(),
        "currency" => {
            let t = data::table("currencies");
            (0..t.len()).map(|i| t.s(i).to_string()).collect()
        }
        "numberingSystem" => vec!["latn".into()],
        "timeZone" => datetime::supported_zones(rt),
        "unit" => number::UNITS.iter().map(|s| s.to_string()).collect(),
        _ => return Err(rt.range_err(&format!("Invalid key : {}", key.chars().take(32).collect::<String>()))),
    };
    v.sort();
    v.dedup();
    Ok(rt.str_array(&v))
}

pub(crate) fn init(rt: &mut Runtime) {
    let intl = rt.new_object();
    rt.tag(intl, "Intl");
    rt.method(intl, "getCanonicalLocales", 1, get_canonical_locales);
    rt.method(intl, "supportedValuesOf", 1, supported_values_of);
    locale::init(rt, intl);
    collator::init(rt, intl);
    number::init(rt, intl);
    plural::init(rt, intl);
    datetime::init(rt, intl);
    duration::init(rt, intl);
    misc::init(rt, intl);
    segmenter::init(rt, intl);
    let g = rt.global;
    let k = rt.key("Intl");
    rt.def(g, k, Value::obj(intl), A_WC);
}
