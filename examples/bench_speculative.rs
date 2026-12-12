//! Matched checked edits in one process. Timings include a counting allocator.
use fluxr::{
    collaboration::DeclarationKey,
    runtime::edit_session::{EditClient, EditSession, PROTOCOL, StructureEdit},
};
use serde_json::{Value, json};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    fmt::Write,
    hint::black_box,
    sync::atomic::{AtomicIsize, Ordering::Relaxed},
    time::Instant,
};

struct Live;
#[global_allocator]
static ALLOCATOR: Live = Live;
static RETAINED: AtomicIsize = AtomicIsize::new(0);

// SAFETY: Delegate allocation and deallocation unchanged, adjusting the
// requested-byte balance only on success. No allocation inside accounting.
unsafe impl GlobalAlloc for Live {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            RETAINED.fetch_add(layout.size() as isize, Relaxed);
        }
        ptr
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            RETAINED.fetch_add(layout.size() as isize, Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        RETAINED.fetch_sub(layout.size() as isize, Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(ptr, layout, size) };
        if !next.is_null() {
            RETAINED.fetch_add(size as isize - layout.size() as isize, Relaxed);
        }
        next
    }
}

fn live() -> isize {
    RETAINED.load(Relaxed)
}
fn measure<T>(op: impl FnOnce() -> T) -> (T, u64) {
    let start = Instant::now();
    let value = black_box(op());
    (value, start.elapsed().as_nanos() as u64)
}
fn fixture(n: usize) -> String {
    let mut text = String::from("fluxr 1\npub score 1 x int int ret add x 1\n");
    for i in 0..n - 1 {
        writeln!(text, "fn helper{i} 1 x int int ret mul x {}", i + 1).unwrap();
    }
    text
}
fn open(text: &str) -> EditSession {
    EditSession::open("fork.fluxr", text, [37; 32]).unwrap()
}
fn request(parent: &mut EditSession, owner: &EditClient, id: u64, command: Value) -> Value {
    let line = serde_json::to_vec(&json!({"protocol":PROTOCOL,"id":id.to_string(),
        "base":parent.base(),"command":command}))
    .unwrap();
    let value: Value = serde_json::from_slice(&parent.handle_line(owner, &line)).unwrap();
    assert_eq!(value["ok"], true, "{value}");
    value
}
fn wire(parent: &mut EditSession, owner: &EditClient, expected: &str) -> (u64, u64, isize) {
    let (id, prepare_ns) = measure(|| {
        let draft = request(
            parent,
            owner,
            1,
            json!({"op":"draft","declaration":{"name":"score"}}),
        );
        let id = draft["result"]["draft"].as_str().unwrap();
        request(
            parent,
            owner,
            2,
            json!({"op":"edit","draft":id,"generation":"0","edit":{"node":["add x 1","mul x 2"]}}),
        );
        let result = request(
            parent,
            owner,
            3,
            json!({"op":"preview","draft":id,"generation":"1"}),
        );
        assert_eq!(result["result"]["source"], expected);
        id.to_string()
    });
    let prepared = live();
    let (_, publish_ns) = measure(|| {
        request(
            parent,
            owner,
            4,
            json!({"op":"publish","draft":id,"generation":"1"}),
        );
    });
    (prepare_ns, publish_ns, prepared)
}
fn sample(arm: &str, text: &str, expected: &str) -> Value {
    let baseline = live();
    // Fresh includes complete admission. Resident and fork start at the
    // same previously admitted source. All three include connecting.
    let mut existing = (arm != "fresh").then(|| open(text));
    let before = live();
    let ((mut parent, owner, mut branch), create_ns) = measure(|| {
        let mut p = existing.take().unwrap_or_else(|| open(text));
        let owner = p.connect().unwrap();
        let branch = (arm == "fork").then(|| p.fork(&owner, 10, 100).unwrap());
        (p, owner, branch)
    });
    let retained = live() - before;
    let base = parent.base();
    let (prepare_ns, publish_ns, prepared) = if let Some(b) = branch.as_mut() {
        assert_eq!(b.base(), &base);
        let (_, prepare_ns) = measure(|| {
            let g = b
                .begin(&DeclarationKey {
                    receiver: None,
                    name: "score".into(),
                })
                .unwrap();
            let g = b
                .edit(g, &StructureEdit::Node("add x 1".into(), "mul x 2".into()))
                .unwrap();
            b.check(g).unwrap();
            assert_eq!(b.preview().unwrap(), expected);
        });
        assert_eq!(parent.base(), base);
        let prepared = live();
        let (_, publish_ns) = measure(|| {
            let promoted = parent.promote(&owner, b, &base, 11).unwrap();
            assert_eq!(promoted.epoch.0, 1);
        });
        (prepare_ns, publish_ns, prepared)
    } else {
        wire(&mut parent, &owner, expected)
    };
    assert_eq!(parent.base().epoch.0, 1);
    assert_ne!(parent.base().source_sha256, base.source_sha256);
    assert_eq!(parent.pin_source().source(), expected);
    drop(base);
    let (_, cleanup_ns) = measure(|| {
        drop(branch);
        parent.disconnect(&owner);
        drop(owner);
        drop(parent);
    });
    let delta = live() - baseline;
    json!({"arm":arm,"create_ns":create_ns,"retained_bytes":retained,
      "baseline_parent_bytes":before-baseline,"prepared_bytes":prepared-before,
      "prepare_ns":prepare_ns,"publish_ns":publish_ns,
      "cleanup_ns":cleanup_ns,"after_drop_bytes":delta})
}

