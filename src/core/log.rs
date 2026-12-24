use std::{
    cell::Cell,
    fmt::{self, Write as _},
    fs::File,
    io::Write as _,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

use chrono::Utc;
use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::log_impl;

const MAX_SESSION_BYTES: u64 = 10 * 1024 * 1024;
const ERROR_RESERVE_BYTES: u64 = 1024 * 1024;
const DROP_NOTICE_INTERVAL: Duration = Duration::from_secs(1);
const INFO_BURST: f64 = 2000.0;
const INFO_REFILL_PER_SEC: f64 = 30.0;
const WARN_BURST: f64 = 100.0;
const WARN_REFILL_PER_SEC: f64 = 15.0;
const ERROR_BURST: f64 = 100.0;
const ERROR_REFILL_PER_SEC: f64 = 15.0;
const MAX_LINE_BYTES: usize = 4096;

const IGNORED_TARGETS: &[&str] = &["sqlparser"];

thread_local! {
    static IN_LOG: Cell<bool> = const { Cell::new(false) };
}

struct LogGuard;

impl LogGuard {
    fn enter() -> Option<Self> {
        IN_LOG.with(|flag| {
            if flag.replace(true) {
                None
            } else {
                Some(Self)
            }
        })
    }
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        IN_LOG.with(|flag| flag.set(false));
    }
}

struct BoundedStr<'a> {
    buf: &'a mut String,
    max: usize,
    truncated: bool,
}

impl fmt::Write for BoundedStr<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.truncated {
            return Ok(());
        }
        let rem = self.max.saturating_sub(self.buf.len());
        if s.len() <= rem {
            self.buf.push_str(s);
            return Ok(());
        }
        let mut end = rem;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        self.buf.push_str(&s[..end]);
        self.buf.push_str("...");
        self.truncated = true;
        Ok(())
    }
}

struct TokenBucket {
    tokens: f64,
    burst: f64,
    refill_per_sec: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(burst: f64, refill_per_sec: f64, now: Instant) -> Self {
        Self {
            tokens: burst,
            burst,
            refill_per_sec,
            last_refill: now,
        }
    }

    fn take(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last_refill).as_secs_f64();
        if elapsed > 0.0 {
            self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.burst);
            self.last_refill = now;
        }
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

fn is_target_allowed(metadata: &Metadata<'_>, max_level: LevelFilter) -> bool {
    if metadata.level() > max_level {
        return false;
    }
    let root = metadata.target().split("::").next().unwrap_or("");
    !IGNORED_TARGETS.contains(&root)
}

struct FileLoggerState {
    file: Option<File>,
    total_written: u64,
    cap_notified: bool,
    hard_capped: bool,
    info_bucket: TokenBucket,
    warn_bucket: TokenBucket,
    error_bucket: TokenBucket,
    rate_dropped: u64,
    last_drop_notice: Instant,
    line_buf: String,
}

impl FileLoggerState {
    fn new(file: File) -> Self {
        let now = Instant::now();
        Self {
            file: Some(file),
            total_written: 0,
            cap_notified: false,
            hard_capped: false,
            info_bucket: TokenBucket::new(INFO_BURST, INFO_REFILL_PER_SEC, now),
            warn_bucket: TokenBucket::new(WARN_BURST, WARN_REFILL_PER_SEC, now),
            error_bucket: TokenBucket::new(ERROR_BURST, ERROR_REFILL_PER_SEC, now),
            rate_dropped: 0,
            last_drop_notice: now,
            line_buf: String::with_capacity(512),
        }
    }

    fn write_line_buf(&mut self, level: Level) {
        if self.hard_capped || self.file.is_none() {
            return;
        }
        if level != Level::Error {
            if self.total_written >= MAX_SESSION_BYTES {
                if !self.cap_notified {
                    self.cap_notified = true;
                    self.format_notice(
                        Level::Warn,
                        "session log write limit reached (10 MiB); suppressing non-error logs",
                    );
                    self.write_bytes_raw();
                }
                return;
            }
        } else if self.total_written >= MAX_SESSION_BYTES + ERROR_RESERVE_BYTES {
            self.hard_capped = true;
            self.file = None;
            return;
        }

        self.write_bytes_raw();
    }

