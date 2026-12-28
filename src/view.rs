//! One island on one monitor: its shape, its springs, and what it draws.
//! Lengths are in units of Omarchy's default text size; `Config::scale` turns them into pixels.
use crate::{
    app::{self, Activity, App, MEDIA, Osd, Shared, duration},
    config::Rgb,
    sources,
};
use gtk4::{
    self as gtk, cairo, gdk, gdk::prelude::*, glib, pango, prelude::*,
};
use gtk4_layer_shell::{Edge, Layer, LayerShell};
use std::{
    cell::{Cell, RefCell},
    f64::consts::{FRAC_PI_2, PI},
    rc::{Rc, Weak},
    time::Duration,
};

const SURFACE: (f64, f64) = (520.0, 170.0);
/// Omarchy's bar is 26 tall; the resting pill is centered in it.
const TOP: f64 = 2.0;
const REST: f64 = 22.0;
const TEXT: f64 = 12.0;
const GAP: f64 = 6.0;

#[derive(Clone, Copy)]
struct Rect(f64, f64, f64, f64);

impl Rect {
    fn contains(&self, (x, y): (f64, f64)) -> bool {
        x >= self.0 && x < self.0 + self.2 && y >= self.1 && y < self.1 + self.3
    }
}

#[derive(Clone)]
enum Hit {
    Bubble,
    Raise,
    Player(&'static str),
    Seek,
    Run(Vec<String>),
}

/// What fills the pill, kept as a copy so it can fade out after it is gone.
#[derive(Clone)]
enum Scene {
    Idle,
    Osd(Osd),
    Activity(Activity),
}

impl Scene {
    fn same(&self, other: &Scene) -> bool {
        match (self, other) {
            (Scene::Idle, Scene::Idle) | (Scene::Osd(_), Scene::Osd(_)) => true,
            (Scene::Activity(a), Scene::Activity(b)) => a.id == b.id,
            _ => false,
        }
    }
}

struct Spring {
    at: f64,
    speed: f64,
    to: f64,
    damping: f64,
}

impl Spring {
    fn new(at: f64, damping: f64) -> Self {
        Spring { at, speed: 0.0, to: at, damping }
    }

    /// Moves on by `seconds`; true once it has come to rest.
    fn step(&mut self, seconds: f64) -> bool {
        const FREQUENCY: f64 = 2.0 * PI / 0.38;
        let steps = (seconds * 480.0).ceil().max(1.0);
        let dt = seconds / steps;
        for _ in 0..steps as usize {
            let pull = FREQUENCY * FREQUENCY * (self.to - self.at);
            self.speed += (pull - 2.0 * self.damping * FREQUENCY * self.speed) * dt;
            self.at += self.speed * dt;
        }
        let rested = (self.to - self.at).abs() < 0.004 && self.speed.abs() < 0.05;
        if rested {
            self.settle();
        }
        rested
    }

    fn settle(&mut self) {
        (self.at, self.speed) = (self.to, 0.0);
    }
}

struct Motion {
    width: Spring,
    height: Spring,
    /// 0 is the compact pill, 1 the open card.
    open: Spring,
    /// 0 hides the second activity inside the pill, 1 has it split off.
    split: Spring,
    scene: Scene,
    before: Scene,
    /// From `before` at 0 to `scene` at 1.
    fade: f64,
    bubble: Option<Activity>,
    last_frame: Option<i64>,
}

pub struct View {
    pub area: gtk::DrawingArea,
    pub expanded: Cell<bool>,
    window: gtk::Window,
    motion: RefCell<Motion>,
    hits: RefCell<Vec<(Rect, Hit)>>,
    pointer: Cell<Option<(f64, f64)>>,
    moving: Cell<bool>,
    closing: RefCell<Option<glib::SourceId>>,
    me: Weak<View>,
}

impl View {
    pub fn new(app: &Shared, monitor: &gdk::Monitor) -> Rc<View> {
        let scale = app.borrow().config.scale;
        let area = gtk::DrawingArea::new();
        area.set_content_width((SURFACE.0 * scale) as i32);
        area.set_content_height((SURFACE.1 * scale) as i32);

        let window = gtk::Window::builder().decorated(false).css_classes(["island"]).child(&area).build();
        window.init_layer_shell();
        window.set_namespace(Some("omarchy-island"));
        window.set_monitor(Some(monitor));
        // The bar's layer: a fullscreen window covers the island as it covers the bar.
        window.set_layer(Layer::Top);
        window.set_anchor(Edge::Top, true);
        window.set_exclusive_zone(-1);

        let view = Rc::new_cyclic(|me| View {
            area,
            expanded: Cell::new(false),
            window,
            motion: RefCell::new(Motion {
                width: Spring::new(REST, 0.72),
                height: Spring::new(REST, 0.72),
                open: Spring::new(0.0, 0.9),
                split: Spring::new(0.0, 0.62),
                scene: Scene::Idle,
                before: Scene::Idle,
                fade: 1.0,
                bubble: None,
                last_frame: None,
            }),
            hits: RefCell::default(),
            pointer: Cell::new(None),
            moving: Cell::new(false),
            closing: RefCell::default(),
            me: me.clone(),
        });
        view.connect(app);
        view.window.present();
        view
    }

