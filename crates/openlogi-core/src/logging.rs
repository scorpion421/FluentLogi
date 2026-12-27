//! The `tracing` setup every FluentLogi process shares.
//!
//! Centralizes [`crate::env::LOG`] (`OPENLOGI_LOG`), [`crate::env::LOG_DEFAULT`],
//! live [`LogLevel`] runtime reloading, and lazy daily-rotated file output in
//! [`crate::paths::logs_dir`] so GUI, agent, and overlay share one filter owner
//! and create zero log files when [`LogLevel::Off`] is selected.

use tracing_subscriber::EnvFilter;

use crate::config::LogLevel;

/// The filter CLI tools and standalone helpers install: [`crate::env::LOG`]
/// when it is set and parses, otherwise [`crate::env::LOG_DEFAULT`].
#[must_use]
pub fn env_filter() -> EnvFilter {
    EnvFilter::try_from_env(crate::env::LOG)
        .unwrap_or_else(|_| EnvFilter::new(crate::env::LOG_DEFAULT))
}

/// Build the effective [`EnvFilter`] for a configured [`LogLevel`], honoring
/// an explicit [`crate::env::LOG`] environment override when present.
#[must_use]
pub fn filter_for_level(level: LogLevel) -> EnvFilter {
    EnvFilter::try_from_env(crate::env::LOG).unwrap_or_else(|_| EnvFilter::new(level.directive()))
}

/// Log to stderr through [`env_filter`] - the setup for CLI commands and test
/// mocks that keep no log file of their own.
///
/// # Panics
///
/// If a global `tracing` subscriber is already installed; call it once, first
/// thing in `main`.
pub fn init_stderr() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(env_filter())
        .init();
}

