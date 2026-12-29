//! The island's state. Sources change it through `update`, which then moves every window to match.
use crate::{config::Config, meter::Meter, view::View};
use gtk4::{gdk_pixbuf::Pixbuf, gio, glib, prelude::*};
use std::{cell::RefCell, rc::Rc, time::Duration};

pub const MEDIA: &str = "media";
pub const RECORDING: &str = "recording";

pub type Shared = Rc<RefCell<App>>;

/// A brief message that takes the whole pill: volume, brightness, a device connecting.
#[derive(Clone)]
pub struct Osd {
    pub icon: String,
    pub message: String,
    pub progress: Option<f64>,
}

/// Something ongoing. The newest one gets the pill, the next one the bubble beside it.
#[derive(Clone, Default)]
pub struct Activity {
    pub id: String,
    pub icon: String,
    pub title: String,
    pub text: String,
    pub progress: Option<f64>,
    /// Unix seconds it started, shown as time elapsed.
    pub since: Option<i64>,
    /// Unix seconds it ends, shown as time left.
    pub until: Option<i64>,
    pub urgent: bool,
    /// A button's label and the command it runs.
    pub action: Option<(String, Vec<String>)>,
}

impl Activity {
    pub fn status(&self) -> String {
        let now = glib::real_time() / 1_000_000;
        match (self.since, self.until, self.progress) {
            (Some(since), ..) => duration(now - since),
            (_, Some(until), _) => duration(until - now),
            (.., Some(progress)) => format!("{:.0}%", progress * 100.0),
            _ => String::new(),
        }
    }
}

#[derive(Default)]
pub struct Media {
    pub bus: String,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    pub track: Option<glib::variant::ObjectPath>,
    pub length: i64,
    pub position: i64,
    /// Monotonic microseconds at which `position` was read.
    pub read_at: i64,
    pub rate: f64,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    pub art_url: String,
    pub art: Option<Pixbuf>,
}

impl Media {
    pub fn position(&self) -> i64 {
        let elapsed = if self.playing { glib::monotonic_time() - self.read_at } else { 0 };
        let position = self.position + (elapsed as f64 * self.rate) as i64;
        if self.length > 0 { position.clamp(0, self.length) } else { position.max(0) }
    }
}

pub struct App {
    pub config: Config,
    pub clock: String,
    pub osd: Option<Osd>,
    osd_timer: Option<glib::SourceId>,
    /// Newest first.
    pub activities: Vec<Activity>,
    pub media: Option<Media>,
    pub microphone: bool,
    /// The process that is recording the screen.
    pub recorder: Option<u32>,
    pub meter: Option<Meter>,
    pub views: Vec<Rc<View>>,
    /// Connections from the bar plugin, told how much room to leave.
    pub bars: Vec<gio::SocketConnection>,
    room: (i32, i32),
}

impl App {
    pub fn new() -> Self {
        let config = Config::load();
        App {
            clock: config.clock_text(),
            config,
            osd: None,
            osd_timer: None,
            activities: vec![],
            media: None,
            microphone: false,
            recorder: None,
            meter: None,
            views: vec![],
            bars: vec![],
            room: (0, 0),
        }
    }

    pub fn put(&mut self, activity: Activity) {
        match self.activities.iter_mut().find(|a| a.id == activity.id) {
            Some(existing) => *existing = activity,
            None => self.activities.insert(0, activity),
        }
    }

    pub fn clear(&mut self, id: &str) {
        self.activities.retain(|a| a.id != id);
    }

    pub fn playing(&self) -> bool {
        self.media.as_ref().is_some_and(|m| m.playing)
    }
}

pub fn update(app: &Shared, change: impl FnOnce(&mut App)) {
    change(&mut app.borrow_mut());
    refresh(app);
}

