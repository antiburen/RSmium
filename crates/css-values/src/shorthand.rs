//! Shorthands: expansion a longhands y serializacion a partir de ellos.

use crate::calc::{LengthPercentage, Range, parse_number};
use crate::color::Color;
use crate::context::Ctx;
use crate::parser::Parser;
use crate::properties::{ComputedStyle, LonghandId, PropertyValue, parse_value};
use crate::token::Token;
use crate::util::lower;
use crate::values::*;
use std::collections::HashMap;

use LonghandId as L;
use PropertyValue as V;

/// Resultado de expandir un shorthand. El valor de una propiedad logica lleva la variante de
/// su fisica de referencia.
#[doc(hidden)] // interno de rsm-css
pub type Expanded = Vec<(LonghandId, PropertyValue)>;

macro_rules! shorthands {
    ($( $id:ident $name:literal [$($l:ident)*]; )*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum ShorthandId { $($id,)* }

        impl ShorthandId {
            pub const ALL: &'static [ShorthandId] = &[$(ShorthandId::$id,)*];

            pub fn name(self) -> &'static str {
                match self { $(Self::$id => $name,)* }
            }

            /// Longhands que asigna, en orden canonico. `all` se trata aparte.
            pub fn longhands(self) -> &'static [LonghandId] {
                match self { $(Self::$id => &[$(L::$l,)*],)* }
            }
        }
    };
}

shorthands! {
    All "all" [];
    Margin "margin" [margin_top margin_right margin_bottom margin_left];
    Padding "padding" [padding_top padding_right padding_bottom padding_left];
    Inset "inset" [top right bottom left];
    MarginBlock "margin-block" [margin_block_start margin_block_end];
    MarginInline "margin-inline" [margin_inline_start margin_inline_end];
    PaddingBlock "padding-block" [padding_block_start padding_block_end];
    PaddingInline "padding-inline" [padding_inline_start padding_inline_end];
    InsetBlock "inset-block" [inset_block_start inset_block_end];
    InsetInline "inset-inline" [inset_inline_start inset_inline_end];
    ScrollPadding "scroll-padding"
        [scroll_padding_top scroll_padding_right scroll_padding_bottom scroll_padding_left];
    ScrollPaddingBlock "scroll-padding-block" [scroll_padding_block_start scroll_padding_block_end];
    ScrollPaddingInline "scroll-padding-inline" [scroll_padding_inline_start scroll_padding_inline_end];
    ScrollMargin "scroll-margin"
        [scroll_margin_top scroll_margin_right scroll_margin_bottom scroll_margin_left];
    ScrollMarginBlock "scroll-margin-block" [scroll_margin_block_start scroll_margin_block_end];
    ScrollMarginInline "scroll-margin-inline" [scroll_margin_inline_start scroll_margin_inline_end];
    BorderWidth "border-width"
        [border_top_width border_right_width border_bottom_width border_left_width];
    BorderStyle "border-style"
        [border_top_style border_right_style border_bottom_style border_left_style];
    BorderColor "border-color"
        [border_top_color border_right_color border_bottom_color border_left_color];
    BorderTop "border-top" [border_top_width border_top_style border_top_color];
    BorderRight "border-right" [border_right_width border_right_style border_right_color];
    BorderBottom "border-bottom" [border_bottom_width border_bottom_style border_bottom_color];
    BorderLeft "border-left" [border_left_width border_left_style border_left_color];
    BorderBlockStart "border-block-start"
        [border_block_start_width border_block_start_style border_block_start_color];
    BorderBlockEnd "border-block-end"
        [border_block_end_width border_block_end_style border_block_end_color];
    BorderInlineStart "border-inline-start"
        [border_inline_start_width border_inline_start_style border_inline_start_color];
    BorderInlineEnd "border-inline-end"
        [border_inline_end_width border_inline_end_style border_inline_end_color];
    BorderBlock "border-block"
        [border_block_start_width border_block_start_style border_block_start_color
         border_block_end_width border_block_end_style border_block_end_color];
    BorderInline "border-inline"
        [border_inline_start_width border_inline_start_style border_inline_start_color
         border_inline_end_width border_inline_end_style border_inline_end_color];
    BorderBlockWidth "border-block-width" [border_block_start_width border_block_end_width];
    BorderBlockStyle "border-block-style" [border_block_start_style border_block_end_style];
    BorderBlockColor "border-block-color" [border_block_start_color border_block_end_color];
    BorderInlineWidth "border-inline-width" [border_inline_start_width border_inline_end_width];
    BorderInlineStyle "border-inline-style" [border_inline_start_style border_inline_end_style];
    BorderInlineColor "border-inline-color" [border_inline_start_color border_inline_end_color];
    Border "border"
        [border_top_width border_top_style border_top_color
         border_right_width border_right_style border_right_color
         border_bottom_width border_bottom_style border_bottom_color
         border_left_width border_left_style border_left_color
         border_image_source border_image_slice border_image_width border_image_outset
         border_image_repeat];
    BorderRadius "border-radius"
        [border_top_left_radius border_top_right_radius border_bottom_right_radius
         border_bottom_left_radius];
    BorderImage "border-image"
        [border_image_source border_image_slice border_image_width border_image_outset
         border_image_repeat];
    Outline "outline" [outline_width outline_style outline_color];
    ColumnRule "column-rule" [column_rule_width column_rule_style column_rule_color];
    Columns "columns" [column_width column_count];
    Background "background"
        [background_image background_position_x background_position_y background_size
         background_repeat background_attachment background_origin background_clip
         background_color];
    BackgroundPosition "background-position" [background_position_x background_position_y];
    Mask "mask"
        [mask_image mask_position_x mask_position_y mask_size mask_repeat mask_composite
         mask_origin mask_clip mask_mode];
    MaskPosition "mask-position" [mask_position_x mask_position_y];
    Font "font"
        [font_style font_variant_caps font_weight font_stretch font_size line_height
         font_family];
    FontVariant "font-variant" [font_variant_caps];
    ListStyle "list-style" [list_style_position list_style_image list_style_type];
    Flex "flex" [flex_grow flex_shrink flex_basis];
    FlexFlow "flex-flow" [flex_direction flex_wrap];
    Gap "gap" [row_gap column_gap];
    Marker "marker" [marker_start marker_mid marker_end];
    PlaceContent "place-content" [align_content justify_content];
    PlaceItems "place-items" [align_items justify_items];
    PlaceSelf "place-self" [align_self justify_self];
    Overflow "overflow" [overflow_x overflow_y];
    WebkitTextStroke "-webkit-text-stroke" [webkit_text_stroke_width webkit_text_stroke_color];
    TextEmphasis "text-emphasis" [text_emphasis_style text_emphasis_color];
    ContainIntrinsicSize "contain-intrinsic-size" [contain_intrinsic_width contain_intrinsic_height];
    OverscrollBehavior "overscroll-behavior" [overscroll_behavior_x overscroll_behavior_y];
    GridTemplate "grid-template"
        [grid_template_rows grid_template_columns grid_template_areas];
    Grid "grid"
        [grid_template_rows grid_template_columns grid_template_areas grid_auto_rows
         grid_auto_columns grid_auto_flow];
    GridRow "grid-row" [grid_row_start grid_row_end];
    GridColumn "grid-column" [grid_column_start grid_column_end];
    GridArea "grid-area" [grid_row_start grid_column_start grid_row_end grid_column_end];
    TextDecoration "text-decoration"
        [text_decoration_line text_decoration_style text_decoration_color
         text_decoration_thickness];
    Transition "transition"
        [transition_property transition_duration transition_timing_function transition_delay
         transition_behavior];
    Animation "animation"
        [animation_name animation_duration animation_timing_function animation_delay
         animation_iteration_count animation_direction animation_fill_mode
         animation_play_state];
    WhiteSpace "white-space" [white_space_collapse text_wrap_mode];
    TextWrap "text-wrap" [text_wrap_mode text_wrap_style];
    Container "container" [container_name container_type];
    Offset "offset" [offset_position offset_path offset_distance offset_rotate offset_anchor];
}

