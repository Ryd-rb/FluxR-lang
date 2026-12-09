"""Explicit current-host qualification against the independently sealed reference."""
from __future__ import annotations

import copy
import json
from pathlib import Path
import shutil

from qualify_game_product import ROOT, checked_path, evidence_path, read, sha, write
from game_product.canonical import SCHEMA, same_semantic_provenance

CURRENT_MANIFEST = ROOT / 'tests/game_product/current-host.json'
REFERENCE = ROOT / 'tests/game_product/canonical-reference.json'


def reference(path, manifest, *, canonicalizer=None, seals=None):
    path = checked_path(path)
    if path.stat().st_size > 1024 * 1024:
        raise ValueError('canonical reference exceeds one MiB')
    if sha(path) != manifest['canonical_reference_sha256']:
        raise ValueError('canonical reference differs from reviewed manifest')
    value = read(path)
    if value.get('schema') != SCHEMA:
        raise ValueError('unknown canonical observation schema')
    for key in ('reference_host_sha256', 'game_source_sha256', 'sealed_inputs'):
        if value.get(key) != manifest[key]:
            raise ValueError('canonical reference source or historical executable differs')
    source = canonicalizer or ROOT / 'tools/game_product/canonical.py'
    if value.get('canonicalizer_sha256') != sha(source):
        raise ValueError('canonicalizer source changed; regenerate from historical host')
    if set(value.get('cases', {})) != set(manifest['sealed_inputs']):
        raise ValueError('missing or extra canonical case')
    for case, digest in manifest['sealed_inputs'].items():
        seals_root = seals or ROOT / 'examples/games/arena/tests/traces'
        seal_path = checked_path(seals_root / f'{case}.json')
        if sha(seal_path) != digest:
            raise ValueError('historical seal changed')
        sealed = read(seal_path)
        rows = value['cases'][case]
        if rows.get('provenance') != sealed['provenance']:
            raise ValueError('reference provenance differs from historical seal')
        if len(rows.get('ticks', [])) != len(sealed['inputs']):
            raise ValueError('canonical tick count differs from sealed input')
        for row in rows['ticks']:
            if set(row) != {'outcome', 'commands'}:
                raise ValueError('canonical per-tick comparison fields changed')
            for digest in row.values():
                if (not isinstance(digest, str) or len(digest) != 64
                        or any(c not in '0123456789abcdef' for c in digest)):
                    raise ValueError('invalid canonical digest')
    return value


def game_inventory(directory):
    directory = checked_path(directory)
    values = {}
    for path in directory.rglob('*'):
        path = checked_path(path)
        if path.is_file():
            if len(values) >= 1024:
                raise ValueError('derived game file inventory bound exceeded')
            values[path.relative_to(directory).as_posix()] = sha(path)
    return values


def capabilities(args, output, identity):
    from game_product.native_run import frozen
    code, raw, process = frozen(
        [args.host.resolve(), '--capabilities'],
        output / 'identity-process', identity['host_sha256'],
    )
    if code != 0:
        raise ValueError('selected executable capability discovery failed')
    value = json.loads(raw)
    native = value.get('native_identity')
    if (value.get('profile') != 'fluxr-game-host-v1'
            or value.get('abi_version') != 'fluxr-game-abi-v1'
            or not isinstance(native, str) or len(native) != 64
            or any(c not in '0123456789abcdef' for c in native)):
        raise ValueError('selected executable does not identify this native host')
    write(output / 'native-identity.json', {
        'host_sha256': identity['host_sha256'],
        'capabilities': value,
        'process': process,
    })
    return native


def prepare(args, output, manifest, identity):
    reference(REFERENCE, manifest)
    native = capabilities(args, output, identity)
    source = ROOT / 'examples/games/arena'
    derived = output / 'current-game'
    shutil.copytree(source, derived, ignore=shutil.ignore_patterns('__pycache__'))
    original = read(source / 'game.json')
    value = copy.deepcopy(original)
    value['native_identity'] = native
    (derived / 'game.json').write_text(
        json.dumps(value, indent=2) + '\n', encoding='utf-8', newline='\n',
    )
    (output / 'historical-game-manifest.json').write_bytes((source / 'game.json').read_bytes())
    (output / 'canonical-reference.json').write_bytes(REFERENCE.read_bytes())
    (output / 'canonicalizer.py').write_bytes((ROOT / 'tools/game_product/canonical.py').read_bytes())
    args.game_root = derived
    write(output / 'game-input-inventory.json', game_inventory(derived))
    identity.update(
        qualification_mode='current-host', native_identity=native,
        native_source_commit=args.native_source_commit,
        game_manifest_sha256=sha(derived / 'game.json'),
        original_game_manifest_sha256=sha(output / 'historical-game-manifest.json'),
        canonical_reference_sha256=sha(REFERENCE),
        game_input_inventory_sha256=sha(output / 'game-input-inventory.json'),
    )


