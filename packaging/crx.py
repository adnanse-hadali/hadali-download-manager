# crx.py <signed extension> <its source> <out folder>
# Checks that the file is signed with HDM's key and holds exactly the source, then unpacks it into the folder.
import base64, io, json, os, struct, subprocess, sys, tempfile, zipfile

crx, source, out = sys.argv[1:]
data = open(crx, "rb").read()
magic, version, size = struct.unpack_from("<4sII", data)
assert (magic, version) == (b"Cr24", 3), "not a signed extension"
header, archive = data[12 : 12 + size], data[12 + size :]


def number(b, at):
    value = shift = 0
    while True:
        value |= (b[at] & 127) << shift
        shift, at = shift + 7, at + 1
        if b[at - 1] < 128:
            return value, at


def fields(b):
    """The parts of a protocol buffer that has only parts with a length."""
    at, found = 0, {}
    while at < len(b):
        tag, at = number(b, at)
        assert tag & 7 == 2, "unknown header"
        length, at = number(b, at)
        found.setdefault(tag >> 3, []).append(b[at : at + length])
        at += length
    return found


head = fields(header)
signed, manifest = head[10000][0], json.load(open(os.path.join(source, "manifest.json")))
key = base64.b64decode(manifest["key"])
signature = next((p[2][0] for p in map(fields, head[2]) if p[1][0] == key), None)
if not signature:
    sys.exit(f"{crx} is not signed with the key that belongs to the extension's id")
with tempfile.TemporaryDirectory() as t:
    for name, content in ("key", key), ("signature", signature), ("signed", b"CRX3 SignedData\0" + struct.pack("<I", len(signed)) + signed + archive):
        open(os.path.join(t, name), "wb").write(content)
    subprocess.run(["openssl", "dgst", "-sha256", "-keyform", "DER", "-verify", "key", "-signature", "signature", "signed"], cwd=t, check=True, stdout=subprocess.DEVNULL)

files = {}
for base, folders, names in os.walk(source):
    folders[:] = [f for f in folders if not f.startswith(".")]
    for name in names:
        if not name.startswith("."):
            path = os.path.join(base, name)
            files[os.path.relpath(path, source).replace(os.sep, "/")] = open(path, "rb").read()
with zipfile.ZipFile(io.BytesIO(archive)) as z:
    packed = {n: z.read(n) for n in z.namelist() if not n.endswith("/")}
different = sorted(n for n in files.keys() | packed.keys() if files.get(n) != packed.get(n))
if different:
    sys.exit(f"{crx} is not made from this source, sign it again with packaging/sign.sh. Different: {', '.join(different)}")
for name, content in packed.items():
    path = os.path.join(out, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    open(path, "wb").write(content)
print(f"{crx}: version {manifest['version']}, signature and content are right")
