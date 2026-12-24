//! Cascada: de las declaraciones aplicables a un elemento a su estilo computado.

use crate::color::Color;
use crate::context::{Ctx, ElementCx};
use crate::custom::{CustomMap, Substitution};
use crate::declaration::{CssWide, DeclId, DeclarationBlock, RawValue, Value};
use crate::device::Device;
use crate::parser::Parser;
use crate::properties::{ComputedStyle, Font, LonghandId, PropertyValue, parse_value};
use crate::registered::{Registry, uses_font_units};
use crate::shorthand;
use crate::stylist::Origin;
use crate::token::{Token, tokenize};
use crate::util::FastMap;
use crate::values::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

/// Bloque de declaraciones aplicable, con su posicion en la cascada.
#[derive(Clone)]
pub(crate) struct Applied {
    pub block: Rc<DeclarationBlock>,
    /// De este bloque se toman las declaraciones `!important` (o las normales).
    pub important: bool,
    pub origin: Origin,
    /// Posicion de la capa; 0 para los atributos de presentacion.
    pub layer: u32,
    pub specificity: u32,
    /// Lo cerca que queda la raiz de su `@scope` (mayor, mas cerca); 0 sin `@scope`.
    pub proximity: u32,
    pub order: u32,
    /// Procede del atributo `style`: gana a cualquier regla de su mismo origen e importancia.
    pub attached: bool,
    /// Limites de sombra entre el arbol de la regla y el documento. Entre declaraciones
    /// normales gana el contexto exterior; entre importantes, el interior.
    pub depth: u8,
}

impl Applied {
    /// Clave de orden: mayor gana.
    fn key(&self) -> (u8, u8, bool, u32, u32, u32, u32) {
        let tier = match (self.important, self.origin) {
            (false, Origin::UserAgent) => 0,
            (false, Origin::User) => 1,
            (false, Origin::Author) => 2,
            (true, Origin::Author) => 4,
            (true, Origin::User) => 5,
            (true, Origin::UserAgent) => 6,
        };
        // Entre declaraciones importantes, el orden de las capas se invierte.
        let layer = if self.important { u32::MAX - self.layer } else { self.layer };
        let context = if self.important { self.depth } else { u8::MAX - self.depth };
        (tier, context, self.attached, layer, self.specificity, self.proximity, self.order)
    }

    /// Ordena de mayor a menor prioridad.
    pub fn sort(list: &mut [Applied]) {
        list.sort_by_key(|a| std::cmp::Reverse(a.key()));
    }
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Decl(&'a Value),
    /// Valor impuesto por una animacion o transicion en curso.
    Direct(&'a PropertyValue),
}

#[derive(Clone, Copy)]
struct Winner<'a> {
    /// Propiedad declarada; si es logica, se aplica sobre su fisica.
    declared: LonghandId,
    source: Source<'a>,
    /// Orden en que se encontro: menor es mas prioritario.
    rank: u32,
    important: bool,
}

/// Suelo que deja `revert` o `revert-layer`: solo valen declaraciones por debajo de el.
#[derive(Clone, Copy)]
struct Floor {
    origin: Origin,
    /// `Some` para `revert-layer`.
    layer: Option<u32>,
    /// El `revert-layer` estaba en un atributo `style`: vuelve a las reglas de su origen.
    attached: bool,
}

impl Floor {
    fn allows(&self, a: &Applied) -> bool {
        match self.layer {
            _ if a.origin < self.origin => true,
            Some(_) if a.origin == self.origin && self.attached => !a.attached,
            Some(l) => a.origin == self.origin && !a.attached && a.layer < l,
            None => false,
        }
    }
}

/// Datos del entorno que no cambian durante una pasada.
pub(crate) struct CascadeEnv<'a> {
    pub device: &'a Device,
    pub initial: &'a Rc<ComputedStyle>,
    /// Estilo del que hereda el elemento raiz.
    pub base: &'a Rc<ComputedStyle>,
    /// Presupuesto de bytes para expansiones grandes de `var()`.
    pub var_budget: &'a Cell<usize>,
    pub viewport_used: &'a Cell<bool>,
    /// Las propiedades registradas del documento.
    pub registry: &'a Registry,
}

