//! El cupo de envios de `MediaSource`: gastado, solo espera lo que va al reproductor, y despues
//! llega entero y en orden. El reloj lo mueve la prueba.

#![forbid(unsafe_code)]

mod common;

use common::*;
use rsm_webapi::{MseRequest, Window, WindowOptions};

/// Tramas de MP3 (capa III, 128 kbit/s, 44,1 kHz, mono) de 417 bytes, con su numero dentro.
fn frame(n: usize) -> Vec<u8> {
    let mut f = vec![0; 417];
    f[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0xc4]);
    f[40..46].copy_from_slice(format!("{n:06}").as_bytes());
    f
}

/// Mas de las que caben en una rafaga.
const FRAMES: usize = 3500;

/// Ejecuta tareas hasta que no quede ninguna lista.
fn settle(w: &mut Window) {
    while w.run_tasks(1000) > 0 {}
}

/// Lo que sale hacia el navegador de cada peticion (lo demas se queda en el renderer).
fn messages(mse: &[MseRequest]) -> usize {
    mse.iter()
        .map(|r| match r {
            MseRequest::Samples { .. } => 2,
            MseRequest::Remove { .. } | MseRequest::Tracks(_) => 1,
            _ => 0,
        })
        .sum()
}

fn sent(mse: &[MseRequest]) -> usize {
    mse.iter().filter(|r| matches!(r, MseRequest::Samples { .. })).count()
}

#[test]
fn a_spent_send_budget_holds_back_only_what_goes_to_the_player() {
    let opts = WindowOptions { url: "https://example.test/pagina".into(), ..Default::default() };
    let (mut w, sh) = window_with("<audio></audio>", opts);
    check(
        &mut w,
        &format!(
            r#"
      const frame = n => {{ const f = new Uint8Array(417); f.set([0xff, 0xfb, 0x90, 0xc4]); [...String(n).padStart(6, '0')].forEach((c, k) => f[40 + k] = c.charCodeAt(0)); return f; }};
      const ms = new MediaSource(); self.url = URL.createObjectURL(ms);
      self.done = 0;
      ms.onsourceopen = () => {{
        const sb = self.sb = ms.addSourceBuffer('audio/mpeg');
        sb.onupdateend = () => {{ if (++done < {FRAMES}) sb.appendBuffer(frame(done)); }};
        sb.appendBuffer(frame(0));
      }};
    "#
        ),
    );
    // Como el motor al elegir esa URL para el elemento.
    let audio = {
        let d = w.document();
        d.descendants(d.root()).find(|x| d.element(*x).is_some_and(|e| e.is_html("audio"))).expect("audio")
    };
    let url = js(&mut w, "url");
    assert!(w.media_source_attach(&url, audio), "no se adjunto");
    settle(&mut w);
    // Con el reloj parado: se manda una rafaga y el siguiente anadido espera. El navegador no
    // recibe mas de unos 3000 mensajes de ella (lo que sustituye es uno; los bytes y sus muestras,
    // dos), muy por debajo de los 4096 sin leer que admite de un renderer.
    let held = sent(&sh.mse.borrow());
    assert!((990..=1001).contains(&held), "{held}");
    let messages = messages(&sh.mse.borrow());
    assert!((2990..=3003).contains(&messages), "{messages}");
    check(&mut w, "assert(sb.updating, 'espera'); assert(done < 3500);");

    // Lo demas que la pagina manda al navegador sale sin esperar.
    check(
        &mut w,
        "fetch('/algo'); history.pushState(null, '', '#sigue'); console.log('vivo'); setTimeout(() => self.timer = 1, 0);
         self.clicked = 0; document.body.onclick = () => clicked++; document.body.click(); eq(clicked, 1);",
    );
    settle(&mut w);
    assert!(sh.fetches.borrow().iter().any(|(_, f)| f.url.ends_with("/algo")), "red");
    assert_eq!(sh.history_updates.borrow().len(), 1, "historial");
    assert!(sh.console.borrow().iter().any(|(_, m)| m == "vivo"), "consola");
    check(&mut w, "eq(self.timer, 1); assert(sb.updating);");
    assert_eq!(sent(&sh.mse.borrow()), held, "el reproductor no recibe mas sin que pase el tiempo");

    // Al andar el reloj llega lo que falta: entero y en orden.
    for _ in 0..100 {
        sh.now.set(sh.now.get() + 1000.0);
        settle(&mut w);
    }
    check(&mut w, "eq(done, 3500); assert(!sb.updating);");
    let (mut data, mut times) = (Vec::new(), Vec::new());
    for r in sh.mse.borrow().iter() {
        if let MseRequest::Samples { samples, data: d, .. } = r {
            data.extend_from_slice(d);
            times.extend(samples.iter().map(|s| s.pts));
        }
    }
    assert_eq!(times.len(), FRAMES);
    assert!(times.windows(2).all(|p| p[0] < p[1]), "en orden");
    assert!(data == (0..FRAMES).flat_map(frame).collect::<Vec<u8>>(), "los bytes, todos y en orden");
}
