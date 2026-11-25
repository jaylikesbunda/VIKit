import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location('streaming_audio', Path(__file__).with_name('run.py'))
m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)

class EvidenceTests(unittest.TestCase):
    def test_scope_and_reject_missing_overlap(self):
        keys = ('frame_marker','verified_chunks_loaded','boundary_crossings','streaming_transitions',
                'exact_phase_counts','post_teardown_zero','audio_voice','d3d12_validation')
        run = {'assertions':[{'name':k,'ok':True} for k in keys],
               'streaming':{'resource_counts':{'post_teardown_chunks':0,'post_teardown_buffers':0,'post_teardown_bytes':0}},
               'audio':{'finished':True,'callbacks':1,'queue_observation':'sampled'}, 'gpu':{},
               'mesh_timing':{'files':1,'bytes':12,'read_ms':1,'load_validate_ms':2,'stream_upload_cpu_ms':3}}
        frames = [dict(event='frame',frame=i,active_tiles='a' if i == 0 else 'b',
                       audio_zone='Z', audio_queue_polls=i+1,audio_played=i*10,
                       fence_submitted=i+1,fence_completed=i+1) for i in range(2)]
        with tempfile.TemporaryDirectory() as d:
            log=Path(d)/'log'; log.write_text('\n'.join(json.dumps(x) for x in frames))
            result=m.summarize(run,2,log)
            self.assertEqual(result['audio_transition_overlap'][0]['samples_after'],10)
            self.assertIsNone(result['underruns'])
            frames[1]['audio_played']=0
            log.write_text('\n'.join(json.dumps(x) for x in frames))
            with self.assertRaisesRegex(ValueError,'no sampled audio progress'):
                m.summarize(run,2,log)

if __name__ == '__main__': unittest.main()
