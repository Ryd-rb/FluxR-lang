// Actual attachment + compiled development WASM; no browser automation.
const assert = require('node:assert/strict');
const { test } = require('node:test');
const { harness, deferred, flush, fixture } = require('./overlay_harness.cjs');

test('attach/close/dispose/reattach owns one handler/dialog/poll chain and frees once', { timeout: 5000 }, async () => {
    const h = harness(), first = await h.attach();
    assert.equal(h.stats().listeners, 4); assert.equal(h.stats().dialogs, 1);
    await assert.rejects(h.attach(), /already attached/);
    h.select(first); await h.submit();
    assert.equal(first.status().state, 'closed');
    assert.equal(h.stats().timers, 1);
    const session = first.status().session;
    first.open(); first.close();
    assert.equal(first.status().session, session);
    h.enqueue(first); await h.fire();
    assert.equal(h.stats().commits, 1); // Closed annotation still processes previews.
    assert.equal(h.stats().timers, 1);
    const oldTimer = [...h.timers.values()][0].callback;
    const disposal = first.dispose(); assert.equal(first.dispose(), disposal);
    const result = await disposal;
    assert.equal(result.state, 'disposed'); assert.equal(result.pendingReceipt, null);
    assert.equal(h.stats().frees, 1); assert.equal(h.stats().listeners, 0); assert.equal(h.stats().dialogs, 0); assert.equal(h.stats().timers, 0);
    await oldTimer(); assert.equal(h.stats().commits, 1);
    const second = await h.attach();
    h.hotkey(); assert.equal(second.status().state, 'open');
    assert.equal(first.open(), false); assert.equal(first.close(), false);
    await second.dispose();
    assert.equal(h.stats().frees, 2); assert.equal(h.stats().afterFree, 0);
});

test('initially paused host stays paused and valid focus/pointer ownership is released', { timeout: 5000 }, async () => {
    for (const connected of [true, false]) {
        const h = harness({ initiallyPaused: true }), controller = await h.attach();
        controller.open();
        h.originalFocus.isConnected = connected;
        const modal = [...h.dialogs][0];
        modal.onpointerdown({ target: {}, isPrimary: true, button: 0, pointerId: 8, clientX: 0, clientY: 0 });
        assert.equal(modal.pointers.size, 1);
        await controller.dispose();
        assert.equal(modal.pointers.size, 0);
        assert.equal(h.stats().hostPaused, true);
        assert.deepEqual(h.pauseWrites, []);
        assert.equal(h.stats().restores, connected ? 1 : 0);
    }
});

for (const stage of ['config', 'session']) {
    test(`abort during ${stage} loading ignores late response and releases startup resources`, { timeout: 5000 }, async () => {
        const h = harness(), gate = deferred(), cancellation = new AbortController();
        h.gates.set(stage, gate);
        const attaching = h.attach({ signal: cancellation.signal });
        await flush(); cancellation.abort();
        await assert.rejects(h.attach(), /already attached/);
        assert.equal(h.calls.find(call => call.stage === stage).signal.aborted, true);
        gate.resolve();
        await assert.rejects(attaching, error => error.name === 'AbortError' && error.disposal.state === 'disposed');
        assert.equal(h.stats().listeners, 0); assert.equal(h.stats().dialogs, 0); assert.equal(h.stats().timers, 0);
        assert.equal(h.stats().frees, stage === 'config' ? 0 : 1);
        if (stage === 'session') assert.equal(h.calls.filter(call => call.stage === 'close').length, 1);
        h.gates.delete(stage);
        const next = await h.attach(); await next.dispose();
        assert.equal(h.stats().afterFree, 0);
    });
}

test('close during report delivery stays closed and retains the live session', { timeout: 5000 }, async () => {
    const h = harness(), controller = await h.attach(), gate = deferred();
    h.gates.set('report', gate); h.select(controller);
    const submission = h.submit(); await flush();
    controller.close(); assert.equal(controller.status().state, 'closed');
    gate.resolve(); await submission;
    assert.equal(controller.status().state, 'closed'); assert.equal(h.stats().timers, 1);
    assert.equal(h.stats().frees, 0);
    await controller.dispose();
});

for (const stage of ['report', 'preview']) {
    test(`dispose during ${stage} delivery cannot reopen, apply or schedule after a late response`, { timeout: 5000 }, async () => {
        const h = harness(), controller = await h.attach(), gate = deferred();
        h.select(controller);
        let operation;
        if (stage === 'report') { h.gates.set(stage, gate); operation = h.submit(); }
        else { await h.submit(); h.enqueue(controller); h.gates.set(stage, gate); operation = h.fire(); }
        await flush();
        const disposal = controller.dispose();
        assert.equal(h.stats().dialogs, 0); assert.equal(h.stats().listeners, 0); assert.equal(h.stats().frees, 0);
        gate.resolve(); await operation;
        const result = await disposal;
        assert.equal(h.stats().commits, 0); assert.equal(h.stats().timers, 0); assert.equal(h.stats().afterFree, 0); assert.equal(h.stats().frees, 1);
        if (stage === 'preview') assert.equal(result.sessions[0].status, 409); // Pending server delivery is surfaced, not invented as rejected.
    });
}

