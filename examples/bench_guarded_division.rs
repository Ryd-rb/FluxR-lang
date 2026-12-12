//! Matched warmed division controls after an independent training prefix.
//! Timed batches include row selection, route checks and checksum folding.
//! Run with --release --features typed-jit on a supported host.
use fluxr::structured::{
    ExecutionRoute, Limits, Module, Workspace,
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

const PIN: TierPin = TierPin {
    generation: 19,
    revision: 7,
};
const LIMITS: Limits = Limits {
    instructions: 4,
    cells: 6,
    frames: 1,
};
const Y: u64 = 8;
const WIDTH: usize = 512;
const ARMS: [&str; 7] = [
    "rust_kernel",
    "rust_shift",
    "rust_checked",
    "rust_checked_shift",
    "portable",
    "generic",
    "guarded",
];
const TRACES: [&str; 5] = ["stable", "mostly", "alternating", "changed", "adversarial"];
fn policy() -> GuardPolicy {
    GuardPolicy {
        min_observations: 8,
        max_variants: 2,
        max_preparations: 8,
        max_code_bytes: 4096,
    }
}
fn module() -> Module {
    Module::compile_compact("v2 (pub run (x:u64 y:u64) u64 = (/ x y))").unwrap()
}

fn trace(round: usize, mode: usize) -> Vec<[u64; 2]> {
    let mut s = 0xbc12_8997_a534_c817u64 ^ (round as u64);
    (0..WIDTH)
        .map(|i| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let x = match i % 64 {
                0 => 0,
                1 => u64::MAX,
                2 => 1 << 63,
                _ => s,
            };
            let other = s.rotate_left(21) | 1;
            let y = match mode {
                0 => Y,
                1 if i % 8 != 0 => Y,
                2 if i % 2 == 0 => Y,
                4 if i % 128 == 0 => 0,
                4 => 1u64 << ((i * 37) % 64),
                _ => other,
            };
            [x, y]
        })
        .collect()
}

// The raw kernel includes an explicit zero check. The checked adapter adds
// the same entry pin, cancellation and limit checks on these test inputs.
// None models failure only; FluxR retains the complete portable diagnostic.
#[inline(never)]
fn kernel<const SPECIAL: bool>(x: u64, y: u64) -> Option<u64> {
    if SPECIAL && y == Y {
        Some(x >> 3)
    } else {
        x.checked_div(y)
    }
}
#[inline(never)]
fn checked<const SPECIAL: bool>(
    x: u64,
    y: u64,
    limits: Limits,
    pin: TierPin,
    cancel: &AtomicBool,
) -> Option<u64> {
    if pin != PIN
        || cancel.load(Ordering::Acquire)
        || limits.instructions < 4
        || limits.cells < 6
        || limits.frames < 1
    {
        return None;
    }
    if SPECIAL && y == Y {
        Some(x >> 3)
    } else {
        x.checked_div(y)
    }
}
fn fold(sum: u64, v: Option<u64>) -> u64 {
    sum.rotate_left(7)
        .wrapping_mul(31)
        .wrapping_add(v.unwrap_or(0x2a97_3bf1_167e_a010))
}
fn batch(
    rows: &[[u64; 2]],
    count: usize,
    mut call: impl FnMut(u64, u64) -> Option<u64>,
) -> (u64, [u64; 3]) {
    measure(|| {
        let mut sum = 17;
        for i in 0..count {
            let [x, y] = black_box(rows[i & (WIDTH - 1)]);
            sum = fold(sum, black_box(call(x, y)));
        }
        sum
    })
}

