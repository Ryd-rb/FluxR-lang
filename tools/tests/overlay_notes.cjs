// Run from the repository root: node --test tools/tests/overlay_notes.cjs
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');

const source = fs.readFileSync(path.join(__dirname, '../dev-overlay/overlay.js'), 'utf8')
    .replace("import { DevelopmentOverlay } from '/pkg/fluxr.js';", '')
    .replace("import { BrowserPreviewSession } from './session-v2.js';", '')
    .replace('export async function attachOverlay', 'async function attachOverlay');
const fixtures = require('../../tests/fixtures/overlay-note-budget.json');

async function harness({ limit = 4096, rejectReport = false, post = async () => {} } = {}) {
    const nodes = new Map(), listeners = new Map(), reports = [], posts = [];
    const node = () => ({ value: '', style: {}, textContent: '', hidden: false,
        focus() {}, setAttribute() {}, showModal() {}, close() {},
        getBoundingClientRect: () => ({ toJSON: () => ({}) }) });
    const modal = node();
    modal.querySelector = selector => {
        if (!nodes.has(selector)) nodes.set(selector, node());
        return nodes.get(selector);
    };
    let paused = false;
    class DevelopmentOverlay {
        reset_history() {}
        begin() {}
        end() {}
        drag() { return JSON.stringify({x:0,y:0,width:1,height:1}); }
        settings() { return JSON.stringify({ pause_key: 'F12', poll_ms: 200, note_limit: limit }); }
        toggle() { return paused = !paused; }
        paused() { return paused; }
        report(note) {
            reports.push(note);
            if (rejectReport) throw Error('authoritative rejection');
            return JSON.stringify({ request: note });
        }
    }
    const context = vm.createContext({ TextEncoder, DevelopmentOverlay, AbortController, clearTimeout() {},
        document: { createElement: () => modal, body: { append() {} },
            addEventListener: (name, callback) => listeners.set(name, callback) },
        location: { pathname: '/' }, setTimeout() {},
        fetch: async (url, options) => {
            if (url.endsWith('/config')) return { ok: true, status: 200, json: async () => ({}) };
            assert.ok(url.endsWith('/report'));
            posts.push(JSON.parse(options.body));
            await post();
            return { ok: true, status: 200, json: async () => ({ session: 'session-note' }) };
        },
    });
    vm.runInContext(source, context, { filename: 'overlay.js' });
    await context.attachOverlay({ setPaused() {}, apply() {}, components: () => [], instructions: '' });
    listeners.get('keydown')({ key: 'F12', preventDefault() {}, stopImmediatePropagation() {} });
    nodes.get('.empty').onclick();
    const note = nodes.get('textarea'), send = nodes.get('.send'), form = nodes.get('form');
    let requests = 0;
    const submit = () => form.onsubmit({ preventDefault() {} });
    form.requestSubmit = () => { requests++; return submit(); };
    return { context, note, send, reports, posts, submit,
        budget: nodes.get('.budget'), status: nodes.get('[role=status]'),
        edit: draft => { note.value = draft; note.oninput(); },
        paused: () => paused, requests: () => requests };
}

test('browser production canonicalization agrees with shared UTF-8 fixtures', { timeout: 2000 }, async () => {
    const h = await harness();
    for (const [index, fixture] of fixtures.entries()) {
        const result = h.context.noteBudget(fixture.draft, fixture.limit);
        assert.equal(result.canonical, fixture.canonical, `canonical fixture ${index}`);
        assert.equal(result.bytes, fixture.bytes, `bytes fixture ${index}`);
        assert.equal(result.valid, fixture.valid, `valid fixture ${index}`);
    }
});