pub(crate) struct ElementInput<'a> {
    pub parent: Option<&'a Rc<ComputedStyle>>,
    /// Fuente del elemento raiz; `None` si el elemento es la raiz.
    pub root_font: Option<&'a Rc<Font>>,
    pub container: (Option<f32>, Option<f32>),
    pub animated: Option<&'a [PropertyValue]>,
    /// Valores que imponen animaciones y transiciones a propiedades personalizadas.
    pub animated_custom: Option<&'a [AnimatedCustom]>,
    /// Es un pseudoelemento: no se le aplican los ajustes propios de elementos.
    pub pseudo: bool,
    /// Con `display: contents` no tiene caja: se computa `none` (campos, imagenes...).
    pub no_contents: bool,
}

/// Nombre y valor computado de una propiedad personalizada animada.
pub type AnimatedCustom = (Rc<str>, Option<Rc<str>>);

/// Memoria de trabajo que se reutiliza entre elementos.
pub(crate) struct Scratch {
    floors: Vec<Option<Floor>>,
    /// Por propiedad, posicion mas uno de su ganadora en la lista de la pasada; 0 si no hay.
    slots: Vec<u32>,
    touched: Vec<LonghandId>,
    /// La ultima cascada tomo del padre alguna propiedad que no se hereda (`inherit`
    /// explicito): ese elemento depende de algo mas que de lo heredable del padre.
    pub(crate) parent_dep: bool,
    /// Variables heredadas de las que depende la ultima cascada, resumidas con
    pub(crate) var_refs: crate::custom::VarRefs,
    /// Las variables propias de la ultima cascada, si declaro alguna.
    pub(crate) own_vars: Option<OwnVars>,
    /// Propiedades heredadas independientes ([`INDEPENDENT`]) que la ultima cascada declaro.
    pub(crate) declared_indep: u8,
}

/// Propiedades heredadas que nada mas usa al calcular (como las "independent inherited
/// properties" de Blink): si en el padre solo cambian ellas, un hijo que no las declara las
/// copia sin pasar por la cascada.
pub(crate) const INDEPENDENT: [LonghandId; 2] = [LonghandId::visibility, LonghandId::pointer_events];

pub(crate) fn independent_bit(id: LonghandId) -> u8 {
    INDEPENDENT.iter().position(|x| *x == id).map_or(0, |i| 1 << i)
}

impl Default for Scratch {
    fn default() -> Self {
        Self {
            floors: vec![None; LonghandId::COUNT],
            slots: vec![0; LonghandId::COUNT],
            touched: Vec::new(),
            parent_dep: false,
            var_refs: crate::custom::VarRefs::None,
            own_vars: None,
            declared_indep: 0,
        }
    }
}

/// Ganadoras de la cascada por propiedad. Solo guarda las que hay; el indice por propiedad
/// vive en [`Scratch`] para no reservar ni limpiar una tabla entera por elemento.
struct Winners<'a, 's> {
    list: Vec<Winner<'a>>,
    slots: &'s mut [u32],
}

impl<'a> Winners<'a, '_> {
    fn get(&self, id: LonghandId) -> Option<Winner<'a>> {
        let slot = self.slots[id.index()];
        (slot != 0).then(|| self.list[slot as usize - 1])
    }

    fn set(&mut self, id: LonghandId, w: Winner<'a>) {
        let slot = &mut self.slots[id.index()];
        if *slot == 0 {
            self.list.push(w);
            *slot = self.list.len() as u32;
        } else {
            self.list[*slot as usize - 1] = w;
        }
    }
}

/// Propiedades que deben calcularse antes que el resto, en este orden, porque otras
/// dependen de ellas: esquema de color, modo de escritura y fuente.
const EARLY: [LonghandId; 12] = [
    LonghandId::color_scheme,
    LonghandId::writing_mode,
    LonghandId::direction,
    LonghandId::font_family,
    LonghandId::font_weight,
    LonghandId::font_style,
    LonghandId::font_stretch,
    LonghandId::font_size,
    LonghandId::font_variant_caps,
    LonghandId::font_kerning,
    LonghandId::font_optical_sizing,
    // Ultima: sus porcentajes y `em` se refieren al tamano de fuente ya calculado.
    LonghandId::line_height,
];

fn is_monospace(font: &Font) -> bool {
    matches!(&*font.font_family, [FontFamily::Generic(GenericFamily::Monospace)])
}

/// Forma en que se dio `font-size`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SizeKind {
    /// `medium`, `small`...: ya se calcula con el tamano predeterminado de su familia.
    Keyword,
    /// Porcentaje, `em`, `larger`...: explicito solo si lo era el del padre.
    Relative,
    Absolute,
}

