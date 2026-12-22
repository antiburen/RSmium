//! Trusted Types: `window.trustedTypes`, las politicas y sus valores, `eval` de un
//! `TrustedScript` y la directiva `trusted-types` de la CSP. (BotGuard, que da la atestacion del
//! video de YouTube, crea una politica y ejecuta su programa con `eval(policy.createScript(...))`:
//! sin esto el servidor deja de mandar video al minuto.)
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::WindowOptions;

fn page(csp: Option<&str>) -> (rsm_webapi::Window, std::rc::Rc<Shared>) {
    let opts = WindowOptions { url: "https://example.test/p".into(), csp: csp.map(|c| vec![c.into()]).unwrap_or_default(), ..Default::default() };
    let (mut w, sh) = window_with("<!DOCTYPE html><html><body></body></html>", opts);
    js(
        &mut w,
        "window.log = []; addEventListener('securitypolicyviolation', e => log.push('csp:' + e.violatedDirective + ':' + e.blockedURI + ':' + e.sample))",
    );
    (w, sh)
}

#[test]
fn factory_and_values() {
    let (mut w, _) = page(None);
    assert_eq!(
        js(&mut w, "typeof trustedTypes + ':' + (trustedTypes instanceof TrustedTypePolicyFactory) + ':' + (trustedTypes === window.trustedTypes)"),
        "object:true:true"
    );
    assert_eq!(js(&mut w, "String(trustedTypes.createPolicy).includes('[native code]')"), "true");
    assert_eq!(
        js(
            &mut w,
            r#"
            const p = trustedTypes.createPolicy('mia', { createHTML: (s, a) => s.toUpperCase() + (a || ''), createScriptURL: s => null });
            const h = p.createHTML('<b>', '!');
            [p.name, p instanceof TrustedTypePolicy, h instanceof TrustedHTML, String(h), JSON.stringify({ h }),
             trustedTypes.isHTML(h), trustedTypes.isScript(h), trustedTypes.isHTML('<B>!'),
             String(p.createScriptURL('x')), trustedTypes.isScriptURL(p.createScriptURL('x'))].join('|')
            "#
        ),
        "mia|true|true|<B>!|{\"h\":\"<B>!\"}|true|false|false||true"
    );
    // Sin la funcion en las opciones no hay valor; los objetos no se fabrican desde el script.
    assert_eq!(
        js(
            &mut w,
            r#"
            const q = trustedTypes.createPolicy('sin', {});
            const r = [];
            try { q.createScript('1'); r.push('creo'); } catch (e) { r.push(e instanceof TypeError); }
            try { new TrustedHTML(); r.push('construyo'); } catch (e) { r.push(e instanceof TypeError); }
            r.push(trustedTypes.isHTML(Object.create(TrustedHTML.prototype)));
            try { TrustedHTML.prototype.toString.call({}); r.push('leyo'); } catch (e) { r.push(e instanceof TypeError); }
            // Cada tipo solo lee los suyos: el `toString` de TrustedHTML no vale para un TrustedScript.
            const sc = trustedTypes.createPolicy('sc', { createScript: s => s }).createScript('x');
            try { TrustedHTML.prototype.toString.call(sc); r.push('leyo'); } catch (e) { r.push(e instanceof TypeError); }
            try { TrustedScript.prototype.toJSON.call(trustedTypes.emptyHTML); r.push('leyo'); } catch (e) { r.push(e instanceof TypeError); }
            r.join('|')
            "#
        ),
        "true|true|false|true|true|true"
    );
    assert_eq!(
        js(
            &mut w,
            "[String(trustedTypes.emptyHTML) === '', trustedTypes.emptyHTML === trustedTypes.emptyHTML, trustedTypes.isScript(trustedTypes.emptyScript), trustedTypes.defaultPolicy].join('|')"
        ),
        "true|true|true|"
    );
    assert_eq!(
        js(
            &mut w,
            r#"
            const d = trustedTypes.createPolicy('default', {});
            let again = 'no';
            try { trustedTypes.createPolicy('default', {}); again = 'si'; } catch (e) { again = e instanceof TypeError; }
            [trustedTypes.defaultPolicy === d, again].join('|')
            "#
        ),
        "true|true"
    );
    assert_eq!(
        js(
            &mut w,
            "[trustedTypes.getAttributeType('IFRAME', 'srcdoc'), trustedTypes.getAttributeType('script', 'src'), trustedTypes.getAttributeType('div', 'onclick'), trustedTypes.getAttributeType('div', 'title'), trustedTypes.getPropertyType('div', 'innerHTML'), trustedTypes.getPropertyType('script', 'text'), trustedTypes.getPropertyType('div', 'id')].join('|')"
        ),
        "TrustedHTML|TrustedScriptURL|TrustedScript||TrustedHTML|TrustedScript|"
    );
}