for (const cooperative of [true, false]) {
    test(`dispose during ${cooperative ? 'cooperative' : 'already-running'} apply retains terminal truth and waits before freeing`, { timeout: 5000 }, async () => {
        const gate = deferred(), h = harness({ applyGate: gate, cooperative }), controller = await h.attach();
        h.select(controller); await h.submit(); h.enqueue(controller);
        const processing = h.fire(); const operation = await h.applyEntered.promise;
        const disposal = controller.dispose();
        assert.equal(operation.signal.aborted, true);
        assert.equal(h.stats().frees, 0);
        await assert.rejects(h.attach(), /disposing/);
        gate.resolve(); await processing;
        const result = await disposal;
        const receipt = h.calls.find(call => call.stage === 'receipt').body;
        assert.equal(receipt.accepted, !cooperative);
        assert.equal(receipt.phase, cooperative ? 'cancelled' : 'activated');
        assert.equal(h.stats().commits, cooperative ? 0 : 1);
        assert.equal(h.stats().presentationCalls, 0);
        assert.equal(result.pendingReceipt, null); assert.equal(result.acknowledgement, 'delivered');
        assert.equal(h.stats().frees, 1); assert.equal(h.stats().afterFree, 0); assert.equal(h.stats().timers, 0);
    });
}

test('dispose during receipt response loss drains the original accepted outcome once without reapplying', { timeout: 5000 }, async () => {
    const h = harness(), controller = await h.attach(), gate = deferred();
    h.select(controller); await h.submit(); h.enqueue(controller); h.gates.set('receipt', gate);
    const processing = h.fire(); await flush();
    assert.equal(h.calls.filter(call => call.stage === 'receipt').length, 1);
    const disposal = controller.dispose(); assert.equal(h.stats().frees, 0);
    h.gates.delete('receipt'); gate.resolve(); await processing;
    const result = await disposal;
    const receipts = h.calls.filter(call => call.stage === 'receipt').map(call => call.body);
    assert.equal(receipts.length, 2); assert.deepEqual(receipts[0], receipts[1]);
    assert.equal(receipts[0].accepted, true); assert.equal(h.stats().commits, 1);
    assert.equal(result.pendingReceipt, null); assert.equal(h.stats().frees, 1); assert.equal(h.stats().afterFree, 0);
});

test('bounded terminal drain surfaces an accepted receipt and tolerates a late network response after free', { timeout: 5000 }, async () => {
    const applyGate = deferred(), h = harness({ applyGate, receiptBeforeGate: false }), controller = await h.attach({ disposeTimeoutMs: 20 });
    h.select(controller); await h.submit(); h.enqueue(controller);
    const processing = h.fire(); await h.applyEntered.promise;
    const gate = deferred(); h.gates.set('receipt', gate);
    const disposal = controller.dispose(); applyGate.resolve(); await processing; await flush();
    assert.equal(h.stats().timers, 1);
    await h.fire();
    const result = await disposal;
    assert.equal(result.pendingReceipt.accepted, true); assert.equal(result.pendingReceipt.phase, 'activated');
    assert.match(result.acknowledgement, /timed out/); assert.equal(result.sessions[0].status, 409);
    assert.equal(h.stats().frees, 1); assert.equal(h.stats().timers, 0);
    gate.resolve(); await flush();
    assert.equal(h.stats().afterFree, 0); assert.equal(h.stats().commits, 1);
});

test('host pause leases release exactly their own token', { timeout: 5000 }, async () => {
    const h = harness(), tokens = new Set(['external']);
    const controller = await h.attach({ acquirePause() { const token = {}; tokens.add(token); return () => tokens.delete(token); } });
    controller.open(); assert.equal(tokens.size, 2);
    controller.close(); assert.deepEqual([...tokens], ['external']);
    controller.open(); await controller.dispose(); assert.deepEqual([...tokens], ['external']);
    assert.deepEqual(h.pauseWrites, []);
});

test('dispose while a live snapshot is delayed prevents entry to apply', { timeout: 5000 }, async () => {
    const h = harness(), gate = deferred(); let snapshots = 0;
    const captured = { code: fixture('report').code, module: null, state_revision: null, presentation: null };
    const controller = await h.attach({ snapshot: async () => { if (++snapshots > 1) await gate.promise; return captured; } });
    h.select(controller); await h.submit(); h.enqueue(controller);
    const processing = h.fire(); await flush();
    const disposal = controller.dispose(); assert.equal(h.stats().frees, 0);
    gate.resolve(); await processing; await disposal;
    assert.equal(h.stats().applyCalls, 0); assert.equal(h.stats().frees, 1); assert.equal(h.stats().afterFree, 0);
});

test('failed initialization removes allocated dialog/model before rejection and permits reattachment', { timeout: 5000 }, async () => {
    const h = harness(), capabilities = fixture('capabilities'); capabilities.versions = [2];
    await assert.rejects(h.attach({ capabilities }), error => error.disposal.state === 'disposed');
    assert.equal(h.stats().created, 1); assert.equal(h.stats().frees, 1);
    assert.equal(h.stats().dialogs, 0); assert.equal(h.stats().listeners, 0);
    const controller = await h.attach(); await controller.dispose();
    assert.equal(h.stats().afterFree, 0);
});

test('legacy v1 application retains accepted truth through disposal and releases its session', { timeout: 5000 }, async () => {
    const applyGate = deferred(), h = harness({ applyGate }), controller = await h.attach({ protocol: 1 });
    h.select(controller); await h.submit(); h.enqueue(controller);
    const processing = h.fire(); await h.applyEntered.promise;
    const disposal = controller.dispose(); assert.equal(h.stats().frees, 0);
    applyGate.resolve(); await processing;
    const result = await disposal;
    assert.equal(h.calls.find(call => call.stage === 'receipt').body.accepted, true);
    assert.equal(result.pendingReceipt, null); assert.equal(result.sessions[0].closed, true);
    assert.equal(h.stats().commits, 1); assert.equal(h.stats().frees, 1); assert.equal(h.stats().afterFree, 0);
});
