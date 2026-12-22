//! Etiquetas de idioma (BCP 47 segun UTS 35): analisis, forma canonica, subetiquetas
//! probables e `Intl.Locale`.

use super::data;
use super::*;

/// Extension `t`: idioma de origen y campos.
type Transform = (Option<Box<Tag>>, Vec<(String, String)>);

/// Etiqueta de idioma analizada.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Tag {
    pub lang: String,
    pub script: String,
    pub region: String,
    pub variants: Vec<String>,
    /// Atributos y palabras clave de la extension `u`.
    pub attrs: Vec<String>,
    pub kw: Vec<(String, String)>,
    /// Extension `t`: idioma de origen y campos.
    pub t: Option<Transform>,
    /// Otras extensiones, cada una con su letra delante.
    pub other: Vec<String>,
    pub private: String,
}

fn alpha(s: &str) -> bool {
    s.bytes().all(|c| c.is_ascii_alphabetic())
}
fn digit(s: &str) -> bool {
    s.bytes().all(|c| c.is_ascii_digit())
}
fn alnum(s: &str) -> bool {
    !s.is_empty() && s.len() <= 8 && s.bytes().all(|c| c.is_ascii_alphanumeric())
}
fn is_lang(s: &str) -> bool {
    alpha(s) && matches!(s.len(), 2 | 3 | 5..=8)
}
fn is_script(s: &str) -> bool {
    alpha(s) && s.len() == 4
}
fn is_region(s: &str) -> bool {
    (alpha(s) && s.len() == 2) || (digit(s) && s.len() == 3)
}
fn is_variant(s: &str) -> bool {
    alnum(s) && (s.len() >= 5 || (s.len() == 4 && s.as_bytes()[0].is_ascii_digit()))
}
fn title(s: &str) -> String {
    let mut o = s.to_ascii_lowercase();
    if let Some(f) = o.get_mut(0..1) {
        f.make_ascii_uppercase();
    }
    o
}

impl Tag {
    /// Idioma, escritura, region y variantes desde `parts[*i]`.
    fn parse_base(parts: &[&str], i: &mut usize) -> Option<Tag> {
        let mut t = Tag::default();
        let l = parts.get(*i)?;
        if !is_lang(l) {
            return None;
        }
        t.lang = l.to_ascii_lowercase();
        *i += 1;
        if let Some(s) = parts.get(*i).filter(|s| is_script(s)) {
            t.script = title(s);
            *i += 1;
        }
        if let Some(s) = parts.get(*i).filter(|s| is_region(s)) {
            t.region = s.to_ascii_uppercase();
            *i += 1;
        }
        while let Some(s) = parts.get(*i).filter(|s| is_variant(s)) {
            let v = s.to_ascii_lowercase();
            if t.variants.contains(&v) {
                return None;
            }
            t.variants.push(v);
            *i += 1;
        }
        Some(t)
    }

