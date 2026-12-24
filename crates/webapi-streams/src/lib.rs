//! Flujos para scripts (Streams Standard): `ReadableStream` (tambien de bytes), `WritableStream`,
//! `TransformStream`, las estrategias de colas, los flujos de texto y `CompressionStream` /
//! `DecompressionStream`. Los algoritmos estan en `streams.js`; aqui, lo que solo puede hacer el
//! anfitrion (separar un `ArrayBuffer`, comprimir y descomprimir) y los enganches con los que el
//! nucleo crea y lee flujos (cuerpos de `fetch`, `Response` y `Blob`).
//!
//! Interno de rsm-webapi.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod intrinsics;

use rsm_codec::{Decoder, Format, deflate};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::{bind, cx};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Bytes que un flujo de compresion acumula, o que uno de descompresion saca, como mucho.
pub const MAX_CODEC_BYTES: usize = 256 << 20;
/// Flujos de compresion vivos a la vez en una ventana como maximo.
pub const MAX_CODECS: usize = 1024;

enum Codec {
    Compress { format: Format, input: Vec<u8> },
    Decompress(Box<Decoder>),
}

#[derive(Default)]
struct Codecs {
    next: u32,
    live: HashMap<u32, Codec>,
}

fn format(name: &str) -> Option<Format> {
    match name {
        "deflate" => Some(Format::Zlib),
        "deflate-raw" => Some(Format::Deflate),
        "gzip" => Some(Format::Gzip),
        _ => None,
    }
}

fn id_of(call: &CallInfo) -> u32 {
    call.arg(0).as_number().unwrap_or(0.0) as u32
}

fn buffer(cx: &cx::Cx, rt: &mut Runtime, bytes: Vec<u8>) -> HostResult {
    rt.array_buffer_from_vec(bytes).map_err(|e| cx.jerr(e))
}

fn push(codec: &mut Codec, bytes: &[u8]) -> Result<Vec<u8>, &'static str> {
    match codec {
        Codec::Compress { input, .. } => {
            if input.len().saturating_add(bytes.len()) > MAX_CODEC_BYTES {
                return Err("The data is too large to compress");
            }
            input.extend_from_slice(bytes);
            Ok(Vec::new())
        }
        Codec::Decompress(d) => {
            let mut out = Vec::new();
            d.feed(bytes, &mut out).map_err(|_| "The compressed data was not valid")?;
            Ok(out)
        }
    }
}

fn finish(codec: &mut Codec) -> Result<Vec<u8>, &'static str> {
    match codec {
        Codec::Compress { format, input } => Ok(match format {
            Format::Zlib => deflate::zlib_compress(input),
            Format::Gzip => deflate::gzip_compress(input),
            _ => deflate::compress(input),
        }),
        Codec::Decompress(d) => {
            let mut out = Vec::new();
            d.finish(&mut out).map_err(|_| "Unexpected end of compressed data")?;
            Ok(out)
        }
    }
}

/// Una funcion nativa de las que recibe `streams.js`.
type NativeFn = Box<dyn Fn(&mut Runtime, &CallInfo) -> HostResult>;

/// Los nombres globales del area (tambien existen en los workers).
const CLASSES: [&str; 17] = [
    "ByteLengthQueuingStrategy",
    "CompressionStream",
    "CountQueuingStrategy",
    "DecompressionStream",
    "ReadableByteStreamController",
    "ReadableStream",
    "ReadableStreamBYOBReader",
    "ReadableStreamBYOBRequest",
    "ReadableStreamDefaultController",
    "ReadableStreamDefaultReader",
    "TextDecoderStream",
    "TextEncoderStream",
    "TransformStream",
    "TransformStreamDefaultController",
    "WritableStream",
    "WritableStreamDefaultController",
    "WritableStreamDefaultWriter",
];

/// Pone los nombres globales y `loadStreams`; el modulo se evalua al primer uso.
pub fn install(cx: &Rc<cx::Cx>, rt: &mut Runtime) -> cx::Res<()> {
    let intrinsics = intrinsics::capture(cx, rt)?;
    cx.set_misc(rt, "streamIntrinsics", intrinsics);
    let c = cx.clone();
    let loader = rt.new_function("", 0, move |rt, _| load(&c, rt));
    cx.set_misc(rt, "loadStreams", loader);
    let boot = rt.eval_internal(include_str!("boot.js"), "rsm:streams-boot").map_err(|e| cx.jerr(e))?;
    let names = CLASSES.iter().map(|n| rt.string(n)).collect::<Result<Vec<_>, _>>().map_err(|e| cx.jerr(e))?;
    let names = rt.array(&names).map_err(|e| cx.jerr(e))?;
    bind::call(cx, rt, boot, Value::UNDEFINED, &[loader, names])?;
    Ok(())
}

