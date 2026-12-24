//! Lo que un script cambia en un formulario se ve en el CSS en la siguiente consulta, sin esperar
//! a que acabe, con caja y sin ella. Los valores esperados son los de Chrome.
#![forbid(unsafe_code)]

mod common;
use common::*;

/// Carga dos formularios iguales, uno a la vista y otro en `display: none`, y da `st`: una letra
/// por cada pseudoclase que aplica a un elemento (ver las reglas).
fn page() -> Test {
    let mut t = Test::scripted();
    let group = |id: &str| {
        format!(
            "<div id={id}><form><fieldset><input type=checkbox class=c><b>b</b><input class=t required value=v><input class=p placeholder=h>
             <input type=number class=n min=1 max=5 value=3><input class=pt pattern='a+' value=aaa>
             <select><option class=o1 value=1>1</option><option class=o2 value=2>2</option></select>
             <input type=radio class=r1 name={id} required><input type=radio class=r2 name={id}></fieldset></form></div>"
        )
    };
    t.load(&format!(
        "<!DOCTYPE html><style>:checked {{ order: 1 }} [type=checkbox]:indeterminate {{ z-index: 2 }} :invalid {{ flex-basis: 3px }}
         :placeholder-shown {{ column-count: 4 }} :out-of-range {{ column-width: 5px }} :disabled {{ resize: both }} :required {{ flex-grow: 7 }}
         .t:read-only {{ flex-shrink: 8 }} b {{ display: inline-block }} .c:checked + b {{ width: 37px }} #h {{ display: none }}</style>
         <body>{}{}<script>
         var q = (g, s) => document.querySelector('#' + g + ' ' + s);
         var st = (g, s) => {{ const c = getComputedStyle(q(g, s)); return (c.order == 1 ? 'c' : '') + (c.zIndex == 2 ? 'i' : '') +
             (c.flexBasis == '3px' ? 'x' : '') + (c.columnCount == 4 ? 'p' : '') + (c.columnWidth == '5px' ? 'o' : '') + (c.resize == 'both' ? 'd' : '') +
             (c.flexGrow == 7 ? 'r' : '') + (c.flexShrink == 8 ? 'l' : '') }};
         var all = g => ['.c', '.t', '.p', '.n', '.pt', '.o1', '.o2', '.r1', '.r2', 'fieldset', 'form'].map(s => st(g, s)).join();</script>",
        group("v"),
        group("h"),
    ));
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    t
}

#[test]
fn state_set_by_a_script_is_seen_at_once() {
    let mut t = page();
    // Cada paso: lo que se escribe y, justo despues en el mismo guion, lo que cambia.
    let steps: [(&str, &str, &str); 26] = [
        ("0", "c,t,p,n,pt,o1,o2,r1,r2,fieldset,form", ",r,p,,,c,,xr,x,x,x"),
        ("q(g,'.c').checked = true", "c", "c"),
        ("q(g,'.c').indeterminate = true", "c", "ci"),
        ("q(g,'.c').click()", "c", ""),
        ("q(g,'.c').setCustomValidity('no')", "c", "x"),
        ("q(g,'.r2').checked = true", "r1,r2,fieldset", "r,c,x"),
        ("q(g,'.c').setCustomValidity('')", "c,fieldset,form", ",,"),
        ("q(g,'.r1').checked = true", "r1,r2", "cr,"),
        ("q(g,'.t').value = ''", "t,fieldset,form", "xr,x,x"),
        ("q(g,'.t').required = false", "t,fieldset,form", ",,"),
        ("q(g,'.t').required = true", "t,form", "xr,x"),
        ("q(g,'.t').disabled = true", "t,fieldset,form", "drl,,"),
        ("q(g,'.t').disabled = false; q(g,'.t').readOnly = true", "t,form", "rl,"),
        ("q(g,'.t').readOnly = false", "t,form", "xr,x"),
        ("q(g,'.t').value = 'z'; q(g,'.p').value = 'q'", "t,p,form", "r,,"),
        ("q(g,'.p').value = ''; q(g,'.n').value = '9'", "p,n,form", "p,xo,x"),
        ("q(g,'.n').max = '10'", "n,form", ","),
        ("q(g,'.n').min = '10'", "n,form", "xo,x"),
        ("q(g,'.n').min = '1'; q(g,'.pt').value = 'b'", "n,pt,form", ",x,x"),
        ("q(g,'.pt').pattern = 'b+'", "pt,form", ","),
        ("q(g,'.pt').pattern = 'a+'; q(g,'.o2').selected = true", "pt,o1,o2", "x,,c"),
        ("q(g,'select').selectedIndex = 0", "o1,o2", "c,"),
        ("q(g,'select').value = '2'", "o1,o2", ",c"),
        ("q(g,'fieldset').disabled = true", "t,fieldset,form", "drl,d,"),
        ("q(g,'fieldset').disabled = false; q(g,'.c').checked = true", "c,t,form", "c,r,x"),
        ("q(g,'form').reset()", "c,t,p,n,pt,o1,o2,r1,r2,fieldset,form", ",r,p,,,c,,xr,x,x,x"),
    ];
    for g in ["v", "h"] {
        for (write, read, want) in steps {
            let names: Vec<String> = read.split(',').map(|n| if n.ends_with("set") || n == "form" { n.into() } else { format!(".{n}") }).collect();
            let got = t.js(&format!("(() => {{ const g = '{g}'; {write}; return {names:?}.map(s => st(g, s)).join() }})()"));
            assert_eq!(got, want, "{g}: {write}");
            // Y al acabar el guion sigue igual.
            assert_eq!(t.js(&format!("{names:?}.map(s => st('{g}', s)).join()")), want, "{g}, despues: {write}");
        }
    }
    assert!(t.errors().is_empty(), "{:?}", t.errors());
}

#[test]
fn a_read_of_the_layout_sees_the_new_state_too() {
    let mut t = page();
    assert_eq!(t.js("const c = q('v', '.c'), b = q('v', 'b'); const a = b.offsetWidth; c.checked = true; const on = b.offsetWidth; c.checked = false; [on, b.offsetWidth === a].join()"), "37,true");
    // Muchas escrituras seguidas cuentan como la ultima.
    assert_eq!(t.js("for (let i = 0; i < 101; i++) c.checked = !c.checked; b.offsetWidth"), "37");
}