    /// Analiza una etiqueta bien formada (`unicode_locale_id`); no la canoniza.
    pub fn parse(s: &str) -> Option<Tag> {
        if s.len() > 256 || !s.is_ascii() {
            return None;
        }
        let parts: Vec<&str> = s.split('-').collect();
        if parts.iter().any(|p| !alnum(p)) {
            return None;
        }
        let mut i = 0;
        let mut t = Tag::parse_base(&parts, &mut i)?;
        let mut seen: Vec<u8> = Vec::new();
        while i < parts.len() {
            let single = parts[i].to_ascii_lowercase();
            if single.len() != 1 {
                return None;
            }
            let c = single.as_bytes()[0];
            if seen.contains(&c) {
                return None;
            }
            seen.push(c);
            i += 1;
            let is_key = |p: &str| p.len() == 2 && p.as_bytes()[1].is_ascii_alphabetic();
            match c {
                b'x' => {
                    if i >= parts.len() {
                        return None;
                    }
                    t.private = parts[i..].join("-").to_ascii_lowercase();
                    i = parts.len();
                }
                b'u' => {
                    let start = i;
                    while i < parts.len() && parts[i].len() >= 3 {
                        let a = parts[i].to_ascii_lowercase();
                        if !t.attrs.contains(&a) {
                            t.attrs.push(a);
                        }
                        i += 1;
                    }
                    while i < parts.len() && is_key(parts[i]) {
                        let key = parts[i].to_ascii_lowercase();
                        i += 1;
                        let mut val = Vec::new();
                        while i < parts.len() && parts[i].len() >= 3 {
                            val.push(parts[i].to_ascii_lowercase());
                            i += 1;
                        }
                        if !t.kw.iter().any(|k| k.0 == key) {
                            t.kw.push((key, val.join("-")));
                        }
                    }
                    if i == start {
                        return None;
                    }
                }
                b't' => {
                    let start = i;
                    let mut lang = None;
                    if parts.get(i).is_some_and(|p| is_lang(p)) {
                        lang = Some(Box::new(Tag::parse_base(&parts, &mut i)?));
                    }
                    let mut fields: Vec<(String, String)> = Vec::new();
                    while i < parts.len() && parts[i].len() == 2 && parts[i].as_bytes()[0].is_ascii_alphabetic() && parts[i].as_bytes()[1].is_ascii_digit() {
                        let key = parts[i].to_ascii_lowercase();
                        i += 1;
                        let mut val = Vec::new();
                        while i < parts.len() && parts[i].len() >= 3 {
                            val.push(parts[i].to_ascii_lowercase());
                            i += 1;
                        }
                        if val.is_empty() || fields.iter().any(|f| f.0 == key) {
                            return None;
                        }
                        fields.push((key, val.join("-")));
                    }
                    if i == start {
                        return None;
                    }
                    t.t = Some((lang, fields));
                }
                _ => {
                    let start = i;
                    while i < parts.len() && parts[i].len() >= 2 {
                        i += 1;
                    }
                    if i == start {
                        return None;
                    }
                    t.other.push(format!("{single}-{}", parts[start..i].join("-").to_ascii_lowercase()));
                }
            }
        }
        Some(t)
    }

    /// Idioma, escritura, region y variantes.
    pub fn base_name(&self) -> String {
        let mut s = self.lang.clone();
        for p in [&self.script, &self.region] {
            if !p.is_empty() {
                s.push('-');
                s.push_str(p);
            }
        }
        for v in &self.variants {
            s.push('-');
            s.push_str(v);
        }
        s
    }

    pub fn keyword(&self, key: &str) -> Option<&str> {
        self.kw.iter().find(|k| k.0 == key).map(|k| k.1.as_str())
    }
    pub fn set_keyword(&mut self, key: &str, value: &str) {
        match self.kw.iter_mut().find(|k| k.0 == key) {
            Some(k) => k.1 = value.to_string(),
            None => {
                self.kw.push((key.to_string(), value.to_string()));
                self.kw.sort();
            }
        }
    }

