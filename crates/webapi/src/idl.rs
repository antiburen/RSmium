//! La forma de WebIDL de lo que no nace con ella: las interfaces escritas en JavaScript (una clase
//! corriente no enumera sus miembros) o con miembros puestos a mano, y el `length` que dice la
//! IDL, que no sale solo de como esta escrita cada funcion.

use rsm_js::{Runtime, Value};
use rsm_webapi_core::cx::{Cx, Res};

/// Interfaces cuyos miembros hay que dejar enumerables, configurables y con sus nombres.
const SHAPED: &[&str] = &[
    "Animation",
    "AnimationPlaybackEvent",
    "AnimationTimeline",
    "CSPViolationReportBody",
    "CSSAnimation",
    "CSSRuleList",
    "CSSTransition",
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
    "Observable",
    "Report",
    "ReportBody",
    "ReportingObserver",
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
    "Scheduler",
    "Selection",
    "ShadowRoot",
    "StyleSheetList",
    "Subscriber",
    "TaskController",
    "TaskPriorityChangeEvent",
    "TaskSignal",
    "URLSearchParams",
    "WebKitCSSMatrix",
];

/// Argumentos obligatorios de cada constructor.
const CONSTRUCTORS: &[(u32, &str)] = &[
    (0, "Animation DocumentTimeline DOMMatrix DOMMatrixReadOnly WebKitCSSMatrix"),
    (
        1,
        "AnimationEvent AnimationPlaybackEvent ClipboardEvent WebGLContextEvent SharedWorker CloseEvent CompositionEvent CustomEvent DragEvent ErrorEvent Event EventSource FocusEvent HashChangeEvent InputEvent IntersectionObserver \
         KeyboardEvent KeyframeEffect MediaQueryListEvent MessageEvent MouseEvent MutationObserver Notification PageTransitionEvent PerformanceMark PerformanceObserver PointerEvent PopStateEvent \
         ProgressEvent Request ResizeObserver SecurityPolicyViolationEvent StaticRange StorageEvent SubmitEvent ToggleEvent Touch TouchEvent TrackEvent TransitionEvent UIEvent \
         URL WebSocket WheelEvent Worker",
    ),
    (2, "File ImageData OffscreenCanvas PictureInPictureEvent PromiseRejectionEvent"),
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
    ("Selection", "getRangeAt:1 removeRange:1"),
];
/// Y los metodos estaticos.
const STATICS: &[(&str, &str)] = &[("DOMMatrixReadOnly", "fromMatrix:0"), ("DOMPointReadOnly", "fromPoint:0")];

/// Con todo instalado. No lee ningun nombre que se instale al usarlo: solo los que ya estan.
pub(crate) fn apply(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let global = rt.global_object();
    apply_to(cx, rt, global)?;
    // `indexedDB` se instala al usarlo, pero su evento es una clase que ya existe.
    rt.when_built(cx.c().get("IDBVersionChangeEvent"), |rt, ctor, _| drop(rt.set_function_length(ctor, 1)));
    Ok(())
}

/// Las interfaces que `global` tiene como datos: la ventana, o las clases que acaba de crear un
/// guion perezoso. A las del anfitrion que aun no se han construido se les da la forma al
/// construirse, sin crearlas ahora.
pub(crate) fn apply_to(cx: &Cx, rt: &mut Runtime, global: Value) -> Res<()> {
    let listed = SHAPED.iter().copied();
    let listed = listed.chain(CONSTRUCTORS.iter().flat_map(|&(_, names)| names.split_whitespace()));
    let mut names: Vec<&'static str> = listed.chain(OPERATIONS.iter().chain(STATICS).map(|&(name, _)| name)).collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        if let Some(class) = rt.unbuilt_class(global, name) {
            // En una clase recien construida no puede fallar.
            rt.when_built(class, move |rt, ctor, _| drop(shape(rt, ctor, name)));
        } else if let Some(ctor) = rt.own_data_property(global, name) {
            shape(rt, ctor, name).map_err(|e| cx.jerr(e))?;
        }
    }
    Ok(())
}

/// La forma de la interfaz `name`, con constructor `ctor`.
fn shape(rt: &mut Runtime, ctor: Value, name: &str) -> Result<(), rsm_js::JsError> {
    if SHAPED.contains(&name) {
        rt.shape_interface(ctor)?;
    }
    for &(length, names) in CONSTRUCTORS {
        if names.split_whitespace().any(|n| n == name) {
            rt.set_function_length(ctor, length)?;
        }
    }
    for (list, is_static) in [(OPERATIONS, false), (STATICS, true)] {
        for &(interface, methods) in list {
            if interface != name {
                continue;
            }
            let mut o = ctor;
            if !is_static {
                let Some(p) = rt.own_data_property(o, "prototype") else { continue };
                o = p;
            }
            for (method, length) in methods.split_whitespace().filter_map(|m| m.split_once(':')) {
                if let (Some(f), Ok(n)) = (rt.own_data_property(o, method), length.parse()) {
                    rt.set_function_length(f, n)?;
                }
            }
        }
    }
    Ok(())
}
