#!/usr/bin/env python3
"""Read-only bounded content lookup witness, with deterministic controls."""
from __future__ import annotations
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import threading
import xml.etree.ElementTree as ET
import zlib

ROOT = Path(__file__).resolve().parents[3]

class LookupErrorCode(Exception):
    def __init__(self, code, candidates=()):
        self.candidates = tuple(candidates)
        super().__init__(code)

class Mount:
    """An explicit caller-supplied index; it does not infer encrypted RPF names."""
    def __init__(self, root, bindings):
        self.root = Path(root).resolve()
        index = {}
        for b in bindings:
            row = dict(b)
            index.setdefault(row['id'], []).append(row)
        self.bindings = {name: tuple(rows) for name, rows in index.items()}
        self.mounted = True

    def resolve(self, name):
        if not self.mounted:
            raise LookupErrorCode('unmounted')
        matches = self.bindings.get(name, ())
        if not matches:
            raise LookupErrorCode('missing')
        if len(matches) != 1:
            candidates = tuple(sorted(
                (b['path'], b['offset'], b['length']) for b in matches
                if type(b.get('offset')) is int and type(b.get('length')) is int
                and isinstance(b.get('path'), str)))
            raise LookupErrorCode('ambiguous', candidates)
        b = matches[0]
        if type(b['offset']) is not int or type(b['length']) is not int or b['offset'] < 0 or b['length'] < 0:
            raise LookupErrorCode('invalid range')
        path = (self.root / b['path']).resolve()
        if not path.is_relative_to(self.root) or not path.is_file():
            raise LookupErrorCode('missing')
        return b, path

    def read(self, name):
        b, path = self.resolve(name)
        with path.open('rb') as f:
            f.seek(b['offset'])
            data = f.read(b['length'])
        if len(data) != b['length']:
            raise LookupErrorCode('truncated')
        return data

    def unload(self):
        self.mounted = False

class CancellableRead:
    """Worker performs one real chunk read, then checks a cooperative cancel gate."""
    def __init__(self, path, length, chunk_size=4):
        self.path, self.length, self.chunk_size = path, length, chunk_size
        self.first_chunk = threading.Event()
        self.resume = threading.Event()
        self.cancelled = threading.Event()
        self.result = None
        self.read_bytes = 0
        self.thread = threading.Thread(target=self._run)

    def start(self):
        self.thread.start()

    def cancel(self):
        self.cancelled.set()
        self.resume.set()

    def _run(self):
        try:
            with open(self.path, 'rb') as f:
                first = f.read(min(self.chunk_size, self.length))
                self.read_bytes = len(first)
                self.first_chunk.set()
                self.resume.wait()
                if self.cancelled.is_set():
                    self.result = 'cancelled'
                    return
                remainder = f.read(self.length - len(first))
                self.read_bytes += len(remainder)
                self.result = 'ok' if self.read_bytes == self.length else 'truncated'
        except OSError:
            self.result = 'error'
            self.first_chunk.set()

    def join(self):
        self.thread.join(5)
        if self.thread.is_alive():
            raise RuntimeError('read worker did not stop')
        return self.result

def fail_expected(fn, expected, candidates=None):
    try:
        fn()
    except LookupErrorCode as exc:
        if str(exc) == expected and (candidates is None or exc.candidates == tuple(candidates)):
            return
        raise
    raise AssertionError('expected ' + expected)

