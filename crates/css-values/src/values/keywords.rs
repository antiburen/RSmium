//! Propiedades cuyo valor es una palabra clave.

use super::CssValue;
use crate::context::Ctx;
use crate::parser::Parser;
use crate::util::lower;

macro_rules! keywords {
    ($($(#[$m:meta])* $name:ident { $($v:ident = $s:literal $(| $alias:literal)*),+ $(,)? })+) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum $name { $($v),+ }

        impl $name {
            pub fn from_keyword(s: &str) -> Option<Self> {
                Some(match s { $($s $(| $alias)* => Self::$v,)+ _ => return None })
            }
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$v => $s),+ }
            }
        }

        impl CssValue for $name {
            fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
                p.attempt(|p| Self::from_keyword(&lower(p.ident()?)))
            }
            fn write(&self, out: &mut String) {
                out.push_str(self.as_str());
            }
        }
    )+};
}

pub(crate) use keywords;

keywords! {
    Position {
        Static = "static", Relative = "relative", Absolute = "absolute", Fixed = "fixed",
        Sticky = "sticky",
    }
    Float { None = "none", Left = "left", Right = "right", InlineStart = "inline-start",
        InlineEnd = "inline-end" }
    Clear { None = "none", Left = "left", Right = "right", Both = "both",
        InlineStart = "inline-start", InlineEnd = "inline-end" }
    Overflow { Visible = "visible", Hidden = "hidden", Clip = "clip", Scroll = "scroll",
        Auto = "auto" | "overlay" }
    BoxSizing { ContentBox = "content-box", BorderBox = "border-box" }
    Direction { Ltr = "ltr", Rtl = "rtl" }
    WritingMode {
        HorizontalTb = "horizontal-tb" | "lr" | "lr-tb" | "rl" | "rl-tb",
        VerticalRl = "vertical-rl" | "tb" | "tb-rl", VerticalLr = "vertical-lr" | "tb-lr",
        SidewaysRl = "sideways-rl", SidewaysLr = "sideways-lr",
    }
    TextOrientation { Mixed = "mixed", Upright = "upright",
        Sideways = "sideways" | "sideways-right" }
    UnicodeBidi { Normal = "normal", Embed = "embed", Isolate = "isolate" | "-webkit-isolate",
        BidiOverride = "bidi-override", IsolateOverride = "isolate-override" | "-webkit-isolate-override",
        Plaintext = "plaintext" | "-webkit-plaintext" }
    /// Las variantes `Webkit*` alinean tambien los hijos en bloque, como `<center>`.
    TextAlign { Start = "start" | "-webkit-auto", End = "end", Left = "left", Right = "right",
        Center = "center", Justify = "justify",
        MatchParent = "match-parent" | "-webkit-match-parent",
        WebkitLeft = "-webkit-left", WebkitRight = "-webkit-right",
        WebkitCenter = "-webkit-center" }
    TextAlignLast { Auto = "auto", Start = "start", End = "end", Left = "left", Right = "right",
        Center = "center", Justify = "justify" }
    TextTransform { None = "none", Capitalize = "capitalize", Uppercase = "uppercase",
        Lowercase = "lowercase", FullWidth = "full-width", FullSizeKana = "full-size-kana" }
    TextJustify { Auto = "auto", None = "none", InterWord = "inter-word",
        InterCharacter = "inter-character" | "distribute" }
    WhiteSpaceCollapse { Collapse = "collapse", Preserve = "preserve",
        PreserveBreaks = "preserve-breaks", PreserveSpaces = "preserve-spaces",
        BreakSpaces = "break-spaces" }
    TextWrapMode { Wrap = "wrap", Nowrap = "nowrap" }
    TextWrapStyle { Auto = "auto", Balance = "balance", Stable = "stable", Pretty = "pretty" }
    WordBreak { Normal = "normal", BreakAll = "break-all", KeepAll = "keep-all",
        AutoPhrase = "auto-phrase", BreakWord = "break-word" }
    OverflowWrap { Normal = "normal", BreakWord = "break-word", Anywhere = "anywhere" }
    LineBreak { Auto = "auto", Loose = "loose", Normal = "normal", Strict = "strict",
        Anywhere = "anywhere" }
    Hyphens { None = "none", Manual = "manual", Auto = "auto" }
    Visibility { Visible = "visible", Hidden = "hidden", Collapse = "collapse" }
    ListStylePosition { Outside = "outside", Inside = "inside" }
    BorderCollapse { Separate = "separate", Collapse = "collapse" }
    CaptionSide { Top = "top", Bottom = "bottom" }
    EmptyCells { Show = "show", Hide = "hide" }
    TableLayout { Auto = "auto", Fixed = "fixed" }
    ObjectFit { Fill = "fill", Contain = "contain", Cover = "cover", None = "none",
        ScaleDown = "scale-down" }
    FlexDirection { Row = "row", RowReverse = "row-reverse", Column = "column",
        ColumnReverse = "column-reverse" }
    FlexWrap { Nowrap = "nowrap", Wrap = "wrap", WrapReverse = "wrap-reverse" }
    BorderStyle { None = "none", Hidden = "hidden", Dotted = "dotted", Dashed = "dashed",
        Solid = "solid", Double = "double", Groove = "groove", Ridge = "ridge", Inset = "inset",
        Outset = "outset" }
    OutlineStyle { None = "none", Auto = "auto", Dotted = "dotted", Dashed = "dashed",
        Solid = "solid", Double = "double", Groove = "groove", Ridge = "ridge", Inset = "inset",
        Outset = "outset" }
    BgAttachment { Scroll = "scroll", Fixed = "fixed", Local = "local" }
    /// Caja de referencia de `*-origin` y `*-clip`. `Text` solo vale en `background-clip`, y
    /// `NoClip` en `mask-clip`.
    BgBox { BorderBox = "border-box" | "border", PaddingBox = "padding-box" | "padding",
        ContentBox = "content-box" | "content", Text = "text", NoClip = "no-clip" }
    /// Los nombres antiguos son los de `-webkit-mask-composite`.
    MaskComposite { Add = "add" | "source-over", Subtract = "subtract" | "source-out",
        Intersect = "intersect" | "source-in", Exclude = "exclude" | "xor" }
    MaskMode { MatchSource = "match-source", Alpha = "alpha", Luminance = "luminance" }
    BlendMode { Normal = "normal", Multiply = "multiply", Screen = "screen", Overlay = "overlay",
        Darken = "darken", Lighten = "lighten", ColorDodge = "color-dodge",
        ColorBurn = "color-burn", HardLight = "hard-light", SoftLight = "soft-light",
        Difference = "difference", Exclusion = "exclusion", Hue = "hue",
        Saturation = "saturation", Color = "color", Luminosity = "luminosity",
        PlusLighter = "plus-lighter", PlusDarker = "plus-darker" }
    Isolation { Auto = "auto", Isolate = "isolate" }
    TransformStyle { Flat = "flat", Preserve3d = "preserve-3d" }
    TransformBox { ViewBox = "view-box", ContentBox = "content-box", BorderBox = "border-box",
        FillBox = "fill-box", StrokeBox = "stroke-box" }
    BackfaceVisibility { Visible = "visible", Hidden = "hidden" }
    PointerEvents { Auto = "auto", None = "none", VisiblePainted = "visiblepainted",
        VisibleFill = "visiblefill", VisibleStroke = "visiblestroke", Visible = "visible",
        Painted = "painted", Fill = "fill", Stroke = "stroke", BoundingBox = "bounding-box",
        All = "all" }
    /// En Windows no cambia nada, tampoco en Chrome.
    FontSmoothing { Auto = "auto", None = "none", Antialiased = "antialiased",
        SubpixelAntialiased = "subpixel-antialiased" }
    MaskType { Luminance = "luminance", Alpha = "alpha" }
    ColorInterpolation { Auto = "auto", Srgb = "srgb", LinearRgb = "linearrgb" }
    UserSelect { Auto = "auto", None = "none", Text = "text", All = "all" }
    Resize { None = "none", Both = "both", Horizontal = "horizontal", Vertical = "vertical",
        Block = "block", Inline = "inline" }
    /// Los nombres de control heredados equivalen a `auto`.
    Appearance { None = "none",
        Auto = "auto" | "button" | "checkbox" | "listbox" | "menulist" | "meter"
            | "progress-bar" | "push-button" | "radio" | "searchfield" | "slider-horizontal"
            | "square-button" | "textarea",
        MenulistButton = "menulist-button", Textfield = "textfield" }
    FontKerning { Auto = "auto", Normal = "normal", None = "none" }
    FontOpticalSizing { Auto = "auto", None = "none" }
    FontVariantCaps { Normal = "normal", SmallCaps = "small-caps", AllSmallCaps = "all-small-caps",
        PetiteCaps = "petite-caps", AllPetiteCaps = "all-petite-caps", Unicase = "unicase",
        TitlingCaps = "titling-caps" }
    ImageRendering { Auto = "auto", Smooth = "smooth",
        CrispEdges = "crisp-edges" | "-webkit-optimize-contrast", Pixelated = "pixelated" }
    TextDecorationStyle { Solid = "solid", Double = "double", Dotted = "dotted",
        Dashed = "dashed", Wavy = "wavy" }
    TextDecorationSkipInk { Auto = "auto", None = "none", All = "all" }
    ScrollBehavior { Auto = "auto", Smooth = "smooth" }
    ScrollbarWidth { Auto = "auto", Thin = "thin", None = "none" }
    OverscrollBehavior { Auto = "auto", Contain = "contain", None = "none" }
    OverflowAnchor { Auto = "auto", None = "none" }
    ContentVisibility { Visible = "visible", Auto = "auto", Hidden = "hidden" }
    FieldSizing { Fixed = "fixed", Content = "content" }
    BreakBetween { Auto = "auto", Avoid = "avoid", AvoidPage = "avoid-page",
        Page = "page" | "always", Left = "left", Right = "right", Recto = "recto",
        Verso = "verso", AvoidColumn = "avoid-column", Column = "column", All = "all" }
    BreakInside { Auto = "auto", Avoid = "avoid", AvoidPage = "avoid-page",
        AvoidColumn = "avoid-column" }
    ColumnFill { Balance = "balance", Auto = "auto", BalanceAll = "balance-all" }
    ColumnSpan { None = "none", All = "all" }
    AnimationDirection { Normal = "normal", Reverse = "reverse", Alternate = "alternate",
        AlternateReverse = "alternate-reverse" }
    AnimationFillMode { None = "none", Forwards = "forwards", Backwards = "backwards",
        Both = "both" }
    AnimationPlayState { Running = "running", Paused = "paused" }
    AnimationComposition { Replace = "replace", Add = "add", Accumulate = "accumulate" }
    TransitionBehavior { Normal = "normal", AllowDiscrete = "allow-discrete" }
    ContainerType { Normal = "normal", Size = "size", InlineSize = "inline-size" }
    BoxOrient { Horizontal = "horizontal" | "inline-axis", Vertical = "vertical" | "block-axis" }

    Display {
        None = "none", Contents = "contents", Block = "block" | "flow", Inline = "inline",
        InlineBlock = "inline-block", FlowRoot = "flow-root", ListItem = "list-item",
        Flex = "flex" | "-webkit-flex", InlineFlex = "inline-flex" | "-webkit-inline-flex",
        Grid = "grid", InlineGrid = "inline-grid",
        Table = "table", InlineTable = "inline-table", TableRow = "table-row",
        TableRowGroup = "table-row-group", TableHeaderGroup = "table-header-group",
        TableFooterGroup = "table-footer-group", TableCell = "table-cell",
        TableCaption = "table-caption", TableColumn = "table-column",
        TableColumnGroup = "table-column-group",
        Ruby = "ruby", RubyText = "ruby-text",
        // Cajas flexibles de 2009: se conservan por `-webkit-line-clamp`.
        WebkitBox = "-webkit-box", WebkitInlineBox = "-webkit-inline-box",
    }

    AlignKind { Auto = "auto", Normal = "normal", Stretch = "stretch", Start = "start",
        End = "end", Center = "center", FlexStart = "flex-start", FlexEnd = "flex-end",
        SelfStart = "self-start", SelfEnd = "self-end", Left = "left", Right = "right",
        Baseline = "baseline", LastBaseline = "last baseline", SpaceBetween = "space-between",
        SpaceAround = "space-around", SpaceEvenly = "space-evenly" }
}