    /// Sustituye idioma, region, escritura y variantes en desuso por sus equivalentes (UTS 35).
    fn apply_aliases(&mut self) {
        let lalias = data::table("lalias");
        for _ in 0..8 {
            let mut keys: Vec<(String, Vec<String>)> = Vec::new();
            let mut sets: Vec<Vec<String>> = self.variants.iter().map(|v| vec![v.clone()]).collect();
            if self.variants.len() == 2 {
                sets.insert(0, self.variants.clone());
            }
            sets.push(Vec::new());
            for vs in sets {
                for lang in [self.lang.as_str(), "und"] {
                    for (sc, rg) in [(true, true), (false, true), (true, false), (false, false)] {
                        if (sc && self.script.is_empty()) || (rg && self.region.is_empty()) {
                            continue;
                        }
                        let mut k = lang.to_string();
                        if sc {
                            k.push('-');
                            k.push_str(&self.script.to_ascii_lowercase());
                        }
                        if rg {
                            k.push('-');
                            k.push_str(&self.region.to_ascii_lowercase());
                        }
                        for v in &vs {
                            k.push('-');
                            k.push_str(v);
                        }
                        if k != "und" {
                            keys.push((k, vs.clone()));
                        }
                    }
                }
            }
            let Some((used, rep)) = keys.iter().find_map(|(k, vs)| lalias.get_str(k).map(|r| ((k.clone(), vs.clone()), r))) else { break };
            let Some(r) = Tag::parse(rep) else { break };
            let key_tag = Tag::parse(&used.0);
            if r.lang != "und" {
                self.lang = r.lang;
            }
            // Lo que la regla nombra se sustituye; lo demas solo se rellena si faltaba.
            if self.script.is_empty() || key_tag.as_ref().is_some_and(|k| !k.script.is_empty()) {
                self.script = r.script;
            }
            if self.region.is_empty() || key_tag.as_ref().is_some_and(|k| !k.region.is_empty()) {
                self.region = r.region;
            }
            self.variants.retain(|v| !used.1.contains(v));
            for v in r.variants {
                if !self.variants.contains(&v) {
                    self.variants.push(v);
                }
            }
        }
        if let Some(s) = data::table("salias").get_str(&self.script.to_ascii_lowercase()) {
            self.script = s.to_string();
        }
        if let Some(r) = data::table("ralias").get_str(&self.region.to_ascii_lowercase()) {
            let mut options = r.split(' ');
            let first = options.next().unwrap_or("");
            let mut pick = first;
            if r.contains(' ') {
                let mut probe = Tag { lang: self.lang.clone(), script: self.script.clone(), ..Tag::default() };
                probe.maximize();
                if let Some(o) = r.split(' ').find(|o| *o == probe.region) {
                    pick = o;
                }
            }
            self.region = pick.to_string();
        }
        let valias = data::table("valias");
        for v in &mut self.variants {
            if let Some(r) = valias.get_str(v) {
                *v = r.to_string();
            }
        }
    }

    /// Forma canonica: mayusculas y minusculas, orden y equivalencias.
    pub fn canonicalize(&mut self) {
        self.apply_aliases();
        self.variants.sort();
        self.variants.dedup();
        self.attrs.sort();
        self.kw.sort();
        for (k, v) in &mut self.kw {
            let alias = match (k.as_str(), v.as_str()) {
                ("ca", "gregorian") => "gregory",
                ("ca", "islamicc") => "islamic-civil",
                ("ca", "ethiopic-amete-alem") => "ethioaa",
                ("kb" | "kc" | "kh" | "kk" | "kn", "yes") => "",
                ("ks", "primary") => "level1",
                ("ks", "secondary") => "level2",
                ("ks", "tertiary") => "level3",
                ("ks", "quaternary") => "level4",
                ("ks", "identical") => "identic",
                ("ms", "imperial") => "uksystem",
                ("tz", "cnckg") => "cnsha",
                ("tz", "eire") => "iedub",
                ("tz", "est") => "papty",
                ("tz", "gmt0") => "gmt",
                ("tz", "uct" | "zulu") => "utc",
                (_, "true") => "",
                _ => continue,
            };
            *v = alias.to_string();
        }
        if let Some((lang, fields)) = &mut self.t {
            if let Some(l) = lang {
                l.canonicalize();
            }
            fields.sort();
            for (k, v) in fields.iter_mut() {
                if k == "m0" && v == "names" {
                    *v = "prprname".to_string();
                }
            }
        }
        self.other.sort();
    }