/// Clasifica el texto de `font-size` (o del shorthand `font`, hasta la `/` de la altura de
/// linea).
fn font_size_kind(text: &str) -> SizeKind {
    for t in tokenize(text) {
        match &t.token {
            Token::Delim('/') => break,
            Token::Ident(k) => match &*crate::util::lower(k) {
                "xx-small" | "x-small" | "small" | "medium" | "large" | "x-large" | "xx-large" | "xxx-large" | "-webkit-xxx-large" => return SizeKind::Keyword,
                "larger" | "smaller" => return SizeKind::Relative,
                _ => {}
            },
            Token::Percentage(_) => return SizeKind::Relative,
            Token::Dimension { unit, .. } => {
                let u = crate::util::lower(unit);
                let u = u.strip_prefix('r').unwrap_or(&u);
                if matches!(u, "em" | "ex" | "ch" | "cap" | "ic" | "lh") {
                    return SizeKind::Relative;
                }
                return SizeKind::Absolute;
            }
            _ => {}
        }
    }
    SizeKind::Absolute
}

/// Variables propias de un elemento ya calculadas, antes de unirlas a las heredadas.
pub(crate) type OwnVars = Rc<HashMap<Rc<str>, Option<Rc<str>>>>;

/// Mapa de un elemento con sus variables propias sobre las que hereda de su padre.
pub(crate) fn custom_over(parent: &Rc<CustomMap>, own: &OwnVars, registry: &Registry) -> Rc<CustomMap> {
    let inherited = CustomMap::heritable(parent);
    // Sin cambios respecto al padre, se comparte su mapa.
    if own.iter().all(|(k, v)| inherited.get(k) == v.as_ref()) {
        return inherited;
    }
    if registry.is_empty() {
        return Rc::new(CustomMap::child(&inherited, (**own).clone()));
    }
    // Las registradas con `inherits: false` van aparte, donde los hijos no las ven.
    let (alone, shared): (HashMap<_, _>, HashMap<_, _>) = own
        .iter()
        .filter(|(k, v)| inherited.get(k) != v.as_ref())
        .map(|(k, v)| (k.clone(), v.clone()))
        .partition(|(k, _)| registry.get(k).is_some_and(|r| !r.inherits));
    let base = if shared.is_empty() { inherited } else { Rc::new(CustomMap::child(&inherited, shared)) };
    if alone.is_empty() { base } else { Rc::new(CustomMap::layer(&base, alone)) }
}

/// Resultado de calcular las propiedades personalizadas de un elemento.
struct CustomValues {
    map: Rc<CustomMap>,
    own: OwnVars,
    /// El valor de alguna registrada salio de los datos del elemento.
    dependent: bool,
    /// Alguna pidio con `inherit` un valor que no se hereda.
    parent_dep: bool,
    /// `font-size` y una registrada forman un ciclo: `font-size` queda como sin declarar.
    font_cycle: bool,
}

/// Con que se calculan las propiedades personalizadas.
#[derive(Clone, Copy)]
struct CustomInput<'a> {
    parent: &'a Rc<CustomMap>,
    registry: &'a Registry,
    /// Datos del elemento para computar las registradas; solo hacen falta si las hay.
    element: Option<&'a ElementCx<'a>>,
    /// Lo que usa `font-size`: si ademas usa la fuente, forman un ciclo y toman su inicial.
    font_size_uses: &'a [Box<str>],
    /// Valores animados que ganan a la declaracion.
    animated: &'a [AnimatedCustom],
    budget: &'a Cell<usize>,
}

