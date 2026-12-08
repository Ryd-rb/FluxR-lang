//! Separate task endpoint: bounded nonblocking socket reactor and checked workers.
//! Legacy runtime v1 transport is deliberately unchanged.
use super::control::{Control, Reply, Response};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
#[derive(Clone)]
pub struct NetworkLimits {
    pub clients: usize,
    pub control_reserve: usize,
    pub frame_timeout: Duration,
    pub response_bytes: usize,
}
impl Default for NetworkLimits {
    fn default() -> Self {
        Self {
            clients: 16,
            control_reserve: 4,
            frame_timeout: Duration::from_secs(5),
            response_bytes: 1024 * 1024,
        }
    }
}
struct Client {
    socket: TcpStream,
    input: Vec<u8>,
    output: Vec<u8>,
    sent: usize,
    deadline: Duration,
    owner: Option<String>,
    ack: Option<(String, String)>,
    control_only: bool,
    pending: Option<mpsc::Receiver<Response>>,
}
fn queue_response(client: &mut Client, response: Response, limit: usize) {
    if let Some(Reply::Admitted(a)) = &response.result {
        client.ack = Some((
            client.owner.as_ref().unwrap().clone(),
            a.context.task.task_id.clone(),
        ));
    }
    client.output = serde_json::to_vec(&response).unwrap_or_default();
    if client.output.len() + 1 > limit {
        client.output = serde_json::to_vec(&Response {
            input: None,
            observed: None,
            phase: "reservation",
            protocol: super::control::PROTOCOL,
            request_id: response.request_id,
            result: None,
            error: Some("output_limit"),
        })
        .unwrap();
        client.ack = None;
    }
    client.output.push(b'\n');
}
pub struct Server {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}
impl Server {
    /// Authentication is out of the request body. Each token maps to one trusted
    /// principal; caller-chosen agent labels cannot create scheduling identities.
    /// Wire: token + LF, then one bounded Request JSON + LF; one Response + LF.
    /// Use the reserved second port for status/events/cancel/release only.
    pub fn start(
        control: Control,
        address: SocketAddr,
        control_address: SocketAddr,
        credentials: BTreeMap<String, String>,
        limits: NetworkLimits,
    ) -> io::Result<(Self, SocketAddr)> {
        let origin = Instant::now();
        Self::start_with_clock(
            control,
            address,
            control_address,
            credentials,
            limits,
            Arc::new(move || origin.elapsed()),
        )
    }
    /// Inject an absolute monotone clock for deterministic deadline fixtures.
    pub fn start_with_clock(
        control: Control,
        address: SocketAddr,
        control_address: SocketAddr,
        credentials: BTreeMap<String, String>,
        limits: NetworkLimits,
        clock: Arc<dyn Fn() -> Duration + Send + Sync>,
    ) -> io::Result<(Self, SocketAddr)> {
        if !address.ip().is_loopback()
            || !control_address.ip().is_loopback()
            || limits.clients == 0
            || limits.control_reserve == 0
            || limits.clients > 1024
            || limits.control_reserve > 1024
            || limits.response_bytes < 1024
            || limits.response_bytes > 2 * 1024 * 1024
            || credentials.len() > 128
            || credentials.is_empty()
            || credentials.iter().any(|(t, p)| {
                t.is_empty()
                    || t.len() > 256
                    || t.contains(['\n', '\r'])
                    || !super::step::valid_id(p)
            })
        {
            return Err(io::Error::other("invalid task endpoint configuration"));
        }
        let listener = TcpListener::bind(address)?;
        let reserved = TcpListener::bind(control_address)?;
        listener.set_nonblocking(true)?;
        reserved.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let control_address = reserved.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for _ in 0..control.quotas().running {
            let c = control.clone();
            let stopping = stop.clone();
            let clock = clock.clone();
            threads.push(thread::spawn(move || {
                while !stopping.load(Ordering::Acquire) {
                    if let Some(mut work) = c.dispatch() {
                        let proposal = work.execute();
                        work.finish(proposal, clock().as_secs());
                    } else {
                        thread::park_timeout(Duration::from_millis(1));
                    }
                }
            }));
        }
        // Checking a retained module/interface is bounded but can be much more
        // expensive than status/cancel. Keep it off the reserved control reactor.
        let (admit_tx, admit_rx) =
            mpsc::sync_channel::<(String, Vec<u8>, mpsc::SyncSender<Response>)>(limits.clients);
        let admission_control = control.clone();
        let admission_stop = stop.clone();
        let admission_clock = clock.clone();
        threads.push(thread::spawn(move || {
            while !admission_stop.load(Ordering::Acquire) {
                if let Ok((owner, line, reply)) = admit_rx.recv_timeout(Duration::from_millis(1)) {
                    let response =
                        admission_control.handle(&owner, &line, admission_clock().as_secs());
                    let _ = reply.send(response);
                }
            }
        }));
        let stopping = stop.clone();
        threads.push(thread::spawn(move || {
            let mut clients: Vec<Client> = Vec::new();
            while !stopping.load(Ordering::Acquire) {
                for (socket, capacity, control_only) in [
                    (&listener, limits.clients, false),
                    (&reserved, limits.control_reserve, true),
                ] {
                    // Fixed accept budget; an aggressive listener cannot starve
                    // existing clients or the reserved listener in one reactor turn.
                    for _ in 0..capacity {
                        if clients
                            .iter()
                            .filter(|c| c.control_only == control_only)
                            .count()
                            >= capacity
                        {
                            break;
                        }
                        match socket.accept() {
                            Ok((socket, _)) => {
                                if socket.set_nonblocking(true).is_ok() {
                                    clients.push(Client {
                                        socket,
                                        input: Vec::new(),
                                        output: Vec::new(),
                                        sent: 0,
                                        deadline: clock().saturating_add(limits.frame_timeout),
                                        owner: None,
                                        ack: None,
                                        control_only,
                                        pending: None,
                                    });
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
                clients.sort_by_key(|c| !c.control_only);
                clients.retain_mut(|client| {
                    if clock() >= client.deadline {
                        return false;
                    }
                    if let Some(pending) = &client.pending {
                        match pending.try_recv() {
                            Ok(response) => {
                                client.pending = None;
                                queue_response(client, response, limits.response_bytes);
                            }
                            Err(mpsc::TryRecvError::Empty) => return true,
                            Err(_) => return false,
                        }
                    }
                    if client.output.is_empty() {
                        let mut buf = [0u8; 4096];
                        match client.socket.read(&mut buf) {
                            Ok(0) => return false,
                            Ok(n) => {
                                client.input.extend_from_slice(&buf[..n]);
                            }
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return true,
                            Err(_) => return false,
                        }
                        if client.owner.is_none() {
                            if let Some(end) = client.input.iter().position(|b| *b == b'\n') {
                                if end > 256 {
                                    return false;
                                }
                                let token = std::str::from_utf8(&client.input[..end]).ok();
                                client.owner = token.and_then(|t| credentials.get(t)).cloned();
                                if client.owner.is_none() {
                                    return false;
                                }
                                client.input.drain(..=end);
                            } else {
                                return client.input.len() <= 256;
                            }
                        }
                        if client.input.len() > control.quotas().request_bytes {
                            return false;
                        }
                        if let Some(end) = client.input.iter().position(|b| *b == b'\n') {
                            if end + 1 != client.input.len() {
                                return false;
                            }
                            let owner = client.owner.as_ref().unwrap();
                            let submission =
                                serde_json::from_slice::<super::control::Request>(&client.input)
                                    .is_ok_and(|r| {
                                        matches!(
                                            r.operation,
                                            super::control::Operation::Submit { .. }
                                        )
                                    });
                            if submission && !client.control_only {
                                let (tx, rx) = mpsc::sync_channel(1);
                                let line = std::mem::take(&mut client.input);
                                match admit_tx.try_send((owner.clone(), line, tx)) {
                                    Ok(()) => {
                                        client.pending = Some(rx);
                                        return true;
                                    }
                                    Err(_) => {
                                        queue_response(
                                            client,
                                            Response {
                                                input: None,
                                                observed: None,
                                                phase: "admission",
                                                protocol: super::control::PROTOCOL,
                                                request_id: String::new(),
                                                result: None,
                                                error: Some("busy"),
                                            },
                                            limits.response_bytes,
                                        );
                                    }
                                }
                            } else {
                                let response = if submission {
                                    Response {
                                        input: None,
                                        observed: None,
                                        phase: "decoding",
                                        protocol: super::control::PROTOCOL,
                                        request_id: String::new(),
                                        result: None,
                                        error: Some("reserved_control_lane"),
                                    }
                                } else {
                                    control.handle(owner, &client.input, clock().as_secs())
                                };
                                queue_response(client, response, limits.response_bytes);
                            }
                        }
                    }
                    if !client.output.is_empty() {
                        match client.socket.write(&client.output[client.sent..]) {
                            Ok(0) => return false,
                            Ok(n) => {
                                client.sent += n;
                                if client.sent == client.output.len() {
                                    if let Some((owner, id)) = client.ack.take() {
                                        let _ = control.acknowledge(&owner, &id);
                                    }
                                    return false;
                                }
                            }
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                            Err(_) => return false,
                        }
                    }
                    true
                });
                control.expire(clock().as_secs());
                thread::park_timeout(Duration::from_millis(1));
            }
        }));
        Ok((
            Self {
                address,
                stop,
                threads,
            },
            control_address,
        ))
    }
    pub fn address(&self) -> SocketAddr {
        self.address
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
