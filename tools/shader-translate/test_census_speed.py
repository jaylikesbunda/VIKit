"""Controls for the fast shader-census iteration loop.

These tests are synthetic: they never open the shader archive or the LLVM
corpus.  They pin the properties that make a targeted, parallel census
trustworthy:

  * a parallel run returns records in exactly the same order as a serial run,
    even when the workers finish out of order;
  * ``--only-family`` / ``--only-blockers`` select programs from a prior census
    and fall back to a full scan without one;
  * ``--reuse`` keeps completed programs while sources and inputs match and
    rotates stale data aside when a tool source or program input changes;
  * the delta report counts tier moves and blocker movement, restricted to the
    programs the current run actually looked at.
"""
from __future__ import annotations

import json
import sys
import tempfile
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import blocker_census as census  # noqa: E402
import census_diff  # noqa: E402


# --- picklable worker helpers (spawn re-imports this module by name) ---------

def _double(task):
    value, _delay = task
    return {"sha256": f"{value:04d}", "value": value * 2}


def _slow_double(task):
    value, delay = task
    time.sleep(delay)
    return {"sha256": f"{value:04d}", "value": value * 2}


def _noop_init(*_args):
    pass


def _failing_worker(task):
    if task[0] == 2:
        raise RuntimeError("boom")
    return _double(task)


def _failing_fallback(task, error):
    return {"sha256": f"{task[0]:04d}", "value": f"error: {error}"}


class ParallelDeterminismTests(unittest.TestCase):
    def test_parallel_matches_serial(self):
        tasks = [(n, 0.0) for n in range(24)]
        serial = []
        census.run_ordered(tasks, 1, _double, serial.append, initializer=_noop_init)
        for jobs in (2, 4):
            got = []
            census.run_ordered(tasks, jobs, _double, got.append,
                               initializer=_noop_init)
            self.assertEqual(got, serial, f"jobs={jobs} changed the result set")
        self.assertEqual([r["sha256"] for r in serial],
                         [f"{n:04d}" for n in range(24)])

    def test_order_is_task_order_even_when_workers_finish_out_of_order(self):
        # First task sleeps longest, so completion order is reversed.
        tasks = [(n, 0.05 * (6 - n)) for n in range(6)]
        got = []
        census.run_ordered(tasks, 3, _slow_double, got.append,
                           initializer=_noop_init)
        self.assertEqual([r["sha256"] for r in got],
                         [f"{n:04d}" for n in range(6)])

    def test_worker_failure_becomes_a_record_and_keeps_order(self):
        got = []
        census.run_ordered([(n, 0.0) for n in range(5)], 2,
                           _failing_worker, got.append,
                           initializer=_noop_init, fallback=_failing_fallback)
        self.assertEqual([r["sha256"] for r in got],
                         [f"{n:04d}" for n in range(5)])
        self.assertIn("boom", got[2]["value"])


