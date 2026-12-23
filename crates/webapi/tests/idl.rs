//! La forma de WebIDL de interfaces escritas en JavaScript o con miembros puestos a mano.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::WindowOptions;

const SCRIPT: &str = r##"
(() => {
const r = [];
const fn = f => typeof f === 'function' ? f.name + '/' + f.length : String(f);
const d = (label, o, k) => { const p = Object.getOwnPropertyDescriptor(o, k); if (!p) return r.push(label + ' none');
  const flags = (p.enumerable ? 'E' : '-') + (p.configurable ? 'C' : '-') + ('value' in p ? (p.writable ? 'W' : '-') : '');
  r.push(label + ' ' + flags + ' ' + ('value' in p ? (typeof p.value === 'function' ? fn(p.value) : typeof p.value) : fn(p.get) + ' ' + fn(p.set))); };
d('animation.play', Animation.prototype, 'play');
d('animation.id', Animation.prototype, 'id');
d('matrix.a', DOMMatrix.prototype, 'a');
d('matrix.multiply', DOMMatrixReadOnly.prototype, 'multiply');
d('headers.entries', Headers.prototype, 'entries');
d('headers.iterator', Headers.prototype, Symbol.iterator);
d('svglist.iterator', SVGNumberList.prototype, Symbol.iterator);
d('svglist.length', SVGNumberList.prototype, 'length');
d('sheets.iterator', StyleSheetList.prototype, Symbol.iterator);
d('datatransfer.items.length', DataTransferItemList.prototype, 'length');
d('document.execCommand', Document.prototype, 'execCommand');
d('document.fullscreen', Document.prototype, 'fullscreen');
d('element.attachShadow', Element.prototype, 'attachShadow');
d('selection.getRangeAt', Selection.prototype, 'getRangeAt');
d('navigator.storage', Navigator.prototype, 'storage');
d('node.ELEMENT_NODE', Node, 'ELEMENT_NODE');
d('event.NONE', Event.prototype, 'NONE');
d('supportedEntryTypes', PerformanceObserver, 'supportedEntryTypes');
d('mse.worker', MediaSource, 'canConstructInDedicatedWorker');
d('fontface.prototype', FontFace, 'prototype');
r.push('ctor ' + [Event, CustomEvent, MouseEvent, Animation, DOMMatrix, URL, Request, File, MutationObserver, IDBVersionChangeEvent, VTTCue].map(fn).join(' '));
document.body.dispatchEvent(new Event('x'));
document.fullscreen = 1; document.fullscreenEnabled = 1;
r.push('lenient ' + document.fullscreen + ' ' + (document.fullscreenEnabled !== 1));
r.push('keys ' + [...new Headers([['a', '1']])].join() + ' ' + Object.keys(Animation.prototype).includes('play'));
return r.join('\n');
})()
"##;

// Lo esperado es la salida de Chrome 159 con el mismo script.
const EXPECTED: &str = r##"animation.play ECW play/0
animation.id EC get id/0 set id/1
matrix.a EC get a/0 set a/1
matrix.multiply ECW multiply/0
headers.entries ECW entries/0
headers.iterator -CW entries/0
svglist.iterator -CW values/0
svglist.length EC get length/0 undefined
sheets.iterator -CW values/0
datatransfer.items.length EC get length/0 undefined
document.execCommand ECW execCommand/1
document.fullscreen EC get fullscreen/0 set fullscreen/1
element.attachShadow ECW attachShadow/1
selection.getRangeAt ECW getRangeAt/1
navigator.storage EC get storage/0 undefined
node.ELEMENT_NODE E-- number
event.NONE E-- number
supportedEntryTypes EC get supportedEntryTypes/0 undefined
mse.worker EC get canConstructInDedicatedWorker/0 undefined
fontface.prototype --- object
ctor Event/1 CustomEvent/1 MouseEvent/1 Animation/0 DOMMatrix/0 URL/1 Request/1 File/2 MutationObserver/1 IDBVersionChangeEvent/1 VTTCue/3
lenient false true
keys a,1 true"##;

#[test]
fn members_have_the_web_idl_shape_like_chrome() {
    let (mut w, _) = window_with("<!DOCTYPE html><body>", WindowOptions::default());
    assert_eq!(js(&mut w, SCRIPT), EXPECTED);
}