def synthetic():
    trace = []
    with tempfile.TemporaryDirectory(prefix='vice-content-') as td:
        root = Path(td)
        data = b'VICE synthetic content fixture\n'
        (root / 'item.bin').write_bytes(data)
        item = {'id':'fixture/item', 'path':'item.bin', 'offset':0, 'length':len(data)}
        m = Mount(root, [item])
        trace.append('mount')
        m.resolve(item['id']); trace.append('resolve')
        got = m.read(item['id']); trace.append('read')
        assert got == data and hashlib.sha256(got).digest() == hashlib.sha256(data).digest()
        trace.append('validate')
        fail_expected(lambda: m.resolve('fixture/missing'), 'missing')
        dup_a = {'id':'fixture/dup', 'path':'item.bin', 'offset':0, 'length':8}
        dup_b = {'id':'fixture/dup', 'path':'item.bin', 'offset':8, 'length':8}
        dup_candidates = tuple(sorted([(dup_a['path'], dup_a['offset'], dup_a['length']),
                                       (dup_b['path'], dup_b['offset'], dup_b['length'])]))
        fail_expected(lambda: Mount(root, [dup_a, dup_b]).resolve(dup_a['id']), 'ambiguous', dup_candidates)
        fail_expected(lambda: Mount(root, [dup_b, dup_a]).resolve(dup_a['id']), 'ambiguous', dup_candidates)
        t = Mount(root, [dict(item, length=len(data)+1)])
        fail_expected(lambda: t.read(item['id']), 'truncated')
        worker = CancellableRead(root/'item.bin', len(data))
        worker.start()
        if not worker.first_chunk.wait(5):
            worker.cancel(); worker.join(); raise RuntimeError('read worker did not start')
        assert worker.read_bytes == 4
        worker.cancel()
        assert worker.join() == 'cancelled' and worker.read_bytes == 4
        m.unload(); trace.append('unload')
        fail_expected(lambda: m.resolve(item['id']), 'unmounted')
    return {'schema':'vice.content-lookup/1', 'mode':'synthetic', 'status':'pass',
            'trace':trace, 'controls':{'missing':'pass','duplicate_ambiguous':'pass',
            'truncated':'pass','cancelled_after_first_read':'pass','unmounted':'pass'},
            'scope':'authored fixture; cooperative cancellation between reads'}

def topology(path):
    # This small RPF is scanned at its observed 16-byte alignment, not the package.
    raw = path.read_bytes()
    if len(raw) > 1_000_000 or raw[:4] != b'9FPR':
        raise ValueError('unexpected topology archive')
    records = []
    for off in range(0, len(raw)-2, 16):
        if raw[off] != 0x78 or raw[off+1] not in (1, 0x5e, 0x9c, 0xda):
            continue
        try:
            d = zlib.decompressobj(); body = d.decompress(raw[off:], 1_000_000)
            if not d.eof or not body.removeprefix(b'\xef\xbb\xbf').lstrip().startswith(b'<?xml'):
                continue
            node = ET.fromstring(body)
        except (zlib.error, ET.ParseError):
            continue
        records.append({'offset':off, 'root':node.tag,
                        'id':node.findtext('id') or node.findtext('deviceName'),
                        'paths':[x.text for x in node.findall('./fileList/Item/filename') if x.text],
                        'references':[x.text for x in node.findall('./includedChangesets/Item/loadPath') if x.text],
                        'group_ids':[x.text for x in node.findall('./contentChangeSetGroups/Item/ContentChangeSets/Item') if x.text],
                        'sha256':hashlib.sha256(body).hexdigest(),
                        'stored_bytes':len(raw)-off-len(d.unused_data)})
    kinds = [r['root'] for r in records]
    if len(records) != 4 or kinds.count('CDataFileMgr__ContentChangeSetDef') != 2 or 'CDataFileMgr__ContentDef' not in kinds or 'SSetupData' not in kinds:
        raise ValueError('expected two change sets, content and setup XML')
    ids = {r['id'] for r in records if r['root'] == 'CDataFileMgr__ContentChangeSetDef'}
    setup = next(r for r in records if r['root'] == 'SSetupData')
    content = next(r for r in records if r['root'] == 'CDataFileMgr__ContentDef')
    refs = {Path(x.replace('\\', '/')).stem.removeprefix('ccs_') for x in content['references']}
    if set(setup['group_ids']) != ids or refs != ids or not all(r['paths'] for r in records if r['id'] in ids):
        raise ValueError('topology links incomplete')
    return records