    /// Completa escritura y region con las mas probables. Devuelve si encontro datos.
    pub fn maximize(&mut self) -> bool {
        let likely = data::table("likely");
        let lang = if self.lang.is_empty() { "und" } else { &self.lang };
        let join = |l: &str, s: &str, r: &str| {
            let mut k = l.to_string();
            for p in [s, r] {
                if !p.is_empty() {
                    k.push('-');
                    k.push_str(p);
                }
            }
            k
        };
        let mut tries = vec![join(lang, &self.script, &self.region), join(lang, "", &self.region), join(lang, &self.script, ""), join(lang, "", "")];
        if lang != "und" && !self.script.is_empty() {
            tries.push(join("und", &self.script, ""));
        }
        for k in tries {
            if let Some(Some(m)) = likely.get_str(&k).map(Tag::parse) {
                if self.lang.is_empty() || self.lang == "und" {
                    self.lang = m.lang;
                }
                if self.script.is_empty() {
                    self.script = m.script;
                }
                if self.region.is_empty() {
                    self.region = m.region;
                }
                return true;
            }
        }
        false
    }

    /// Quita la escritura y la region que se deducen del resto.
    pub fn minimize(&mut self) {
        let mut max = self.clone();
        if !max.maximize() {
            return;
        }
        let base = |l: &str, s: &str, r: &str| Tag { lang: l.to_string(), script: s.to_string(), region: r.to_string(), ..Tag::default() };
        for cand in [base(&max.lang, "", ""), base(&max.lang, "", &max.region), base(&max.lang, &max.script, "")] {
            let mut m = cand.clone();
            m.maximize();
            if (m.lang.as_str(), m.script.as_str(), m.region.as_str()) == (max.lang.as_str(), max.script.as_str(), max.region.as_str()) {
                self.lang = cand.lang;
                self.script = cand.script;
                self.region = cand.region;
                return;
            }
        }
        self.lang = max.lang;
        self.script = max.script;
        self.region = max.region;
    }
}

impl std::fmt::Display for Tag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.base_name())?;
        let mut exts: Vec<(char, String)> = self.other.iter().map(|e| (e.chars().next().unwrap_or('a'), e.clone())).collect();
        if let Some((lang, fields)) = &self.t {
            let mut s = String::from("t");
            if let Some(l) = lang {
                s.push('-');
                s.push_str(&l.base_name().to_ascii_lowercase());
            }
            for (k, v) in fields {
                s.push_str(&format!("-{k}-{v}"));
            }
            exts.push(('t', s));
        }
        if !self.attrs.is_empty() || !self.kw.is_empty() {
            let mut s = String::from("u");
            for a in &self.attrs {
                s.push('-');
                s.push_str(a);
            }
            for (k, v) in &self.kw {
                s.push('-');
                s.push_str(k);
                if !v.is_empty() {
                    s.push('-');
                    s.push_str(v);
                }
            }
            exts.push(('u', s));
        }
        exts.sort();
        for (_, e) in exts {
            write!(f, "-{e}")?;
        }
        if !self.private.is_empty() {
            write!(f, "-x-{}", self.private)?;
        }
        Ok(())
    }
}

/// Etiqueta canonica, o None si no esta bien formada.
pub(crate) fn canonical(s: &str) -> Option<String> {
    let mut t = Tag::parse(s)?;
    t.canonicalize();
    Some(t.to_string())
}

/// Valor de tipo de una palabra clave Unicode: (3*8alphanum) *("-" (3*8alphanum)).
pub(crate) fn is_type(s: &str) -> bool {
    !s.is_empty() && s.split('-').all(|p| (3..=8).contains(&p.len()) && p.bytes().all(|c| c.is_ascii_alphanumeric()))
}

fn this_tag(rt: &mut Runtime, v: Value) -> Res<Rc<Tag>> {
    match rt.intl_state(v) {
        Some(State::Locale(t)) => Ok(t.clone()),
        _ => Err(rt.type_err("Intl.Locale method called on incompatible receiver")),
    }
}