/// Calcula las propiedades personalizadas del elemento, con deteccion de ciclos.
fn compute_custom(winners: &[(&Rc<str>, &Value)], input: &CustomInput) -> CustomValues {
    let CustomInput { parent, registry, element, font_size_uses, animated, budget } = *input;
    let inherited = CustomMap::heritable(parent);
    let mut own: HashMap<Rc<str>, Option<Rc<str>>> = HashMap::new();
    let mut pending: Vec<(&Rc<str>, &RawValue)> = Vec::new();
    let mut dependent = false;
    let mut parent_dep = false;
    let mut font_cycle = false;
    // Guarda el valor de una declaracion ya sustituida.
    let mut store = |own: &mut HashMap<Rc<str>, Option<Rc<str>>>, name: &Rc<str>, value: Option<Rc<str>>, base: Option<&Rc<str>>| {
        let Some(registration) = registry.get(name) else {
            own.insert(name.clone(), value);
            return;
        };
        let computed = value.and_then(|v| {
            if font_size_uses.iter().any(|u| **u == **name) && uses_font_units(&v) {
                font_cycle = true;
                return registration.computed_initial.clone();
            }
            let Some(element) = element else { return Some(v) };
            let (v, used) = registry.compute(registration, &v, base, element);
            dependent |= used;
            v
        });
        // Invalido al computarlo: como `unset`, no se declara.
        if let Some(v) = computed {
            own.insert(name.clone(), Some(v));
        }
    };
    own.extend(animated.iter().cloned());
    for &(name, value) in winners {
        if animated.iter().any(|a| a.0 == *name) {
            continue;
        }
        let registration = registry.get(name);
        let initial = || registration.and_then(|r| r.computed_initial.clone());
        match value {
            Value::Wide(CssWide::Initial) => {
                own.insert(name.clone(), initial());
            }
            Value::Wide(CssWide::Inherit) if registration.is_some_and(|r| !r.inherits) => {
                own.insert(name.clone(), parent.get(name).cloned());
                parent_dep = true;
            }
            Value::Raw(r) if r.has_vars => pending.push((name, r)),
            Value::Raw(r) => store(&mut own, name, Some(r.text.clone()), r.base.as_ref()),
            _ => {}
        }
    }
    if !pending.is_empty() {
        let index: HashMap<&str, usize> = pending.iter().enumerate().map(|(i, p)| (&**p.0, i)).collect();
        // 0 sin visitar, 1 en curso, 2 resuelta.
        let mut state = vec![0u8; pending.len()];
        for start in 0..pending.len() {
            // Recorrido en profundidad con pila explicita: (propiedad, siguiente dependencia).
            let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
            while let Some(&(cur, dep_i)) = stack.last() {
                if state[cur] == 2 {
                    stack.pop();
                    continue;
                }
                state[cur] = 1;
                let raw = pending[cur].1;
                let next = raw.deps[dep_i..].iter().enumerate().filter_map(|(k, d)| index.get(&**d).map(|i| (dep_i + k, *i))).find(|(_, i)| state[*i] != 2);
                match next {
                    Some((k, dep)) if state[dep] == 0 => {
                        if let Some(top) = stack.last_mut() {
                            top.1 = k + 1;
                        }
                        stack.push((dep, 0));
                    }
                    Some((_, dep)) => {
                        // Ciclo: todas las propiedades que lo forman quedan invalidas (las
                        // registradas, como `unset`).
                        let from = stack.iter().position(|s| s.0 == dep).unwrap_or(0);
                        for (i, _) in &stack[from..] {
                            state[*i] = 2;
                            if registry.get(pending[*i].0).is_none() {
                                own.insert(pending[*i].0.clone(), None);
                            }
                        }
                    }
                    None => {
                        let lookup = |name: &str| match own.get(name) {
                            Some(v) => v.clone(),
                            None => inherited.get(name).cloned(),
                        };
                        let sub = Substitution { lookup: &lookup, budget };
                        let value = sub.run(&raw.text).map(|s| Rc::from(s.trim()));
                        store(&mut own, pending[cur].0, value, raw.base.as_ref());
                        state[cur] = 2;
                        stack.pop();
                    }
                }
            }
        }
    }
    let own = Rc::new(own);
    CustomValues { map: custom_over(parent, &own, registry), own, dependent, parent_dep, font_cycle }
}

struct Computer<'a> {
    env: &'a CascadeEnv<'a>,
    parent: &'a ComputedStyle,
    style: ComputedStyle,
    /// Se copio del padre una propiedad que no se hereda.
    parent_dep: bool,
    /// Shorthands con `var()` ya expandidos para este elemento.
    expanded: FastMap<*const RawValue, Option<Rc<shorthand::Expanded>>>,
}

