//! Levels for the waveform, heard from what the speakers are playing.
use crate::app::Shared;
use gtk4::{glib, prelude::*};
use std::{
    f32::consts::TAU,
    io::Read,
    process::{Child, Command, Stdio},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

const RATE: f32 = 8000.0;
const BANDS: [f32; 5] = [90.0, 220.0, 520.0, 1200.0, 2600.0];

pub struct Meter {
    child: Child,
    redraw: Option<glib::SourceId>,
    levels: Arc<Mutex<[f32; 5]>>,
}

impl Meter {
    pub fn start(app: &Shared) -> Option<Meter> {
        let mut child = Command::new("parec")
            .args(["--device=@DEFAULT_MONITOR@", "--rate=8000", "--channels=1", "--format=s16le"])
            .args(["--raw", "--latency-msec=30", "--client-name=omarchy-island"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut sound = child.stdout.take()?;
        let levels = Arc::new(Mutex::new([0.0; 5]));
        let heard = levels.clone();
        std::thread::spawn(move || {
            let mut bytes = [0u8; 512];
            let mut peaks = [0.004f32; 5];
            while sound.read_exact(&mut bytes).is_ok() {
                let samples: Vec<f32> =
                    bytes.chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
                let mut levels = heard.lock().unwrap();
                for (i, strength) in bands(&samples).into_iter().enumerate() {
                    // Against its own recent peak, so quiet songs move as much as loud ones.
                    peaks[i] = (peaks[i] * 0.995).max(strength).max(0.0004);
                    levels[i] = (strength / peaks[i]).powf(0.7).max(levels[i] * 0.82);
                }
            }
        });
        let weak = Rc::downgrade(app);
        let redraw = glib::timeout_add_local(Duration::from_millis(33), move || {
            if let Some(app) = weak.upgrade() {
                app.borrow().views.iter().for_each(|view| view.area.queue_draw());
            }
            glib::ControlFlow::Continue
        });
        Some(Meter { child, redraw: Some(redraw), levels })
    }

    pub fn levels(&self) -> [f32; 5] {
        *self.levels.lock().unwrap()
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(redraw) = self.redraw.take() {
            redraw.remove();
        }
    }
}

/// How strongly each band sounds in `samples`, by the Goertzel algorithm.
fn bands(samples: &[f32]) -> [f32; 5] {
    BANDS.map(|frequency| {
        let k = 2.0 * (TAU * frequency / RATE).cos();
        let (mut a, mut b) = (0.0, 0.0);
        for sample in samples {
            (a, b) = (sample + k * a - b, a);
        }
        (a * a + b * b - k * a * b).max(0.0).sqrt() * 2.0 / samples.len() as f32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_is_loudest_in_its_own_band() {
        for (i, frequency) in BANDS.iter().enumerate() {
            let tone: Vec<f32> = (0..256).map(|n| (TAU * frequency * n as f32 / RATE).sin()).collect();
            let heard = bands(&tone);
            let loudest = (0..5).max_by(|a, b| heard[*a].total_cmp(&heard[*b])).unwrap();
            assert_eq!(loudest, i);
        }
    }
}