test('8192-byte pasted draft stays intact, blocks send, and becomes sendable after editing', { timeout: 2000 }, async () => {
    const h = await harness();
    const draft = 'é'.repeat(4096);
    h.edit(draft);
    h.note.selectionStart = 2;
    h.note.selectionEnd = 4090;
    assert.match(h.budget.textContent, /8192\/4096 UTF-8 bytes.*over limit/);
    assert.equal(h.send.disabled, true);
    await h.submit();
    assert.equal(h.reports.length, 0);
    assert.equal(h.posts.length, 0);
    assert.equal(h.note.value, draft);
    assert.equal(h.note.selectionStart, 2);
    assert.equal(h.note.selectionEnd, 4090);
    h.edit('é'.repeat(2048));
    assert.equal(h.send.disabled, false);
    assert.match(h.budget.textContent, /^4096\/4096 UTF-8 bytes$/);
    await h.submit();
    assert.equal(h.reports[0], 'é'.repeat(2048));
});

test('submission sends the canonical note without rewriting the draft before acceptance', { timeout: 2000 }, async () => {
    const h = await harness({ limit: 6, rejectReport: true });
    const draft = ' \r\né🙂\r\n ';
    h.edit(draft);
    h.note.selectionStart = 3;
    h.note.selectionEnd = 6;
    await h.submit();
    assert.equal(h.reports[0], 'é🙂');
    assert.equal(h.note.value, draft);
    assert.equal(h.note.selectionStart, 3);
    assert.equal(h.note.selectionEnd, 6);
    assert.match(h.status.textContent, /authoritative rejection/);
    assert.equal(h.send.disabled, false);
    assert.equal(h.paused(), true);
});

test('composition preserves intermediate surrogate input and cannot submit until completion', { timeout: 2000 }, async () => {
    const h = await harness({ limit: 4 });
    h.note.oncompositionstart();
    h.edit('\ud83d');
    assert.equal(h.note.value, '\ud83d');
    assert.equal(h.send.disabled, true);
    h.note.onkeydown({ key: 'Enter', shiftKey: false, isComposing: false, preventDefault() { throw Error('must not capture IME Enter'); } });
    await h.submit();
    assert.equal(h.requests(), 0);
    assert.equal(h.reports.length, 0);
    h.edit('🙂');
    h.note.oncompositionend();
    assert.equal(h.note.value, '🙂');
    assert.equal(h.send.disabled, false);
    assert.match(h.budget.textContent, /^4\/4 UTF-8 bytes$/);
    await h.note.onkeydown({ key: 'Enter', shiftKey: false, isComposing: false, preventDefault() {} });
    // The production handler starts requestSubmit without awaiting its result.
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(h.requests(), 1);
    assert.equal(h.reports[0], '🙂');
});

test('Unicode whitespace is empty while BOM is valid content', { timeout: 2000 }, async () => {
    const h = await harness({ limit: 3 });
    h.edit(' \u0085\u2003\r\n');
    assert.equal(h.send.disabled, true);
    await h.submit();
    assert.equal(h.reports.length, 0);
    h.edit(' \ufeff ');
    assert.equal(h.send.disabled, false);
    await h.submit();
    assert.equal(h.reports[0], '\ufeff');
});

test('request failure preserves selection and draft for retry', { timeout: 2000 }, async () => {
    let reject = true;
    const h = await harness({ post: async () => { if (reject) throw Error('delivery unavailable'); } });
    h.edit('edited 🙂');
    h.note.selectionStart = 7;
    h.note.selectionEnd = 9;
    await h.submit();
    assert.equal(h.note.value, 'edited 🙂');
    assert.equal(h.note.selectionStart, 7);
    assert.equal(h.note.selectionEnd, 9);
    assert.equal(h.send.disabled, false);
    reject = false;
    await h.submit();
    assert.equal(h.posts.length, 2);
    assert.equal(h.note.value, '');
});

test('accepted delivery does not clear a newer draft edited while sending', { timeout: 2000 }, async () => {
    let finish;
    const gate = new Promise(resolve => { finish = resolve; });
    const h = await harness({ post: () => gate });
    h.edit('submitted');
    const pending = h.submit();
    assert.equal(h.send.disabled, true);
    h.edit('newer draft 🙂');
    finish();
    await pending;
    assert.equal(h.posts[0].report.request, 'submitted');
    assert.equal(h.note.value, 'newer draft 🙂');
    assert.equal(h.send.disabled, false);
});
