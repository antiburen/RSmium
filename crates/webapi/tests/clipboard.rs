//! `navigator.clipboard`, `ClipboardItem` y los eventos `copy`, `cut` y `paste`, contra un
//! portapapeles de mentira (nunca el del usuario).
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;

/// PNG de 1x1 (solo importa la firma: aqui nadie lo decodifica).
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nprueba";

fn click(w: &mut Window) {
    let data = MouseData { client_x: 1.0, client_y: 1.0, detail: 1, ..Default::default() };
    w.dispatch_event(None, TrustedEvent::Mouse { kind: "click".into(), data });
}

/// Lanza `src` (una funcion asincrona), contesta al portapapeles y devuelve lo que dejo en `r`.
fn run(w: &mut Window, sh: &Shared, src: &str) -> String {
    js(w, &format!("globalThis.r = 'pendiente'; (async () => {{ {src} }})().then(v => r = String(v), e => r = e.name + ': ' + e.message); 1"));
    answer_clipboard(w, sh);
    js(w, "r")
}

#[test]
fn solo_en_contextos_seguros() {
    let opts = WindowOptions { url: "http://example.test/".into(), ..Default::default() };
    let (mut w, _) = window_with("<p></p>", opts);
    assert_eq!(js(&mut w, "[typeof navigator.clipboard, typeof Clipboard, typeof ClipboardItem].join()"), "undefined,undefined,undefined");
    let (mut w, _) = window();
    let r = js(
        &mut w,
        "[navigator.clipboard instanceof Clipboard, navigator.clipboard instanceof EventTarget, navigator.clipboard === navigator.clipboard, typeof ClipboardItem].join()",
    );
    assert_eq!(r, "true,true,true,function");
}

#[test]
fn escribir_y_leer_texto() {
    let (mut w, sh) = window();
    click(&mut w);
    assert_eq!(run(&mut w, &sh, "await navigator.clipboard.writeText('hola\\nque tal'); return navigator.clipboard.readText();"), "hola\nque tal");
    let writes = sh.clipboard_writes.borrow();
    assert_eq!(writes.len(), 1);
    assert!(writes[0].0 != 0, "con numero de peticion: el navegador contesta");
    assert_eq!(writes[0].1.text.as_deref(), Some("hola\nque tal"));
}

#[test]
fn escribir_exige_una_pulsacion_y_leer_no() {
    let (mut w, sh) = window();
    let r = run(&mut w, &sh, "await navigator.clipboard.writeText('x')");
    assert_eq!(r, "NotAllowedError: Failed to execute 'writeText' on 'Clipboard': Write permission denied.");
    assert!(sh.clipboard_writes.borrow().is_empty(), "sin pulsacion no se pide nada");
    sh.clipboard.borrow_mut().text = Some("previo".into());
    assert_eq!(run(&mut w, &sh, "return navigator.clipboard.readText()"), "previo");
}

#[test]
fn sin_foco_o_con_la_politica_en_contra_no_se_hace_nada() {
    let (mut w, sh) = window();
    click(&mut w);
    sh.unfocused.set(true);
    for call in ["readText()", "writeText('x')", "read()"] {
        let r = run(&mut w, &sh, &format!("await navigator.clipboard.{call}"));
        assert!(r.starts_with("NotAllowedError") && r.ends_with("Document is not focused."), "{call}: {r}");
    }
    sh.unfocused.set(false);
    sh.clipboard_forbidden.set(true);
    for call in ["readText()", "writeText('x')"] {
        let r = run(&mut w, &sh, &format!("await navigator.clipboard.{call}"));
        assert!(r.starts_with("NotAllowedError") && r.contains("permissions policy"), "{call}: {r}");
    }
    assert!(sh.clipboard_writes.borrow().is_empty() && sh.clipboard_replies.borrow().is_empty());
}

#[test]
fn lo_que_contesta_el_navegador() {
    let (mut w, sh) = window();
    click(&mut w);
    *sh.clipboard_refusal.borrow_mut() = Some(ClipboardOutcome::NotAllowed);
    assert_eq!(
        run(&mut w, &sh, "await navigator.clipboard.readText()"),
        "NotAllowedError: Failed to execute 'readText' on 'Clipboard': Read permission denied."
    );
    assert_eq!(
        run(&mut w, &sh, "await navigator.clipboard.writeText('x')"),
        "NotAllowedError: Failed to execute 'writeText' on 'Clipboard': Write permission denied."
    );
    *sh.clipboard_refusal.borrow_mut() = Some(ClipboardOutcome::NotFocused);
    assert!(run(&mut w, &sh, "await navigator.clipboard.readText()").ends_with("Document is not focused."));
}

#[test]
fn varios_formatos_e_imagenes() {
    let (mut w, sh) = window();
    click(&mut w);
    let r = run(
        &mut w,
        &sh,
        r#"
        const png = new Blob([new Uint8Array([137,80,78,71,13,10,26,10,112,114,117,101,98,97])], {type: 'image/png'});
        const item = new ClipboardItem({'text/plain': 'uno', 'text/html': Promise.resolve(new Blob(['<b>uno</b>'], {type: 'text/html'})), 'image/png': png});
        await navigator.clipboard.write([item]);
        const [got] = await navigator.clipboard.read();
        const out = [got instanceof ClipboardItem, got.types.join(' ')];
        for (const t of got.types) { const b = await got.getType(t); out.push(b.type, t === 'image/png' ? b.size : await b.text()); }
        return out.join('|');
        "#,
    );
    // El HTML sale como documento entero, igual que se escribio tras limpiarlo.
    let html = "<html><head></head><body><b>uno</b></body></html>";
    assert_eq!(r, format!("true|text/plain text/html image/png|text/plain|uno|text/html|{html}|image/png|{}", PNG.len()));
    assert_eq!(sh.clipboard_writes.borrow()[0].1.png.as_deref(), Some(PNG));
}

