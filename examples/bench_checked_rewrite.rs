//! Cost of validating a proposed division specialization for each fresh module.
//! Run in release mode with typed-jit on a supported host. No policy changes.
use fluxr::structured::{
    ExecutionRoute, Limits, SourceDocument, Workspace,
    guarded::{GuardPolicy, GuardPrepareStatus, GuardRoute},
    tiering::TierPin,
};
use serde_json::json;
use std::{
    hint::black_box,
    sync::atomic::{AtomicBool, Ordering},
};
mod bound_support;
use bound_support::measure;

const SOURCE: &str = "fluxr 1\npub run 2 x uint y uint uint ret div x y\n";
const PIN: TierPin = TierPin {
    generation: 31,
    revision: 17,
};
const LIMITS: Limits = Limits {
    instructions: 4,
    cells: 6,
    frames: 1,
};
const DIVISOR: u64 = 32;
const ARMS: [&str; 6] = [
    "generic",
    "validated",
    "portable",
    "rust",
    "rust_checked",
    "rust_guard",
];
type Sample = [u64; 3];

struct Outcome {
    sum: u64,
    warm: Sample,
    validation: Sample,
    preparation: Sample,
    generic_bytes: usize,
    variant_bytes: usize,
}

fn rows(round: usize, mixed: bool) -> Vec<[u64; 2]> {
    let mut state = 0x9fe5_1982_9cd1_011du64 ^ (round as u64);
    (0..4096)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let y = if mixed && i % 2 == 1 {
                state.rotate_left(11) | 1
            } else {
                DIVISOR
            };
            let x = match i % 64 {
                0 => 0,
                1 => u64::MAX,
                2 => y,
                3 => 1 << 63,
                _ => state,
            };
            [x, y]
        })
        .collect()
}

fn run_batch(data: &[[u64; 2]], count: usize, mut eval: impl FnMut(u64, u64) -> u64) -> u64 {
    let mut sum = 7u64;
    for i in 0..count {
        let [x, y] = black_box(data[i % data.len()]);
        sum = sum.rotate_left(13).wrapping_add(black_box(eval(x, y)));
    }
    sum
}

#[inline(never)]
fn checked_rust<const SHIFT: bool>(
    x: u64,
    y: u64,
    pin: TierPin,
    budget: Limits,
    cancel: &AtomicBool,
) -> Option<u64> {
    if pin != PIN
        || cancel.load(Ordering::Acquire)
        || budget.frames < 1
        || budget.cells < 6
        || budget.instructions < 4
    {
        return None;
    }
    if SHIFT && y == DIVISOR {
        Some(x >> 5)
    } else {
        x.checked_div(y)
    }
}

fn control<const CHECK: bool, const SHIFT: bool>(
    data: &[[u64; 2]],
    count: usize,
    stop: &AtomicBool,
) -> (u64, Sample) {
    let mut eval = |x: u64, y: u64| {
        if CHECK {
            checked_rust::<SHIFT>(x, y, black_box(PIN), black_box(LIMITS), stop).unwrap()
        } else {
            x.checked_div(y).unwrap()
        }
    };
    // The Rust controls already know the shape. They have no JIT preparation.
    for x in 200..208 {
        assert_eq!(eval(black_box(x), DIVISOR), x / DIVISOR);
    }
    measure(|| run_batch(data, count, &mut eval))
}

