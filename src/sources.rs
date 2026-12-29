//! Everything the island listens to. Each source waits on events; none of them polls.
use crate::app::{self, Activity, App, MEDIA, Media, Osd, RECORDING, Shared, update};
use gtk4::{gdk_pixbuf::{Colorspace, Pixbuf}, gio, glib, prelude::*};
use serde_json::Value;
use std::{cell::{Cell, RefCell}, collections::HashMap, io::Read, os::unix::fs::OpenOptionsExt, path::Path, rc::Rc, time::Duration};

const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

// What other programs may take up here. All far above what real use needs.
const LINE_BYTES: usize = 16 * 1024;
const TEXT_CHARS: usize = 200;
const CONNECTIONS: usize = 32;
const ACTIVITIES: usize = 32;
/// How long a new connection has to say something.
const FIRST_MESSAGE: Duration = Duration::from_secs(5);
/// Rest after each message or player read, so one program gets at most 100 a second.
const MESSAGE_GAP: Duration = Duration::from_millis(10);
const ART_BYTES: usize = 8_000_000;
const ART_PIXELS: u64 = 4096 * 4096;
const ART_LOADS: usize = 4;
/// Where Spotify, YouTube, YouTube Music and Tidal keep covers. No other host is contacted.
const ART_HOSTS: [&str; 4] = ["i.scdn.co", "i.ytimg.com", "lh3.googleusercontent.com", "resources.tidal.com"];

pub fn start(app: &Shared) {
    follow_config(app);
    follow_dictation(app);
    follow_microphone(app);
    follow_recording(app);
    let app = app.clone();
    glib::spawn_future_local(async move {
        match gio::bus_get_future(gio::BusType::Session).await {
            Ok(bus) => {
                follow_players(&app, &bus);
                follow_reminders(&app, &bus);
            }
            Err(error) => eprintln!("no session bus: {error}"),
        }
        match gio::bus_get_future(gio::BusType::System).await {
            Ok(bus) => follow_system(&app, &bus),
            Err(error) => eprintln!("no system bus: {error}"),
        }
    });
}

// ---- Helpers

async fn call(bus: &gio::DBusConnection, to: &str, path: &str, method: (&str, &str), args: Option<glib::Variant>) -> Result<glib::Variant, glib::Error> {
    bus.call_future(Some(to), path, method.0, method.1, args.as_ref(), None, gio::DBusCallFlags::NONE, 3000).await
}

async fn properties(bus: &gio::DBusConnection, to: &str, path: &str, interface: &str) -> Option<glib::VariantDict> {
    let reply = call(bus, to, path, (PROPERTIES, "GetAll"), Some((interface,).to_variant())).await.ok()?;
    Some(glib::VariantDict::new(Some(&reply.child_value(0))))
}

/// Subscribes for as long as the island runs.
fn on_signal(bus: &gio::DBusConnection, sender: Option<&str>, signal: (&str, &str), path: Option<&str>, arg0: Option<&str>, heard: impl Fn(gio::DBusSignalRef) + 'static) {
    std::mem::forget(bus.subscribe_to_signal(sender, Some(signal.0), Some(signal.1), path, arg0, gio::DBusSignalFlags::NONE, heard));
}

/// Reads a stream line by line, until it ends or sends a line longer than `LINE_BYTES`.
struct Lines {
    stream: gio::InputStream,
    pending: Vec<u8>,
}

impl Lines {
    fn new(stream: &impl IsA<gio::InputStream>) -> Self {
        Lines { stream: stream.clone().upcast(), pending: vec![] }
    }

    async fn next(&mut self) -> Option<String> {
        loop {
            if let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=end).collect();
                return Some(String::from_utf8_lossy(&line[..end]).into_owned());
            }
            if self.pending.len() > LINE_BYTES {
                eprintln!("stopped reading: a line was longer than {LINE_BYTES} bytes");
                return None;
            }
            let bytes = self.stream.read_bytes_future(4096, glib::Priority::DEFAULT).await.ok()?;
            if bytes.is_empty() {
                return None;
            }
            self.pending.extend_from_slice(&bytes);
        }
    }

    async fn next_message(&mut self) -> Option<Value> {
        loop {
            match serde_json::from_str(&self.next().await?) {
                Ok(message) => return Some(message),
                Err(error) => eprintln!("ignored a message: {error}"),
            }
            glib::timeout_future(MESSAGE_GAP).await;
        }
    }
}

async fn lines(stream: &impl IsA<gio::InputStream>, mut heard: impl FnMut(&str)) {
    let mut lines = Lines::new(stream);
    while let Some(line) = lines.next().await {
        heard(&line);
    }
}

fn short(text: &str) -> String {
    text.chars().take(TEXT_CHARS).collect()
}