impl Overflow {
    pub fn is_scroll_container(self) -> bool {
        matches!(self, Self::Hidden | Self::Scroll | Self::Auto)
    }
}

impl WritingMode {
    pub fn is_vertical(self) -> bool {
        self != Self::HorizontalTb
    }
}

impl Display {
    /// Sintaxis completa, incluidos los pares `<exterior> <interior>`.
    pub fn parse_full(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        if let Some(d) = p.attempt(|p| Self::parse(p, cx).filter(|_| p.at_end())) {
            return Some(d);
        }
        let (mut outer, mut inner, mut list) = (None, None, false);
        while let Some(k) = p.ident() {
            match Self::from_keyword(&lower(k))? {
                o @ (Self::Block | Self::Inline) if outer.is_none() && k.len() > 4 => {
                    outer = Some(o);
                }
                Self::ListItem if !list => list = true,
                i @ (Self::Block | Self::FlowRoot | Self::Flex | Self::Grid | Self::Table | Self::Ruby) if inner.is_none() => {
                    inner = Some(i);
                }
                _ => return None,
            }
        }
        if outer.is_none() && inner.is_none() {
            return None;
        }
        let inline = outer == Some(Self::Inline);
        let inner = inner.unwrap_or(Self::Block);
        if list {
            // `inline list-item` no tiene variante propia: se trata como en linea, sin marcador.
            return matches!(inner, Self::Block | Self::FlowRoot).then_some(if inline { Self::Inline } else { Self::ListItem });
        }
        Some(match (inline, inner) {
            (true, Self::Block) => Self::Inline,
            (true, Self::FlowRoot) => Self::InlineBlock,
            (true, Self::Flex) => Self::InlineFlex,
            (true, Self::Grid) => Self::InlineGrid,
            (true, Self::Table) => Self::InlineTable,
            (_, d) => d,
        })
    }

