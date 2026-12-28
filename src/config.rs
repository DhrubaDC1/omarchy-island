//! What the island takes from Omarchy: palette, text size and clock format.
use gtk4::glib;
use serde_json::Value;
use std::{collections::HashMap, fs, path::PathBuf, process::Command};

pub type Rgb = (f64, f64, f64);

pub struct Config {
    pub background: Rgb,
    pub foreground: Rgb,
    pub accent: Rgb,
    pub red: Rgb,
    pub orange: Rgb,
    /// Omarchy's `[font] base-size` over its default of 12, which scales the bar too.
    pub scale: f64,
    pub clock: String,
    pub reduce_motion: bool,
}

pub fn state_dir() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME").map_or(glib::home_dir().join(".local/state"), PathBuf::from);
    state.join("omarchy/current")
}

pub fn config_dir() -> PathBuf {
    glib::user_config_dir().join("omarchy")
}

impl Config {
    pub fn load() -> Self {
        let read = |path: PathBuf| flat_toml(&fs::read_to_string(path).unwrap_or_default());
        let colors = read(state_dir().join("theme/colors.toml"));
        let color = |key: &str, fallback| colors.get(key).and_then(|v| hex(v)).unwrap_or(fallback);
        let base = [config_dir().join("shell.toml"), state_dir().join("theme/shell.toml")]
            .into_iter()
            .find_map(|path| read(path).get("base-size")?.parse::<f64>().ok())
            .unwrap_or(12.0);
        let shell = fs::read_to_string(config_dir().join("shell.json")).unwrap_or_default();
        let red = color("red", (1.0, 0.27, 0.23));
        Config {
            background: color("background", (0.0, 0.0, 0.0)),
            foreground: color("foreground", (1.0, 1.0, 1.0)),
            accent: color("accent", (1.0, 0.84, 0.04)),
            red,
            orange: color("orange", red),
            scale: (base / 12.0).clamp(0.5, 3.0),
            clock: strftime(&clock_format(&shell).unwrap_or("dddd HH:mm".into())),
            reduce_motion: animations_off(),
        }
    }

    pub fn clock_text(&self) -> String {
        glib::DateTime::now_local()
            .and_then(|now| now.format(&self.clock))
            .map(|text| text.trim().to_string())
            .unwrap_or_default()
    }
}

fn animations_off() -> bool {
    Command::new("hyprctl")
        .args(["-j", "getoption", "animations:enabled"])
        .output()
        .ok()
        .and_then(|out| serde_json::from_slice::<Value>(&out.stdout).ok())
        .is_some_and(|v| v["bool"] == false || v["int"] == 0)
}

/// `key = value` lines, quoted or bare, with an optional trailing comment.
/// Sections are ignored: the keys read here are unique in Omarchy's files.
fn flat_toml(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            let value = value.trim();
            let value = match value.strip_prefix(['"', '\'']) {
                Some(quoted) => quoted.split(['"', '\'']).next()?,
                None => value.split_whitespace().next()?,
            };
            Some((key.trim().to_string(), value.to_string()))
        })
        .collect()
}

fn hex(value: &str) -> Option<Rgb> {
    let digits = value.trim_start_matches('#');
    if digits.len() < 6 || !digits.is_ascii() {
        return None;
    }
    let channel = |i| Some(u8::from_str_radix(&digits[i..i + 2], 16).ok()? as f64 / 255.0);
    Some((channel(0)?, channel(2)?, channel(4)?))
}

fn clock_format(shell_json: &str) -> Option<String> {
    let shell: Value = serde_json::from_str(shell_json).ok()?;
    shell["bar"]["layout"]
        .as_object()?
        .values()
        .filter_map(Value::as_array)
        .flatten()
        .find(|widget| widget["id"] == "omarchy.clock")?["format"]
        .as_str()
        .map(String::from)
}

/// Omarchy's clock takes a Qt date format; GLib wants strftime.
fn strftime(qt: &str) -> String {
    let twelve_hour = {
        let mut quoted = false;
        qt.chars().any(|c| {
            quoted ^= c == '\'';
            !quoted && c.eq_ignore_ascii_case(&'a')
        })
    };
    let chars: Vec<char> = qt.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            i += 1;
            if chars.get(i) == Some(&'\'') {
                out.push('\'');
            }
            while i < chars.len() && chars[i] != '\'' {
                out.push(chars[i]);
                i += 1;
            }
            i += 1;
            continue;
        }
        if c.eq_ignore_ascii_case(&'a') {
            out.push_str(if c == 'A' { "%p" } else { "%P" });
            i += 1;
            i += chars.get(i).is_some_and(|p| p.eq_ignore_ascii_case(&'p')) as usize;
            continue;
        }
        let run = chars[i..].iter().take_while(|next| **next == c).count();
        let (used, spec) = match (c, run) {
            ('d', 4..) => (4, "%A"),
            ('d', 3) => (3, "%a"),
            ('d', 2) => (2, "%d"),
            ('d', _) => (1, "%-d"),
            ('M', 4..) => (4, "%B"),
            ('M', 3) => (3, "%b"),
            ('M', 2) => (2, "%m"),
            ('M', _) => (1, "%-m"),
            ('y', 4..) => (4, "%Y"),
            ('y', 2..) => (2, "%y"),
            ('w', 2..) => (2, "%V"),
            ('h', 2..) if twelve_hour => (2, "%I"),
            ('h', _) if twelve_hour => (1, "%-I"),
            ('h' | 'H', 2..) => (2, "%H"),
            ('h' | 'H', _) => (1, "%-H"),
            ('m', 2..) => (2, "%M"),
            ('m', _) => (1, "%-M"),
            ('s', 2..) => (2, "%S"),
            ('s', _) => (1, "%-S"),
            ('%', _) => (1, "%%"),
            _ => {
                out.push(c);
                i += 1;
                continue;
            }
        };
        out.push_str(spec);
        i += used;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qt_formats_become_strftime() {
        assert_eq!(strftime("ddd d MMM h:mm AP"), "%a %-d %b %-I:%M %p");
        assert_eq!(strftime("dddd HH:mm"), "%A %H:%M");
        assert_eq!(strftime("d MMMM 'W'ww yyyy"), "%-d %B W%V %Y");
        assert_eq!(strftime("h 'at' 100%"), "%-H at 100%%");
    }

    #[test]
    fn theme_values_are_read_quoted_bare_or_commented() {
        let map = flat_toml("a = \"#ff0000\" # red\n[font]\nbase-size = 14 # big\nb='#00ff00'");
        assert_eq!(hex(&map["a"]), Some((1.0, 0.0, 0.0)));
        assert_eq!(map["base-size"], "14");
        assert_eq!(map["b"], "#00ff00");
        assert_eq!(hex("#abc"), None);
    }

    #[test]
    fn clock_format_is_found_in_any_section() {
        let json = r#"{"bar":{"layout":{"left":[{"id":"x"}],"center":[{"id":"omarchy.clock","format":"HH"}]}}}"#;
        assert_eq!(clock_format(json).as_deref(), Some("HH"));
        assert_eq!(clock_format("{}"), None);
    }
}
