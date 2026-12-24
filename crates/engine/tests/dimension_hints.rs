//! Los atributos de tamano y margen de HTML: que valores valen y en que elementos. Como Chrome.
#![forbid(unsafe_code)]

mod common;
use common::*;

#[test]
fn a_dimension_starts_with_a_digit_and_margins_belong_to_images() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body><div id=box></div>
         <script>var cs = (html, ...names) => { document.getElementById('box').innerHTML = html;
         const s = getComputedStyle(document.getElementById('box').querySelector('[id=x]')); return names.map(n => s.getPropertyValue(n)).join('|') };</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("cs('<div style=display:none><img id=x width=200.%></div>', 'width')"), "200%");
    assert_eq!(t.js("cs('<div style=display:none><img id=x width=.5 height=+20></div>', 'width', 'height')"), "auto|auto");
    assert_eq!(t.js("cs('<img id=x hspace=7 vspace=+9>', 'margin-left', 'margin-top')"), "7px|0px");
    assert_eq!(
        t.js("cs('<iframe id=x hspace=7></iframe>', 'margin-left') + cs('<input id=x hspace=7 border=5 width=90>', 'margin-left', 'border-left-width')"),
        "0px0px|2px"
    );
    assert_eq!(t.js("cs('<input type=image id=x hspace=7 border=5>', 'margin-left', 'border-left-width')"), "7px|5px");
    assert_eq!(t.js("cs('<div style=display:none><table><tr id=x height=0></table></div>', 'height')"), "0px");
}

#[test]
fn display_contents_computes_to_none_where_there_is_no_box_to_drop() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><style>.c { display: contents }</style><body><div id=box></div>
         <script>var display = tags => tags.split(' ').map(tag => { const e = document.createElement(tag); e.className = 'c';
         document.getElementById('box').append(e); const d = getComputedStyle(e).display; e.remove(); return d }).join(' ');</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("display('input select textarea img canvas br wbr meter progress iframe video audio embed object')"), ["none"; 14].join(" "));
    assert_eq!(t.js("display('div button fieldset legend details summary option')"), ["contents"; 7].join(" "));
}

#[test]
fn a_form_between_the_rows_of_a_table_is_not_shown() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body><script>var display = parent => { const p = document.createElement(parent), f = document.createElement('form');
         f.style.cssText = 'display: block !important'; p.append(f); document.body.append(p); const d = getComputedStyle(f).display; p.remove(); return d };</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("['table', 'thead', 'tbody', 'tfoot', 'tr', 'td', 'caption', 'div'].map(display).join()"), "none,none,none,none,none,block,block,block");
}

#[test]
fn width_and_height_give_the_aspect_ratio_even_with_zero_or_decimals() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body><script>var ratio = (tag, w, h) => { const e = document.createElement(tag); if (tag == 'input') e.type = 'image';
         e.setAttribute('width', w); e.setAttribute('height', h); document.body.append(e); const r = getComputedStyle(e).aspectRatio; e.remove(); return r };
         var all = (w, h) => ['img', 'input', 'video', 'canvas', 'iframe'].map(tag => ratio(tag, w, h)).join();</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("all('0', '1')"), "auto 0 / 1,auto 0 / 1,auto 0 / 1,auto 0 / 1,auto");
    assert_eq!(t.js("all('0.5', '1.5')"), "auto 0.5 / 1.5,auto 0.5 / 1.5,auto 0.5 / 1.5,auto 0 / 1,auto");
    assert_eq!(t.js("all('50%', '20')"), "auto,auto,auto,auto 50 / 20,auto");
}

