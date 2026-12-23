//! `moveBefore`, `getHTML`, `setHTMLUnsafe` y `parseHTMLUnsafe`.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::WindowOptions;

const PAGE_1: &str = r##"<!DOCTYPE html><body style="margin:0;font:20px/20px monospace"><div id=d>hello <b>world</b></div><div id=h></div><table id=t></table><template id=tp></template><p id=p>abc def, ghi. Jkl
mno</p><style id=st>.z{}</style>"##;
const PAGE_2: &str = r##"<!DOCTYPE html><div id=h></div><template id=tp><b>1</b></template>"##;
const SCRIPT_1: &str = r##"
(() => {
const r = [];
const log = (n, f) => { try { r.push(n + ' => ' + String(f())); } catch (e) { r.push(n + ' !! ' + e.name + ': ' + e.message); } };
const host = document.getElementById('h');
const sr = host.attachShadow({mode: 'open', serializable: true}); sr.innerHTML = '<i>in</i>';
const h2 = document.createElement('div'); const sr2 = h2.attachShadow({mode: 'closed'}); sr2.innerHTML = 'x';
log('getHTML body-none', () => host.getHTML());
log('getHTML serializable', () => host.getHTML({serializableShadowRoots: true}));
log('getHTML closed', () => h2.getHTML({serializableShadowRoots: true}));
log('getHTML explicit', () => h2.getHTML({shadowRoots: [sr2]}));
log('getHTML sr', () => sr.getHTML());
log('getHTML bad', () => host.getHTML({shadowRoots: [1]}));
log('getHTML arg', () => host.getHTML(5));
log('getHTML len', () => host.getHTML.length);
log('outer', () => host.innerHTML);
log('unsafe', () => { const d = document.createElement('div'); d.setHTMLUnsafe('<template shadowrootmode=open><b>s</b></template><span>l</span>'); return d.innerHTML + '|' + (d.shadowRoot && d.shadowRoot.innerHTML); });
log('unsafe-nested', () => { const d = document.createElement('div'); d.setHTMLUnsafe('<div><template shadowrootmode=open shadowrootserializable><b>s</b></template></div>'); return d.getHTML({serializableShadowRoots: true}); });
log('unsafe-sr', () => { sr.setHTMLUnsafe('<div><template shadowrootmode=closed>q</template>z</div>'); return sr.innerHTML; });
log('unsafe-tpl', () => { const t = document.getElementById('tp'); t.setHTMLUnsafe('<b>t</b>'); return t.content.childElementCount + ' ' + t.childElementCount; });
log('unsafe-table', () => { const t = document.getElementById('t'); t.setHTMLUnsafe('<tr><td>1'); return t.innerHTML; });
log('unsafe-script', () => { const d = document.createElement('div'); document.body.append(d); window.ran = 0; d.setHTMLUnsafe('<script>window.ran=1</script><img src=x onerror="">'); return window.ran + ' ' + d.innerHTML; });
log('unsafe-args', () => document.body.setHTMLUnsafe());
log('unsafe-len', () => Element.prototype.setHTMLUnsafe.length + ' ' + Document.parseHTMLUnsafe.length + ' ' + ShadowRoot.prototype.setHTMLUnsafe.length);
log('parse', () => { const d = Document.parseHTMLUnsafe('<!--c--><title>a</title><div><template shadowrootmode=open>s</template></div>'); return [d.constructor.name, d.URL, d.compatMode, d.title, !!d.body.firstChild.shadowRoot, d.defaultView, d.contentType, d.characterSet, d.head.childElementCount].join(); });
log('parse-quirks', () => Document.parseHTMLUnsafe('<p>x').compatMode);
log('parse-noargs', () => Document.parseHTMLUnsafe());
log('domparser-shadow', () => !!new DOMParser().parseFromString('<div><template shadowrootmode=open>s</template></div>', 'text/html').body.firstChild.shadowRoot);
log('innerHTML-shadow', () => { const d = document.createElement('div'); d.innerHTML = '<div><template shadowrootmode=open>s</template></div>'; return !!d.firstChild.shadowRoot; });
// moveBefore
const a = document.createElement('div'), b = document.createElement('div'); a.id='A'; b.id='B'; document.body.append(a, b);
const c = document.createElement('span'); a.append(c);
log('move', () => { const res = b.moveBefore(c, null); return res + ' ' + b.firstChild.nodeName + ' ' + a.childNodes.length; });
log('move-detached-parent', () => document.createElement('div').moveBefore(c, null));
log('move-detached-node', () => b.moveBefore(document.createElement('i'), null));
log('move-ref', () => b.moveBefore(c, document.createElement('u')));
log('move-ancestor', () => b.moveBefore(document.body, null));
log('move-args', () => b.moveBefore(c));
log('move-text', () => { const t = document.createTextNode('t'); a.append(t); b.moveBefore(t, c); return b.childNodes.length; });
log('move-doctype', () => document.body.moveBefore(document.doctype, null));
log('move-comment-doc', () => { const cm = document.createComment('z'); a.append(cm); document.moveBefore(cm, null); return document.lastChild.nodeName; });
log('move-element-doc', () => document.moveBefore(c, null));
log('move-frag', () => { const f = document.createDocumentFragment(); const x = document.createElement('i'); f.append(x); return f.moveBefore(x, null); });
log('move-otherdoc', () => b.moveBefore(new Document().createElement('x'), null));
log('move-len', () => Element.prototype.moveBefore.length);
class X extends HTMLElement { connectedCallback() { r.push('connected') } disconnectedCallback() { r.push('disconnected') } adoptedCallback(){} }
customElements.define('x-m', X); const xm = new X(); a.append(xm); r.length; log('ce-move', () => { b.moveBefore(xm, null); return 'ok'; });
class Y extends HTMLElement { connectedCallback() { r.push('connected Y') } disconnectedCallback() { r.push('disconnected Y') } connectedMoveCallback() { r.push('moved Y') } }
customElements.define('y-m', Y); const ym = new Y(); a.append(ym); log('ce-move2', () => { b.moveBefore(ym, null); return 'ok'; });
const mo = new MutationObserver(() => {}); mo.observe(document.body, {childList: true, subtree: true}); b.moveBefore(ym, b.firstChild); log('records', () => mo.takeRecords().map(m => m.type + ':' + m.removedNodes.length + ':' + m.addedNodes.length + ':' + m.target.id).join(';'));
const inp = document.createElement('input'); a.append(inp); inp.focus(); b.moveBefore(inp, null); log('focus-kept', () => document.activeElement === inp);
return r.join('\n');
})()
"##;
const SCRIPT_2: &str = r##"(() => {
const r=[];
const log=(n,f)=>{try{r.push(n+' => '+String(f()))}catch(e){r.push(n+' !! '+e.name+': '+e.message)}};
const h=document.createElement('div'); const s=h.attachShadow({mode:'open',serializable:true,clonable:true,delegatesFocus:true,slotAssignment:'manual'}); s.innerHTML='<p>a</p>';
log('flags',()=>h.getHTML({serializableShadowRoots:true}));
log('tpl',()=>document.getElementById('tp').getHTML());
log('void',()=>document.createElement('br').getHTML());
const br=document.createElement('input'); log('input',()=>br.getHTML({serializableShadowRoots:true}));
log('outerHTML',()=>h.outerHTML);
log('dp',()=>new DOMParser().parseFromString('<div><template shadowrootmode=open>s</template></div>','text/html').body.innerHTML);
log('ih',()=>{const d=document.createElement('div'); d.innerHTML='<div><template shadowrootmode=open>s</template></div>'; return d.innerHTML});
log('su-top-after',()=>{const d=document.createElement('div'); d.setHTMLUnsafe('<span><template shadowrootmode=bogus>s</template></span><section><template shadowrootmode=open>a</template><template shadowrootmode=open>b</template></section>'); return d.innerHTML+' | '+d.querySelector('section').shadowRoot.innerHTML});
log('su-shadow-script',()=>{window.ran=0; const d=document.createElement('div'); document.body.append(d); d.setHTMLUnsafe('<div><template shadowrootmode=open><script>window.ran=1<\/script></template></div>'); return window.ran});
log('su-tt',()=>{const d=document.createElement('div'); d.setHTMLUnsafe(null); return d.innerHTML});
log('su-undef',()=>{const d=document.createElement('div'); d.setHTMLUnsafe(undefined); return d.innerHTML});
log('pu-script',()=>{window.ran=0; const d=Document.parseHTMLUnsafe('<script>window.ran=1<\/script><p>x</p>'); document.body.append(document.adoptNode(d.querySelector('script'))); return window.ran});
log('pu-proto',()=>Object.getOwnPropertyNames(Document).includes('parseHTMLUnsafe'));
log('pu-this',()=>Document.parseHTMLUnsafe.call(null,'a').body.textContent);
log('su-outer',()=>Object.getOwnPropertyNames(Element.prototype).includes('setHTMLUnsafe'));
return r.join('\n');
})()"##;