impl ShorthandId {
    pub fn from_name(name: &str) -> Option<ShorthandId> {
        thread_local! {
            static NAMES: HashMap<&'static str, ShorthandId> =
                ShorthandId::ALL.iter().map(|id| (id.name(), *id)).collect();
        }
        NAMES.with(|n| n.get(name).copied())
    }
}

/// Valor inicial de una propiedad (para las logicas, el de su familia).
pub(crate) fn initial(id: LonghandId) -> PropertyValue {
    let base = id.logical().map_or(id, |l| l.0);
    let init = ComputedStyle::initial();
    init.get_physical(base).unwrap_or(V::display(Display::Inline))
}

fn one(id: LonghandId, p: &mut Parser, cx: &Ctx) -> Option<PropertyValue> {
    p.attempt(|p| parse_value(id, p, cx))
}

/// De uno a cuatro valores con la regla arriba, derecha, abajo, izquierda.
fn sides(ids: &[LonghandId], p: &mut Parser, cx: &Ctx) -> Option<Expanded> {
    let mut v = vec![one(ids[0], p, cx)?];
    while v.len() < ids.len()
        && let Some(x) = one(ids[0], p, cx)
    {
        v.push(x);
    }
    let pick = |i: usize| match (i, v.len()) {
        (i, n) if i < n => i,
        (3, n) if n >= 2 => 1,
        _ => 0,
    };
    Some(ids.iter().enumerate().map(|(i, id)| (*id, v[pick(i)].clone())).collect())
}

/// Cada longhand como mucho una vez, en cualquier orden; las omitidas toman su valor inicial.
fn any_order(ids: &[LonghandId], p: &mut Parser, cx: &Ctx) -> Option<Expanded> {
    let mut found: Vec<Option<PropertyValue>> = vec![None; ids.len()];
    let mut any = false;
    'outer: while !p.at_end() {
        for (i, id) in ids.iter().enumerate() {
            if found[i].is_none()
                && let Some(v) = one(*id, p, cx)
            {
                found[i] = Some(v);
                any = true;
                continue 'outer;
            }
        }
        return None;
    }
    any.then(|| ids.iter().zip(found).map(|(id, v)| (*id, v.unwrap_or_else(|| initial(*id)))).collect())
}

fn lines(p: &mut Parser, cx: &Ctx, max: usize) -> Option<Vec<GridLine>> {
    let mut v = vec![GridLine::parse(p, cx)?];
    while v.len() < max && p.delim('/') {
        v.push(GridLine::parse(p, cx)?);
    }
    Some(v)
}

fn tracks(p: &mut Parser, cx: &Ctx) -> Option<GridTemplate> {
    GridTemplate::parse(p, cx)
}

fn auto_tracks(p: &mut Parser, cx: &Ctx) -> List<TrackSize> {
    let mut v = Vec::new();
    while let Some(t) = p.attempt(|p| TrackSize::parse(p, cx)) {
        v.push(t);
    }
    if v.is_empty() { List::one(TrackSize::AUTO) } else { v.into() }
}