    /// Equivalente a nivel de bloque, para flotados, absolutos y elementos flex o grid.
    pub fn blockified(self) -> Self {
        match self {
            Self::InlineFlex => Self::Flex,
            Self::InlineGrid => Self::Grid,
            Self::InlineTable => Self::Table,
            Self::WebkitInlineBox => Self::WebkitBox,
            Self::Inline
            | Self::InlineBlock
            | Self::Ruby
            | Self::RubyText
            | Self::TableRow
            | Self::TableRowGroup
            | Self::TableHeaderGroup
            | Self::TableFooterGroup
            | Self::TableCell
            | Self::TableCaption
            | Self::TableColumn
            | Self::TableColumnGroup => Self::Block,
            d => d,
        }
    }

    pub fn is_flex_or_grid(self) -> bool {
        matches!(self, Self::Flex | Self::InlineFlex | Self::Grid | Self::InlineGrid | Self::WebkitBox | Self::WebkitInlineBox)
    }

    /// El elemento participa como caja en linea en su padre.
    pub fn is_inline_level(self) -> bool {
        matches!(
            self,
            Self::Inline | Self::InlineBlock | Self::InlineFlex | Self::InlineGrid | Self::InlineTable | Self::Ruby | Self::RubyText | Self::WebkitInlineBox
        )
    }
}

