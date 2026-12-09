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
    samples: std::collections::BTreeMap<String, Sample>,
    generation: Option<u64>,
    next: Option<Instant>,
}
impl Activity {
    pub fn observe(
        &mut self,
        session: &mut Session,
        draws: &[Value],
        tick: u64,
        generation: u64,
        ids: &super::ids::DrawIds,
    ) {
        if session.config.history_limit == 0 || session.config.sampled_draws == 0 {
            return;
        }
        let now = Instant::now();
        if self.next.is_some_and(|at| at > now) {
            return;
        }
        let initialized = self.generation == Some(generation);
        self.generation = Some(generation);
        self.next = Some(now + Duration::from_millis(session.config.sample_ms));
        let current: std::collections::BTreeMap<_, _> = draws
            .iter()
            .take(session.config.sampled_draws)
            .enumerate()
            .filter_map(|(i, d)| Some((ids.identity(tick, generation, i), Sample::read(d)?)))
            .collect();
        if initialized {
            for id in self.samples.keys().filter(|id| !current.contains_key(*id)) {
                session.event(id, &format!("left observed draws at frame {tick}"));
            }
            for (id, new) in &current {
                let action = match self.samples.get(id) {
                    None => "appeared",
                    Some(old) if old.tag != new.tag => "command replaced",
                    Some(old) if old != new => "draw parameters changed",
                    _ => continue,
                };
                session.event(id, &format!("{action} at frame {tick}"));
            }
        }
        self.samples = current;
    }
}

#[cfg(test)]
mod tests {
    use super::super::ids::DrawIds;
    use super::*;
    use crate::dev_overlay::{Component, Config, Region};
    #[test]
    fn inspection_activity_follows_entity_across_insertion_and_removal() {
        let config = Config {
            report_dir: std::env::temp_dir(),
            ..Config::default()
        };
        let mut session = Session::new(config, "test".into(), "native", String::new());
        let mut activity = Activity::default();
        let mut ids = DrawIds::default();
        let cmd = |v| Value::Variant(0, Some(Value::I64(v).into()));
        let mut observe = |tick, entries: &[(usize, String)], draws: &[Value]| {
            ids.install(tick, 1, entries);
            activity.next = None;
            activity.observe(&mut session, draws, tick, 1, &ids);
        };
        observe(1, &[(0, "hero".into())], &[cmd(3)]);
        observe(2, &[(1, "hero".into())], &[cmd(99), cmd(3)]);
        observe(3, &[(1, "hero".into())], &[cmd(0), cmd(5)]);
        observe(4, &[], &[]);
        let area = Region::from_points((0., 0.), (1., 1.));
        let row = Component {
            id: "entity/hero".into(),
            kind: "actor".into(),
            bounds: area,
        };
        let path = session.submit(area, "events", &[row], "app").unwrap();
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let events = report["events"].as_array().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["action"], "draw parameters changed at frame 3");
        assert_eq!(events[1]["action"], "left observed draws at frame 4");
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(path.parent().unwrap()).unwrap();
    }
}