/// Hears each line `command` prints, starting it again if it ends.
fn follow(command: &'static [&'static str], heard: impl Fn(&str) + 'static) {
    if glib::find_program_in_path(command[0]).is_none() {
        return;
    }
    glib::spawn_future_local(async move {
        loop {
            let args: Vec<&std::ffi::OsStr> = command.iter().map(AsRef::as_ref).collect();
            let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
            if let Ok(child) = gio::Subprocess::newv(&args, flags)
                && let Some(output) = child.stdout_pipe()
            {
                lines(&output, &heard).await;
            }
            glib::timeout_future_seconds(5).await;
        }
    });
}

async fn json(command: &[&str]) -> Option<Value> {
    let args: Vec<&std::ffi::OsStr> = command.iter().map(AsRef::as_ref).collect();
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
    let (output, _) = gio::Subprocess::newv(&args, flags).ok()?.communicate_future(None).await.ok()?;
    serde_json::from_slice(&output?).ok()
}

/// Calls `then` once a burst of calls to the returned function has gone quiet.
fn debounce(then: impl Fn() + 'static) -> impl Fn() + Clone {
    let (then, pending) = (Rc::new(then), Rc::new(RefCell::new(None::<glib::SourceId>)));
    move || {
        let (then, fired) = (then.clone(), pending.clone());
        let timer = glib::timeout_add_local_once(Duration::from_millis(250), move || {
            fired.take();
            then();
        });
        if let Some(earlier) = pending.replace(Some(timer)) {
            earlier.remove();
        }
    }
}

fn watch(path: &Path, changed: impl Fn() + 'static) {
    match gio::File::for_path(path).monitor(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
        Ok(monitor) => {
            monitor.connect_changed(move |_, _, _, _| changed());
            std::mem::forget(monitor);
        }
        Err(error) => eprintln!("cannot watch {}: {error}", path.display()),
    }
}

// ---- Omarchy's theme, font size and clock format; Hyprland's animations

fn follow_config(app: &Shared) {
    let shared = app.clone();
    let reload = debounce(move || {
        let config = crate::config::Config::load();
        let rescaled = config.scale != shared.borrow().config.scale;
        shared.borrow_mut().config = config;
        if rescaled {
            crate::build_views(&shared);
        }
        app::tick(&shared);
    });
    for path in [crate::config::state_dir(), crate::config::config_dir()] {
        watch(&path, reload.clone());
    }
    let Ok(session) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") else { return };
    let socket = glib::user_runtime_dir().join("hypr").join(session).join(".socket2.sock");
    glib::spawn_future_local(async move {
        let address = gio::UnixSocketAddress::new(&socket);
        let Ok(connection) = gio::SocketClient::new().connect_future(&address).await else { return };
        lines(&connection.input_stream(), |event| {
            if event.starts_with("configreloaded") {
                reload();
            }
        })
        .await;
    });
}

// ---- Dictation, the microphone, and screen recording

fn follow_dictation(app: &Shared) {
    let app = app.clone();
    follow(&["voxtype", "status", "--follow", "--format", "json"], move |line| {
        let state = serde_json::from_str::<Value>(line).unwrap_or_default();
        let (title, icon) = match state["alt"].as_str() {
            Some("recording" | "streaming") => ("Listening", "󰍬"),
            Some("transcribing") => ("Transcribing", "󰔟"),
            _ => return update(&app, |app| app.clear("dictation")),
        };
        update(&app, |app| {
            let since = app.activities.iter().find(|a| a.id == "dictation").and_then(|a| a.since);
            app.put(Activity {
                id: "dictation".into(),
                icon: icon.into(),
                title: title.into(),
                text: "Dictation".into(),
                since: since.or(Some(glib::real_time() / 1_000_000)),
                action: (title == "Listening").then(|| ("Stop".into(), strings(&["omarchy-dictation", "stop"]))),
                ..Default::default()
            })
        });
        app::tick(&app);
    });
}

fn follow_microphone(app: &Shared) {
    let app = app.clone();
    let check = debounce(move || {
        let app = app.clone();
        glib::spawn_future_local(async move {
            let streams = json(&["pactl", "-f", "json", "list", "source-outputs"]).await;
            let sources = json(&["pactl", "-f", "json", "list", "short", "sources"]).await;
            let heard = microphone_in_use(&streams.unwrap_or_default(), &sources.unwrap_or_default());
            if heard != app.borrow().microphone {
                update(&app, |app| app.microphone = heard);
            }
        });
    });
    check();
    follow(&["pactl", "subscribe"], move |line| {
        if line.contains("source-output") {
            check();
        }
    });
}

