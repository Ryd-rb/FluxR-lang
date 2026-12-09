"""Current-host product and canonical-observation negatives; no image tests."""
import copy
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools'))
from qualify_game_product import read, sha, write
from game_product import canonical, current


class Canonical(unittest.TestCase):
    def sample(self):
        return {
            'state': [{'u64': 101}, {'list': [{'u64': 101}] + [{'u64': 0}] * 15}]
                     + [{'i64': 0}] * 22,
            'entities': [{
                'logical_id': '1', 'handle': '101', 'counter': 0,
                'position': [1.0, -0.0, 0.0], 'velocity': [0.0, 0.0, 0.0],
                'character': True, 'grounded': False, 'membership': 1, 'filter': 1,
            }],
            'scene': [{'variant': [0, {'i64': 123}]}],
            'cues': {'intents': [], 'delivery': 'suppressed', 'irreversible_ids': []},
            'input': {'axes': [0, 0, 0, 0]},
            'world': {'tick': '1'},
            'state_entities': [[0]] + [[1, index] for index in range(16)],
        }

    def test_only_declared_handles_are_projected(self):
        sample = self.sample()
        sample['state'][3] = {'u64': 101}
        expected = canonical.observations(**sample)
        changed = copy.deepcopy(sample)
        changed['state'][0]['u64'] = 202
        changed['state'][1]['list'][0]['u64'] = 202
        changed['entities'][0]['handle'] = '202'
        self.assertEqual(expected, canonical.observations(**changed))
        changed['state'][3]['u64'] = 202
        self.assertNotEqual(expected['outcome'], canonical.observations(**changed)['outcome'])

    def test_state_input_tick_physics_and_signed_zero_mutations_are_visible(self):
        for mutate in [
            lambda row: row['state'][2].update(i64=1),
            lambda row: row['input'].update(axes=[1, 0, 0, 0]),
            lambda row: row['world'].update(tick='2'),
            lambda row: row['entities'][0].update(position=[2.0, -0.0, 0.0]),
            lambda row: row['entities'][0].update(position=[1.0, 0.0, 0.0]),
        ]:
            sample = self.sample()
            expected = canonical.observations(**sample)
            mutate(sample)
            self.assertNotEqual(expected['outcome'], canonical.observations(**sample)['outcome'])

    def test_actual_logical_commands_and_cues_are_compared(self):
        sample = self.sample()
        expected = canonical.observations(**sample)
        sample['scene'][0]['variant'][1]['i64'] = 124
        self.assertNotEqual(expected['commands'], canonical.observations(**sample)['commands'])
        sample = self.sample()
        sample['cues']['intents'].append({'asset': 2, 'volume_bits': 0})
        self.assertNotEqual(expected['commands'], canonical.observations(**sample)['commands'])

    def test_missing_unknown_nonfinite_and_foreign_handles_fail_closed(self):
        for mutate in [
            lambda row: row['entities'][0].update(handle='999'),
            lambda row: row['entities'][0].update(logical_id='01'),
            lambda row: row['entities'][0].update(unknown=True),
            lambda row: row['entities'][0].update(position=[float('nan'), 0, 0]),
            lambda row: row['cues'].update(irreversible_ids=[1]),
            lambda row: row['state_entities'].pop(),
            lambda row: row['scene'].append({'unknown': 1}),
        ]:
            sample = self.sample()
            mutate(sample)
            with self.assertRaises((ValueError, KeyError)):
                canonical.observations(**sample)

    def test_build_ids_are_truthful_but_never_semantic_aliases(self):
        sealed = read(ROOT / 'examples/games/arena/tests/traces/win.json')['provenance']
        actual = copy.deepcopy(sealed)
        actual.update(native_identity='a' * 64, runtime_identity='b' * 64)
        self.assertTrue(canonical.same_semantic_provenance(actual, sealed))
        self.assertNotEqual(actual, sealed)
        for key in set(sealed) - canonical.BUILD_FIELDS:
            changed = copy.deepcopy(actual)
            changed[key] = None
            with self.assertRaises(ValueError):
                canonical.same_semantic_provenance(changed, sealed)
        actual['unknown'] = 'not silently ignored'
        with self.assertRaises(ValueError):
            canonical.same_semantic_provenance(actual, sealed)