fn grid_template(p: &mut Parser, cx: &Ctx) -> Option<Expanded> {
    let done = |rows, columns, areas| {
        Some(vec![
            (L::grid_template_rows, V::grid_template_rows(rows)),
            (L::grid_template_columns, V::grid_template_columns(columns)),
            (L::grid_template_areas, V::grid_template_areas(areas)),
        ])
    };
    if p.keyword("none") {
        return done(GridTemplate::None, GridTemplate::None, GridAreas(None));
    }
    let plain = p.attempt(|p| {
        let rows = tracks(p, cx)?;
        p.delim('/').then_some(())?;
        Some((rows, tracks(p, cx)?))
    });
    if let Some((rows, columns)) = plain {
        return done(rows, columns, GridAreas(None));
    }
    // Filas descritas por cadenas, cada una con su tamano opcional.
    let (mut items, mut area_rows) = (Vec::new(), Vec::new());
    loop {
        let mut names: Vec<Ident> = Vec::new();
        while p.peek() == Some(&Token::SquareOpen) {
            p.next();
            let mut inner = p.nested();
            while !inner.at_end() {
                names.push(Ident::custom(&mut inner, &["span", "auto"])?);
            }
        }
        if !names.is_empty() {
            items.push(TrackItem::Names(names.into()));
        }
        let Some(row) = p.string() else { break };
        area_rows.push(GridAreas::parse_row(row)?);
        let size = p.attempt(|p| TrackSize::parse(p, cx)).unwrap_or(TrackSize::AUTO);
        items.push(TrackItem::Size(size));
    }
    let areas = GridAreas::from_rows(area_rows)?;
    let columns = if p.delim('/') {
        match tracks(p, cx)? {
            // Con areas, las columnas no admiten repeat().
            GridTemplate::Tracks(t) if !t.iter().any(|i| matches!(i, TrackItem::Repeat(..))) => GridTemplate::Tracks(t),
            _ => return None,
        }
    } else {
        GridTemplate::None
    };
    done(GridTemplate::Tracks(items.into()), columns, areas)
}

fn grid(p: &mut Parser, cx: &Ctx) -> Option<Expanded> {
    let mut out: Expanded = [L::grid_auto_rows, L::grid_auto_columns, L::grid_auto_flow].map(|id| (id, initial(id))).into();
    let saved = p.clone();
    if let Some(mut t) = grid_template(p, cx).filter(|_| p.at_end()) {
        t.append(&mut out);
        return Some(t);
    }
    *p = saved;
    let flow = |p: &mut Parser| {
        let dense = p.keyword("dense");
        p.keyword("auto-flow").then(|| dense || p.keyword("dense"))
    };
    let none = GridTemplate::None;
    let (rows, columns, column_flow, dense, auto);
    if let Some(d) = p.attempt(flow) {
        // auto-flow en filas: `auto-flow <auto-rows>? / <columnas>`.
        auto = auto_tracks(p, cx);
        p.delim('/').then_some(())?;
        (rows, columns, column_flow, dense) = (none, tracks(p, cx)?, false, d);
        out[0].1 = V::grid_auto_rows(auto);
    } else {
        rows = tracks(p, cx)?;
        p.delim('/').then_some(())?;
        dense = p.attempt(flow)?;
        auto = auto_tracks(p, cx);
        (columns, column_flow) = (none, true);
        out[1].1 = V::grid_auto_columns(auto);
    }
    out[2].1 = V::grid_auto_flow(GridAutoFlow { column: column_flow, dense });
    out.push((L::grid_template_rows, V::grid_template_rows(rows)));
    out.push((L::grid_template_columns, V::grid_template_columns(columns)));
    out.push((L::grid_template_areas, V::grid_template_areas(GridAreas(None))));
    Some(out)
}

/// Capas de `background` o, con `mask`, de `mask`: la misma gramatica salvo por el color, el
/// anclaje y la forma de combinarse.
fn layers(p: &mut Parser, cx: &Ctx, mask: bool) -> Option<Expanded> {
    let (mut composites, mut modes) = (vec![], vec![]);
    let mut color = Color::TRANSPARENT;
    let (mut images, mut xs, mut ys, mut sizes) = (vec![], vec![], vec![], vec![]);
    let (mut repeats, mut attachments, mut origins, mut clips) = (vec![], vec![], vec![], vec![]);
    loop {
        let (mut image, mut pos, mut size, mut repeat) = (None, None, None, None);
        let (mut attachment, mut origin, mut clip, mut layer_color) = (None, None, None, None);
        let (mut composite, mut mode) = (None, None);
        let mut any = false;
        loop {
            if image.is_none()
                && let Some(i) = p.attempt(|p| Image::parse(p, cx))
            {
                image = Some(i);
            } else if pos.is_none()
                && let Some(pt) = p.attempt(|p| Point::parse(p, cx))
            {
                pos = Some(pt);
                if p.delim('/') {
                    size = Some(BgSize::parse(p, cx)?);
                }
            } else if repeat.is_none()
                && let Some(r) = p.attempt(|p| RepeatStyle::parse(p, cx))
            {
                repeat = Some(r);
            } else if mask
                && composite.is_none()
                && let Some(c) = p.attempt(|p| MaskComposite::parse(p, cx))
            {
                composite = Some(c);
            } else if mask
                && mode.is_none()
                && let Some(m) = p.attempt(|p| MaskMode::parse(p, cx))
            {
                mode = Some(m);
            } else if attachment.is_none()
                && !mask
                && let Some(a) = p.attempt(|p| BgAttachment::parse(p, cx))
            {
                attachment = Some(a);
            } else if clip.is_none()
                && let Some(b) = p.attempt(|p| BgBox::parse(p, cx).filter(|b| mask || *b != BgBox::NoClip))
            {
                // El primero vale para ambos; un segundo solo para el recorte.
                if origin.is_none() && !matches!(b, BgBox::Text | BgBox::NoClip) {
                    origin = Some(b);
                } else {
                    clip = Some(b);
                }
            } else if layer_color.is_none()
                && !mask
                && let Some(c) = p.attempt(|p| Color::parse(p, cx))
            {
                layer_color = Some(c);
            } else {
                break;
            }
            any = true;
        }
        any.then_some(())?;
        let pos = pos.unwrap_or(Point { x: LengthPercentage::Percent(0.0), y: LengthPercentage::Percent(0.0) });
        images.push(image.unwrap_or(Image::None));
        xs.push(pos.x);
        ys.push(pos.y);
        sizes.push(size.unwrap_or(BgSize::AUTO));
        repeats.push(repeat.unwrap_or(RepeatStyle { x: Repeat::Repeat, y: Repeat::Repeat }));
        attachments.push(attachment.unwrap_or(BgAttachment::Scroll));
        origins.push(origin.unwrap_or(if mask { BgBox::BorderBox } else { BgBox::PaddingBox }));
        composites.push(composite.unwrap_or(MaskComposite::Add));
        modes.push(mode.unwrap_or(MaskMode::MatchSource));
        clips.push(clip.or(origin).unwrap_or(BgBox::BorderBox));
        let last = !p.comma();
        if let Some(c) = layer_color {
            // El color solo puede ir en la ultima capa.
            last.then_some(())?;
            color = c;
        }
        if last {
            break;
        }
    }
    if mask {
        return Some(vec![
            (L::mask_image, V::mask_image(images.into())),
            (L::mask_position_x, V::mask_position_x(xs.into())),
            (L::mask_position_y, V::mask_position_y(ys.into())),
            (L::mask_size, V::mask_size(sizes.into())),
            (L::mask_repeat, V::mask_repeat(repeats.into())),
            (L::mask_composite, V::mask_composite(composites.into())),
            (L::mask_origin, V::mask_origin(origins.into())),
            (L::mask_clip, V::mask_clip(clips.into())),
            (L::mask_mode, V::mask_mode(modes.into())),
        ]);
    }
    Some(vec![
        (L::background_image, V::background_image(images.into())),
        (L::background_position_x, V::background_position_x(xs.into())),
        (L::background_position_y, V::background_position_y(ys.into())),
        (L::background_size, V::background_size(sizes.into())),
        (L::background_repeat, V::background_repeat(repeats.into())),
        (L::background_attachment, V::background_attachment(attachments.into())),
        (L::background_origin, V::background_origin(origins.into())),
        (L::background_clip, V::background_clip(clips.into())),
        (L::background_color, V::background_color(color)),
    ])
}