#[test]
fn el_html_se_limpia_antes_de_escribirlo() {
    let (mut w, sh) = window();
    click(&mut w);
    let r = run(
        &mut w,
        &sh,
        r#"
        const html = '<p onclick="a()">si</p><script>no()</script><img src="x.png" onerror="b()"><a href=" JavaScript:c()">d</a><iframe srcdoc="<b>"></iframe>';
        await navigator.clipboard.write([new ClipboardItem({'text/html': new Blob([html], {type: 'text/html'})})]);
        "#,
    );
    assert_eq!(r, "undefined");
    let html = sh.clipboard_writes.borrow()[0].1.html.clone().unwrap();
    for bad in ["onclick", "<script", "no()", "onerror", "javascript:", "JavaScript:", "srcdoc"] {
        assert!(!html.contains(bad), "{bad} en {html}");
    }
    assert!(html.contains("<p>si</p>") && html.contains("src=\"x.png\""), "{html}");
}

#[test]
fn clipboard_item_como_chrome() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        eq(ClipboardItem.supports('text/plain'), true); eq(ClipboardItem.supports('text/html'), true);
        eq(ClipboardItem.supports('image/png'), true); eq(ClipboardItem.supports('image/jpeg'), false);
        throws(() => new ClipboardItem({}), 'TypeError');
        throws(() => ClipboardItem({'text/plain': 'a'}), 'TypeError');
        const i = new ClipboardItem({'text/plain': 'a'});
        eq(i.types.join(), 'text/plain'); eq(Object.isFrozen(i.types), true); eq(i.presentationStyle, 'unspecified');
        eq(Object.prototype.toString.call(i), '[object ClipboardItem]');
        "#,
    );
    assert_eq!(
        run(&mut w, &sh, "return new ClipboardItem({'text/plain': 'a'}).getType('text/html')"),
        "NotFoundError: Failed to execute 'getType' on 'ClipboardItem': The type was not found"
    );
    assert_eq!(
        run(&mut w, &sh, "return new ClipboardItem({'text/plain': 'a'}).getType('not a/real type')"),
        "TypeError: Failed to execute 'getType' on 'ClipboardItem': Invalid MIME type: not a/real type"
    );
    click(&mut w);
    let r = run(&mut w, &sh, "await navigator.clipboard.write([new ClipboardItem({'image/jpeg': 'x'})])");
    assert_eq!(r, "NotAllowedError: Failed to execute 'write' on 'Clipboard': Type image/jpeg not supported on write.");
    assert!(sh.clipboard_writes.borrow().is_empty());
}

#[test]
fn copiar_cortar_y_pegar_llegan_como_eventos() {
    let (mut w, _) = window_with("<div id=d>texto</div>", WindowOptions { url: "https://example.test/".into(), ..Default::default() });
    js(
        &mut w,
        r#"globalThis.visto = [];
        for (const t of ['copy', 'cut', 'paste']) document.addEventListener(t, e => {
            const c = e.clipboardData;
            visto.push([t, e.constructor.name, e.isTrusted, e.bubbles, e.cancelable, e.composed, e.target.id, [...c.types].join(' '), c.getData('text'), c.getData('text/html')].join(','));
            if (t !== 'paste') { c.setData('text/plain', 'de la pagina'); c.setData('text/html', '<i>de la pagina</i>'); }
            if (t !== 'cut') e.preventDefault();
            globalThis.guardado = c;
        });"#,
    );
    let d = w.document().element_by_id("d");
    let (prevented, data) = w.clipboard_event(d, "copy", &ClipboardData::default());
    assert!(prevented);
    assert_eq!((data.text.as_deref(), data.html.as_deref()), (Some("de la pagina"), Some("<i>de la pagina</i>")));
    // Sin cancelar manda lo seleccionado: lo que puso la pagina no sale.
    let (prevented, data) = w.clipboard_event(d, "cut", &ClipboardData::default());
    assert!(!prevented && data == ClipboardData::default());
    let paste = ClipboardData { text: Some("pegado".into()), html: Some("<b>pegado</b>".into()), png: None };
    assert!(w.clipboard_event(d, "paste", &paste).0);
    let visto = js(&mut w, "visto.join(';')");
    assert_eq!(
        visto,
        "copy,ClipboardEvent,true,true,true,true,d,,,;cut,ClipboardEvent,true,true,true,true,d,,,;paste,ClipboardEvent,true,true,true,true,d,text/plain text/html,pegado,<b>pegado</b>"
    );
    // Fuera del evento, los datos ya no se leen ni se cambian.
    assert_eq!(js(&mut w, "guardado.setData('text/plain', 'z'); [guardado.getData('text'), guardado.types.length].join()"), ",0");
}

#[test]
fn permissions_query_dice_lo_que_se_puede() {
    let ask = |w: &mut Window| {
        js(
            w,
            "globalThis.r = []; for (const n of ['clipboard-read', 'clipboard-write']) navigator.permissions.query({name: n}).then(s => r.push(s.name + '=' + s.state)); 1",
        );
        w.run_tasks(10);
        js(w, "r.join()")
    };
    let (mut w, sh) = window();
    assert_eq!(ask(&mut w), "clipboard_read=prompt,clipboard_write=granted");
    sh.permission_saved.set(Some(true));
    assert_eq!(ask(&mut w), "clipboard_read=granted,clipboard_write=granted");
    sh.permission_saved.set(Some(false));
    assert_eq!(ask(&mut w), "clipboard_read=denied,clipboard_write=granted");
    sh.clipboard_forbidden.set(true);
    assert_eq!(ask(&mut w), "clipboard_read=denied,clipboard_write=denied");
}
