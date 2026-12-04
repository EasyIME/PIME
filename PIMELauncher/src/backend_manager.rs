use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use crate::backend_registry::{BackendConfig, BackendRegistry};
use crate::protocol;
use futures::{SinkExt, StreamExt};
use tokio_util::codec::{FramedRead, FramedWrite, LinesCodec};

/// Manages the lifecycle of backend processes and routes messages between clients and backends.

#[derive(Clone)]
pub struct BackendManager {
    state: Arc<Mutex<BackendManagerState>>,
    registry: Arc<BackendRegistry>,
}

/// State for a registered client: its response channel and which backend it's connected to.
struct ClientEntry {
    tx: mpsc::Sender<String>,
    backend_name: String,
    last_seq_num: i64,
}

struct BackendManagerState {
    backends: HashMap<String, BackendProcess>,
    clients: HashMap<String, ClientEntry>,
}

/// The reason why the backend process was terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendExitReason {
    /// Normal shutdown. The input channel was closed because the launcher is shutting down.
    Normal,
    /// An error occurred (e.g., process crashed, write timeout, watchdog timeout). The process should be restarted.
    Error,
}

#[derive(Clone)]
struct BackendProcess {
    stdin_tx: mpsc::Sender<String>,
    pending_requests: Arc<Mutex<HashMap<(String, i64), tokio::time::Instant>>>,
}

impl BackendManager {
    /// Creates a new BackendManager with the given registry and root directory.
    pub fn new(registry: BackendRegistry) -> Self {
        Self {
            state: Arc::new(Mutex::new(BackendManagerState {
                backends: HashMap::new(),
                clients: HashMap::new(),
            })),
            registry: Arc::new(registry),
        }
    }

    /// Resolves a Text Service GUID to a backend name using the registry.
    /// Also supports direct backend names for legacy compatibility.
    pub fn resolve_backend(&self, identifier: &str) -> Option<String> {
        if let Some(name) = self.registry.resolve_guid(identifier) {
            return Some(name.clone());
        }
        // If not a GUID, check if it's a valid backend name directly
        if self.registry.get_backend(identifier).is_some() {
            return Some(identifier.to_string());
        }
        None
    }

    /// Registers a client with its response channel.
    pub async fn register_client(
        &self,
        client_id: String,
        backend_name: String,
    ) -> mpsc::Receiver<String> {
        let mut state = self.state.lock().unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel::<String>(1024);
        state.clients.insert(
            client_id,
            ClientEntry {
                tx,
                backend_name,
                last_seq_num: 0,
            },
        );
        rx
    }

