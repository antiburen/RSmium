//! Tabla de propiedades. De ella salen los identificadores, los grupos del estilo computado,
//! el analisis, la serializacion y la interpolacion de cada longhand.

use crate::calc::LengthPercentage;
use crate::color::Color;
use crate::context::Ctx;
use crate::custom::CustomMap;
use crate::motion::{OffsetAnchor, OffsetPath, OffsetPosition, OffsetRotate};
use crate::parser::Parser;
use crate::values::layer_parsers as lp;
use crate::values::parsers as ps;
use crate::values::*;
use std::collections::HashMap;
use std::rc::Rc;

macro_rules! parser_of {
    ($ty:ty) => {
        <$ty as CssValue>::parse
    };
    ($ty:ty, $parse:path) => {
        $parse
    };
}

macro_rules! properties {
    (
        $( group $Group:ident $gfield:ident $inherited:literal {
            $( $field:ident $name:literal : $ty:ty = $init:expr $(, $parse:path)? ; )*
        } )*
        logical { $( $lfield:ident $lname:literal => $base:ident, $kind:expr ; )* }
    ) => {
        $(
            #[derive(Clone, PartialEq, Debug)]
            pub struct $Group { $( pub $field: $ty, )* }
        )*

        /// Estilo computado de un elemento. Cada grupo se comparte por referencia con el
        /// padre (si es heredado) o con el estilo inicial mientras no cambie ningun valor suyo.
        #[derive(Clone, PartialEq, Debug)]
        pub struct ComputedStyle {
            $( pub $gfield: Rc<$Group>, )*
            /// Propiedades personalizadas.
            pub custom: Rc<CustomMap>,
            /// `display` especificado, antes de convertirlo en bloque por estar flotado, fuera
            /// de flujo, ser la raiz o hijo de un contenedor flex o grid. Decide la posicion
            /// estatica de las cajas posicionadas.
            pub original_display: Display,
            /// El tamano de fuente se dio con una longitud absoluta (o relativa a otro que lo
            /// era), no con una palabra clave: entonces no se escala al entrar o salir de una
            /// familia monoespaciada. Se hereda.
            pub explicit_font_size: bool,
            /// Esta en la capa superior (dialogo modal, popover abierto, pantalla completa): se
            /// coloca contra el bloque contenedor inicial y se pinta encima de todo.
            pub top_layer: u32,
            /// Propiedades de SVG que la cascada dio a este elemento (un bit por cada una desde
            /// `fill`): quien dibuja un `<use>` hereda las demas de el, no del padre del original.
            pub svg_declared: u64,
        }

        #[repr(u16)]
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
        pub enum LonghandId { $( $( $field, )* )* $( $lfield, )* }

        /// Valor computado de una propiedad concreta.
        #[allow(non_camel_case_types)]
        #[derive(Clone, PartialEq, Debug)]
        pub enum PropertyValue { $( $( $field($ty), )* )* }

        impl LonghandId {
            pub const ALL: &'static [LonghandId] =
                &[ $( $( LonghandId::$field, )* )* $( LonghandId::$lfield, )* ];

            pub fn name(self) -> &'static str {
                match self {
                    $( $( Self::$field => $name, )* )*
                    $( Self::$lfield => $lname, )*
                }
            }

            pub fn is_inherited(self) -> bool {
                match self {
                    $( $( Self::$field => $inherited, )* )*
                    $( Self::$lfield => false, )*
                }
            }

            /// Para una propiedad logica, la fisica de referencia de su familia y su papel.
            #[doc(hidden)] // interno de rsm-css
            pub fn logical(self) -> Option<(LonghandId, Logical)> {
                match self {
                    $( Self::$lfield => Some((Self::$base, $kind)), )*
                    _ => None,
                }
            }
        }

        /// Lee el valor de una propiedad. Las logicas producen el valor de su fisica de
        /// referencia.
        #[doc(hidden)] // interno de rsm-css
        pub fn parse_value(id: LonghandId, p: &mut Parser, cx: &Ctx) -> Option<PropertyValue> {
            let id = id.logical().map_or(id, |l| l.0);
            match id {
                $( $( LonghandId::$field => {
                    parser_of!($ty $(, $parse)?)(p, cx).map(PropertyValue::$field)
                } )* )*
                _ => None,
            }
        }

        impl PropertyValue {
            pub fn id(&self) -> LonghandId {
                match self { $( $( Self::$field(_) => LonghandId::$field, )* )* }
            }

            fn write_typed(&self, out: &mut String) {
                match self { $( $( Self::$field(v) => CssValue::write(v, out), )* )* }
            }

            /// Este valor, que es el de debajo, con `over` compuesto encima (`add`, o
            /// `accumulate`); `None` si no se componen y queda `over`.
            pub fn composite(&self, over: &Self, accumulate: bool) -> Option<Self> {
                match (self, over) {
                    $( $( (Self::$field(a), Self::$field(b)) => {
                        let v = if accumulate { CssValue::accumulate(a, b) } else { CssValue::add(a, b) };
                        v.map(Self::$field)
                    } )* )*
                    _ => None,
                }
            }

            /// Interpolacion entre dos valores de la misma propiedad; `None` si es discreta.
            pub fn lerp(&self, other: &Self, t: f32) -> Option<Self> {
                match (self, other) {
                    $( $( (Self::$field(a), Self::$field(b)) => {
                        CssValue::lerp(a, b, t).map(Self::$field)
                    } )* )*
                    _ => None,
                }
            }
        }

        impl ComputedStyle {
            fn build_initial() -> Self {
                Self {
                    $( $gfield: Rc::new($Group { $( $field: $init, )* }), )*
                    custom: Rc::default(),
                    original_display: Display::Inline,
                    explicit_font_size: false,
                    top_layer: 0,
                    svg_declared: 0,
                }
            }

            /// Estilo que hereda de `parent`: grupos heredados compartidos, el resto inicial.
            #[doc(hidden)] // interno de rsm-css
            pub fn inheriting(parent: &Self, initial: &Self) -> Self {
                Self {
                    $( $gfield: if $inherited { parent.$gfield.clone() } else { initial.$gfield.clone() }, )*
                    custom: CustomMap::heritable(&parent.custom),
                    original_display: initial.original_display,
                    explicit_font_size: parent.explicit_font_size,
                    top_layer: 0,
                    svg_declared: 0,
                }
            }

            pub(crate) fn get_physical(&self, id: LonghandId) -> Option<PropertyValue> {
                Some(match id {
                    $( $( LonghandId::$field => PropertyValue::$field(self.$gfield.$field.clone()), )* )*
                    _ => return None,
                })
            }

            /// Asigna un valor sin duplicar el grupo si ya lo tenia.
            pub fn set(&mut self, value: PropertyValue) {
                match value {
                    $( $( PropertyValue::$field(v) => {
                        if self.$gfield.$field != v {
                            Rc::make_mut(&mut self.$gfield).$field = v;
                        }
                    } )* )*
                }
            }

            #[doc(hidden)] // interno de rsm-css
            pub fn copy_from(&mut self, id: LonghandId, src: &Self) {
                match id {
                    $( $( LonghandId::$field => {
                        if self.$gfield.$field != src.$gfield.$field {
                            Rc::make_mut(&mut self.$gfield).$field = src.$gfield.$field.clone();
                        }
                    } )* )*
                    _ => {}
                }
            }

            /// Propiedades cuyo valor computado difiere entre los dos estilos.
            pub fn diff(&self, other: &Self) -> Vec<LonghandId> {
                let mut out = Vec::new();
                $( if !Rc::ptr_eq(&self.$gfield, &other.$gfield) {
                    $( if self.$gfield.$field != other.$gfield.$field {
                        out.push(LonghandId::$field);
                    } )*
                } )*
                out
            }

            /// Sustituye los grupos propios que sean iguales a los de `other` por los suyos,
            /// para que el contenido repetido se guarde una sola vez.
            #[doc(hidden)] // interno de rsm-css
            pub fn share_groups(&mut self, other: &Self) {
                $( if !Rc::ptr_eq(&self.$gfield, &other.$gfield)
                    && *self.$gfield == *other.$gfield
                {
                    self.$gfield = other.$gfield.clone();
                } )*
            }

            /// Llama a `f` con la direccion y el tamano de cada grupo, para medir memoria.
            #[doc(hidden)] // interno de rsm-css
            pub fn for_each_group(&self, f: &mut dyn FnMut(usize, usize)) {
                $( f(Rc::as_ptr(&self.$gfield) as usize, std::mem::size_of::<$Group>()); )*
                f(Rc::as_ptr(&self.custom) as usize, std::mem::size_of::<CustomMap>());
            }
        }
    };
}

