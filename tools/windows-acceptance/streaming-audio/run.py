#!/usr/bin/env python3
"""Verify local PCM provenance and repeat the combined scene/audio harness."""
from __future__ import annotations
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]

def sha(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b''):
            h.update(chunk)
    return h.hexdigest()

def bounded(root, rel):
    root = root.resolve(); path = (root / rel).resolve()
    if not path.is_relative_to(root) or not path.is_file():
        raise ValueError('missing or escaping scene asset: ' + str(rel))
    return path

def process(cmd, timeout=300):
    start = time.monotonic()
    p = subprocess.run([str(x) for x in cmd], capture_output=True, text=True,
                       errors='replace', timeout=timeout)
    elapsed = time.monotonic() - start
    if p.returncode:
        raise RuntimeError('command failed (%d): %s\n%s' % (p.returncode, cmd[0], (p.stdout+p.stderr)[-3000:]))
    return p.stdout + p.stderr, elapsed

def lookup_module():
    p = ROOT/'tools/windows-acceptance/content-lookup/run.py'
    spec = importlib.util.spec_from_file_location('content_lookup', p)
    module = importlib.util.module_from_spec(spec); spec.loader.exec_module(module)
    return module

def verify_audio(package, manifest_path, voiceprobe):
    manifest = json.loads(manifest_path.read_text(encoding='utf-8'))
    a = manifest['audio']; zones = a['zones']
    if a['source'] != 'audio.rpf' or a['codec'] != 'pcmf32' or not zones:
        raise ValueError('unsupported or empty scene audio provenance')
    offset = int(a['offset'], 0)
    lookup = lookup_module().Mount(package, [{'id':'audio/bank', 'path':a['source'], 'offset':offset, 'length':32}])
    try:
        if lookup.read('audio/bank')[:4] != b'ADAT':
            raise ValueError('audio census bank header mismatch')
    finally:
        lookup.unload()
    seen = set(); rows = []
    with tempfile.TemporaryDirectory(prefix='vice-audio-verify-') as td:
        for zone in zones:
            stream = int(zone['stream'])
            if stream in seen or not zone.get('zone'):
                raise ValueError('duplicate or unnamed audio zone')
            seen.add(stream)
            original = bounded(manifest_path.parent, zone['file'])
            generated = Path(td) / ('stream-%d.pcm' % stream)
            log, elapsed = process([voiceprobe, '--rpf', package/'audio.rpf', '--offset', a['offset'],
                                    '--stream', stream, '--codec', 'pcmf32', '--no-voice', '--dump-pcm', generated])
            actual = sha(original)
            if (not generated.is_file() or sha(generated) != actual or actual != zone['sha256']
                    or original.stat().st_size != zone['bytes'] or 'PASS decode-only' not in log):
                raise ValueError('fresh archive decode does not match scene PCM: ' + zone['zone'])
            if zone['bytes'] != zone['frames'] * zone['channels'] * 2:
                raise ValueError('scene PCM frame extent mismatch')
            rows.append({'zone':zone['zone'],'stream':stream,'sha256':actual,
                         'rate':zone['rate'],'channels':zone['channels'],'frames':zone['frames'],
                         'decode_seconds':round(elapsed, 6)})
    return {'archive':'audio.rpf','bank_offset':a['offset'],'codec':'pcmf32',
            'assignment':'authored camera quadrant; no event-to-bank binding proven','streams':rows}