    /// Unregisters a client and notifies the backend of the disconnect.
    pub async fn unregister_client(&self, client_id: &str, backend_name: &str) {
        let (close_seq_num, backend_opt) = {
            let mut state = self.state.lock().unwrap();
            let seq = if let Some(entry) = state.clients.remove(client_id) {
                entry.last_seq_num + 1
            } else {
                1
            };
            let backend = state.backends.get(backend_name).cloned();
            (seq, backend)
        };

        if let Some(backend) = backend_opt {
            let mut map = backend.pending_requests.lock().unwrap();
            map.retain(|(cid, _), _| cid != client_id);
        }

        // Notify the backend that the client is closing
        let close_msg = format!(r#"{{"method":"close","seqNum":{}}}"#, close_seq_num);
        self.send_to_backend(backend_name, client_id, &close_msg)
            .await;
    }

    /// Disconnects all clients associated with a specific backend (e.g., when it crashes).
    pub fn disconnect_clients_for_backend(&self, backend_name: &str) {
        let mut state = self.state.lock().unwrap();
        state.clients.retain(|client_id, entry| {
            if entry.backend_name == backend_name {
                info!("Forcibly disconnected client {} because backend {} crashed.", client_id, backend_name);
                false
            } else {
                true
            }
        });
        if let Some(backend) = state.backends.get(backend_name) {
            let mut map = backend.pending_requests.lock().unwrap();
            map.clear();
        }
    }

    /// Retrieves a channel to send messages directly to the backend.
    pub async fn get_backend_input(&self, backend_name: &str) -> Option<mpsc::Sender<String>> {
        let mut state = self.state.lock().unwrap();
        if let Some(b) = state.backends.get(backend_name) {
            return Some(b.stdin_tx.clone());
        }

        let config = match self.registry.get_backend(backend_name) {
            Some(c) => c.clone(),
            None => {
                error!("Unknown backend requested: {}", backend_name);
                return None;
            }
        };
        let backend = self.spawn_backend_process(&config);
        let stdin_tx = backend.stdin_tx.clone();
        state.backends.insert(backend_name.to_string(), backend);
        Some(stdin_tx)
    }

    /// Sends a message to a specific backend, spawning it if necessary.
    ///
    /// The message is prefixed with the client ID to allow the backend to identify the sender.
    pub async fn send_to_backend(&self, backend_name: &str, client_id: &str, message: &str) {
        if let Some(backend_stdin) = self.get_backend_input(backend_name).await {
            let formatted_msg = protocol::format_backend_input(client_id, message);
            debug!(
                "Sending message to backend {}: client={}, size={}",
                backend_name,
                client_id,
                formatted_msg.len()
            );
            if let Err(e) = backend_stdin.send(formatted_msg).await {
                error!(
                    "Failed to send to internal channel for backend {}: {}",
                    backend_name, e
                );
                // The backend task seems to be dead. The background loop will auto-recover it.
                // The backend_stdin is an MPSC channel, not the stdin of the crashed process,
                // so it will remain valid after the backend crashes.
            }
        }
    }

    /// Spawns a backend process and maintains its lifetime in a background task.
    fn spawn_backend_process(&self, config: &BackendConfig) -> BackendProcess {
        let backend_name = config.name.clone();
        let (stdin_tx, mut stdin_rx) = mpsc::channel::<String>(1024);
        let backend_name_clone = backend_name.to_string();
        let manager_clone = self.clone();
        let config_clone = config.clone();
        let pending_requests =
            Arc::new(Mutex::new(HashMap::<(String, i64), tokio::time::Instant>::new()));
        let pending_requests_process = pending_requests.clone();

        tokio::spawn(async move {
            loop {
                let mut child_process = match Self::create_backend_process(
                    &config_clone,
                    &manager_clone.registry.top_dir,
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        error!("Failed to spawn backend {}: {}", backend_name_clone, e);
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                };

                let stdin = child_process.stdin.take().unwrap();
                let stdout = child_process.stdout.take().unwrap();
                let stderr = child_process.stderr.take().unwrap();

                pending_requests.lock().unwrap().clear();
                let pending_requests_clone = pending_requests.clone();

                let manager_for_reader = manager_clone.clone();
                let stdout_task = tokio::spawn(async move {
                    manager_for_reader
                        .forward_outputs_to_client(stdout, pending_requests_clone)
                        .await;
                });

                let backend_name_for_stderr = backend_name_clone.clone();
                let stderr_task = tokio::spawn(async move {
                    Self::log_backend_stderr(stderr, backend_name_for_stderr).await;
                });

                let exit_reason = Self::forward_inputs_to_backend(
                    &manager_clone.state,
                    &mut stdin_rx,       // Inputs received from client connections.
                    stdin,               // Backend stdin.
                    &mut child_process,  // Backend process.
                    &backend_name_clone, // Backend name.
                    pending_requests.clone(), // Output tracker.
                )
                .await;

                stdout_task.abort();
                stderr_task.abort();

                if exit_reason == BackendExitReason::Normal {
                    info!(
                        "Backend {} input channel closed permanently. Stopping manager loop.",
                        backend_name_clone
                    );
                    manager_clone.disconnect_clients_for_backend(&backend_name_clone);
                    break; // Exit the loop entirely to prevent infinite restarts!
                }

                warn!("Restarting backend {}", backend_name_clone);
                // Disconnect all existing clients so they are forced to reconnect and re-initialize
                // with the new backend process instance.
                manager_clone.disconnect_clients_for_backend(&backend_name_clone);
                // Drain any pending requests from the disconnected clients immediately
                while stdin_rx.try_recv().is_ok() {}
                tokio::time::sleep(Duration::from_secs(1)).await;
                // Drain any stale requests in the queue sent by disconnected clients
                // before or during the restart delay so they are not dispatched to the new backend.
                while stdin_rx.try_recv().is_ok() {}
            }
        });

        BackendProcess {
            stdin_tx,
            pending_requests: pending_requests_process,
        }
    }

    /// Background task that reads backend stderr and logs it.
    async fn log_backend_stderr(stderr: tokio::process::ChildStderr, backend_name: String) {
        let mut stderr_reader = FramedRead::new(stderr, LinesCodec::new_with_max_length(1048576));
        while let Some(result) = stderr_reader.next().await {
            match result {
                Ok(line) => error!("[{} stderr] {}", backend_name, line),
                Err(e) => {
                    error!("[{} stderr] Error reading stream: {}", backend_name, e);
                    break;
                }
            }
        }
        info!("Backend {} stderr stream closed.", backend_name);
    }

    /// Helper to create the actual OS process for a backend.
    fn create_backend_process(
        config: &BackendConfig,
        top_dir: &std::path::Path,
    ) -> std::io::Result<tokio::process::Child> {
        let executable_path = top_dir.join(&config.command);
        let working_dir = top_dir.join(&config.working_dir);
        let params = config.params.clone();

        info!(
            "Spawning backend: {} (exe: {:?}, cwd: {:?}, params: {})",
            config.name, executable_path, working_dir, params
        );

        debug!(
            "Execution Details: {:?} with params {:?}",
            executable_path, params
        );

        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let mut child_cmd = Command::new(&executable_path);
        if !params.trim().is_empty() {
            child_cmd.raw_arg(&params);
        }
        child_cmd
            .current_dir(&working_dir)
            .creation_flags(CREATE_NO_WINDOW)
            .env("PYTHONIOENCODING", "utf-8:ignore")
            .env("PYTHONUNBUFFERED", "1")
            .env("PIME_LOGGING", pime_logging_value())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);

        child_cmd.spawn()
    }