def validate(record, directory, manifest):
    identity = record['identity']
    if identity.get('qualification_mode') != 'current-host':
        raise ValueError('current host record is not explicitly selected')
    value = reference(
        directory / 'canonical-reference.json', manifest,
        canonicalizer=checked_path(directory / 'canonicalizer.py'),
        seals=checked_path(directory / 'current-game/tests/traces'),
    )
    if identity.get('canonical_reference_sha256') != manifest['canonical_reference_sha256']:
        raise ValueError('record substituted a canonical reference')
    original = checked_path(directory / 'historical-game-manifest.json')
    adapted = checked_path(directory / 'current-game/game.json')
    inventory = read(directory / 'source-inventory.json')
    derived_inventory_path = checked_path(directory / 'game-input-inventory.json')
    derived_inventory = read(derived_inventory_path)
    if (sha(derived_inventory_path) != identity.get('game_input_inventory_sha256')
            or game_inventory(directory / 'current-game') != derived_inventory):
        raise ValueError('derived game input changed during or after qualification')
    for name, digest in derived_inventory.items():
        evidence_path(directory / 'current-game', name)
        if name != 'game.json' and inventory.get('examples/games/arena/' + name) != digest:
            raise ValueError('derived game input differs from declared source inventory')
    if (sha(original) != identity.get('original_game_manifest_sha256')
            or sha(original) != inventory['examples/games/arena/game.json']
            or sha(adapted) != identity.get('game_manifest_sha256')):
        raise ValueError('adapted game manifest is not source bound')
    old, new = read(original), read(adapted)
    if old['native_identity'] != manifest['native_identity']:
        raise ValueError('historical manifest native identity changed')
    new_native = new.pop('native_identity')
    old.pop('native_identity')
    if new != old or new_native != identity.get('native_identity'):
        raise ValueError('only the selected actual native identity may adapt')
    discovery = read(checked_path(directory / 'native-identity.json'))
    process = discovery['process']
    if (discovery['host_sha256'] != identity['host_sha256']
            or discovery['capabilities']['native_identity'] != new_native
            or not process['verified_single_process'] or process['exit_code'] != 0
            or process['active_processes'] != 0 or process['total_processes'] != 1
            or process['sha256_before'] != identity['host_sha256']
            or process['sha256_after'] != identity['host_sha256']):
        raise ValueError('capability identity probe differs from selected executable')
    bootstrap = read(checked_path(directory / 'bootstrap.json'))['observations']
    provenance = bootstrap['provenance']
    if (provenance['native_identity'] != new_native
            or provenance['runtime_identity'] != identity.get('runtime_identity')):
        raise ValueError('current runtime/native provenance differs from identity')
    invocation = read(checked_path(directory / 'invocation.json'))
    if invocation['native_source_commit'] != identity.get('native_source_commit'):
        raise ValueError('native source binding changed')
    for case, expected in value['cases'].items():
        same_semantic_provenance(provenance, expected['provenance'])
        observation = read(checked_path(directory / f'sealed-{case}.json'))['observations']
        if (observation.get('qualification_mode') != 'current-host'
                or observation.get('canonical_ticks') != expected['ticks']
                or observation.get('current_provenance') != provenance
                or observation.get('input_record_sha256') != manifest['sealed_inputs'][case]):
            raise ValueError('current per-tick outcomes/commands differ from historical reference')
        hashes = observation.get('current_semantic_hashes', [])
        if len(hashes) != len(expected['ticks']):
            raise ValueError('missing current provenance-bound tick hashes')
        for digest in hashes:
            if (not isinstance(digest, str) or len(digest) != 64
                    or any(c not in '0123456789abcdef' for c in digest)):
                raise ValueError('invalid current provenance-bound tick hash')
    return True