def summarize(run, frames, log):
    checks = {x['name']: x['ok'] for x in run['assertions']}
    required = ('frame_marker','verified_chunks_loaded','boundary_crossings','streaming_transitions',
                'exact_phase_counts','post_teardown_zero','audio_voice','d3d12_validation')
    if not all(checks.get(k) is True for k in required):
        raise ValueError('scene assertions failed: '+str({k:checks.get(k) for k in required}))
    events = [json.loads(x) for x in log.read_text(encoding='utf-8').splitlines() if x.strip()]
    frame_rows = [x for x in events if x.get('event') == 'frame']
    if len(frame_rows) != frames or [x['frame'] for x in frame_rows] != list(range(frames)):
        raise ValueError('incomplete frame log')
    changes = [b['frame'] for a,b in zip(frame_rows,frame_rows[1:]) if a['active_tiles'] != b['active_tiles']]
    if not changes or any(not x.get('audio_zone') for x in frame_rows):
        raise ValueError('no logged tile change or audio zone')
    if any(x.get('fence_completed', -1) < x.get('fence_submitted', 0) for x in frame_rows):
        raise ValueError('GPU fence did not complete at a frame boundary')
    if any(frame_rows[i]['fence_submitted'] <= frame_rows[i-1]['fence_submitted'] for i in range(1, len(frame_rows))):
        raise ValueError('GPU fence sequence did not advance')
    overlap = []
    # Compare consecutive observed polls in one uninterrupted voice.
    prior = None
    for b in frame_rows:
        if prior and b['audio_zone'] != prior['audio_zone']:
            prior = None
        if not b['audio_queue_polls']:
            continue
        if prior and b['audio_queue_polls'] == prior['audio_queue_polls']:
            continue
        if prior:
            between = [n for n in changes if prior['frame'] < n <= b['frame']]
            if b['audio_played'] > prior['audio_played'] and between:
                overlap.append({'from_frame':prior['frame'],'to_frame':b['frame'],
                                'zone':b['audio_zone'],'samples_before':prior['audio_played'],
                                'samples_after':b['audio_played'],'tile_changes':between})
        prior = b
    if not overlap:
        raise ValueError('no sampled audio progress across a tile transition in the same voice')
    s = run['streaming']; counts = s['resource_counts']; audio = run['audio']
    mesh_timing = run['mesh_timing']
    if (mesh_timing['files'] <= 0 or mesh_timing['bytes'] <= 0 or mesh_timing['read_ms'] < 0
            or mesh_timing['load_validate_ms'] < mesh_timing['read_ms'] or mesh_timing['stream_upload_cpu_ms'] < 0):
        raise ValueError('invalid mesh timing')
    if any(counts.get('post_teardown_'+x) != 0 for x in ('chunks','buffers','bytes')):
        raise ValueError('live terrain resources after unload')
    return {'frames':frames,'tile_change_frames':changes,'audio_transition_overlap':overlap,
            'streaming':s,'audio':audio,'gpu':run['gpu'],'mesh_timing':mesh_timing,
            'last_voice_buffer_end': bool(audio.get('finished') and audio.get('callbacks', 0) > 0),
            'audio_progress_scope':'current-voice samples reset on each zone; closed_voice_samples are separate',
            'underruns':None,'underrun_method':audio['queue_observation'],
            'fence_progress':{'first_submitted':frame_rows[0]['fence_submitted'],
                              'last_submitted':frame_rows[-1]['fence_submitted'],
                              'last_completed':frame_rows[-1]['fence_completed']},
            'audio_memory_lifetime':'not measured; source voice stop/destroy follows final wait'}

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--package', required=True); p.add_argument('--extract', required=True)
    p.add_argument('--manifest', required=True); p.add_argument('--out', required=True)
    p.add_argument('--scene-exe', default=str(ROOT/'tools/scene-harness/build/Release/scene-harness.exe'))
    p.add_argument('--voiceprobe', default=str(ROOT/'tools/audio-voice/build/voiceprobe.exe'))
    p.add_argument('--shaders', default=str(ROOT/'tools/scene-harness/shaders.hlsl'))
    p.add_argument('--frames', type=int, default=240); p.add_argument('--repeat', type=int, default=2)
    p.add_argument('--warp', action='store_true')
    a = p.parse_args()
    try:
        package = Path(a.package).resolve(); extract = Path(a.extract).resolve(); manifest = Path(a.manifest).resolve(); out = Path(a.out).resolve()
        if out.is_relative_to(package) or out == manifest.parent or manifest.is_relative_to(out):
            raise ValueError('output must be separate from package and input scene')
        if out.exists() and any(out.iterdir()):
            raise ValueError('output directory must be empty')
        if a.repeat < 2 or a.frames < 2:
            raise ValueError('at least two runs and two frames are required')
        provenance = verify_audio(package, manifest, Path(a.voiceprobe))
        out.mkdir(parents=True, exist_ok=True)
        runs = []
        for i in range(a.repeat):
            run_dir = out / ('run-%02d' % (i+1)); run_dir.mkdir()
            cmd = [a.scene_exe, '--manifest',manifest,'--out',run_dir,'--shaders',a.shaders,
                   '--package',package,'--extract',extract,'--frames',a.frames,'--no-material']
            if a.warp: cmd += ['--warp']
            log, elapsed = process(cmd, timeout=600)
            (run_dir/'console.txt').write_text(log,encoding='utf-8')
            summary = summarize(json.loads((run_dir/'scene-run.json').read_text(encoding='utf-8')),
                                a.frames,run_dir/'streaming-log.jsonl')
            summary['wall_seconds'] = round(elapsed, 6); runs.append(summary)
        result = {'schema':'vice.streaming-audio/1','status':'pass','provenance':provenance,'runs':runs,
                  'scope':'same-process terrain transitions and XAudio2 source-buffer submissions; derived cells and authored zone mapping',
                  'limitations':['not title-engine streaming or audio events','queue polls do not prove continuous playback or audible underrun absence',
                                 'audio lifetime counters are not emitted by the harness']}
        (out/'summary.json').write_text(json.dumps(result,indent=2)+'\n',encoding='utf-8')
        print('PASS: %d combined runs; summary: %s' % (len(runs),out/'summary.json'))
        return 0
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.TimeoutExpired) as exc:
        print('streaming/audio failed: '+str(exc),file=sys.stderr); return 1

if __name__ == '__main__':
    raise SystemExit(main())