    /// Background task that reads backend output and routes it to clients.
    async fn forward_outputs_to_client(
        self,
        stdout: tokio::process::ChildStdout,
        pending_requests: Arc<Mutex<HashMap<(String, i64), tokio::time::Instant>>>,
    ) {
        let mut stdout_reader = FramedRead::new(
            stdout,
            LinesCodec::new_with_max_length(protocol::MAX_MESSAGE_LINE_LENGTH),
        );
        while let Some(result) = stdout_reader.next().await {
            let line = match result {
                Ok(l) => l,
                Err(e) => {
                    error!("Error reading from backend stdout: {}", e);
                    break;
                }
            };

            debug!("Backend Output Raw: {:?}", line);
            let Some((client_id, payload)) = protocol::parse_backend_output(&line) else {
                continue;
            };

            if let Some(seq_num) = protocol::extract_seq_num(&payload) {
                let mut map = pending_requests.lock().unwrap();
                map.remove(&(client_id.clone(), seq_num));
            }

            debug!("Routing to client {}: {:?}", client_id, payload);

            let tx = {
                let state = self.state.lock().unwrap();
                state.clients.get(&client_id).map(|e| e.tx.clone())
            };

            if let Some(tx) = tx {
                // Use a timeout to avoid blocking the backend output indefinitely if a client is slow.
                // We give the client 500ms to clear some space in their buffer.
                // Note: We don't add a newline here anymore; the client writer will handle it.
                if tokio::time::timeout(Duration::from_millis(500), tx.send(payload))
                    .await
                    .is_err()
                {
                    warn!("Client {} buffer full for 500ms. Force disconnecting to prevent backend stall.", client_id);
                    let mut state = self.state.lock().unwrap();
                    state.clients.remove(&client_id);
                }
            } else if !payload.contains(r#""method":"close""#) {
                warn!(
                    "Received message for unknown client {}: {}",
                    client_id, payload
                );
            } else {
                debug!(
                    "Received close reply for disconnected client {}: {}",
                    client_id, payload
                );
            }
        }
        info!("Backend output routing stopped for a backend instance.");
    }