fn font(p: &mut Parser, cx: &Ctx) -> Option<Expanded> {
    let build = |style, caps, weight, stretch, size, line_height, family| {
        Some(vec![
            (L::font_style, V::font_style(style)),
            (L::font_variant_caps, V::font_variant_caps(caps)),
            (L::font_weight, V::font_weight(weight)),
            (L::font_stretch, V::font_stretch(stretch)),
            (L::font_size, V::font_size(size)),
            (L::line_height, V::line_height(line_height)),
            (L::font_family, V::font_family(family)),
        ])
    };
    // Las fuentes de los controles de WebKit: Arial a 13.3333px, sea cual sea la del usuario.
    let control = p.attempt(|p| {
        let k = lower(p.ident()?);
        matches!(&*k, "-webkit-mini-control" | "-webkit-small-control" | "-webkit-control").then_some(())
    });
    if control.is_some() {
        let family = List::one(FontFamily::Named("Arial".into()));
        return build(FontStyle::Normal, FontVariantCaps::Normal, FontWeight::NORMAL, FontStretch(100.0), Length(40.0 / 3.0), LineHeight::Normal, family);
    }
    let system = p.attempt(|p| {
        let k = lower(p.ident()?);
        matches!(&*k, "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar").then_some(())
    });
    if system.is_some() {
        let family = List::one(FontFamily::Generic(GenericFamily::SystemUi));
        let size = Length(cx.depend().map_or(16.0, |e| e.device.default_font_size) * 13.0 / 16.0);
        return build(FontStyle::Normal, FontVariantCaps::Normal, FontWeight::NORMAL, FontStretch(100.0), size, LineHeight::Normal, family);
    }
    let (mut style, mut caps, mut weight, mut stretch) = (None, None, None, None);
    for _ in 0..4 {
        if p.keyword("normal") {
            continue;
        }
        if style.is_none()
            && let Some(s) = p.attempt(|p| FontStyle::parse(p, cx))
        {
            style = Some(s);
        } else if caps.is_none() && p.keyword("small-caps") {
            caps = Some(FontVariantCaps::SmallCaps);
        } else if weight.is_none()
            && let Some(w) = p.attempt(|p| {
                // Un numero seguido de `/` o de la familia es el tamano en quirks, no el peso.
                let w = FontWeight::parse(p, cx)?;
                (!matches!(p.peek(), Some(Token::Delim('/')) | None)).then_some(w)
            })
        {
            weight = Some(w);
        } else if stretch.is_none()
            && let Some(s) = FontStretch::keyword(p)
        {
            stretch = Some(s);
        } else {
            break;
        }
    }
    let size = font_size(p, cx)?;
    let line_height = if p.delim('/') { LineHeight::parse(p, cx)? } else { LineHeight::Normal };
    let family = List::<FontFamily>::parse(p, cx)?;
    build(
        style.unwrap_or(FontStyle::Normal),
        caps.unwrap_or(FontVariantCaps::Normal),
        weight.unwrap_or(FontWeight::NORMAL),
        stretch.unwrap_or(FontStretch(100.0)),
        size,
        line_height,
        family,
    )
}

fn flex(p: &mut Parser, cx: &Ctx) -> Option<Expanded> {
    let build = |g: f32, s: f32, b: Size| {
        Some(vec![(L::flex_grow, V::flex_grow(Number(g))), (L::flex_shrink, V::flex_shrink(Number(s))), (L::flex_basis, V::flex_basis(b))])
    };
    if p.keyword("none") {
        return build(0.0, 0.0, Size::Auto);
    }
    let (mut grow, mut shrink, mut basis) = (None, None, None);
    loop {
        if grow.is_none()
            && let Some(g) = parse_number(p, cx, Range::NonNegative)
        {
            grow = Some(g);
            shrink = parse_number(p, cx, Range::NonNegative);
        } else if basis.is_none()
            && let Some(b) = p.attempt(|p| Size::parse_basis(p, cx))
        {
            basis = Some(b);
        } else {
            break;
        }
    }
    if grow.is_none() && basis.is_none() {
        return None;
    }
    // Sin base explicita, esta pasa a 0% (y no a `auto`).
    let zero = Size::Length(LengthPercentage::Percent(0.0));
    build(grow.unwrap_or(1.0), shrink.unwrap_or(1.0), basis.unwrap_or(zero))
}

