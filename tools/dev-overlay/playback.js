// The local development server substitutes this module for the demo clock.
import { attachOverlay } from '/__fluxr/overlay.js';

export function startPlayback(render) {
    let paused = false;
    let last;
    let clock;
    let painted;
    function frame(time) {
        if (last === undefined) clock = time;
        else if (!paused) clock += time - last;
        last = time;
        if (!paused || painted === undefined) {
            render(clock);
            painted = clock;
        }
        requestAnimationFrame(frame);
    }
    requestAnimationFrame(frame);
    attachOverlay({
        setPaused(value) {
            paused = value;
        },
        apply(source) {
            if (!window.sceneEditor.edit('text', source))
                throw Error(document.querySelector('#status').textContent);
            render(painted ?? 0);
        },
        components() {
            const scene = window.sceneEditor?.inspect(painted ?? 0);
            return ['bucket', 'rope', 'text', 'typed', 'status'].map((id) => ({
                id,
                kind:
                    id === 'bucket' || id === 'rope'
                        ? 'Scene channel 41.1'
                        : document.getElementById(id).tagName,
                bounds: document.getElementById(id).getBoundingClientRect().toJSON(),
                event:
                    id === 'bucket' || id === 'rope'
                        ? `revision ${scene?.revision}, sampled height ${scene?.value} mm`
                        : undefined,
            }));
        },
        instructions:
            'Send the complete compact timeline source for this page. Start from well.fluxr or the live compact editor. Channel 41.1 controls the bucket.',
    }).catch((err) => {
        document.querySelector('#status').textContent = err.message;
    });
}