    fn connect(self: &Rc<Self>, app: &Shared) {
        // The app owns its views, so what a view's own widgets hold is weak.
        let (me, shared) = (self.me.clone(), Rc::downgrade(app));
        self.area.set_draw_func(move |area, cr, width, _| {
            if let (Some(view), Some(app)) = (me.upgrade(), shared.upgrade()) {
                view.draw(&app.borrow(), area, cr, width as f64);
            }
        });

        let pointer = gtk::EventControllerMotion::new();
        let moved = |me: Weak<View>, app: std::rc::Weak<RefCell<App>>| {
            move |x: f64, y: f64| {
                let (Some(view), Some(app)) = (me.upgrade(), app.upgrade()) else { return };
                let scale = app.borrow().config.scale;
                let entered = view.pointer.replace(Some((x / scale, y / scale))).is_none();
                if let Some(closing) = view.closing.take() {
                    closing.remove();
                }
                if entered {
                    app::refresh(&app);
                }
                view.area.queue_draw();
            }
        };
        let (enter, motion) = (moved(self.me.clone(), Rc::downgrade(app)), moved(self.me.clone(), Rc::downgrade(app)));
        pointer.connect_enter(move |_, x, y| enter(x, y));
        pointer.connect_motion(move |_, x, y| motion(x, y));
        let (me, shared) = (self.me.clone(), Rc::downgrade(app));
        pointer.connect_leave(move |_| {
            let (Some(view), Some(app)) = (me.upgrade(), shared.upgrade()) else { return };
            view.pointer.set(None);
            let (me, shared) = (view.me.clone(), Rc::downgrade(&app));
            let timer = glib::timeout_add_local_once(Duration::from_millis(600), move || {
                let (Some(view), Some(app)) = (me.upgrade(), shared.upgrade()) else { return };
                view.closing.take();
                view.expanded.set(false);
                app::refresh(&app);
            });
            if let Some(earlier) = view.closing.replace(Some(timer)) {
                earlier.remove();
            }
            app::refresh(&app);
        });
        self.area.add_controller(pointer);

        let click = gtk::GestureClick::new();
        let (me, shared) = (self.me.clone(), Rc::downgrade(app));
        click.connect_released(move |_, _, x, y| {
            if let (Some(view), Some(app)) = (me.upgrade(), shared.upgrade()) {
                let scale = app.borrow().config.scale;
                view.press(&app, (x / scale, y / scale));
            }
        });
        self.area.add_controller(click);
    }

    fn press(&self, app: &Shared, at: (f64, f64)) {
        let hit = self.hits.borrow().iter().rev().find(|(rect, _)| rect.contains(at)).cloned();
        match hit {
            None => self.toggle(app),
            Some((_, Hit::Bubble)) => app::update(app, |app| {
                if app.activities.len() > 1 {
                    app.activities.swap(0, 1);
                }
            }),
            Some((_, Hit::Raise)) => sources::raise(app),
            Some((_, Hit::Player(method))) => sources::control(app, method),
            Some((rect, Hit::Seek)) => sources::seek(app, (at.0 - rect.0) / rect.2),
            Some((_, Hit::Run(command))) => app::run(&command),
        }
    }

