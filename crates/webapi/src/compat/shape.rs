//! La forma que Chrome da a lo que ya existe: `console` como espacio de nombres con sus metodos
//! propios, `@@iterator` en las colecciones que les faltaba, `@@unscopables` (lo que un manejador
//! en atributo no toma del elemento) y lo que solo hay en contexto seguro. Abrir una ventana no
//! crea por esto ninguna clase ni funcion: cada cosa se pone al construirse su interfaz, y
//! `console` al leerse por primera vez.

use rsm_js::{ErrorType, HostResult, Runtime, Value, ValueType};
use rsm_webapi_core::bind::call;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::page::secure_context;
use std::rc::Rc;

/// Las operaciones de `console`, en el orden de Chrome. Las que no estan en la clase `Console`
/// (`profile`, `profileEnd`, `timeStamp`) solo sirven a unas herramientas de desarrollo: sin
/// ellas, como en Chrome, no hacen nada.
const CONSOLE: &str = "debug error info log warn dir dirxml table trace group groupCollapsed groupEnd clear count \
                       countReset assert profile profileEnd time timeLog timeEnd timeStamp";
/// Y el orden en que las tiene un objeto de `console.context()`.
const CONTEXT: &str = "dir dirxml table groupEnd clear count countReset profile profileEnd debug error info log warn \
                       trace group groupCollapsed time timeLog timeEnd timeStamp assert";
/// Colecciones que se recorren como un array, con su mismo iterador.
const ITERABLE: [&str; 6] = ["HTMLFormElement", "HTMLSelectElement", "HTMLAllCollection", "CSSKeyframesRule", "SourceBufferList", "TouchList"];
/// Lo que un manejador escrito en un atributo (que mira antes en el elemento, su formulario y el
/// documento) no toma de ellos: asi `onclick="remove()"` llama a la funcion global `remove`.
const UNSCOPABLES: [(&str, &[&str]); 5] = [
    ("Element", &["after", "append", "before", "prepend", "remove", "replaceChildren", "replaceWith", "slot"]),
    ("CharacterData", &["after", "before", "remove", "replaceWith"]),
    ("DocumentType", &["after", "before", "remove", "replaceWith"]),
    ("Document", &["append", "fullscreen", "prepend", "replaceChildren"]),
    ("DocumentFragment", &["append", "prepend", "replaceChildren"]),
];
/// Los nombres antiguos de la ventana que Chrome enumera.
const ENUMERABLE: [&str; 4] = ["captureEvents", "releaseEvents", "webkitRequestAnimationFrame", "webkitCancelAnimationFrame"];

pub(super) fn install(cx: &Rc<Cx>, rt: &mut Runtime, worker: bool) -> Res<()> {
    let global = rt.global_object();
    let c = cx.clone();
    rt.define_lazy_property(global, "console", false, move |rt, _| console(&c, rt)).map_err(|e| cx.jerr(e))?;
    if !secure_context(cx) {
        on_prototype(rt, "Crypto", |rt, p| drop(rt.delete_property(p, "randomUUID")));
        on_prototype(rt, "PointerEvent", |rt, p| drop(rt.delete_property(p, "getCoalescedEvents")));
    }
    if worker {
        return Ok(());
    }
    for name in ITERABLE {
        on_prototype(rt, name, |rt, p| drop(rt.define_array_iterator(p)));
    }
    for (name, names) in UNSCOPABLES {
        on_prototype(rt, name, move |rt, p| drop(rt.define_unscopables(p, names)));
    }
    for name in ENUMERABLE {
        if let Some(f) = rt.own_data_property(global, name) {
            rt.define_property(global, name, f, true).map_err(|e| cx.jerr(e))?;
        }
    }
    Ok(())
}

/// `f` recibe el prototipo de la interfaz `name`: al construirse, o ahora si ya lo esta.
fn on_prototype(rt: &mut Runtime, name: &str, f: impl FnOnce(&mut Runtime, Value) + 'static) {
    let global = rt.global_object();
    if let Some(class) = rt.unbuilt_class(global, name) {
        rt.when_built(class, move |rt, _, proto| f(rt, proto));
    } else if let Some(proto) = rt.own_data_property(global, name).and_then(|c| rt.own_data_property(c, "prototype")) {
        f(rt, proto);
    }
}

/// El objeto `console`. La clase `Console` solo guarda las operaciones de fabrica: la pagina no
/// llega a ella, porque `console` no es instancia suya.
fn console(cx: &Rc<Cx>, rt: &mut Runtime) -> HostResult {
    let factory = rt.class_prototype(cx.c().get("Console"));
    let console = rt.namespace_object("console")?;
    for name in CONSOLE.split_whitespace() {
        let f = match rt.own_data_property(factory, name) {
            Some(f) => f,
            None => {
                let f = rt.new_function(name, 0, |_, _| Ok(Value::UNDEFINED));
                rt.define_property(factory, name, f, true)?;
                f
            }
        };
        rt.define_property(console, name, f, true)?;
    }
    // Sin herramientas de desarrollo no hay grupo aparte: las mismas operaciones, las de fabrica
    // aunque la pagina haya cambiado las de `console`.
    let c = cx.clone();
    let context = rt.new_function("context", 1, move |rt, _| {
        let factory = rt.class_prototype(c.c().get("Console"));
        let o = rt.object();
        for name in CONTEXT.split_whitespace() {
            if let Some(f) = rt.own_data_property(factory, name) {
                rt.define_property(o, name, f, true)?;
            }
        }
        Ok(o)
    });
    rt.define_property(console, "context", context, true)?;
    let create = create_task(cx, rt);
    rt.define_property(console, "createTask", create, true)?;
    Ok(console)
}

/// `console.createTask`: sin herramientas de desarrollo, `run` solo llama a lo que recibe.
fn create_task(cx: &Rc<Cx>, rt: &mut Runtime) -> Value {
    // La marca de una tarea, invisible para la pagina: `run` solo vale sobre una.
    let key = rt.new_host_slot_key();
    let key = Rc::new(rt.root(key));
    let cx = cx.clone();
    rt.new_function("createTask", 0, move |rt, info| {
        let name = info.arg(0);
        if rt.type_of(name) != ValueType::String || rt.value_to_utf16(name)?.is_empty() {
            return Err(rt.new_error(ErrorType::Error, "First argument must be a non-empty string."));
        }
        let task = rt.object();
        let mark = key.get(rt);
        rt.set_host_slot(task, mark, Value::TRUE);
        let (key, cx) = (key.clone(), cx.clone());
        let run = rt.new_function("run", 0, move |rt, info| {
            let mark = key.get(rt);
            if rt.host_slot(info.this, mark) != Value::TRUE {
                return Err(rt.new_error(ErrorType::TypeError, "Illegal invocation"));
            }
            let f = info.arg(0);
            if rt.type_of(f) != ValueType::Function {
                return Err(rt.new_error(ErrorType::Error, "First argument must be a function."));
            }
            call(&cx, rt, f, Value::UNDEFINED, &[])
        });
        rt.define_property(task, "run", run, true)?;
        Ok(task)
    })
}