    fn write_bytes_raw(&mut self) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let len = self.line_buf.len() as u64;
        if file.write_all(self.line_buf.as_bytes()).is_ok() {
            self.total_written = self.total_written.saturating_add(len);
        }
    }

    fn format_entry(&mut self, record: &Record<'_>) {
        self.line_buf.clear();
        let ts = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
        let level = record.level();
        if level == Level::Error {
            let _ = write!(&mut self.line_buf, "{ts} [{level}] {}: ", record.target());
        } else {
            let _ = write!(&mut self.line_buf, "{ts} [{level}] ");
        }
        let max = self.line_buf.len().saturating_add(MAX_LINE_BYTES);
        let mut bounded = BoundedStr {
            buf: &mut self.line_buf,
            max,
            truncated: false,
        };
        let _ = fmt::write(&mut bounded, *record.args());
        self.line_buf.push('\n');
    }

    fn format_notice(&mut self, level: Level, msg: &str) {
        self.line_buf.clear();
        let ts = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
        let _ = writeln!(&mut self.line_buf, "{ts} [{level}] {msg}");
    }

    fn flush_rate_dropped(&mut self, now: Instant) {
        if self.rate_dropped == 0 {
            return;
        }
        let count = self.rate_dropped;
        self.rate_dropped = 0;
        self.last_drop_notice = now;
        let level = if self.cap_notified {
            Level::Error
        } else {
            Level::Warn
        };
        self.line_buf.clear();
        let ts = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
        let _ = writeln!(
            &mut self.line_buf,
            "{ts} [{level}] rate-limited {count} log line(s)"
        );
        self.write_line_buf(level);
    }

    fn log_record(&mut self, record: &Record<'_>) {
        if self.hard_capped || self.file.is_none() {
            return;
        }

        let level = record.level();
        if level != Level::Error && self.cap_notified {
            return;
        }

        let now = Instant::now();
        let bucket = match level {
            Level::Error => &mut self.error_bucket,
            Level::Warn => &mut self.warn_bucket,
            _ => &mut self.info_bucket,
        };
        if !bucket.take(now) {
            if self.rate_dropped == 0 {
                self.last_drop_notice = now;
            }
            self.rate_dropped = self.rate_dropped.saturating_add(1);
            if now.saturating_duration_since(self.last_drop_notice) >= DROP_NOTICE_INTERVAL {
                self.flush_rate_dropped(now);
            }
            return;
        }

        if self.rate_dropped > 0
            && (level <= Level::Warn
                || now.saturating_duration_since(self.last_drop_notice) >= DROP_NOTICE_INTERVAL)
        {
            self.flush_rate_dropped(now);
        }

        self.format_entry(record);
        self.write_line_buf(level);
    }
}

struct FileLogger {
    max_level: LevelFilter,
    state: Mutex<FileLoggerState>,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        is_target_allowed(metadata, self.max_level)
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let Some(_guard) = LogGuard::enter() else {
            return;
        };
        let mut state = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.log_record(record);
    }

    fn flush(&self) {
        let Some(_guard) = LogGuard::enter() else {
            return;
        };
        let mut state = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let now = Instant::now();
        state.flush_rate_dropped(now);
    }
}

pub fn init_file_logger(path: PathBuf, filter_level: LevelFilter) -> bool {
    let Ok(file) = File::create(&path) else {
        return false;
    };
    let logger = FileLogger {
        max_level: filter_level,
        state: Mutex::new(FileLoggerState::new(file)),
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(filter_level);
        true
    } else {
        false
    }
}

pub fn init(debug_mode: bool, file_logging: bool) {
    let filter_level = if debug_mode {
        LevelFilter::Debug
    } else {
        LevelFilter::Info
    };

    log_impl::init(filter_level, file_logging);
}