/// Papel de una propiedad logica dentro de su familia.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[doc(hidden)] // interno de rsm-css
pub enum Logical {
    /// 0 inicio de bloque, 1 fin de bloque, 2 inicio en linea, 3 fin en linea.
    Side(u8),
    /// Eje de bloque (`true`) o en linea.
    Axis(bool),
    /// Esquina: (inicio de bloque, inicio en linea).
    Corner(bool, bool),
}

use Logical::{Axis, Corner, Side};

fn one<T>(v: T) -> List<T> {
    List::one(v)
}

const PCT0: LengthPercentage = LengthPercentage::Percent(0.0);

properties! {
    group BoxStyle layout false {
        display "display": Display = Display::Inline, Display::parse_full;
        position "position": Position = Position::Static;
        float "float": Float = Float::None;
        clear "clear": Clear = Clear::None;
        top "top": AutoLength = AutoLength::Auto;
        right "right": AutoLength = AutoLength::Auto;
        bottom "bottom": AutoLength = AutoLength::Auto;
        left "left": AutoLength = AutoLength::Auto;
        z_index "z-index": AutoInteger = AutoInteger::Auto;
        width "width": Size = Size::Auto;
        height "height": Size = Size::Auto;
        min_width "min-width": Size = Size::Auto;
        min_height "min-height": Size = Size::Auto;
        max_width "max-width": Size = Size::None, Size::parse_max;
        max_height "max-height": Size = Size::None, Size::parse_max;
        box_sizing "box-sizing": BoxSizing = BoxSizing::ContentBox;
        overflow_x "overflow-x": Overflow = Overflow::Visible;
        overflow_y "overflow-y": Overflow = Overflow::Visible;
        aspect_ratio "aspect-ratio": AspectRatio = AspectRatio::AUTO;
        vertical_align "vertical-align": VerticalAlign = VerticalAlign::Baseline;
        object_fit "object-fit": ObjectFit = ObjectFit::Fill;
        object_position "object-position": Point = Point::CENTER;
        table_layout "table-layout": TableLayout = TableLayout::Auto;
        container_type "container-type": ContainerType = ContainerType::Normal;
        container_name "container-name": NameList = NameList(Rc::new([]));
        content_visibility "content-visibility": ContentVisibility = ContentVisibility::Visible;
        contain "contain": Contain = Contain::NONE;
    }
    group Surround surround false {
        margin_top "margin-top": AutoLength = AutoLength::ZERO;
        margin_right "margin-right": AutoLength = AutoLength::ZERO;
        margin_bottom "margin-bottom": AutoLength = AutoLength::ZERO;
        margin_left "margin-left": AutoLength = AutoLength::ZERO;
        padding_top "padding-top": LengthPercentage = LengthPercentage::ZERO, ps::padding;
        padding_right "padding-right": LengthPercentage = LengthPercentage::ZERO, ps::padding;
        padding_bottom "padding-bottom": LengthPercentage = LengthPercentage::ZERO, ps::padding;
        padding_left "padding-left": LengthPercentage = LengthPercentage::ZERO, ps::padding;
        border_top_width "border-top-width": Length = Length(3.0), ps::border_width;
        border_right_width "border-right-width": Length = Length(3.0), ps::border_width;
        border_bottom_width "border-bottom-width": Length = Length(3.0), ps::border_width;
        border_left_width "border-left-width": Length = Length(3.0), ps::border_width;
        border_top_style "border-top-style": BorderStyle = BorderStyle::None;
        border_right_style "border-right-style": BorderStyle = BorderStyle::None;
        border_bottom_style "border-bottom-style": BorderStyle = BorderStyle::None;
        border_left_style "border-left-style": BorderStyle = BorderStyle::None;
        border_top_color "border-top-color": Color = Color::Current, ps::quirky_color;
        border_right_color "border-right-color": Color = Color::Current, ps::quirky_color;
        border_bottom_color "border-bottom-color": Color = Color::Current, ps::quirky_color;
        border_left_color "border-left-color": Color = Color::Current, ps::quirky_color;
        border_top_left_radius "border-top-left-radius": Pair = Pair::ZERO;
        border_top_right_radius "border-top-right-radius": Pair = Pair::ZERO;
        border_bottom_right_radius "border-bottom-right-radius": Pair = Pair::ZERO;
        border_bottom_left_radius "border-bottom-left-radius": Pair = Pair::ZERO;
        outline_width "outline-width": Length = Length(3.0), ps::border_width;
        outline_style "outline-style": OutlineStyle = OutlineStyle::None;
        outline_color "outline-color": Color = Color::Current, ps::outline_color;
        outline_offset "outline-offset": Length = Length(0.0);
        border_image_source "border-image-source": Image = Image::None;
        border_image_slice "border-image-slice": ImageSides =
            ImageSides::uniform(ImageSide::Length(LengthPercentage::Percent(100.0))),
            ImageSides::parse_slice;
        border_image_width "border-image-width": ImageSides =
            ImageSides::uniform(ImageSide::Number(1.0));
        border_image_outset "border-image-outset": ImageSides =
            ImageSides::uniform(ImageSide::Number(0.0)), ImageSides::parse_outset;
        border_image_repeat "border-image-repeat": RepeatStyle =
            RepeatStyle { x: Repeat::Stretch, y: Repeat::Stretch }, RepeatStyle::parse_border;
    }
    group Background background false {
        background_color "background-color": Color = Color::TRANSPARENT, ps::quirky_color;
        background_image "background-image": List<Image> = one(Image::None);
        background_position_x "background-position-x": List<LengthPercentage> = one(PCT0),
            lp::position_x;
        background_position_y "background-position-y": List<LengthPercentage> = one(PCT0),
            lp::position_y;
        background_size "background-size": List<BgSize> = one(BgSize::AUTO);
        background_repeat "background-repeat": List<RepeatStyle> =
            one(RepeatStyle { x: Repeat::Repeat, y: Repeat::Repeat });
        background_attachment "background-attachment": List<BgAttachment> =
            one(BgAttachment::Scroll);
        background_origin "background-origin": List<BgBox> = one(BgBox::PaddingBox), lp::origin;
        background_clip "background-clip": List<BgBox> = one(BgBox::BorderBox), lp::bg_clip;
        background_blend_mode "background-blend-mode": List<BlendMode> = one(BlendMode::Normal);
    }
    group Mask mask false {
        mask_image "mask-image": List<Image> = one(Image::None);
        mask_position_x "-webkit-mask-position-x": List<LengthPercentage> = one(PCT0), lp::position_x;
        mask_position_y "-webkit-mask-position-y": List<LengthPercentage> = one(PCT0), lp::position_y;
        mask_size "mask-size": List<BgSize> = one(BgSize::AUTO);
        mask_repeat "mask-repeat": List<RepeatStyle> =
            one(RepeatStyle { x: Repeat::Repeat, y: Repeat::Repeat });
        mask_origin "mask-origin": List<BgBox> = one(BgBox::BorderBox), lp::origin;
        mask_clip "mask-clip": List<BgBox> = one(BgBox::BorderBox);
        mask_mode "mask-mode": List<MaskMode> = one(MaskMode::MatchSource);
        mask_composite "mask-composite": List<MaskComposite> = one(MaskComposite::Add);
    }
    group Font font true {
        font_family "font-family": List<FontFamily> =
            one(FontFamily::Generic(GenericFamily::Standard));
        font_size "font-size": Length = Length(16.0), font_size;
        webkit_locale "-webkit-locale": Locale = Locale::Auto;
        font_weight "font-weight": FontWeight = FontWeight::NORMAL;
        font_style "font-style": FontStyle = FontStyle::Normal;
        font_stretch "font-stretch": FontStretch = FontStretch(100.0);
        line_height "line-height": LineHeight = LineHeight::Normal;
        font_variant_caps "font-variant-caps": FontVariantCaps = FontVariantCaps::Normal;
        font_kerning "font-kerning": FontKerning = FontKerning::Auto;
        font_optical_sizing "font-optical-sizing": FontOpticalSizing = FontOpticalSizing::Auto;
        font_feature_settings "font-feature-settings": List<FontSetting> = List::empty(),
            feature_settings;
        font_variation_settings "font-variation-settings": List<FontSetting> = List::empty(),
            variation_settings;
        letter_spacing "letter-spacing": Spacing = Spacing::Normal;
        word_spacing "word-spacing": Spacing = Spacing::Normal;
    }
    group Text text true {
        color "color": Color = Color::BLACK, ps::quirky_color;
        text_align "text-align": TextAlign = TextAlign::Start;
        text_align_last "text-align-last": TextAlignLast = TextAlignLast::Auto;
        text_indent "text-indent": LengthPercentage = LengthPercentage::ZERO, ps::quirky_length;
        text_transform "text-transform": TextTransform = TextTransform::None;
        white_space_collapse "white-space-collapse": WhiteSpaceCollapse =
            WhiteSpaceCollapse::Collapse;
        text_wrap_mode "text-wrap-mode": TextWrapMode = TextWrapMode::Wrap;
        text_wrap_style "text-wrap-style": TextWrapStyle = TextWrapStyle::Auto;
        word_break "word-break": WordBreak = WordBreak::Normal;
        overflow_wrap "overflow-wrap": OverflowWrap = OverflowWrap::Normal;
        line_break "line-break": LineBreak = LineBreak::Auto;
        hyphens "hyphens": Hyphens = Hyphens::Manual;
        tab_size "tab-size": TabSize = TabSize::Spaces(8.0);
        direction "direction": Direction = Direction::Ltr;
        writing_mode "writing-mode": WritingMode = WritingMode::HorizontalTb;
        text_orientation "text-orientation": TextOrientation = TextOrientation::Mixed;
        text_shadow "text-shadow": List<Shadow> = List::empty(), Shadow::parse_text;
        text_justify "text-justify": TextJustify = TextJustify::Auto;
        text_underline_offset "text-underline-offset": AutoLength = AutoLength::Auto,
            ps::strict_auto_length;
        text_decoration_skip_ink "text-decoration-skip-ink": TextDecorationSkipInk =
            TextDecorationSkipInk::Auto;
        webkit_text_fill_color "-webkit-text-fill-color": Color = Color::Current;
    }
    group Inherited inherited true {
        visibility "visibility": Visibility = Visibility::Visible;
        cursor "cursor": Cursor = Cursor { images: Rc::new([]), kind: CursorKind::Auto };
        pointer_events "pointer-events": PointerEvents = PointerEvents::Auto;
        list_style_type "list-style-type": ListStyleType = ListStyleType::named("disc");
        list_style_position "list-style-position": ListStylePosition =
            ListStylePosition::Outside;
        list_style_image "list-style-image": Image = Image::None;
        quotes "quotes": Quotes = Quotes::Auto;
        border_collapse "border-collapse": BorderCollapse = BorderCollapse::Separate;
        border_spacing "border-spacing": Pair = Pair::ZERO, Pair::parse_lengths;
        caption_side "caption-side": CaptionSide = CaptionSide::Top;
        empty_cells "empty-cells": EmptyCells = EmptyCells::Show;
        color_scheme "color-scheme": ColorScheme = ColorScheme::default();
        caret_color "caret-color": AutoColor = AutoColor::Auto;
        accent_color "accent-color": AutoColor = AutoColor::Auto;
        orphans "orphans": Integer = Integer(2), ps::positive_integer;
        widows "widows": Integer = Integer(2), ps::positive_integer;
        image_rendering "image-rendering": ImageRendering = ImageRendering::Auto;
        webkit_font_smoothing "-webkit-font-smoothing": FontSmoothing = FontSmoothing::Auto;
        text_size_adjust "text-size-adjust": TextSizeAdjust = TextSizeAdjust::Auto;
        webkit_tap_highlight_color "-webkit-tap-highlight-color": Color = Color::TAP_HIGHLIGHT;
    }
    group Flex flex false {
        flex_direction "flex-direction": FlexDirection = FlexDirection::Row;
        flex_wrap "flex-wrap": FlexWrap = FlexWrap::Nowrap;
        flex_grow "flex-grow": Number = Number(0.0), ps::positive_number;
        flex_shrink "flex-shrink": Number = Number(1.0), ps::positive_number;
        flex_basis "flex-basis": Size = Size::Auto, Size::parse_basis;
        order "order": Integer = Integer(0);
        align_content "align-content": Align = Align::NORMAL, Align::parse_align_content;
        justify_content "justify-content": Align = Align::NORMAL, Align::parse_justify_content;
        align_items "align-items": Align = Align::NORMAL, Align::parse_align_items;
        justify_items "justify-items": Align = Align::NORMAL, Align::parse_justify_items;
        align_self "align-self": Align = Align::AUTO, Align::parse_align_self;
        justify_self "justify-self": Align = Align::AUTO, Align::parse_justify_self;
        row_gap "row-gap": Spacing = Spacing::Normal, Spacing::parse_gap;
        column_gap "column-gap": Spacing = Spacing::Normal, Spacing::parse_gap;
    }
    group Grid grid false {
        grid_template_columns "grid-template-columns": GridTemplate = GridTemplate::None;
        grid_template_rows "grid-template-rows": GridTemplate = GridTemplate::None;
        grid_template_areas "grid-template-areas": GridAreas = GridAreas(None);
        grid_auto_columns "grid-auto-columns": List<TrackSize> = one(TrackSize::AUTO);
        grid_auto_rows "grid-auto-rows": List<TrackSize> = one(TrackSize::AUTO);
        grid_auto_flow "grid-auto-flow": GridAutoFlow =
            GridAutoFlow { column: false, dense: false };
        grid_row_start "grid-row-start": GridLine = GridLine::Auto;
        grid_row_end "grid-row-end": GridLine = GridLine::Auto;
        grid_column_start "grid-column-start": GridLine = GridLine::Auto;
        grid_column_end "grid-column-end": GridLine = GridLine::Auto;
    }
    group Effects effects false {
        opacity "opacity": Number = Number(1.0), ps::alpha;
        transform "transform": Transform = Transform::none();
        transform_origin "transform-origin": Point = Point::CENTER, Point::parse_origin;
        transform_style "transform-style": TransformStyle = TransformStyle::Flat;
        transform_box "transform-box": TransformBox = TransformBox::ViewBox;
        perspective "perspective": AutoLength = AutoLength::Auto, ps::perspective;
        perspective_origin "perspective-origin": Point = Point::CENTER;
        backface_visibility "backface-visibility": BackfaceVisibility =
            BackfaceVisibility::Visible;
        translate "translate": SingleTransform = SingleTransform(None),
            SingleTransform::parse_translate;
        rotate "rotate": SingleTransform = SingleTransform(None), SingleTransform::parse_rotate;
        scale "scale": SingleTransform = SingleTransform(None), SingleTransform::parse_scale;
        offset_path "offset-path": OffsetPath = OffsetPath::default();
        offset_distance "offset-distance": LengthPercentage = LengthPercentage::Px(0.0);
        offset_rotate "offset-rotate": OffsetRotate = OffsetRotate::default();
        offset_anchor "offset-anchor": OffsetAnchor = OffsetAnchor::Auto;
        offset_position "offset-position": OffsetPosition = OffsetPosition::Normal;
        filter "filter": List<FilterOp> = List::empty();
        backdrop_filter "backdrop-filter": List<FilterOp> = List::empty();
        box_shadow "box-shadow": List<Shadow> = List::empty();
        mix_blend_mode "mix-blend-mode": BlendMode = BlendMode::Normal;
        isolation "isolation": Isolation = Isolation::Auto;
        clip "clip": Clip = Clip::Auto;
        clip_path "clip-path": ClipPath = ClipPath::None;
        will_change "will-change": WillChange = WillChange(Rc::new([]));
    }
    group Animation animation false {
        transition_property "transition-property": List<TransitionProperty> =
            one(TransitionProperty::All);
        transition_duration "transition-duration": List<Time> = one(Time(0.0)), ps::durations;
        transition_timing_function "transition-timing-function": List<Easing> =
            one(Easing::EASE);
        transition_delay "transition-delay": List<Time> = one(Time(0.0));
        transition_behavior "transition-behavior": List<TransitionBehavior> =
            one(TransitionBehavior::Normal);
        animation_name "animation-name": List<AnimationName> = one(AnimationName::None);
        animation_duration "animation-duration": List<Time> = one(Time(0.0)), ps::durations;
        animation_timing_function "animation-timing-function": List<Easing> = one(Easing::EASE);
        animation_delay "animation-delay": List<Time> = one(Time(0.0));
        animation_iteration_count "animation-iteration-count": List<IterationCount> =
            one(IterationCount::Number(1.0));
        animation_direction "animation-direction": List<AnimationDirection> =
            one(AnimationDirection::Normal);
        animation_fill_mode "animation-fill-mode": List<AnimationFillMode> =
            one(AnimationFillMode::None);
        animation_play_state "animation-play-state": List<AnimationPlayState> =
            one(AnimationPlayState::Running);
        animation_composition "animation-composition": List<AnimationComposition> =
            one(AnimationComposition::Replace);
    }
    group Misc misc false {
        content "content": Content = Content::Normal;
        counter_increment "counter-increment": List<CounterChange> = List::empty(),
            CounterChange::parse_increment;
        counter_reset "counter-reset": List<CounterChange> = List::empty(),
            CounterChange::parse_reset;
        counter_set "counter-set": List<CounterChange> = List::empty(),
            CounterChange::parse_reset;
        text_decoration_line "text-decoration-line": TextDecorationLine =
            TextDecorationLine::default();
        text_decoration_style "text-decoration-style": TextDecorationStyle =
            TextDecorationStyle::Solid;
        text_decoration_color "text-decoration-color": Color = Color::Current;
        text_decoration_thickness "text-decoration-thickness": AutoLength = AutoLength::Auto,
            ps::decoration_thickness;
        text_overflow "text-overflow": TextOverflow = TextOverflow::Clip;
        unicode_bidi "unicode-bidi": UnicodeBidi = UnicodeBidi::Normal;
        user_select "user-select": UserSelect = UserSelect::Auto;
        resize "resize": Resize = Resize::None;
        appearance "appearance": Appearance = Appearance::None;
        field_sizing "field-sizing": FieldSizing = FieldSizing::Fixed;
        touch_action "touch-action": TouchAction = TouchAction::AUTO;
        scroll_behavior "scroll-behavior": ScrollBehavior = ScrollBehavior::Auto;
        scroll_padding_top "scroll-padding-top": AutoLength = AutoLength::Auto, scroll_padding;
        scroll_padding_right "scroll-padding-right": AutoLength = AutoLength::Auto, scroll_padding;
        scroll_padding_bottom "scroll-padding-bottom": AutoLength = AutoLength::Auto, scroll_padding;
        scroll_padding_left "scroll-padding-left": AutoLength = AutoLength::Auto, scroll_padding;
        scroll_margin_top "scroll-margin-top": Length = Length(0.0);
        scroll_margin_right "scroll-margin-right": Length = Length(0.0);
        scroll_margin_bottom "scroll-margin-bottom": Length = Length(0.0);
        scroll_margin_left "scroll-margin-left": Length = Length(0.0);
        scroll_snap_type "scroll-snap-type": ScrollSnapType = ScrollSnapType::NONE;
        scroll_snap_align "scroll-snap-align": ScrollSnapAlign = ScrollSnapAlign::NONE;
        scroll_snap_stop "scroll-snap-stop": ScrollSnapStop = ScrollSnapStop::Normal;
        overscroll_behavior_x "overscroll-behavior-x": OverscrollBehavior =
            OverscrollBehavior::Auto;
        overscroll_behavior_y "overscroll-behavior-y": OverscrollBehavior =
            OverscrollBehavior::Auto;
        scrollbar_width "scrollbar-width": ScrollbarWidth = ScrollbarWidth::Auto;
        scrollbar_gutter "scrollbar-gutter": ScrollbarGutter = ScrollbarGutter::Auto;
        overflow_anchor "overflow-anchor": OverflowAnchor = OverflowAnchor::Auto;
        break_before "break-before": BreakBetween = BreakBetween::Auto;
        break_after "break-after": BreakBetween = BreakBetween::Auto;
        break_inside "break-inside": BreakInside = BreakInside::Auto;
        column_count "column-count": AutoInteger = AutoInteger::Auto, ps::column_count;
        column_width "column-width": AutoLength = AutoLength::Auto, ps::column_width;
        column_fill "column-fill": ColumnFill = ColumnFill::Balance;
        column_span "column-span": ColumnSpan = ColumnSpan::None;
        column_rule_width "column-rule-width": Length = Length(3.0), ps::border_width;
        column_rule_style "column-rule-style": BorderStyle = BorderStyle::None;
        column_rule_color "column-rule-color": Color = Color::Current;
        line_clamp "-webkit-line-clamp": AutoInteger = AutoInteger::Auto, ps::line_clamp;
        box_orient "-webkit-box-orient": BoxOrient = BoxOrient::Horizontal;
    }
    // Las de SVG de los dos grupos van seguidas: `ComputedStyle::svg_declared` las numera desde `fill`.
    // Lo que casi nadie usa va aparte, para no engordar los grupos que si se copian.
    group Rare rare true {
        fill "fill": SvgPaint = SvgPaint::Color(Color::BLACK);
        fill_opacity "fill-opacity": Number = Number(1.0), ps::alpha;
        fill_rule "fill-rule": SvgFillRule = SvgFillRule::NonZero;
        stroke "stroke": SvgPaint = SvgPaint::None;
        stroke_width "stroke-width": SvgLength = SvgLength::px(1.0), SvgLength::non_negative;
        stroke_opacity "stroke-opacity": Number = Number(1.0), ps::alpha;
        stroke_linecap "stroke-linecap": StrokeLinecap = StrokeLinecap::Butt;
        stroke_linejoin "stroke-linejoin": StrokeLinejoin = StrokeLinejoin::Miter;
        stroke_miterlimit "stroke-miterlimit": Number = Number(4.0), ps::non_negative_number;
        stroke_dasharray "stroke-dasharray": DashArray = DashArray::none();
        stroke_dashoffset "stroke-dashoffset": SvgLength = SvgLength::ZERO;
        clip_rule "clip-rule": SvgFillRule = SvgFillRule::NonZero;
        text_anchor "text-anchor": TextAnchor = TextAnchor::Start;
        dominant_baseline "dominant-baseline": DominantBaseline = DominantBaseline::Auto;
        marker_start "marker-start": MarkerRef = MarkerRef::None;
        marker_mid "marker-mid": MarkerRef = MarkerRef::None;
        marker_end "marker-end": MarkerRef = MarkerRef::None;
        color_interpolation_filters "color-interpolation-filters": ColorInterpolation = ColorInterpolation::LinearRgb;
        paint_order "paint-order": PaintOrder = PaintOrder::NORMAL;
        webkit_text_stroke_color "-webkit-text-stroke-color": Color = Color::Current;
        webkit_text_stroke_width "-webkit-text-stroke-width": Length = Length(0.0), text_stroke_width;
        webkit_text_security "-webkit-text-security": TextSecurity = TextSecurity::None;
        text_emphasis_style "text-emphasis-style": EmphasisStyle = EmphasisStyle::None;
        text_emphasis_color "text-emphasis-color": Color = Color::Current;
        text_emphasis_position "text-emphasis-position": EmphasisPosition =
            EmphasisPosition { under: false, left: false };
    }
    group RareBox rare_box false {
        stop_color "stop-color": Color = Color::BLACK;
        stop_opacity "stop-opacity": Number = Number(1.0), ps::alpha;
        flood_color "flood-color": Color = Color::BLACK;
        flood_opacity "flood-opacity": Number = Number(1.0), ps::alpha;
        svg_d "d": PathData = PathData::None;
        cx "cx": SvgLength = SvgLength::ZERO;
        cy "cy": SvgLength = SvgLength::ZERO;
        svg_r "r": SvgLength = SvgLength::ZERO, SvgLength::non_negative;
        rx "rx": SvgRadius = SvgRadius::Auto;
        ry "ry": SvgRadius = SvgRadius::Auto;
        mask_type "mask-type": MaskType = MaskType::Luminance;
        vector_effect "vector-effect": VectorEffect = VectorEffect::None;
        svg_x "x": SvgLength = SvgLength::ZERO;
        svg_y "y": SvgLength = SvgLength::ZERO;
        contain_intrinsic_width "contain-intrinsic-width": ContainIntrinsic = ContainIntrinsic::NONE;
        contain_intrinsic_height "contain-intrinsic-height": ContainIntrinsic = ContainIntrinsic::NONE;
    }
    logical {
        margin_block_start "margin-block-start" => margin_top, Side(0);
        margin_block_end "margin-block-end" => margin_top, Side(1);
        margin_inline_start "margin-inline-start" => margin_top, Side(2);
        margin_inline_end "margin-inline-end" => margin_top, Side(3);
        padding_block_start "padding-block-start" => padding_top, Side(0);
        padding_block_end "padding-block-end" => padding_top, Side(1);
        padding_inline_start "padding-inline-start" => padding_top, Side(2);
        padding_inline_end "padding-inline-end" => padding_top, Side(3);
        inset_block_start "inset-block-start" => top, Side(0);
        inset_block_end "inset-block-end" => top, Side(1);
        inset_inline_start "inset-inline-start" => top, Side(2);
        inset_inline_end "inset-inline-end" => top, Side(3);
        border_block_start_width "border-block-start-width" => border_top_width, Side(0);
        border_block_end_width "border-block-end-width" => border_top_width, Side(1);
        border_inline_start_width "border-inline-start-width" => border_top_width, Side(2);
        border_inline_end_width "border-inline-end-width" => border_top_width, Side(3);
        border_block_start_style "border-block-start-style" => border_top_style, Side(0);
        border_block_end_style "border-block-end-style" => border_top_style, Side(1);
        border_inline_start_style "border-inline-start-style" => border_top_style, Side(2);
        border_inline_end_style "border-inline-end-style" => border_top_style, Side(3);
        border_block_start_color "border-block-start-color" => border_top_color, Side(0);
        border_block_end_color "border-block-end-color" => border_top_color, Side(1);
        border_inline_start_color "border-inline-start-color" => border_top_color, Side(2);
        border_inline_end_color "border-inline-end-color" => border_top_color, Side(3);
        scroll_padding_block_start "scroll-padding-block-start" => scroll_padding_top, Side(0);
        scroll_padding_block_end "scroll-padding-block-end" => scroll_padding_top, Side(1);
        scroll_padding_inline_start "scroll-padding-inline-start" => scroll_padding_top, Side(2);
        scroll_padding_inline_end "scroll-padding-inline-end" => scroll_padding_top, Side(3);
        scroll_margin_block_start "scroll-margin-block-start" => scroll_margin_top, Side(0);
        scroll_margin_block_end "scroll-margin-block-end" => scroll_margin_top, Side(1);
        scroll_margin_inline_start "scroll-margin-inline-start" => scroll_margin_top, Side(2);
        scroll_margin_inline_end "scroll-margin-inline-end" => scroll_margin_top, Side(3);
        inline_size "inline-size" => width, Axis(false);
        block_size "block-size" => width, Axis(true);
        contain_intrinsic_inline_size "contain-intrinsic-inline-size" => contain_intrinsic_width,
            Axis(false);
        contain_intrinsic_block_size "contain-intrinsic-block-size" => contain_intrinsic_width,
            Axis(true);
        min_inline_size "min-inline-size" => min_width, Axis(false);
        min_block_size "min-block-size" => min_width, Axis(true);
        max_inline_size "max-inline-size" => max_width, Axis(false);
        max_block_size "max-block-size" => max_width, Axis(true);
        overflow_inline "overflow-inline" => overflow_x, Axis(false);
        overflow_block "overflow-block" => overflow_x, Axis(true);
        overscroll_behavior_inline "overscroll-behavior-inline" => overscroll_behavior_x,
            Axis(false);
        overscroll_behavior_block "overscroll-behavior-block" => overscroll_behavior_x,
            Axis(true);
        border_start_start_radius "border-start-start-radius" => border_top_left_radius,
            Corner(true, true);
        border_start_end_radius "border-start-end-radius" => border_top_left_radius,
            Corner(true, false);
        border_end_start_radius "border-end-start-radius" => border_top_left_radius,
            Corner(false, true);
        border_end_end_radius "border-end-end-radius" => border_top_left_radius,
            Corner(false, false);
    }
}