/// Valor de las propiedades de alineacion de cajas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Align {
    pub kind: AlignKind,
    /// `safe`: si el contenido desborda, se alinea al inicio.
    pub safe: bool,
}

impl Align {
    pub const AUTO: Self = Self { kind: AlignKind::Auto, safe: false };
    pub const NORMAL: Self = Self { kind: AlignKind::Normal, safe: false };

    fn read(p: &mut Parser, cx: &Ctx, ok: impl Fn(AlignKind) -> bool) -> Option<Self> {
        use AlignKind as K;
        let positional = |k| !matches!(k, K::Auto | K::Normal | K::Stretch | K::Baseline | K::LastBaseline | K::SpaceBetween | K::SpaceAround | K::SpaceEvenly);
        let safe = p.keyword("safe");
        if safe || p.keyword("unsafe") {
            let kind = AlignKind::parse(p, cx).filter(|&k| ok(k) && positional(k))?;
            return Some(Self { kind, safe });
        }
        let kind = if p.keyword("first") {
            p.keyword("baseline").then_some(K::Baseline)?
        } else if p.keyword("last") {
            p.keyword("baseline").then_some(K::LastBaseline)?
        } else {
            K::parse(p, cx)?
        };
        ok(kind).then_some(Self { kind, safe: false })
    }