pub fn refresh(app: &Shared) {
    let listen = {
        let app = app.borrow();
        app.playing() && !app.config.reduce_motion
    };
    if listen != app.borrow().meter.is_some() {
        let meter = if listen { Meter::start(app) } else { None };
        app.borrow_mut().meter = meter;
    }

    let views = app.borrow().views.clone();
    let mut room = None;
    for view in &views {
        room = Some(view.retarget(&app.borrow()));
    }
    if let Some(room) = room
        && room != app.borrow().room
    {
        app.borrow_mut().room = room;
        tell_bars(app);
    }
}

pub fn tell_bars(app: &Shared) {
    let mut app = app.borrow_mut();
    let line = format!("{{\"start\":{},\"end\":{}}}\n", app.room.0, app.room.1);
    app.bars.retain(|bar| {
        // Never waits: a bar that stopped reading is let go, and connects again if it is alive.
        let sent = bar.socket().send_with_blocking(&line, false, gio::Cancellable::NONE);
        let kept = sent.is_ok_and(|sent| sent == line.len());
        if !kept {
            let _ = bar.socket().shutdown(true, true);
        }
        kept
    });
}

/// Shows `osd` for `milliseconds`, or until `hide_osd` when that is 0.
pub fn show_osd(app: &Shared, osd: Osd, milliseconds: u64) {
    hide_timer(app);
    if milliseconds > 0 {
        let weak = Rc::downgrade(app);
        let timer = glib::timeout_add_local_once(Duration::from_millis(milliseconds), move || {
            if let Some(app) = weak.upgrade() {
                app.borrow_mut().osd_timer = None;
                update(&app, |app| app.osd = None);
            }
        });
        app.borrow_mut().osd_timer = Some(timer);
    }
    update(app, |app| app.osd = Some(osd));
}

pub fn hide_osd(app: &Shared) {
    hide_timer(app);
    update(app, |app| app.osd = None);
}

fn hide_timer(app: &Shared) {
    if let Some(timer) = app.borrow_mut().osd_timer.take() {
        timer.remove();
    }
}

/// Wakes on the next minute, or the next second while a running time is on screen.
pub fn tick(app: &Shared) {
    let wait = {
        let mut app = app.borrow_mut();
        app.clock = app.config.clock_text();
        // One that dies without a stop sends no event, and leaves its pid file behind.
        if app.recorder.is_some_and(|pid| !running(pid)) {
            app.recorder = None;
            app.clear(RECORDING);
        }
        let counting = app.config.clock.contains("%S")
            || app.config.clock.contains("%-S")
            || app.activities.iter().any(|a| a.since.is_some() || a.until.is_some())
            || (app.playing() && app.views.iter().any(|v| v.expanded.get()));
        let period = if counting { 1_000_000 } else { 60_000_000 };
        period - glib::real_time().rem_euclid(period)
    };
    refresh(app);
    for view in &app.borrow().views {
        view.area.queue_draw();
    }
    thread_local!(static NEXT: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) });
    if let Some(pending) = NEXT.take() {
        pending.remove();
    }
    let app = app.clone();
    let timer = glib::timeout_add_local_once(Duration::from_micros(wait as u64 + 2_000), move || {
        NEXT.set(None);
        tick(&app);
    });
    NEXT.set(Some(timer));
}

pub fn running(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

pub fn run(command: &[String]) {
    let args: Vec<&std::ffi::OsStr> = command.iter().map(AsRef::as_ref).collect();
    if let Err(error) = gio::Subprocess::newv(&args, gio::SubprocessFlags::NONE) {
        eprintln!("could not run {command:?}: {error}");
    }
}

pub fn duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration(-3), "0:00");
        assert_eq!(duration(65), "1:05");
        assert_eq!(duration(3_661), "1:01:01");
    }

    #[test]
    fn position_runs_while_playing_and_stops_at_the_end() {
        let mut media = Media { position: 5, length: 1_000, rate: 1.0, ..Default::default() };
        assert_eq!(media.position(), 5);
        media.playing = true;
        media.read_at = glib::monotonic_time() - 10_000_000;
        assert_eq!(media.position(), 1_000);
    }
}