/// Whether any stream records from something other than a monitor of the speakers.
fn microphone_in_use(streams: &Value, sources: &Value) -> bool {
    let microphones: Vec<&Value> = sources
        .as_array()
        .into_iter()
        .flatten()
        .filter(|source| source["name"].as_str().is_some_and(|name| !name.ends_with(".monitor")))
        .map(|source| &source["index"])
        .collect();
    let mut streams = streams.as_array().into_iter().flatten();
    streams.any(|stream| stream["corked"] != true && microphones.contains(&&stream["source"]))
}

fn follow_recording(app: &Shared) {
    let pid_file = glib::user_runtime_dir().join("omarchy-screenrecord-pid");
    let (app, path) = (app.clone(), pid_file.clone());
    let check = debounce(move || {
        let pid = std::fs::read_to_string(&path).ok().and_then(|pid| pid.trim().parse().ok());
        let recorder = pid.filter(|pid| app::running(*pid));
        app.borrow_mut().recorder = recorder;
        if recorder.is_none() {
            return update(&app, |app| app.clear(RECORDING));
        }
        let started = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let started = started.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map(|at| at.as_secs() as i64);
        update(&app, |app| {
            app.put(Activity {
                id: RECORDING.into(),
                icon: "󰑊".into(),
                title: "Screen recording".into(),
                since: started,
                urgent: true,
                action: Some(("Stop".into(), strings(&["omarchy-capture-screenrecording", "--stop-recording"]))),
                ..Default::default()
            })
        });
        app::tick(&app);
    });
    check();
    watch(&pid_file, check);
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

// ---- Reminders, which Omarchy keeps as systemd timers

fn follow_reminders(app: &Shared, bus: &gio::DBusConnection) {
    const SYSTEMD: &str = "org.freedesktop.systemd1";
    const MANAGER: &str = "org.freedesktop.systemd1.Manager";
    // What `omarchy-reminder clear` does, for one reminder.
    const CANCEL: &str = r#"systemctl --user stop "$1.timer"
        rm -f "$XDG_RUNTIME_DIR/omarchy-reminders/$1.message"
        omarchy-shell -q omarchy.indicators refresh"#;
    let app = app.clone();
    let check = debounce(move || {
        let app = app.clone();
        glib::spawn_future_local(async move {
            let list = json(&["omarchy-reminder", "show", "--json"]).await.unwrap_or_default();
            let reminders = list["reminders"].as_array().cloned().unwrap_or_default();
            let next = reminders.iter().min_by_key(|r| r["at"].as_i64());
            update(&app, |app| match next {
                None => app.clear("reminder"),
                Some(next) => app.put(Activity {
                    id: "reminder".into(),
                    icon: "󰢌".into(),
                    title: next["label"].as_str().unwrap_or("Reminder").into(),
                    text: if reminders.len() > 1 { format!("+{} more", reminders.len() - 1) } else { String::new() },
                    until: next["at"].as_i64(),
                    action: next["unit"].as_str().map(|unit| ("Cancel".into(), strings(&["bash", "-c", CANCEL, "cancel", unit]))),
                    ..Default::default()
                }),
            });
            app::tick(&app);
        });
    });
    check();
    for signal in ["UnitNew", "UnitRemoved"] {
        let check = check.clone();
        on_signal(bus, Some(SYSTEMD), (MANAGER, signal), None, None, move |signal| {
            let unit = signal.parameters.child_value(0);
            if unit.str().is_some_and(|unit| unit.starts_with("omarchy-reminder-")) {
                check();
            }
        });
    }
    let bus = bus.clone();
    glib::spawn_future_local(async move {
        // systemd only sends unit signals once someone has asked for them.
        if let Err(error) = call(&bus, SYSTEMD, "/org/freedesktop/systemd1", (MANAGER, "Subscribe"), None).await {
            eprintln!("reminders will not update: {error}");
        }
    });
}

// ---- Bluetooth devices, and waking from sleep

fn follow_system(app: &Shared, bus: &gio::DBusConnection) {
    const DEVICE: &str = "org.bluez.Device1";
    let (shared, system) = (app.clone(), bus.clone());
    on_signal(bus, Some("org.bluez"), (PROPERTIES, "PropertiesChanged"), None, Some(DEVICE), move |signal| {
        let changed = glib::VariantDict::new(Some(&signal.parameters.child_value(1)));
        let Ok(Some(connected)) = changed.lookup::<bool>("Connected") else { return };
        let (app, bus, path) = (shared.clone(), system.clone(), signal.object_path.to_string());
        glib::spawn_future_local(async move {
            if connected {
                // The battery is known a moment after the connection.
                glib::timeout_future(Duration::from_millis(1200)).await;
            }
            let Some(device) = properties(&bus, "org.bluez", &path, DEVICE).await else { return };
            let name = text(&device, "Alias");
            let battery = match connected {
                true => properties(&bus, "org.bluez", &path, "org.bluez.Battery1").await,
                false => None,
            };
            let battery = battery.and_then(|b| b.lookup::<u8>("Percentage").ok()?);
            let icon = match (connected, text(&device, "Icon").starts_with("audio")) {
                (false, _) => "󰂲",
                (_, true) => "󰋋",
                _ => "󰂱",
            };
            let message = battery.map_or(name.clone(), |battery| format!("{name}  {battery}%"));
            app::show_osd(&app, Osd { icon: icon.into(), message, progress: None }, 2500);
        });
    });
    let app = app.clone();
    on_signal(bus, Some("org.freedesktop.login1"), ("org.freedesktop.login1.Manager", "PrepareForSleep"), None, None, move |signal| {
        if signal.parameters.child_value(0).get::<bool>() == Some(false) {
            app::tick(&app);
        }
    });
}

// ---- Media players, over MPRIS

/// Whether a player is being read, and whether it changed meanwhile.
#[derive(Default)]
struct Reading {
    busy: bool,
    again: bool,
}

thread_local! {
    static PLAYERS: RefCell<HashMap<String, Media>> = RefCell::default();
    /// The connections that own a player's name. Signals from any other are ignored.
    static OWNERS: RefCell<HashMap<String, Reading>> = RefCell::default();
}

fn follow_players(app: &Shared, bus: &gio::DBusConnection) {
    for signal in [(PROPERTIES, "PropertiesChanged"), (PLAYER, "Seeked")] {
        let (app, session) = (app.clone(), bus.clone());
        on_signal(bus, None, signal, Some(PLAYER_PATH), None, move |signal| {
            read_player(&app, &session, signal.sender_name.to_string());
        });
    }
    let (shared, session) = (app.clone(), bus.clone());
    on_signal(bus, Some("org.freedesktop.DBus"), ("org.freedesktop.DBus", "NameOwnerChanged"), None, None, move |signal| {
        let Some((name, old, new)) = signal.parameters.get::<(String, String, String)>() else { return };
        if !is_player(&name) {
            return;
        }
        if !old.is_empty() {
            OWNERS.with_borrow_mut(|owners| owners.remove(&old));
            PLAYERS.with_borrow_mut(|players| players.remove(&old));
            choose_player(&shared);
        }
        if !new.is_empty() {
            OWNERS.with_borrow_mut(|owners| _ = owners.entry(new.clone()).or_default());
            read_player(&shared, &session, new);
        }
    });
    let (app, bus) = (app.clone(), bus.clone());
    glib::spawn_future_local(async move {
        const DBUS: &str = "org.freedesktop.DBus";
        let Ok(names) = call(&bus, DBUS, "/org/freedesktop/DBus", (DBUS, "ListNames"), None).await else { return };
        for name in names.child_value(0).get::<Vec<String>>().unwrap_or_default() {
            if is_player(&name)
                && let Ok(owner) = call(&bus, DBUS, "/org/freedesktop/DBus", (DBUS, "GetNameOwner"), Some((&name,).to_variant())).await
                && let Some((owner,)) = owner.get::<(String,)>()
            {
                OWNERS.with_borrow_mut(|owners| _ = owners.entry(owner.clone()).or_default());
                read_player(&app, &bus, owner);
            }
        }
    });
}

/// playerctld repeats another player, which would show it twice.
fn is_player(name: &str) -> bool {
    name.starts_with("org.mpris.MediaPlayer2.") && !name.ends_with(".playerctld")
}

fn text(from: &glib::VariantDict, key: &str) -> String {
    from.lookup_value(key, None).and_then(|v| v.get::<String>()).unwrap_or_default()
}

/// Players disagree on the integer types the specification gives.
fn number(from: &glib::VariantDict, key: &str) -> Option<i64> {
    let value = from.lookup_value(key, None)?;
    value.get::<i64>().or_else(|| value.get::<u64>().map(|n| n as i64)).or_else(|| value.get::<f64>().map(|n| n as i64))
}

/// Reads a player once at a time, and once more if it changed meanwhile.
fn read_player(app: &Shared, bus: &gio::DBusConnection, sender: String) {
    let start = OWNERS.with_borrow_mut(|owners| {
        let Some(reading) = owners.get_mut(&sender) else { return false };
        reading.again = reading.busy;
        !std::mem::replace(&mut reading.busy, true)
    });
    if !start {
        return;
    }
    let (app, bus) = (app.clone(), bus.clone());
    glib::spawn_future_local(async move {
        loop {
            read_player_now(&app, &bus, &sender).await;
            glib::timeout_future(MESSAGE_GAP).await;
            let again = OWNERS.with_borrow_mut(|owners| {
                let Some(reading) = owners.get_mut(&sender) else { return false };
                reading.busy = std::mem::take(&mut reading.again);
                reading.busy
            });
            if !again {
                return;
            }
        }
    });
}

async fn read_player_now(app: &Shared, bus: &gio::DBusConnection, sender: &str) {
    let Some(player) = properties(bus, sender, PLAYER_PATH, PLAYER).await else { return };
    if !OWNERS.with_borrow(|owners| owners.contains_key(sender)) {
        return; // It left while being read.
    }
    let metadata = glib::VariantDict::new(player.lookup_value("Metadata", None).as_ref());
    let flag = |key| player.lookup::<bool>(key).ok().flatten().unwrap_or(false);
    let status = text(&player, "PlaybackStatus");
    if status != "Playing" && status != "Paused" {
        PLAYERS.with_borrow_mut(|players| players.remove(sender));
        return choose_player(app);
    }
    let artists = metadata.lookup_value("xesam:artist", None).and_then(|v| v.get::<Vec<String>>());
    let mut media = Media {
        bus: sender.into(),
        playing: status == "Playing",
        title: short(&text(&metadata, "xesam:title")),
        artist: short(&artists.unwrap_or_default().join(", ")),
        track: metadata.lookup_value("mpris:trackid", None).and_then(|v| v.get()),
        length: number(&metadata, "mpris:length").unwrap_or(0),
        position: number(&player, "Position").unwrap_or(0),
        read_at: glib::monotonic_time(),
        rate: player.lookup::<f64>("Rate").ok().flatten().unwrap_or(1.0),
        can_next: flag("CanGoNext"),
        can_previous: flag("CanGoPrevious"),
        can_seek: flag("CanSeek"),
        art_url: text(&metadata, "mpris:artUrl"),
        art: None,
    };
    let art_url = media.art_url.clone();
    let fresh = PLAYERS.with_borrow_mut(|players| {
        let known = players.get_mut(sender).filter(|known| known.art_url == art_url);
        // Once per cover: a player may announce the same one many times a second.
        let fresh = known.is_none() && !art_url.is_empty();
        media.art = known.and_then(|known| known.art.take());
        players.insert(sender.into(), media);
        fresh
    });
    choose_player(app);
    if fresh {
        // On its own, so a slow cover does not hold up play and pause.
        let (app, sender) = (app.clone(), sender.to_string());
        glib::spawn_future_local(async move {
            let Some(art) = load_art(&art_url).await else { return };
            PLAYERS.with_borrow_mut(|players| {
                if let Some(player) = players.get_mut(&sender).filter(|player| player.art_url == art_url) {
                    player.art = Some(art);
                }
            });
            choose_player(&app);
        });
    }
}

async fn load_art(url: &str) -> Option<Pixbuf> {
    thread_local!(static LOADING: Cell<usize> = const { Cell::new(0) });
    if LOADING.get() >= ART_LOADS {
        return None;
    }
    LOADING.set(LOADING.get() + 1);
    let art = if url.starts_with("file://") {
        let url = url.to_string();
        in_background(move || decode_art(&read_art(&glib::filename_from_uri(&url).ok()?.0)?)).await
    } else if art_host_allowed(url)
        && let Some(image) = download(url).await
    {
        in_background(move || decode_art(&image)).await
    } else {
        None
    };
    LOADING.set(LOADING.get() - 1);
    art
}

/// Keeps slow disks and big pictures from holding the island up. Only the pixels can change threads.
async fn in_background(load: impl FnOnce() -> Option<Pixbuf> + Send + 'static) -> Option<Pixbuf> {
    let load = move || load().map(|art| (art.read_pixel_bytes(), art.has_alpha(), art.width(), art.height(), art.rowstride()));
    let (pixels, alpha, width, height, rowstride) = gio::spawn_blocking(load).await.ok()??;
    Some(Pixbuf::from_bytes(&pixels, Colorspace::Rgb, alpha, 8, width, height, rowstride))
}

fn art_host_allowed(url: &str) -> bool {
    url.strip_prefix("https://").and_then(|rest| rest.split_once('/')).is_some_and(|(host, _)| ART_HOSTS.contains(&host))
}

/// Follows no redirects, which could lead away from the allowed hosts.
async fn download(url: &str) -> Option<glib::Bytes> {
    let limit = ART_BYTES.to_string();
    let command = ["curl", "-sf", "--globoff", "--proto", "=https", "--max-time", "10", "--max-filesize", &limit, url];
    let args: Vec<&std::ffi::OsStr> = command.iter().map(AsRef::as_ref).collect();
    let curl = gio::Subprocess::newv(&args, gio::SubprocessFlags::STDOUT_PIPE).ok()?;
    let (image, _) = curl.communicate_future(None).await.ok()?;
    image.filter(|_| curl.is_successful())
}

/// Reads regular files only: a pipe or a device might never end. Opens without waiting and
/// asks the open file what it is, since the path could lead elsewhere a moment later.
fn read_art(path: &Path) -> Option<Vec<u8>> {
    const O_NONBLOCK: i32 = 0o4000;
    let file = std::fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut image = vec![];
    file.take(ART_BYTES as u64 + 1).read_to_end(&mut image).ok()?;
    (image.len() <= ART_BYTES).then_some(image)
}

/// Decodes only a picture whose own header says it is a reasonable size.
fn decode_art(image: &[u8]) -> Option<Pixbuf> {
    const SIZE: i32 = 224;
    let (width, height) = picture_size(image)?;
    if width * height > ART_PIXELS {
        return None;
    }
    let image = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(image));
    Pixbuf::from_stream_at_scale(&image, SIZE, SIZE, true, gio::Cancellable::NONE).ok()
}