    pub fn parse_align_content(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        use AlignKind as K;
        Self::read(p, cx, |k| !matches!(k, K::Auto | K::SelfStart | K::SelfEnd | K::Left | K::Right))
    }

    pub fn parse_justify_content(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        use AlignKind as K;
        Self::read(p, cx, |k| !matches!(k, K::Auto | K::SelfStart | K::SelfEnd | K::Baseline | K::LastBaseline))
    }

    fn is_item(k: AlignKind) -> bool {
        use AlignKind as K;
        !matches!(k, K::SpaceBetween | K::SpaceAround | K::SpaceEvenly)
    }

    pub fn parse_align_items(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        use AlignKind as K;
        Self::read(p, cx, |k| Self::is_item(k) && !matches!(k, K::Auto | K::Left | K::Right))
    }

    pub fn parse_align_self(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        use AlignKind as K;
        Self::read(p, cx, |k| Self::is_item(k) && !matches!(k, K::Left | K::Right))
    }

    /// De `legacy` solo se conserva su componente de posicion.
    pub fn parse_justify_items(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        let legacy = p.keyword("legacy");
        if legacy && p.at_end() {
            return Some(Self::NORMAL);
        }
        let v = Self::read(p, cx, |k| Self::is_item(k) && k != AlignKind::Auto)?;
        if !legacy {
            p.keyword("legacy");
        }
        Some(v)
    }

    pub fn parse_justify_self(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::read(p, cx, Self::is_item)
    }
}

impl CssValue for Align {
    fn parse(p: &mut Parser, cx: &Ctx) -> Option<Self> {
        Self::read(p, cx, |_| true)
    }
    fn write(&self, out: &mut String) {
        if self.safe {
            out.push_str("safe ");
        }
        self.kind.write(out);
    }
}

/// `scrollbar-gutter`: `auto | stable && both-edges?`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ScrollbarGutter {
    Auto,
    Stable,
    StableBothEdges,
}

impl CssValue for ScrollbarGutter {
    fn parse(p: &mut Parser, _: &Ctx) -> Option<Self> {
        if p.keyword("auto") {
            return Some(Self::Auto);
        }
        let (mut stable, mut both) = (false, false);
        loop {
            let slot = match p.peek_ident().map(lower).as_deref() {
                Some("stable") => &mut stable,
                Some("both-edges") => &mut both,
                _ => break,
            };
            if std::mem::replace(slot, true) {
                return None;
            }
            p.next();
        }
        match (stable, both) {
            (true, false) => Some(Self::Stable),
            (true, true) => Some(Self::StableBothEdges),
            _ => None,
        }
    }
    fn write(&self, out: &mut String) {
        out.push_str(match self {
            Self::Auto => "auto",
            Self::Stable => "stable",
            Self::StableBothEdges => "stable both-edges",
        });
    }
}
