use mdns_sd::{Receiver, ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::core::Core;
use crate::crypto::GroupCipher;
use crate::model::{group_fingerprint, WireMessage};

const SERVICE_TYPE: &str = "_screentimer._tcp.local.";
const PROTOCOL_VERSION: &str = "1";
const MAX_FRAME_SIZE: usize = 16 * 1024 * 1024;
const SEND_INTERVAL: Duration = Duration::from_secs(1);
const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const LOOP_IDLE: Duration = Duration::from_millis(40);
const PEER_STALE_AFTER: Duration = Duration::from_secs(90);
const CLEANUP_INTERVAL: Duration = Duration::from_secs(5);
const MAX_CONNECTION_TASKS: usize = 32;

/// Owns the network worker and its bounded-lifetime connection threads.
/// Calling `stop` is idempotent. Dropping the handle also stops networking.
pub struct NetworkHandle {
    stopped: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
    mdns: ServiceDaemon,
    service_fullname: String,
}

impl fmt::Debug for NetworkHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NetworkHandle")
            .field("stopped", &self.stopped.load(Ordering::Relaxed))
            .field("service_fullname", &self.service_fullname)
            .finish_non_exhaustive()
    }
}

impl NetworkHandle {
    pub fn stop(&self) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            let _ = self.mdns.unregister(&self.service_fullname);
            let _ = self.mdns.shutdown();
        }

        if let Ok(mut worker) = self.worker.lock() {
            if let Some(worker) = worker.take() {
                let _ = worker.join();
            }
        }
    }
}

impl Drop for NetworkHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts an uncentred, authenticated LAN mesh for the current group.
///
/// TCP uses one request and one response per connection. Each frame is a
/// four-byte big-endian length followed by a `GroupCipher` envelope containing
/// a JSON `WireMessage`. TCP is bound to an OS-selected port on all IPv4
/// interfaces; mDNS publishes and resolves every available interface address.
pub fn start(core: Arc<Core>) -> Result<NetworkHandle, String> {
    let device_id = core.device_id();
    if device_id.is_empty() {
        return Err("cannot start networking with an empty device id".into());
    }
    if device_id.len() > 200 {
        return Err("device id is too long for an mDNS TXT record".into());
    }

    let cipher = Arc::new(GroupCipher::new(&core.group_code())?);
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))
        .map_err(|error| format!("could not bind the sync listener: {error}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("could not configure the sync listener: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("could not inspect the sync listener: {error}"))?
        .port();

    let mdns =
        ServiceDaemon::new().map_err(|error| format!("could not start mDNS discovery: {error}"))?;
    let service_label = service_label(&device_id);
    let instance_name = format!("st-{service_label}");
    let host_name = format!("st-{service_label}.local.");
    let local_addresses = local_ipv4_addresses();
    let advertised_addresses: Vec<IpAddr> =
        local_addresses.iter().copied().map(IpAddr::V4).collect();
    let properties = [
        ("v", PROTOCOL_VERSION),
        ("device", device_id.as_str()),
        ("group", cipher.fingerprint()),
    ];
    let service = match ServiceInfo::new(
        SERVICE_TYPE,
        &instance_name,
        &host_name,
        advertised_addresses.as_slice(),
        port,
        &properties[..],
    ) {
        Ok(service) => service.enable_addr_auto(),
        Err(error) => {
            let _ = mdns.shutdown();
            return Err(format!("could not describe the mDNS service: {error}"));
        }
    };
    let service_fullname = service.get_fullname().to_string();

    if let Err(error) = mdns.register(service) {
        let _ = mdns.shutdown();
        return Err(format!("could not advertise the sync service: {error}"));
    }
    let browser = match mdns.browse(SERVICE_TYPE) {
        Ok(browser) => browser,
        Err(error) => {
            let _ = mdns.unregister(&service_fullname);
            let _ = mdns.shutdown();
            return Err(format!("could not browse for sync peers: {error}"));
        }
    };

    let stopped = Arc::new(AtomicBool::new(false));
    let worker_core = Arc::clone(&core);
    let worker_cipher = Arc::clone(&cipher);
    let worker_stopped = Arc::clone(&stopped);
    let worker_device_id = device_id.clone();
    let worker = match thread::Builder::new()
        .name("screentimer-mesh".into())
        .spawn(move || {
            run_worker(
                worker_core,
                worker_cipher,
                worker_device_id,
                listener,
                browser,
                local_addresses,
                port,
                worker_stopped,
            );
        }) {
        Ok(worker) => worker,
        Err(error) => {
            let _ = mdns.unregister(&service_fullname);
            let _ = mdns.shutdown();
            return Err(format!("could not start the sync worker: {error}"));
        }
    };

    Ok(NetworkHandle {
        stopped,
        worker: Mutex::new(Some(worker)),
        mdns,
        service_fullname,
    })
}