fn border_image(p: &mut Parser, cx: &Ctx) -> Option<Expanded> {
    let ids = ShorthandId::BorderImage.longhands();
    let mut v: Vec<Option<PropertyValue>> = vec![None; 5];
    let mut any = false;
    loop {
        if v[0].is_none()
            && let Some(x) = one(ids[0], p, cx)
        {
            v[0] = Some(x);
        } else if v[1].is_none()
            && let Some(x) = one(ids[1], p, cx)
        {
            v[1] = Some(x);
            if p.delim('/') {
                v[2] = one(ids[2], p, cx);
                if p.delim('/') {
                    v[3] = Some(one(ids[3], p, cx)?);
                } else {
                    v[2].as_ref()?;
                }
            }
        } else if v[4].is_none()
            && let Some(x) = one(ids[4], p, cx)
        {
            v[4] = Some(x);
        } else {
            break;
        }
        any = true;
    }
    any.then(|| ids.iter().zip(v).map(|(id, x)| (*id, x.unwrap_or_else(|| initial(*id)))).collect())
}

/// Capas de `transition` o `animation`: cada componente va a la primera propiedad libre que
/// lo acepte, en el orden de `ids`.
fn timed_layers(ids: &[LonghandId], p: &mut Parser, cx: &Ctx) -> Option<Expanded> {
    // Cada propiedad es una lista; se lee capa a capa con una lista de un elemento.
    let mut columns: Vec<Vec<String>> = vec![Vec::new(); ids.len()];
    loop {
        let mut layer: Vec<Option<PropertyValue>> = vec![None; ids.len()];
        let mut any = false;
        'component: while !matches!(p.peek(), None | Some(Token::Comma)) {
            // El nombre de animacion se prueba al final: casi todo es un identificador valido.
            let order = (0..ids.len()).filter(|i| ids[*i] != L::animation_name);
            for i in order.chain(ids.iter().position(|id| *id == L::animation_name)) {
                if layer[i].is_some() {
                    continue;
                }
                let mut item = p.clone();
                let start = item.pos();
                item.skip_component_ws();
                let end = item.pos();
                let mut single = p.clone();
                single.truncate(end);
                if let Some(v) = parse_value(ids[i], &mut single, cx)
                    && single.at_end()
                {
                    layer[i] = Some(v);
                    while p.pos() < end.max(start) {
                        p.skip_component();
                    }
                    any = true;
                    continue 'component;
                }
            }
            return None;
        }
        any.then_some(())?;
        for (i, v) in layer.into_iter().enumerate() {
            let v = v.unwrap_or_else(|| initial(ids[i]));
            columns[i].push(v.to_css());
        }
        if !p.comma() {
            break;
        }
    }
    // Las listas se recomponen leyendo su serializacion unida por comas.
    let quirks = cx.quirks;
    ids.iter()
        .zip(columns)
        .map(|(id, items)| {
            let text = items.join(", ");
            let toks = crate::token::tokenize(&text);
            let inner = Ctx::parse_time(quirks, cx.base);
            let v = parse_value(*id, &mut Parser::new(&text, &toks), &inner)?;
            Some((*id, v))
        })
        .collect()
}

fn pair(ids: &[LonghandId], p: &mut Parser, cx: &Ctx) -> Option<Expanded> {
    let a = one(ids[0], p, cx)?;
    let b = one(ids[1], p, cx);
    // El segundo, si falta, repite el primero cuando ambos comparten sintaxis.
    let b = match b {
        Some(b) => b,
        None => {
            let text = a.to_css();
            let toks = crate::token::tokenize(&text);
            parse_value(ids[1], &mut Parser::new(&text, &toks), cx).unwrap_or_else(|| initial(ids[1]))
        }
    };
    Some(vec![(ids[0], a), (ids[1], b)])
}

