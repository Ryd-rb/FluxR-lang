import { DevelopmentOverlay } from '/pkg/fluxr.js';
import { BrowserPreviewSession } from './session-v2.js';

const endpoint = '/__fluxr/';
function noteBudget(draft, limit) {
    // Rust str::trim uses Unicode White_Space (unlike JS trim, this includes
    // U+0085 and excludes U+FEFF). Count the exact canonical submission bytes.
    const canonical = draft.replace(/\r\n/g, '\n')
        .replace(/^\p{White_Space}+|\p{White_Space}+$/gu, '');
    const bytes = new TextEncoder().encode(canonical).length;
    return { canonical, bytes, valid: bytes > 0 && bytes <= limit };
}

function diagnostic(cause, fallback) {
    try {
        const message = String(cause);
        if (message.trim()) return message;
    } catch {}
    return fallback;
}

async function api(path, body) {
    const response = await fetch(
        endpoint + path,
        body === undefined
            ? { cache: 'no-store' }
            : {
                  method: 'POST',
                  headers: { 'Content-Type': 'application/json' },
                  body: JSON.stringify(body),
              },
    );
    if (!response.ok) {
        const error = Error(await response.text());
        error.status = response.status;
        throw error;
    }
    return response.status === 204 ? null : response.json();
}