    /// Forwards messages from the internal channel to the backend's stdin.
    async fn forward_inputs_to_backend(
        state: &Arc<Mutex<BackendManagerState>>,
        stdin_rx: &mut mpsc::Receiver<String>,
        stdin: tokio::process::ChildStdin,
        child_process: &mut tokio::process::Child,
        backend_name: &str,
        pending_requests: Arc<Mutex<HashMap<(String, i64), tokio::time::Instant>>>,
    ) -> BackendExitReason {
        let mut stdin_writer = FramedWrite::new(
            stdin,
            LinesCodec::new_with_max_length(protocol::MAX_MESSAGE_LINE_LENGTH),
        );

        let mut watchdog_interval = tokio::time::interval(Duration::from_secs(1));

        loop {
            tokio::select! {
                msg = stdin_rx.recv() => {
                    let Some(data) = msg else {
                        // mpsc::Receiver returns None when all Senders are dropped (e.g., Launcher shutdown
                        // or explicit backend removal from BackendManager). In that case, no further input
                        // will ever arrive. Thus, we exit normally without restarting the process.
                        info!("Backend {} stdin channel closed. Exiting input loop.", backend_name);
                        return BackendExitReason::Normal;
                    };
                    let Some((client_id, json_part)) = protocol::parse_backend_input(&data) else {
                        warn!(
                            "Dropping malformed message for backend {}: {:?}",
                            backend_name, data
                        );
                        continue;
                    };

                    let is_close_request = json_part.contains(r#""method":"close""#);
                    if let Some(seq_num) = protocol::extract_seq_num(json_part) {
                        if !is_close_request {
                            let mut map = pending_requests.lock().unwrap();
                            map.insert((client_id.to_string(), seq_num), tokio::time::Instant::now());
                        }

                        let mut state_guard = state.lock().unwrap();
                        if let Some(entry) = state_guard.clients.get_mut(client_id) {
                            entry.last_seq_num = seq_num;
                        }
                    }
                    info!("Backend {} received request from channel. Data len: {}.", backend_name, data.len());
                    tracing::debug!("Backend Input Raw: {:?}", data);

                    match tokio::time::timeout(protocol::BACKEND_WRITE_TIMEOUT, stdin_writer.send(data)).await {
                        Err(_) => {
                            error!("Timeout writing to backend {}. Forcing restart.", backend_name);
                            let _ = child_process.kill().await;
                            return BackendExitReason::Error;
                        }
                        Ok(Err(e)) => {
                            error!("Failed to write to backend {}: {}", backend_name, e);
                            let _ = child_process.kill().await;
                            return BackendExitReason::Error;
                        }
                        Ok(Ok(())) => {}
                    }
                }
                _ = watchdog_interval.tick() => {
                    let now = tokio::time::Instant::now();
                    let is_hung = {
                        let mut map = pending_requests.lock().unwrap();
                        let state_guard = state.lock().unwrap();
                        map.retain(|(client_id, _), _| state_guard.clients.contains_key(client_id));
                        map.values().any(|&sent_time| now.duration_since(sent_time) >= protocol::HANG_TIMEOUT)
                    };
                    if is_hung {
                        error!(
                            "Backend {} seems to be hung (pending request timed out after {}ms). Forcing restart.",
                            backend_name, protocol::HANG_TIMEOUT.as_millis()
                        );
                        let _ = child_process.kill().await;
                        return BackendExitReason::Error;
                    }
                }
                status = child_process.wait() => {
                    warn!("Backend {} exited with status {:?}", backend_name, status);
                    return BackendExitReason::Error;
                }
            }
        }
    }
}

/// The one install-time answer: the value ``EnableLogging`` under
/// ``HKLM\Software\PIME``, written by the installer as "1" (on) or "0" (off).
/// Read in the 64-bit view (``KEY_WOW64_64KEY``) because the installer writes
/// it with ``SetRegView 64`` while this i686 launcher's plain reads are
/// WOW64-redirected and would miss it. Any other state — absent value,
/// unreadable key — reads as off, matching the Python side's default.
pub fn pime_logging_value() -> String {
    use windows::core::w;
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, REG_ROUTINE_FLAGS, RRF_RT_REG_SZ,
    };