fn churn(text: &str, cycles: usize) -> Value {
    let mut parent = open(text);
    let owner = parent.connect().unwrap();
    let pinned = parent.pin_source();
    let mut rounds = Vec::with_capacity(cycles);
    let mut branches = Vec::with_capacity(8);
    let start = live();
    for tick in 0..cycles as u64 {
        let (_, create_ns) = measure(|| {
            for _ in 0..8 {
                branches.push(parent.fork(&owner, tick, 1).unwrap());
            }
        });
        let retained = live() - start;
        assert_eq!(parent.speculative_reservations(tick).unwrap(), 8);
        assert!(parent.fork(&owner, tick, 1).is_err());
        let (_, cleanup_ns) = measure(|| {
            match tick % 3 {
                0 => branches.iter_mut().for_each(|b| b.cancel()),
                1 => {
                    parent.speculative_reservations(tick + 1).unwrap();
                }
                _ => {}
            }
            branches.clear();
            assert_eq!(parent.speculative_reservations(tick + 1).unwrap(), 0);
        });
        assert_eq!(pinned.source(), text);
        rounds.push((create_ns, cleanup_ns, retained, live() - start));
    }
    // Reopen eight independent parents as the isolated cold control.
    // Both arms report net heap bytes, excluding preallocated vector storage.
    let mut cold = Vec::with_capacity(cycles);
    let mut parents = Vec::with_capacity(8);
    let baseline = live();
    for _ in 0..cycles {
        let (_, create_ns) = measure(|| {
            for _ in 0..8 {
                let mut p = open(text);
                let owner = p.connect().unwrap();
                parents.push((p, owner));
            }
        });
        let retained = live() - baseline;
        let (_, cleanup_ns) = measure(|| parents.clear());
        cold.push((create_ns, cleanup_ns, retained, live() - baseline));
    }
    json!({"slots":8,"columns":["create_ns","cleanup_ns","retained_bytes","after_reap_bytes"],
          "fork":rounds,"fresh":cold})
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if cfg!(debug_assertions) {
        return Err("use --release".into());
    }
    fluxr::telemetry::configure("off")?;
    let mut args = std::env::args().skip(1);
    let rounds: usize = args.next().unwrap_or_else(|| "12".into()).parse()?;
    if !(1..=64).contains(&rounds) || args.next().is_some() {
        return Err("bench_speculative [rounds 1..64]".into());
    }
    let mut cases = Vec::new();
    for n in [8, 128] {
        let text = fixture(n);
        let expected = text.replace("add x 1", "mul x 2");
        let arms = ["fresh", "resident", "fork"];
        for arm in arms {
            black_box(sample(arm, &text, &expected));
        }
        let mut samples = Vec::new();
        for r in 0..rounds {
            for a in 0..3 {
                samples.push(sample(arms[(r + a) % 3], &text, &expected));
            }
        }
        let retention = churn(&text, rounds * 6);
        cases.push(
            json!({"functions":n,"source_bytes":text.len(),"samples":samples,"churn":retention}),
        );
    }
    println!(
        "{}",
        json!({"schema":"fluxr-speculative-comparison-v1","rounds":rounds,"cases":cases})
    );
    Ok(())
}
