//! La forma de WebIDL de lo que no nace con ella: las interfaces escritas en JavaScript (una clase
//! corriente no enumera sus miembros) o con miembros puestos a mano, y el `length` que dice la
//! IDL, que no sale solo de como esta escrita cada funcion.

use rsm_js::Runtime;
use rsm_webapi_core::cx::{Cx, Res};

/// Interfaces cuyos miembros hay que dejar enumerables, configurables y con sus nombres.
const SHAPED: &[&str] = &[
    "Animation",
    "AnimationPlaybackEvent",
    "AnimationTimeline",
    "CSSRuleList",
    "ClipboardItem",
    "DOMMatrix",
    "DOMMatrixReadOnly",
    "DOMPoint",
    "DOMPointReadOnly",
    "DataTransfer",
    "DataTransferItem",
    "DataTransferItemList",
    "Document",
    "DocumentTimeline",
    "Element",
    "EventSource",
    "FontFace",
    "FontFaceSet",
    "FormData",
    "HTMLCanvasElement",
    "HTMLElement",
    "Headers",
    "InputEvent",
    "KeyframeEffect",
    "MediaList",
    "Navigator",
    "ReadableStream",
    "ReadableStreamDefaultController",
    "ReadableStreamDefaultReader",
    "SVGAElement",
    "SVGAnimatedEnumeration",
    "SVGAnimatedLength",
    "SVGAnimatedLengthList",
    "SVGAnimatedNumber",
    "SVGAnimatedNumberList",
    "SVGAnimatedRect",
    "SVGAnimatedTransformList",
    "SVGCircleElement",
    "SVGClipPathElement",
    "SVGElement",
    "SVGEllipseElement",
    "SVGFEImageElement",
    "SVGFilterElement",
    "SVGForeignObjectElement",
    "SVGGeometryElement",
    "SVGGradientElement",
    "SVGGraphicsElement",
    "SVGImageElement",
    "SVGLength",
    "SVGLengthList",
    "SVGLineElement",
    "SVGLinearGradientElement",
    "SVGMPathElement",
    "SVGMarkerElement",
    "SVGMaskElement",
    "SVGNumber",
    "SVGNumberList",
    "SVGPatternElement",
    "SVGRadialGradientElement",
    "SVGRectElement",
    "SVGSVGElement",
    "SVGStopElement",
    "SVGSymbolElement",
    "SVGTextContentElement",
    "SVGTextPathElement",
    "SVGTextPositioningElement",
    "SVGTransform",
    "SVGTransformList",
    "SVGUseElement",
    "SVGViewElement",
    "Selection",
    "ShadowRoot",
    "StyleSheetList",
    "TextDecoderStream",
    "TextEncoderStream",
    "TransformStream",
    "TransformStreamDefaultController",
    "URLSearchParams",
    "WebKitCSSMatrix",
    "WritableStream",
    "WritableStreamDefaultController",
    "WritableStreamDefaultWriter",
];

/// Argumentos obligatorios de cada constructor.
const CONSTRUCTORS: &[(u32, &str)] = &[
    (0, "Animation DocumentTimeline DOMMatrix DOMMatrixReadOnly WebKitCSSMatrix"),
    (
        1,
        "AnimationEvent AnimationPlaybackEvent ClipboardEvent CloseEvent CompositionEvent CustomEvent DragEvent ErrorEvent Event EventSource FocusEvent HashChangeEvent InputEvent IntersectionObserver \
         KeyboardEvent KeyframeEffect MediaQueryListEvent MessageEvent MouseEvent MutationObserver Notification PageTransitionEvent PerformanceMark PerformanceObserver PointerEvent PopStateEvent \
         ProgressEvent ReadableStreamDefaultReader Request ResizeObserver SecurityPolicyViolationEvent StaticRange StorageEvent SubmitEvent ToggleEvent Touch TouchEvent TrackEvent TransitionEvent UIEvent \
         URL WebSocket WheelEvent Worker",
    ),
    (2, "File ImageData OffscreenCanvas PromiseRejectionEvent"),
    (3, "VTTCue"),
];

/// Las operaciones cuyo `length` no sale de como estan escritas: interfaz y `metodo:length`.
const OPERATIONS: &[(&str, &str)] = &[
    ("DOMMatrix", "multiplySelf:0 preMultiplySelf:0"),
    ("WebKitCSSMatrix", "multiplySelf:0 preMultiplySelf:0"),
    ("DOMMatrixReadOnly", "multiply:0 rotate:0 scale:0 scale3d:0 transformPoint:0 translate:0"),
    ("DOMPointReadOnly", "matrixTransform:0"),
    ("DataTransfer", "clearData:0 setDragImage:3"),
    ("DataTransferItemList", "add:1"),
    ("Element", "animate:1 getAnimations:0"),
    ("FontFaceSet", "forEach:1"),
    ("FormData", "forEach:1"),
    ("HTMLOptionsCollection", "add:1"),
    ("HTMLSelectElement", "add:1"),
    ("Headers", "forEach:1"),
    ("URLSearchParams", "forEach:1"),
    ("ReadableStreamDefaultController", "enqueue:0"),
    ("Selection", "getRangeAt:1 removeRange:1"),
    ("TransformStreamDefaultController", "enqueue:0 error:0"),
    ("WritableStream", "abort:0"),
    ("WritableStreamDefaultController", "error:0"),
    ("WritableStreamDefaultWriter", "abort:0 write:0"),
];
/// Y los metodos estaticos.
const STATICS: &[(&str, &str)] = &[("DOMMatrixReadOnly", "fromMatrix:0"), ("DOMPointReadOnly", "fromPoint:0")];

/// Con todo instalado. No lee ningun nombre que se instale al usarlo: solo los que ya estan.
pub(crate) fn apply(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let global = rt.global_object();
    for name in SHAPED {
        if let Some(c) = rt.own_data_property(global, name) {
            rt.shape_interface(c).map_err(|e| cx.jerr(e))?;
        }
    }
    for &(length, names) in CONSTRUCTORS {
        for name in names.split_whitespace() {
            if let Some(c) = rt.own_data_property(global, name) {
                rt.set_function_length(c, length).map_err(|e| cx.jerr(e))?;
            }
        }
    }
    for (list, is_static) in [(OPERATIONS, false), (STATICS, true)] {
        for &(interface, methods) in list {
            let Some(mut o) = rt.own_data_property(global, interface) else { continue };
            if !is_static {
                let Some(p) = rt.own_data_property(o, "prototype") else { continue };
                o = p;
            }
            for (method, length) in methods.split_whitespace().filter_map(|m| m.split_once(':')) {
                if let (Some(f), Ok(n)) = (rt.own_data_property(o, method), length.parse()) {
                    rt.set_function_length(f, n).map_err(|e| cx.jerr(e))?;
                }
            }
        }
    }
    // `indexedDB` se instala al usarlo, pero su evento es una clase que ya existe.
    let event = rt.class_constructor(cx.c().get("IDBVersionChangeEvent"));
    rt.set_function_length(event, 1).map_err(|e| cx.jerr(e))
}
