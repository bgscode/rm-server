//! One line per event: to the screen, to data/logs/server-YYYY-MM-DD.log, and the last few hundred in memory.
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

struct Sink {
    dir: Option<PathBuf>,
    recent: VecDeque<String>,
}

static SINK: Mutex<Sink> = Mutex::new(Sink { dir: None, recent: VecDeque::new() });

fn sink() -> std::sync::MutexGuard<'static, Sink> {
    SINK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_dir(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    sink().dir = Some(dir);
}

pub fn write(line: String) {
    let now = chrono::Local::now();
    let stamped = format!("{} {}", now.format("%Y-%m-%d %H:%M:%S%.3f"), line);
    let mut sink = sink();
    let _ = writeln!(std::io::stdout(), "{stamped}");
    if let Some(dir) = &sink.dir {
        let file = dir.join(format!("server-{}.log", now.format("%Y-%m-%d")));
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
            let _ = writeln!(f, "{stamped}");
        }
    }
    sink.recent.push_back(stamped);
    if sink.recent.len() > 400 {
        sink.recent.pop_front();
    }
}

pub fn recent(lines: usize) -> Vec<String> {
    let sink = sink();
    sink.recent.iter().skip(sink.recent.len().saturating_sub(lines)).cloned().collect()
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { $crate::log::write(format!($($arg)*)) };
}
