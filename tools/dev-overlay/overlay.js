import { DevelopmentOverlay } from '/pkg/fluxr.js';

const endpoint = '/__fluxr/';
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
    if (!response.ok) throw Error(await response.text());
    return response.status === 204 ? null : response.json();
}

// Call from a development entry after initializing FluxR WASM. The host owns its clock and checked publication boundary.
export async function attachOverlay({ setPaused, apply, components, instructions }) {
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
    <div class="region" hidden></div><form><span role="status">Drag an area</span><div class="actions"><button type="button" class="target">Overlay feedback</button><button type="button" class="close" aria-label="Resume app">Resume</button></div><textarea hidden aria-label="Describe the change" placeholder="Describe the change"></textarea><button hidden class="send">Send</button></form>`;
    modal.className = 'fluxr-annotation';
    document.body.append(modal);
    const get = (s) => modal.querySelector(s);
    const form = get('form'),
        note = get('textarea'),
        send = get('.send'),
        status = get('[role=status]'),
        region = get('.region');
    let activePointer = null,
        target = 'app',
        session,
        sending = false,
        previousFocus,
        frozen = [];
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
            previousFocus = document.activeElement;
            frozen = components();
            status.textContent = 'Drag an area';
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
        if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
            e.preventDefault();
            form.requestSubmit();
        }
    };
    let receipt;
    async function poll() {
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
        try {
            sending = true;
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
            const report = JSON.parse(vm.report(note.value, JSON.stringify(parts), target));
            const reply = await api('report', { session, report, app: location.pathname, instructions });
            const first = !session;
            session = reply.session;
            if (first) setTimeout(poll, config.poll_ms);
            note.value = '';
            sending = false;
            toggle();
        } catch (e) {
            status.textContent = e.message;
        } finally {
            sending = false;
        }
    };
}