/// The width and height a PNG, JPEG or WebP header gives. GdkPixbuf only tells once it has decoded everything.
fn picture_size(image: &[u8]) -> Option<(u64, u64)> {
    let number = |at: usize, bytes: usize| Some(image.get(at..at + bytes)?.iter().fold(0, |sum, byte| sum << 8 | *byte as u64));
    let little = |at: usize, bytes: usize| Some(image.get(at..at + bytes)?.iter().rev().fold(0, |sum, byte| sum << 8 | *byte as u64));
    if image.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((number(16, 4)?, number(20, 4)?));
    }
    if image.starts_with(b"RIFF") && image.get(8..12)? == b"WEBP" {
        return match image.get(12..16)? {
            b"VP8 " => Some((little(26, 2)? & 0x3fff, little(28, 2)? & 0x3fff)),
            b"VP8L" => little(21, 4).map(|bits| ((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1)),
            b"VP8X" => Some((little(24, 3)? + 1, little(27, 3)? + 1)),
            _ => None,
        };
    }
    if !image.starts_with(b"\xff\xd8") {
        return None;
    }
    // A JPEG is a row of segments, each with its length. The frame's has the size.
    let mut at = 2;
    loop {
        match number(at, 2)? {
            0xffff => at += 1,
            0xffc0..=0xffc3 | 0xffc5..=0xffc7 | 0xffc9..=0xffcb | 0xffcd..=0xffcf => {
                return Some((number(at + 7, 2)?, number(at + 5, 2)?));
            }
            0xffc4..=0xfffe => at += 2 + number(at + 2, 2)? as usize,
            _ => return None,
        }
    }
}

