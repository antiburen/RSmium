//! Los valores resueltos que dependen de la caja: `transform`, `width`, `height`, `min-width` y
//! `min-height`, y los tamanos de `ResizeObserver`. Los valores esperados son los de Chrome.
#![forbid(unsafe_code)]

mod common;
use common::*;

fn page() -> Test {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>body { margin: 0; font: 16px Arial } .box { width: 100px; height: 40px }
         .flex { display: flex; width: 300px } .grid { display: grid }
         #double { transform: scale(2) } #turn { transform: rotate(90deg) } #deep { transform: translate3d(1px, 2px, 3px) }
         #half { transform: translate(50%, 100%); border: 5px solid; padding: 3px }
         #apart { translate: 5px; rotate: 10deg; scale: 2 }
         @keyframes k { from { transform: translateX(0) } to { transform: translateX(100px) rotate(90deg) } }
         #moving { animation: k 10s linear -5s paused }
         #gone { display: none; transform: scale(2) }</style>
         <body><div id=double class=box></div><div id=turn class=box></div><div id=deep class=box></div><div id=half class=box></div>
         <div id=apart class=box></div><div id=moving class=box></div><div id=gone></div><div id=plain style='min-width: 5px'>p</div>
         <div class=flex><div id=item>v</div><div style='display: contents'><div id=nested>n</div></div><div id=out style='position: absolute'>o</div></div>
         <div class=grid><div id=cell>c</div></div>
         <script>var $ = id => document.getElementById(id);
         var cs = (id, ...names) => { const s = getComputedStyle($(id)); return names.map(n => s.getPropertyValue(n)).join('|') };</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    t
}

#[test]
fn transform_is_the_matrix_of_the_box() {
    let mut t = page();
    assert_eq!(t.js("cs('double', 'transform')"), "matrix(2, 0, 0, 2, 0, 0)");
    assert_eq!(t.js("cs('turn', 'transform')"), "matrix(0, 1, -1, 0, 0, 0)");
    assert_eq!(t.js("cs('deep', 'transform')"), "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 1, 2, 3, 1)");
    // Los porcentajes son de la caja de borde.
    assert_eq!(t.js("cs('half', 'transform')"), "matrix(1, 0, 0, 1, 58, 56)");
    assert_eq!(t.js("cs('apart', 'transform', 'translate', 'rotate', 'scale')"), "none|5px|10deg|2");
    assert_eq!(t.js("cs('moving', 'transform')"), "matrix(0.707107, 0.707107, -0.707107, 0.707107, 50, 0)");
    assert_eq!(t.js("cs('plain', 'transform') + ' ' + cs('gone', 'transform')"), "none none");
}

#[test]
fn sizes_leave_transforms_out() {
    let mut t = page();
    assert_eq!(t.js("cs('double', 'width', 'height') + ' ' + cs('turn', 'width', 'height')"), "100px|40px 100px|40px");
    assert_eq!(t.js("const r = $('double').getBoundingClientRect(); r.width + 'x' + r.height"), "200x80");
    t.js("new ResizeObserver(es => { const e = es[0]; console.log([e.contentRect.width, e.borderBoxSize[0].inlineSize, e.contentBoxSize[0].blockSize, e.devicePixelContentBoxSize[0].inlineSize].join()) }).observe($('double'))");
    t.tick(50);
    assert_eq!(t.logs(), ["100,100,40,100"]);
}

#[test]
fn min_size_auto_stays_auto_only_in_flex_and_grid_items() {
    let mut t = page();
    assert_eq!(t.js("cs('plain', 'min-width', 'min-height')"), "5px|0px");
    assert_eq!(t.js("cs('item', 'min-width', 'min-height') + ' ' + cs('nested', 'min-width') + ' ' + cs('cell', 'min-height')"), "auto|auto auto auto");
    assert_eq!(t.js("cs('out', 'min-width') + ' ' + cs('gone', 'min-width')"), "0px 0px");
    // Con `aspect-ratio` sigue siendo `auto`, mientras haya caja.
    assert_eq!(t.js("$('plain').style.cssText = 'aspect-ratio: 1'; cs('plain', 'min-width', 'min-height')"), "auto|auto");
    assert_eq!(t.js("$('gone').style.aspectRatio = '2'; cs('gone', 'min-width')"), "0px");
}

