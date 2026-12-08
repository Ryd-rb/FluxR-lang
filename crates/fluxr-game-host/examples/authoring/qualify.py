"""Prebuilt external wire qualification. Fixture clients only; no author agents,
Rust compilation, device input, images or screenshots. Retains redacted results.
"""
import argparse
import concurrent.futures
import hashlib
import json
from pathlib import Path
import secrets
import struct
import threading
import time

from client import Author, HostMux, LocalBroker


def require(response):
    if response.get('outcome') != 'ok':
        error = response.get('error') or {}
        raise AssertionError(f"wire operation rejected: {error.get('code')} at {error.get('stage')}")
    return response['result']


def triangle():
    data = struct.pack('<9f', 0., 0., 0., 1., 0., 0., 0., 1., 0.)
    doc = dict(asset=dict(version='2.0'), buffers=[dict(byteLength=len(data))],
               bufferViews=[dict(buffer=0, byteOffset=0, byteLength=len(data))],
               accessors=[dict(bufferView=0, componentType=5126, count=3, type='VEC3', min=[0, 0, 0], max=[1, 1, 0])],
               meshes=[dict(primitives=[dict(attributes=dict(POSITION=0), mode=4)])],
               nodes=[dict(mesh=0)], scenes=[dict(nodes=[0])], scene=0)
    raw = json.dumps(doc, separators=(',', ':')).encode()
    raw += b' ' * (-len(raw) % 4)
    return (struct.pack('<III', 0x46546c67, 2, 12+8+len(raw)+8+len(data))
            + struct.pack('<II', len(raw), 0x4e4f534a) + raw
            + struct.pack('<II', len(data), 0x004e4942) + data)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('executable', type=Path)
    parser.add_argument('root', type=Path, help='new external fixture directory')
    parser.add_argument('report', type=Path, help='redacted JSON result')
    parser.add_argument('--render', action='store_true', help='native target admission/cancellation only; never reads captures')
    args = parser.parse_args()
    args.root.mkdir()
    (args.root / 'assets').mkdir()
    (args.root / 'capture-storage').mkdir()
    examples = Path(__file__).resolve().parents[1]
    (args.root/'game.fluxr').write_bytes((examples/'experiments/game.fluxr').read_bytes())
    (args.root/'assets/catalog.json').write_bytes((examples/'minimal/assets/catalog.json').read_bytes())
    (args.root/'assets/triangle.glb').write_bytes(triangle())
    manifest = json.loads((examples/'minimal/game.json').read_text(encoding='utf-8'))
    manifest.update(state_schema_id='counter@v1', frame_cells=8192,
                    required_capabilities=['render.primitives', 'game_random_next'])
    (args.root/'game.json').write_text(json.dumps(manifest), encoding='utf-8')
    schema = dict(id='counter@v1', shape=dict(record=[dict(name='progress', shape='i64'), dict(name='roll', shape='u64')]))
    identities = [f'wire_fixture_{n}' for n in range(4)]
    credentials = {name: secrets.token_urlsafe(32) for name in identities}
    config = args.root/'private-config.json'
    config.write_text(json.dumps(dict(authors={p:s.encode().hex() for p,s in credentials.items()},
        projects=dict(game=dict(manifest=str((args.root/'game.json').resolve()), checkpoint_schema=schema,
                                conformance_checkpoints=False)), capture_root='capture-storage')), encoding='utf-8')
    executable = args.executable.resolve()
    before = hashlib.sha256(executable.read_bytes()).hexdigest()
    host = HostMux(executable, config, rendered=args.render)
    broker = LocalBroker(('127.0.0.1', 0), host)
    thread = threading.Thread(target=lambda: broker.serve_forever(poll_interval=0.01))
    thread.start()
    authors = []
    checks = {}
    def tools(i, **operation):
        return require(authors[i].tools(operation))
    def author(i, **operation):
        return require(authors[i].authoring(operation))
    def current(i, world):
        return tools(i, op='observe', world=world)['world']
    def state(i, world):
        return tools(i, op='inspect', expected=world, query=dict(kind='state', path=[], offset=0, limit=8))['items']
    def step(i, world, ticks=1):
        ticket = tools(i, op='step', expected=world, ticks=ticks)['ticket']
        start = time.monotonic()
        while True:
            result = tools(i, op='poll', ticket=ticket)
            if result['status'] != 'pending':
                assert result['status'] == 'completed' and result['fault'] is None
                tools(i, op='release', ticket=ticket)
                return result['world']
            assert time.monotonic()-start < 15
            time.sleep(.001)
    try:
        bad = host.request(dict(protocol='fluxr-game-authoring-v1', request_id='wrong_auth',
            author=identities[0], credential_hex=b'wrong-fixture-credential'.hex(), action=dict(kind='connect')))
        assert bad['outcome'] == 'error' and bad['error']['code'] == 'unauthorized'
        checks['forged_credential_rejected'] = True
        authors = [Author(broker.server_address[1], name, credentials[name]) for name in identities]
        # Four independently authenticated sockets coexist and submit through
        # one bounded host. These are fixture clients, not autonomous authors.
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            worlds = list(pool.map(lambda i: tools(i, op='spawn', project='game', seed=i+1)['world'], range(4)))
        assert len({w['session_id'] for w in worlds}) == 4
        checks['four_external_sockets_private_worlds_one_pid'] = host.process.pid
        foreign = authors[1].tools(dict(op='observe', world=worlds[0]))
        assert foreign['error']['code'] == 'unauthorized'
        checks['foreign_world_rejected'] = True
        for i in [1, 2]:
            tools(0, op='grant', expected=worlds[0], grantee=authors[i].client_id, mutation=True)
        base = worlds[0]
        p1 = author(1, op='prepare_patch', expected=base, edits=[dict(receiver=None, name='gain', tail='ret 5')])['artifact']
        p2 = author(2, op='prepare_patch', expected=base, edits=[dict(receiver=None, name='gain', tail='ret 9')])['artifact']
        assert author(1, op='publish', expected=base, artifact=p1)['accepted']
        committed = current(0, base)
        original = state(0, committed)
        loser = author(2, op='publish', expected=base, artifact=p2)
        assert not loser['accepted'] and loser['conflict']
        assert current(0, base) == committed and state(0, committed) == original
        stale = authors[0].authoring(dict(op='source', expected=base, offset=0, limit=100))
        assert stale['outcome'] == 'error'
        committed = step(0, committed)
        assert state(0, committed)[0] == dict(i64=5)
        invalid = authors[0].authoring(dict(op='prepare_patch', expected=committed,
            edits=[dict(receiver=None, name='gain', tail='ret missing_wire_fixture_symbol')]))
        assert invalid['outcome'] == 'error' and current(0, committed) == committed
        checks['grants_shared_conflict_stale_and_state_preservation'] = True
        checks['invalid_checked_source_rejected_without_state_loss'] = True
        checkpoint = author(0, op='checkpoint', expected=committed)['artifact']
        to_schema = dict(id='counter@v2', shape=dict(record=[dict(name='score', shape='i64'), dict(name='roll', shape='u64'), dict(name='bonus', shape='i64')]))
        spec = dict(source=(examples/'state-migration/game-migration.fluxr').read_text(encoding='utf-8'), export='migrate',
                    **{'from':schema, 'to':to_schema}, limits=dict(instructions=1000, cells=1024, frames=64))
        proposal = author(0, op='prepare_migration', expected=committed,
            source=(examples/'state-migration/new.fluxr').read_text(encoding='utf-8'), game=spec, tasks={}, exact_state=False)['artifact']
        migrated = author(0, op='publish', expected=committed, artifact=proposal)['world']
        assert state(0, migrated)[0] == dict(i64=5)
        restored = author(0, op='rollback', expected=migrated, artifact=checkpoint)['world']
        assert restored['state_schema_id'] == 'counter@v1' and state(0, restored)[0] == dict(i64=5)
        author(0, op='release', artifact=checkpoint)
        checks['checked_migration_checkpoint_rollback'] = True
        source = dict(path='triangle.glb', format='Glb', semantic=True, clips=[], anchors=[])
        ticket = author(0, op='asset', expected=restored, operation=dict(op='request', asset_id=7, source=source))['ticket']
        assert current(0, restored) == restored
        start = time.monotonic()
        while True:
            receipt = author(0, op='asset', expected=restored, operation=dict(op='observe', ticket=ticket))['receipt']
            if receipt['status'] != 'Loading':
                assert receipt['status'] == 'Ready'
                break
            assert time.monotonic()-start < 15
            time.sleep(.001)
        published = author(0, op='asset', expected=restored, operation=dict(op='publish', ticket=ticket))['world']
        assert published['asset_revision'] != restored['asset_revision'] and published['resource_generation'] != restored['resource_generation']
        cancelled_ticket = author(0, op='asset', expected=published,
            operation=dict(op='request', asset_id=7, source=source))['ticket']
        foreign_asset = authors[1].authoring(dict(op='asset', expected=worlds[1],
            operation=dict(op='observe', ticket=cancelled_ticket)))
        assert foreign_asset['error']['code'] == 'unauthorized'
        author(0, op='asset', expected=published, operation=dict(op='cancel', ticket=cancelled_ticket))
        assert current(0, published) == published
        checks['semantic_asset_private_prepare_observe_publish_cancel_foreign_rejection'] = True
        if args.render:
            shown = step(0, published)
            rejected = authors[0].tools(dict(op='capture', expected=shown,
                name='excessive-target', width=1920, height=1080))
            assert rejected['error']['code'] == 'capacity'
            capture = tools(0, op='capture', expected=shown,
                name='cancel-before-readback', width=320, height=180)['ticket']
            # Rendered ingress executes exactly one request before one quantum
            # per frame. The next request cancels before any readback quantum.
            cancelled = tools(0, op='cancel', ticket=capture)
            assert cancelled['status'] == 'cancelled' and cancelled['artifact'] is None
            assert cancelled['completed_ticks'] == 0 and cancelled['fault'] is None
            tools(0, op='release', ticket=capture)
            assert current(0, shown) == shown
            published = shown
            checks['native_capture_admission_cancel_before_readback_world_preserved'] = True

        assert state(1, worlds[1])[0] == dict(i64=0)
        long = tools(3, op='step', expected=worlds[3], ticks=128)['ticket']
        # Socket loss, no explicit disconnect: broker must clean native tickets
        # and worlds. Reconnection yields a new authenticated Client identity.
        old_id = authors[3].client_id
        authors[3].stream.close(); authors[3].socket.close()
        start = time.monotonic()
        while True:
            with broker.author_lock:
                detached = identities[3] not in broker.authors
            if detached: break
            assert time.monotonic()-start < 15
            time.sleep(.001)
        authors[3] = Author(broker.server_address[1], identities[3], credentials[identities[3]])
        assert authors[3].client_id != old_id
        assert authors[3].tools(dict(op='poll', ticket=long))['outcome'] == 'error'
        assert authors[3].tools(dict(op='observe', world=worlds[3]))['outcome'] == 'error'
        assert current(0, published) == published
        checks['disconnect_pending_work_fresh_reconnect_independence'] = True
        assert hashlib.sha256(executable.read_bytes()).hexdigest() == before
        checks['unchanged_prebuilt_executable_no_rust_compile'] = before
    finally:
        for item in authors:
            try: item.close()
            except (OSError, RuntimeError): pass
        broker.shutdown(); broker.server_close(); thread.join(5)
        code = host.close()
        if code is not None:
            config.unlink()  # exact owned ephemeral credential file only
        assert code == 0, 'native cleanup not known successful'
    report = dict(status='passed', checks=checks, host_exit_code=code, actual_author_agents_started=0,
                  images='not created, read or tested', native_fault_sandbox=False)
    args.report.write_text(json.dumps(report, indent=2)+'\n', encoding='utf-8')
    print(json.dumps(report))


if __name__ == '__main__':
    main()