/// Expande un shorthand (salvo `all`). Deja el cursor al final si tiene exito.
#[doc(hidden)] // interno de rsm-css
pub fn parse(sh: ShorthandId, p: &mut Parser, cx: &Ctx) -> Option<Expanded> {
    use ShorthandId as S;
    // Las tolerancias del modo quirks solo valen en estos shorthands.
    if cx.quirks && !matches!(sh, S::Margin | S::Padding | S::BorderWidth | S::BorderColor) {
        let strict = cx.strict();
        let out = parse(sh, p, &strict);
        if strict.take_dependent() {
            cx.depend();
        }
        return out;
    }
    let ids = sh.longhands();
    let out = match sh {
        S::All => return None,
        S::Margin
        | S::Padding
        | S::ScrollPadding
        | S::ScrollMargin
        | S::Inset
        | S::BorderWidth
        | S::BorderStyle
        | S::BorderColor
        | S::MarginBlock
        | S::MarginInline
        | S::PaddingBlock
        | S::PaddingInline
        | S::InsetBlock
        | S::InsetInline
        | S::ScrollPaddingBlock
        | S::ScrollPaddingInline
        | S::ScrollMarginBlock
        | S::ScrollMarginInline
        | S::BorderBlockWidth
        | S::BorderBlockStyle
        | S::BorderBlockColor
        | S::BorderInlineWidth
        | S::BorderInlineStyle
        | S::BorderInlineColor => sides(ids, p, cx)?,
        S::BorderTop
        | S::BorderRight
        | S::BorderBottom
        | S::BorderLeft
        | S::BorderBlockStart
        | S::BorderBlockEnd
        | S::BorderInlineStart
        | S::BorderInlineEnd
        | S::Outline
        | S::ColumnRule
        | S::Columns
        | S::FlexFlow
        | S::TextDecoration
        | S::WebkitTextStroke
        | S::TextEmphasis
        | S::TextWrap => any_order(ids, p, cx)?,
        S::Border | S::BorderBlock | S::BorderInline => {
            let side = any_order(&ids[..3], p, cx)?;
            // `border` restablece ademas border-image.
            let sided = ids.len().min(12);
            ids.iter().enumerate().map(|(i, id)| (*id, if i < sided { side[i % 3].1.clone() } else { initial(*id) })).collect()
        }
        S::BorderRadius => {
            let r = crate::values::parse_radii(p, cx)?;
            let [a, b, c, d] = r;
            vec![
                (ids[0], V::border_top_left_radius(a)),
                (ids[1], V::border_top_left_radius(b)),
                (ids[2], V::border_top_left_radius(c)),
                (ids[3], V::border_top_left_radius(d)),
            ]
        }
        S::BorderImage => border_image(p, cx)?,
        S::Background => layers(p, cx, false)?,
        S::Mask => layers(p, cx, true)?,
        S::MaskPosition => {
            let pts = p.comma_list(|p| Point::parse(p, cx))?;
            let (xs, ys): (Vec<_>, Vec<_>) = pts.into_iter().map(|pt| (pt.x, pt.y)).unzip();
            vec![(ids[0], V::mask_position_x(xs.into())), (ids[1], V::mask_position_y(ys.into()))]
        }
        S::BackgroundPosition => {
            let pts = p.comma_list(|p| Point::parse(p, cx))?;
            let (xs, ys): (Vec<_>, Vec<_>) = pts.into_iter().map(|pt| (pt.x, pt.y)).unzip();
            vec![(ids[0], V::background_position_x(xs.into())), (ids[1], V::background_position_y(ys.into()))]
        }
        S::Font => font(p, cx)?,
        S::FontVariant => {
            let caps = if p.keyword("normal") || p.keyword("none") { FontVariantCaps::Normal } else { FontVariantCaps::parse(p, cx)? };
            vec![(ids[0], V::font_variant_caps(caps))]
        }
        S::ListStyle => {
            // `none` vale para el tipo y la imagen: se cuentan y se reparten al final.
            let (mut pos, mut image, mut ty, mut nones) = (None, None, None, 0);
            loop {
                if p.keyword("none") {
                    nones += 1;
                } else if pos.is_none()
                    && let Some(v) = one(ids[0], p, cx)
                {
                    pos = Some(v);
                } else if image.is_none()
                    && let Some(v) = one(ids[1], p, cx)
                {
                    image = Some(v);
                } else if ty.is_none()
                    && let Some(v) = one(ids[2], p, cx)
                {
                    ty = Some(v);
                } else {
                    break;
                }
            }
            let given = usize::from(image.is_some()) + usize::from(ty.is_some());
            if nones + given > 2 || (nones == 0 && given == 0 && pos.is_none()) {
                return None;
            }
            let none_type = nones > 0 && ty.is_none();
            vec![
                (ids[0], pos.unwrap_or_else(|| initial(ids[0]))),
                (ids[1], image.unwrap_or(V::list_style_image(Image::None))),
                (
                    ids[2],
                    match ty {
                        Some(t) => t,
                        None if none_type => V::list_style_type(ListStyleType::None),
                        None => initial(ids[2]),
                    },
                ),
            ]
        }
        S::Flex => flex(p, cx)?,
        S::Marker => {
            let v = one(ids[0], p, cx)?;
            ids.iter().map(|&id| (id, v.clone().retarget(id))).collect()
        }
        S::Gap | S::PlaceContent | S::PlaceItems | S::PlaceSelf | S::Overflow | S::OverscrollBehavior | S::ContainIntrinsicSize => pair(ids, p, cx)?,
        S::GridTemplate => grid_template(p, cx)?,
        S::Grid => grid(p, cx)?,
        S::GridRow | S::GridColumn => {
            let v = lines(p, cx, 2)?;
            let end = v.get(1).cloned().unwrap_or_else(|| v[0].implied());
            vec![(ids[0], V::grid_row_start(v[0].clone())), (ids[1], V::grid_row_start(end))]
        }
        S::GridArea => {
            let v = lines(p, cx, 4)?;
            let get = |i: usize, from: usize| v.get(i).cloned().unwrap_or_else(|| v.get(from).map_or(GridLine::Auto, GridLine::implied));
            let column_start = get(1, 0);
            vec![
                (ids[0], V::grid_row_start(v[0].clone())),
                (ids[1], V::grid_row_start(column_start.clone())),
                (ids[2], V::grid_row_start(get(2, 0))),
                (ids[3], V::grid_row_start(v.get(3).cloned().unwrap_or_else(|| column_start.implied()))),
            ]
        }
        S::Transition | S::Animation => timed_layers(ids, p, cx)?,
        S::WhiteSpace => {
            use TextWrapMode::{Nowrap, Wrap};
            use WhiteSpaceCollapse as C;
            let (collapse, wrap) = match &*lower(p.ident()?) {
                "normal" => (C::Collapse, Wrap),
                "pre" => (C::Preserve, Nowrap),
                "nowrap" => (C::Collapse, Nowrap),
                "pre-wrap" => (C::Preserve, Wrap),
                "pre-line" => (C::PreserveBreaks, Wrap),
                "break-spaces" => (C::BreakSpaces, Wrap),
                _ => return None,
            };
            vec![(ids[0], V::white_space_collapse(collapse)), (ids[1], V::text_wrap_mode(wrap))]
        }
        S::Container => {
            let name = one(ids[0], p, cx)?;
            let ty = if p.delim('/') { one(ids[1], p, cx)? } else { initial(ids[1]) };
            vec![(ids[0], name), (ids[1], ty)]
        }
        S::Offset => {
            // `[<position>? [<path> [<distance> || <rotate>]?]?]! [/ <anchor>]?`
            let position = one(ids[0], p, cx);
            let path = one(ids[1], p, cx);
            let (mut distance, mut rotate) = (None, None);
            if path.is_some() {
                loop {
                    if distance.is_none()
                        && let Some(d) = one(ids[2], p, cx)
                    {
                        distance = Some(d);
                    } else if rotate.is_none()
                        && let Some(r) = one(ids[3], p, cx)
                    {
                        rotate = Some(r);
                    } else {
                        break;
                    }
                }
            }
            if position.is_none() && path.is_none() {
                return None;
            }
            let anchor = if p.delim('/') { Some(one(ids[4], p, cx)?) } else { None };
            [position, path, distance, rotate, anchor].into_iter().enumerate().map(|(i, v)| (ids[i], v.unwrap_or_else(|| initial(ids[i])))).collect()
        }
    };
    p.finish()?;
    // Cada valor lleva la variante de la familia de su destino.
    Some(
        out.into_iter()
            .map(|(id, v)| {
                let base = id.logical().map_or(id, |l| l.0);
                (id, v.retarget(base))
            })
            .collect(),
    )
}