fn evaluate(arm: &str, data: &[[u64; 2]], count: usize) -> Outcome {
    let cancel = AtomicBool::new(false);
    let mut validation = [0; 3];
    let mut preparation = [0; 3];
    let mut generic_bytes = 0;
    let mut variant_bytes = 0;
    let (sum, warm) = match arm {
        "rust" => control::<false, false>(data, count, &cancel),
        "rust_checked" => control::<true, false>(data, count, &cancel),
        "rust_guard" => control::<true, true>(data, count, &cancel),
        "validated" => {
            let module = SourceDocument::parse(SOURCE).unwrap().compile().unwrap();
            let (report, cost) = measure(|| {
                use fluxr::testing::{
                    reducer::{ReplaySource, ReplayTarget},
                    rewrite::{
                        Proposal, RewriteGrant, RewritePin, RewriteRequest, ValidationOptions,
                        validate,
                    },
                };
                let request = RewriteRequest {
                    source: ReplaySource::new("bench.fluxr", SOURCE),
                    export: "run".into(),
                    pin: RewritePin {
                        generation: PIN.generation,
                        revision: PIN.revision,
                    },
                    divisor: DIVISOR,
                    proposal: Proposal::ExistingGuardedShift,
                };
                let grant = RewriteGrant {
                    document: "bench.fluxr".into(),
                    source_sha256: request.source.sha256.clone(),
                    export: "run".into(),
                    pin: request.pin,
                    divisor: DIVISOR,
                    proposal: Proposal::ExistingGuardedShift,
                    target: ReplayTarget::current(),
                };
                validate(&request, &grant, &ValidationOptions::default()).unwrap()
            });
            assert!(
                report.semantics_passed && report.native_guard_tested && report.witness.is_none()
            );
            assert!(!report.deployment_authorized && !report.benefit_proven);
            assert_eq!(report.coverage.bounded_pairs, 65536);
            assert_eq!(report.coverage.independent_checks, 102358);
            validation = cost;
            let mut work = Workspace::default();
            let mut call = module
                .bind_guarded_u64_division(
                    "run",
                    PIN,
                    GuardPolicy {
                        min_observations: 8,
                        max_variants: 1,
                        max_preparations: 1,
                        max_code_bytes: 4096,
                    },
                )
                .unwrap();
            for x in 200..208 {
                let (v, route) = call.run_with_route(x, DIVISOR, LIMITS, PIN, &cancel, &mut work);
                assert_eq!(route, GuardRoute::GenericJit);
                assert_eq!(v.unwrap(), x / DIVISOR);
            }
            let (prepared, cost) = measure(|| call.prepare_divisor(DIVISOR, PIN, &cancel));
            preparation = cost;
            assert_eq!(prepared.status, GuardPrepareStatus::Ready);
            generic_bytes = call.resources().generic_code_bytes;
            variant_bytes = call.resources().variant_code_bytes;
            assert!(generic_bytes > 0 && variant_bytes > 0);
            let outcome = measure(|| {
                run_batch(data, count, |x, y| {
                    let (v, route) = call.run_with_route(
                        x,
                        y,
                        black_box(LIMITS),
                        black_box(PIN),
                        &cancel,
                        &mut work,
                    );
                    assert_eq!(
                        route,
                        if y == DIVISOR {
                            GuardRoute::GuardHit
                        } else {
                            GuardRoute::GenericJit
                        }
                    );
                    v.unwrap()
                })
            });
            assert_eq!(
                call.stats().hits as usize,
                if data[1][1] == DIVISOR {
                    count
                } else {
                    count / 2
                }
            );
            outcome
        }
        "generic" | "portable" => {
            let module = SourceDocument::parse(SOURCE).unwrap().compile().unwrap();
            let mut work = Workspace::default();
            let call = module.bind_u64_binary("run", PIN.generation).unwrap();
            generic_bytes = call.code_bytes();
            assert!(generic_bytes > 0, "supported typed-jit required");
            let mut eval = |x, y| {
                let (v, r) = call.run_with_route(
                    x,
                    y,
                    black_box(LIMITS),
                    black_box(PIN.generation),
                    &cancel,
                    &mut work,
                );
                assert_eq!(r, ExecutionRoute::TypedJit);
                v.unwrap()
            };
            if arm == "portable" {
                // Force the portable control on the same bound handle, including its cold binding.
                let mut portable = |x, y| {
                    call.run_portable_with(
                        x,
                        y,
                        black_box(LIMITS),
                        black_box(PIN.generation),
                        &cancel,
                        &mut work,
                    )
                    .unwrap()
                };
                for x in 200..208 {
                    assert_eq!(portable(x, DIVISOR), x / DIVISOR);
                }
                measure(|| run_batch(data, count, &mut portable))
            } else {
                for x in 200..208 {
                    assert_eq!(eval(x, DIVISOR), x / DIVISOR);
                }
                measure(|| run_batch(data, count, &mut eval))
            }
        }
        _ => unreachable!(),
    };
    Outcome {
        sum,
        warm,
        validation,
        preparation,
        generic_bytes,
        variant_bytes,
    }
}

fn main() {
    fluxr::telemetry::configure("off").unwrap();
    let rounds = std::env::args()
        .nth(1)
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(20);
    assert!((1..=64).contains(&rounds));
    let mut samples = Vec::new();
    for round in 0..rounds {
        for j in 0..4 {
            let mode = (round + j) % 4;
            let mixed = mode % 2 != 0;
            let count = if mode < 2 { 4096 } else { 262144 };
            let data = rows(round, mixed);
            let expected = run_batch(&data, count, |x, y| x / y);
            for offset in 0..ARMS.len() {
                let arm = ARMS[(round + offset + mode) % ARMS.len()];
                let (o, total) = measure(|| evaluate(arm, &data, count));
                assert_eq!(o.sum, expected);
                samples.push(json!({"round":round,"mixed":mixed,"count":count,"arm":arm,
                  "total":total,"warm":o.warm,"validation":o.validation,"preparation":o.preparation,
                  "generic_bytes":o.generic_bytes,"variant_bytes":o.variant_bytes,"sum":o.sum}));
            }
        }
    }
    println!(
        "{}",
        json!({"divisor":DIVISOR,"units":["ns","allocations","requested_bytes"],"samples":samples})
    );
}