#[cfg(feature = "fs")]
mod process {
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, PoisonError};
    use std::time::{SystemTime, UNIX_EPOCH};

    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::Registry;
    use tracing_subscriber::fmt::MakeWriter;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::reload;
    use tracing_subscriber::util::SubscriberInitExt as _;

    use super::filter_for_level;
    use crate::config::LogLevel;

    /// Maximum daily/rolled log files retained per component (`desktop`, `agent`, `overlay`).
    const MAX_LOG_FILES: usize = 7;

    /// Maximum size of a single log file (`25 MiB`) before rolling `<component>.<YYYY-MM-DD>.log`
    /// into `<component>.<YYYY-MM-DD>.<NN>.log` so multi-day `Trace` captures remain bounded.
    const MAX_LOG_FILE_BYTES: u64 = 25 * 1024 * 1024;

    struct GlobalLogging {
        reload_handle: reload::Handle<EnvFilter, Registry>,
        writer: Option<SharedLogWriter>,
        level: AtomicU8,
    }

    static GLOBAL_LOGGING: OnceLock<GlobalLogging> = OnceLock::new();

    fn has_env_log_override() -> bool {
        std::env::var(crate::env::LOG).is_ok_and(|raw| {
            let trimmed = raw.trim();
            !trimmed.is_empty() && EnvFilter::try_new(trimmed).is_ok()
        })
    }

    fn env_override_allows_files() -> bool {
        std::env::var(crate::env::LOG).is_ok_and(|raw| {
            let trimmed = raw.trim();
            !trimmed.is_empty()
                && !trimmed.eq_ignore_ascii_case("off")
                && EnvFilter::try_new(trimmed).is_ok()
        })
    }

    fn should_write_files(level: LogLevel) -> bool {
        if has_env_log_override() {
            env_override_allows_files()
        } else {
            !level.is_off()
        }
    }

    #[derive(Default)]
    struct WriterState {
        open_date: Option<String>,
        file: Option<File>,
        written_bytes: u64,
    }

    struct LogWriterInner {
        dir: PathBuf,
        component: &'static str,
        max_file_bytes: u64,
        enabled: AtomicBool,
        state: Mutex<WriterState>,
    }

    #[derive(Clone)]
    pub(super) struct SharedLogWriter {
        inner: Arc<LogWriterInner>,
    }

    impl SharedLogWriter {
        pub(super) fn new(dir: PathBuf, component: &'static str, enabled: bool) -> Self {
            Self::with_max_bytes(dir, component, enabled, MAX_LOG_FILE_BYTES)
        }

        pub(super) fn with_max_bytes(
            dir: PathBuf,
            component: &'static str,
            enabled: bool,
            max_file_bytes: u64,
        ) -> Self {
            Self {
                inner: Arc::new(LogWriterInner {
                    dir,
                    component,
                    max_file_bytes: max_file_bytes.max(1),
                    enabled: AtomicBool::new(enabled),
                    state: Mutex::new(WriterState::default()),
                }),
            }
        }

        pub(super) fn set_enabled(&self, enabled: bool) {
            self.inner.enabled.store(enabled, Ordering::Release);
            if !enabled {
                let mut guard = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if let Some(mut file) = guard.file.take() {
                    let _ = file.flush();
                }
                guard.open_date = None;
                guard.written_bytes = 0;
            }
        }
    }

    pub(super) struct LogWriteGuard {
        inner: Arc<LogWriterInner>,
    }

    impl<'a> MakeWriter<'a> for SharedLogWriter {
        type Writer = LogWriteGuard;

        fn make_writer(&'a self) -> Self::Writer {
            LogWriteGuard {
                inner: Arc::clone(&self.inner),
            }
        }
    }

    impl Write for LogWriteGuard {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() || !self.inner.enabled.load(Ordering::Acquire) {
                return Ok(buf.len());
            }
            let today = utc_date_string(SystemTime::now());
            let mut guard = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !self.inner.enabled.load(Ordering::Acquire) {
                return Ok(buf.len());
            }
            let date_changed = guard.open_date.as_deref() != Some(today.as_str());
            let size_exceeded = !date_changed
                && guard.file.is_some()
                && guard.written_bytes >= self.inner.max_file_bytes;
            if guard.file.is_none() || date_changed || size_exceeded {
                fs::create_dir_all(&self.inner.dir)?;
                let active_path = self.inner.dir.join(format!("{}.{today}.log", self.inner.component));
                if size_exceeded {
                    if let Some(mut old_file) = guard.file.take() {
                        let _ = old_file.flush();
                    }
                    roll_oversized_log(&self.inner.dir, self.inner.component, &today, &active_path);
                } else if active_path.metadata().is_ok_and(|m| m.len() >= self.inner.max_file_bytes) {
                    roll_oversized_log(&self.inner.dir, self.inner.component, &today, &active_path);
                }
                let file = OpenOptions::new().create(true).append(true).open(&active_path)?;
                let initial_len = file.metadata().map_or(0, |m| m.len());
                guard.file = Some(file);
                guard.open_date = Some(today);
                guard.written_bytes = initial_len;
                prune_old_logs(&self.inner.dir, self.inner.component, MAX_LOG_FILES);
            }
            if let Some(file) = guard.file.as_mut() {
                file.write_all(buf)?;
                guard.written_bytes = guard.written_bytes.saturating_add(buf.len() as u64);
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            if !self.inner.enabled.load(Ordering::Acquire) {
                return Ok(());
            }
            let mut guard = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(file) = guard.file.as_mut() {
                file.flush()?;
            }
            Ok(())
        }
    }

    fn roll_oversized_log(dir: &Path, component: &str, today: &str, active_path: &Path) {
        if !active_path.exists() {
            return;
        }
        // Zero-padded `.01.log` .. `.99.log` sort strictly before `.log` in ASCII
        // (`'0' < 'l'`), so `prune_old_logs` always evicts older rolled segments
        // before newer ones and never evicts the live `<component>.<today>.log`.
        let target = (1..=99_u8)
            .map(|seq| dir.join(format!("{component}.{today}.{seq:02}.log")))
            .find(|candidate| !candidate.exists())
            .unwrap_or_else(|| dir.join(format!("{component}.{today}.99.log")));
        if fs::rename(active_path, &target).is_err() {
            let _ = OpenOptions::new().write(true).truncate(true).open(active_path);
        }
    }

    pub(super) fn prune_old_logs(dir: &Path, component: &str, keep: usize) {
        let prefix = format!("{component}.");
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut matched: Vec<(String, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                if !path.is_file() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_log = path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("log"));
                (name.starts_with(&prefix) && is_log).then_some((name, path))
            })
            .collect();
        if matched.len() <= keep {
            return;
        }
        matched.sort_by(|a, b| a.0.cmp(&b.0));
        let remove_count = matched.len().saturating_sub(keep);
        for (_, stale_path) in matched.into_iter().take(remove_count) {
            let _ = fs::remove_file(stale_path);
        }
    }

    /// Format a `SystemTime` as UTC `YYYY-MM-DD` using Howard Hinnant's
    /// civil-from-days algorithm without external date crates.
    #[must_use]
    pub(super) fn utc_date_string(now: SystemTime) -> String {
        let secs = now
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let z = secs / 86_400 + 719_468;
        let era = z / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = if m <= 2 { y + 1 } else { y };
        format!("{year:04}-{m:02}-{d:02}")
    }

    fn install_panic_hook(component: &'static str) {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            tracing::error!("{component} panicked: {info}");
            default_hook(info);
        }));
    }

    /// Install the reloadable `tracing` subscriber and lazy daily file writer
    /// (`<logs_dir>/<component>.<YYYY-MM-DD>.log`) for a long-running FluentLogi
    /// process (`"desktop"`, `"agent"`, or `"overlay"`).
    ///
    /// Safe to call once at process startup; subsequent calls update the active
    /// level via [`set_log_level`]. When `initial_level` is [`LogLevel::Off`]
    /// (and `OPENLOGI_LOG` is unset), no log directory or log file is created.
    pub fn init_process(component: &'static str, initial_level: LogLevel) {
        if GLOBAL_LOGGING.get().is_some() {
            set_log_level(initial_level);
            return;
        }
        let (filter_layer, reload_handle) = reload::Layer::new(filter_for_level(initial_level));
        let writer = crate::paths::logs_dir()
            .ok()
            .map(|dir| SharedLogWriter::new(dir, component, should_write_files(initial_level)));
        let file_layer = writer.clone().map(|w| {
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(w)
        });
        if tracing_subscriber::registry()
            .with(filter_layer)
            .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
            .with(file_layer)
            .try_init()
            .is_ok()
        {
            let _ = GLOBAL_LOGGING.set(GlobalLogging {
                reload_handle,
                writer,
                level: AtomicU8::new(initial_level.to_u8()),
            });
            install_panic_hook(component);
        }
    }

    /// Dynamically update the running process's [`LogLevel`].
    ///
    /// Switching to [`LogLevel::Off`] immediately rebuilds the tracing filter
    /// to `"off"` and closes any open log file handle; switching to an active
    /// level enables lazy daily file output in [`crate::paths::logs_dir`].
    pub fn set_log_level(level: LogLevel) {
        let Some(global) = GLOBAL_LOGGING.get() else {
            return;
        };
        global.level.store(level.to_u8(), Ordering::Release);
        if let Some(writer) = &global.writer {
            writer.set_enabled(should_write_files(level));
        }
        let _ = global
            .reload_handle
            .modify(|filter| *filter = filter_for_level(level));
    }

    /// Read the last [`LogLevel`] applied to this process.
    #[must_use]
    pub fn current_log_level() -> LogLevel {
        GLOBAL_LOGGING.get().map_or_else(LogLevel::default, |g| {
            LogLevel::from_u8(g.level.load(Ordering::Acquire))
        })
    }

    #[cfg(test)]
    mod tests {
        use std::time::Duration;

        use super::*;

        #[test]
        fn utc_date_formatting_matches_known_dates() {
            assert_eq!(utc_date_string(UNIX_EPOCH), "1970-01-01");
            // 2026-12-25 00:00:00 UTC = 20_813 days * 86_400 s = 1_798_156_800 (check exact day)
            let dec_25_2026 = UNIX_EPOCH + Duration::from_hours(499_488);
            assert_eq!(utc_date_string(dec_25_2026), "2026-12-25");
        }

        #[test]
        fn disabled_writer_creates_neither_directory_nor_log_files() {
            let root = tempfile::tempdir().expect("tempdir");
            let logs_dir = root.path().join("logs");
            let writer = SharedLogWriter::new(logs_dir.clone(), "desktop", false);
            let mut guard = writer.make_writer();
            guard
                .write_all(b"should never touch disk\n")
                .expect("write");
            guard.flush().expect("flush");
            assert!(
                !logs_dir.exists(),
                "LogLevel::Off must never create the logs directory or empty files"
            );

            // Enabling live creates the directory and writes on demand; disabling
            // again closes the file and stops further writes.
            writer.set_enabled(true);
            let mut guard = writer.make_writer();
            guard.write_all(b"active diagnostic line\n").expect("write");
            guard.flush().expect("flush");
            assert!(logs_dir.is_dir());

            let files: Vec<PathBuf> = fs::read_dir(&logs_dir)
                .expect("read logs_dir")
                .filter_map(Result::ok)
                .map(|e| e.path())
                .collect();
            assert_eq!(files.len(), 1);
            let content = fs::read_to_string(&files[0]).expect("read log");
            assert_eq!(content, "active diagnostic line\n");

            writer.set_enabled(false);
            let mut guard = writer.make_writer();
            guard.write_all(b"muted after off\n").expect("write");
            let content_after = fs::read_to_string(&files[0]).expect("read log");
            assert_eq!(content_after, "active diagnostic line\n");
        }

        #[test]
        fn prune_old_logs_retains_only_newest_max_files_for_matching_component() {
            let dir = tempfile::tempdir().expect("tempdir");
            for day in 1..=9 {
                let path = dir.path().join(format!("agent.2026-12-0{day}.log"));
                fs::write(path, b"entry").expect("write");
            }
            let other = dir.path().join("desktop.2026-12-01.log");
            fs::write(&other, b"keep other component").expect("write");

            prune_old_logs(dir.path(), "agent", 7);

            assert!(!dir.path().join("agent.2026-12-01.log").exists());
            assert!(!dir.path().join("agent.2026-12-02.log").exists());
            assert!(dir.path().join("agent.2026-12-03.log").exists());
            assert!(dir.path().join("agent.2026-12-09.log").exists());
            assert!(
                other.exists(),
                "pruning agent logs must not delete desktop logs"
            );
        }

        #[test]
        fn all_log_level_directives_parse_and_roll_oversized_files_safely() {
            for level in LogLevel::ALL {
                assert!(
                    EnvFilter::try_new(level.directive()).is_ok(),
                    "directive for {level:?} must parse as valid EnvFilter: {}",
                    level.directive()
                );
            }
            assert!(LogLevel::Trace.directive().contains("tarpc=error"));
            assert!(LogLevel::Debug.directive().contains("tarpc=error"));

            let dir = tempfile::tempdir().expect("tempdir");
            let logs_dir = dir.path().join("logs");
            let writer = SharedLogWriter::with_max_bytes(logs_dir.clone(), "overlay", true, 64);

            for idx in 0..10 {
                let mut guard = writer.make_writer();
                writeln!(guard, "trace line number {idx:02} with payload bytes").expect("write");
            }

            let mut names: Vec<String> = fs::read_dir(&logs_dir)
                .expect("read logs")
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            assert!(
                names.len() <= MAX_LOG_FILES,
                "pruning must cap total retained segments at {MAX_LOG_FILES}: {names:?}"
            );
            assert!(
                names.iter().any(|n| {
                    n.contains(".0")
                        && std::path::Path::new(n)
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("log"))
                }),
                "oversized active log must roll into numbered segment: {names:?}"
            );
            assert!(
                names.last().is_some_and(|n| !n.contains(".0")),
                "active <component>.<YYYY-MM-DD>.log must sort newest and stay retained: {names:?}"
            );
        }
    }
}

#[cfg(feature = "fs")]
pub use process::{current_log_level, init_process, set_log_level};