#[test]
fn an_img_takes_width_and_height_from_its_picture_source() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body><div id=box></div>
         <script>var box = document.getElementById('box'); var img = () => box.querySelector('img');
         var size = () => { const s = getComputedStyle(img()); return [s.width, s.height, s.aspectRatio].join(' ') };
         var put = html => { box.innerHTML = '<picture>' + html + '</picture>'; return size() };</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("put('<source srcset=a.png width=100 height=50><img width=1 height=2>')"), "100px 50px auto 100 / 50");
    assert_eq!(t.js("put('<source srcset=a.png><img width=1 height=2>')"), "1px 2px auto 1 / 2");
    assert_eq!(t.js("put('<source width=100 height=50><img width=1 height=2>')"), "1px 2px auto 1 / 2");
    let two = "put('<source srcset=a.png media=\"(max-width:1px)\" width=100><source srcset=b.png width=7 height=7><img>')";
    assert_eq!(t.js(two), "7px 7px auto 7 / 7");
    // Cambiar, quitar o poner el `<source>` se ve en el mismo script.
    t.js("put('<source srcset=a.png width=10 height=20><img width=1 height=2>')");
    assert_eq!(t.js("box.querySelector('source').setAttribute('width', '30'); size()"), "30px 20px auto 30 / 20");
    assert_eq!(t.js("var s = box.querySelector('source'); s.remove(); size()"), "1px 2px auto 1 / 2");
    assert_eq!(t.js("img().before(s); size()"), "30px 20px auto 30 / 20");
}

#[test]
fn an_iframe_keeps_its_border_only_with_a_frameborder_other_than_zero() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body><script>var border = v => { const f = document.createElement('iframe'); f.setAttribute('frameborder', v);
         document.body.append(f); const s = getComputedStyle(f); const r = s.borderTopWidth + ' ' + s.borderTopStyle; f.remove(); return r };</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    assert_eq!(t.js("['', '0', '-0', 'no', 'yes', ' 0', '0x', 'none'].map(border).join()"), ["0px inset"; 8].join(","));
    assert_eq!(t.js("['1', '+1', '2'].map(border).join()"), ["2px inset"; 3].join(","));
}

#[test]
fn the_background_attribute_reaches_the_parts_of_a_table_as_an_absolute_url() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><table background=a.png><caption background=c.png></caption><col background=col.png><thead background=th.png>
         <tr background=tr.png><td background=td.png></td></tr></thead><tbody background=' '></tbody></table>
         <script>var image = s => getComputedStyle(document.querySelector(s)).backgroundImage;</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    let url = |name: &str| format!("url(\"https://example.test/dir/{name}\")");
    for (part, name) in [("table", "a.png"), ("col", "col.png"), ("thead", "th.png"), ("tr", "tr.png"), ("td", "td.png")] {
        assert_eq!(t.js(&format!("image('{part}')")), url(name), "{part}");
    }
    assert_eq!(t.js("image('caption') + image('tbody')"), "nonenone");
}

#[test]
fn a_new_viewport_picks_the_source_again_and_its_dimensions_with_it() {
    let mut t = Test::scripted();
    for name in ["narrow", "wide"] {
        let body = "<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'/>";
        t.resource(&format!("https://example.test/dir/{name}.svg"), "image/svg+xml", body);
    }
    // Sin ninguna regla `@media` ni unidades de ventana: nada mas depende del ancho.
    t.load(
        "<!DOCTYPE html><body><div id=box></div><div id=host></div><script>
         var picture = '<picture><source media=\"(max-width: 500px)\" srcset=narrow.svg width=100 height=50>'
           + '<source media=\"(min-width: 501px)\" srcset=wide.svg width=200 height=80><img></picture>';
         box.innerHTML = picture;
         host.attachShadow({ mode: 'open' }).innerHTML = picture;
         var state = () => [box, host.shadowRoot].map(root => {
           const img = root.querySelector('img'), style = getComputedStyle(img), r = img.getBoundingClientRect();
           return [style.width, style.height, r.width, r.height, img.currentSrc.split('/').pop()].join(' ');
         }).join(' | ');</script>",
    );
    assert!(t.errors().is_empty(), "{:?}", t.errors());
    let both = |one: &str| format!("{one} | {one}");
    assert_eq!(t.js("state()"), both("200px 80px 200 80 wide.svg"));
    t.page.resize(&mut t.host, 400, 600, 1.0);
    t.settle();
    assert_eq!(t.js("state()"), both("100px 50px 100 50 narrow.svg"));
    t.page.resize(&mut t.host, 800, 600, 1.0);
    t.settle();
    assert_eq!(t.js("state()"), both("200px 80px 200 80 wide.svg"));
}
