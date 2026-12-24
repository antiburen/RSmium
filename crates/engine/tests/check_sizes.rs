//! Lo que miden casillas, botones de opcion y deslizadores segun su contenedor. Los valores son
//! los de Chrome.
#![forbid(unsafe_code)]

mod common;
use common::*;

#[test]
fn native_checkboxes_and_ranges_keep_their_own_size_until_stretched() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>body { margin: 0; font: 16px Arial } .col { display: flex; flex-direction: column; width: 200px }
         .row { display: flex; height: 100px } .grid { display: grid; width: 200px; height: 50px } .an { appearance: none }</style>
         <body><input type=checkbox id=a><input type=radio id=r><input type=checkbox class=an id=n>
         <input type=checkbox id=ws style='width: auto'><input type=checkbox id=bs style='padding: 4px; border: 2px solid'>
         <input type=checkbox class=an id=bsn style='padding: 5px; border: 2px solid'><input type=checkbox id=mw style='min-width: 30px'>
         <div class=col><input type=checkbox id=fc><input type=range id=gc></div><div class=row><input type=checkbox id=fr></div>
         <div class=grid><input type=checkbox id=g></div><div style='width: 200px'><input type=checkbox id=pc style='width: 50%'></div>
         <input type=range id=gn class=an><div style='display: none'><input type=checkbox id=h><input type=range id=hg></div>
         <script>var size = id => { const r = document.getElementById(id).getBoundingClientRect(); return r.width + 'x' + r.height };
         var css = id => { const s = getComputedStyle(document.getElementById(id)); return s.width + ' ' + s.height };</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("['a', 'r', 'n', 'ws', 'bs', 'bsn', 'mw'].map(size).join()"), "13x13,13x13,0x0,13x13,13x13,14x14,30x13");
    assert_eq!(t.js("['fc', 'gc', 'fr', 'g', 'pc', 'gn'].map(size).join()"), "193x13,196x16,13x94,193x44,100x13,129x16");
    assert_eq!(t.js("css('a') + ',' + css('h') + ',' + css('hg')"), "13px 13px,auto auto,auto auto");
}
