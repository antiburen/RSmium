"""Genera las muestras pequenas de tests/data (datos sinteticos con semilla fija).
Uso: python gen_fixtures.py <directorio_salida>   (requiere los paquetes brotli y zstandard)"""
import gzip, os, random, sys, zlib
import brotli
import zstandard

out = sys.argv[1]
r = random.Random(12345)
words = ("the time people year way day man thing woman life child world school state family student group country "
         "problem hand part place case week company system program question work government number night point home "
         "water room mother area money story fact month lot right study book eye job word business issue side kind "
         "head house service friend father power hour game line end member law car city community name president "
         "team minute idea kid body information back parent face others level office door health person art war "
         "history party result change morning reason research girl guy moment air teacher force education").split()
def text(n):
    s = []
    while sum(len(x) + 1 for x in s) < n:
        w = r.choice(words)
        k = r.random()
        if k < 0.1: w = w.capitalize()
        elif k < 0.15: w = w.upper()
        s.append(w + r.choice(["", "", "", ",", ".", "!", "\n"]))
    return " ".join(s).encode()[:n]
samples = {
    "text1": text(20000),
    "text2": ("<html><head><title>Prueba áéíóú 你好</title></head><body>" +
              "".join('<div class="x%d">%s</div>\n' % (i, text(30).decode()) for i in range(120)) + "</body></html>").encode(),
    "json": ("[" + ",".join('{"id":%d,"name":"%s","v":%s}' % (i, r.choice(words), r.random()) for i in range(300)) + "]").encode(),
    "bin": bytes(r.getrandbits(8) for _ in range(3000)) + bytes(range(256)) * 8 + b"\0" * 5000,
    "one": b"a",
    "empty": b"",
    "runs": b"abc" * 20000 + b"x" * 70000,
}
for name, d in samples.items():
    open(os.path.join(out, name + ".raw"), "wb").write(d)
    for q, w, mode in ((0, 16, 0), (1, 22, 0), (5, 10, 1), (9, 18, 0), (11, 24, 1), (4, 14, 2)):
        if name in ("one", "empty", "runs") and q not in (1, 11): continue
        b = brotli.compress(d, quality=q, lgwin=w, mode=mode)
        open(os.path.join(out, "%s.q%d.w%d.br" % (name, q, w)), "wb").write(b)
    if name in ("text1", "json", "one", "empty", "bin", "runs"):
        open(os.path.join(out, name + ".z"), "wb").write(zlib.compress(d, 6))
        open(os.path.join(out, name + ".gz"), "wb").write(gzip.compress(d, 9, mtime=0))
        co = zlib.compressobj(9, zlib.DEFLATED, -15)
        open(os.path.join(out, name + ".deflate"), "wb").write(co.compress(d) + co.flush())
# gzip de varios miembros
open(os.path.join(out, "multi.gz"), "wb").write(gzip.compress(samples["json"], 6, mtime=0) + gzip.compress(samples["one"], 6, mtime=0) + gzip.compress(b"", 1, mtime=0))
open(os.path.join(out, "multi.raw"), "wb").write(samples["json"] + samples["one"])
# zstd (libzstd del paquete zstandard): niveles rapido, medio y maximo, con y sin suma y tamano.
for name in ("text1", "text2", "json", "bin", "one", "empty", "runs"):
    d = samples[name]
    for lvl, ck in ((1, False), (3, True), (19, True), (-3, False)):
        p = zstandard.ZstdCompressionParameters.from_level(lvl, source_size=len(d), write_checksum=ck, write_content_size=lvl != -3)
        c = zstandard.ZstdCompressor(compression_params=p).compress(d)
        open(os.path.join(out, "%s.l%d.zst" % (name, lvl)), "wb").write(c)
# varias tramas y una saltable en medio
open(os.path.join(out, "multi.zst"), "wb").write(zstandard.ZstdCompressor(level=3).compress(samples["json"]) +
    (0x184D2A5A).to_bytes(4, "little") + (5).to_bytes(4, "little") + b"12345" + zstandard.ZstdCompressor(level=1).compress(samples["one"]))