/// Toma las primitivas que se instalan despues que los flujos (`Response`, `MessagePort`): tambien
/// antes de que corra la pagina.
pub fn install_late(cx: &Rc<cx::Cx>, rt: &mut Runtime) -> cx::Res<()> {
    let intrinsics = cx.misc(rt, "streamIntrinsics");
    intrinsics::capture_late(cx, rt, intrinsics)
}

/// Evalua `streams.js` la primera vez que hace falta (en el realm de la ventana o el worker),
/// guarda lo que el nucleo usa de el y devuelve sus enganches.
fn load(cx: &Rc<cx::Cx>, rt: &mut Runtime) -> cx::Res<Value> {
    let loaded = cx.misc(rt, "streamHooks");
    if !loaded.is_undefined() {
        return Ok(loaded);
    }
    let codecs: Rc<RefCell<Codecs>> = Rc::default();
    let native = rt.object();
    let add = |rt: &mut Runtime, name: &str, f: NativeFn| {
        let f = rt.new_function(name, 1, move |rt, call| f(rt, call));
        rsm_webapi_core::bind::define_native(cx, rt, native, name, f, true)
    };
    let shared = cx.clone();
    add(rt, "react", Box::new(move |rt, call| rt.react(call.arg(0), call.arg(1), call.arg(2)).map_err(|e| shared.jerr(e))))?;
    let shared = cx.clone();
    add(
        rt,
        "transfer",
        Box::new(move |rt, call| match rt.detach_array_buffer(call.arg(0)) {
            Some(bytes) => buffer(&shared, rt, bytes),
            None => Err(shared.type_error(rt, "The ArrayBuffer cannot be transferred")),
        }),
    )?;
    add(rt, "isDetached", Box::new(|rt, call| Ok(Value::boolean(rt.buffer_bytes(call.arg(0)).is_none()))))?;
    let (c, shared) = (codecs.clone(), cx.clone());
    add(
        rt,
        "codecNew",
        Box::new(move |rt, call| {
            let decompress = call.arg(1) == Value::TRUE;
            let name = bind::to_str(&shared, rt, call.arg(0))?;
            let mut c = c.borrow_mut();
            let Some(format) = format(&name).filter(|_| c.live.len() < MAX_CODECS) else { return Ok(Value::number(0.0)) };
            c.next += 1;
            let id = c.next;
            let codec =
                if decompress { Codec::Decompress(Box::new(Decoder::new(format, MAX_CODEC_BYTES))) } else { Codec::Compress { format, input: Vec::new() } };
            c.live.insert(id, codec);
            Ok(Value::number(f64::from(id)))
        }),
    )?;
    let (c, shared) = (codecs.clone(), cx.clone());
    add(
        rt,
        "codecPush",
        Box::new(move |rt, call| {
            let Some(bytes) = rt.buffer_bytes(call.arg(1)).map(<[u8]>::to_vec) else {
                return Err(shared.type_error(rt, "The chunk's buffer must not be shared or detached"));
            };
            let out = match c.borrow_mut().live.get_mut(&id_of(call)) {
                Some(codec) => push(codec, &bytes),
                None => Err("The stream has already finished"),
            };
            match out {
                Ok(out) => buffer(&shared, rt, out),
                Err(message) => Err(shared.type_error(rt, message)),
            }
        }),
    )?;
    let (c, shared) = (codecs.clone(), cx.clone());
    add(
        rt,
        "codecFinish",
        Box::new(move |rt, call| {
            let out = match c.borrow_mut().live.get_mut(&id_of(call)) {
                Some(codec) => finish(codec),
                None => Err("The stream has already finished"),
            };
            match out {
                Ok(out) => buffer(&shared, rt, out),
                Err(message) => Err(shared.type_error(rt, message)),
            }
        }),
    )?;
    let c = codecs.clone();
    add(
        rt,
        "codecTrailing",
        Box::new(move |_, call| {
            let c = c.borrow();
            Ok(Value::boolean(matches!(c.live.get(&id_of(call)), Some(Codec::Decompress(d)) if d.trailing())))
        }),
    )?;
    add(
        rt,
        "codecFree",
        Box::new(move |_, call| {
            codecs.borrow_mut().live.remove(&id_of(call));
            Ok(Value::UNDEFINED)
        }),
    )?;
    let factory = rt.eval_internal(include_str!("streams.js"), "rsm:streams").map_err(|e| cx.jerr(e))?;
    let intrinsics = cx.misc(rt, "streamIntrinsics");
    let hooks = bind::call(cx, rt, factory, Value::UNDEFINED, &[native, intrinsics])?;
    cx.set_misc(rt, "streamHooks", hooks);
    for name in [
        "hostStream",
        "hostReader",
        "hostPaced",
        "hostEnqueue",
        "hostClose",
        "hostError",
        "hostCancel",
        "streamState",
        "tee",
        "boxStream",
        "consumeStream",
        "streamTransfer",
    ] {
        let v = rt.get_property(hooks, name).map_err(|e| cx.jerr(e))?;
        cx.set_misc(rt, name, v);
    }
    Ok(hooks)
}