    /// Opens or closes the card. With nothing going on the pill is the clock, and opens the calendar.
    pub fn toggle(&self, app: &Shared) {
        if app.borrow().activities.is_empty() {
            return app::run(&["omarchy-shell", "shell", "toggle", "omarchy.clock"].map(String::from));
        }
        self.expanded.set(!self.expanded.get());
        if self.expanded.get() {
            sources::reread(app);
        }
        app::tick(app);
    }

    pub fn close(&self) {
        self.window.destroy();
    }

    /// Maps the window again, above a bar that has just come up on the same layer.
    pub fn raise(&self) {
        self.window.set_visible(false);
        self.window.set_visible(true);
    }

    /// Points the springs at what `app` now shows, and returns the room it needs
    /// on the bar to the start and end of the clock, in pixels.
    pub fn retarget(&self, app: &App) -> (i32, i32) {
        if app.activities.is_empty() {
            self.expanded.set(false);
        }
        let scene = match (&app.osd, app.activities.first()) {
            (Some(osd), _) => Scene::Osd(osd.clone()),
            (_, Some(activity)) => Scene::Activity(activity.clone()),
            _ => Scene::Idle,
        };
        let second = app.activities.get(1).filter(|_| app.osd.is_none());
        let open = self.expanded.get() && matches!(scene, Scene::Activity(_));

        let clock = self.measure(&app.clock, TEXT, true);
        // The microphone's dot sits between the clock and what follows it.
        let dot = if app.microphone { 8.0 } else { 0.0 };
        let (width, height) = match &scene {
            Scene::Idle => (clock + 28.0, REST),
            Scene::Osd(Osd { progress: Some(_), .. }) => (250.0, 30.0),
            Scene::Osd(osd) => ((self.measure(&osd.message, TEXT, true) + 54.0).clamp(clock + 28.0, 400.0), 30.0),
            Scene::Activity(a) if open && a.id == MEDIA => (360.0, 136.0),
            Scene::Activity(a) if open => (340.0, if a.progress.is_some() { 92.0 } else { 76.0 }),
            // Both sides are as wide as the wider one, which keeps the clock where the bar has it.
            Scene::Activity(a) if a.id == MEDIA => (clock + 2.0 * (40.0 + dot), REST),
            Scene::Activity(a) => (clock + 2.0 * (self.measure(&a.status(), TEXT, false) + 20.0 + dot).max(32.0), REST),
        };
        let split = second.is_some() && !open;
        let room = (
            (width - clock) / 2.0,
            (width - clock) / 2.0 + if split { GAP + REST } else { 0.0 },
        );
        let hover = self.pointer.get().is_some() && !open && !split && app.osd.is_none();

        let mut m = self.motion.borrow_mut();
        m.width.to = width + if hover { 8.0 } else { 0.0 };
        m.height.to = height + if hover { 3.0 } else { 0.0 };
        m.open.to = open as u8 as f64;
        m.split.to = split as u8 as f64;
        if second.is_some() {
            m.bubble = second.cloned();
        }
        if !m.scene.same(&scene) {
            m.before = std::mem::replace(&mut m.scene, scene);
            m.fade = 0.0;
        } else {
            m.scene = scene;
        }
        if app.config.reduce_motion {
            m.fade = 1.0;
            let Motion { width, height, open, split, .. } = &mut *m;
            [width, height, open, split].into_iter().for_each(Spring::settle);
        }
        let (width, height) = (m.width.to, m.height.to);
        drop(m);

        // Only the pill takes the pointer; the rest of the surface lets clicks through.
        let scale = app.config.scale;
        if let Some(surface) = self.window.surface() {
            let end = if split { GAP + REST } else { 0.0 };
            let x = (SURFACE.0 - width) / 2.0;
            let pixels = |v: f64| (v * scale).round() as i32;
            // From the very top edge, where a pointer flung upwards lands.
            let region = cairo::RectangleInt::new(pixels(x), 0, pixels(width + end), pixels(TOP + height));
            surface.set_input_region(Some(&cairo::Region::create_rectangle(&region)));
        }
        // An OSD has to show over a fullscreen window, as Omarchy's own does.
        let layer = if app.osd.is_some() { Layer::Overlay } else { Layer::Top };
        if self.window.layer() != layer {
            self.window.set_layer(layer);
        }

        self.animate();
        ((room.0 * scale).ceil() as i32, (room.1 * scale).ceil() as i32)
    }

