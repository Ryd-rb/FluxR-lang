//! Capped import workers. The decoder owns its source snapshot and reservations.
use crate::assets::{Lease, Source};
use fluxr::native_runtime::asset_data::{self, Charge, CpuAsset};
use std::{
    io::Read,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Instant,
};

#[derive(Clone, Default)]
pub(crate) struct Progress {
    pub digest: Option<String>,
    pub snapshot_ns: u64,
    pub decode_ns: u64,
}
pub(crate) struct Job {
    pub id: u64,
    pub device: bool,
    pub root: PathBuf,
    pub source: Source,
    pub cancel: Arc<AtomicBool>,
    pub lease: Lease,
    pub progress: Arc<Mutex<Progress>>,
}
pub(crate) struct Completion {
    pub id: u64,
    pub result: Result<Imported, String>,
}
pub(crate) struct Imported {
    pub cpu: CpuAsset,
    pub presentation_bytes: usize,
    pub digest: String,
    pub lease: Lease,
    pub snapshot_ns: u64,
    pub decode_ns: u64,
}
pub(crate) struct Workers {
    tx: Option<mpsc::SyncSender<Job>>,
    rx: Option<mpsc::Receiver<Completion>>,
    threads: Vec<JoinHandle<()>>,
}
impl Workers {
    pub fn new(count: usize, queue: usize) -> Self {
        Self::with_importer(count, queue, Arc::new(import))
    }
    pub(crate) fn with_importer(
        count: usize,
        queue: usize,
        importer: Arc<dyn Fn(Job) -> Result<Imported, String> + Send + Sync>,
    ) -> Self {
        let (tx, jobs) = mpsc::sync_channel::<Job>(queue);
        let (done, rx) = mpsc::sync_channel(queue + count);
        let jobs = Arc::new(Mutex::new(jobs));
        let threads = (0..count)
            .map(|_| {
                let jobs = jobs.clone();
                let done = done.clone();
                let importer = importer.clone();
                std::thread::spawn(move || {
                    loop {
                        let job = { jobs.lock().unwrap().recv() };
                        let Ok(job) = job else {
                            break;
                        };
                        let id = job.id;
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            importer(job)
                        }))
                        .unwrap_or_else(|_| Err("asset decoder panicked".into()));
                        if done.send(Completion { id, result }).is_err() {
                            break;
                        }
                    }
                })
            })
            .collect();
        Self {
            tx: Some(tx),
            rx: Some(rx),
            threads,
        }
    }
    pub fn submit(&self, job: Job) -> Result<(), ()> {
        self.tx.as_ref().unwrap().try_send(job).map_err(|_| ())
    }
    pub fn poll(&self) -> Option<Completion> {
        self.rx.as_ref().unwrap().try_recv().ok()
    }
}
impl Drop for Workers {
    fn drop(&mut self) {
        self.tx.take();
        self.rx.take(); // unblock both bounded channels before joining
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
fn import(mut job: Job) -> Result<Imported, String> {
    let check = || {
        if job.cancel.load(Ordering::Acquire) {
            Err("cancelled".to_string())
        } else {
            Ok(())
        }
    };
    check()?;
    let start = Instant::now();
    let path = crate::manifest::child(&job.root, &job.source.path).map_err(|e| e.to_string())?;
    let max = job.lease.charge().source;
    asset_data::record_source_access();
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    if size > max as u64 {
        return Err("compressed source budget".into());
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(size)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() != size as usize {
        return Err("source changed while snapshotting".into());
    }
    if bytes.len() > max {
        return Err("compressed source budget".into());
    }
    check()?;
    let digest = crate::digest(&bytes);
    {
        let mut progress = job.progress.lock().unwrap();
        progress.digest = Some(digest.clone());
        progress.snapshot_ns = start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    }
    let mut charge = asset_data::inspect(&bytes, job.source.format)?;
    let presentation_bytes = charge.device;
    if !job.device {
        charge.device = 0;
    }
    if !charge.fits(job.lease.charge()) {
        return Err("decoded asset admission budget".into());
    }
    job.lease.shrink(charge);
    let snapshot_ns = start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    job.progress.lock().unwrap().snapshot_ns = snapshot_ns;
    check()?;
    let start = Instant::now();
    let result = asset_data::decode(
        &bytes,
        job.source.format,
        &job.source.clips,
        &job.source.anchors,
    );
    job.progress.lock().unwrap().decode_ns =
        start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    let cpu = result?;
    check()?;
    drop(bytes);
    job.lease.shrink(Charge {
        source: 0,
        // Audio decoder samples/setup scratch have been dropped. The retained
        // normalized PCM Vec is the only owned CPU allocation in this variant.
        cpu: match &cpu {
            CpuAsset::Audio(pcm) => pcm.capacity().saturating_add(128).min(charge.cpu),
            _ => charge.cpu,
        },
        ..charge
    });
    Ok(Imported {
        cpu,
        presentation_bytes,
        digest,
        lease: job.lease,
        snapshot_ns,
        decode_ns: start.elapsed().as_nanos().min(u64::MAX as u128) as u64,
    })
}
