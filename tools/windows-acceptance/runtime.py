"""Summarize the authored runtime phases from local receipts."""
from __future__ import annotations

import argparse
import json
from pathlib import Path


RECEIPTS = {
    "content_lookup": ("content-lookup.json", "vice.content-lookup/1"),
    "presentation": ("presentation/presentation.json", "vikit/presentation-acceptance/1"),
    "asset_draw": ("asset-draw/summary.json", "vice.asset-draw/1"),
    "streaming_audio": ("streaming-audio/summary.json", "vice.streaming-audio/1"),
}


def check_lookup(data: dict) -> str:
    phases = ["mount", "resolve", "read", "validate", "unload"]
    cases = {case["alias"]: case for case in data["cases"]}
    if (data["mode"] != "package" or len(data["topology"]) != 4
            or set(cases) != {"ui/file", "terrain/dictionary", "audio/bank"}
            or any(case["trace"] != phases for case in cases.values())
            or cases["terrain/dictionary"]["detail"]["models_gated"] < 1):
        raise ValueError("incomplete package lookup witnesses")
    return "3 package lookups completed using authored aliases; 4 stored XML records"


def check_presentation(data: dict) -> str:
    rows = {row["scenario"]: row for row in data["scenarios"]}
    if data["mode"] != "guest-loader" or set(rows) != {"hardware", "warp", "bad-buffer"}:
        raise ValueError("expected all three guest-loader scenarios")
    if any(row["status"] != "pass" or row["guest_returned_as_expected"] is not True for row in rows.values()):
        raise ValueError("a guest presentation scenario failed")
    for name in ("hardware", "warp"):
        trace = rows[name]["trace"]
        if (trace["frames_presented"] != 4 or trace["input_messages"] != 1
                or trace["resize_buffers"] != 1 or trace["teardown_clean"] is not True
                or trace["software_adapter"] is not (name == "warp")):
            raise ValueError("missing presentation, input, resize or teardown evidence")
    negative = rows["bad-buffer"]["trace"]
    if negative["frames_presented"] or negative["first_failure"]["stage"] != "swapchain_buffer":
        raise ValueError("missing out-of-range swap-chain buffer refusal")
    return "4 hardware and 4 WARP presents; resize, posted input, and named swap-chain refusal"


def check_asset_draw(data: dict) -> str:
    cases = data["cases"]
    if set(cases) != {"terrain", "prop", "skinned"}:
        raise ValueError("expected terrain, prop and skin-family preview cases")
    for case in cases.values():
        trace = case["present"]["trace"]
        if (case["status"] != "pass" or trace["frames_presented"] != 4 or trace["drawn_pixels"] <= 0
                or trace["teardown_clean"] is not True):
            raise ValueError("asset preview did not present and read back")
    terrain = cases["terrain"]
    crosscheck = terrain["package_mesh_crosscheck"]
    if (not terrain["texture_changed_readback"] or not cases["prop"]["placement_rotation_max_delta"]
            or crosscheck["indices_match"] is not True or not 0 <= crosscheck["max_position_delta_m"] <= 0.002):
        raise ValueError("missing terrain mesh/texture control or rotation witness")
    return "3 authored preview draws; terrain texture changed readback; native shader and skin binding remain open"


def check_streaming_audio(data: dict) -> str:
    runs = data["runs"]
    if len(runs) < 2 or len(data["provenance"]["streams"]) < 1:
        raise ValueError("expected repeat runs and verified PCM provenance")
    for run in runs:
        fence = run["fence_progress"]
        resources = run["streaming"]["resource_counts"]
        if (not run["audio_transition_overlap"] or not run["tile_change_frames"]
                or fence["last_submitted"] <= fence["first_submitted"]
                or fence["last_completed"] < fence["last_submitted"]
                or any(resources["post_teardown_" + name] != 0 for name in ("chunks", "buffers", "bytes"))):
            raise ValueError("missing audio overlap, fence progress or zero-resource teardown")
    return f"{len(runs)} repeat runs with audio progressing across cell changes and zero live terrain resources"


CHECKS = dict(zip(RECEIPTS, (check_lookup, check_presentation, check_asset_draw, check_streaming_audio)))


def assess(baseline: Path) -> dict:
    tracks = {}
    for name, (relative, schema) in RECEIPTS.items():
        path = baseline / relative
        status = "pending"
        detail = "No local receipt"
        if path.is_file():
            try:
                data = json.loads(path.read_text(encoding="utf-8"))
                if data["schema"] != schema or data["status"] != "pass":
                    raise ValueError("unexpected receipt schema or failing receipt")
                detail = CHECKS[name](data)
                status = "pass"
            except (OSError, KeyError, ValueError, TypeError) as exc:
                status, detail = "fail", str(exc)
        tracks[name] = {"status": status, "detail": detail, "source": str(path)}
    statuses = {item["status"] for item in tracks.values()}
    status = "fail" if "fail" in statuses else "pending" if "pending" in statuses else "pass"
    return {"schema": "vice.runtime-acceptance/1", "status": status, "tracks": tracks,
            "scope": "authored runtime and local package witnesses"}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    baseline = args.baseline.resolve()
    result = assess(baseline)
    text = json.dumps(result, indent=2) + "\n"
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(text, encoding="utf-8")
    print(text, end="")
    return 0 if result["status"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())