fn main() {
    fluxr::telemetry::configure("off").unwrap();
    let args: Vec<_> = std::env::args()
        .skip(1)
        .map(|s| s.parse::<usize>().unwrap())
        .collect();
    let rounds = args.first().copied().unwrap_or(21);
    let count = args.get(1).copied().unwrap_or(32768);
    assert!((1..=64).contains(&rounds) && (WIDTH..=262144).contains(&count) && count % WIDTH == 0);
    let cancel = AtomicBool::new(false);
    let mut results = Vec::new();
    for round in 0..rounds {
        let (a, parse) = measure(module);
        let b = module();
        // Fresh, independent module caches for the two cold preparations.
        let generic = || measure(|| a.bind_u64_binary("run", PIN.generation).unwrap());
        let guarded = || measure(|| b.bind_guarded_u64_division("run", PIN, policy()).unwrap());
        let ((base, base_ns), (mut fast, guard_ns)) = if round % 2 == 0 {
            (generic(), guarded())
        } else {
            let second = guarded();
            (generic(), second)
        };
        assert!(
            base.code_bytes() > 0,
            "requires a supported typed-jit target"
        );
        let mut gw = Workspace::default();
        let mut bw = Workspace::default();
        let mut pw = Workspace::default();
        let (_, train) = measure(|| {
            for x in 41..49 {
                let (v, r) = fast.run_with_route(x, Y, LIMITS, PIN, &cancel, &mut gw);
                assert_eq!(r, GuardRoute::GenericJit);
                assert_eq!(v.unwrap(), x / Y);
            }
        });
        let (prep, prepare) = measure(|| fast.prepare_divisor(black_box(Y), PIN, &cancel));
        assert_eq!(prep.status, GuardPrepareStatus::Ready);
        let resources = fast.resources();
        assert_eq!(resources.active_variants, 1);
        assert_eq!(resources.variant_code_bytes, prep.code_bytes);
        assert_eq!(resources.generic_code_bytes, base.code_bytes());
        let mut traces = Vec::new();
        for offset in 0..TRACES.len() {
            let mode = (offset + round) % TRACES.len();
            let rows = trace(round, mode);
            let expected = rows
                .iter()
                .cycle()
                .take(count)
                .fold(17, |sum, &[x, y]| fold(sum, x.checked_div(y)));
            let hit_count = rows.iter().filter(|r| r[1] == Y).count() * count / WIDTH;
            let traps = rows.iter().filter(|r| r[1] == 0).count() * count / WIDTH;
            for &[x, y] in &rows {
                let oracle = base
                    .run_portable_with(x, y, LIMITS, PIN.generation, &cancel, &mut pw)
                    .map_err(|e| e.to_string());
                assert_eq!(oracle.as_ref().ok().copied(), x.checked_div(y));
                let (g, _) = base.run_with_route(x, y, LIMITS, PIN.generation, &cancel, &mut bw);
                let (h, _) = fast.run_with_route(x, y, LIMITS, PIN, &cancel, &mut gw);
                assert_eq!(oracle, g.map_err(|e| e.to_string()));
                assert_eq!(oracle, h.map_err(|e| e.to_string()));
            }
            let mut samples = Vec::new();
            for slot in 0..ARMS.len() {
                let arm = (slot + round + mode) % ARMS.len();
                let hits = fast.stats().hits;
                let (sum, cost) = match arm {
                    0 => batch(&rows, count, kernel::<false>),
                    1 => batch(&rows, count, kernel::<true>),
                    2 => batch(&rows, count, |x, y| {
                        checked::<false>(x, y, black_box(LIMITS), black_box(PIN), &cancel)
                    }),
                    3 => batch(&rows, count, |x, y| {
                        checked::<true>(x, y, black_box(LIMITS), black_box(PIN), &cancel)
                    }),
                    4 => batch(&rows, count, |x, y| {
                        base.run_portable_with(
                            x,
                            y,
                            black_box(LIMITS),
                            black_box(PIN.generation),
                            &cancel,
                            &mut pw,
                        )
                        .ok()
                    }),
                    5 => batch(&rows, count, |x, y| {
                        let (v, r) = base.run_with_route(
                            x,
                            y,
                            black_box(LIMITS),
                            black_box(PIN.generation),
                            &cancel,
                            &mut bw,
                        );
                        assert_eq!(
                            r,
                            if y == 0 {
                                ExecutionRoute::Portable
                            } else {
                                ExecutionRoute::TypedJit
                            }
                        );
                        v.ok()
                    }),
                    _ => batch(&rows, count, |x, y| {
                        let (v, r) = fast.run_with_route(
                            x,
                            y,
                            black_box(LIMITS),
                            black_box(PIN),
                            &cancel,
                            &mut gw,
                        );
                        assert_eq!(
                            r,
                            if y == Y {
                                GuardRoute::GuardHit
                            } else if y == 0 {
                                GuardRoute::Portable
                            } else {
                                GuardRoute::GenericJit
                            }
                        );
                        v.ok()
                    }),
                };
                assert_eq!(sum, expected);
                if arm == 6 {
                    assert_eq!(fast.stats().hits - hits, hit_count as u64);
                }
                samples.push(json!({"arm":ARMS[arm],"cost":cost,"sum":sum}));
            }
            traces.push(json!({"trace":TRACES[mode],"hits":hit_count,"traps":traps,"checksum":expected,"samples":samples}));
        }
        let (_, retire) = measure(|| drop(fast));
        results.push(json!({"round":round,"compile_source":parse,"bind_generic":base_ns,"bind_guarded":guard_ns,
      "training":train,"prepare":prepare,"compiler_ns":prep.elapsed_ns,"retire":retire,
      "generic_bytes":base.code_bytes(),"variant_bytes":prep.code_bytes,"traces":traces}));
    }
    println!(
        "{}",
        json!({"calls":count,"divisor":Y,"unit":["ns","allocations","requested_bytes"],"rounds":results})
    );
}
