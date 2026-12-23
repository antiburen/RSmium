//! XPath. Las paginas y lo esperado salen de Chrome 159 con el mismo script.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::WindowOptions;

fn run(page: &str, script: &str) -> String {
    let (mut w, _) = window_with(page, WindowOptions::default());
    js(&mut w, script)
}

const PAGE_1: &str = r##"<!DOCTYPE html><html lang="en-US"><head><title>T</title></head><body><div id="a" class="x" data-Foo="1">uno<span>dos</span><!--c--></div><DIV id="b">3</DIV><svg viewBox="0 0 1 1"><rect width="1"/></svg><p xml:lang="fr">p</p></body></html>"##;
const PAGE_2: &str = r##"<!DOCTYPE html><body><p id=p a="1" b="2">x<!--c--></p><svg xmlns:xlink="http://www.w3.org/1999/xlink"><a xlink:href="#x"/></svg>"##;
const SCRIPT_1: &str = r##"
(() => {
const r = [];
const show = n => !n ? 'null' : n.nodeType === 2 ? '@' + n.name : n.nodeType === 3 ? '"' + n.data + '"' : n.nodeName + (n.id ? '#' + n.id : '');
function q(e, ctx, res) {
  try {
    const x = document.evaluate(e, ctx || document, res || null, 0, null);
    if (x.resultType === 1) return r.push(e + ' => n ' + x.numberValue);
    if (x.resultType === 2) return r.push(e + ' => s ' + JSON.stringify(x.stringValue));
    if (x.resultType === 3) return r.push(e + ' => b ' + x.booleanValue);
    const out = []; let n; while ((n = x.iterateNext())) out.push(show(n));
    r.push(e + ' => ' + x.resultType + ' [' + out.join(' ') + ']');
  } catch (err) { r.push(e + ' !! ' + err.name + ': ' + err.message); }
}
['//div','//DIV','//Div','/html/body/div','/HTML/BODY/DIV','//svg','//rect','//SVG','//*[local-name()="svg"]','//svg/@viewBox','//svg/@viewbox','//div/@data-foo','//div/@data-Foo','//div/@DATA-FOO','//div/@ID',
 'name(//DIV)','local-name(//*[local-name()="svg"])','namespace-uri(//div)','namespace-uri(//*[local-name()="svg"])','//div/namespace::*','//div/text()|//div/@id|//span|//div/comment()','//span/ancestor::*','//span/ancestor::*[1]','(//span/ancestor::*)[1]','//span/preceding::*','//p/preceding-sibling::*[2]','//div[2]','//div[last()]','string(/)','number("  12.5 ")','number("1e3")','number("+1")','number(".5")','number("-.5")','1 div 0','-1 div 0','0 div 0','5 mod -2','-5 mod 2','round(-2.5)','round(2.5)','string(1 div 3)','string(100000000000000000000)','string(0.000001)','string(-0)','string(123456.789)','substring("12345", 1.5, 2.6)','substring("12345", 0, 3)','substring("12345", -42, 1 div 0)','substring("12345", -1 div 0, 1 div 0)','translate("--aaa--","abc-","ABC")','normalize-space("  a \t b  ")','string-length("é𝄞")','lang("en")','boolean(//p[lang("fr")])','count(id("a b"))','//div[@class="x"]/span','$x','foo()','//x:div','//xml:lang','//p/@xml:lang','//p/@lang','true() = "x"','1 = "1.0"','//div = "3"','//div != "3"','"a" < "b"','3 > 2 > 1','- - 1','1|2','count(//node())','..','self::node()','@id','*','//*[@id="b"]/.','ancestor-or-self::div','processing-instruction()','string(//div)','sum(//div[2])','floor(-1.5)','ceiling(-1.5)','substring-before("1999/04/01","/")','substring-after("1999/04/01","/")','starts-with("abc","")','contains("abc","")','position()','last()','count(1)','//div[position()=2]','//div[0]','//div[1.5]','(//div)[2]','div//span','//span/..','//head/following::*[1]','//div/attribute::*','//div/descendant-or-self::node()[2]','/','//','a[','1 +','foo:*','*:div','id("a")/span','string(//@id)','local-name(/)','name(//@class)','//div[span]','//div[not(span)]','4*5-2 div 2','2 mod 2 or 1 and 0','3 = 3 and 1','//*[name()="DIV"]','//*[name()="div"]','string(.5 + .25)','string(1.5*1000000000000000000000)','string(-1.23456789012345678)','concat("a","b",1,true())','concat("a")','string(true())','number(true())','number(//span)'].forEach(e => q(e, e.startsWith('..') || e === '*' || e === '@id' || e === 'self::node()' || e === 'ancestor-or-self::div' ? document.getElementById('a') : document));
r.push(String(document.createNSResolver(document.body) === document.body));
const res = document.createExpression('//span');
r.push(Object.prototype.toString.call(res) + ' ' + Object.prototype.toString.call(new XPathEvaluator()));
const s = document.evaluate('//div', document, null, 7, null);
r.push(s.snapshotLength + ' ' + s.snapshotItem(5) + ' ' + s.invalidIteratorState);
try { s.iterateNext(); } catch (e) { r.push(e.name + ': ' + e.message); }
try { s.numberValue; } catch (e) { r.push(e.name + ': ' + e.message); }
try { document.evaluate('1', document, null, 4, null); } catch (e) { r.push(e.name + ': ' + e.message); }
try { document.evaluate('1', document.doctype, null, 0, null); } catch (e) { r.push(e.name + ': ' + e.message); }
try { document.evaluate('1', document, null, 17, null); } catch (e) { r.push(e.name + ': ' + e.message); }
try { document.evaluate('//a:b', document, p => null, 0, null); } catch (e) { r.push(e.name + ': ' + e.message); }
const it = document.evaluate('//div', document, null, 5, null); it.iterateNext(); document.body.setAttribute('q','1');
r.push('attr-mutation ' + it.invalidIteratorState); try { it.iterateNext(); r.push('ok') } catch (e) { r.push(e.name + ': ' + e.message); }
const o = document.evaluate('//div', document, null, 8, null); r.push(show(o.singleNodeValue));
const reuse = document.evaluate('count(//div)', document, null, 2, null); r.push(reuse.stringValue + ' ' + reuse.resultType);
r.push(String(document.evaluate('//div', document, null, 1, null).numberValue));
r.push(String(document.evaluate('//div', document, null, 3, null).booleanValue));
const same = document.evaluate('1+1', document); r.push(String(document.evaluate('1+2', document, null, 0, same) === same) + same.numberValue);
r.push([XPathResult.ANY_TYPE, XPathResult.FIRST_ORDERED_NODE_TYPE, XPathResult.prototype.NUMBER_TYPE].join());
return r.join('\n');
})()
"##;
const SCRIPT_2: &str = r##"
(() => {
const r = [];
const e = (x, ctx, res) => { try { const v = document.evaluate(x, ctx || document, res || null, 0, null); r.push(x + ' => ' + (v.resultType === 1 ? v.numberValue : v.resultType === 2 ? JSON.stringify(v.stringValue) : v.resultType === 3 ? v.booleanValue : (() => { let o = [], n; while ((n = v.iterateNext())) o.push(n.nodeName); return '[' + o + ']'; })())); } catch (err) { r.push(x + ' !! ' + err.name + ': ' + err.message); } };
for (const n of ['1000000','999999','1234567','999999.5','0.0000001','0.00000123456789','100','1.5','100.25','-1000000','12345678901','0.1','1000000.5','123456.5','-0.5','99999999999']) e('string(' + n + ')');
e('string(1 div 0)'); e('string(0 div 0)'); e('number("Infinity")'); e('number(" -12 ")'); e('number("12a")'); e('number("")'); e('"12" + 3'); e('boolean("false")'); e('boolean(0 div 0)');
const svgns = p => p === 's' ? 'http://www.w3.org/2000/svg' : p === 'x' ? 'http://www.w3.org/1999/xlink' : null;
e('//s:svg', null, svgns); e('//s:a/@x:href', null, svgns); e('//s:*', null, svgns); e('//s:a/@x:*', null, svgns); e('//xml:p', null, svgns);
e('//s:svg', null, {lookupNamespaceURI: svgns});
e('//p/@*'); e('//p/@a/following-sibling::node()'); e('//p/@a/following::node()'); e('//p/@a/parent::node()'); e('//p/@a/ancestor::node()'); e('//p/@a/preceding::node()'); e('//p/@a/self::node()'); e('//p/@a/self::a'); e('//p/@a/descendant-or-self::node()'); e('//p/comment()'); e('//p/node()[self::comment()]');
e('name(//*[@a])'); e('//p/text()'); e('string(//p)'); e('//attribute::b'); e('//p/@*[2]'); e('count(//@*)'); e('//p[@a=1 and @b=2]'); e('//p[@a+1=@b]'); e('(//p/@b | //p/@a | //p)'); 
e('processing-instruction("x")'); e('child::comment("x")'); e('id(//p/@id)'); e('substring-before("a","")'); e('string(//nothing)'); e('number(//nothing)'); e('-"3"'); e('not(1,2)'); e('last(1)'); e('  //p  '); e('//p[ position ( ) = 1 ]'); e('child :: p', document.body); e('div mod 1'); e('* * *', document.body); e('and and and', document.body); e('//p[1][@a]'); e('namespace-uri(//@*)'); e('local-name(//processing-instruction())');
const attr = document.getElementById('p').getAttributeNode('a'); e('..', attr); e('string(.)', attr); e('ancestor::*', attr);
const frag = document.createDocumentFragment(); e('1', frag); const det = document.createElement('div'); det.innerHTML = '<b>q</b>'; e('b', det); e('/', det); e('//b', det);
const xd = new DOMParser().parseFromString('<a xmlns="urn:a"><B/><b/></a>', 'application/xml');
r.push('xml //b ' + xd.evaluate('//b', xd, null, 7, null).snapshotLength + ' //B ' + xd.evaluate('//*[local-name()="B"]', xd, null, 7, null).snapshotLength + ' n:b ' + xd.evaluate('//n:b', xd, () => 'urn:a', 7, null).snapshotLength);
const xd2 = new DOMParser().parseFromString('<a><B/><b/></a>', 'application/xml');
r.push('xml2 //b ' + xd2.evaluate('//b', xd2, null, 7, null).snapshotLength);
try { document.createExpression('a[', null) } catch (err) { r.push(err.name + ': ' + err.message); }
try { new XPathEvaluator().evaluate('a[', document) } catch (err) { r.push(err.name + ': ' + err.message); }
try { document.createExpression('1').evaluate(null) } catch (err) { r.push(err.name + ': ' + err.message); }
try { document.evaluate() } catch (err) { r.push(err.name + ': ' + err.message); }
r.push([document.evaluate.length, document.createExpression.length, XPathEvaluator.prototype.evaluate.length, XPathExpression.prototype.evaluate.length, XPathResult.prototype.snapshotItem.length].join());
r.push(Object.getOwnPropertyNames(Document.prototype).filter(n => /evaluate|Expression|NSResolver/.test(n)).join());
return r.join('\n');
})()
"##;