fn run(page: &str, script: &str) -> String {
    let (mut w, _) = window_with(page, WindowOptions::default());
    js(&mut w, script)
}

// Lo esperado es la salida de Chrome 159 con los mismos scripts; solo cambia que los errores del
// DOM no llevan el prefijo "Failed to execute ...", como en el resto de la insercion de nodos.
const EXPECTED_1: &str = r##"getHTML body-none => 
getHTML serializable => <template shadowrootmode="open" shadowrootserializable=""><i>in</i></template>
getHTML closed => 
getHTML explicit => <template shadowrootmode="closed">x</template>
getHTML sr => <i>in</i>
getHTML bad !! TypeError: Failed to execute 'getHTML' on 'Element': Failed to read the 'shadowRoots' property from 'GetHTMLOptions': Failed to convert value to 'ShadowRoot'.
getHTML arg !! TypeError: Failed to execute 'getHTML' on 'Element': The provided value is not of type 'GetHTMLOptions'.
getHTML len => 0
outer => 
unsafe => <template shadowrootmode="open"><b>s</b></template><span>l</span>|null
unsafe-nested => <div><template shadowrootmode="open" shadowrootserializable=""><b>s</b></template></div>
unsafe-sr => <div>z</div>
unsafe-tpl => 1 0
unsafe-table => <tbody><tr><td>1</td></tr></tbody>
unsafe-script => 0 <script>window.ran=1</script><img src="x" onerror="">
unsafe-args !! TypeError: Failed to execute 'setHTMLUnsafe' on 'Element': 1 argument required, but only 0 present.
unsafe-len => 1 1 1
parse => HTMLDocument,about:blank,BackCompat,a,true,,text/html,UTF-8,1
parse-quirks => BackCompat
parse-noargs !! TypeError: Failed to execute 'parseHTMLUnsafe' on 'Document': 1 argument required, but only 0 present.
domparser-shadow => false
innerHTML-shadow => false
move => undefined SPAN 0
move-detached-parent !! HierarchyRequestError: State-preserving atomic move cannot be performed on nodes participating in an invalid hierarchy.
move-detached-node !! HierarchyRequestError: State-preserving atomic move cannot be performed on nodes participating in an invalid hierarchy.
move-ref !! NotFoundError: The node before which the new node is to be inserted is not a child of this node.
move-ancestor !! HierarchyRequestError: The new child element contains the parent.
move-args !! TypeError: Failed to execute 'moveBefore' on 'Element': 2 arguments required, but only 1 present.
move-text => 2
move-doctype !! HierarchyRequestError: State-preserving atomic move cannot be performed on nodes participating in an invalid hierarchy.
move-comment-doc => #comment
move-element-doc !! HierarchyRequestError: Only one element on document allowed.
move-frag => undefined
move-otherdoc !! HierarchyRequestError: State-preserving atomic move cannot be performed on nodes participating in an invalid hierarchy.
move-len => 2
connected
disconnected
connected
ce-move => ok
connected Y
moved Y
ce-move2 => ok
moved Y
records => childList:1:0:B;childList:0:1:B
focus-kept => true"##;
const EXPECTED_2: &str = r##"flags => <template shadowrootmode="open" shadowrootdelegatesfocus="" shadowrootserializable="" shadowrootslotassignment="manual" shadowrootclonable=""><p>a</p></template>
tpl => <b>1</b>
void => 
input => 
outerHTML => <div></div>
dp => <div><template shadowrootmode="open">s</template></div>
ih => <div><template shadowrootmode="open">s</template></div>
su-top-after => <span><template shadowrootmode="bogus">s</template></span><section><template shadowrootmode="open">b</template></section> | a
su-shadow-script => 0
su-tt => null
su-undef => undefined
pu-script => 0
pu-proto => true
pu-this => a
su-outer => true"##;

#[test]
fn get_html_set_html_unsafe_and_move_before_like_chrome() {
    assert_eq!(run(PAGE_1, SCRIPT_1), EXPECTED_1);
}

#[test]
fn shadow_templates_like_chrome() {
    assert_eq!(run(PAGE_2, SCRIPT_2), EXPECTED_2);
}