/// Shows the player that is playing, or the current one while it is only paused.
fn choose_player(app: &Shared) {
    let current = app.borrow().media.as_ref().map(|m| m.bus.clone()).unwrap_or_default();
    let was_playing = app.borrow().playing();
    let chosen = PLAYERS.with_borrow(|players| {
        let best = players.values().filter(|p| p.playing || p.bus == current).max_by_key(|p| (p.playing, p.bus == current))?;
        Some(Media {
            bus: best.bus.clone(),
            title: best.title.clone(),
            artist: best.artist.clone(),
            track: best.track.clone(),
            art_url: best.art_url.clone(),
            art: best.art.clone(),
            ..*best
        })
    });
    update(app, |app| match chosen {
        Some(media) => {
            if media.playing && !app.activities.iter().any(|a| a.id == MEDIA) {
                app.put(Activity { id: MEDIA.into(), icon: "󰝚".into(), ..Default::default() });
            }
            app.media = Some(media);
        }
        None => {
            app.media = None;
            app.clear(MEDIA);
        }
    });
    if was_playing && !app.borrow().playing() {
        leave_when_paused(app);
    }
}

/// A paused player gives the island up after a while, unless its card is open.
fn leave_when_paused(app: &Shared) {
    thread_local!(static LEAVING: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) });
    if let Some(earlier) = LEAVING.take() {
        earlier.remove();
    }
    let app = app.clone();
    let timer = glib::timeout_add_local_once(Duration::from_secs(20), move || {
        LEAVING.set(None);
        if app.borrow().playing() || !app.borrow().activities.iter().any(|a| a.id == MEDIA) {
            return;
        }
        if app.borrow().views.iter().any(|view| view.expanded.get()) {
            return leave_when_paused(&app);
        }
        update(&app, |app| app.clear(MEDIA));
    });
    LEAVING.set(Some(timer));
}