    fn animate(&self) {
        self.area.queue_draw();
        if self.moving.replace(true) {
            return;
        }
        self.motion.borrow_mut().last_frame = None;
        let me = self.me.clone();
        self.area.add_tick_callback(move |area, clock| {
            let Some(view) = me.upgrade() else { return glib::ControlFlow::Break };
            let mut m = view.motion.borrow_mut();
            let now = clock.frame_time();
            let seconds = m.last_frame.map_or(0.0, |last| (now - last) as f64 / 1e6).clamp(0.0, 0.05);
            m.last_frame = Some(now);
            m.fade = (m.fade + seconds / 0.22).min(1.0);
            let mut rested = m.fade >= 1.0;
            let Motion { width, height, open, split, .. } = &mut *m;
            for spring in [width, height, open, split] {
                rested &= spring.step(seconds);
            }
            area.queue_draw();
            if rested {
                view.moving.set(false);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    fn measure(&self, text: &str, size: f64, bold: bool) -> f64 {
        let layout = self.area.create_pango_layout(Some(text));
        layout.set_font_description(Some(&font(size, bold)));
        layout.pixel_size().0 as f64
    }

    fn draw(&self, app: &App, area: &gtk::DrawingArea, cr: &cairo::Context, pixels: f64) {
        self.hits.borrow_mut().clear();
        let m = self.motion.borrow();
        let c = &app.config;
        cr.scale(c.scale, c.scale);
        let (w, h) = (m.width.at.max(REST), m.height.at.max(REST));
        let x = (pixels / c.scale - w) / 2.0;
        let open = m.open.at.clamp(0.0, 1.0);
        let pen = Pen { cr, area, app, pointer: self.pointer.get(), hits: &self.hits, origin: (x, TOP) };

        if let Some(bubble) = m.bubble.as_ref().filter(|_| m.split.at > 0.01) {
            let bx = x + w - REST + (GAP + REST) * m.split.at;
            pen.shape(bx, TOP, REST, REST, REST / 2.0);
            if m.split.to > 0.0 {
                self.hits.borrow_mut().push((Rect(bx - GAP, 0.0, REST + GAP, TOP + REST), Hit::Bubble));
            }
            let _ = cr.save();
            cr.translate(bx, TOP);
            if bubble.id == MEDIA {
                pen.art(3.0, 3.0, 16.0, 8.0);
            } else {
                pen.color(if bubble.urgent { c.red } else { c.accent }, 1.0);
                pen.text(&bubble.icon, REST / 2.0, REST / 2.0, 13.0, false, 0.5, 0.0);
            }
            let _ = cr.restore();
        }

        pen.shape(x, TOP, w, h, lerp(h / 2.0, 24.0, open).min(h / 2.0));
        let _ = cr.save();
        pen.outline(x, TOP, w, h, lerp(h / 2.0, 24.0, open).min(h / 2.0));
        cr.clip();
        cr.translate(x, TOP);

        // The clock is the one thing every resting scene shares, so it stays put while they change.
        let has_clock = |scene: &Scene| !matches!(scene, Scene::Osd(_)) as u8 as f64;
        let clock = lerp(has_clock(&m.before), has_clock(&m.scene), m.fade) * (1.0 - 2.5 * open).max(0.0);
        if clock > 0.0 {
            pen.color(c.foreground, clock);
            let width = pen.text(&app.clock, w / 2.0, h / 2.0, TEXT, true, 0.5, 0.0);
            if app.microphone {
                pen.color(c.orange, clock);
                cr.arc(w / 2.0 + width / 2.0 + 7.0, h / 2.0, 2.5, 0.0, 2.0 * PI);
                let _ = cr.fill();
            }
        }
        if m.fade < 1.0 {
            pen.scene(&m.before, w, h, open, 1.0 - m.fade, false);
        }
        pen.scene(&m.scene, w, h, open, m.fade, m.open.to > 0.0);
        let _ = cr.restore();
    }
}

#[derive(Clone, Copy)]
struct Pen<'a> {
    cr: &'a cairo::Context,
    area: &'a gtk::DrawingArea,
    app: &'a App,
    pointer: Option<(f64, f64)>,
    hits: &'a RefCell<Vec<(Rect, Hit)>>,
    /// Where the pill's own coordinates start on the surface.
    origin: (f64, f64),
}

impl Pen<'_> {
    fn color(&self, (r, g, b): Rgb, alpha: f64) {
        self.cr.set_source_rgba(r, g, b, alpha);
    }

    fn outline(&self, x: f64, y: f64, w: f64, h: f64, r: f64) {
        let cr = self.cr;
        cr.new_sub_path();
        cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
        cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
        cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
        cr.arc(x + r, y + r, r, PI, 1.5 * PI);
        cr.close_path();
    }

    fn shape(&self, x: f64, y: f64, w: f64, h: f64, r: f64) {
        self.color(self.app.config.background, 1.0);
        self.outline(x, y, w, h, r);
        let _ = self.cr.fill();
        self.color(self.app.config.accent, 0.45);
        self.outline(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r - 0.5);
        self.cr.set_line_width(1.0);
        let _ = self.cr.stroke();
    }

    /// Draws `text` centered on `y`, with `align` of its width before `x`; `max` 0 is no limit.
    #[allow(clippy::too_many_arguments)]
    fn text(&self, text: &str, x: f64, y: f64, size: f64, bold: bool, align: f64, max: f64) -> f64 {
        let layout = self.area.create_pango_layout(Some(text));
        layout.set_font_description(Some(&font(size, bold)));
        layout.set_single_paragraph_mode(true);
        if max > 0.0 && layout.pixel_size().0 as f64 > max {
            layout.set_width((max * pango::SCALE as f64) as i32);
            layout.set_ellipsize(pango::EllipsizeMode::End);
        }
        let (width, height) = layout.pixel_size();
        self.cr.move_to(x - width as f64 * align, y - height as f64 / 2.0);
        pangocairo::functions::show_layout(self.cr, &layout);
        width as f64
    }

    fn art(&self, x: f64, y: f64, size: f64, radius: f64) {
        let (cr, c) = (self.cr, &self.app.config);
        let _ = cr.save();
        self.outline(x, y, size, size, radius);
        match self.app.media.as_ref().and_then(|m| m.art.as_ref()) {
            Some(art) => {
                cr.clip();
                let scale = size / art.width().min(art.height()) as f64;
                cr.translate(x + (size - art.width() as f64 * scale) / 2.0, y + (size - art.height() as f64 * scale) / 2.0);
                cr.scale(scale, scale);
                cr.set_source_pixbuf(art, 0.0, 0.0);
                let _ = cr.paint();
            }
            None => {
                self.color(c.accent, 0.2);
                let _ = cr.fill();
                self.color(c.accent, 1.0);
                self.text("󰝚", x + size / 2.0, y + size / 2.0, size * 0.7, false, 0.5, 0.0);
            }
        }
        let _ = cr.restore();
    }

    fn bar(&self, x: f64, y: f64, w: f64, h: f64, filled: f64, tint: Rgb) {
        let c = &self.app.config;
        self.color(c.foreground, 0.2);
        self.outline(x, y - h / 2.0, w, h, h / 2.0);
        let _ = self.cr.fill();
        if filled > 0.0 {
            self.color(tint, 1.0);
            self.outline(x, y - h / 2.0, (w * filled.min(1.0)).max(h), h, h / 2.0);
            let _ = self.cr.fill();
        }
    }

    /// Makes `rect` of the pill clickable, lit while the pointer is on it.
    fn hit(&self, rect: Rect, hit: Hit, lit: bool) {
        let on_surface = Rect(rect.0 + self.origin.0, rect.1 + self.origin.1, rect.2, rect.3);
        if lit && self.pointer.is_some_and(|at| on_surface.contains(at)) {
            self.color(self.app.config.foreground, 0.12);
            self.outline(rect.0, rect.1, rect.2, rect.3, rect.3 / 2.0);
            let _ = self.cr.fill();
        }
        self.hits.borrow_mut().push((on_surface, hit));
    }

    fn scene(&self, scene: &Scene, w: f64, h: f64, open: f64, alpha: f64, live: bool) {
        self.cr.push_group();
        match scene {
            Scene::Idle => {}
            Scene::Osd(osd) => self.osd(osd, w, h),
            Scene::Activity(a) if a.id == MEDIA => self.media(w, h, open, live),
            Scene::Activity(a) => self.activity(a, w, h, open, live),
        }
        let _ = self.cr.pop_group_to_source();
        let _ = self.cr.paint_with_alpha(alpha);
    }

    fn osd(&self, osd: &Osd, w: f64, h: f64) {
        let c = &self.app.config;
        self.color(c.accent, 1.0);
        self.text(&osd.icon, 21.0, h / 2.0, 15.0, false, 0.5, 0.0);
        self.color(c.foreground, 1.0);
        if let Some(progress) = osd.progress {
            self.text(&osd.message, w - 14.0, h / 2.0, TEXT, true, 1.0, 0.0);
            self.bar(38.0, h / 2.0, w - 38.0 - 54.0, 5.0, progress, c.accent);
        } else {
            self.text(&osd.message, 38.0, h / 2.0, TEXT, true, 0.0, w - 54.0);
        }
    }

    fn media(&self, w: f64, h: f64, open: f64, live: bool) {
        let Some(media) = &self.app.media else { return };
        let c = &self.app.config;
        let (compact, card) = fades(open);

        let size = lerp(16.0, 56.0, open);
        self.art(lerp(9.0, 18.0, open), lerp((h - size) / 2.0, 18.0, open), size, lerp(4.0, 10.0, open));

        let levels = self.app.meter.as_ref().map_or([0.35; 5], |m| m.levels());
        let (cx, cy) = (w - lerp(21.0, 32.0, open), lerp(h / 2.0, 38.0, open));
        let grow = lerp(1.0, 1.5, open);
        self.color(c.accent, if media.playing { 1.0 } else { compact.max(card) * 0.4 });
        for (i, level) in levels.iter().enumerate() {
            let tall = if media.playing { 2.5 + 10.0 * *level as f64 } else { 2.5 } * grow;
            self.outline(cx + (i as f64 - 2.0) * 4.0 * grow - 1.25 * grow, cy - tall / 2.0, 2.5 * grow, tall, 1.25 * grow);
            let _ = self.cr.fill();
        }
        if card <= 0.0 {
            return;
        }

        let title = if media.title.is_empty() { "Playing" } else { &media.title };
        self.color(c.foreground, card);
        self.text(title, 88.0, 37.0, 13.0, true, 0.0, 210.0);
        self.color(c.foreground, card * 0.65);
        self.text(&media.artist, 88.0, 56.0, 11.0, false, 0.0, 210.0);
        if media.length > 0 {
            let position = media.position();
            self.text(&duration(position / 1_000_000), 18.0, 90.0, 10.0, false, 0.0, 0.0);
            let left = format!("-{}", duration((media.length - position) / 1_000_000));
            self.text(&left, w - 18.0, 90.0, 10.0, false, 1.0, 0.0);
            self.cr.push_group();
            self.bar(66.0, 90.0, w - 132.0, 4.0, position as f64 / media.length as f64, c.accent);
            let _ = self.cr.pop_group_to_source();
            let _ = self.cr.paint_with_alpha(card);
        }
        if live {
            self.hit(Rect(18.0, 18.0, 56.0, 56.0), Hit::Raise, false);
            if media.length > 0 && media.can_seek && media.track.is_some() {
                self.hit(Rect(66.0, 81.0, w - 132.0, 18.0), Hit::Seek, false);
            }
        }
        let play = if media.playing { "󰏤" } else { "󰐊" };
        for (dx, icon, method, can) in [
            (-48.0, "󰒮", "Previous", media.can_previous),
            (0.0, play, "PlayPause", true),
            (48.0, "󰒭", "Next", media.can_next),
        ] {
            let x = w / 2.0 + dx;
            if live {
                // Players ignore what they cannot do, and the click must not close the card.
                self.hit(Rect(x - 15.0, 101.0, 30.0, 28.0), Hit::Player(method), can);
            }
            self.color(c.foreground, card * if can { 1.0 } else { 0.3 });
            self.text(icon, x, 115.0, 20.0, false, 0.5, 0.0);
        }
    }

    fn activity(&self, a: &Activity, w: f64, h: f64, open: f64, live: bool) {
        let c = &self.app.config;
        let (compact, card) = fades(open);
        let tint = if a.urgent { c.red } else { c.accent };
        let middle = lerp(h / 2.0, 38.0, open);
        let x = lerp(17.0, 38.0, open);

        self.color(tint, 0.18 * card);
        self.cr.arc(x, middle, 22.0, 0.0, 2.0 * PI);
        let _ = self.cr.fill();
        self.color(tint, 1.0);
        self.text(&a.icon, x, middle, lerp(13.0, 22.0, open), false, 0.5, 0.0);

        let status = a.status();
        self.color(tint, compact);
        self.text(&status, w - 11.0, h / 2.0, TEXT, false, 1.0, 0.0);
        if card <= 0.0 {
            return;
        }

        let mut end = w - 18.0;
        if let Some((label, command)) = &a.action {
            self.color(tint, card);
            let width = self.measure(label) + 24.0;
            end -= width;
            self.color(tint, 0.2 * card);
            self.outline(end, middle - 14.0, width, 28.0, 14.0);
            let _ = self.cr.fill();
            if live {
                self.hit(Rect(end, middle - 14.0, width, 28.0), Hit::Run(command.clone()), true);
            }
            self.color(tint, card);
            self.text(label, end + width / 2.0, middle, TEXT, true, 0.5, 0.0);
            end -= 10.0;
        }
        let below = if a.text.is_empty() { status } else if status.is_empty() { a.text.clone() } else { format!("{status}  {}", a.text) };
        self.color(c.foreground, card);
        self.text(&a.title, 72.0, middle - if below.is_empty() { 0.0 } else { 9.0 }, 13.0, true, 0.0, end - 72.0);
        self.color(c.foreground, card * 0.65);
        self.text(&below, 72.0, middle + 9.0, 11.0, false, 0.0, end - 72.0);
        if let Some(progress) = a.progress {
            self.cr.push_group();
            self.bar(18.0, 76.0, w - 36.0, 5.0, progress, tint);
            let _ = self.cr.pop_group_to_source();
            let _ = self.cr.paint_with_alpha(card);
        }
    }

    fn measure(&self, text: &str) -> f64 {
        let layout = self.area.create_pango_layout(Some(text));
        layout.set_font_description(Some(&font(TEXT, true)));
        layout.pixel_size().0 as f64
    }
}

fn font(size: f64, bold: bool) -> pango::FontDescription {
    let mut font = pango::FontDescription::new();
    font.set_family("monospace");
    font.set_absolute_size(size * pango::SCALE as f64);
    if bold {
        font.set_weight(pango::Weight::Bold);
    }
    font
}

fn lerp(from: f64, to: f64, t: f64) -> f64 {
    from + (to - from) * t
}

/// How visible the compact pill's and the open card's own parts are on the way between them.
fn fades(open: f64) -> (f64, f64) {
    ((1.0 - 2.5 * open).max(0.0), (2.5 * open - 1.5).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn springs_overshoot_and_come_to_rest() {
        let mut spring = Spring::new(0.0, 0.72);
        spring.to = 100.0;
        let mut highest: f64 = 0.0;
        let frames = (0..300).position(|_| {
            let rested = spring.step(1.0 / 75.0);
            highest = highest.max(spring.at);
            rested
        });
        assert!(frames.is_some_and(|frames| frames < 90), "{frames:?}");
        assert!(highest > 101.0 && highest < 110.0, "{highest}");
        assert_eq!(spring.at, 100.0);
    }
}
