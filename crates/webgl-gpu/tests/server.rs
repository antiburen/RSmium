//! El servidor del proceso de GPU: flujo troceado en mensajes de 4 MiB, lecturas por franjas y
//! mensajes hostiles.
#![forbid(unsafe_code)]

use rsm_sys::gpu::GlAlpha;
use rsm_sys::gpu::gl::Driver;
use rsm_webgl::gl::consts::*;
use rsm_webgl::gl::remote::{MAX_MESSAGE, Reply, Request, command_messages};
use rsm_webgl::gl::{Attrs, Cmd};
use rsm_webgl_gpu::Server;

fn send(s: &mut Server, cmds: &[Cmd]) -> bool {
    let mut stream = Vec::new();
    for c in cmds {
        c.encode(&mut stream);
    }
    command_messages(&stream).iter().all(|m| {
        assert!(m.len() <= MAX_MESSAGE);
        Reply::decode(&s.handle(m)) == Ok(Reply::Ok)
    })
}

#[test]
fn large_texture_crosses_several_messages() {
    let mut s = Server::new(Driver::Warp);
    let (w, h) = (2048u32, 1024u32);
    let mut px = vec![0u8; (w * h * 4) as usize];
    for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        p.copy_from_slice(&[(i % 251) as u8, 7, 9, 255]);
    }
    assert!(send(
        &mut s,
        &[
            Cmd::Init { attrs: Attrs { alpha: true, ..Attrs::default() }, width: 4, height: 4 },
            Cmd::CreateTexture(1),
            Cmd::BindTexture(TEXTURE_2D, 1),
            Cmd::TexImage2D {
                target: TEXTURE_2D,
                level: 0,
                internal: RGBA,
                width: w as i32,
                height: h as i32,
                format: RGBA,
                ty: UNSIGNED_BYTE,
                data: Some(px.clone())
            },
            Cmd::CreateFramebuffer(2),
            Cmd::BindFramebuffer(FRAMEBUFFER, 2),
            Cmd::FramebufferTexture2D { target: FRAMEBUFFER, attachment: COLOR_ATTACHMENT0, textarget: TEXTURE_2D, tex: 1, level: 0 },
        ]
    ));
    // Lectura de una franja de la textura desde el framebuffer.
    let r = Reply::decode(&s.handle(&Request::ReadPixels { x: 1000, y: 500, w: 2, h: 1 }.encode())).unwrap();
    let i = (500 * w + 1000) as usize;
    match r {
        Reply::Pixels { data, .. } => assert_eq!(&data[..8], &px[i * 4..i * 4 + 8]),
        o => panic!("{o:?}"),
    }
}

#[test]
fn hostile_messages_lose_the_context() {
    let mut s = Server::new(Driver::Warp);
    assert_eq!(Reply::decode(&s.handle(&[9, 9, 9])), Ok(Reply::Rejected));
    assert_eq!(Reply::decode(&s.handle(&Request::Commands(vec![]).encode())), Ok(Reply::Rejected), "sigue perdido");
    assert_eq!(Reply::decode(&s.handle(&Request::Reset.encode())), Ok(Reply::Ok));
    // Una orden que anuncia un tamano enorme y nunca llega: se acumula como mucho el limite.
    let mut head = vec![0u8];
    let mut c = Vec::new();
    Cmd::Init { attrs: Attrs::default(), width: 1, height: 1 }.encode(&mut c);
    head.extend_from_slice(&c);
    assert_eq!(Reply::decode(&s.handle(&head)), Ok(Reply::Ok));
    let mut big = vec![0u8, 6];
    big.extend_from_slice(&ARRAY_BUFFER.to_le_bytes());
    big.extend_from_slice(&u32::MAX.to_le_bytes());
    big.push(1);
    big.extend_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(Reply::decode(&s.handle(&big)), Ok(Reply::Rejected), "longitud por encima del limite");
    // Lectura enorme pedida de una vez.
    s.handle(&Request::Reset.encode());
    s.handle(&head);
    assert_eq!(Reply::decode(&s.handle(&Request::ReadPixels { x: 0, y: 0, w: 100_000, h: 100_000 }.encode())), Ok(Reply::Rejected));
    // Bytes al azar: nunca panic.
    let mut seed = 0x2545F4914F6CDD1Du64;
    let mut s = Server::new(Driver::Warp);
    for _ in 0..3000 {
        let n = (seed % 48) as usize;
        let mut m = Vec::with_capacity(n);
        for _ in 0..n {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            m.push((seed % 90) as u8);
        }
        if seed.is_multiple_of(50) {
            s.handle(&Request::Reset.encode());
        }
        let _ = Reply::decode(&s.handle(&m));
    }
}

