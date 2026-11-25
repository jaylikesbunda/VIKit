#!/usr/bin/env python3
"""Discover local evidence-backed prop and skin-family model candidates.

JSON output contains game-derived metadata and must stay outside public source.
The tool opens package files read-only and never executes them.
"""
from __future__ import annotations
import argparse
import csv
import hashlib
import json
import math
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.dont_write_bytecode = True
sys.path[:0] = [str(ROOT/'tools/model-decode'), str(ROOT/'tools/rage-assets'), str(ROOT/'tools/world-meta')]

ENTITY = 0xCE501483
ARCH = 0x82D6FC83

def quaternion_ok(q):
    return (len(q) == 4 and all(math.isfinite(x) for x in q)
            and abs(sum(x*x for x in q)-1) < 0.01
            and sum(x*x for x in q[:3]) > 1e-5)

def parse_hex(text):
    return int(str(text).removeprefix('0x'), 16)

def archive_path(package, name):
    root = Path(package).resolve(); p = (root/name).resolve()
    if not p.is_relative_to(root) or not p.is_file():
        raise ValueError('missing or invalid package archive: '+str(name))
    return p

def model_body(package, archive, offset):
    import rsclib
    from rage_assets import container
    src = container.Source(str(archive_path(package, archive)))
    try:
        return rsclib.carve_from(src, archive, offset)
    finally:
        src.close()

def meta_body(package, offset):
    from rage_assets import container
    from meta7a import MetaResource
    src = container.Source(str(archive_path(package, 'levels.rpf')))
    try:
        carved = container.carve_resource(src, offset)
        if not carved:
            raise ValueError('metadata stream not found')
        return MetaResource(carved[0])
    finally:
        src.close()

def typed_object(meta, struct_id, obj_offset):
    return any(off == obj_offset for off, _ in meta.objects(struct_id))

def find_prop(package, join_path, corpus_path):
    import rsclib
    from meta7a import joaat
    # Names are used solely to select a plausibly non-terrain light/prop;
    # no general semantic classifier is asserted.
    with open(join_path, encoding='utf-8', newline='') as f:
        rows = [r for r in csv.DictReader(f, delimiter='\t')
                if r['method'] == 'direct' and 'light' in r['arch_name'].lower()
                and r['arch_hash'].lower() == r['model_hash'].lower()]
    if not rows:
        return {'status':'no_direct_named_prop'}
    rows.sort(key=lambda r: (r['arch_hash'], r['body'], r['off']))
    by_hash = {}
    for r in rows:
        by_hash.setdefault(int(r['arch_hash'],16), []).append(r)
    with open(corpus_path, encoding='utf-8') as f:
        corpus = json.load(f)
    bodies = {b['id']:b for b in corpus['bodies']}
    entities = [e for e in corpus['entities'] if e['arch'] in by_hash]
    del corpus
    for e in entities:
        for r in by_hash[e['arch']]:
            try:
                entity_offset = int(e['o'],0)
                entity_body = int(bodies[e['b']]['off'],0)
                meta = meta_body(package, entity_body)
                structure = meta.struct(ENTITY)
                if not structure or not typed_object(meta, ENTITY, entity_offset):
                    continue
                rotation = structure.member_at(0x10)
                position = structure.member_at(0x38)
                if not rotation or rotation.name != joaat('rotation') or not position or position.name != joaat('position'):
                    continue
                quat = meta.quat(entity_offset,0x10); pos = meta.vec3(entity_offset,0x38)
                if not quaternion_ok(quat) or not all(math.isfinite(x) for x in pos) or meta.u32(entity_offset,0x44) != e['arch']:
                    continue
                archetype_body = int(r['body'],0); archetype_offset = int(r['off'],0)
                ameta = meta_body(package,archetype_body)
                if not typed_object(ameta,ARCH,archetype_offset) or ameta.u32(archetype_offset,0x74) != e['arch']:
                    continue
                archive = r['model_archive']; entry = parse_hex(r['model_entry']); idx = int(r['model_index'])
                body = model_body(package,archive,entry); hashes,recs = rsclib.dictionary(body)
                if idx < 0 or idx >= len(hashes) or hashes[idx] != e['arch']:
                    continue
                gate = rsclib.gate_model(body,recs[idx])
                model = rsclib.model_record(body,idx)
                bounds = list(ameta.vec3(archetype_offset,0x40))+list(ameta.vec3(archetype_offset,0x4c))
                mbounds = list(model['bounds_min'])+list(model['bounds_max'])
                delta = max(abs(a-b) for a,b in zip(bounds,mbounds))
                if not math.isfinite(delta) or delta > 0.02:
                    continue
                return {'status':'hash_linked_nonidentity',
                        'model':{'archive':archive,'entry':entry,'model_index':idx,'hash':f'{hashes[idx]:08x}'},
                        'placement':{'archive':'levels.rpf','body_entry':entity_body,'object_offset':entity_offset,
                                     'struct_hash':f'{ENTITY:08x}','rotation_member_hash':f'{rotation.name:08x}',
                                     'stored_quaternion_xyzw':list(quat),'quaternion_field':'rotation +0x10; existing layout describes inverse rotation',
                                     'position_xyz':list(pos),'archetype_hash':f'{e["arch"]:08x}'},
                        'archetype':{'archive':'levels.rpf','body_entry':archetype_body,'object_offset':archetype_offset,
                                     'name':r['arch_name'],'hash':f'{e["arch"]:08x}','max_model_bbox_delta':delta},
                        'gates':{k:gate[k] for k in ('lod_count','geometries','vertices','triangles','max_aabb_err')},
                        'limitations':['non-terrain light inferred from local archetype name',
                                       'hash identity and bounds agree; uniqueness and runtime placement application not established',
                                       'inverse quaternion convention not independently validated in a rendered scene']}
            except (ValueError, IndexError, KeyError, OSError, rsclib.GateFailure):
                continue
    return {'status':'no_verified_nonidentity_prop'}

