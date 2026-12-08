//! Host-selected bounds. Retained receipts and terminal tasks remain charged.
#[derive(Clone, Debug)]
pub struct Quotas {
    pub tasks: usize,
    pub tasks_per_owner: usize,
    pub tasks_per_world: usize,
    pub running: usize,
    pub request_bytes: usize,
    pub retained_bytes: usize,
    pub bytes_per_owner: usize,
    pub bytes_per_world: usize,
    pub request_keys: usize,
    pub events_per_task: usize,
    pub tickets: usize,
    pub tickets_per_owner: usize,
    pub tickets_per_world: usize,
    pub terminal_ttl: u64,
}
impl Default for Quotas {
    fn default() -> Self {
        Self {
            tasks: 128,
            tasks_per_owner: 32,
            tasks_per_world: 16,
            running: 2,
            request_bytes: 262_144,
            retained_bytes: 64 * 1024 * 1024,
            bytes_per_owner: 16 * 1024 * 1024,
            bytes_per_world: 8 * 1024 * 1024,
            request_keys: 65_536,
            events_per_task: 64,
            tickets: 64,
            tickets_per_owner: 16,
            tickets_per_world: 8,
            terminal_ttl: 600,
        }
    }
}