fn with_player(app: &Shared, then: impl AsyncFnOnce(gio::DBusConnection, String) + 'static) {
    let Some(player) = app.borrow().media.as_ref().map(|m| m.bus.clone()) else { return };
    glib::spawn_future_local(async move {
        if let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await {
            then(bus, player).await;
        }
    });
}

pub fn control(app: &Shared, method: &'static str) {
    with_player(app, async move |bus, player| {
        let _ = call(&bus, &player, PLAYER_PATH, (PLAYER, method), None).await;
    });
}

pub fn raise(app: &Shared) {
    with_player(app, async |bus, player| {
        let _ = call(&bus, &player, PLAYER_PATH, ("org.mpris.MediaPlayer2", "Raise"), None).await;
    });
}

pub fn seek(app: &Shared, fraction: f64) {
    let target = |app: &App| {
        let media = app.media.as_ref()?;
        Some((media.track.clone()?, (media.length as f64 * fraction.clamp(0.0, 1.0)) as i64))
    };
    let Some(target) = target(&app.borrow()) else { return };
    let shared = app.clone();
    with_player(app, async move |bus, player| {
        let _ = call(&bus, &player, PLAYER_PATH, (PLAYER, "SetPosition"), Some(target.to_variant())).await;
        read_player(&shared, &bus, player);
    });
}

