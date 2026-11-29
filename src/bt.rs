//! Bluetooth A2DP sink backend.
//!
//! Windows 10 2004+ can act as an A2DP *sink* through `Windows.Media.Audio.AudioPlaybackConnection`:
//! a paired phone/tablet/PC that is an audio *source* is opened as a connection and its audio is
//! rendered on this PC's default output device.
//!
//! All WinRT work happens on a dedicated worker thread. The UI talks to it with [`Cmd`]s and
//! receives [`Event`]s back; slow operations (opening a connection, toggling the radio) run on
//! short-lived helper threads so they never block other commands.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use windows::core::HSTRING;
use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationUpdate, DeviceWatcher};
use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
use windows::Foundation::TypedEventHandler;
use windows::Media::Audio::{
    AudioPlaybackConnection, AudioPlaybackConnectionOpenResultStatus, AudioPlaybackConnectionState,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

#[derive(Debug, Clone)]
pub enum Cmd {
    Connect(String),
    Disconnect(String),
    SetRadio(bool),
}

#[derive(Debug, Clone)]
pub enum Event {
    DeviceAdded { id: String, name: String },
    #[allow(dead_code)]
    DeviceUpdated { id: String },
    DeviceRemoved { id: String },
    EnumerationCompleted,
    Connecting { id: String },
    Connected { id: String },
    ConnectFailed { id: String, reason: String },
    /// `by_user` is true when the disconnect was requested from this app.
    Disconnected { id: String, by_user: bool },
    /// `None` = no Bluetooth radio found.
    Radio(Option<bool>),
    Error(String),
    /// The A2DP sink API itself is unavailable (old Windows build).
    Unsupported(String),
}

enum Msg {
    Cmd(Cmd),
    Opened { id: String, result: Result<AudioPlaybackConnection, String> },
    StateClosed { id: String, generation: u64 },
    RadioChanged,
}

struct Live {
    conn: AudioPlaybackConnection,
    token: i64,
    generation: u64,
}

pub struct Backend {
    tx: Sender<Msg>,
}

impl Backend {
    /// Start the worker. `notify` is called after every event so the UI can repaint.
    pub fn start(notify: impl Fn() + Send + Sync + 'static) -> (Self, Receiver<Event>) {
        let (tx, rx) = mpsc::channel::<Msg>();
        let (etx, erx) = mpsc::channel::<Event>();
        let notify = std::sync::Arc::new(notify);
        let wtx = tx.clone();
        thread::Builder::new()
            .name("bt-worker".into())
            .spawn(move || {
                let emit = {
                    let notify = notify.clone();
                    move |e: Event| {
                        let _ = etx.send(e);
                        notify();
                    }
                };
                worker(wtx, rx, emit);
            })
            .expect("spawn bt worker");
        (Self { tx }, erx)
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(Msg::Cmd(cmd));
    }
}

fn init_mta() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn worker(tx: Sender<Msg>, rx: Receiver<Msg>, emit: impl Fn(Event) + Clone + Send + Sync + 'static) {
    init_mta();

    // --- device watcher ------------------------------------------------------------------
    let _watcher = match start_watcher(emit.clone()) {
        Ok(w) => Some(w),
        Err(e) => {
            emit(Event::Unsupported(format!(
                "Bluetooth audio receiving isn't available on this PC ({}). Windows 10 version 2004 or newer is required.",
                e.message()
            )));
            None
        }
    };

    // --- bluetooth radio -----------------------------------------------------------------
    let radio = find_bt_radio();
    match &radio {
        Some(r) => {
            let rtx = tx.clone();
            let _ = r.StateChanged(&TypedEventHandler::new(move |_, _| {
                let _ = rtx.send(Msg::RadioChanged);
                Ok(())
            }));
            emit(Event::Radio(Some(radio_on(r))));
        }
        None => emit(Event::Radio(None)),
    }

    // --- connection state ----------------------------------------------------------------
    let mut live: HashMap<String, Live> = HashMap::new();
    let mut pending: HashSet<String> = HashSet::new();
    let mut cancelled: HashSet<String> = HashSet::new();
    let mut generation: u64 = 0;

    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Cmd(Cmd::Connect(id)) => {
                if live.contains_key(&id) || pending.contains(&id) {
                    continue;
                }
                cancelled.remove(&id);
                pending.insert(id.clone());
                emit(Event::Connecting { id: id.clone() });
                let otx = tx.clone();
                thread::spawn(move || {
                    init_mta();
                    let result = open_connection(&id);
                    let _ = otx.send(Msg::Opened { id, result });
                });
            }
            Msg::Opened { id, result } => {
                pending.remove(&id);
                match result {
                    Ok(conn) => {
                        if cancelled.remove(&id) {
                            let _ = conn.Close();
                            emit(Event::Disconnected { id, by_user: true });
                            continue;
                        }
                        generation += 1;
                        let g = generation;
                        let stx = tx.clone();
                        let sid = id.clone();
                        let token = conn
                            .StateChanged(&TypedEventHandler::new(
                                move |sender: windows::core::Ref<AudioPlaybackConnection>, _| {
                                    if let Ok(c) = sender.ok() {
                                        if c.State()? == AudioPlaybackConnectionState::Closed {
                                            let _ = stx.send(Msg::StateClosed { id: sid.clone(), generation: g });
                                        }
                                    }
                                    Ok(())
                                },
                            ))
                            .unwrap_or_default();
                        live.insert(id.clone(), Live { conn, token, generation: g });
                        emit(Event::Connected { id });
                    }
                    Err(reason) => {
                        let by_user = cancelled.remove(&id);
                        if by_user {
                            emit(Event::Disconnected { id, by_user: true });
                        } else {
                            emit(Event::ConnectFailed { id, reason });
                        }
                    }
                }
            }
            Msg::Cmd(Cmd::Disconnect(id)) => {
                if let Some(l) = live.remove(&id) {
                    let _ = l.conn.RemoveStateChanged(l.token);
                    let _ = l.conn.Close();
                    emit(Event::Disconnected { id, by_user: true });
                } else if pending.contains(&id) {
                    cancelled.insert(id);
                }
            }
            Msg::StateClosed { id, generation: g } => {
                if live.get(&id).is_some_and(|l| l.generation == g) {
                    if let Some(l) = live.remove(&id) {
                        let _ = l.conn.RemoveStateChanged(l.token);
                        let _ = l.conn.Close();
                    }
                    emit(Event::Disconnected { id, by_user: false });
                }
            }
            Msg::Cmd(Cmd::SetRadio(on)) => {
                if let Some(r) = radio.clone() {
                    let emit = emit.clone();
                    thread::spawn(move || {
                        init_mta();
                        if let Err(e) = set_radio(&r, on) {
                            emit(Event::Error(e));
                        }
                        emit(Event::Radio(Some(radio_on(&r))));
                    });
                }
            }
            Msg::RadioChanged => {
                if let Some(r) = &radio {
                    emit(Event::Radio(Some(radio_on(r))));
                }
            }
        }
    }

    for (_, l) in live {
        let _ = l.conn.Close();
    }
}