def find_skinned(package, resources_path, max_candidates=100):
    import rsclib
    checked = 0
    with open(resources_path, encoding='utf-8') as f:
        for line in f:
            row = json.loads(line)
            if row.get('families',{}).get('skinned',{}).get('gated',0) < 1:
                continue
            checked += 1
            try:
                body = model_body(package,row['archive'],int(row['entry']))
                hashes,recs = rsclib.dictionary(body)
                for idx,rec in enumerate(recs):
                    try:
                        gate = rsclib.gate_model(body,rec)
                        if not gate['has_skin']:
                            continue
                        geometries = []
                        for group in rsclib.model_groups(body,rec)[1]:
                            for geom in rsclib.geometries(body,rec,group['lod'])['geometries']:
                                g = rsclib.read_geometry_any(body,geom)
                                slots = []
                                for slot,typ in sorted(g['slot_types'].items()):
                                    start = g['vertex_offset'] + g['slot_offsets'][slot]
                                    size = g['slot_sizes'][slot] * g['vertices']
                                    slots.append({'slot':slot,'type':typ,'offset_in_vertex_buffer':g['slot_offsets'][slot],
                                                  'bytes_per_vertex':g['slot_sizes'][slot], 'byte_length':size,
                                                  'sha256':hashlib.sha256(body.gfx[start:start+size]).hexdigest()})
                                geometries.append({'lod':group['lod'],'vertices':g['vertices'],
                                                   'vertex_graphics_offset':g['vertex_offset'],'vertex_bytes':g['vertex_bytes'],
                                                   'header_words':[int(x) for x in g['header']['words']], 'slots':slots})
                        if not any(s['slot'] in (5,6,8) for g in geometries for s in g['slots']):
                            continue
                        return {'status':'structurally_gated_skin_family',
                                'model':{'archive':row['archive'],'entry':int(row['entry']),'model_index':idx,'hash':f'{hashes[idx]:08x}', 'record_system_offset':rec},
                                'gates':{k:gate[k] for k in ('lod_count','geometries','vertices','triangles','max_aabb_err','layouts')},
                                'geometry_streams':geometries,
                                'bone_binding':{'status':'unverified_skeleton_and_weights',
                                                'model_pointer_at_0x58_raw':hex(rsclib.u64(body.sys,rec+0x58)),
                                                'note':'slot numbers/types and exact byte tiling are checked; blend semantics, indices, weight normalization, skeleton and binding are not established'},
                                'limitations':['skin family is a structural extra-slot heuristic, not a verified rig or skinned render']}
                    except (ValueError, IndexError, KeyError, rsclib.GateFailure):
                        continue
            except (ValueError, IndexError, KeyError, OSError, rsclib.GateFailure):
                pass
            if checked >= max_candidates:
                break
    return {'status':'no_gated_skin_family_candidate','resources_checked':checked,
            'bone_binding':{'status':'unverified_skeleton_and_weights'}}

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--package',required=True); p.add_argument('--join',required=True)
    p.add_argument('--corpus',required=True); p.add_argument('--resources',required=True)
    p.add_argument('--out',required=True); a=p.parse_args()
    try:
        package=Path(a.package).resolve(); out=Path(a.out).resolve()
        if out.is_relative_to(package) or out.is_relative_to(ROOT/'tools'):
            raise ValueError('output must be outside the package and tools')
        result={'schema':'vice.asset-candidates/1', 'prop':find_prop(package,a.join,a.corpus),
                'skinned':find_skinned(package,a.resources)}
        out.parent.mkdir(parents=True,exist_ok=True)
        out.write_text(json.dumps(result,indent=2)+'\n',encoding='utf-8')
        print('prop=%s skinned=%s output=%s' % (result['prop']['status'],result['skinned']['status'],out))
        return 0 if result['prop']['status']=='hash_linked_nonidentity' and result['skinned']['status']=='structurally_gated_skin_family' else 1
    except (OSError,ValueError,KeyError,ImportError) as exc:
        print('candidate discovery failed: '+str(exc),file=sys.stderr); return 1

if __name__=='__main__':
    raise SystemExit(main())
