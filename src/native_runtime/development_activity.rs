use crate::{dev_overlay::Session, structured::Value};
use std::time::{Duration, Instant};

// Sample command identities and a bounded prefix of their scalar parameters.
// Keep neither the previous draw list nor a copy of user text.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Sample {
    tag: u32,
    values: [u64; 8],
    count: usize,
}
impl Sample {
    fn read(value: &Value) -> Option<Self> {
        let Value::Variant(tag, payload) = value else {
            return None;
        };
        let mut sample = Self {
            tag: *tag as u32,
            values: [0; 8],
            count: 0,
        };
        if let Some(fields) = payload {
            sample.collect(fields, 0);
        }
        Some(sample)
    }
    fn collect(&mut self, v: &Value, depth: usize) {
        if self.count == self.values.len() || depth > 2 {
            return;
        }
        let n = match v {
            Value::I64(n) => *n as u64,
            Value::U64(n) => *n,
            Value::F32(bits) => u64::from(*bits),
            Value::Bool(v) => u64::from(*v),
            Value::List(items) => items.len() as u64,
            Value::Record(fields) => {
                for field in fields.iter().take(8) {
                    self.collect(field, depth + 1);
                }
                return;
            }
            _ => return,
        };
        self.values[self.count] = n;
        self.count += 1;
    }
}
#[derive(Default)]
pub(super) struct Activity {
    samples: Vec<Option<Sample>>,
    next: Option<Instant>,
}
impl Activity {
    pub fn observe(&mut self, session: &mut Session, draws: &[Value], tick: u64) {
        if session.config.history_limit == 0 || session.config.sampled_draws == 0 {
            return;
        }
        let now = Instant::now();
        if self.next.is_some_and(|at| at > now) {
            return;
        }
        let initialized = self.next.is_some();
        self.next = Some(now + Duration::from_millis(session.config.sample_ms));
        let n = draws.len().min(session.config.sampled_draws);
        self.samples.resize(self.samples.len().max(n), None);
        for (i, previous) in self.samples.iter_mut().enumerate() {
            let current = draws.get(i).and_then(Sample::read);
            if initialized && *previous != current {
                let change = match (*previous, current) {
                    (None, Some(_)) => "appeared",
                    (Some(_), None) => "removed",
                    (Some(a), Some(b)) if a.tag != b.tag => "command replaced",
                    _ => "draw parameters changed",
                };
                session.event(&format!("draw[{i}]"), &format!("{change} at frame {tick}"));
            }
            *previous = current;
        }
        self.samples.truncate(n);
    }
}
