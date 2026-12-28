mod app;
mod config;
mod meter;
mod sources;
mod view;

use app::{App, Shared};
use gtk4::{self as gtk, gdk, glib, prelude::*};
use serde_json::{Map, Value, json};
use std::{cell::RefCell, io::Write, os::unix::net::UnixStream, path::PathBuf, process::ExitCode, rc::Rc};

const USAGE: &str = "\
A dynamic island for the Omarchy bar.

Usage:
  omarchy-island                     Run the island
  omarchy-island toggle              Open or close it
  omarchy-island push <id> [options] Show or update an activity
  omarchy-island clear <id>          Remove an activity

Options for push:
  --icon <glyph>       A Nerd Font glyph
  --title <text>
  --text <text>        A second line on the open card
  --progress <0-100>
  --urgent             Use the theme's red
  --action <label> <command> [args...]
                       A button on the open card; has to come last

Example:
  omarchy-island push build --icon 󰣪 --title 'Building' --progress 40";

fn socket() -> PathBuf {
    glib::user_runtime_dir().join("omarchy-island.sock")
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        [] => return run(),
        ["--version"] => {
            println!("omarchy-island {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let message = match message(&args) {
        Ok(message) => message,
        Err(problem) => {
            let help = matches!(args[0], "-h" | "--help" | "help");
            if help {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            eprintln!("{problem}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    match UnixStream::connect(socket()).and_then(|mut to| writeln!(to, "{message}")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("the island is not running: {error}");
            ExitCode::FAILURE
        }
    }
}

fn message(args: &[&str]) -> Result<Value, String> {
    match args {
        ["toggle"] => Ok(json!({"do": "toggle"})),
        ["clear", id] => Ok(json!({"do": "clear", "id": id})),
        ["push", id, options @ ..] => {
            let mut message = Map::from_iter([("do".into(), json!("push")), ("id".into(), json!(id))]);
            let mut options = options.iter();
            while let Some(option) = options.next() {
                let mut value = || options.next().ok_or(format!("{option} needs a value"));
                match *option {
                    "--icon" | "--title" | "--text" => {
                        message.insert(option[2..].into(), json!(value()?));
                    }
                    "--progress" => {
                        let percent: f64 = value()?.parse().map_err(|_| "--progress takes a number from 0 to 100")?;
                        message.insert("progress".into(), json!(percent / 100.0));
                    }
                    "--urgent" => {
                        message.insert("urgent".into(), json!(true));
                    }
                    "--action" => {
                        message.insert("action".into(), json!(value()?));
                        let command: Vec<_> = options.by_ref().collect();
                        if command.is_empty() {
                            return Err("--action needs a command to run".into());
                        }
                        message.insert("command".into(), json!(command));
                    }
                    _ => return Err(format!("unknown option {option}")),
                }
            }
            Ok(message.into())
        }
        _ => Err(format!("unknown command: {}", args.join(" "))),
    }
}

fn run() -> ExitCode {
    if UnixStream::connect(socket()).is_ok() {
        eprintln!("the island is already running");
        return ExitCode::FAILURE;
    }
    let _ = std::fs::remove_file(socket());
    if let Err(error) = gtk::init() {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    let display = gdk::Display::default().expect("GTK has a display once it is initialized");
    let css = gtk::CssProvider::new();
    css.load_from_string("window.island { background: none; }");
    gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);

    let app: Shared = Rc::new(RefCell::new(App::new()));
    if let Err(error) = sources::serve(&app, &socket()) {
        eprintln!("cannot listen on {}: {error}", socket().display());
        return ExitCode::FAILURE;
    }
    build_views(&app);
    let shared = app.clone();
    display.monitors().connect_items_changed(move |_, _, _, _| build_views(&shared));
    sources::start(&app);
    app::tick(&app);
    glib::MainLoop::new(None, false).run();
    ExitCode::SUCCESS
}

/// One island per monitor, all showing the same thing.
pub fn build_views(app: &Shared) {
    let old = std::mem::take(&mut app.borrow_mut().views);
    old.iter().for_each(|view| view.close());
    let monitors = gdk::Display::default().expect("the display outlives the island").monitors();
    let views = monitors.iter::<gdk::Monitor>().flatten().map(|monitor| view::View::new(app, &monitor)).collect();
    app.borrow_mut().views = views;
    app::refresh(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_reads_its_options() {
        let sent = message(&["push", "build", "--title", "Hi", "--progress", "40", "--action", "Open", "xdg-open", "/tmp"]);
        assert_eq!(
            sent.unwrap(),
            json!({"do": "push", "id": "build", "title": "Hi", "progress": 0.4, "action": "Open", "command": ["xdg-open", "/tmp"]})
        );
        assert!(message(&["push", "build", "--progress", "lots"]).is_err());
        assert!(message(&["push", "build", "--title"]).is_err());
        assert!(message(&["push", "build", "--action", "Open"]).is_err());
        assert!(message(&["dance"]).is_err());
    }
}
