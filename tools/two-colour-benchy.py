"""Usage: python3 -I tools/two-colour-benchy.py corpus/3dbenchy/3dbenchy.stl OUT.3mf [CUT_MM LOWER UPPER]

A two-colour Benchy as a Bambu-style 3MF: the boat cut at CUT mm into two
objects (no caps; the open faces lie on a layer boundary and print as the top
and bottom of the pieces), the lower one on extruder LOWER, the upper on UPPER."""
import struct, sys, zipfile
src, out = sys.argv[1], sys.argv[2]
CUT, LOWER, UPPER = (float(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5])) if len(sys.argv) > 3 else (20.0, 1, 4)
b = open(src, "rb").read()
n = struct.unpack_from("<I", b, 80)[0]
tris = []
for i in range(n):
    v = struct.unpack_from("<12f", b, 84 + i * 50)
    tris.append(((v[3], v[4], v[5]), (v[6], v[7], v[8]), (v[9], v[10], v[11])))
xs = [p[0] for t in tris for p in t]; ys = [p[1] for t in tris for p in t]
tx = 128 - (min(xs) + max(xs)) / 2; ty = 128 - (min(ys) + max(ys)) / 2

def clip(poly, keep_below):
    """Sutherland-Hodgman against the plane z = CUT."""
    inside = (lambda p: p[2] <= CUT) if keep_below else (lambda p: p[2] >= CUT)
    out_ = []
    for i, a in enumerate(poly):
        c = poly[(i + 1) % len(poly)]
        ia, ic = inside(a), inside(c)
        if ia: out_.append(a)
        if ia != ic:
            t = (CUT - a[2]) / (c[2] - a[2])
            out_.append((a[0] + t * (c[0] - a[0]), a[1] + t * (c[1] - a[1]), CUT))
    return out_

def part(keep_below):
    index, verts, faces = {}, [], []
    for t in tris:
        zs = [p[2] for p in t]
        if keep_below and min(zs) >= CUT: continue
        if not keep_below and max(zs) <= CUT: continue
        poly = clip(list(t), keep_below)
        for k in range(1, len(poly) - 1):
            ids = []
            for p in (poly[0], poly[k], poly[k + 1]):
                key = (round(p[0] + tx, 4), round(p[1] + ty, 4), round(p[2], 4))
                if key not in index: index[key] = len(verts); verts.append(key)
                ids.append(index[key])
            if len(set(ids)) == 3: faces.append(ids)
    return verts, faces
mesh = lambda v, f: ("<mesh><vertices>" + "".join(f'<vertex x="{x}" y="{y}" z="{z}"/>' for x, y, z in v) + "</vertices><triangles>"
                     + "".join(f'<triangle v1="{a}" v2="{b_}" v3="{c}"/>' for a, b_, c in f) + "</triangles></mesh>")
lo, up = part(True), part(False)
model = ('<?xml version="1.0" encoding="UTF-8"?>\n<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>'
         f'<object id="2" type="model">{mesh(*lo)}</object><object id="3" type="model">{mesh(*up)}</object></resources>'
         '<build><item objectid="2"/><item objectid="3"/></build></model>')
cfg = ('<?xml version="1.0" encoding="UTF-8"?>\n<config>\n'
       f'  <object id="2">\n    <metadata key="name" value="Benchy below {CUT:g} mm (extruder {LOWER})"/>\n    <metadata key="extruder" value="{LOWER}"/>\n  </object>\n'
       f'  <object id="3">\n    <metadata key="name" value="Benchy from {CUT:g} mm (extruder {UPPER})"/>\n    <metadata key="extruder" value="{UPPER}"/>\n  </object>\n</config>\n')
ct = '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>'
rels = '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>'
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("[Content_Types].xml", ct); z.writestr("_rels/.rels", rels)
    z.writestr("3D/3dmodel.model", model); z.writestr("Metadata/model_settings.config", cfg)
print("lower", len(lo[0]), len(lo[1]), "upper", len(up[0]), len(up[1]), "shift", round(tx, 3), round(ty, 3))
