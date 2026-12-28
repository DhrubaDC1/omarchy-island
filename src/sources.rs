//! Everything the island listens to. Each source waits on events; none of them polls.
use crate::app::{self, Activity, App, MEDIA, Media, Osd, RECORDING, Shared, update};
use gtk4::{gdk_pixbuf::Pixbuf, gio, glib, prelude::*};
use serde_json::Value;
use std::{cell::RefCell, collections::HashMap, path::{Path, PathBuf}, rc::Rc, time::Duration};

const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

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

async fn lines(stream: &impl IsA<gio::InputStream>, mut heard: impl FnMut(&str)) {
    let reader = gio::DataInputStream::new(stream);
    while let Ok(Some(line)) = reader.read_line_utf8_future(glib::Priority::DEFAULT).await {
        heard(&line);
    }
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

thread_local!(static PLAYERS: RefCell<HashMap<String, Media>> = RefCell::default());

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
            PLAYERS.with_borrow_mut(|players| players.remove(&old));
            choose_player(&shared);
        }
        if !new.is_empty() {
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

fn read_player(app: &Shared, bus: &gio::DBusConnection, sender: String) {
    let (app, bus) = (app.clone(), bus.clone());
    glib::spawn_future_local(async move {
        let Some(player) = properties(&bus, &sender, PLAYER_PATH, PLAYER).await else { return };
        let metadata = glib::VariantDict::new(player.lookup_value("Metadata", None).as_ref());
        let flag = |key| player.lookup::<bool>(key).ok().flatten().unwrap_or(false);
        let status = text(&player, "PlaybackStatus");
        if status != "Playing" && status != "Paused" {
            PLAYERS.with_borrow_mut(|players| players.remove(&sender));
            return choose_player(&app);
        }
        let artists = metadata.lookup_value("xesam:artist", None).and_then(|v| v.get::<Vec<String>>());
        let mut media = Media {
            bus: sender.clone(),
            playing: status == "Playing",
            title: text(&metadata, "xesam:title"),
            artist: artists.unwrap_or_default().join(", "),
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
            let known = players.get_mut(&sender).filter(|known| known.art_url == art_url);
            media.art = known.and_then(|known| known.art.take());
            let fresh = media.art.is_none() && !art_url.is_empty();
            players.insert(sender.clone(), media);
            fresh
        });
        choose_player(&app);
        if fresh && let Some(art) = load_art(&art_url).await {
            PLAYERS.with_borrow_mut(|players| {
                if let Some(player) = players.get_mut(&sender).filter(|player| player.art_url == art_url) {
                    player.art = Some(art);
                }
            });
            choose_player(&app);
        }
    });
}

async fn load_art(url: &str) -> Option<Pixbuf> {
    const SIZE: i32 = 224;
    if url.starts_with("file://") {
        let (path, _): (PathBuf, _) = glib::filename_from_uri(url).ok()?;
        return Pixbuf::from_file_at_scale(path, SIZE, SIZE, true).ok();
    }
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return None;
    }
    let command = ["curl", "-sfL", "--proto", "=http,https", "--max-time", "10", "--max-filesize", "8000000", url];
    let args: Vec<&std::ffi::OsStr> = command.iter().map(AsRef::as_ref).collect();
    let curl = gio::Subprocess::newv(&args, gio::SubprocessFlags::STDOUT_PIPE).ok()?;
    let (image, _) = curl.communicate_future(None).await.ok()?;
    let image = gio::MemoryInputStream::from_bytes(&image?);
    Pixbuf::from_stream_at_scale(&image, SIZE, SIZE, true, gio::Cancellable::NONE).ok()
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
    let app = app.clone();
    glib::timeout_add_local_once(Duration::from_secs(20), move || {
        if app.borrow().playing() || !app.borrow().activities.iter().any(|a| a.id == MEDIA) {
            return;
        }
        if app.borrow().views.iter().any(|view| view.expanded.get()) {
            return leave_when_paused(&app);
        }
        update(&app, |app| app.clear(MEDIA));
    });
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

pub fn serve(app: &Shared, path: &Path) -> Result<(), glib::Error> {
    let listener = gio::SocketListener::new();
    let address = gio::UnixSocketAddress::new(path);
    listener.add_address(&address, gio::SocketType::Stream, gio::SocketProtocol::Default, glib::Object::NONE)?;
    let app = app.clone();
    glib::spawn_future_local(async move {
        while let Ok((connection, _)) = listener.accept_future().await {
            let app = app.clone();
            glib::spawn_future_local(async move {
                lines(&connection.input_stream(), |line| match serde_json::from_str(line) {
                    Ok(message) => receive(&app, &connection, &message),
                    Err(error) => eprintln!("ignored a message: {error}"),
                })
                .await;
                app.borrow_mut().bars.retain(|bar| bar != &connection);
            });
        }
    });
    Ok(())
}

fn receive(app: &Shared, from: &gio::SocketConnection, message: &Value) {
    let string = |key: &str| message[key].as_str().unwrap_or_default().to_string();
    match message["do"].as_str() {
        Some("bar") => {
            app.borrow_mut().bars.push(from.clone());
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
        _ => eprintln!("ignored {message}"),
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
}
