export function initializePlayback(initialize) {
    return initialize();
}

export function startPlayback(render) {
    function frame(time) {
        render(time);
        requestAnimationFrame(frame);
    }
    requestAnimationFrame(frame);
}
