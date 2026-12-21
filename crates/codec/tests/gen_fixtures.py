"""Genera las muestras pequenas de tests/data (datos sinteticos con semilla fija).
Uso: python gen_fixtures.py <directorio_salida>   (requiere los paquetes brotli y zstandard)
     python gen_fixtures.py --casos <zstd_casos.bin>   (comprueba los casos zstd con libzstd)"""
import gzip, os, random, sys, zlib
import brotli
import zstandard

if sys.argv[1] == "--casos":
    # Comprueba zstd_casos.bin (casos elegidos por mutacion; ver zstd_case_verdicts en codec.rs)
    # contra libzstd en streaming: mismo resultado y mismos bytes, salvo los marcados como
    # permisivos en 1.5.7, que deben ser error aqui y no en libzstd.
    import struct
    d = open(sys.argv[2], "rb").read(); i = 0; n = 0; malos = 0
    dz = zstandard.ZstdDecompressor(max_window_size=1 << 23)
    while i < len(d):
        ln, code, olen, h, perm = struct.unpack_from("<IBIQB", d, i); data = d[i + 18:i + 18 + ln]; i += 18 + ln
        out = b""; rest = data; res = 0
        try:
            while rest:
                o = dz.decompressobj(); out += o.decompress(rest)
                if not o.eof: res = 1; break
                rest = o.unused_data
        except zstandard.ZstdError:
            res = 2
        fnv = 0xcbf29ce484222325
        for b in out: fnv = ((fnv ^ b) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
        bien = (res != 2 and code == 2) if perm else (res == code and (code != 0 or (len(out) == olen and fnv == h)))
        if not bien: malos += 1; print("caso", n, "esperado", code, "libzstd", res, "permisivo" if perm else "")
        n += 1
    print(n, "casos,", malos, "distintos"); sys.exit(1 if malos else 0)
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
# ventana de 1 KiB: a trozos, las copias cruzan a menudo el cambio de mitad de la ventana
for name in ("text1", "json"):
    p = zstandard.ZstdCompressionParameters.from_level(19, window_log=10, write_checksum=True)
    c = zstandard.ZstdCompressor(compression_params=p).compress(samples[name])
    open(os.path.join(out, "%s.w10.zst" % name), "wb").write(c)
# varias tramas y una saltable en medio
open(os.path.join(out, "multi.zst"), "wb").write(zstandard.ZstdCompressor(level=3).compress(samples["json"]) +
    (0x184D2A5A).to_bytes(4, "little") + (5).to_bytes(4, "little") + b"12345" + zstandard.ZstdCompressor(level=1).compress(samples["one"]))
# Segunda trama hecha con un diccionario de contenido (sin su identificador): sus copias apuntan
# a lo que la primera trama acaba de producir, que no le pertenece. Debe ser un error.
dic = samples["text1"][:4000]
dd = zstandard.ZstdCompressionDict(dic, dict_type=zstandard.DICT_TYPE_RAWCONTENT)
p = zstandard.ZstdCompressionParameters.from_level(3, write_dict_id=False, write_content_size=True)
open(os.path.join(out, "zstd_crossframe.bin"), "wb").write(zstandard.ZstdCompressor(level=3).compress(dic) +
    zstandard.ZstdCompressor(dict_data=dd, compression_params=p).compress(samples["text1"][1000:3000]))
# Ventana de 4 KiB en bloques de 1 KiB (se vacia cada KiB) y el descriptor rebajado a 1 KiB:
# los bloques caben, pero hay copias de mas de 1 KiB atras. Debe ser un error.
p = zstandard.ZstdCompressionParameters.from_level(19, window_log=12)
co = zstandard.ZstdCompressor(compression_params=p).compressobj()
c = b"".join(co.compress(samples["text1"][i:i + 1024]) + co.flush(zstandard.COMPRESSOBJ_FLUSH_BLOCK) for i in range(0, 12288, 1024)) + co.flush()
assert c[5] == (12 - 10) << 3
open(os.path.join(out, "zstd_window_lie.bin"), "wb").write(c[:5] + bytes([0]) + c[6:])