// Call from a development entry after initializing FluxR WASM. The host owns its clock and checked publication boundary.
export async function attachOverlay({ setPaused, apply, components, instructions, protocol = 1,
    capabilities, snapshot, present }) {
    if (protocol !== 1 && protocol !== 2) throw Error('Unsupported development protocol');
    const vm = new DevelopmentOverlay(JSON.stringify(await api('config')));
    const config = JSON.parse(vm.settings());
    const modal = document.createElement('dialog');
    modal.setAttribute('aria-label', 'Annotate the paused app');
    modal.innerHTML = `<style>
      dialog.fluxr-annotation{position:fixed;inset:0;box-sizing:border-box;width:100vw;height:100dvh;max-width:none;max-height:none;padding:0;margin:0;border:0;background:transparent;color:#effafa;font:16px system-ui;touch-action:none;overflow:hidden}
      .fluxr-annotation::backdrop{background:#10222624}
      .fluxr-annotation .region{position:absolute;box-sizing:border-box;pointer-events:none;border:2px solid #67e0dd;background:#54e2dd25}
      .fluxr-annotation form{position:absolute;bottom:8px;left:8px;right:8px;margin:auto;max-width:560px;background:#18282e;color:#eef6fa;border-radius:8px;padding:8px;display:grid;grid-template-columns:1fr auto;gap:6px;align-items:center}
      .fluxr-annotation button,.fluxr-annotation textarea{font:inherit;margin:0;min-height:44px;box-sizing:border-box;border:1px solid #56727b;border-radius:5px;padding:5px 9px;background:#243c44;color:#fff}
      .fluxr-annotation textarea{width:100%;height:52px;resize:vertical;touch-action:auto}
      .fluxr-annotation .actions{display:flex;gap:4px}.fluxr-annotation [hidden]{display:none}
    </style>
    <div class="region" hidden></div><form><span role="status">Drag an area</span><div class="actions"><button type="button" class="target">Overlay feedback</button><button type="button" class="close" aria-label="Resume app">Resume</button></div><textarea hidden aria-label="Describe the change" aria-describedby="fluxr-note-budget" placeholder="Describe the change"></textarea><button hidden class="send">Send</button><small id="fluxr-note-budget" class="budget" role="status" aria-live="polite"></small></form>`;
    modal.className = 'fluxr-annotation';
    document.body.append(modal);
    const get = (s) => modal.querySelector(s);
    const form = get('form'),
        note = get('textarea'),
        send = get('.send'),
        budget = get('.budget'),
        status = get('[role=status]'),
        region = get('.region');
    let activePointer = null,
        target = 'app',
        session,
        sending = false,
        composing = false,
        previousFocus,
        frozen = [];
    let captured, reportDraft, polling = false;
    if (protocol === 2 && (typeof snapshot !== 'function' || typeof apply !== 'function'))
        throw Error('V2 requires admitted snapshot and checked compare-and-apply callbacks');
    const v2 = protocol === 2 ? await BrowserPreviewSession.connect({ vm, api, capabilities, instructions,
        snapshot, apply, present,
        observe: async () => { if (vm.paused()) frozen = await components(); },
        onWarning: message => { status.textContent = 'Preview activated; observation warning: ' + message; },
    }) : null;
    function updateNoteBudget() {
        const result = noteBudget(note.value, config.note_limit);
        budget.textContent = `${result.bytes}/${config.note_limit} UTF-8 bytes` +
            (result.bytes === 0 ? ' — enter a note' : result.bytes > config.note_limit ? ' — over limit' : '');
        send.disabled = sending || composing || !result.valid;
        return result;
    }
    note.oninput = updateNoteBudget;
    note.oncompositionstart = () => { composing = true; updateNoteBudget(); };
    note.oncompositionend = () => { composing = false; updateNoteBudget(); };
    updateNoteBudget();
    function display(r) {
        Object.assign(region.style, {
            left: r.x + 'px',
            top: r.y + 'px',
            width: r.width + 'px',
            height: r.height + 'px',
        });
        region.hidden = false;
    }
    function editNote() {
        note.hidden = send.hidden = false;
        updateNoteBudget();
        note.focus({ preventScroll: true });
        if (config.touch_keyboard) {
            try {
                navigator.virtualKeyboard?.show();
            } catch {}
        }
    }
    function toggle() {
        if (sending) return;
        const paused = vm.toggle();
        setPaused(paused);
        if (paused) {
            if (v2) {
                const viewport = { width: globalThis.innerWidth ?? 0, height: globalThis.innerHeight ?? 0,
                    device_scale: globalThis.devicePixelRatio ?? 1 };
                try {
                    captured = Promise.resolve(snapshot()).then(value => ({ value: { ...value, viewport } }), error => ({ error }));
                } catch (error) { captured = Promise.resolve({ error }); }
            }
            previousFocus = document.activeElement;
            frozen = JSON.parse(JSON.stringify(components()));
            status.textContent = v2 ? 'Drag an area · revision-pinned previews' : 'Drag an area · legacy unpinned previews';
            note.hidden = send.hidden = region.hidden = true;
            target = 'app';
            activePointer = null;
            modal.showModal();
        } else {
            modal.close();
            previousFocus?.focus?.({ preventScroll: true });
        }
    }
    document.addEventListener(
        'keydown',
        (e) => {
            if (e.key === config.pause_key || (vm.paused() && e.key === 'Escape')) {
                e.preventDefault();
                e.stopImmediatePropagation();
                if (!e.repeat) toggle();
            }
        },
        true,
    );
    for (const action of ['click', 'change', 'input'])
        document.addEventListener(
            action,
            (e) => {
                if (!vm.paused() && e.target instanceof Element) {
                    const el = e.target.closest('[data-fluxr-id],[id]');
                    if (el) vm.event(el.dataset.fluxrId || el.id, action);
                }
            },
            true,
        );
    get('.close').onclick = toggle;
    modal.oncancel = (e) => {
        e.preventDefault();
        toggle();
    };
    get('.target').onclick = () => {
        target = 'overlay';
        const r = form.getBoundingClientRect();
        vm.begin(r.x, r.y);
        display(JSON.parse(vm.drag(r.right, r.bottom)));
        vm.end();
        vm.event('overlay.panel', 'feedback selected');
        editNote();
    };
    modal.onpointerdown = (e) => {
        if (form.contains(e.target) || !e.isPrimary || e.button !== 0 || sending) return;
        activePointer = e.pointerId;
        note.hidden = send.hidden = true;
        modal.setPointerCapture(activePointer);
        vm.begin(e.clientX, e.clientY);
        target = 'app';
        region.hidden = true;
    };
    modal.onpointermove = (e) => {
        if (activePointer === e.pointerId) display(JSON.parse(vm.drag(e.clientX, e.clientY)));
    };
    modal.onpointerup = (e) => {
        if (activePointer !== e.pointerId) return;
        display(JSON.parse(vm.drag(e.clientX, e.clientY)));
        vm.end();
        activePointer = null;
        editNote();
    };
    modal.onpointercancel = () => {
        vm.end();
        activePointer = null;
        region.hidden = true;
    };
    note.onkeydown = (e) => {
        if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && !composing) {
            e.preventDefault();
            form.requestSubmit();
        }
    };
    let receipt;
    async function poll() {
        if (v2) {
            try {
                const outcome = await v2.poll();
                if (outcome?.error) status.textContent = `Preview ${outcome.phase} (${outcome.error.code}): ${outcome.error.message}`;
                else if (outcome?.warnings.length) status.textContent = `Preview ${outcome.phase}; observation warning: ${outcome.warnings[0].message}`;
                else if (outcome) status.textContent = `Preview ${outcome.phase}`;
            }
            catch (error) { status.textContent = diagnostic(error, 'Browser preview delivery failed'); }
            if (!v2.expired) setTimeout(poll, config.poll_ms);
            return;
        }
        try {
            if (!receipt) {
                const patch = await api(session + '/preview');
                if (patch) {
                    let accepted = false, error;
                    try {
                        await apply(patch.source);
                        accepted = true;
                    } catch (e) {
                        error = diagnostic(e, 'Preview application rejected without a diagnostic.');
                    }
                    // Retain the application outcome until its receipt is acknowledged.
                    // Inspection observes a committed candidate; failure cannot undo it.
                    receipt = { attempt: patch.attempt, accepted, error };
                    if (accepted && vm.paused()) {
                        try {
                            frozen = await components();
                        } catch (e) {
                            status.textContent = 'Preview applied; component inspection warning: ' +
                                diagnostic(e, 'Component inspection failed without a diagnostic.');
                        }
                    }
                }
            }
            if (receipt) {
                await api(session + '/receipt', receipt);
                receipt = null;
            }
        } catch (e) {
            status.textContent = e.message;
        }
        setTimeout(poll, config.poll_ms);
    }
    form.onsubmit = async (e) => {
        e.preventDefault();
        if (sending) return;
        const validation = updateNoteBudget();
        if (composing || !validation.valid) return;
        const draft = note.value;
        try {
            sending = true;
            updateNoteBudget();
            const parts =
                target === 'app'
                    ? frozen
                    : [
                          {
                              id: 'overlay.panel',
                              kind: 'annotation panel',
                              bounds: form.getBoundingClientRect().toJSON(),
                          },
                      ];
            const selected = region.getBoundingClientRect();
            for (const c of parts) {
                const b = c.bounds;
                if (
                    c.event &&
                    b.x < selected.right &&
                    b.x + b.width > selected.left &&
                    b.y < selected.bottom &&
                    b.y + b.height > selected.top
                )
                    vm.event(c.id, c.event);
            }
            if (v2) {
                const capture = v2.pendingReport ? { value: {} } : await captured;
                if (!capture || capture.error) throw capture?.error ?? Error('Pause to capture an admitted report base');
                if (!v2.pendingReport) reportDraft = draft;
                await v2.report(validation.canonical, parts, target, capture.value);
                if (!polling) { polling = true; setTimeout(poll, config.poll_ms); }
                if (note.value === reportDraft) note.value = '';
                reportDraft = undefined;
            } else {
                const report = JSON.parse(vm.report(validation.canonical, JSON.stringify(parts), target));
                const reply = await api('report', { session, report, app: location.pathname, instructions });
                const first = !session;
                session = reply.session;
                if (first) setTimeout(poll, config.poll_ms);
                if (note.value === draft) note.value = '';
            }
            sending = false;
            toggle();
        } catch (e) {
            status.textContent = e.message;
        } finally {
            sending = false;
            updateNoteBudget();
        }
    };
}
