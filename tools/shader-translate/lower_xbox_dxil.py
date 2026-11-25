"""Conservatively lower recognized Xbox arithmetic in compute DXIL offline."""

import argparse
import ctypes as C
import hashlib
import re
import struct
from contextlib import ExitStack
from pathlib import Path

from leonida_hlsl import Dxc, GUID, _vcall, run
import pso_cache


def lower_ir(source):
    if re.search(r"@dx\.op\.(?:wave|quad)", source, re.I):
        raise ValueError("wave-dependent shader needs a verified Xbox wave-width mapping")
    source = re.sub(r"^!xbox\.compiler\.options = .*\n", "", source, flags=re.M)
    source = source.replace('target triple = "dxil-ms-xb2"', 'target triple = "dxil-ms-dx"')
    serial = 0

    def median(match):
        nonlocal serial
        serial += 1
        dst, a, b, c = match.groups()
        prefix = f"%xbox_lower_{serial}_"
        return (f"  {prefix}lo = call float @dx.op.binary.f32(i32 36, float {b}, float {c})\n"
                f"  {prefix}hi = call float @dx.op.binary.f32(i32 35, float {b}, float {c})\n"
                f"  {prefix}min = call float @dx.op.binary.f32(i32 36, float {a}, float {prefix}hi)\n"
                f"  {dst} = call float @dx.op.binary.f32(i32 35, float {prefix}lo, float {prefix}min)")

    source = re.sub(r"^  (%[\w.]+) = call float @xbox\.Med3_F32\(i32 10, "
                    r"float ([^,\n]+), float ([^,\n]+), float ([^)\n]+)\)$",
                    median, source, flags=re.M)
    if serial:
        source = re.sub(r"^declare float @xbox\.Med3_F32\(i32, float, float, float\).*\n",
                        "", source, flags=re.M)
        if not re.search(r"^declare float @dx\.op\.binary\.f32\(", source, re.M):
            source += "\ndeclare float @dx.op.binary.f32(i32, float, float)\n"
    unknown = sorted(set(re.findall(r"@xbox\.[\w.]+", source)))
    if unknown or not serial:
        raise ValueError("unhandled intrinsics: " + ", ".join(unknown))
    return source


def desktop_root(root):
    # Match the loader's existing policy for these two console root flags.
    if len(root) < 24 or struct.unpack_from("<I", root)[0] != 2:
        raise ValueError("expected a serialized v1.1 root signature")
    flags = struct.unpack_from("<I", root, 20)[0]
    return root[:20] + struct.pack("<I", flags & ~0x03000000) + root[24:]


