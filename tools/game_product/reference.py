"""Generate a qualification oracle only from the exact sealed historical host."""
from __future__ import annotations
import argparse
import json
from pathlib import Path
import struct
import sys
import time
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools'))
from qualify_game_product import MANIFEST, read, sha
from game_product.canonical import SCHEMA, capture

def generate(binary, output):
    from game_product.endpoint_run import Run
    manifest = read(MANIFEST)
    binary = Path(binary).resolve(strict=True)
    output = Path(output).absolute()
    if sha(binary) != manifest['reference_host_sha256']:
        raise ValueError('reference executable is not the frozen historical host')
    if output.is_relative_to(ROOT):
        raise ValueError('reference evidence must be external')
    output.mkdir()
    run = Run(binary, manifest['reference_host_sha256'], output, 'historical-canonical-reference')
    result = {
        'schema': SCHEMA,
        'reference_host_sha256': manifest['reference_host_sha256'],
        'reference_native_source_commit': manifest['native_source_commit'],
        'game_source_sha256': manifest['game_source_sha256'],
        'canonicalizer_sha256': sha(ROOT / 'tools/game_product/canonical.py'),
        'sealed_inputs': manifest['sealed_inputs'],
        'cases': {},
    }
    deadline = time.monotonic() + 300
    try:
        run.bootstrap()
        for case in manifest['sealed_inputs']:
            record = read(ROOT / f'examples/games/arena/tests/traces/{case}.json')
            episode = run.episodes[0]
            world = episode.tools('spawn', project='game', seed=record['provenance']['seed'])['world']
            values = []
            try:
                if episode.inspect(world, 'provenance')[0] != record['provenance']:
                    raise ValueError('historical provenance changed')
                for index, input in enumerate(record['inputs']):
                    if time.monotonic() > deadline:
                        raise TimeoutError('300-second canonical reference budget exceeded')
                    axes = [
                        struct.unpack('<f', struct.pack('<I', bits))[0]
                        for bits in input['axes']
                    ]
                    channels = dict(zip(['x', 'z', 'turn', 'action'], axes))
                    from endpoint import snapshot, decode
                    if snapshot(**channels) != input:
                        raise ValueError('unsupported sealed input projection')
                    world, receipt = episode.advance(world, 1, **channels)
                    if (len(receipt['ticks']) != 1 or receipt['ticks'][0]['semantic_hash']
                            != record['semantic_hashes'][index]):
                        raise ValueError(f'historical sealed tick differs: {case}/{index + 1}')
                    values.append(capture(
                        episode, world, receipt['ticks'][0], input,
                        record['provenance']['state_entities'],
                    ))
                if [decode(value) for value in episode.inspect(world)][2:] != record['expected_state_tail']:
                    raise ValueError('historical final outcome differs')
                result['cases'][case] = {'ticks': values, 'provenance': record['provenance']}
                print(json.dumps({'case': case, 'verified_historical_ticks': len(values)}), flush=True)
            finally:
                episode.tools('destroy', expected=world)
    finally:
        run.close()
    with (output / 'canonical-reference.json').open('x', encoding='utf-8', newline='\n') as stream:
        json.dump(result, stream, indent=2, allow_nan=False)
        stream.write('\n')
    print(json.dumps({'reference': str(output / 'canonical-reference.json'), 'sha256': sha(output / 'canonical-reference.json')}))

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--host', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    generate(args.host, args.output)
if __name__ == '__main__':
    main()
