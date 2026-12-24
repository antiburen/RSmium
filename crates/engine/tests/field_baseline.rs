//! La linea base de un campo alto va con su texto, que esta centrado. Los valores son los de
//! Chrome.
#![forbid(unsafe_code)]

mod common;
use common::*;

#[test]
fn a_tall_field_puts_the_line_on_its_centred_text() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>body { margin: 0; font: 16px Arial } input, select { font: inherit; height: 60px } div { margin: 6px }</style>
         <body><div><span id=s1>antes</span> <input id=c1 value=x></div>
         <div><span id=s2>antes</span> <input id=c2 type=number value=1></div>
         <div><span id=s3>antes</span> <input id=c3></div>
         <div><span id=s4>antes</span> <select id=c4><option>x</option></select></div>
         <div style='display: flex; align-items: baseline'><span id=s5>antes</span> <input id=c5 value=x></div>
         <div><span id=s6>antes</span> <input id=c6 value=x style='height: auto'></div>
         <div><span id=s7>antes</span> <input id=c7 value=x style='height: 61px'></div>
         <div><span id=s8>antes</span> <select id=c8 style='height: 59px'><option>x</option></select></div>
         <script>var drop = n => document.getElementById('s' + n).offsetTop - document.getElementById('c' + n).offsetTop;</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("[1, 2, 3, 4, 5, 6, 7, 8].map(drop).join()"), "24,24,24,22,24,3,25,21");
}