/// Serializa un shorthand a partir de sus longhands; `None` si no puede representarse.
pub(crate) fn serialize(sh: ShorthandId, get: &dyn Fn(LonghandId) -> Option<PropertyValue>) -> Option<String> {
    use ShorthandId as S;
    let ids = sh.longhands();
    let values: Vec<PropertyValue> = ids.iter().map(|id| get(*id)).collect::<Option<_>>()?;
    let css: Vec<String> = values.iter().map(PropertyValue::to_css).collect();
    let is_initial = |i: usize| values[i] == initial(ids[i]);
    let non_initial = |range: std::ops::Range<usize>, fallback: usize| {
        let parts: Vec<&str> = range.filter(|i| !is_initial(*i)).map(|i| css[i].as_str()).collect();
        if parts.is_empty() { css[fallback].clone() } else { parts.join(" ") }
    };
    Some(match sh {
        S::All => return None,
        S::Margin | S::Padding | S::ScrollPadding | S::ScrollMargin | S::Inset | S::BorderWidth | S::BorderStyle | S::BorderColor => {
            let n = if css[3] != css[1] {
                4
            } else if css[2] != css[0] {
                3
            } else if css[1] != css[0] {
                2
            } else {
                1
            };
            css[..n].join(" ")
        }
        S::MarginBlock
        | S::MarginInline
        | S::PaddingBlock
        | S::PaddingInline
        | S::InsetBlock
        | S::InsetInline
        | S::ScrollPaddingBlock
        | S::ScrollPaddingInline
        | S::ScrollMarginBlock
        | S::ScrollMarginInline
        | S::BorderBlockWidth
        | S::BorderBlockStyle
        | S::BorderBlockColor
        | S::BorderInlineWidth
        | S::BorderInlineStyle
        | S::BorderInlineColor
        | S::Gap
        | S::PlaceContent
        | S::PlaceItems
        | S::PlaceSelf
        | S::Overflow
        | S::OverscrollBehavior
        | S::ContainIntrinsicSize => {
            if css[0] == css[1] {
                css[0].clone()
            } else {
                css.join(" ")
            }
        }
        S::BorderTop
        | S::BorderRight
        | S::BorderBottom
        | S::BorderLeft
        | S::BorderBlockStart
        | S::BorderBlockEnd
        | S::BorderInlineStart
        | S::BorderInlineEnd
        | S::Outline
        | S::ColumnRule => non_initial(0..3, 0),
        S::Columns | S::FlexFlow | S::TextWrap => non_initial(0..2, 0),
        S::Marker => css.iter().all(|c| *c == css[0]).then(|| css[0].clone())?,
        // Como en Chrome: el primero siempre, el color si no es el inicial.
        S::WebkitTextStroke | S::TextEmphasis => {
            if is_initial(1) {
                css[0].clone()
            } else {
                css.join(" ")
            }
        }
        S::TextDecoration => non_initial(0..4, 0),
        S::Border | S::BorderBlock | S::BorderInline => {
            let same = (3..ids.len().min(12)).all(|i| css[i] == css[i % 3]);
            let image = (12..ids.len()).all(is_initial);
            (same && image).then(|| non_initial(0..3, 0))?
        }
        S::BorderRadius => {
            let r: Vec<Pair> = values
                .iter()
                .filter_map(|v| match v {
                    V::border_top_left_radius(p) | V::border_top_right_radius(p) | V::border_bottom_right_radius(p) | V::border_bottom_left_radius(p) => {
                        Some(p.clone())
                    }
                    _ => None,
                })
                .collect();
            let r: [Pair; 4] = r.try_into().ok()?;
            let mut s = String::new();
            crate::values::write_radii(&r, &mut s);
            s
        }
        S::BorderImage => {
            // La forma mas corta: lo inicial se omite, y lo que va tras `/` necesita el corte.
            let mut parts: Vec<String> = Vec::new();
            if !is_initial(0) {
                parts.push(css[0].clone());
            }
            match (is_initial(2), is_initial(3)) {
                (true, true) if is_initial(1) => {}
                (true, true) => parts.push(css[1].clone()),
                (false, true) => parts.push(format!("{} / {}", css[1], css[2])),
                (true, false) => parts.push(format!("{} / / {}", css[1], css[3])),
                (false, false) => parts.push(format!("{} / {} / {}", css[1], css[2], css[3])),
            }
            if !is_initial(4) {
                parts.push(css[4].clone());
            }
            if parts.is_empty() { css[0].clone() } else { parts.join(" ") }
        }
        S::BackgroundPosition | S::MaskPosition => {
            let (xs, ys) = (split_list(&css[0]), split_list(&css[1]));
            (xs.len() == ys.len()).then_some(())?;
            let pts: Vec<String> = xs.iter().zip(&ys).map(|(x, y)| format!("{x} {y}")).collect();
            pts.join(", ")
        }
        S::Background | S::Mask => {
            let mask = matches!(sh, S::Mask);
            let lists: Vec<Vec<&str>> = css[..if mask { 9 } else { 8 }].iter().map(|s| split_list(s)).collect();
            let n = lists[0].len();
            lists.iter().all(|l| l.len() == n).then_some(())?;
            let defaults = if mask {
                ["none", "0%", "0%", "auto", "repeat", "add", "border-box", "border-box", "match-source"]
            } else {
                ["none", "0%", "0%", "auto", "repeat", "scroll", "padding-box", "border-box", ""]
            };
            let mut layers = Vec::new();
            for layer in 0..n {
                let l: Vec<&str> = lists.iter().map(|v| v[layer]).collect();
                let mut parts: Vec<String> = Vec::new();
                if l[0] != defaults[0] {
                    parts.push(l[0].into());
                }
                let sized = l[3] != defaults[3];
                if l[1] != defaults[1] || l[2] != defaults[2] || sized {
                    parts.push(format!("{} {}", l[1], l[2]));
                    if sized {
                        parts.push(format!("/ {}", l[3]));
                    }
                }
                parts.extend([4, 5].iter().filter(|i| l[**i] != defaults[**i]).map(|i| l[*i].to_string()));
                if l[6] != defaults[6] || l[7] != defaults[7] {
                    parts.push(if l[6] == l[7] { l[6].into() } else { format!("{} {}", l[6], l[7]) });
                }
                if mask && l[8] != defaults[8] {
                    parts.push(l[8].into());
                }
                if !mask && layer == n - 1 && !is_initial(8) {
                    parts.push(css[8].clone());
                }
                layers.push(if parts.is_empty() { "none".into() } else { parts.join(" ") });
            }
            layers.join(", ")
        }
        S::Font => {
            let mut s = non_initial(0..4, 0);
            if (0..4).all(is_initial) {
                s.clear();
            } else {
                s.push(' ');
            }
            s.push_str(&css[4]);
            if !is_initial(5) {
                s = format!("{s} / {}", css[5]);
            }
            format!("{s} {}", css[6])
        }
        S::FontVariant => css[0].clone(),
        S::ListStyle => non_initial(0..3, 2),
        S::Flex => css.join(" "),
        S::GridTemplate | S::Grid => {
            if !(3..ids.len()).all(is_initial) {
                return None;
            }
            if (0..3).all(is_initial) {
                "none".into()
            } else if is_initial(2) {
                format!("{} / {}", css[0], css[1])
            } else {
                // Con areas: una cadena por fila seguida de su tamano.
                let (V::grid_template_areas(GridAreas(Some(areas))), V::grid_template_rows(rows)) = (&values[2], &values[0]) else {
                    return None;
                };
                let GridTemplate::Tracks(items) = rows else { return None };
                let sizes: Vec<&TrackItem> = items.iter().filter(|i| matches!(i, TrackItem::Size(_))).collect();
                (sizes.len() == areas.rows.len() && sizes.len() == items.len()).then_some(())?;
                let mut s = String::new();
                for (row, size) in areas.rows.iter().zip(sizes) {
                    crate::util::write_string(&crate::values::area_row_text(row), &mut s);
                    if let TrackItem::Size(t) = size
                        && *t != TrackSize::AUTO
                    {
                        s.push(' ');
                        t.write(&mut s);
                    }
                    s.push(' ');
                }
                s.pop();
                if !is_initial(1) {
                    s = format!("{s} / {}", css[1]);
                }
                s
            }
        }
        S::GridRow | S::GridColumn => {
            if css[1] == "auto" || css[0] == css[1] && implied_equal(&values[0]) {
                css[0].clone()
            } else {
                css.join(" / ")
            }
        }
        S::GridArea => {
            let mut n = 4;
            while n > 1 && css[n - 1] == "auto" {
                n -= 1;
            }
            css[..n].join(" / ")
        }
        S::Transition | S::Animation => {
            let lists: Vec<Vec<&str>> = css.iter().map(|s| split_list(s)).collect();
            let n = lists[0].len();
            lists.iter().all(|l| l.len() == n).then_some(())?;
            let layers: Vec<String> = (0..n).map(|layer| lists.iter().map(|l| l[layer]).collect::<Vec<_>>().join(" ")).collect();
            layers.join(", ")
        }
        S::WhiteSpace => match (css[0].as_str(), css[1].as_str()) {
            ("collapse", "wrap") => "normal",
            ("preserve", "nowrap") => "pre",
            ("collapse", "nowrap") => "nowrap",
            ("preserve", "wrap") => "pre-wrap",
            ("preserve-breaks", "wrap") => "pre-line",
            ("break-spaces", "wrap") => "break-spaces",
            _ => return None,
        }
        .into(),
        S::Container => {
            if is_initial(1) {
                css[0].clone()
            } else {
                css.join(" / ")
            }
        }
        S::Offset => {
            let mut parts = Vec::new();
            if !is_initial(0) {
                parts.push(css[0].clone());
            }
            if !(is_initial(1) && is_initial(2) && is_initial(3)) {
                parts.push(css[1].clone());
                parts.extend((2..4).filter(|i| !is_initial(*i)).map(|i| css[i].clone()));
            }
            let mut out = if parts.is_empty() { css[0].clone() } else { parts.join(" ") };
            if !is_initial(4) {
                out.push_str(" / ");
                out.push_str(&css[4]);
            }
            out
        }
    })
}

fn implied_equal(v: &PropertyValue) -> bool {
    matches!(v, V::grid_row_start(l) | V::grid_column_start(l) if l.implied() == *l)
}

/// Divide por las comas de nivel superior.
fn split_list(s: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializar un bloque da por hecho que una abreviatura necesita tantas declaraciones como
    /// longhands tiene: ninguna puede repetir una.
    #[test]
    fn no_shorthand_repeats_a_longhand() {
        for s in ShorthandId::ALL {
            let parts = s.longhands();
            for (i, p) in parts.iter().enumerate() {
                assert!(!parts[..i].contains(p), "{}", s.name());
            }
        }
    }
}
