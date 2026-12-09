const assert = require('node:assert/strict');
const { test } = require('node:test');
const { harness, flush, fixture, deferred } = require('./overlay_harness.cjs');
const pin = fixture('report').code;
const row = (id, method = 'client_rect') => ({ id, kind: 'button', bounds: { x: 10, y: 10, width: 20, height: 20 }, metadata: { stability: 'stable', parent: id === 'child' ? 'parent' : null, bounds_method: method } });
async function open(extra = {}) {
    const h = harness();
    const controller = await h.attach({ eventGeneration: () => 1, components: () => ({ components: [row('parent'), row('child'), row('occluded', 'mesh_estimate'), row(undefined), row('duplicate'), row('duplicate')], more_components: true }), ...extra });
    controller.open(); await flush();
    return { h, controller };
}
function choose(h, ids, visible = ids) {
    const list = h.nodes.get('.components');
    list.options = visible.map(value => ({ value })); list.selectedOptions = ids.map(value => ({ value }));
    list.onchange();
}
function draft(h) { h.nodes.get('textarea').value = 'Inspect the chosen component'; }

test('native multi-select keyboard route submits exact frozen overlapping ID subset', { timeout: 5000 }, async () => {
    const { h, controller } = await open();
    assert.match([...h.dialogs][0].innerHTML, /select class="components" multiple/);
    assert.match([...h.dialogs][0].innerHTML, /type="search"/);
    assert.match(h.nodes.get('.inventory').textContent, /truncated/);
    h.nodes.get('.search').value = 'occluded'; h.nodes.get('.search').oninput();
    assert.match(h.nodes.get('.components').innerHTML, /occluded/);
    assert.doesNotMatch(h.nodes.get('.components').innerHTML, /parent/);
    h.nodes.get('.components').focus();
    choose(h, ['occluded']); draft(h);
    assert.equal(h.focused(), h.nodes.get('.components'), 'selection keeps native keyboard focus');
    assert.match(h.nodes.get('.details').textContent, /mesh_estimate.*not exact picking/);
    await h.submit();
    const report = h.calls.find(c => c.stage === 'report').body;
    assert.deepEqual(report.annotation.components.map(c => c.id), ['occluded']);
    assert.equal(report.code.generation, pin.generation);
    assert.deepEqual(report.annotation.events, []);
    assert.equal(report.annotation.more_components, true);
    await controller.dispose();
});

test('empty route works with zero components and unsupported controls are explicit', { timeout: 5000 }, async () => {
    const { h, controller } = await open({ components: () => [] });
    assert.match(h.nodes.get('.inventory').textContent, /No components/);
    assert.match(h.nodes.get('.details').textContent, /State inspection: unsupported/);
    assert.equal(h.nodes.get('.source').disabled, true);
    h.nodes.get('.empty').onclick(); draft(h); await h.submit();
    assert.deepEqual(h.calls.find(c => c.stage === 'report').body.annotation.components, []);
    await controller.dispose();
});

test('refresh preserves draft and old snapshot remains pinned until explicit refresh', { timeout: 5000 }, async () => {
    let generation = 1;
    const { h, controller } = await open({ eventGeneration: () => generation, snapshot: async () => ({ code: { ...pin, generation }, frame: generation, components: [row('child')] }) });
    choose(h, ['child']); draft(h); generation = 2;
    h.nodes.get('.search').oninput();
    assert.match(h.nodes.get('.details').textContent, /Runtime revision: 2; selected report revision: 1/);
    assert.match(h.nodes.get('.details').textContent, /differs/);
    h.nodes.get('.refresh').onclick(); await flush();
    assert.equal(h.nodes.get('textarea').value, 'Inspect the chosen component');
    assert.equal(controller.status().selectedIds, null);
    assert.match(h.nodes.get('.details').textContent, /selected report revision: 2/);
    choose(h, ['child']); await h.submit();
    assert.equal(h.calls.find(c => c.stage === 'report').body.code.generation, 2);
    await controller.dispose();
});

test('source callback receives only admitted frozen identity and errors preserve note', { timeout: 5000 }, async () => {
    const source = { module: 'admitted.fluxr', source_sha256: pin.source_sha256, declaration: 'render', start_byte: 1, end_byte: 9 };
    let binding;
    const { h, controller } = await open({ capabilities: { ...fixture('capabilities'), source_inspection: true },
        snapshot: async () => ({ code: pin, module: 'admitted.fluxr', components: [{ ...row('child'), metadata: { ...row('child').metadata, source } }] }),
        openSource: async value => { binding = value; throw Error('host buffer revision changed'); } });
    choose(h, ['child']); draft(h); await h.nodes.get('.source').onclick();
    assert.deepEqual(JSON.parse(JSON.stringify(binding)), { code: pin, module: 'admitted.fluxr', source });
    assert.equal(h.nodes.get('textarea').value, 'Inspect the chosen component');
    assert.match(h.nodes.get('[role=status]').textContent, /buffer revision changed/);
    await controller.dispose();
});

