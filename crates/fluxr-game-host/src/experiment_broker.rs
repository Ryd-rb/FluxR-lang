//! Bounded authenticated owner-lane adapter. GPU/asset Rc pins stay on their
//! owning thread. Only checked work, source captures and wire observations cross
//! threads, reusing FLX-017 work and FLX-018 preparation/publication contracts.
use super::*;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};

type Job = Box<dyn FnOnce(&Manager, &mut Worlds) + Send>;
#[derive(Clone)]
pub struct Broker {
    send: SyncSender<Job>,
}
pub struct Server {
    receive: Receiver<Job>,
}
#[derive(Clone)]
pub struct RemoteWorld {
    id: u64,
    authority: Arc<()>,
}
struct Worlds {
    next: u64,
    owned: BTreeMap<u64, (Arc<()>, World)>,
}
impl Worlds {
    fn get(&self, world: &RemoteWorld) -> Result<World> {
        self.owned
            .get(&world.id)
            .filter(|(token, _)| Arc::ptr_eq(token, &world.authority))
            .map(|(_, w)| w.clone())
            .ok_or_else(|| {
                fault(
                    "foreign_world",
                    "unknown or retired broker world capability",
                )
            })
    }
    fn insert(&mut self, world: World) -> Result<RemoteWorld> {
        let id = self
            .next
            .checked_add(1)
            .ok_or_else(|| fault("exhausted", "broker world IDs"))?;
        self.next = id;
        let authority = Arc::new(());
        self.owned.insert(id, (authority.clone(), world));
        Ok(RemoteWorld { id, authority })
    }
}
impl Broker {
    pub fn bounded(capacity: usize) -> Result<(Self, Server)> {
        if capacity == 0 || capacity > 64 {
            return Err(fault("bounds", "broker queue capacity must be 1..64"));
        }
        let (send, receive) = mpsc::sync_channel(capacity);
        Ok((Self { send }, Server { receive }))
    }
    fn call<T: Send + 'static>(
        &self,
        action: impl FnOnce(&Manager, &mut Worlds) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (send, receive) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |manager, worlds| {
            let _ = send.send(action(manager, worlds));
        });
        self.send.try_send(job).map_err(|e| match e {
            TrySendError::Full(_) => fault("busy", "bounded broker admission queue full"),
            TrySendError::Disconnected(_) => fault("stopped", "broker stopped"),
        })?;
        receive
            .recv()
            .map_err(|_| fault("stopped", "broker reply disconnected"))?
    }
    pub fn authenticate(&self, principal: String, credential: Vec<u8>) -> Result<Client> {
        if principal.len() > 96 || credential.len() > 256 {
            return Err(fault("authentication", "credential request bound"));
        }
        self.call(move |m, _| m.authenticate(&principal, &credential))
    }
    pub fn create(
        &self,
        client: &Client,
        path: std::path::PathBuf,
        seed: u64,
    ) -> Result<RemoteWorld> {
        let client = client.clone();
        self.call(move |m, worlds| worlds.insert(m.create(&client, &path, seed)?))
    }
    pub fn inspect(&self, client: &Client, world: &RemoteWorld) -> Result<Observation> {
        let (client, world) = (client.clone(), world.clone());
        self.call(move |m, worlds| m.inspect(&client, &worlds.get(&world)?))
    }
    pub fn pressure(&self) -> Result<Pressure> {
        self.call(|m, _| m.pressure())
    }
    pub fn pause(&self, client: &Client, world: &RemoteWorld, paused: bool) -> Result<()> {
        let (client, world) = (client.clone(), world.clone());
        self.call(move |m, worlds| m.pause(&client, &worlds.get(&world)?, paused))
    }
    pub fn cancel_task(&self, client: &Client, world: &RemoteWorld, id: String) -> Result<()> {
        if id.len() > 128 {
            return Err(fault("resource_limit", "broker task ID bound"));
        }
        let (client, world) = (client.clone(), world.clone());
        self.call(move |m, worlds| m.cancel_task(&client, &worlds.get(&world)?, &id))
    }
    pub fn reset(&self, client: &Client, world: &RemoteWorld) -> Result<()> {
        let (client, world) = (client.clone(), world.clone());
        self.call(move |m, worlds| m.reset(&client, &worlds.get(&world)?))
    }
    pub fn destroy(&self, client: &Client, world: &RemoteWorld) -> Result<()> {
        let (client, world) = (client.clone(), world.clone());
        self.call(move |m, worlds| {
            m.destroy(&client, &worlds.get(&world)?)?;
            worlds.owned.remove(&world.id);
            Ok(())
        })
    }
    pub fn step(
        &self,
        client: &Client,
        world: &RemoteWorld,
        input: Vec<InputSnapshot>,
    ) -> Result<StepReceipt> {
        if input.len() > crate::simulation::MAX_STEP_TICKS {
            return Err(fault("resource_limit", "broker tick bound"));
        }
        let (client, world) = (client.clone(), world.clone());
        self.call(move |m, worlds| m.step(&client, &worlds.get(&world)?, &input))
    }
    pub fn admit_task(
        &self,
        client: &Client,
        world: &RemoteWorld,
        export: String,
        schema: StateSchema,
        state: State,
    ) -> Result<String> {
        if export.len() > 128 || state.cells.len() > tasks::step::MAX_BYTES / 8 {
            return Err(fault("resource_limit", "broker task bound"));
        }
        let (client, world) = (client.clone(), world.clone());
        self.call(move |m, worlds| {
            m.admit_task(&client, &worlds.get(&world)?, export, schema, state)
        })
    }
    pub fn begin_task(
        &self,
        client: &Client,
        world: &RemoteWorld,
        id: String,
        input: tasks::Input,
    ) -> Result<Work> {
        let bytes = match &input {
            tasks::Input::Ready(v) | tasks::Input::Event { payload: v, .. } => {
                v.len().saturating_mul(8)
            }
            _ => 0,
        };
        if id.len() > 128 || bytes > tasks::step::MAX_BYTES {
            return Err(fault("resource_limit", "broker input bound"));
        }
        let (client, world) = (client.clone(), world.clone());
        self.call(move |m, worlds| m.begin_task(&client, &worlds.get(&world)?, &id, input))
    }
    pub fn finish_task(
        &self,
        client: &Client,
        world: &RemoteWorld,
        result: WorkResult,
    ) -> Result<bool> {
        let (client, world) = (client.clone(), world.clone());
        self.call(move |m, worlds| m.finish_task(&client, &worlds.get(&world)?, result))
    }
    pub fn draft(&self, client: &Client, world: &RemoteWorld) -> Result<RemoteDraft> {
        let (client, world) = (client.clone(), world.clone());
        self.call(move |m, worlds| {
            let local = worlds.get(&world)?;
            let target = m.grant_proposals(&client, &local, &client)?;
            let draft = m.capture(&client, &target)?;
            Ok(RemoteDraft {
                client,
                world,
                capture: draft.capture,
                life: local.0.life.clone(),
            })
        })
    }
    pub fn promote(
        &self,
        client: &Client,
        proposal: RemoteProposal,
    ) -> Result<publication::Decision> {
        let client = client.clone();
        self.call(move |m, worlds| {
            let world = worlds.get(&proposal.world)?;
            let target = ProposalTarget {
                world,
                grantee: proposal.client,
            };
            m.promote(
                &client,
                Proposal {
                    target,
                    patch: proposal.patch,
                },
            )
        })
    }
}
pub struct RemoteDraft {
    client: Client,
    world: RemoteWorld,
    capture: publication::Capture,
    life: Arc<Lifetime>,
}
pub struct RemoteProposal {
    client: Client,
    world: RemoteWorld,
    patch: publication::PreparedPatch,
    _life: Arc<Lifetime>,
}
impl RemoteDraft {
    pub fn prepare(
        self,
        request: publication::PrepareRequest,
        compiler: [u8; 32],
    ) -> Result<RemoteProposal> {
        Ok(RemoteProposal {
            client: self.client,
            world: self.world,
            patch: self.capture.prepare_request(request, compiler)?,
            _life: self.life,
        })
    }
}
impl Server {
    /// Run on the native owner thread. Checked task execution/preparation happens
    /// on client workers; owner requests and each simulation quantum are bounded.
    /// A disconnected client drops its reply instead of blocking this pump.
    pub fn serve(self, manager: &Manager) {
        let mut worlds = Worlds {
            next: 0,
            owned: BTreeMap::new(),
        };
        loop {
            match self.receive.recv_timeout(Duration::from_millis(25)) {
                Ok(job) => job(manager, &mut worlds),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
            let _ = manager.reap();
            worlds
                .owned
                .retain(|_, (_, w)| w.0.alive.load(Ordering::Acquire));
        }
        for (_, (_, world)) in worlds.owned {
            let _ = manager.destroy(&Client(world.0.session.clone()), &world);
        }
    }
}