class CurrentRecord(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='relay-yard-current-test-')
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        self.manifest = read(current.CURRENT_MANIFEST)
        self.reference = current.reference(current.REFERENCE, self.manifest)
        self.identity = {
            'qualification_mode': 'current-host', 'native_identity': 'a' * 64,
            'runtime_identity': 'b' * 64, 'host_sha256': 'c' * 64,
            'native_source_commit': 'd' * 40,
            'canonical_reference_sha256': self.manifest['canonical_reference_sha256'],
        }
        original = ROOT / 'examples/games/arena/game.json'
        (self.directory / 'historical-game-manifest.json').write_bytes(original.read_bytes())
        (self.directory / 'canonical-reference.json').write_bytes(current.REFERENCE.read_bytes())
        (self.directory / 'canonicalizer.py').write_bytes((ROOT / 'tools/game_product/canonical.py').read_bytes())
        (self.directory / 'current-game').mkdir()
        traces = self.directory / 'current-game/tests/traces'
        traces.mkdir(parents=True)
        for case in self.manifest['sealed_inputs']:
            source = ROOT / f'examples/games/arena/tests/traces/{case}.json'
            (traces / f'{case}.json').write_bytes(source.read_bytes())
        adapted = read(original)
        adapted['native_identity'] = self.identity['native_identity']
        write(self.directory / 'current-game/game.json', adapted)
        self.identity.update(
            original_game_manifest_sha256=sha(original),
            game_manifest_sha256=sha(self.directory / 'current-game/game.json'),
        )
        inventory = current.game_inventory(self.directory / 'current-game')
        write(self.directory / 'game-input-inventory.json', inventory)
        self.identity['game_input_inventory_sha256'] = sha(self.directory / 'game-input-inventory.json')
        source_inventory = {'examples/games/arena/' + name: digest for name, digest in inventory.items()}
        source_inventory['examples/games/arena/game.json'] = sha(original)
        write(self.directory / 'source-inventory.json', source_inventory)
        write(self.directory / 'invocation.json', {'native_source_commit': self.identity['native_source_commit']})
        process = dict(
            verified_single_process=True, exit_code=0, active_processes=0,
            total_processes=1, sha256_before=self.identity['host_sha256'],
            sha256_after=self.identity['host_sha256'],
        )
        write(self.directory / 'native-identity.json', {
            'host_sha256': self.identity['host_sha256'], 'process': process,
            'capabilities': {'native_identity': self.identity['native_identity']},
        })
        self.provenance = copy.deepcopy(self.reference['cases']['win']['provenance'])
        self.provenance.update(
            native_identity=self.identity['native_identity'],
            runtime_identity=self.identity['runtime_identity'],
        )
        write(self.directory / 'bootstrap.json', {'observations': {'provenance': self.provenance}})
        for case, rows in self.reference['cases'].items():
            write(self.directory / f'sealed-{case}.json', {'observations': {
                'qualification_mode': 'current-host', 'canonical_ticks': rows['ticks'],
                'current_provenance': self.provenance,
                'current_semantic_hashes': ['e' * 64] * len(rows['ticks']),
                'input_record_sha256': self.manifest['sealed_inputs'][case],
            }})
        self.record = {'identity': self.identity}

    def rewrite(self, name, mutate):
        path = self.directory / name
        value = read(path)
        mutate(value)
        path.write_text(json.dumps(value), encoding='utf-8')

    def test_real_reviewed_reference_covers_all_historical_seals(self):
        self.assertEqual(sum(len(row['ticks']) for row in self.reference['cases'].values()), 1038)
        self.assertTrue(current.validate(self.record, self.directory, self.manifest))

    def test_substituted_reference_and_canonicalizer_fail_closed(self):
        altered = dict(self.manifest, canonical_reference_sha256='0' * 64)
        with self.assertRaises(ValueError):
            current.reference(current.REFERENCE, altered)
        changed = self.directory / 'changed-canonicalizer.py'
        changed.write_text('different code', encoding='utf-8')
        with self.assertRaises(ValueError):
            current.reference(current.REFERENCE, self.manifest, canonicalizer=changed)

    def test_wrong_native_runtime_and_build_source_rejected(self):
        for key in ('native_identity', 'runtime_identity', 'native_source_commit'):
            saved = self.identity[key]
            self.identity[key] = 'wrong'
            with self.assertRaises(ValueError):
                current.validate(self.record, self.directory, self.manifest)
            self.identity[key] = saved

    def test_retained_canonicalizer_allows_archive_verification_after_live_code_changes(self):
        actual_sha = current.sha

        def changed_live(path):
            if Path(path) == ROOT / 'tools/game_product/canonical.py':
                return '0' * 64
            return actual_sha(path)

        with patch('game_product.current.sha', side_effect=changed_live):
            self.assertTrue(current.validate(self.record, self.directory, self.manifest))
            with self.assertRaises(ValueError):
                current.reference(current.REFERENCE, self.manifest)
        (self.directory / 'canonicalizer.py').write_text('corrupt archive', encoding='utf-8')
        with self.assertRaises(ValueError):
            current.validate(self.record, self.directory, self.manifest)

    def test_non_native_game_manifest_change_rejected_even_with_new_digest(self):
        self.rewrite('current-game/game.json', lambda row: row.update(frame_instructions=1))
        self.identity['game_manifest_sha256'] = sha(self.directory / 'current-game/game.json')
        with self.assertRaises(ValueError):
            current.validate(self.record, self.directory, self.manifest)

    def test_missing_extra_or_mutated_derived_input_is_rejected(self):
        source = self.directory / 'current-game/tests/traces/win.json'
        source.write_text('{}', encoding='utf-8')
        with self.assertRaises(ValueError):
            current.validate(self.record, self.directory, self.manifest)

    def test_inventory_uses_the_same_resolved_root_for_every_entry(self):
        root = self.directory / 'current-game'
        alternate = root / '..' / root.name
        self.assertEqual(current.game_inventory(alternate), current.game_inventory(root))

    def test_changed_tick_commands_missing_tick_and_current_hash_fail(self):
        path = self.directory / 'sealed-win.json'
        original = path.read_bytes()
        for mutate in [
            lambda row: row['observations']['canonical_ticks'][0].update(commands='0' * 64),
            lambda row: row['observations']['canonical_ticks'][0].update(outcome='0' * 64),
            lambda row: row['observations']['canonical_ticks'].pop(),
            lambda row: row['observations']['current_semantic_hashes'].pop(),
        ]:
            self.rewrite('sealed-win.json', mutate)
            with self.assertRaises(ValueError):
                current.validate(self.record, self.directory, self.manifest)
            path.write_bytes(original)


if __name__ == '__main__':
    unittest.main()