struct Peer {
    fullname: String,
    addresses: BTreeSet<Ipv4Addr>,
    port: u16,
    last_seen: Instant,
    last_attempt: Option<Instant>,
    active_attempt: Option<u64>,
}

struct ConnectionTask {
    handle: JoinHandle<bool>,
    outbound: Option<(String, u64)>,
}

struct OutboundJob {
    device_id: String,
    attempt_id: u64,
    addresses: Vec<Ipv4Addr>,
    port: u16,
    include_snapshot: bool,
}

#[allow(clippy::too_many_arguments)]
fn run_worker(
    core: Arc<Core>,
    cipher: Arc<GroupCipher>,
    device_id: String,
    listener: TcpListener,
    browser: Receiver<ServiceEvent>,
    local_addresses: BTreeSet<Ipv4Addr>,
    local_port: u16,
    stopped: Arc<AtomicBool>,
) {
    let mut peers: HashMap<String, Peer> = HashMap::new();
    let mut tasks: Vec<ConnectionTask> = Vec::new();
    let mut next_send = Instant::now();
    let mut next_snapshot = Instant::now();
    let mut next_cleanup = Instant::now() + CLEANUP_INTERVAL;
    let mut next_attempt_id = 1_u64;

    while !stopped.load(Ordering::Acquire) {
        reap_tasks(&mut tasks, &mut peers);
        accept_pending(&listener, &core, &cipher, &device_id, &stopped, &mut tasks);

        while let Ok(event) = browser.try_recv() {
            handle_service_event(
                event,
                &device_id,
                cipher.fingerprint(),
                &local_addresses,
                local_port,
                &mut peers,
            );
        }

        let now = Instant::now();
        if now >= next_send {
            let include_snapshot = now >= next_snapshot;
            if include_snapshot {
                next_snapshot = now + SNAPSHOT_INTERVAL;
            }
            next_send = now + SEND_INTERVAL;
            schedule_outbound(
                &core,
                &cipher,
                &device_id,
                &stopped,
                &mut peers,
                &mut tasks,
                &mut next_attempt_id,
                include_snapshot,
                now,
            );
        }

        if now >= next_cleanup {
            peers.retain(|_, peer| {
                peer.active_attempt.is_some()
                    || now.saturating_duration_since(peer.last_seen) < PEER_STALE_AFTER
            });
            next_cleanup = now + CLEANUP_INTERVAL;
        }

        match browser.recv_timeout(LOOP_IDLE) {
            Ok(event) => handle_service_event(
                event,
                &device_id,
                cipher.fingerprint(),
                &local_addresses,
                local_port,
                &mut peers,
            ),
            Err(mdns_sd::RecvTimeoutError::Timeout) => {}
            Err(_) => thread::sleep(LOOP_IDLE),
        }
    }

    drop(listener);
    for task in tasks {
        let _ = task.handle.join();
    }
}