#[test]
fn commit_styles_writes_the_computed_transform_not_the_matrix() {
    let mut t = page();
    assert_eq!(
        t.js("const a = $('plain').animate([{ transform: 'translateX(10px)' }, { transform: 'translateX(30px)' }], { duration: 1000, fill: 'both' }); a.pause(); a.currentTime = 500; a.commitStyles(); $('plain').style.transform"),
        "translate(20px, 0px)"
    );
}

/// `content` computado: `attr()` sustituido (tambien su reserva) y los textos seguidos unidos.
#[test]
fn computed_content_has_its_attributes_substituted() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>#a::before { content: attr(data-x) ' b ' attr(title) } #b::before { content: attr(missing) }
         #c::before { content: attr(data-x, 'fb') attr(nope, 'fb2') }
         #d::before { content: 'a' counter(c) 'b' open-quote attr(title) } #e { content: attr(title) } li::marker { content: attr(title) }</style>
         <body><p id=a data-x='q\"x' title=T>a</p><p id=b>b</p><p id=c data-x=1>c</p><p id=d title=T>d</p><p id=e title=E>e</p><ul><li id=h title=H>h</li></ul>
         <script>var cs = (id, pseudo) => getComputedStyle(document.getElementById(id), pseudo).content;</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("cs('a', '::before')"), "\"q\\\"x b T\"");
    assert_eq!(t.js("cs('b', '::before') + cs('c', '::before')"), "\"\"\"1fb2\"");
    assert_eq!(t.js("cs('d', '::before')"), "\"a\" counter(c) \"b\" open-quote \"T\"");
    assert_eq!(t.js("cs('e') + cs('h', '::marker')"), "\"E\"\"H\"");
    assert_eq!(t.js("document.getElementById('a').title = 'U'; cs('a', '::before')"), "\"q\\\"x b U\"");
    // La regla se sigue escribiendo como se declaro.
    assert_eq!(t.js("document.styleSheets[0].cssRules[2].style.content"), "attr(data-x, \"fb\") attr(nope, \"fb2\")");
}

/// Una curva que se sale de [0, 1] prolonga el tramo del extremo. Como Chrome.
#[test]
fn an_easing_that_overshoots_extrapolates_the_keyframes_at_that_end() {
    let mut t = page();
    t.js("var at = (frames, easing, property) => { const a = $('deep').animate(frames, { duration: 1000, fill: 'both', easing });
          a.pause(); a.currentTime = 500; const v = cs('deep', property); a.cancel(); return v };
          var before = 'cubic-bezier(0, -1.5, 1, -1.5)', after = 'cubic-bezier(0, 1.8333333, 1, 1.8333333)';");
    let two = "[{ marginLeft: '20px' }, { marginLeft: '30px' }]";
    let three = "[{ marginLeft: '0px' }, { marginLeft: '10px' }, { marginLeft: '30px' }]";
    assert_eq!(t.js(&format!("at({two}, before, 'margin-left') + at({two}, after, 'margin-left')")), "10px35px");
    assert_eq!(t.js(&format!("at({three}, before, 'margin-left') + at({three}, after, 'margin-left')")), "-20px50px");
    // La curva de un tramo tambien sigue por su tangente; la altura de linea no baja de cero.
    let eased = "[{ marginLeft: '20px', easing: 'ease' }, { marginLeft: '30px' }]";
    assert_eq!(t.js(&format!("at({eased}, before, 'margin-left')")), "16px");
    for (property, from, to) in [("line-height", "4px", "14px"), ("width", "4px", "14px"), ("padding-left", "4px", "14px"), ("font-size", "4px", "14px")] {
        let name = property.split('-').enumerate().map(|(i, w)| if i == 0 { w.into() } else { w[..1].to_uppercase() + &w[1..] }).collect::<String>();
        assert_eq!(t.js(&format!("at([{{ {name}: '{from}' }}, {{ {name}: '{to}' }}], before, '{property}')")), "0px", "{property}");
    }
    // Las proporciones se quedan en [0, 1], y lo que salta de golpe lo sigue haciendo a la mitad.
    assert_eq!(t.js("at([{ opacity: 0.2 }, { opacity: 0.8 }], before, 'opacity') + ' ' + at([{ opacity: 0.2 }, { opacity: 0.8 }], after, 'opacity')"), "0 1");
    assert_eq!(t.js("at([{ float: 'left' }, { float: 'right' }], before, 'float') + at([{ float: 'left' }, { float: 'right' }], after, 'float')"), "leftright");
}