def assemble_and_validate(source, dxc, root_signature=None):
    ptr = C.c_void_p
    out = C.POINTER(ptr)
    hr = C.c_long
    u32 = C.c_uint
    with ExitStack() as release:
        def keep(p):
            if p:
                release.callback(_vcall(p, 2, C.c_ulong), p)
            return p

        def create(clsid, iid):
            p = ptr()
            status = dxc.create(C.byref(GUID.of(clsid)), C.byref(GUID.of(iid)), C.byref(p))
            if status != 0 or not p:
                raise ValueError(f"DXC object creation failed: {iid} 0x{status & 0xffffffff:08x}")
            return keep(p)

        def result(label, call, *args):
            p = ptr()
            code = call(*args, C.byref(p))
            keep(p)
            if not p:
                raise ValueError(f"{label} failed: 0x{code & 0xffffffff:08x}")
            status = hr()
            _vcall(p, 3, hr, C.POINTER(hr))(p, C.byref(status))
            if code or status.value:
                text = (Dxc._blob(p, 5) or b"").decode("utf-8", "replace")
                detail = text.strip() or f"DXC status 0x{(status.value or code) & 0xffffffff:08x}"
                raise ValueError(f"{label}: {detail}")
            blob = Dxc._blob(p, 4)
            if not blob:
                raise ValueError("DXC operation returned no output blob")
            return blob

        utils = create("{6245D6AF-66E0-48FD-80B4-4D271796748C}",
                       "{4605C4CB-2019-492A-ADA4-65F20BB7D67F}")
        assembler = create("{D728DB68-F903-4F80-94CD-DCCF76EC7151}",
                           "{091f7a26-1c1f-4948-904b-e6e3a8a771d5}")
        validator = create("{8CA3E215-F728-4CF3-8CDD-88AF917587A1}",
                           "{A6E82BD2-1FD7-4826-9811-2857E797F49A}")

        def pinned(data, encoding):
            p = ptr()
            code = _vcall(utils, 4, hr, ptr, u32, u32, out)(
                utils, C.cast(data, ptr), len(data), encoding, C.byref(p))
            if code != 0 or not p:
                raise ValueError(f"CreateBlobFromPinned failed: 0x{code & 0xffffffff:08x}")
            return keep(p)

        text = source.encode("utf-8")
        assembled = result("assembly", _vcall(assembler, 3, hr, ptr, out),
                           assembler, pinned(text, 65001))
        if root_signature is not None:
            builder = create("{94134294-411F-4574-B4D0-8741E25240D2}",
                             "{334b1f50-2292-4b35-99a1-25588d8c17fe}")
            if _vcall(builder, 3, hr, ptr)(builder, pinned(assembled, 0)) != 0:
                raise ValueError("cannot load assembled container")
            if _vcall(builder, 4, hr, u32, ptr)(
                    builder, int.from_bytes(b"RTS0", "little"), pinned(root_signature, 0)) != 0:
                raise ValueError("cannot preserve original embedded root signature")
            assembled = result("root-signature serialization", _vcall(builder, 6, hr, out), builder)
        return result("DXIL validation", _vcall(validator, 3, hr, ptr, u32, out),
                      validator, pinned(assembled, 0), 0)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--module-only", action="store_true",
                        help="diagnostic only: validate without the original embedded root signature")
    parser.add_argument("--cache", type=Path, help="publish a validated replacement with the original bindings")
    parser.add_argument("dump", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if args.module_only and args.cache:
        parser.error("module-only output cannot be published")
    shader = args.dump.read_bytes()
    dxil = pso_cache.parse_container(shader)
    if dxil["profile"] != "cs_6_5":
        parser.error("expected a cs_6_5 container")
    compiler = Dxc()
    dis = run([Path(compiler.path).with_name("dxc.exe"), "-dumpbin", args.dump])
    if dis["exit"]:
        parser.error(dis["first_line"])
    root = None if args.module_only else dxil["parts"].get("RTS0")
    root_bytes = shader[root["offset"]:root["offset"] + root["length"]] if root else None
    try:
        if args.cache and root_bytes is None:
            raise ValueError("publication requires a verified embedded root signature")
        if root_bytes is not None:
            root_bytes = desktop_root(root_bytes)
        replacement = assemble_and_validate(lower_ir(dis["stdout"]), compiler, root_bytes)
    except ValueError as exc:
        parser.exit(1, f"{args.dump.name}: {exc}\n")
    valid = pso_cache.validate_dxil(replacement, expect_profile="cs_6_5")
    if not valid["valid"]:
        parser.exit(1, f"{args.dump.name}: {valid['errors']}\n")
    if root_bytes is not None:
        part = pso_cache.parse_container(replacement)["parts"].get("RTS0")
        if not part or replacement[part["offset"]:part["offset"] + part["length"]] != root_bytes:
            parser.exit(1, "validated replacement did not preserve the normalized root signature\n")
    args.output.write_bytes(replacement)
    if args.cache:
        written = pso_cache.write_entry(args.cache, hashlib.sha256(shader).hexdigest(),
                                        replacement, "cs_6_5", container=shader)
        if not written["written"]:
            parser.exit(1, f"{written['reason']}\n")


if __name__ == "__main__":
    main()
