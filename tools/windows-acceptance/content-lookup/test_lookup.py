import importlib.util
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('content_lookup', Path(__file__).with_name('run.py'))
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

class ContentLookupTests(unittest.TestCase):
    def test_synthetic(self):
        r = mod.synthetic()
        self.assertEqual(r['trace'], ['mount','resolve','read','validate','unload'])
        self.assertTrue(all(v == 'pass' for v in r['controls'].values()))

    def test_async_success_and_late_cancel(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d)/'data'; p.write_bytes(b'0123456789')
            worker = mod.CancellableRead(p, 10)
            worker.start()
            self.assertTrue(worker.first_chunk.wait(5))
            worker.resume.set()
            self.assertEqual(worker.join(), 'ok')
            worker.cancel()
            self.assertEqual(worker.result, 'ok')
            self.assertEqual(worker.read_bytes, 10)

    def test_escape_and_invalid_range(self):
        with tempfile.TemporaryDirectory() as d:
            m = mod.Mount(d, [{'id':'x','path':'../outside','offset':0,'length':1},
                              {'id':'y','path':'x','offset':-1,'length':1}])
            with self.assertRaisesRegex(mod.LookupErrorCode, 'missing'):
                m.resolve('x')
            with self.assertRaisesRegex(mod.LookupErrorCode, 'invalid range'):
                m.resolve('y')

    def test_snapshot_mutation_and_duplicate_candidates(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root/'a.bin').write_bytes(b'aaaabbbb')
            rows = [{'id':'snap','path':'a.bin','offset':0,'length':4}]
            m = mod.Mount(root, rows)
            rows.append({'id':'snap','path':'a.bin','offset':4,'length':4})
            rows[0]['offset'] = 4
            rows[0]['length'] = 4
            self.assertEqual(m.read('snap'), b'aaaa')
            first = {'id':'dup','path':'a.bin','offset':0,'length':2}
            second = {'id':'dup','path':'a.bin','offset':2,'length':2}
            expected = tuple(sorted([(first['path'],first['offset'],first['length']),
                                     (second['path'],second['offset'],second['length'])]))
            for order in ([first,second],[second,first]):
                dup = mod.Mount(root, order)
                with self.assertRaises(mod.LookupErrorCode) as ctx:
                    dup.resolve('dup')
                self.assertEqual(str(ctx.exception), 'ambiguous')
                self.assertEqual(ctx.exception.candidates, expected)

if __name__ == '__main__':
    unittest.main()
