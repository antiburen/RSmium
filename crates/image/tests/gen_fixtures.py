"""Genera las muestras pequenas de tests/data y tests/data/manifest.txt.

Uso: python gen_fixtures.py <directorio_salida> <ruta_de_imgtool>
Requiere Pillow y numpy. Las imagenes son sinteticas (formulas y rectangulos con semilla fija).
Las referencias exactas (PNG, GIF, WebP, BMP, ICO) salen de Pillow; JPEG se comprueba contra
Pillow con tolerancia y se guarda el CRC de la salida propia (regresion).
Los PNG entrelazados (png_il_*) los genera un codificador independiente escrito aparte (Pillow no los emite).
Cada linea del manifiesto: archivo ancho alto crc[,crc...]  (CRC-32 del RGBA premultiplicado)."""
import io, os, random, subprocess, sys, zlib
import numpy as np
from PIL import Image, ImageDraw

out, tool = sys.argv[1], sys.argv[2]
r = random.Random(2024)
manifest = []


def synth(w, h, alpha=False):
    yy, xx = np.mgrid[0:h, 0:w]
    a = np.zeros((h, w, 4), np.float32)
    for c in range(3):
        a[..., c] = 128 + 100 * np.sin(xx / (4 + 3 * c) + c) * np.cos(yy / (6 + 2 * c))
    a[..., 3] = 255 if not alpha else 140 + 115 * np.sin(xx / 9.0) * np.cos(yy / 7.0)
    im = Image.fromarray(np.clip(a, 0, 255).astype('uint8'), 'RGBA')
    dr = ImageDraw.Draw(im)
    for _ in range(4):
        x0, y0 = r.randrange(w), r.randrange(h)
        dr.rectangle([x0, y0, x0 + r.randrange(3, w // 2 + 4), y0 + r.randrange(3, h // 2 + 4)],
                     fill=tuple(r.randrange(256) for _ in range(3)) + ((r.choice([255, 0, 100]),) if alpha else (255,)))
    return im


def crc(rgba_premul):
    return zlib.crc32(rgba_premul) & 0xffffffff


def ref_crc(im):
    return crc(im.convert('RGBA').convert('RGBa').tobytes())


def save(name, data):
    open(os.path.join(out, name), 'wb').write(data)


def add(name, data, im_ref):
    save(name, data)
    w, h = im_ref.size
    manifest.append('%s %d %d %d' % (name, w, h, ref_crc(im_ref)))


def encode(im, fmt, **kw):
    b = io.BytesIO()
    im.save(b, fmt, **kw)
    return b.getvalue()


def frames_of(data):
    im = Image.open(io.BytesIO(data))
    res = []
    for k in range(im.n_frames):
        im.seek(k)
        res.append(im.convert('RGBA'))
    return res


# PNG: todos los tipos y profundidades
for mode, bits in (('1', None), ('L', None), ('LA', None), ('RGB', None), ('RGBA', None), ('P', None)):
    im = synth(23, 17, alpha=(mode in ('LA', 'RGBA'))).convert(mode if mode != 'P' else 'RGB')
    if mode == 'P':
        im = im.convert('P', palette=Image.ADAPTIVE, colors=13)
    for il in (False, True):
        data = encode(im, 'PNG', interlace=il) if False else encode(im, 'PNG')
        add('png_%s%s.png' % (mode, '_il' if il else ''), data, im) if not il else None
im16 = Image.fromarray((np.add.outer(np.arange(20) * 3000, np.arange(25) * 1000) % 65536).astype('uint16'))
data = encode(im16, 'PNG')
save('png_L16.png', data)
hi = (np.asarray(im16) >> 8).astype('uint8')  # PIL satura I;16 al convertir: la referencia es el byte alto
exp = np.dstack([hi, hi, hi, np.full_like(hi, 255)]).tobytes()
manifest.append('png_L16.png %d %d %d' % (im16.size[0], im16.size[1], crc(exp)))
# APNG
fr = [synth(24, 16, True) for _ in range(3)]
data = encode(fr[0], 'PNG', save_all=True, append_images=fr[1:], duration=[50, 80, 120], loop=2)
ref = frames_of(data)
save('apng.png', data)
manifest.append('apng.png %d %d %s' % (24, 16, ','.join(str(ref_crc(f)) for f in ref)))
# GIF
fr = [synth(30, 20, False).convert('P', palette=Image.ADAPTIVE, colors=32) for _ in range(3)]
for disp in (0, 1, 2):
    data = encode(fr[0], 'GIF', save_all=True, append_images=fr[1:], duration=[50, 80, 120], loop=0, disposal=disp)
    ref = frames_of(data)
    save('gif_disp%d.gif' % disp, data)
    manifest.append('gif_disp%d.gif %d %d %s' % (disp, 30, 20, ','.join(str(ref_crc(f)) for f in ref)))
# WebP
for ll in (True, False):
    for al in (False, True):
        im = synth(41, 27, al)
        data = encode(im, 'WEBP', lossless=ll, quality=70, method=4)
        add('webp_%s%s.webp' % ('ll' if ll else 'lossy', '_a' if al else ''), data, Image.open(io.BytesIO(data)))
im = synth(40, 30).convert('P', palette=Image.ADAPTIVE, colors=7).convert('RGBA')
data = encode(im, 'WEBP', lossless=True)
add('webp_ll_pal.webp', data, Image.open(io.BytesIO(data)))
fr = [synth(36, 24, True) for _ in range(3)]
data = encode(fr[0], 'WEBP', save_all=True, append_images=fr[1:], duration=[40, 60, 90], loop=0, lossless=True)
ref = frames_of(data)
save('webp_anim.webp', data)
manifest.append('webp_anim.webp 36 24 %s' % ','.join(str(ref_crc(f)) for f in ref))
# BMP e ICO
for mode in ('1', 'L', 'P', 'RGB'):
    im = synth(19, 11).convert(mode if mode != 'P' else 'RGB')
    if mode == 'P':
        im = im.convert('P', palette=Image.ADAPTIVE, colors=9)
    data = encode(im, 'BMP')
    add('bmp_%s.bmp' % mode, data, Image.open(io.BytesIO(data)))
im = synth(32, 32, True)
data = encode(im, 'ICO', sizes=[(16, 16), (32, 32)])
add('ico_png.ico', data, Image.open(io.BytesIO(data)).convert('RGBA') if False else im)
# JPEG: se compara con Pillow y se guarda el CRC propio
def jpeg(name, im, **kw):
    data = encode(im, 'JPEG', **kw)
    save(name, data)
    ref = Image.open(io.BytesIO(data)).convert('RGBA')
    tmp = os.path.join(out, '_t.rgba')
    p = subprocess.run([tool, 'decode', os.path.join(out, name), tmp], capture_output=True, text=True)
    w, h, _ = p.stdout.split()
    got = open(tmp, 'rb').read()
    os.remove(tmp)
    e = np.frombuffer(ref.convert('RGBa').tobytes(), np.uint8).astype(int)
    d = np.abs(e - np.frombuffer(got, np.uint8).astype(int))
    assert d.max() <= 3 and d.mean() < 0.7, (name, d.max(), d.mean())
    manifest.append('%s %s %s %d' % (name, w, h, crc(got)))
rgb = synth(45, 37).convert('RGB')
jpeg('jpeg_444.jpg', rgb, quality=85, subsampling=0)
jpeg('jpeg_422.jpg', rgb, quality=85, subsampling=1)
jpeg('jpeg_420.jpg', rgb, quality=85, subsampling=2)
jpeg('jpeg_prog.jpg', rgb, quality=85, subsampling=2, progressive=True)
jpeg('jpeg_gray.jpg', rgb.convert('L'), quality=85)
jpeg('jpeg_cmyk.jpg', rgb.convert('CMYK'), quality=85)
jpeg('jpeg_rst.jpg', rgb, quality=85, subsampling=2, restart_marker_blocks=3)
open(os.path.join(out, 'manifest.txt'), 'w').write('\n'.join(manifest) + '\n')
print(len(manifest), 'muestras')