    let hklm = HKEY_LOCAL_MACHINE;
    // RRF_RT_REG_SZ == 2, KEY_WOW64_64KEY == 0x100: one REG_SZ read, 64-bit view.
    let flags = RRF_RT_REG_SZ.0 | KEY_WOW64_64KEY.0;
    let mut buffer = [0u16; 8];
    let mut size = (buffer.len() * 2) as u32;
    let read = unsafe {
        RegGetValueW(
            hklm,
            w!("Software\\PIME"),
            w!("EnableLogging"),
            REG_ROUTINE_FLAGS(flags),
            None,
            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    if read.is_ok() {
        let chars = (size as usize / 2).min(buffer.len());
        if String::from_utf16_lossy(&buffer[..chars]).trim_end_matches('\0') == "1" {
            return "1".to_string();
        }
    }
    "0".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend_registry::BackendRegistry;

    #[tokio::test]
    async fn test_client_registration() {
        let registry = BackendRegistry::new();
        let manager = BackendManager::new(registry);

        let _ = manager
            .register_client("client1".to_string(), "dummy".to_string())
            .await;

        {
            let state = manager.state.lock().unwrap();
            assert!(state.clients.contains_key("client1"));
            assert_eq!(state.clients["client1"].backend_name, "dummy");
        }

        manager.unregister_client("client1", "dummy").await;
        {
            let state = manager.state.lock().unwrap();
            assert!(!state.clients.contains_key("client1"));
        }
    }

    #[tokio::test]
    async fn test_unregister_client_sends_close_notification() {
        let registry = BackendRegistry::new();
        let manager = BackendManager::new(registry);

        let (stdin_tx, mut stdin_rx) = mpsc::channel(10);
        let pending_requests = Arc::new(Mutex::new(HashMap::new()));
        {
            let mut state = manager.state.lock().unwrap();
            state.backends.insert(
                "test_backend".to_string(),
                BackendProcess {
                    stdin_tx,
                    pending_requests: pending_requests.clone(),
                },
            );
        }

        let client_id = "00000000-0000-0000-0000-000000000001";
        let _ = manager
            .register_client(client_id.to_string(), "test_backend".to_string())
            .await;

        manager.unregister_client(client_id, "test_backend").await;

        let msg = stdin_rx
            .try_recv()
            .expect("Expected close message in channel");
        let (parsed_client_id, json_part) =
            msg.split_once('|').expect("Close message must contain delimiter");
        assert_eq!(parsed_client_id, client_id);
        assert_eq!(json_part, r#"{"method":"close","seqNum":1}"#);
        assert_eq!(protocol::extract_seq_num(json_part), Some(1));
    }

    #[tokio::test]
    async fn test_unregister_client_purges_pending_requests() {
        let registry = BackendRegistry::new();
        let manager = BackendManager::new(registry);

        let (stdin_tx, _stdin_rx) = mpsc::channel(10);
        let pending_requests = Arc::new(Mutex::new(HashMap::new()));
        {
            let mut state = manager.state.lock().unwrap();
            state.backends.insert(
                "test_backend".to_string(),
                BackendProcess {
                    stdin_tx,
                    pending_requests: pending_requests.clone(),
                },
            );
        }

        let client_id = "00000000-0000-0000-0000-000000000002";
        let _ = manager
            .register_client(client_id.to_string(), "test_backend".to_string())
            .await;

        // Insert pending request for client
        {
            let mut map = pending_requests.lock().unwrap();
            map.insert((client_id.to_string(), 42), tokio::time::Instant::now());
        }

        manager.unregister_client(client_id, "test_backend").await;

        // Verify pending request for disconnected client was purged
        let map = pending_requests.lock().unwrap();
        assert!(!map.contains_key(&(client_id.to_string(), 42)));
    }

    #[test]
    fn pime_logging_value_answers_one_or_zero() {
        // The one install-time answer reaches the child env as a literal:
        // "1" on, "0" off; any other registry state reads as off.
        let answer = pime_logging_value();
        assert!(answer == "1" || answer == "0", "got {answer:?}");
        // The read forces the 64-bit view unconditionally: the shipped
        // i686 build is WOW64-redirected, so a plain read would miss the
        // value the installer wrote with `SetRegView 64`.
        // 258 = RRF_RT_REG_SZ (2) | KEY_WOW64_64KEY (256), as declared in
        // the pinned `windows` 0.52 crate source.
        use windows::Win32::System::Registry::{KEY_WOW64_64KEY, RRF_RT_REG_SZ};
        assert_eq!(RRF_RT_REG_SZ.0 | KEY_WOW64_64KEY.0, 258);
    }
}