/// Reads the position again: players only announce it when it jumps.
pub fn reread(app: &Shared) {
    let shared = app.clone();
    with_player(app, async move |bus, player| read_player(&shared, &bus, player));
}

// ---- The socket: the bar plugin, the command line, and any app with something to show

struct Client {
    connection: gio::SocketConnection,
    spoke: Rc<Cell<bool>>,
    reading: glib::JoinHandle<()>,
}

/// Drops the oldest connection of the least use: a silent one, then one that is not a bar, then
/// a bar, which connects again by itself.
fn make_way(app: &Shared, open: &mut Vec<Client>) {
    let bars = &mut app.borrow_mut().bars;
    let least = (0..open.len()).min_by_key(|at| (bars.contains(&open[*at].connection), open[*at].spoke.get()));
    if let Some(least) = least {
        let client = open.remove(least);
        client.reading.abort();
        bars.retain(|bar| bar != &client.connection);
    }
}

pub fn serve(app: &Shared, path: &Path) -> Result<(), glib::Error> {
    let listener = gio::SocketListener::new();
    let address = gio::UnixSocketAddress::new(path);
    listener.add_address(&address, gio::SocketType::Stream, gio::SocketProtocol::Default, glib::Object::NONE)?;
    let app = app.clone();
    let open = Rc::new(RefCell::new(Vec::<Client>::new()));
    glib::spawn_future_local(async move {
        while let Ok((connection, _)) = listener.accept_future().await {
            if open.borrow().len() >= CONNECTIONS {
                make_way(&app, &mut open.borrow_mut());
            }
            let spoke = Rc::new(Cell::new(false));
            let (app, from, others, speaks) = (app.clone(), connection.clone(), open.clone(), spoke.clone());
            // Everything a connection costs lives in this task, and goes when it ends or is aborted.
            let reading = glib::spawn_future_local(async move {
                let mut lines = Lines::new(&from.input_stream());
                let mut message = glib::future_with_timeout(FIRST_MESSAGE, lines.next_message()).await.ok().flatten();
                while let Some(heard) = message {
                    speaks.set(true);
                    receive(&app, &from, &heard);
                    glib::timeout_future(MESSAGE_GAP).await;
                    message = lines.next_message().await;
                }
                app.borrow_mut().bars.retain(|bar| bar != &from);
                others.borrow_mut().retain(|other| other.connection != from);
            });
            open.borrow_mut().push(Client { connection, spoke, reading });
        }
    });
    Ok(())
}