/// `eval` ejecuta el texto de un `TrustedScript` (directo e indirecto); cualquier otro objeto,
/// aunque se parezca, vuelve tal cual.
#[test]
fn eval_runs_trusted_script() {
    let (mut w, _) = page(None);
    assert_eq!(
        js(
            &mut w,
            r#"
            const p = trustedTypes.createPolicy('ev', { createScript: s => s, createHTML: s => s });
            const local = 40;
            const fake = { toString() { return '1 + 1'; } };
            [eval(p.createScript('local + 2')), (0, eval)(p.createScript('6 * 7')),
             eval(fake) === fake, typeof eval(p.createHTML('1 + 1')),
             new Function(p.createScript('return 5'))()].join('|')
            "#
        ),
        "42|42|true|object|5"
    );
    // Un documento en blanco de un marco comparte el runtime: sus valores tambien se ejecutan, desde
    // su ventana y desde la de la pagina.
    assert_eq!(
        js(
            &mut w,
            r#"
            const f = document.createElement('iframe');
            document.body.appendChild(f);
            const fw = f.contentWindow;
            const s = fw.trustedTypes.createPolicy('marco', { createScript: s => s }).createScript('3 * 4');
            [fw.eval(s), eval(s), fw.trustedTypes !== trustedTypes].join('|')
            "#
        ),
        "12|12|true"
    );
}

#[test]
fn csp_trusted_types_directive() {
    let (mut w, sh) = page(Some("trusted-types uno 'allow-duplicates' dos"));
    assert_eq!(
        js(
            &mut w,
            r#"
            const r = [];
            for (const n of ['uno', 'uno', 'dos', 'tres', 'x'.repeat(39) + 'yz', 'x'.repeat(37) + '\u{1F600}\u{1F600}']) {
                try { trustedTypes.createPolicy(n, {}); r.push(n); } catch (e) { r.push('no:' + (e instanceof TypeError)); }
            }
            r.join('|')
            "#
        ),
        "uno|uno|dos|no:true|no:true|no:true"
    );
    w.run_tasks(5);
    // Como Chrome: la muestra del aviso es el nombre de la politica negada, hasta 40 unidades
    // UTF-16 sin partir un par sustituto (37 + 2 caben; el segundo emoji ya no).
    assert_eq!(
        js(&mut w, "log.join('|')"),
        format!(
            "csp:trusted-types:trusted-types-policy:tres|csp:trusted-types:trusted-types-policy:{x39}y|csp:trusted-types:trusted-types-policy:{x37}\u{1F600}",
            x39 = "x".repeat(39),
            x37 = "x".repeat(37)
        )
    );
    assert!(errors(&sh).iter().any(|e| e.contains("trusted-types")), "{:?}", errors(&sh));

    let (mut w, _) = page(Some("trusted-types uno"));
    assert_eq!(
        js(
            &mut w,
            "const r = []; for (const n of ['uno', 'uno']) { try { trustedTypes.createPolicy(n, {}); r.push('si'); } catch (e) { r.push('no'); } } r.join('|')"
        ),
        "si|no"
    );
    let (mut w, _) = page(Some("trusted-types 'none'"));
    assert_eq!(js(&mut w, "try { trustedTypes.createPolicy('x', {}); 'si' } catch (e) { 'no' }"), "no");
}
