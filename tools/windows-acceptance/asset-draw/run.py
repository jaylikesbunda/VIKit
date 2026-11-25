"""Run a bounded, local package-to-present D3D12 witness."""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import struct
import sys

import numpy as np
from PIL import Image


HERE = Path(__file__).resolve().parent
TOOLS = HERE.parents[1]
sys.path.insert(0, str(TOOLS / "model-decode"))
import rsclib


def read_json(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


def staged_file(root: Path, path: str) -> Path:
    candidate = (root / path).resolve()
    if not candidate.is_relative_to(root.resolve()) or not candidate.is_file():
        raise ValueError(f"invalid or missing preview file: {path}")
    return candidate


def model_from_package(package: Path, archive: str, offset: int, index: int, expected_hash: int):
    archive_path = (package / archive).resolve()
    if not archive_path.is_relative_to(package.resolve()) or archive_path.suffix.lower() != ".rpf":
        raise ValueError("model archive must be an RPF inside the package")
    body = rsclib.carve(str(archive_path), offset)
    hashes, records = rsclib.dictionary(body)
    if not 0 <= index < len(records) or hashes[index] != expected_hash:
        raise ValueError("model dictionary identity differs from the receipt")
    record = records[index]
    gate = rsclib.gate_model(body, record)
    return body, record, gate


def read_lod0(body, record):
    positions, topology, material_indices = [], [], []
    vertex_base = 0
    for geom in rsclib.geometries(body, record)["geometries"]:
        decoded = rsclib.read_geometry_any(body, geom)
        start = decoded["topo_offset"]
        packed = body.gfx[start:start + decoded["topo_bytes"]]
        faces, _ = rsclib.decode_faces(packed, decoded["vertices"])
        topology.append(np.asarray(faces, dtype=np.int64).reshape(-1) + vertex_base)
        positions.append(decoded["positions"])
        material_indices.append(geom.get("material_index"))
        vertex_base += decoded["vertices"]
    return np.concatenate(positions), np.concatenate(topology), material_indices


def project(points: np.ndarray, terrain: bool) -> np.ndarray:
    # A bounded preview camera for a single asset.
    x, y, z = points.T
    if terrain:
        screen = np.column_stack((x, y))
    else:
        screen = np.column_stack((0.82 * x - 0.57 * y, z - 0.20 * (x + y)))
    low, high = screen.min(axis=0), screen.max(axis=0)
    size = float((high - low).max())
    if size <= 0 or not np.isfinite(screen).all():
        raise ValueError("empty or nonfinite projected geometry")
    screen = (screen - (low + high) / 2) * (1.54 / size)
    return np.column_stack((screen, np.full(len(screen), 0.5)))


def write_vpm(path: Path, clip: np.ndarray, uv: np.ndarray, indices: np.ndarray,
              width: int, height: int, rgba: bytes) -> str:
    if not len(indices) or len(indices) > 300000 or len(indices) % 3:
        raise ValueError("invalid triangle list size")
    if int(indices.min()) < 0 or int(indices.max()) >= len(clip):
        raise ValueError("draw has an out-of-range vertex index")
    attributes = np.column_stack((clip, uv))
    payload = (struct.pack("<4sIII", b"VPM1", len(indices), width, height)
               + attributes[indices].astype("<f4").tobytes() + rgba)
    path.write_bytes(payload)
    return hashlib.sha256(payload).hexdigest()


def verify_terrain_read(package: Path, case: dict) -> dict:
    if "read" not in case:
        return {"status": "legacy_unverified"}
    read = case["read"]
    extent = case["extent"]
    if extent["path"] != "levels.rpf" or extent["offset"] != case["detail"]["offset"]:
        raise ValueError("terrain lookup extent is not the dictionary offset in levels.rpf")
    if (read["requested_bytes"] != 32 or read["actual_bytes"] != 32
            or extent["bytes_read"] != 32):
        raise ValueError("terrain lookup read is not a bounded 32-byte extent")
    archive = (package / extent["path"]).resolve()
    package_root = package.resolve()
    if not archive.is_relative_to(package_root) or not archive.is_file():
        raise ValueError("terrain lookup archive is missing or escapes the package")
    with archive.open("rb") as stream:
        stream.seek(extent["offset"])
        data = stream.read(32)
    if len(data) != 32 or hashlib.sha256(data).hexdigest() != read["sha256"]:
        raise ValueError("terrain lookup read digest mismatch")
    return {"status": "verified", "requested_bytes": read["requested_bytes"],
            "actual_bytes": read["actual_bytes"], "sha256": read["sha256"]}


def terrain_inputs(package: Path, lookup: Path, preview: Path):
    witness = read_json(lookup)
    if witness.get("schema") != "vice.content-lookup/1" or witness.get("mode") != "package" or witness.get("status") != "pass":
        raise ValueError("expected a passing package content-lookup receipt")
    case, = [item for item in witness["cases"] if item["alias"] == "terrain/dictionary"]
    offset = case["detail"]["offset"]
    index = case["detail"]["placement_model_index"]
    if case["trace"] != ["mount", "resolve", "read", "validate", "unload"]:
        raise ValueError("incomplete content lookup trace")
    lookup_read = verify_terrain_read(package, case)

    scene = read_json(preview / "scene.json")
    row, = [item for item in scene["drawables"] if int(item["dict_entry"], 0) == offset
            and item["model_index"] == index and item["render"]]
    model_hash = int(row["archetype_hash"], 16)
    body, record, gate = model_from_package(package, "levels.rpf", offset, index, model_hash)
    mesh = staged_file(preview, row["mesh"]).read_bytes()
    tag, vertex_count, index_count = struct.unpack_from("<4sII", mesh)
    if tag != b"SCH1" or len(mesh) != 12 + 32 * vertex_count + 4 * index_count:
        raise ValueError("invalid preview mesh extent")
    if (vertex_count, index_count) != (row["vertices"], row["triangles"] * 3):
        raise ValueError("preview mesh counts differ from placement receipt")
    positions, topology, material_indices = read_lod0(body, record)
    if (vertex_count, index_count) != (len(positions), len(topology)):
        raise ValueError("preview mesh counts differ from package LOD0")
    vertices = np.frombuffer(mesh, dtype="<f4", count=vertex_count * 8, offset=12).reshape(-1, 8)
    indices = np.frombuffer(mesh, dtype="<u4", count=index_count, offset=12 + 32 * vertex_count)
    if not np.array_equal(indices, topology):
        raise ValueError("preview mesh indices differ from package LOD0")
    if not np.allclose(row["rotation"], [0, 0, 0, 1], rtol=0, atol=1e-3):
        raise ValueError("terrain witness requires the verified axis-aligned placement")
    position_delta = float(np.max(np.abs(vertices[:, :3] - (positions + row["pos"]))))
    # The scene writes float32 positions and the preview rounds its placement to millimeters.
    if not np.isfinite(position_delta) or position_delta > 0.002:
        raise ValueError("preview mesh positions differ from the placed package LOD0")

    material, = row["materials"]
    slot, = [item for item in material["slots"]
             if item["name"] == "diffusetex" and item["status"] == "verified"]
    page = slot["texture"]
    png = staged_file(preview, "textures/" + page["png"])
    if hashlib.sha256(png.read_bytes()).hexdigest() != page["png_sha256"]:
        raise ValueError("decoded PNG differs from the stored texture digest")
    with Image.open(png) as image:
        width, height = image.size
        if (width, height) != (page["width"], page["height"]) or not (1 <= width <= 2048 and 1 <= height <= 2048):
            raise ValueError("unsupported or mismatched preview texture dimensions")
        rgba = image.convert("RGBA").tobytes()

    detail = {
        "lookup_receipt": str(lookup), "lookup_trace": case["trace"],
        "lookup_read": lookup_read,
        "archive": "levels.rpf", "offset": offset, "model_index": index, "model_hash": f"{model_hash:08x}",
        "placement": row["id"], "placement_rotation": row["rotation"], "validated_lod": 0,
        "structural_gate": gate, "vertex_decl": "SCH1 positions and UVs repacked as float3+float2",
        "material_indices": material_indices, "preview_mesh_sha256": hashlib.sha256(mesh).hexdigest(),
        "package_mesh_crosscheck": {"indices_match": True, "max_position_delta_m": position_delta},
        "material": {key: material[key] for key in ("effect", "effect_hash", "offset")},
        "sampled_slot": {"name": slot["name"], "key": slot["key"], "shard": page["shard"],
                         "ordinal": page["ordinal"], "decoded_png_sha256": page["png_sha256"]},
        "other_slots": [{"name": item["name"], "status": item["status"]} for item in material["slots"]
                        if item is not slot],
        "substitutions": ["AUTHORED_PREVIEW_SHADER", "FIRST_DIFFUSE_SLOT_ONLY", "AUTHORED_PREVIEW_CAMERA"],
        "native_pipeline": "pending: material-to-shipped-raster-variant and multi-layer semantics",
    }
    return detail, project(vertices[:, :3], terrain=True), vertices[:, 6:8], indices, width, height, rgba


def load_presenter():
    spec = importlib.util.spec_from_file_location("vice_present_adapter", HERE.parent / "presentation" / "run.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def draw_terrain(args, presenter, guest: Path, out: Path) -> dict:
    detail, clip, uv, indices, width, height, rgba = terrain_inputs(args.package, args.lookup, args.preview)
    asset = out / "terrain.vpm"
    control = out / "terrain-white-control.vpm"
    detail["asset_sha256"] = write_vpm(asset, clip, uv, indices, width, height, rgba)
    write_vpm(control, clip, uv, indices, 1, 1, b"\xff\xff\xff\xff")
    draw = presenter.run_fixture(guest, args.adapter, out / "terrain", False, asset)
    negative = presenter.run_fixture(guest, args.adapter, out / "terrain-control", False, control)
    affected_texture = draw["trace"].get("readback_hash") != negative["trace"].get("readback_hash")
    texture_upload = draw["trace"].get("asset_upload_completed") is True
    control_upload = negative["trace"].get("asset_upload_completed") is True
    passed = (draw["status"] == negative["status"] == "pass" and affected_texture
              and draw["trace"]["asset_vertices"] == len(indices)
              and texture_upload and control_upload)
    detail.update({"status": "pass" if passed else "fail", "present": draw,
                   "white_texture_control": negative, "texture_changed_readback": affected_texture,
                   "texture_upload_completed": texture_upload,
                   "control_texture_upload_completed": control_upload})
    return detail


def rotate_preview(points: np.ndarray, placement: dict) -> np.ndarray:
    q = np.asarray(placement["stored_quaternion_xyzw"], dtype=float)
    if not np.isfinite(q).all() or not np.isclose(np.linalg.norm(q), 1.0, atol=1e-3):
        raise ValueError("invalid stored placement quaternion")
    q /= np.linalg.norm(q)
    # The layout evidence describes an inverse rotation. Conjugation is
    # a documented preview convention until compared with the title.
    axis = -q[:3]
    delta = 2 * np.cross(axis, points)
    return points + q[3] * delta + np.cross(axis, delta) + placement["position_xyz"]


def draw_candidate(kind: str, entry: dict, args, presenter, guest: Path, out: Path) -> dict:
    if "model" not in entry:
        return {"status": "pending", "candidate": entry}
    model = entry["model"]
    body, record, gate = model_from_package(args.package, model["archive"], model["entry"],
                                           model["model_index"], int(model["hash"], 16))
    vertices, indices, material_indices = read_lod0(body, record)
    placement = entry.get("placement")
    positional_delta = None
    if placement:
        placed = rotate_preview(vertices, placement)
        translated = vertices + placement["position_xyz"]
        positional_delta = float(np.linalg.norm(placed - translated, axis=1).max())
        if positional_delta <= 1e-5:
            raise ValueError("stored rotation had no measurable effect on the vertices")
        vertices = placed
    clip = project(vertices, terrain=False)
    uv = np.zeros((len(vertices), 2))
    asset = out / (kind + ".vpm")
    digest = write_vpm(asset, clip, uv, indices, 1, 1,
                       b"\xff\xc9\x4b\xff" if placement else b"\x81\xae\xef\xff")
    draw = presenter.run_fixture(guest, args.adapter, out / kind, False, asset)
    substitutions = ["AUTHORED_PREVIEW_SHADER", "FLAT_COLOR_SUBSTITUTE",
                     "UVS_UNUSED", "AUTHORED_PREVIEW_CAMERA"]
    substitutions.append("STORED_INVERSE_QUATERNION_PREVIEW" if placement else "UNPOSED_GEOMETRY")
    return {
        "status": draw["status"], "candidate": entry, "structural_gate": gate,
        "validated_lod": 0, "vertex_decl": "promoted positions and meshlet topology repacked as float3+float2",
        "material_indices": material_indices, "sampled_slot": None, "asset_sha256": digest,
        "placement_rotation_max_delta": positional_delta, "present": draw,
        "substitutions": substitutions,
        "native_pipeline": "pending: stored material and raster variant"
                           + (", quaternion convention" if placement else ", skeleton and blend binding"),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package", required=True, type=Path)
    parser.add_argument("--lookup", required=True, type=Path)
    parser.add_argument("--preview", required=True, type=Path)
    parser.add_argument("--candidates", type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--adapter", choices=("hardware", "warp"), default="hardware")
    args = parser.parse_args()
    out = args.out.resolve()
    if out.is_relative_to(args.package.resolve()):
        parser.error("--out must be outside the package")
    out.mkdir(parents=True, exist_ok=True)
    summary = {"schema": "vice.asset-draw/1", "status": "fail", "cases": {}}
    try:
        presenter = load_presenter()
        if not presenter.LOADER.is_file():
            raise ValueError("build the authored guest loader before running the asset witness")
        guest = presenter.compile_guest(out / "build")
        summary["cases"]["terrain"] = draw_terrain(args, presenter, guest, out)
        if args.candidates:
            candidates = read_json(args.candidates)
            if candidates.get("schema") != "vice.asset-candidates/1":
                raise ValueError("unrecognized asset candidate receipt")
            for kind in ("prop", "skinned"):
                summary["cases"][kind] = draw_candidate(kind, candidates[kind], args, presenter, guest, out)
        summary["status"] = "pass" if all(row["status"] == "pass" for row in summary["cases"].values()) else "fail"
    except Exception as exc:
        summary["error"] = str(exc)
        print(exc, file=sys.stderr)
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    print(out / "summary.json")
    return 0 if summary["status"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())