fn locale_ctor(rt: &mut Runtime, a: Args) -> Res<Value> {
    if a.new_target.is_empty() {
        return Err(rt.type_err("Constructor Intl.Locale requires 'new'"));
    }
    let proto = rt.proto_from_ctor(a.new_target, P::IntlLocale)?;
    let tag = rt.arg(&a, 0);
    if !tag.is_string() && !tag.is_object() {
        return Err(rt.type_err("First argument to Intl.Locale constructor can't be empty or missing"));
    }
    let text = match rt.intl_state(tag) {
        Some(State::Locale(t)) => t.to_string(),
        _ => rt.to_rust_string(tag)?,
    };
    let opts = rt.coerce_opts(rt.arg(&a, 1))?;
    let Some(mut t) = Tag::parse(&text) else {
        return Err(rt.range_err(&format!("Incorrect locale information provided: {}", text.chars().take(64).collect::<String>())));
    };
    t.canonicalize();
    let lang = rt.opt_string(opts, "language")?;
    if let Some(l) = &lang {
        if !is_lang(l) {
            return Err(rt.range_err("Incorrect locale information provided"));
        }
        t.lang = l.to_ascii_lowercase();
    }
    if let Some(s) = rt.opt_string(opts, "script")? {
        if !is_script(&s) {
            return Err(rt.range_err("Incorrect locale information provided"));
        }
        t.script = title(&s);
    }
    if let Some(r) = rt.opt_string(opts, "region")? {
        if !is_region(&r) {
            return Err(rt.range_err("Incorrect locale information provided"));
        }
        t.region = r.to_ascii_uppercase();
    }
    if let Some(v) = rt.opt_string(opts, "variants")? {
        let list: Vec<String> = v.split('-').map(|p| p.to_ascii_lowercase()).collect();
        let dup = list.iter().enumerate().any(|(i, p)| list[..i].contains(p));
        if v.is_empty() || dup || !list.iter().all(|p| is_variant(p)) {
            return Err(rt.range_err("Incorrect locale information provided"));
        }
        t.variants = list;
    }
    t.canonicalize();
    for (name, key) in [("calendar", "ca"), ("collation", "co"), ("firstDayOfWeek", "fw")] {
        if let Some(mut v) = rt.opt_string(opts, name)? {
            if key == "fw" {
                v = locale_info::weekday_name(&v).to_string();
            }
            if !is_type(&v) {
                return Err(rt.range_err(&format!("Invalid {name}")));
            }
            t.set_keyword(key, &v.to_ascii_lowercase());
        }
    }
    let hc = rt.opt_enum(opts, "hourCycle", &["h11", "h12", "h23", "h24"])?;
    if let Some(v) = hc {
        t.set_keyword("hc", v);
    }
    let kf = rt.opt_enum(opts, "caseFirst", &["upper", "lower", "false"])?;
    if let Some(v) = kf {
        t.set_keyword("kf", v);
    }
    if let Some(b) = rt.opt_bool(opts, "numeric")? {
        t.set_keyword("kn", if b { "true" } else { "false" });
    }
    if let Some(v) = rt.opt_string(opts, "numberingSystem")? {
        if !is_type(&v) {
            return Err(rt.range_err("Invalid numberingSystem"));
        }
        t.set_keyword("nu", &v.to_ascii_lowercase());
    }
    t.canonicalize();
    Ok(Value::obj(rt.intl_object(proto, State::Locale(Rc::new(t)))))
}

/// maximize (0), minimize (1), toString (2).
fn locale_method(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let t = this_tag(rt, a.this)?;
    if which == 2 {
        return Ok(rt.str(&t.to_string()));
    }
    let mut n = (*t).clone();
    if which == 0 {
        n.maximize();
    } else {
        n.minimize();
    }
    let proto = Value::obj(rt.proto(P::IntlLocale));
    Ok(Value::obj(rt.intl_object(proto, State::Locale(Rc::new(n)))))
}

