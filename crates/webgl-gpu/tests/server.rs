//! El servidor del proceso de GPU: flujo troceado en mensajes de 4 MiB, lecturas por franjas y
//! mensajes hostiles.
#![forbid(unsafe_code)]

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