test('receipt history survives close/reopen and receipt delivery loss without replay', { timeout: 5000 }, async () => {
    const { h, controller } = await open();
    choose(h, ['child']); draft(h); await h.submit();
    const gate = deferred(); h.gates.set('receipt', gate); h.enqueue(controller);
    const polling = h.fire(); await flush();
    controller.open(); await flush();
    assert.match(h.nodes.get('.history').textContent, /Attempt 1: presented/);
    gate.resolve(); await polling;
    assert.match(h.nodes.get('.history').textContent, /Attempt 1: presented/);
    controller.close(); controller.open(); await flush();
    assert.match(h.nodes.get('.history').textContent, /Attempt 1: presented/);
    assert.equal(controller.status().history.length, 1);
    assert.equal(h.stats().applyCalls, 1);
    await controller.dispose();
});

test('snapshot loading/failure cannot fabricate selectable rows and refresh recovers draft', { timeout: 5000 }, async () => {
    let fail = true;
    const { h, controller } = await open({ snapshot: async () => { if (fail) throw Error('inspection offline'); return { code: pin, components: [row('restored')] }; } });
    assert.match(h.nodes.get('.inventory').textContent, /Snapshot failed.*offline/);
    draft(h); fail = false; h.nodes.get('.refresh').onclick(); await flush();
    assert.equal(h.nodes.get('textarea').value, 'Inspect the chosen component');
    choose(h, ['restored']); await h.submit();
    assert.deepEqual(h.calls.find(c => c.stage === 'report').body.annotation.components.map(c => c.id), ['restored']);
    await controller.dispose();
});


test('lost report response locks the displayed original selection until its retry succeeds', { timeout: 5000 }, async () => {
    const h = harness({ reportFailures: 1 }); let generation = 1;
    const controller = await h.attach({ eventGeneration: () => generation, components: () => [row('original'), row('overlap')],
        snapshot: async () => ({ code: { ...pin, generation }, frame: generation }) });
    controller.open(); await flush(); choose(h, ['original']); draft(h); await h.submit();
    generation = 2; controller.close(); controller.open(); await flush();
    assert.match(h.nodes.get('.details').textContent, /selected report revision: 1/);
    assert.match(h.nodes.get('.details').textContent, /delivery pending/);
    assert.equal(h.nodes.get('.components').disabled, true);
    choose(h, ['overlap']); h.nodes.get('.refresh').onclick();
    await h.submit();
    const sent = h.calls.filter(call => call.stage === 'report').map(call => call.body);
    assert.deepEqual(sent[0], sent[1]);
    assert.deepEqual(sent[1].annotation.components.map(row => row.id), ['original']);
    await controller.dispose();
});


test('search exposes late rows beyond visible list cap without losing hidden selections', { timeout: 5000 }, async () => {
    const rows = Array.from({ length: 600 }, (_, i) => row(`row-${String(i).padStart(3, '0')}`));
    const { h, controller } = await open({ components: () => rows });
    assert.match(h.nodes.get('.inventory').textContent, /List truncated to 512/);
    choose(h, ['row-001']);
    h.nodes.get('.search').value = 'row-599'; h.nodes.get('.search').oninput();
    assert.match(h.nodes.get('.components').innerHTML, /row-599/);
    choose(h, ['row-599']); draft(h); await h.submit();
    assert.deepEqual(h.calls.find(c => c.stage === 'report').body.annotation.components.map(c => c.id), ['row-001', 'row-599']);
    await controller.dispose();
});

test('rejected preview and diagnostic remain in retained history across modal closure', { timeout: 5000 }, async () => {
    const { h, controller } = await open({ apply: async () => { throw Error('checked admission refused'); } });
    choose(h, ['child']); draft(h); await h.submit(); h.enqueue(controller); await h.fire();
    controller.open(); await flush();
    assert.match(h.nodes.get('.history').textContent, /Attempt 1: rejected/);
    assert.match(h.nodes.get('.history').textContent, /checked admission refused/);
    controller.close(); controller.open(); await flush();
    assert.equal(controller.status().history[0].accepted, false);
    assert.match(h.nodes.get('.history').textContent, /checked admission refused/);
    await controller.dispose();
});


test('event opt-in sends only the selected frozen IDs even in additive capture context', { timeout: 5000 }, async () => {
    const h = harness();
    const controller = await h.attach({ eventGeneration: () => 1, components: () => [row('chosen'), row('other')] });
    const input = h.nodes.get('textarea');
    for (const id of ['chosen', 'other']) {
        input.closest = () => ({ id, dataset: {} });
        for (const callback of h.listeners.get('input')) callback({ target: input });
    }
    controller.open(); await flush(); choose(h, ['chosen']); draft(h);
    h.nodes.get('.events').checked = true; h.nodes.get('.events').onchange(); await h.submit();
    const annotation = h.calls.find(call => call.stage === 'report').body.annotation;
    assert.deepEqual(annotation.events.map(row => row.id), ['chosen']);
    assert.equal('events' in annotation.capture, false, 'shared report removes duplicate raw capture rows');
    await controller.dispose();
});