fn accept_pending(
    listener: &TcpListener,
    core: &Arc<Core>,
    cipher: &Arc<GroupCipher>,
    device_id: &str,
    stopped: &Arc<AtomicBool>,
    tasks: &mut Vec<ConnectionTask>,
) {
    while tasks.len() < MAX_CONNECTION_TASKS && !stopped.load(Ordering::Acquire) {
        let (stream, _) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
            Err(_) => break,
        };
        let core = Arc::clone(core);
        let cipher = Arc::clone(cipher);
        let stopped = Arc::clone(stopped);
        let device_id = device_id.to_string();
        match thread::Builder::new()
            .name("screentimer-inbound".into())
            .spawn(move || handle_inbound(stream, &core, &cipher, &device_id, &stopped).is_ok())
        {
            Ok(handle) => tasks.push(ConnectionTask {
                handle,
                outbound: None,
            }),
            Err(_) => continue,
        }
    }
}

fn reap_tasks(tasks: &mut Vec<ConnectionTask>, peers: &mut HashMap<String, Peer>) {
    let mut index = 0;
    while index < tasks.len() {
        if !tasks[index].handle.is_finished() {
            index += 1;
            continue;
        }

        let task = tasks.swap_remove(index);
        let succeeded = task.handle.join().unwrap_or(false);
        if let Some((device_id, attempt_id)) = task.outbound {
            if let Some(peer) = peers.get_mut(&device_id) {
                if peer.active_attempt == Some(attempt_id) {
                    peer.active_attempt = None;
                    if succeeded {
                        peer.last_seen = Instant::now();
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn schedule_outbound(
    core: &Arc<Core>,
    cipher: &Arc<GroupCipher>,
    device_id: &str,
    stopped: &Arc<AtomicBool>,
    peers: &mut HashMap<String, Peer>,
    tasks: &mut Vec<ConnectionTask>,
    next_attempt_id: &mut u64,
    include_snapshot: bool,
    now: Instant,
) {
    let mut jobs = Vec::new();
    for (id, peer) in peers.iter_mut() {
        if tasks.len() + jobs.len() >= MAX_CONNECTION_TASKS {
            break;
        }
        if peer.active_attempt.is_some()
            || peer
                .last_attempt
                .is_some_and(|last| now.saturating_duration_since(last) < SEND_INTERVAL)
        {
            continue;
        }

        let attempt_id = *next_attempt_id;
        *next_attempt_id = next_attempt_id.wrapping_add(1).max(1);
        peer.last_attempt = Some(now);
        peer.active_attempt = Some(attempt_id);
        jobs.push(OutboundJob {
            device_id: id.clone(),
            attempt_id,
            addresses: peer.addresses.iter().copied().collect(),
            port: peer.port,
            include_snapshot,
        });
    }

    for job in jobs {
        if stopped.load(Ordering::Acquire) {
            if let Some(peer) = peers.get_mut(&job.device_id) {
                if peer.active_attempt == Some(job.attempt_id) {
                    peer.active_attempt = None;
                }
            }
            continue;
        }

        let core = Arc::clone(core);
        let cipher = Arc::clone(cipher);
        let stopped = Arc::clone(stopped);
        let own_device_id = device_id.to_string();
        let task_device_id = job.device_id.clone();
        let task_attempt_id = job.attempt_id;
        let spawned = thread::Builder::new()
            .name("screentimer-outbound".into())
            .spawn(move || run_outbound(job, &core, &cipher, &own_device_id, &stopped));
        match spawned {
            Ok(handle) => tasks.push(ConnectionTask {
                handle,
                outbound: Some((task_device_id, task_attempt_id)),
            }),
            Err(_) => {
                if let Some(peer) = peers.get_mut(&task_device_id) {
                    if peer.active_attempt == Some(task_attempt_id) {
                        peer.active_attempt = None;
                    }
                }
            }
        }
    }
}

fn handle_service_event(
    event: ServiceEvent,
    own_device_id: &str,
    own_fingerprint: &str,
    local_addresses: &BTreeSet<Ipv4Addr>,
    local_port: u16,
    peers: &mut HashMap<String, Peer>,
) {
    match event {
        ServiceEvent::ServiceResolved(resolved) => {
            let Some(peer_device_id) = resolved
                .get_property_val_str("device")
                .filter(|id| !id.is_empty())
            else {
                return;
            };
            if peer_device_id == own_device_id
                || resolved.get_property_val_str("v") != Some(PROTOCOL_VERSION)
                || resolved.get_property_val_str("group") != Some(own_fingerprint)
            {
                return;
            }

            let addresses = resolved_ipv4_addresses(&resolved);
            if addresses.is_empty() || resolved.port == 0 {
                return;
            }
            if resolved.fullname == service_fullname_for(own_device_id)
                || (resolved.port == local_port
                    && addresses
                        .iter()
                        .any(|address| local_addresses.contains(address)))
            {
                return;
            }

            let now = Instant::now();
            match peers.get_mut(peer_device_id) {
                Some(peer) => {
                    peer.fullname = resolved.fullname.clone();
                    peer.addresses = addresses;
                    peer.port = resolved.port;
                    peer.last_seen = now;
                }
                None => {
                    peers.insert(
                        peer_device_id.to_string(),
                        Peer {
                            fullname: resolved.fullname.clone(),
                            addresses,
                            port: resolved.port,
                            last_seen: now,
                            last_attempt: None,
                            active_attempt: None,
                        },
                    );
                }
            }
        }
        ServiceEvent::ServiceRemoved(_, fullname) => {
            peers.retain(|_, peer| peer.fullname != fullname);
        }
        _ => {}
    }
}

fn resolved_ipv4_addresses(resolved: &ResolvedService) -> BTreeSet<Ipv4Addr> {
    resolved
        .get_addresses_v4()
        .into_iter()
        .filter(|address| !address.is_unspecified() && !address.is_multicast())
        .collect()
}

fn run_outbound(
    job: OutboundJob,
    core: &Arc<Core>,
    cipher: &Arc<GroupCipher>,
    own_device_id: &str,
    stopped: &Arc<AtomicBool>,
) -> bool {
    let request = match seal_wire_message(core, cipher, job.include_snapshot) {
        Ok(request) if request.len() <= MAX_FRAME_SIZE => request,
        _ => return false,
    };

    for address in job.addresses {
        if stopped.load(Ordering::Acquire) {
            return false;
        }
        let socket = SocketAddr::new(IpAddr::V4(address), job.port);
        let mut stream = match TcpStream::connect_timeout(&socket, CONNECT_TIMEOUT) {
            Ok(stream) => stream,
            Err(_) => continue,
        };
        if exchange_outbound(&mut stream, &request, core, cipher, own_device_id, stopped).is_ok() {
            return true;
        }
    }
    false
}

fn exchange_outbound(
    stream: &mut TcpStream,
    request: &[u8],
    core: &Arc<Core>,
    cipher: &GroupCipher,
    own_device_id: &str,
    stopped: &Arc<AtomicBool>,
) -> Result<(), String> {
    configure_stream(stream)?;
    write_frame(stream, request)?;
    let response = read_frame(stream)?;
    if stopped.load(Ordering::Acquire) {
        return Err("network worker is stopping".into());
    }
    let message = open_wire_message(cipher, &response)?;
    if message.presence.device_id == own_device_id || !cipher_matches_current_group(core, cipher) {
        return Err("ignored a connection from another device or a stale group".into());
    }
    core.merge_wire_message(message);
    Ok(())
}

fn handle_inbound(
    mut stream: TcpStream,
    core: &Arc<Core>,
    cipher: &Arc<GroupCipher>,
    own_device_id: &str,
    stopped: &Arc<AtomicBool>,
) -> Result<(), String> {
    configure_stream(&stream)?;
    let request = read_frame(&mut stream)?;
    if stopped.load(Ordering::Acquire) {
        return Err("network worker is stopping".into());
    }
    let message = open_wire_message(cipher, &request)?;
    if message.presence.device_id == own_device_id || !cipher_matches_current_group(core, cipher) {
        return Err("ignored a connection from this device or a stale group".into());
    }
    let include_snapshot = message.snapshot.is_some();
    core.merge_wire_message(message);

    if stopped.load(Ordering::Acquire) {
        return Ok(());
    }
    let response = seal_wire_message(core, cipher, include_snapshot)?;
    write_frame(&mut stream, &response)
}

fn seal_wire_message(
    core: &Arc<Core>,
    cipher: &GroupCipher,
    include_snapshot: bool,
) -> Result<Vec<u8>, String> {
    if !cipher_matches_current_group(core, cipher) {
        return Err("cannot send a snapshot with a stale group cipher".into());
    }
    let message = core.wire_message(include_snapshot);
    // Settings may have changed while the snapshot was being assembled. Never
    // encrypt a newly selected group's data with the previous group's key.
    if !cipher_matches_current_group(core, cipher) {
        return Err("cannot send a snapshot with a stale group cipher".into());
    }
    let json = serde_json::to_vec(&message)
        .map_err(|error| format!("could not serialize the sync message: {error}"))?;
    cipher.encrypt(&json)
}

fn cipher_matches_current_group(core: &Arc<Core>, cipher: &GroupCipher) -> bool {
    group_fingerprint(&core.group_code()) == cipher.fingerprint()
}

fn open_wire_message(cipher: &GroupCipher, frame: &[u8]) -> Result<WireMessage, String> {
    let plaintext = cipher.decrypt(frame)?;
    serde_json::from_slice(&plaintext)
        .map_err(|error| format!("could not decode the sync message: {error}"))
}

fn configure_stream(stream: &TcpStream) -> Result<(), String> {
    stream
        .set_nonblocking(false)
        .map_err(|error| format!("could not configure the sync connection: {error}"))?;
    stream
        .set_read_timeout(Some(READ_TIMEOUT))
        .map_err(|error| format!("could not set the sync read timeout: {error}"))?;
    stream
        .set_write_timeout(Some(WRITE_TIMEOUT))
        .map_err(|error| format!("could not set the sync write timeout: {error}"))?;
    let _ = stream.set_nodelay(true);
    Ok(())
}

fn write_frame<W: Write>(writer: &mut W, payload: &[u8]) -> Result<(), String> {
    if payload.len() > MAX_FRAME_SIZE {
        return Err("sync frame exceeds the 16 MiB limit".into());
    }
    let length = u32::try_from(payload.len())
        .map_err(|_| "sync frame length does not fit its header".to_string())?;
    writer
        .write_all(&length.to_be_bytes())
        .map_err(|error| format!("could not write the sync frame header: {error}"))?;
    writer
        .write_all(payload)
        .map_err(|error| format!("could not write the sync frame body: {error}"))?;
    writer
        .flush()
        .map_err(|error| format!("could not flush the sync frame: {error}"))
}

fn read_frame<R: Read>(reader: &mut R) -> Result<Vec<u8>, String> {
    let mut header = [0_u8; 4];
    reader
        .read_exact(&mut header)
        .map_err(|error| format!("could not read the sync frame header: {error}"))?;
    let length = u32::from_be_bytes(header) as usize;
    if length > MAX_FRAME_SIZE {
        return Err("incoming sync frame exceeds the 16 MiB limit".into());
    }

    let mut payload = Vec::new();
    payload
        .try_reserve_exact(length)
        .map_err(|_| "could not allocate the incoming sync frame".to_string())?;
    payload.resize(length, 0);
    reader
        .read_exact(&mut payload)
        .map_err(|error| format!("could not read the sync frame body: {error}"))?;
    Ok(payload)
}

fn local_ipv4_addresses() -> BTreeSet<Ipv4Addr> {
    let mut addresses = BTreeSet::new();
    if let Ok(interfaces) = local_ip_address::list_afinet_netifas() {
        for (_, address) in interfaces {
            if let IpAddr::V4(address) = address {
                if !address.is_unspecified() && !address.is_multicast() {
                    addresses.insert(address);
                }
            }
        }
    }
    addresses
}

fn service_label(device_id: &str) -> String {
    let mut normalized: String = device_id
        .chars()
        .filter_map(|character| {
            let character = character.to_ascii_lowercase();
            (character.is_ascii_alphanumeric() || character == '-').then_some(character)
        })
        .collect();
    if normalized.is_empty() {
        normalized = hex::encode(&Sha256::digest(device_id.as_bytes())[..16]);
    }
    normalized = normalized.trim_matches('-').to_string();
    normalized.truncate(56);
    normalized = normalized.trim_end_matches('-').to_string();
    if normalized.is_empty() {
        normalized = hex::encode(&Sha256::digest(device_id.as_bytes())[..16]);
    }
    normalized
}

fn service_fullname_for(device_id: &str) -> String {
    format!("st-{}.{SERVICE_TYPE}", service_label(device_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn frames_round_trip_with_big_endian_lengths() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, b"").expect("write empty frame");
        write_frame(&mut bytes, b"abc").expect("write populated frame");
        assert_eq!(&bytes[..4], &[0, 0, 0, 0]);
        assert_eq!(&bytes[4..8], &[0, 0, 0, 3]);

        let mut cursor = Cursor::new(bytes);
        assert_eq!(read_frame(&mut cursor).expect("read empty"), b"");
        assert_eq!(read_frame(&mut cursor).expect("read populated"), b"abc");
    }

    #[test]
    fn frame_size_boundaries_are_enforced_before_body_reads() {
        let maximum = vec![7_u8; MAX_FRAME_SIZE];
        let mut encoded = Vec::new();
        write_frame(&mut encoded, &maximum).expect("16 MiB must be accepted");
        assert_eq!(encoded.len(), MAX_FRAME_SIZE + 4);

        let too_large = vec![0_u8; MAX_FRAME_SIZE + 1];
        assert!(write_frame(&mut Vec::new(), &too_large).is_err());

        let oversized_header = ((MAX_FRAME_SIZE + 1) as u32).to_be_bytes();
        assert!(read_frame(&mut Cursor::new(oversized_header)).is_err());

        let mut truncated = Cursor::new([3_u32.to_be_bytes().as_slice(), b"ab"].concat());
        assert!(read_frame(&mut truncated).is_err());
    }

    #[test]
    #[ignore = "requires a host that permits mDNS multicast and loopback TCP"]
    fn two_instances_sync_over_lan() {
        let first_directory = tempfile::tempdir().expect("first data directory");
        let second_directory = tempfile::tempdir().expect("second data directory");
        let first = Core::new(first_directory.path()).expect("first core");
        let second = Core::new(second_directory.path()).expect("second core");

        let mut first_settings = first.ui_state(crate::model::now_millis()).settings;
        first_settings.group_code = "123456".into();
        first
            .update_settings(first_settings)
            .expect("start first mesh");
        let mut second_settings = second.ui_state(crate::model::now_millis()).settings;
        second_settings.group_code = "123456".into();
        second
            .update_settings(second_settings)
            .expect("start second mesh");

        first.record_input();
        let first_id = first.device_id();
        let mut synchronized = false;
        for _ in 0..60 {
            thread::sleep(Duration::from_millis(250));
            let snapshot = second.wire_message(true).snapshot.expect("snapshot");
            if snapshot
                .intervals
                .iter()
                .any(|interval| interval.device_id == first_id)
            {
                synchronized = true;
                break;
            }
        }

        first.shutdown();
        second.shutdown();
        assert!(
            synchronized,
            "the first instance's interval did not reach the second"
        );
    }

    #[test]
    fn dns_names_are_legal_stable_and_bounded() {
        let label = service_label("Device.ID/with unsafe characters\\");
        assert!(!label.is_empty());
        assert!(label.len() <= 56);
        assert!(label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'));
        let fullname = service_fullname_for("Device.ID/with unsafe characters\\");
        assert!(fullname.ends_with(SERVICE_TYPE));
        assert!(fullname.len() < 256);
    }
}