/// Como `padding`: sin valores negativos.
fn scroll_padding(p: &mut Parser, cx: &Ctx) -> Option<AutoLength> {
    if p.keyword("auto") {
        return Some(AutoLength::Auto);
    }
    ps::padding(p, cx).map(AutoLength::Length)
}

fn feature_settings(p: &mut Parser, cx: &Ctx) -> Option<List<FontSetting>> {
    font_settings(p, cx, FontSetting::parse_feature)
}

fn variation_settings(p: &mut Parser, cx: &Ctx) -> Option<List<FontSetting>> {
    font_settings(p, cx, FontSetting::parse)
}

/// Agrupa variantes del mismo tipo para poder mover un valor de una propiedad a otra de su
/// familia (logica a fisica).
macro_rules! families {
    ($( [$($f:ident)+] )*) => {
        fn retarget(value: PropertyValue, target: LonghandId) -> PropertyValue {
            match value {
                $( $( PropertyValue::$f(v) )|+ => match target {
                    $( LonghandId::$f => PropertyValue::$f(v), )+
                    _ => PropertyValue::first_of(v, [$( PropertyValue::$f ),+]),
                }, )*
                v => v,
            }
        }
    };
}

families! {
    [margin_top margin_right margin_bottom margin_left top right bottom left]
    [padding_top padding_right padding_bottom padding_left]
    [scroll_padding_top scroll_padding_right scroll_padding_bottom scroll_padding_left]
    [scroll_margin_top scroll_margin_right scroll_margin_bottom scroll_margin_left]
    [border_top_width border_right_width border_bottom_width border_left_width]
    [border_top_style border_right_style border_bottom_style border_left_style]
    [border_top_color border_right_color border_bottom_color border_left_color]
    [width height min_width min_height max_width max_height]
    [overflow_x overflow_y]
    [contain_intrinsic_width contain_intrinsic_height]
    [overscroll_behavior_x overscroll_behavior_y]
    [border_top_left_radius border_top_right_radius border_bottom_right_radius
        border_bottom_left_radius]
    [grid_row_start grid_row_end grid_column_start grid_column_end]
    [marker_start marker_mid marker_end]
}