const EXPECTED_1: &str = r##"//div => 4 [DIV#a DIV#b]
//DIV => 4 [DIV#a DIV#b]
//Div => 4 [DIV#a DIV#b]
/html/body/div => 4 [DIV#a DIV#b]
/HTML/BODY/DIV => 4 [DIV#a DIV#b]
//svg => 4 []
//rect => 4 []
//SVG => 4 []
//*[local-name()="svg"] => 4 [svg]
//svg/@viewBox => 4 []
//svg/@viewbox => 4 []
//div/@data-foo => 4 [@data-foo]
//div/@data-Foo => 4 [@data-foo]
//div/@DATA-FOO => 4 [@data-foo]
//div/@ID => 4 [@id @id]
name(//DIV) => s "div"
local-name(//*[local-name()="svg"]) => s "svg"
namespace-uri(//div) => s "http://www.w3.org/1999/xhtml"
namespace-uri(//*[local-name()="svg"]) => s "http://www.w3.org/2000/svg"
//div/namespace::* => 4 []
//div/text()|//div/@id|//span|//div/comment() => 4 ["uno" "3" @id @id SPAN #comment]
//span/ancestor::* => 4 [DIV#a BODY HTML]
//span/ancestor::*[1] => 4 [DIV#a]
(//span/ancestor::*)[1] => 4 [HTML]
//span/preceding::* => 4 [TITLE HEAD]
//p/preceding-sibling::*[2] => 4 [DIV#b]
//div[2] => 4 [DIV#b]
//div[last()] => 4 [DIV#b]
string(/) => s "Tunodos3p"
number("  12.5 ") => n 12.5
number("1e3") => n NaN
number("+1") => n NaN
number(".5") => n 0.5
number("-.5") => n -0.5
1 div 0 => n Infinity
-1 div 0 => n -Infinity
0 div 0 => n NaN
5 mod -2 => n 1
-5 mod 2 => n -1
round(-2.5) => n -2
round(2.5) => n 3
string(1 div 3) => s "0.333333"
string(100000000000000000000) => s "1.00000e+20"
string(0.000001) => s "0.000001"
string(-0) => s "0"
string(123456.789) => s "123457"
substring("12345", 1.5, 2.6) => s "234"
substring("12345", 0, 3) => s "12"
substring("12345", -42, 1 div 0) => s "12345"
substring("12345", -1 div 0, 1 div 0) => s ""
translate("--aaa--","abc-","ABC") => s "AAA"
normalize-space("  a 	 b  ") => s "a b"
string-length("é𝄞") => n 3
lang("en") => b false
boolean(//p[lang("fr")]) => b false
count(id("a b")) => n 2
//div[@class="x"]/span => 4 [SPAN]
$x => s ""
foo() !! SyntaxError: Failed to execute 'evaluate' on 'Document': The string 'foo()' is not a valid XPath expression.
//x:div !! NamespaceError: Failed to execute 'evaluate' on 'Document': The string '//x:div' contains unresolvable namespaces.
//xml:lang !! NamespaceError: Failed to execute 'evaluate' on 'Document': The string '//xml:lang' contains unresolvable namespaces.
//p/@xml:lang !! NamespaceError: Failed to execute 'evaluate' on 'Document': The string '//p/@xml:lang' contains unresolvable namespaces.
//p/@lang => 4 []
true() = "x" => b true
1 = "1.0" => b true
//div = "3" => b true
//div != "3" => b true
"a" < "b" => b false
3 > 2 > 1 => b false
- - 1 => n 1
1|2 !! SyntaxError: Failed to execute 'evaluate' on 'Document': Type conversion failed while evaluating the expression.
count(//node()) => n 17
.. => 4 [BODY]
self::node() => 4 [DIV#a]
@id => 4 [@id]
* => 4 [SPAN]
//*[@id="b"]/. => 4 [DIV#b]
ancestor-or-self::div => 4 [DIV#a]
processing-instruction() => 4 []
string(//div) => s "unodos"
sum(//div[2]) => n 3
floor(-1.5) => n -2
ceiling(-1.5) => n -1
substring-before("1999/04/01","/") => s "1999"
substring-after("1999/04/01","/") => s "04/01"
starts-with("abc","") => b true
contains("abc","") => b true
position() => n 1
last() => n 1
count(1) !! SyntaxError: Failed to execute 'evaluate' on 'Document': Type conversion failed while evaluating the expression.
//div[position()=2] => 4 [DIV#b]
//div[0] => 4 []
//div[1.5] => 4 []
(//div)[2] => 4 [DIV#b]
div//span => 4 []
//span/.. => 4 [DIV#a]
//head/following::*[1] => 4 [BODY]
//div/attribute::* => 4 [@id @class @data-foo @id]
//div/descendant-or-self::node()[2] => 4 ["uno" "3"]
/ => 4 [#document]
// !! SyntaxError: Failed to execute 'evaluate' on 'Document': The string '//' is not a valid XPath expression.
a[ !! SyntaxError: Failed to execute 'evaluate' on 'Document': The string 'a[' is not a valid XPath expression.
1 + !! SyntaxError: Failed to execute 'evaluate' on 'Document': The string '1 +' is not a valid XPath expression.
foo:* !! NamespaceError: Failed to execute 'evaluate' on 'Document': The string 'foo:*' contains unresolvable namespaces.
*:div !! SyntaxError: Failed to execute 'evaluate' on 'Document': The string '*:div' is not a valid XPath expression.
id("a")/span => 4 [SPAN]
string(//@id) => s "a"
local-name(/) => s ""
name(//@class) => s "class"
//div[span] => 4 [DIV#a]
//div[not(span)] => 4 [DIV#b]
4*5-2 div 2 => n 19
2 mod 2 or 1 and 0 => b false
3 = 3 and 1 => b true
//*[name()="DIV"] => 4 []
//*[name()="div"] => 4 [DIV#a DIV#b]
string(.5 + .25) => s "0.75"
string(1.5*1000000000000000000000) => s "1.50000e+21"
string(-1.23456789012345678) => s "-1.23457"
concat("a","b",1,true()) => s "ab1true"
concat("a") !! SyntaxError: Failed to execute 'evaluate' on 'Document': The string 'concat("a")' is not a valid XPath expression.
string(true()) => s "true"
number(true()) => n 1
number(//span) => n NaN
true
[object XPathExpression] [object XPathEvaluator]
2 null false
TypeError: Failed to execute 'iterateNext' on 'XPathResult': The result type is not an iterator.
TypeError: Failed to read the 'numberValue' property from 'XPathResult': The result type is not a number.
TypeError: Failed to execute 'evaluate' on 'Document': The result is not a node set, and therefore cannot be converted to the desired type.
NotSupportedError: Failed to execute 'evaluate' on 'Document': The node provided is 'html', which is not a valid context node type.
NamespaceError: Failed to execute 'evaluate' on 'Document': The string '//a:b' contains unresolvable namespaces.
attr-mutation true
InvalidStateError: Failed to execute 'iterateNext' on 'XPathResult': The document has mutated since the result was returned.
DIV#a
2 2
NaN
true
false2
0,9,1"##;
const EXPECTED_2: &str = r##"string(1000000) => "1.00000e+6"
string(999999) => "999999"
string(1234567) => "1.23457e+6"
string(999999.5) => "1.00000e+6"
string(0.0000001) => "1.00000e-7"
string(0.00000123456789) => "0.00000123457"
string(100) => "100"
string(1.5) => "1.5"
string(100.25) => "100.25"
string(-1000000) => "-1.00000e+6"
string(12345678901) => "1.23457e+10"
string(0.1) => "0.1"
string(1000000.5) => "1.00000e+6"
string(123456.5) => "123457"
string(-0.5) => "-0.5"
string(99999999999) => "1.00000e+11"
string(1 div 0) => "Infinity"
string(0 div 0) => "NaN"
number("Infinity") => NaN
number(" -12 ") => -12
number("12a") => NaN
number("") => NaN
"12" + 3 => 15
boolean("false") => true
boolean(0 div 0) => false
//s:svg => [svg]
//s:a/@x:href => [xlink:href]
//s:* => [svg,a]
//s:a/@x:* => [xlink:href]
//xml:p !! NamespaceError: Failed to execute 'evaluate' on 'Document': The string '//xml:p' contains unresolvable namespaces.
//s:svg => [svg]
//p/@* => [id,a,b]
//p/@a/following-sibling::node() => []
//p/@a/following::node() => [#text,#comment,svg,a]
//p/@a/parent::node() => [P]
//p/@a/ancestor::node() => [P,BODY,HTML,#document]
//p/@a/preceding::node() => [HEAD,html]
//p/@a/self::node() => [a]
//p/@a/self::a => []
//p/@a/descendant-or-self::node() => [a]
//p/comment() => [#comment]
//p/node()[self::comment()] => [#comment]
name(//*[@a]) => "p"
//p/text() => [#text]
string(//p) => "x"
//attribute::b => [b]
//p/@*[2] => [a]
count(//@*) => 4
//p[@a=1 and @b=2] => [P]
//p[@a+1=@b] => [P]
(//p/@b | //p/@a | //p) => [b,a,P]
processing-instruction("x") => []
child::comment("x") !! SyntaxError: Failed to execute 'evaluate' on 'Document': The string 'child::comment("x")' is not a valid XPath expression.
id(//p/@id) => [P]
substring-before("a","") => ""
string(//nothing) => ""
number(//nothing) => NaN
-"3" => -3
not(1,2) !! SyntaxError: Failed to execute 'evaluate' on 'Document': The string 'not(1,2)' is not a valid XPath expression.
last(1) !! SyntaxError: Failed to execute 'evaluate' on 'Document': The string 'last(1)' is not a valid XPath expression.
  //p   => [P]
//p[ position ( ) = 1 ] => [P]
child :: p => [P]
div mod 1 => NaN
* * * => NaN
and and and => false
//p[1][@a] => [P]
namespace-uri(//@*) => ""
local-name(//processing-instruction()) => ""
.. => [P]
string(.) => "1"
ancestor::* => [P,BODY,HTML]
1 !! NotSupportedError: Failed to execute 'evaluate' on 'Document': The node provided is '#document-fragment', which is not a valid context node type.
b => [B]
/ => [DIV]
//b => [B]
xml //b 0 //B 1 n:b 1
xml2 //b 1
SyntaxError: Failed to execute 'createExpression' on 'Document': The string 'a[' is not a valid XPath expression.
SyntaxError: Failed to execute 'evaluate' on 'XPathEvaluator': The string 'a[' is not a valid XPath expression.
TypeError: Failed to execute 'evaluate' on 'XPathExpression': parameter 1 is not of type 'Node'.
TypeError: Failed to execute 'evaluate' on 'Document': 2 arguments required, but only 0 present.
2,1,2,1,1
createExpression,createNSResolver,evaluate"##;

#[test]
fn expressions_like_chrome() {
    assert_eq!(run(PAGE_1, SCRIPT_1), EXPECTED_1);
}

#[test]
fn namespaces_axes_and_errors_like_chrome() {
    assert_eq!(run(PAGE_2, SCRIPT_2), EXPECTED_2);
}