class FamilySelectionTests(unittest.TestCase):
    def setUp(self):
        self.rows = {"a": {}, "b": {}, "c": {}, "d": {}}
        self.prior = {
            "a": {"blockers": {"decode VOP1 0x35"}},
            "b": {"blockers": {"descriptor dynamic soffset"}},
            "c": {"blockers": {"decode VOP2 0x3", "lds ds_write2_b32"}},
            "d": {"blockers": set()},
        }

    def test_no_filter_selects_everything(self):
        self.assertEqual(census.select_programs(self.rows, self.prior),
                         ["a", "b", "c", "d"])

    def test_family_prefix_selects_affected_subset(self):
        self.assertEqual(census.select_programs(self.rows, self.prior,
                                                ["decode VOP1"]), ["a"])
        self.assertEqual(census.select_programs(self.rows, self.prior,
                                                ["decode"]), ["a", "c"])
        self.assertEqual(census.select_programs(self.rows, self.prior,
                                                ["lds"]), ["c"])

    def test_family_is_a_token_boundary_not_a_substring(self):
        # "decode VOP" must not match "decode VOP1 0x35" as a family prefix.
        self.assertEqual(census.select_programs(self.rows, self.prior,
                                                ["decode VOP"]), [])

    def test_explicit_blocker_keys_select_exact_programs(self):
        self.assertEqual(census.select_programs(
            self.rows, self.prior, blockers=["descriptor dynamic soffset"]), ["b"])
        self.assertEqual(census.select_programs(
            self.rows, self.prior, blockers=["decode VOP1 0x35"]), ["a"])

    def test_multiple_filters_are_unions(self):
        self.assertEqual(census.select_programs(
            self.rows, self.prior, ["decode VOP1", "lds"]), ["a", "c"])

    def test_missing_prior_falls_back_to_full_scan(self):
        self.assertEqual(census.select_programs(self.rows, None, ["decode"]),
                         ["a", "b", "c", "d"])

    def test_blocker_family_mapping(self):
        self.assertEqual(census.blocker_family("decode VOP1 0x35"), "decode VOP1")
        self.assertEqual(census.blocker_family("decode operand 0xe9"), "decode operand")
        self.assertEqual(census.blocker_family("descriptor dynamic soffset"),
                         "descriptor")
        self.assertEqual(census.blocker_family("lowering modifiers on v_mul"),
                         "lowering")
        self.assertEqual(census.blocker_family("lds ds_write2_b32"), "lds")

    def test_prior_loading_unions_both_tiers_and_reads_documents(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            checkpoint = root / "checkpoints.jsonl"
            checkpoint.write_text("\n".join(json.dumps(item) for item in (
                {"sha256": "a",
                 "strict": {"blockers": {"decode VOP1 0x35": {"count": 1}}},
                 "experimental": {"blockers": {"decode VOP1 0x36": {"count": 1}}}},
                {"sha256": "b", "strict": {"blockers": {}},
                 "experimental": {"blockers": {"descriptor dynamic soffset":
                                               {"count": 1}}}},
            )) + "\n", encoding="utf-8")
            prior = census.load_prior_records(checkpoint)
            self.assertEqual(prior["a"]["blockers"],
                             {"decode VOP1 0x35", "decode VOP1 0x36"})
            self.assertEqual(prior["b"]["blockers"], {"descriptor dynamic soffset"})

            doc = root / "census-strict.json"
            doc.write_text(json.dumps({"records": [
                {"sha256": "c", "blockers": {"lds ds_write2_b32": {"count": 1}}}]}),
                encoding="utf-8")
            self.assertEqual(census.load_prior_records(doc)["c"]["blockers"],
                             {"lds ds_write2_b32"})


class ReuseTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name) / "checkpoint"
        self.rows = {"a": {"payload_offset": "0x1"}, "b": {"payload_offset": "0x2"}}

    def tearDown(self):
        self.tmp.cleanup()

    @staticmethod
    def identity(tools=None, inputs=None, limit=0, families=()):
        sources = {
            "C:/tools/blocker_census.py": "tool-1",
            "C:/tools/rdna2.py": "tool-2",
            "C:/inputs/programs.tsv": "input-1",
        }
        sources.update(tools or {})
        sources.update(inputs or {})
        return {
            "schema": 1,
            "sources": sources,
            "archive": {"path": "C:/inputs/a.rpf", "size": 1, "mtime_ns": 2},
            "llvm": {"path": "C:/inputs/l.jsonl", "size": 1, "mtime_ns": 3},
            "limit": limit,
            "selection": {"families": list(families), "blockers": []},
            "permissive_validation": {"enabled": False, "tool": None},
        }

    def item(self, sha):
        rec = {"sha256": sha, "offset": self.rows[sha]["payload_offset"],
               "blockers": {}, "incomplete_reasons": [], "admission": "strict"}
        return {"sha256": sha, "strict": rec, "experimental": dict(rec)}

    def seed(self):
        c = census.Checkpoint(self.dir, self.identity(), self.rows)
        c.append(self.item("a"))
        c.append(self.item("b"))
        c.close()

    def test_same_identity_resumes(self):
        self.seed()
        c = census.Checkpoint(self.dir, self.identity(), self.rows, reuse=True)
        self.assertEqual(set(c.completed), {"a", "b"})
        c.close()

    def test_reuse_tolerates_run_setting_changes(self):
        self.seed()
        c = census.Checkpoint(self.dir, self.identity(limit=10, families=["decode"]),
                              self.rows, reuse=True)
        self.assertEqual(set(c.completed), {"a", "b"})
        c.close()

    def test_changed_tool_source_invalidates_and_keeps_stale_copy(self):
        self.seed()
        c = census.Checkpoint(
            self.dir, self.identity(tools={"C:/tools/rdna2.py": "tool-2-new"}),
            self.rows, reuse=True)
        self.assertEqual(set(c.completed), set())
        c.close()
        stale = list(self.dir.glob("checkpoints.stale-*.jsonl"))
        self.assertEqual(len(stale), 1)
        self.assertEqual(len(stale[0].read_text(encoding="utf-8").splitlines()), 2)

    def test_changed_input_invalidates(self):
        self.seed()
        c = census.Checkpoint(
            self.dir, self.identity(inputs={"C:/inputs/programs.tsv": "input-2"}),
            self.rows, reuse=True)
        self.assertEqual(set(c.completed), set())
        c.close()
        self.assertTrue(list(self.dir.glob("manifest.stale-*.json")))

    def test_changed_validation_settings_invalidate(self):
        self.seed()
        changed = self.identity()
        changed["permissive_validation"] = {"enabled": True, "tool": "dxc"}
        c = census.Checkpoint(self.dir, changed, self.rows, reuse=True)
        self.assertEqual(set(c.completed), set())
        c.close()

    def test_without_reuse_a_different_identity_is_refused(self):
        self.seed()
        with self.assertRaisesRegex(ValueError, "identity differs"):
            census.Checkpoint(self.dir, self.identity(limit=10), self.rows)

    def test_reuse_ignores_records_outside_the_current_program_set(self):
        # A narrower --limit keeps the extra on-disk records for a later run.
        self.seed()
        c = census.Checkpoint(self.dir, self.identity(limit=1),
                              {"a": {"payload_offset": "0x1"}}, reuse=True)
        self.assertEqual(set(c.completed), {"a"})
        c.close()
        # The ignored record is still on disk for the next run.
        c = census.Checkpoint(self.dir, self.identity(), self.rows, reuse=True)
        self.assertEqual(set(c.completed), {"a", "b"})
        c.close()

    def test_in_scope_record_with_wrong_offset_is_still_refused(self):
        self.seed()
        with self.assertRaisesRegex(ValueError, "invalid strict checkpoint record"):
            census.Checkpoint(self.dir, self.identity(),
                              {"a": {"payload_offset": "0x9"},
                               "b": {"payload_offset": "0x2"}}, reuse=True)

    def test_split_identity_separates_tools_from_inputs(self):
        tools, inputs = census.split_identity(self.identity())
        self.assertEqual(set(tools), {"C:/tools/blocker_census.py", "C:/tools/rdna2.py"})
        self.assertIn("C:/inputs/programs.tsv", inputs)
        self.assertIn("archive", inputs)
        self.assertIn("llvm", inputs)