fn receive(app: &Shared, from: &gio::SocketConnection, message: &Value) {
    let string = |key: &str| short(message[key].as_str().unwrap_or_default());
    match message["do"].as_str() {
        Some("bar") => {
            if !app.borrow().bars.contains(from) {
                app.borrow_mut().bars.push(from.clone());
            }
            app::tell_bars(app);
            app.borrow().views.iter().for_each(|view| view.raise());
            app::refresh(app);
        }
        Some("osd") => {
            let osd = Osd { icon: string("icon"), message: string("message"), progress: message["progress"].as_f64() };
            app::show_osd(app, osd, message["duration"].as_u64().unwrap_or(1200));
        }
        Some("hide-osd") => app::hide_osd(app),
        Some("push") => {
            let command: Vec<String> = serde_json::from_value(message["command"].clone()).unwrap_or_default();
            // `media` is the player's own, and is drawn from it.
            let id = string("id");
            if id.is_empty() || id == MEDIA {
                return eprintln!("ignored an activity called {id:?}");
            }
            let full = |app: &App| app.activities.len() >= ACTIVITIES && !app.activities.iter().any(|a| a.id == id);
            if full(&app.borrow()) {
                return eprintln!("ignored activity {id:?}: {ACTIVITIES} are showing");
            }
            update(app, |app| {
                app.put(Activity {
                    id,
                    icon: string("icon"),
                    title: string("title"),
                    text: string("text"),
                    progress: message["progress"].as_f64().map(|p| p.clamp(0.0, 1.0)),
                    urgent: message["urgent"] == true,
                    action: (!command.is_empty()).then(|| (string("action"), command)),
                    ..Default::default()
                })
            });
        }
        Some("clear") => update(app, |app| app.clear(&string("id"))),
        Some("toggle") => {
            let views = app.borrow().views.clone();
            views.iter().for_each(|view| view.toggle(app));
        }
        _ => eprintln!("ignored a message that asks for nothing known"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_live_stream_from_a_real_source_is_the_microphone() {
        let sources = json!([{"index": 1, "name": "out.monitor"}, {"index": 2, "name": "usb-mic"}]);
        let stream = |source, corked| json!([{"source": source, "corked": corked}]);
        assert!(microphone_in_use(&stream(2, false), &sources));
        assert!(!microphone_in_use(&stream(2, true), &sources));
        assert!(!microphone_in_use(&stream(1, false), &sources));
        assert!(!microphone_in_use(&Value::Null, &sources));
    }

    #[test]
    fn playerctld_is_not_a_player_of_its_own() {
        assert!(is_player("org.mpris.MediaPlayer2.spotify"));
        assert!(!is_player("org.mpris.MediaPlayer2.playerctld"));
        assert!(!is_player("org.example"));
    }

    #[test]
    fn an_endless_line_ends_the_reading() {
        let hear = |input: Vec<u8>| {
            let mut heard = vec![];
            let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(input));
            let context = glib::MainContext::new();
            context.with_thread_default(|| context.block_on(lines(&stream, |line| heard.push(line.len())))).unwrap();
            heard
        };
        assert_eq!(hear(b"one\n\nthree\n".to_vec()), [3, 0, 5]);
        let endless = [b"ok\n".to_vec(), vec![b'x'; 10 * LINE_BYTES], b"\nnever\n".to_vec()].concat();
        assert_eq!(hear(endless), [2]);
    }

    #[test]
    fn covers_come_only_from_the_known_hosts() {
        assert!(art_host_allowed("https://i.scdn.co/image/ab67"));
        for url in [
            "http://i.scdn.co/image/ab67",
            "https://i.scdn.co",
            "https://i.scdn.co.example.com/a",
            "https://i.scdn.co@example.com/a",
            "https://i.scdn.co:8080/a",
            "https://example.com/i.scdn.co/",
            "https://127.0.0.1/a",
        ] {
            assert!(!art_host_allowed(url), "{url}");
        }
    }

    #[test]
    fn only_reasonable_pictures_become_covers() {
        let folder = std::env::temp_dir().join(format!("omarchy-island-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let picture = folder.join("cover.png");
        Pixbuf::new(Colorspace::Rgb, false, 8, 600, 300).unwrap().savev(&picture, "png", &[]).unwrap();
        let cover = decode_art(&read_art(&picture).unwrap()).unwrap();
        assert_eq!((cover.width(), cover.height()), (224, 112));

        // A small file that decodes to more than ART_PIXELS.
        Pixbuf::new(Colorspace::Rgb, false, 8, 17_000, 1_000).unwrap().savev(&picture, "png", &[]).unwrap();
        assert!(decode_art(&read_art(&picture).unwrap()).is_none());
        for (kind, header) in [
            ("jpeg", &b"\xff\xd8\xff\xe0\0\x04ab\xff\xc2\0\x11\x08\x01\x2c\x02\x58"[..]),
            ("webp", b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9d\x01\x2a\x58\x02\x2c\x01"),
            ("webp lossless", b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f\x57\xc2\x4a\0"),
            ("webp extended", b"RIFF\0\0\0\0WEBPVP8X\0\0\0\0\0\0\0\0\x57\x02\0\x2b\x01\0"),
        ] {
            assert_eq!(picture_size(header), Some((600, 300)), "{kind}");
            assert_eq!(picture_size(&header[..header.len() - 2]), None, "{kind}, cut short");
        }
        assert!(decode_art(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_none());
        assert!(decode_art(b"").is_none());

        std::fs::File::create(&picture).unwrap().set_len(ART_BYTES as u64 + 1).unwrap();
        assert!(read_art(&picture).is_none());
        assert!(read_art(Path::new("/dev/zero")).is_none());
        let pipe = folder.join("pipe");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        assert!(read_art(&pipe).is_none());
        assert!(read_art(&folder).is_none());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