fn start_watcher(emit: impl Fn(Event) + Clone + Send + Sync + 'static) -> windows::core::Result<DeviceWatcher> {
    let selector = AudioPlaybackConnection::GetDeviceSelector()?;
    let watcher = DeviceInformation::CreateWatcherAqsFilter(&selector)?;

    let e = emit.clone();
    watcher.Added(&TypedEventHandler::new(
        move |_, info: windows::core::Ref<DeviceInformation>| {
            if let Ok(info) = info.ok() {
                let name = info.Name().map(|s| s.to_string()).unwrap_or_default();
                let name = if name.trim().is_empty() { "Unknown device".to_string() } else { name };
                e(Event::DeviceAdded { id: info.Id()?.to_string(), name });
            }
            Ok(())
        },
    ))?;
    let e = emit.clone();
    watcher.Updated(&TypedEventHandler::new(
        move |_, upd: windows::core::Ref<DeviceInformationUpdate>| {
            if let Ok(upd) = upd.ok() {
                e(Event::DeviceUpdated { id: upd.Id()?.to_string() });
            }
            Ok(())
        },
    ))?;
    let e = emit.clone();
    watcher.Removed(&TypedEventHandler::new(
        move |_, upd: windows::core::Ref<DeviceInformationUpdate>| {
            if let Ok(upd) = upd.ok() {
                e(Event::DeviceRemoved { id: upd.Id()?.to_string() });
            }
            Ok(())
        },
    ))?;
    let e = emit.clone();
    watcher.EnumerationCompleted(&TypedEventHandler::new(move |_, _| {
        e(Event::EnumerationCompleted);
        Ok(())
    }))?;
    watcher.Start()?;
    Ok(watcher)
}

fn open_connection(id: &str) -> Result<AudioPlaybackConnection, String> {
    let conn = AudioPlaybackConnection::TryCreateFromId(&HSTRING::from(id))
        .map_err(|e| format!("device unavailable ({})", e.message()))?;
    conn.StartAsync()
        .and_then(|op| op.join())
        .map_err(|e| format!("could not start ({})", e.message()))?;
    let result = conn
        .OpenAsync()
        .and_then(|op| op.join())
        .map_err(|e| format!("could not open ({})", e.message()))?;
    let status = result.Status().map_err(|e| e.message().to_string())?;
    if status == AudioPlaybackConnectionOpenResultStatus::Success {
        Ok(conn)
    } else {
        let _ = conn.Close();
        Err(match status {
            AudioPlaybackConnectionOpenResultStatus::RequestTimedOut => {
                "timed out — is the device nearby with Bluetooth on?".to_string()
            }
            AudioPlaybackConnectionOpenResultStatus::DeniedBySystem => "denied by Windows".to_string(),
            _ => {
                let detail = result.ExtendedError().map(|h| h.message()).unwrap_or_default();
                if detail.is_empty() { "unknown failure".to_string() } else { detail }
            }
        })
    }
}

fn find_bt_radio() -> Option<Radio> {
    let radios = Radio::GetRadiosAsync().ok()?.join().ok()?;
    (0..radios.Size().ok()?)
        .filter_map(|i| radios.GetAt(i).ok())
        .find(|r| r.Kind().ok() == Some(RadioKind::Bluetooth))
}

fn radio_on(r: &Radio) -> bool {
    r.State().ok() == Some(RadioState::On)
}

fn set_radio(r: &Radio, on: bool) -> Result<(), String> {
    let access = Radio::RequestAccessAsync()
        .and_then(|op| op.join())
        .map_err(|e| e.message().to_string())?;
    if access != RadioAccessStatus::Allowed {
        return Err("Windows didn't allow changing the Bluetooth radio. Use Bluetooth settings instead.".into());
    }
    let state = if on { RadioState::On } else { RadioState::Off };
    let res = r.SetStateAsync(state).and_then(|op| op.join()).map_err(|e| e.message().to_string())?;
    if res != RadioAccessStatus::Allowed {
        return Err("Couldn't change the Bluetooth radio state.".into());
    }
    Ok(())
}