impl PropertyValue {
    fn first_of<T, const N: usize>(v: T, ctors: [fn(T) -> PropertyValue; N]) -> PropertyValue {
        ctors[0](v)
    }

    /// Mueve el valor a otra propiedad de su misma familia.
    #[doc(hidden)] // interno de rsm-css
    pub fn retarget(self, target: LonghandId) -> PropertyValue {
        if self.id() == target { self } else { retarget(self, target) }
    }

    pub fn write(&self, out: &mut String) {
        match self {
            // Comparten tipo con propiedades donde la ausencia se escribe `auto`.
            Self::perspective(AutoLength::Auto) | Self::line_clamp(AutoInteger::Auto) => {
                out.push_str("none");
            }
            v => v.write_typed(out),
        }
    }

    pub fn to_css(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }
}

impl LonghandId {
    pub const COUNT: usize = Self::ALL.len();

    pub fn index(self) -> usize {
        self as usize
    }

    fn offset(self, n: u8) -> LonghandId {
        Self::ALL[self.index() + n as usize]
    }

    /// Propiedad fisica a la que corresponde segun el modo de escritura.
    pub fn physical(self, mode: WritingMode, dir: Direction) -> LonghandId {
        let Some((base, kind)) = self.logical() else { return self };
        let vertical = mode.is_vertical();
        let rtl = dir == Direction::Rtl;
        // Lados fisicos: 0 arriba, 1 derecha, 2 abajo, 3 izquierda.
        let block_start = match mode {
            WritingMode::HorizontalTb => 0,
            WritingMode::VerticalRl | WritingMode::SidewaysRl => 1,
            WritingMode::VerticalLr | WritingMode::SidewaysLr => 3,
        };
        let inline_start = match (vertical, rtl != (mode == WritingMode::SidewaysLr)) {
            (false, false) => 3,
            (false, true) => 1,
            (true, false) => 0,
            (true, true) => 2,
        };
        match kind {
            Side(s) => base.offset(match s {
                0 => block_start,
                1 => (block_start + 2) % 4,
                2 => inline_start,
                _ => (inline_start + 2) % 4,
            }),
            Axis(block) => base.offset(u8::from(block != vertical)),
            Corner(bs, is) => {
                let b = if bs { block_start } else { (block_start + 2) % 4 };
                let i = if is { inline_start } else { (inline_start + 2) % 4 };
                let (top, left) = if vertical { (i == 0, b == 3) } else { (b == 0, i == 3) };
                // Orden: superior izquierda, superior derecha, inferior derecha, inferior izq.
                base.offset(match (top, left) {
                    (true, true) => 0,
                    (true, false) => 1,
                    (false, false) => 2,
                    (false, true) => 3,
                })
            }
        }
    }