fn ask(s: &mut Server, r: Request) -> Reply {
    Reply::decode(&s.handle(&r.encode())).unwrap()
}

/// La memoria de video de los lienzos (por defecto y presentado) de los contextos que comparten
/// un presupuesto tiene tope: si la imagen presentada no cabe, `Snapshot` responde `NoPixels` (el
/// lienzo sigue por la lectura de siempre). Lo que suelta un contexto (reiniciado, cerrado o de
/// otro tamano) vuelve a estar disponible.
#[test]
fn snapshot_respects_the_video_memory_budget() {
    // 4x2 RGBA son 32 bytes: caben el lienzo y la imagen de uno (64) y el lienzo de otro (96).
    let budget = rsm_webgl_gpu::Budget::new(100);
    let mut a = Server::with_budget(Driver::Warp, budget.clone());
    let mut b = Server::with_budget(Driver::Warp, budget.clone());
    let init = Cmd::Init { attrs: Attrs { alpha: false, ..Attrs::default() }, width: 4, height: 2 };
    assert!(send(&mut a, std::slice::from_ref(&init)));
    assert_eq!(ask(&mut a, Request::Snapshot), Reply::Ok);
    assert_eq!(budget.used(), 64);
    assert!(send(&mut b, std::slice::from_ref(&init)));
    assert_eq!(budget.used(), 96, "el lienzo por defecto siempre cuenta");
    assert_eq!(ask(&mut b, Request::Snapshot), Reply::NoPixels);
    assert!(b.layer().is_none());
    assert_eq!(budget.used(), 96);
    // Presentar otra vez con la imagen ya hecha no pide mas.
    assert_eq!(ask(&mut a, Request::Snapshot), Reply::Ok);
    assert_eq!(budget.used(), 96);
    // Reiniciado, `a` lo suelta todo y `b` ya cabe.
    assert_eq!(ask(&mut a, Request::Reset), Reply::Ok);
    assert_eq!(budget.used(), 32);
    assert_eq!(ask(&mut b, Request::Snapshot), Reply::Ok);
    assert!(b.layer().is_some());
    assert_eq!(budget.used(), 64);
    // Otro tamano suelta la imagen presentada y cuenta el lienzo nuevo (8x2: 64).
    assert!(send(&mut b, &[Cmd::Resize { width: 8, height: 2 }]));
    assert_eq!(budget.used(), 64);
    drop(b);
    assert_eq!(budget.used(), 0, "cerrar un contexto lo suelta todo");
    drop(a);
}

