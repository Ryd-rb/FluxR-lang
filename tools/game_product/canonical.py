"""Relay Yard qualification-only canonical observations, never runtime identity.

Only manifest-declared entity reference cells and native entity handles are
projected to their issued logical IDs. Typed f32 values retain their wire bits;
physics vectors use the declared binary32 profile. No image data is observed.
"""
from __future__ import annotations
import copy
import hashlib
import json
import math
import struct

SCHEMA = 'relay-yard-canonical-observations-v1'
BUILD_FIELDS = frozenset({'native_identity', 'runtime_identity'})
ENTITY_FIELDS = frozenset({
    'logical_id', 'handle', 'counter', 'position', 'velocity',
    'character', 'grounded', 'membership', 'filter',
})

def encoded(value):
    text = json.dumps(
        value, sort_keys=True, separators=(',', ':'),
        ensure_ascii=False, allow_nan=False,
    )
    return text.encode('utf-8')

def digest(value):
    return hashlib.sha256(encoded(value)).hexdigest()

def uint(value, *, string=False):
    if string:
        if (not isinstance(value, str) or not value.isascii()
                or not value.isdecimal() or str(int(value)) != value):
            raise ValueError('noncanonical native logical identity')
        value = int(value)
    if type(value) is not int or not 0 <= value < 2 ** 64:
        raise ValueError('invalid uint64')
    return value

def same_semantic_provenance(actual, sealed):
    if not isinstance(actual, dict) or not isinstance(sealed, dict) or set(actual) != set(sealed):
        raise ValueError('provenance field set differs from historical seal')
    for key in BUILD_FIELDS:
        identity = actual[key]
        if (not isinstance(identity, str) or len(identity) != 64
                or any(c not in '0123456789abcdef' for c in identity)):
            raise ValueError('missing current build identity')
    semantic = {key: value for key, value in actual.items() if key not in BUILD_FIELDS}
    expected = {key: value for key, value in sealed.items() if key not in BUILD_FIELDS}
    if semantic != expected:
        raise ValueError('source, platform, numeric, service, budget or configuration provenance changed')
    return True

def typed(value, depth=0):
    if depth > 32 or not isinstance(value, dict) or len(value) != 1:
        raise ValueError('invalid typed observation')
    tag, data = next(iter(value.items()))
    if tag == 'u64':
        uint(data)
    elif tag == 'i64':
        if type(data) is not int or not -2 ** 63 <= data < 2 ** 63:
            raise ValueError('invalid int64')
    elif tag == 'f32':
        if type(data) is not int or not 0 <= data < 2 ** 32:
            raise ValueError('invalid f32 bits')
    elif tag == 'bool':
        if type(data) is not bool:
            raise ValueError('invalid boolean')
    elif tag in {'record', 'list'}:
        if not isinstance(data, list) or len(data) > 65536:
            raise ValueError('invalid typed collection')
        for item in data:
            typed(item, depth + 1)
    elif tag == 'variant':
        if not isinstance(data, list) or len(data) != 2:
            raise ValueError('invalid variant')
        uint(data[0])
        if data[1] is not None:
            typed(data[1], depth + 1)
    elif tag == 'unit':
        if data is not None:
            raise ValueError('invalid unit')
    else:
        raise ValueError(f'unknown typed observation: {tag}')
    return value

def _reference(root, path):
    value = root
    for index in path:
        if type(index) is not int or index < 0:
            raise ValueError('invalid declared entity path')
        if not isinstance(value, dict) or len(value) != 1:
            raise ValueError('entity path traverses scalar')
        tag, items = next(iter(value.items()))
        if tag not in {'record', 'list'} or index >= len(items):
            raise ValueError('entity path outside state')
        value = items[index]
    return value

def _vector(values):
    if not isinstance(values, list) or len(values) != 3:
        raise ValueError('invalid physics vector')
    result = []
    for value in values:
        if type(value) not in {int, float} or not math.isfinite(value):
            raise ValueError('nonfinite physics observation')
        try:
            bits = struct.unpack('<I', struct.pack('<f', value))[0]
        except (OverflowError, struct.error) as error:
            raise ValueError('physics binary32 overflow') from error
        result.append(bits)
    return result

def observations(*, state, entities, scene, cues, input, world, state_entities):
    if not isinstance(state, list) or len(state) != 24:
        raise ValueError('Relay Yard state schema changed')
    root = {'record': copy.deepcopy(state)}
    typed(root)
    if not isinstance(entities, list) or not 1 <= len(entities) <= 64:
        raise ValueError('native entity observation bound')
    mapping = {}
    normalized = []
    logical = set()
    for entity in entities:
        if not isinstance(entity, dict) or set(entity) != ENTITY_FIELDS:
            raise ValueError('native entity fields changed')
        handle = uint(entity['handle'], string=True)
        identity = uint(entity['logical_id'], string=True)
        if handle == 0 or handle in mapping or identity in logical:
            raise ValueError('duplicate/empty native entity identity')
        mapping[handle] = identity
        logical.add(identity)
        row = copy.deepcopy(entity)
        row.pop('handle')
        row['position'] = _vector(row['position'])
        row['velocity'] = _vector(row['velocity'])
        normalized.append(row)
    if state_entities != [[0]] + [[1, i] for i in range(16)]:
        raise ValueError('Relay Yard declared entity paths changed')
    for path in state_entities:
        cell = _reference(root, path)
        if set(cell) != {'u64'}:
            raise ValueError('declared entity cell is not uint')
        token = uint(cell['u64'])
        if token:
            if token not in mapping:
                raise ValueError('declared entity reference is not live')
            cell.clear()
            cell['entity_logical_id'] = mapping[token]
    if not isinstance(scene, list) or len(scene) > 1024:
        raise ValueError('logical command bound')
    for command in scene:
        typed(command)
    if not isinstance(cues, dict) or set(cues) != {'intents', 'delivery', 'irreversible_ids'}:
        raise ValueError('cue observation fields changed')
    if cues['irreversible_ids']:
        raise ValueError('headless reference unexpectedly dispatched irreversible effects')
    outcome = {
        'schema': SCHEMA,
        'tick': str(uint(world['tick'], string=True)),
        'input': input,
        'state': root,
        'entities': sorted(normalized, key=lambda row: int(row['logical_id'])),
    }
    commands = {'schema': SCHEMA, 'scene': scene, 'cues': cues}
    return {'outcome': digest(outcome), 'commands': digest(commands)}

def capture(episode, world, tick, input, state_entities):
    if tick['world'] != world:
        raise ValueError('tick and inspection boundary differ')
    return observations(
        state=episode.inspect(world),
        entities=episode.inspect(world, 'entities'),
        scene=episode.inspect(world, 'scene'),
        cues=tick['cues'], input=input, world=world,
        state_entities=state_entities,
    )