    pub fn from_name(name: &str) -> Option<LonghandId> {
        thread_local! {
            static NAMES: HashMap<&'static str, LonghandId> =
                LonghandId::ALL.iter().map(|id| (id.name(), *id)).collect();
        }
        NAMES.with(|n| n.get(name).copied())
    }
}

thread_local! {
    static INITIAL: Rc<ComputedStyle> = Rc::new(ComputedStyle::build_initial());
}

impl ComputedStyle {
    /// Estilo con todos los valores iniciales.
    pub fn initial() -> Rc<ComputedStyle> {
        INITIAL.with(Rc::clone)
    }

    /// Valor computado de una propiedad; las logicas se traducen segun este mismo estilo.
    pub fn get(&self, id: LonghandId) -> PropertyValue {
        let phys = id.physical(self.text.writing_mode, self.text.direction);
        match self.get_physical(phys) {
            Some(v) => v,
            // Inalcanzable: `physical` siempre devuelve una propiedad con almacenamiento.
            None => PropertyValue::display(self.layout.display),
        }
    }

    /// Color usado de una propiedad de color, con `currentColor` resuelto.
    pub fn resolve_color(&self, color: &Color) -> crate::color::AbsColor {
        let current = match &self.text.color {
            Color::Abs(c) => *c,
            other => other.resolve(crate::color::AbsColor::BLACK),
        };
        color.resolve(current)
    }

    pub fn is_vertical(&self) -> bool {
        self.text.writing_mode.is_vertical()
    }
}