/// `Snapshot` presenta sin leer: la imagen queda como capa (con la forma de alfa del contexto),
/// `Shown` la lee por franjas y, sin `preserveDrawingBuffer`, el lienzo queda borrado. Un cambio
/// de tamano cambia la capa; perder el contexto o reiniciarlo la quita.
#[test]
fn snapshot_feeds_the_layer() {
    let mut s = Server::new(Driver::Warp);
    let opaque = Attrs { alpha: false, ..Attrs::default() };
    assert!(send(&mut s, &[Cmd::Init { attrs: opaque, width: 4, height: 2 }, Cmd::ClearColor([1.0, 0.5, 0.0, 1.0]), Cmd::Clear(COLOR_BUFFER_BIT)]));
    assert!(s.layer().is_none(), "sin presentar no hay capa");
    assert_eq!(ask(&mut s, Request::Shown { y: 0, h: 2 }), Reply::NoPixels);
    assert_eq!(ask(&mut s, Request::Snapshot), Reply::Ok);
    let (t, kind) = s.layer().expect("capa del lienzo opaco");
    assert_eq!(kind, GlAlpha::Opaque);
    assert_eq!((t.desc().width, t.desc().height), (4, 2));
    match ask(&mut s, Request::Shown { y: 1, h: 1 }) {
        Reply::Pixels { width: 4, height: 1, data, .. } => assert_eq!(data, [255, 128, 0, 255].repeat(4)),
        o => panic!("{o:?}"),
    }
    // Una franja que pasa del alto se recorta a el; una que empieza fuera no da nada.
    assert!(matches!(ask(&mut s, Request::Shown { y: 1, h: 5 }), Reply::Pixels { width: 4, height: 1, .. }));
    assert_eq!(ask(&mut s, Request::Shown { y: 2, h: 1 }), Reply::NoPixels);
    // Presentado: el lienzo por defecto vuelve a negro opaco; la capa sigue con lo presentado.
    match ask(&mut s, Request::ReadPixels { x: 0, y: 0, w: 1, h: 1 }) {
        Reply::Pixels { data, .. } => assert_eq!(data, [0, 0, 0, 255]),
        o => panic!("{o:?}"),
    }
    assert!(matches!(ask(&mut s, Request::Shown { y: 0, h: 1 }), Reply::Pixels { data, .. } if data[..4] == [255, 128, 0, 255]));
    // Otro tamano: la imagen presentada (del tamano anterior) ya no es capa hasta presentar de
    // nuevo; luego, la nueva imagen entera.
    assert!(send(&mut s, &[Cmd::Resize { width: 8, height: 3 }, Cmd::Clear(COLOR_BUFFER_BIT)]));
    assert!(s.layer().is_none(), "tras cambiar de tamano, sin capa vieja");
    assert_eq!(ask(&mut s, Request::Shown { y: 0, h: 1 }), Reply::NoPixels);
    assert_eq!(ask(&mut s, Request::Snapshot), Reply::Ok);
    assert_eq!(s.layer().map(|(t, _)| (t.desc().width, t.desc().height)), Some((8, 3)));
    // Una franja enorme de una vez no se lee.
    assert_eq!(ask(&mut s, Request::Shown { y: 0, h: u32::MAX }), Reply::NoPixels);
    // Reiniciado: sin capa hasta la proxima presentacion.
    assert_eq!(ask(&mut s, Request::Reset), Reply::Ok);
    assert!(s.layer().is_none());
    // Con alfa, la capa dice como lo lleva (lo que diga el contexto, no quien lo nombre).
    for (premultiplied, kind) in [(true, GlAlpha::Premultiplied), (false, GlAlpha::Straight)] {
        s.handle(&Request::Reset.encode());
        let attrs = Attrs { alpha: true, premultiplied_alpha: premultiplied, ..Attrs::default() };
        assert!(send(&mut s, &[Cmd::Init { attrs, width: 4, height: 4 }, Cmd::Clear(COLOR_BUFFER_BIT)]));
        assert_eq!(ask(&mut s, Request::Snapshot), Reply::Ok);
        assert_eq!(s.layer().map(|l| l.1), Some(kind));
    }
    // Perdido por ordenes hostiles: ni capa ni presentacion.
    s.handle(&Request::Reset.encode());
    assert!(send(&mut s, &[Cmd::Init { attrs: opaque, width: 4, height: 4 }]));
    assert_eq!(ask(&mut s, Request::Snapshot), Reply::Ok);
    assert!(s.layer().is_some());
    assert_eq!(Reply::decode(&s.handle(&[9, 9, 9])), Ok(Reply::Rejected));
    assert!(s.layer().is_none());
    assert_ne!(ask(&mut s, Request::Snapshot), Reply::Ok);
}
