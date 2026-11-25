import importlib.util
import math
from pathlib import Path
import tempfile
import unittest

spec=importlib.util.spec_from_file_location('candidates',Path(__file__).with_name('candidates.py'))
m=importlib.util.module_from_spec(spec); spec.loader.exec_module(m)

class CandidateTests(unittest.TestCase):
    def test_quaternion_gate(self):
        self.assertTrue(m.quaternion_ok((0,0,math.sin(.2),math.cos(.2))))
        self.assertFalse(m.quaternion_ok((0,0,0,1)))
        self.assertFalse(m.quaternion_ok((0,0,1,1)))
        self.assertFalse(m.quaternion_ok((0,0,float('nan'),1)))

    def test_named_absent_states(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td); join=root/'join.tsv'; join.write_text('method\tarch_name\tarch_hash\tmodel_hash\n')
            resources=root/'resources.jsonl'; resources.write_text('')
            self.assertEqual(m.find_prop(root,join,root/'unused.json')['status'],'no_direct_named_prop')
            skin=m.find_skinned(root,resources)
            self.assertEqual(skin['status'],'no_gated_skin_family_candidate')
            self.assertEqual(skin['bone_binding']['status'],'unverified_skeleton_and_weights')

    def test_archive_escape(self):
        with tempfile.TemporaryDirectory() as td:
            with self.assertRaises(ValueError): m.archive_path(td,'../outside')

if __name__=='__main__': unittest.main()