/// baseName (0), calendar (1), caseFirst (2), collation (3), hourCycle (4), numeric (5),
/// numberingSystem (6), language (7), script (8), region (9), variants (10), firstDayOfWeek (11).
fn locale_getter(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let t = this_tag(rt, a.this)?;
    let opt = |rt: &mut Runtime, s: &str| if s.is_empty() { Value::UNDEFINED } else { rt.str(s) };
    let kw = |rt: &mut Runtime, k: &str| match t.keyword(k) {
        Some(v) => rt.str(v),
        None => Value::UNDEFINED,
    };
    Ok(match which {
        0 => rt.str(&t.base_name()),
        1 => kw(rt, "ca"),
        2 => kw(rt, "kf"),
        3 => kw(rt, "co"),
        4 => kw(rt, "hc"),
        5 => Value::boolean(matches!(t.keyword("kn"), Some("" | "true"))),
        6 => kw(rt, "nu"),
        7 => rt.str(&t.lang),
        8 => opt(rt, &t.script),
        9 => opt(rt, &t.region),
        10 => opt(rt, &t.variants.join("-")),
        _ => kw(rt, "fw"),
    })
}

fn locale_info_method(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let t = this_tag(rt, a.this)?;
    locale_info::info(rt, which, &t)
}

pub(super) fn init(rt: &mut Runtime, intl: ObjId) {
    let p = rt.proto(P::IntlLocale);
    rt.intl_ctor(intl, "Locale", 1, locale_ctor, p);
    for (i, n) in ["maximize", "minimize", "toString"].into_iter().enumerate() {
        rt.method_magic(p, n, 0, locale_method, i as i32);
    }
    let getters = [
        "baseName",
        "calendar",
        "caseFirst",
        "collation",
        "hourCycle",
        "numeric",
        "numberingSystem",
        "language",
        "script",
        "region",
        "variants",
        "firstDayOfWeek",
    ];
    for (i, n) in getters.into_iter().enumerate() {
        rt.getter_magic(p, n, locale_getter, i as i32);
    }
    for (i, n) in locale_info::NAMES.into_iter().enumerate() {
        rt.method_magic(p, n, 0, locale_info_method, i as i32);
    }
    rt.tag(p, "Intl.Locale");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_canonicalized() {
        for (a, b) in [
            ("EN-us", "en-US"),
            ("es-latn-es", "es-Latn-ES"),
            ("de-DE-u-co-phonebk-ca-islamicc", "de-DE-u-ca-islamic-civil-co-phonebk"),
            ("iw", "he"),
            ("cmn-hans-cn", "zh-Hans-CN"),
            ("en-840", "en-US"),
            ("sl-rozaj-biske-1994", "sl-1994-biske-rozaj"),
            ("en-u-kn-true", "en-u-kn"),
            ("und-x-priv", "und-x-priv"),
            ("en-t-hi-latn-h0-hybrid", "en-t-hi-latn-h0-hybrid"),
            ("sgn-GR", "gss"),
            ("hy-arevela", "hy"),
            ("ru-SU", "ru-RU"),
        ] {
            assert_eq!(canonical(a).as_deref(), Some(b), "{a}");
        }
        for bad in
            ["", "e", "en-", "en--US", "abcd", "en-u", "en-a-b-a-c", "en-fonipa-fonipa", "i-klingon", "en_US", "x-private", "root", "en-u-ca-gregory-u-nu-latn"]
        {
            assert_eq!(canonical(bad), None, "{bad}");
        }
    }

    #[test]
    fn likely_subtags() {
        let max = |s: &str| {
            let mut t = Tag::parse(s).unwrap();
            t.maximize();
            t.to_string()
        };
        let min = |s: &str| {
            let mut t = Tag::parse(s).unwrap();
            t.minimize();
            t.to_string()
        };
        assert_eq!(max("es"), "es-Latn-ES");
        assert_eq!(max("zh-TW"), "zh-Hant-TW");
        assert_eq!(max("und-US"), "en-Latn-US");
        assert_eq!(min("es-Latn-ES"), "es");
        assert_eq!(min("zh-Hant-TW"), "zh-TW");
        assert_eq!(min("en-Latn-GB"), "en-GB");
    }
}
