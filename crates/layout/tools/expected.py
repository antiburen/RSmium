"""Genera tests/cases/*.expected con la geometria que da Chrome.

Uso: python tools/expected.py <chrome.exe> <perfil temporal vacio> [seccion...]
Solo carga un archivo local propio, en modo headless y con el perfil indicado.
"""
import json, pathlib, re, subprocess, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent / "tests" / "cases"
PAGE = """<!DOCTYPE html><meta charset=utf-8><body><pre id=o></pre><script>
const cases = %s;
const head = '<!DOCTYPE html><meta charset=utf-8><style>body { margin: 0; font-family: Arial }</style>';
const f = v => (Math.abs(v) < 0.005 ? 0 : v).toFixed(2);
const line = (n, r) => `${n} ${f(r.x)} ${f(r.y)} ${f(r.width)} ${f(r.height)}`;
function dump(doc) {
  const out = [], w = doc.createTreeWalker(doc.body, 5);
  while (w.nextNode()) {
    const n = w.currentNode;
    if (n.nodeType === 1) {
      if (!['STYLE', 'BR', 'WBR'].includes(n.tagName)) {
        out.push(line(n.tagName.toLowerCase(), n.getBoundingClientRect()));
      }
    } else if (n.data.trim() && n.parentNode.tagName !== 'STYLE') {
      const r = doc.createRange();
      r.selectNodeContents(n);
      const rs = [...r.getClientRects()].filter(r => r.width > 0);
      const tops = rs.map(r => Math.round(r.y)).filter((t, i, a) => !i || t !== a[i - 1]);
      const x = Math.min(...rs.map(r => r.x)), y = Math.min(...rs.map(r => r.y));
      const b = rs.length ? { x, y, width: Math.max(...rs.map(r => r.right)) - x,
        height: Math.max(...rs.map(r => r.bottom)) - y } : { x: 0, y: 0, width: 0, height: 0 };
      out.push(line('#' + tops.length, b));
    }
  }
  return out;
}
function hit(doc) {
  const all = [...doc.querySelectorAll('*')], out = [];
  for (let y = 5; y < 500; y += 10) {
    let row = '';
    for (let x = 5; x < 600; x += 10) {
      const e = doc.elementFromPoint(x, y);
      row += (e ? all.indexOf(e) : -1) + ' ';
    }
    out.push(row.trim());
  }
  return out;
}
function metrics(doc) {
  return [...doc.body.querySelectorAll('*')].filter(e => e.tagName !== 'STYLE').map(e => [
    e.tagName.toLowerCase(), e.offsetLeft, e.offsetTop, e.offsetWidth, e.offsetHeight,
    e.clientLeft, e.clientTop, e.clientWidth, e.clientHeight, e.scrollWidth, e.scrollHeight,
  ].join(' '));
}
(async () => {
  const res = {};
  for (const [name, html] of cases) {
    const i = document.createElement('iframe');
    i.style = 'width:600px;height:500px;border:0';
    i.srcdoc = head + '<body>' + html;
    await new Promise(ok => { i.onload = ok; document.body.append(i); });
    res[name] = (MODE)(i.contentDocument);
    i.remove();
  }
  document.getElementById('o').textContent = 'BEGIN' + btoa(unescape(encodeURIComponent(JSON.stringify(res)))) + 'END';
})();
</script>"""


def cases(text):
    out, name = [], None
    for l in text.splitlines():
        if l.startswith("## "):
            name = l[3:].strip()
            out.append([name, ""])
        elif name is not None:
            out[-1][1] += l + "\n"
    return out


def main():
    import base64
    chrome, profile = sys.argv[1], pathlib.Path(sys.argv[2]).resolve()
    names = sys.argv[3:] or [p.stem for p in ROOT.glob("*.txt")]
    for name in names:
        data = cases((ROOT / f"{name}.txt").read_text(encoding="utf8"))
        page = profile / "page.html"
        page.write_text((PAGE % json.dumps(data).replace("</", "<\\/")).replace("MODE", {"hit": "hit", "metrics": "metrics"}.get(name, "dump")), encoding="utf8")
        r = subprocess.run(
            [chrome, "--headless=new", "--disable-gpu", f"--user-data-dir={profile / 'p'}",
             "--window-size=1200,900", "--virtual-time-budget=60000", "--dump-dom", page.as_uri()],
            capture_output=True, timeout=300)
        m = re.search(rb"BEGIN([A-Za-z0-9+/=]+)END", r.stdout)
        res = json.loads(base64.b64decode(m.group(1)))
        out = "".join(f"## {n}\n" + "".join(l + "\n" for l in res[n]) for n, _ in data)
        (ROOT / f"{name}.expected").write_text(out, encoding="utf8", newline="\n")
        print(name, len(data))


main()
