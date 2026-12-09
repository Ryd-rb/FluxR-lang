// The local development server substitutes this module for the demo clock.
import { attachOverlay } from '/__fluxr/overlay.js';

let compilerDigest;
async function sha256(bytes) {
    return Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)),
        value => value.toString(16).padStart(2, '0')).join('');
}

export async function initializePlayback(initialize) {
    const response = await fetch(new URL('./pkg/fluxr_bg.wasm', import.meta.url));
    if (!response.ok) throw Error('Cannot load the matching development scene compiler WASM');
    const bytes = await response.arrayBuffer();
    compilerDigest = await sha256(bytes);
    await initialize({ module_or_path: bytes });
}

export function startPlayback(render, editor) {
    if (!compilerDigest || !editor?.source) throw Error('Development playback requires its initialized host context');
    // These are actual admitted JavaScript bindings, not incoming preview pins.
    const bindingDigest = sha256(new TextEncoder().encode(JSON.stringify({ wasm: compilerDigest,
        bindings: editor.bindings.map(binding => Function.prototype.toString.call(binding)) })));
    async function identity(observed = editor.inspect(), source = editor.source()) {
        const presentation = observed.presented === observed.revision
            ? `scene-${observed.revision}-frame-${observed.frames}` : null;
        const source_sha256 = await sha256(new TextEncoder().encode(source));
        return { code: { generation: observed.revision, source_sha256,
            native_digest: await bindingDigest, compiler_sha256: compilerDigest },
            module: null, state_revision: null, presentation, frame: observed.frames };
    }
    async function preview(source, request, signal) {
        const base = await identity();
        if (signal?.aborted) { const error = Error('Overlay attachment disposed'); error.name = 'AbortError'; throw error; }
        if (!['generation', 'source_sha256', 'native_digest', 'compiler_sha256']
            .every(key => base.code[key] === request.expected_code[key]) || editor.inspect().revision !== base.code.generation) {
            const error = Error('Report code revision is no longer current');
            error.code = 'stale_code';
            throw error;
        }
        if (request.payload_format !== 'scene_source' || request.module !== null || request.state.policy !== 'code_independent')
            throw Error('Scene editor supports code-independent scene source only');
        // No await occurs between the final revision fence and checked publication.
        if (!editor.edit('text', source)) throw Error(document.querySelector('#status').textContent);
        return { code: (await identity()).code };
    }
    let paused = false;
    let last;
    let clock;
    let painted;
    let stopped = false, animationFrame;
    function domComponents(scene) {
        const rows = [];
        let more_components = false;
        for (const id of ['bucket', 'rope', 'text', 'typed', 'status']) {
            const element = document.getElementById(id);
            if (!element) { more_components = true; continue; }
            const parent = element.parentElement?.closest('[data-fluxr-id],[id]');
            rows.push({ id: element.dataset?.fluxrId || element.id || id,
                kind: id === 'bucket' || id === 'rope' ? 'Scene channel 41.1' : element.tagName,
                bounds: element.getBoundingClientRect().toJSON(),
                metadata: { stability: 'stable', parent: parent?.dataset?.fluxrId || parent?.id || null,
                    bounds_method: 'client_rect', source: null },
                event: id === 'bucket' || id === 'rope'
                    ? `revision ${scene.revision}, sampled height ${scene.value} mm` : undefined });
        }
        return { components: rows, more_components };
    }
    const cancellation = new AbortController();
    function stopPlayback() {
        stopped = true;
        globalThis.cancelAnimationFrame?.(animationFrame);
        globalThis.removeEventListener?.('pagehide', pagehide);
    }
    function pagehide() { stopPlayback(); cancellation.abort(); }
    globalThis.addEventListener?.('pagehide', pagehide, { once: true });
    function frame(time) {
        if (stopped) return;
        if (last === undefined) clock = time;
        else if (!paused) clock += time - last;
        last = time;
        if (!paused || painted === undefined) {
            render(clock);
            painted = clock;
        }
        if (!stopped) animationFrame = requestAnimationFrame(frame);
    }
    animationFrame = requestAnimationFrame(frame);
    return attachOverlay({
        signal: cancellation.signal,
        protocol: 2,
        capabilities: {
            schema: 'fluxr-development-capabilities-v2', host: 'browser-scene-editor', versions: [1, 2],
            payload_formats: ['scene_source'], source_inspection: false, state_observation: false,
            stepping: false, replay: false, checkpoints: false, restore_code: false, restore_state: false,
            cancellation: false, max_payload_bytes: 1048576, max_reports: 64, max_receipts: 64,
        },
        async snapshot() {
            // A manual accepted edit may not yet have been drawn while paused.
            // Observe that admitted scene before freezing its client rectangles.
            const clock = painted ?? 0;
            const prior = editor.inspect(clock);
            if (prior.presented !== prior.revision) render(clock);
            const observed = editor.inspect(clock);
            const source = editor.source();
            const parts = domComponents(observed);
            const viewport = { width: globalThis.innerWidth ?? 0, height: globalThis.innerHeight ?? 0,
                device_scale: globalThis.devicePixelRatio ?? 1 };
            const captured = identity(observed, source);
            return { ...await captured, ...parts, viewport, clock, tick: null };
        },
        eventGeneration: () => editor.inspect().revision,
        setPaused(value) {
            paused = value;
        },
        getPaused: () => paused,
        apply(source, request, operation) {
            if (request) return preview(source, request, operation?.signal);
            if (!editor.edit('text', source))
                throw Error(document.querySelector('#status').textContent);
            render(painted ?? 0);
        },
        present(activation) {
            if (editor.inspect().revision !== activation.code.generation) return null;
            render(painted ?? 0);
            const observed = editor.inspect();
            return observed.presented === activation.code.generation
                ? `scene-${observed.revision}-frame-${observed.frames}` : null;
        },
        components() {
            return domComponents(editor.inspect(painted ?? 0));
        },
        instructions:
            'Send the complete compact timeline source for this page. Start from well.fluxr or the live compact editor. Channel 41.1 controls the bucket.',
    }).then(controller => {
        const dispose = controller.dispose;
        controller.dispose = () => { stopPlayback(); return dispose(); };
        return controller;
    }).catch((err) => {
        stopPlayback();
        if (err.name !== 'AbortError') document.querySelector('#status').textContent = err.message;
        return null;
    });
}