def record(sha, admission=None, permissive=False, blockers=(), incomplete=False):
    return {"sha256": sha, "offset": f"0x{sha}", "name": f"n{sha}",
            "admission": admission, "permissive": permissive,
            "blockers": {key: {"count": 1} for key in blockers},
            "incomplete_reasons": ["reason"] if incomplete else []}


class DeltaReportTests(unittest.TestCase):
    def setUp(self):
        self.baseline = {"records": [
            record("a", "strict"),
            record("b", permissive=True, blockers=["decode VOP1 0x35"]),
            record("c", permissive=True, blockers=["decode VOP1 0x35"], incomplete=True),
            record("z", "strict"),  # outside the current selection
        ]}
        self.current = {"records": [
            record("a", "strict"),
            record("b", "strict"),
            record("c", permissive=True, blockers=["descriptor dynamic soffset"],
                   incomplete=True),
        ]}

    def test_tier_deltas_are_restricted_to_current_programs(self):
        cmp = census_diff.compare_docs(self.baseline, self.current)
        self.assertEqual(cmp["compared_programs"], 3)
        self.assertEqual(cmp["baseline_outside_current"], 1)
        self.assertEqual(cmp["tiers"]["strict"],
                         {"baseline": 1, "current": 2, "delta": 1})
        self.assertEqual(cmp["tiers"]["permissive"]["delta"], -1)
        self.assertEqual(cmp["improved"], 1)
        self.assertEqual(cmp["regressed"], 0)
        self.assertEqual(cmp["tier_transitions"], {"permissive -> strict": 1})

    def test_blocker_movement_lists_resolved_and_introduced(self):
        cmp = census_diff.compare_docs(self.baseline, self.current)
        movement = cmp["blocker_program_counts"]
        self.assertEqual(movement["resolved"], ["decode VOP1 0x35"])
        self.assertEqual(movement["introduced"], ["descriptor dynamic soffset"])
        self.assertEqual(movement["changed"]["decode VOP1 0x35"],
                         {"baseline": 2, "current": 0, "delta": -2})
        # c keeps its tier but its representative blocker moved.
        self.assertIn("decode VOP1 0x35 -> descriptor dynamic soffset",
                      cmp["blocker_transitions"])

    def test_incomplete_and_decodable_deltas(self):
        cmp = census_diff.compare_docs(self.baseline, self.current)
        self.assertEqual(cmp["incomplete"], {"baseline": 1, "current": 1, "delta": 0})
        self.assertEqual(cmp["permissive_total"],
                         {"baseline": 2, "current": 1, "delta": -1})

    def test_moved_program_details(self):
        cmp = census_diff.compare_docs(self.baseline, self.current)
        moved = {entry["sha256"]: entry for entry in cmp["programs_moved"]}
        self.assertEqual(set(moved), {"b"})
        self.assertEqual(moved["b"]["baseline_tier"], "permissive")
        self.assertEqual(moved["b"]["current_tier"], "strict")

    def test_identical_documents_have_no_deltas(self):
        cmp = census_diff.compare_docs(self.current, self.current)
        self.assertEqual(cmp["improved"], 0)
        self.assertEqual(cmp["regressed"], 0)
        self.assertEqual(cmp["blocker_program_counts"]["changed"], {})
        self.assertEqual(cmp["tier_transitions"], {})

    def test_format_compare_summarises_without_the_giant_json(self):
        cmp = census_diff.compare_docs(self.baseline, self.current)
        lines = census_diff.format_compare(cmp)
        text = "\n".join(lines)
        self.assertIn("compared 3 programs", text)
        self.assertIn("strict 1 -> 2 (+1)", text)
        self.assertIn("programs moved: 1 improved, 0 regressed", text)
        self.assertIn("resolved blockers", text)


if __name__ == "__main__":
    unittest.main()
