"""Promote completed Wave 1 component receipts to a local scan summary."""
from __future__ import annotations

import argparse
import json
from pathlib import Path


SCHEMA = "vice.wave1-acceptance/1"


def require(condition: bool, reason: str) -> None:
    if not condition:
        raise ValueError(reason)


def load(root: Path, relative: str) -> dict:
    value = json.loads((root / relative).read_text(encoding="utf-8-sig"))
    require(isinstance(value, dict), f"{relative}: expected object")
    return value


def shader(root: Path) -> dict:
    path = "shader/proof.json"
    data = load(root, path)
    require(data["status"] == "pass" and data["scope"] == "one shipped compute entry, authored input",
            "shipped shader differential proof incomplete")
    expected = {(adapter, w, h) for adapter in ("hardware", "warp")
                for w, h in ((16, 16), (24, 32))}
    found = set()
    for row in data["cases"]:
        w, h = row["grid"]
        found.add((row["adapter_request"], w, h))
        require(row["exact_texels"] == [w * h, w * h] and row["unique_output_texels"] > 1
                and row["wrong_srv"] == "t137 space1: PSO creation refused",
                f"shader output or wrong-binding control incomplete: {row['grid']}")
    require(found == expected and len(data["cases"]) == len(expected), "shader cohort incomplete")
    return {"status": "pass", "source": path, "programs": 1, "texels_per_adapter": 1024}


def dxr(root: Path) -> dict:
    cohorts = {"bounded": (320, 180), "heldout": (321, 181), "full": (640, 360)}
    for name, (w, h) in cohorts.items():
        path = f"dxr/{name}/tile-rays.json"
        data = load(root, path)
        checks = data["checks"]
        require(data["status"] == "PASS" and data["backend"] == "inline"
                and data["tlas_repeat_kind"] == "update" and data["instances"] == 39
                and data["rays"]["width"] == w and data["rays"]["height"] == h
                and data["agreement"]["hit_miss"] == {"agree": w * h, "total": w * h}
                and all(checks.get(key) is True for key in (
                    "all_mode_runs_pass", "hit_buffers_valid", "distance", "primitive_identity",
                    "instance_id", "instance_index", "tlas_repeat_identical", "teardown_zero",
                    "wrong_transform", "empty_tlas")),
                f"incomplete inline DXR proof: {name}")
    return {"status": "pass", "source": "dxr/full/tile-rays.json",
            "chunks": 39, "rays": 230400, "cohorts": len(cohorts)}


def content(root: Path) -> dict:
    path = "content/content-lookup.json"
    data = load(root, path)
    manifest = data["manifest"]
    cases = {row["alias"]: row for row in data["cases"]}
    require(data["status"] == "pass" and data["mode"] == "package"
            and manifest["schema"] == "vice.resource-manifest/1"
            and manifest["mount_precedence"] == "unknown" and len(data["topology"]) == 4
            and len(data["cases"]) == 3 and len(manifest["bindings"]) == 3
            and set(cases) == {"ui/file", "terrain/dictionary", "audio/bank"},
            "bounded package resource manifest incomplete")
    for row in cases.values():
        read = row["read"]
        require(read["actual_bytes"] == read["requested_bytes"] == row["extent"]["bytes_read"] > 0,
                f"read incomplete: {row['alias']}")
        require(len(bytes.fromhex(read["sha256"])) == 32, f"read digest missing: {row['alias']}")
    terrain_digest = cases["terrain/dictionary"]["read"]["sha256"]
    for adapter in ("hardware", "warp"):
        draw = load(root, f"content/{adapter}/summary.json")
        terrain = draw["cases"]["terrain"]
        trace = terrain["present"]["trace"]
        require(draw["status"] == terrain["status"] == "pass"
                and terrain["lookup_read"]["status"] == "verified"
                and terrain["lookup_read"]["sha256"] == terrain_digest
                and terrain["texture_upload_completed"] is True
                and terrain["control_texture_upload_completed"] is True
                and terrain["texture_changed_readback"] is True
                and trace["frames_presented"] == 4
                and trace["software_adapter"] is (adapter == "warp"),
                f"authored terrain read/upload/Present incomplete: {adapter}")
    return {"status": "pass", "source": path, "lookups": 3,
            "topology_records": 4, "presents_per_adapter": 4}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="local Wave 1 evidence directory")
    args = parser.parse_args()
    root = args.directory.resolve()
    try:
        tracks = {gate.__name__: gate(root) for gate in (content, shader, dxr)}
    except (OSError, ValueError, KeyError, TypeError) as exc:
        parser.exit(1, f"Wave 1 receipts not promoted: {exc}\n")
    summary = {"schema": SCHEMA, "status": "pass", "title_startup": "unverified", "tracks": tracks}
    # Publish only after every component gate has completed and passed.
    pending = root / "acceptance.pending"
    pending.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    pending.replace(root / "acceptance.json")
    print(f"3/3 Wave 1 witnesses; title startup unverified: {root / 'acceptance.json'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