def package_run(package, placements, audio_offsets):
    package = Path(package).resolve()
    topology_path = 'pack/story000_bvh4/story000_bvh4.rpf'
    records = topology(package/topology_path)
    with open(placements, newline='', encoding='utf-8') as f:
        row = next(csv.DictReader(f, delimiter='\t'))
    terrain_offset = int(row['dict_entry'], 0)
    model_index = int(row['model_index'])
    offsets = [int(x.strip(), 0) for x in Path(audio_offsets).read_text().splitlines() if x.strip()]
    if not offsets:
        raise ValueError('audio census offset list is empty')
    audio_offset = offsets[0]
    # Names below are adapter aliases, not reconstructed engine namespace entries.
    bindings = [
        {'id':'ui/file', 'path':'data/ttdb/ui/platform.ttpf', 'offset':0, 'length':272},
        {'id':'terrain/dictionary', 'path':'levels.rpf', 'offset':terrain_offset, 'length':32},
        {'id':'audio/bank', 'path':'audio.rpf', 'offset':audio_offset, 'length':32},
    ]
    sources = {
        'ui/file': {'kind':'package_path', 'path':None, 'locator':'header @ 0'},
        'terrain/dictionary': {'kind':'placement_tsv', 'path':str(placements), 'locator':'first data row'},
        'audio/bank': {'kind':'audio_offset_list', 'path':str(audio_offsets), 'locator':'first nonblank record'},
    }
    mount = Mount(package, bindings)
    cases = []
    try:
        for b in bindings:
            trace = ['mount']; mount.resolve(b['id']); trace.append('resolve')
            data = mount.read(b['id']); trace.append('read')
            if b['id'] == 'ui/file':
                count = struct.unpack_from('<I', data, 4)[0]
                if data[:4] != b'RDS5' or count < 1 or data[0x100:0x104] != b'ETPF':
                    raise ValueError('UI RDS5/ETPF validation failed')
                detail = {'index_entries':count, 'validation':'RDS5 and ETPF headers'}
            elif b['id'] == 'audio/bank':
                if data[:4] != b'ADAT':
                    raise ValueError('census audio offset has no ADAT header')
                detail = {'offset':audio_offset, 'validation':'ADAT header at census offset'}
            else:
                sys.path.insert(0, str(ROOT/'tools/model-decode'))
                import scanner, rsclib
                scanner.init_decode(str(package/'levels.rpf'))
                try:
                    decoded = scanner.decode_one(terrain_offset)
                    body = rsclib.carve_from(scanner._SRC, 'levels.rpf', terrain_offset)
                    hashes, _ = rsclib.dictionary(body)
                finally:
                    scanner.close_decode()
                if (not decoded['drawable_gated'] or model_index >= len(hashes)
                        or hashes[model_index] != int(row['archetype_hash'], 16)):
                    raise ValueError('terrain dictionary gate failed: '+str(decoded.get('first_fail')))
                detail = {'offset':terrain_offset,'placement_model_index':model_index,
                          'compressed_extent_bytes': body.end - terrain_offset,
                          'decoded_system_bytes': body.system, 'decoded_graphics_bytes': body.graphics,
                          'model_hash': row['archetype_hash'],
                          'models_gated':decoded['models_gated'], 'geometries_gated':decoded['geometries_gated'],
                          'validation':'placement hash matches dictionary model; promoted gates on whole dictionary'}
            trace.append('validate')
            source = {"ui/file": "known platform TTPF path", "terrain/dictionary": str(placements),
                      "audio/bank": str(audio_offsets)}[b["id"]]
            cases.append({"alias": b["id"], "trace": trace, "detail": detail,
                          "extent": {"path": b["path"], "offset": b["offset"], "bytes_read": len(data)},
                          "read": {"requested_bytes": b["length"], "actual_bytes": len(data),
                                   "sha256": hashlib.sha256(data).hexdigest()},
                          "binding_source": source})
    finally:
        mount.unload()
    for case in cases:
        case['trace'].append('unload')
    manifest = {'schema':'vice.resource-manifest/1','namespace':'authored_exact_alias',
                'mount_precedence':'unknown','mount_xml_archive':topology_path,
                'bindings':[dict(b, source=sources[b['id']])
                            for b in sorted(bindings, key=lambda row: row['id'])]}
    return {'schema':'vice.content-lookup/1','mode':'package','status':'pass',
            'topology':records,'cases':cases,'manifest':manifest,
            'scope':'read-only explicit witness bindings; no engine mount order or encrypted RPF name resolution inferred'}

def main():
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest='mode', required=True)
    a = sub.add_parser('synthetic'); a.add_argument('--out')
    a = sub.add_parser('package'); a.add_argument('--package', required=True); a.add_argument('--placements', required=True); a.add_argument('--audio-offsets', required=True); a.add_argument('--out')
    args = p.parse_args()
    try:
        result = synthetic() if args.mode == 'synthetic' else package_run(args.package,args.placements,args.audio_offsets)
        text = json.dumps(result, indent=2)
        if args.out:
            out = Path(args.out).resolve()
            if args.mode == 'package' and out.is_relative_to(Path(args.package).resolve()):
                raise ValueError('output must be outside package')
            out.parent.mkdir(parents=True, exist_ok=True); out.write_text(text+'\n', encoding='utf-8')
        print(text)
        return 0
    except (OSError, ValueError, LookupErrorCode, AssertionError, StopIteration, KeyError) as exc:
        print('content lookup failed: '+str(exc), file=sys.stderr)
        return 1

if __name__ == '__main__':
    raise SystemExit(main())
