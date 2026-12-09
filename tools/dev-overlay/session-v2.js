// Internal v2 transport. The app owns admitted identities and atomic publication.
function problem(code, cause) {
    let message;
    try { message = String(cause); } catch {}
    if (!message?.trim()) message = 'No diagnostic supplied';
    const encoder = new TextEncoder();
    if (encoder.encode(message).length > 2048) {
        let prefix = '', bytes = 0;
        for (const character of message) {
            const size = encoder.encode(character).length;
            if (bytes + size > 2045) break;
            prefix += character;
            bytes += size;
        }
        message = prefix + '…';
    }
    return { code, message };
}

export class BrowserPreviewSession {
    static async connect(options) {
        const capabilities = JSON.parse(options.vm.protocol_validate(JSON.stringify(options.capabilities)));
        if (capabilities.schema !== 'fluxr-development-capabilities-v2') throw Error('Expected v2 host capabilities');
        const info = await options.api('v2/session', capabilities);
        return new BrowserPreviewSession({ ...options, capabilities }, info);
    }

    constructor(options, info) {
        Object.assign(this, options);
        this.info = info;
        this.session = info.session;
        this.reports = new Map();
        this.completed = new Map();
        this.pendingReport = null;
        this.outcome = null;
        this.expired = false;
        this.running = null;
        this.state = 'ready';
    }

    validate(value) { return JSON.parse(this.vm.protocol_validate(JSON.stringify(value))); }
    assertActive() {
        if (this.isActive?.() === false) {
            const error = Error('Overlay attachment disposed'); error.name = 'AbortError'; throw error;
        }
    }
    async call(path, body) {
        try { return await this.api(`v2/${this.session}/${path}`, body); }
        catch (error) {
            if (error.status === 410) { this.expired = true; this.state = 'expired'; }
            throw error;
        }
    }

    async report(note, parts, target, capture) {
        this.assertActive();
        if (this.expired) throw Error('Browser session expired; explicitly reconnect before sending another report');
        if (!this.pendingReport) {
            if (this.reports.size >= 64) throw Error('Browser report capacity reached; explicitly reconnect');
            const context = {
                schema: 'fluxr-development-report-v2', session: this.session, report: this.info.report,
                host: this.capabilities.host, module: capture.module ?? null, code: capture.code,
                state_revision: capture.state_revision ?? null, presentation: capture.presentation ?? null,
                annotation: { capture: { clock: capture.clock ?? null, frame: capture.frame ?? null,
                    viewport: capture.viewport ?? null, instructions: this.instructions ?? '',
                    more_components: capture.more_components === true, tick: capture.tick ?? null,
                    ...(Array.isArray(capture.events) ? { events: capture.events,
                        event_range: capture.event_range, history_available: capture.history_available === true } : {}) } },
            };
            this.pendingReport = JSON.parse(this.vm.report_v2(note, JSON.stringify(parts), target, JSON.stringify(context)));
            this.reports.set(this.pendingReport.report, this.pendingReport);
        }
        this.state = 'report_delivery';
        this.info = await this.call('report', this.pendingReport);
        const delivered = this.pendingReport;
        this.pendingReport = null;
        this.state = 'ready';
        return delivered;
    }

    poll() {
        if (!this.running) this.running = this.advance().finally(() => { this.running = null; });
        return this.running;
    }

    async evaluate(request) {
        this.assertActive();
        const receipt = { schema: 'fluxr-development-receipt-v2', session: request.session,
            report: request.report, attempt: request.attempt, candidate: request.candidate,
            payload_sha256: request.payload_sha256, phase: 'rejected', accepted: false,
            code: null, presentation: null, error: null, warnings: [], duplicate: false };
        const report = this.reports.get(request.report);
        const reject = (error, phase = 'rejected') => { receipt.phase = phase; receipt.error = error; return receipt; };
        if (!report) return reject(problem('expired', 'Report capture is no longer retained'), 'expired');
        if (!this.capabilities.payload_formats.includes(request.payload_format))
            return reject(problem('unsupported', 'Host does not support this payload format'));
        let activation;
        let applying = false;
        try {
            const live = await this.snapshot();
            this.assertActive();
            const mismatch = JSON.parse(this.vm.protocol_check_base(JSON.stringify(request), JSON.stringify(report), JSON.stringify(live)));
            if (mismatch) return reject(mismatch);
            this.state = 'applying';
            applying = true;
            // The adapter must repeat the compare at its actual commit boundary.
            activation = await this.apply(request.payload, request);
        } catch (error) {
            if (!applying && error?.name === 'AbortError') throw error;
            if (error?.name === 'AbortError' && this.isActive?.() === false)
                return reject(problem('cancelled', error), 'cancelled');
            return reject(problem(error?.code === 'stale_code' || error?.code === 'stale_state' ? error.code : 'validation', error));
        }
        try {
            Object.assign(receipt, { phase: 'activated', accepted: true, code: activation?.code });
            this.validate(receipt);
        } catch {
            Object.assign(receipt, { accepted: false, code: null });
            return reject(problem('unknown', 'Apply returned without valid host-issued activation evidence; recapture before proceeding'), 'unknown');
        }
        // Successful publication is retained before optional presentation/inspection.
        this.outcome = { request, receipt };
        if (this.isActive?.() === false) return receipt;
        const warning = error => {
            receipt.warnings.push(problem('observation', error));
            try { this.onWarning?.(receipt.warnings[receipt.warnings.length - 1].message); } catch {}
        };
        if (this.present) {
            try {
                const presentation = await this.present(activation);
                if (presentation !== null && presentation !== undefined) {
                    const presented = this.validate({ ...receipt, phase: 'presented', presentation });
                    Object.assign(receipt, presented);
                }
            } catch (error) { warning(error); }
        }
        if (this.isActive?.() !== false) {
            try { await this.observe?.(); } catch (error) { warning(error); }
        }
        return receipt;
    }

    async advance() {
        this.assertActive();
        if (this.expired) throw Error('Browser session expired; retained outcomes will not be replayed');
        if (!this.outcome) {
            const incoming = await this.call('preview');
            this.assertActive();
            if (!incoming) { this.state = 'idle'; return; }
            const request = this.validate(incoming);
            if (request.schema !== 'fluxr-development-request-v2' || request.session !== this.session)
                throw Error('Preview does not belong to this v2 browser session');
            const prior = this.completed.get(request.attempt);
            if (prior) {
                if (JSON.stringify(prior.request) !== JSON.stringify(request)) throw Error('Conflicting request for a completed browser attempt');
                this.outcome = prior;
            } else {
                if (this.completed.size >= 64) throw Error('Browser receipt capacity reached; explicitly reconnect');
                const receipt = this.validate(await this.evaluate(request));
                this.outcome = { request, receipt };
                this.completed.set(request.attempt, this.outcome);
                // Observation cannot change the retained application outcome.
                try { this.onOutcome?.(receipt); } catch {}
            }
        }
        if (this.isActive?.() === false) { this.state = 'disposed'; return this.outcome.receipt; }
        this.state = 'receipt_delivery';
        const reply = await this.call('receipt', this.outcome.receipt);
        const acknowledged = this.validate(reply.receipt);
        if (JSON.stringify({ ...acknowledged, duplicate: false }) !== JSON.stringify(this.outcome.receipt))
            throw Error('Receipt acknowledgement does not match the retained application outcome');
        const delivered = this.outcome.receipt;
        this.info = reply;
        this.outcome = null;
        this.state = 'ready';
        return delivered;
    }
}