impl Computer<'_> {
    /// Interpreta un valor pendiente con los datos del elemento.
    fn compute_raw(&mut self, id: LonghandId, raw: &Rc<RawValue>, cx: &ElementCx) -> Option<PropertyValue> {
        if let Some(sh) = raw.shorthand {
            let key = Rc::as_ptr(raw);
            if !self.expanded.contains_key(&key) {
                let v = self.with_text(raw, cx, |p, ctx| shorthand::parse(sh, p, ctx)).map(Rc::new);
                self.expanded.insert(key, v);
            }
            let list = self.expanded.get(&key)?.as_ref()?;
            return list.iter().find(|e| e.0 == id).map(|e| e.1.clone());
        }
        self.with_text(raw, cx, |p, ctx| parse_value(id, p, ctx).filter(|_| p.at_end()))
    }

    fn with_text<T>(&self, raw: &RawValue, cx: &ElementCx, f: impl FnOnce(&mut Parser, &Ctx) -> Option<T>) -> Option<T> {
        let substituted;
        let text: &str = if raw.has_vars {
            let custom = &self.style.custom;
            let lookup = |name: &str| custom.get(name).cloned();
            let sub = Substitution { lookup: &lookup, budget: self.env.var_budget };
            substituted = sub.run(&raw.text)?;
            &substituted
        } else {
            &raw.text
        };
        let toks = tokenize(text);
        let ctx = Ctx::computed(cx, raw.quirks, raw.base.as_ref());
        f(&mut Parser::new(text, &toks), &ctx)
    }

    fn apply(&mut self, id: LonghandId, w: &Winner, cx: &ElementCx) {
        let value = match w.source {
            Source::Direct(v) => Some(v.clone()),
            Source::Decl(Value::Parsed(v)) => Some(v.clone()),
            Source::Decl(Value::Raw(r)) => self.compute_raw(w.declared, r, cx),
            Source::Decl(Value::Wide(k)) => {
                let inherit = match k {
                    CssWide::Inherit => true,
                    CssWide::Initial => false,
                    _ => id.is_inherited(),
                };
                if inherit {
                    self.parent_dep |= !id.is_inherited();
                    self.style.copy_from(id, self.parent);
                } else {
                    self.style.copy_from(id, self.env.initial);
                }
                return;
            }
        };
        match value {
            // `currentcolor` en `color` equivale a heredar.
            Some(PropertyValue::color(Color::Current)) => self.style.copy_from(id, self.parent),
            Some(v) => self.style.set(v.retarget(id)),
            // Invalido al computarse: como `unset`.
            None if id.is_inherited() => self.style.copy_from(id, self.parent),
            None => self.style.copy_from(id, self.env.initial),
        }
    }

    /// Al entrar o salir de una familia monoespaciada, un tamano que no sea explicito se
    /// escala segun el predeterminado de cada tipo de fuente, como en Chrome. Va antes de
    /// calcular nada que dependa del tamano (`line-height`, `em` del resto).
    fn scale_monospace(&mut self, declared: Option<&Winner>) {
        let parent_explicit = self.parent.explicit_font_size;
        let kind = match declared.map(|w| w.source) {
            None => None,
            Some(Source::Direct(_) | Source::Decl(Value::Parsed(_))) => Some(SizeKind::Absolute),
            Some(Source::Decl(Value::Wide(CssWide::Initial))) => Some(SizeKind::Keyword),
            Some(Source::Decl(Value::Wide(_))) => Some(SizeKind::Relative),
            Some(Source::Decl(Value::Raw(r))) => Some(self.raw_size_kind(r)),
        };
        let explicit = match kind {
            None | Some(SizeKind::Relative) => parent_explicit,
            Some(SizeKind::Keyword) => false,
            Some(SizeKind::Absolute) => true,
        };
        let s = &mut self.style;
        s.explicit_font_size = explicit;
        let (mono, parent_mono) = (is_monospace(&s.font), is_monospace(&self.parent.font));
        // Una palabra clave del propio elemento ya usa el tamano de su familia.
        if explicit || kind == Some(SizeKind::Keyword) || mono == parent_mono {
            return;
        }
        let d = self.env.device;
        let ratio = d.default_monospace_size / d.default_font_size.max(1.0);
        let size = s.font.font_size.0 * if mono { ratio } else { 1.0 / ratio.max(0.01) };
        s.set(PropertyValue::font_size(Length(size)));
    }

    fn raw_size_kind(&self, raw: &RawValue) -> SizeKind {
        if !raw.has_vars {
            return font_size_kind(&raw.text);
        }
        let custom = &self.style.custom;
        let lookup = |name: &str| custom.get(name).cloned();
        let sub = Substitution { lookup: &lookup, budget: self.env.var_budget };
        sub.run(&raw.text).map_or(SizeKind::Absolute, |t| font_size_kind(&t))
    }

    /// Ajustes que el estandar aplica tras la cascada.
    fn adjust(&mut self, input: &ElementInput) {
        let s = &mut self.style;
        // `match-parent` toma el valor del padre, con `start` y `end` segun su direccion.
        if s.text.text_align == TextAlign::MatchParent {
            let p = &self.parent.text;
            let rtl = p.direction == Direction::Rtl;
            let a = match p.text_align {
                TextAlign::Start | TextAlign::MatchParent if rtl => TextAlign::Right,
                TextAlign::Start | TextAlign::MatchParent => TextAlign::Left,
                TextAlign::End if rtl => TextAlign::Left,
                TextAlign::End => TextAlign::Right,
                a => a,
            };
            s.set(PropertyValue::text_align(a));
        }
        {
            let l = &s.layout;
            s.original_display = l.display;
            let out_of_flow = matches!(l.position, Position::Absolute | Position::Fixed);
            if out_of_flow && l.float != Float::None {
                s.set(PropertyValue::float(Float::None));
            }
            let l = &s.layout;
            let is_root = input.parent.is_none();
            let parent_display = self.parent.layout.display;
            // `-webkit-box` vertical con `line-clamp` es un bloque con lineas recortadas (Chrome lo
            // da como `flow-root`): sus hijos en linea siguen en linea. YouTube lo usa para cortar
            // titulos de varias partes (`10.641.963` y ` comentarios` en una linea).
            let clamped_parent = matches!(parent_display, Display::WebkitBox | Display::WebkitInlineBox)
                && self.parent.misc.box_orient == crate::values::BoxOrient::Vertical
                && self.parent.misc.line_clamp != crate::values::AutoInteger::Auto;
            let blockify = out_of_flow || l.float != Float::None || is_root || (input.parent.is_some() && parent_display.is_flex_or_grid() && !clamped_parent);
            let mut display = if blockify { l.display.blockified() } else { l.display };
            if display == Display::Contents {
                if input.no_contents {
                    display = Display::None;
                } else if is_root {
                    display = Display::Block;
                }
            }
            s.set(PropertyValue::display(display));
        }
        // Un borde sin estilo no ocupa.
        let sr = &s.surround;
        let hidden = |b: BorderStyle| matches!(b, BorderStyle::None | BorderStyle::Hidden);
        let widths = [
            (hidden(sr.border_top_style), sr.border_top_width, LonghandId::border_top_width),
            (hidden(sr.border_right_style), sr.border_right_width, LonghandId::border_right_width),
            (hidden(sr.border_bottom_style), sr.border_bottom_width, LonghandId::border_bottom_width),
            (hidden(sr.border_left_style), sr.border_left_width, LonghandId::border_left_width),
        ];
        for (off, width, id) in widths {
            if off && width.0 != 0.0 {
                s.set(PropertyValue::border_top_width(Length(0.0)).retarget(id));
            }
        }
        if s.surround.outline_style == OutlineStyle::None && s.surround.outline_width.0 != 0.0 {
            s.set(PropertyValue::outline_width(Length(0.0)));
        }
        if hidden(s.misc.column_rule_style) && s.misc.column_rule_width.0 != 0.0 {
            s.set(PropertyValue::column_rule_width(Length(0.0)));
        }
        // `visible` y `clip` solo se conservan si lo son los dos ejes.
        let (x, y) = (s.layout.overflow_x, s.layout.overflow_y);
        let fix = |v: Overflow| match v {
            Overflow::Visible => Overflow::Auto,
            Overflow::Clip => Overflow::Hidden,
            v => v,
        };
        if x.is_scroll_container() != y.is_scroll_container() {
            s.set(PropertyValue::overflow_x(fix(x)));
            s.set(PropertyValue::overflow_y(fix(y)));
        }
    }
}

/// Datos del elemento para resolver valores relativos. De `style` solo se leen los valores
/// ya calculados en la primera fase.
fn element_cx<'b>(env: &'b CascadeEnv, parent: &'b ComputedStyle, style: &ComputedStyle, font: &'b Font, input: &'b ElementInput) -> ElementCx<'b> {
    ElementCx {
        device: env.device,
        font,
        root_font: input.root_font.map_or(font, |f| &**f),
        parent_font: &parent.font,
        vertical: style.text.writing_mode.is_vertical(),
        dark: style.inherited.color_scheme.use_dark(env.device.prefers_dark),
        monospace: is_monospace(&style.font),
        viewport_used: Cell::new(false),
        container: input.container,
    }
}

/// Aplica la cascada sobre `applied`, ya ordenado de mayor a menor prioridad.
pub(crate) fn cascade(applied: &[Applied], input: &ElementInput, env: &CascadeEnv, scratch: &mut Scratch) -> ComputedStyle {
    let parent: &ComputedStyle = input.parent.map_or(&**env.base, |p| &**p);
    let mut winners = Winners { list: Vec::with_capacity(32), slots: &mut scratch.slots };
    let mut custom: HashMap<&Rc<str>, Option<&Value>> = HashMap::new();
    let mut custom_floors: HashMap<&Rc<str>, Floor> = HashMap::new();
    let mut important_custom: Vec<&Rc<str>> = Vec::new();
    let mut rank = 0;
    let (mut var_list, mut var_all) = (Vec::new(), false);
    scratch.touched.clear();
    for a in applied {
        for d in a.block.declarations().iter().rev().filter(|d| d.important == a.important) {
            let floor_of = |k: &CssWide| match k {
                CssWide::Revert => Some(Floor { origin: a.origin, layer: None, attached: false }),
                CssWide::RevertLayer => Some(Floor { origin: a.origin, layer: Some(a.layer), attached: a.attached }),
                _ => None,
            };
            match &d.id {
                DeclId::Longhand(l) => {
                    let i = l.index();
                    if winners.slots[i] != 0 || scratch.floors[i].is_some_and(|f| !f.allows(a)) {
                        continue;
                    }
                    if scratch.floors[i].is_none() {
                        scratch.touched.push(*l);
                    }
                    if let Value::Wide(k) = &d.value
                        && let Some(f) = floor_of(k)
                    {
                        scratch.floors[i] = Some(f);
                        continue;
                    }
                    rank += 1;
                    let w = Winner { declared: *l, source: Source::Decl(&d.value), rank, important: a.important };
                    if let Value::Raw(r) = &d.value
                        && r.has_vars
                    {
                        var_all |= r.deps.is_empty();
                        var_list.extend(r.deps.iter().map(|n| crate::custom::var_hash(n)));
                    }
                    winners.set(*l, w);
                }
                DeclId::Custom(name) => {
                    if custom.contains_key(name) || custom_floors.get(name).is_some_and(|f| !f.allows(a)) {
                        continue;
                    }
                    if let Value::Wide(k) = &d.value
                        && let Some(f) = floor_of(k)
                    {
                        custom_floors.insert(name, f);
                        continue;
                    }
                    custom.insert(name, Some(&d.value));
                    if a.important && input.animated_custom.is_some() {
                        important_custom.push(name);
                    }
                }
            }
        }
    }
    for id in &scratch.touched {
        scratch.floors[id.index()] = None;
    }
    // Animaciones: por encima de todo lo normal, por debajo de lo importante.
    for v in input.animated.unwrap_or(&[]) {
        let id = v.id();
        let current = winners.get(id);
        if current.is_none_or(|w| !w.important) {
            if current.is_none() {
                scratch.touched.push(id);
            }
            let w = Winner { declared: id, source: Source::Direct(v), rank: 0, important: false };
            winners.set(id, w);
        }
    }

    // Las variables propias dependen de las heredadas que usan; con `revert` o palabras clave
    // (`inherit`...), de todas.
    var_all |= !custom_floors.is_empty();
    for v in custom.values().flatten() {
        match v {
            Value::Raw(r) => {
                var_all |= r.has_vars && r.deps.is_empty();
                var_list.extend(r.deps.iter().map(|n| crate::custom::var_hash(n)));
            }
            _ => var_all = true,
        }
    }
    let var_refs = if var_all { crate::custom::VarRefs::All } else { crate::custom::VarRefs::from_hashes(var_list) };
    scratch.declared_indep = scratch.touched.iter().fold(0, |m, id| m | independent_bit(*id));
    let mut style = ComputedStyle::inheriting(parent, env.initial);
    scratch.own_vars = None;
    let declared: Vec<(&Rc<str>, &Value)> = custom.into_iter().filter_map(|(k, v)| Some((k, v?))).collect();
    let animated: Vec<AnimatedCustom> = input.animated_custom.unwrap_or(&[]).iter().filter(|a| !important_custom.contains(&&a.0)).cloned().collect();
    let registered = !env.registry.is_empty() && (!declared.is_empty() || !animated.is_empty());
    // Las registradas se computan primero con la fuente del padre, como `font-size`, y si
    // alguna la uso, otra vez con la propia.
    let font_size_uses: Vec<Box<str>> = match winners.get(LonghandId::font_size).map(|w| w.source) {
        Some(Source::Decl(Value::Raw(r))) if registered => r.deps.to_vec(),
        _ => Vec::new(),
    };
    let custom_input = CustomInput {
        parent: &parent.custom,
        registry: env.registry,
        element: None,
        font_size_uses: &font_size_uses,
        animated: &animated,
        budget: env.var_budget,
    };
    let mut dependent = false;
    let mut parent_dep = false;
    let mut font_cycle = false;
    if !declared.is_empty() || !animated.is_empty() {
        let cx = registered.then(|| element_cx(env, parent, &style, &parent.font, input));
        let values = compute_custom(&declared, &CustomInput { element: cx.as_ref(), ..custom_input });
        env.viewport_used.set(env.viewport_used.get() || cx.as_ref().is_some_and(|cx| cx.viewport_used.get()));
        style.custom = values.map;
        scratch.own_vars = Some(values.own);
        dependent = values.dependent;
        parent_dep = values.parent_dep;
        font_cycle = values.font_cycle;
    }
    let mut c = Computer { env, parent, style, parent_dep, expanded: FastMap::default() };

    // Fase 1: propiedades de las que dependen las demas. Los `em` se refieren al padre.
    let parent_font = parent.font.clone();
    for (n, id) in EARLY.iter().enumerate() {
        if *id == LonghandId::line_height {
            c.scale_monospace(winners.get(LonghandId::font_size).filter(|_| !font_cycle).as_ref());
            if dependent {
                // Ya se conoce la fuente propia.
                let own_font = c.style.font.clone();
                let cx = element_cx(env, parent, &c.style, &own_font, input);
                let values = compute_custom(&declared, &CustomInput { element: Some(&cx), ..custom_input });
                env.viewport_used.set(env.viewport_used.get() || cx.viewport_used.get());
                c.style.custom = values.map;
                scratch.own_vars = Some(values.own);
                // Pueden venir de la fuente del padre: cambian con ella.
                c.parent_dep = true;
            }
        }
        let Some(w) = winners.get(*id) else { continue };
        if font_cycle && *id == LonghandId::font_size {
            continue;
        }
        let own_font;
        let font: &Font = if n + 1 == EARLY.len() {
            own_font = c.style.font.clone();
            &own_font
        } else {
            &parent_font
        };
        let cx = element_cx(env, parent, &c.style, font, input);
        c.apply(*id, &w, &cx);
        env.viewport_used.set(env.viewport_used.get() | cx.viewport_used.get());
    }

    // Las logicas compiten con sus fisicas segun el orden de la cascada.
    let (mode, dir) = (c.style.text.writing_mode, c.style.text.direction);
    let mut i = 0;
    while i < scratch.touched.len() {
        let id = scratch.touched[i];
        i += 1;
        if id.logical().is_none() {
            continue;
        }
        let Some(w) = winners.get(id) else { continue };
        let phys = id.physical(mode, dir);
        let current = winners.get(phys);
        if current.is_none_or(|p| w.rank < p.rank) {
            if current.is_none() {
                scratch.touched.push(phys);
            }
            winners.set(phys, w);
        }
    }

    // Fase 2: el resto, con la fuente propia ya conocida.
    let font = c.style.font.clone();
    let cx = element_cx(env, parent, &c.style, &font, input);
    for id in &scratch.touched {
        if id.logical().is_some() || EARLY.contains(id) {
            continue;
        }
        if let Some(w) = winners.get(*id) {
            c.apply(*id, &w, &cx);
        }
    }
    env.viewport_used.set(env.viewport_used.get() | cx.viewport_used.get());
    for id in &scratch.touched {
        if winners.get(*id).is_some() {
            c.style.svg_declared |= ComputedStyle::svg_bit(*id);
        }
        winners.slots[id.index()] = 0;
    }
    c.adjust(input);
    scratch.parent_dep = c.parent_dep;
    scratch.var_refs = var_refs;
    c.style
}
