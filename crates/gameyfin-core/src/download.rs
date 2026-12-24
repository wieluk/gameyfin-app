//! Resumable HTTP downloads. Continued only with a strong `ETag` and a matching `206`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

use crate::checkpoint::{Checkpoint, UnpackPoint, FLUSH_INTERVAL};
use crate::error::{CoreError, CoreResult};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Progress {
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
    pub bytes_per_second: f64,
    /// The server can continue from where the transfer stops, so a pause loses nothing.
    pub resumable: bool,
}

impl Progress {
    pub fn fraction(&self) -> Option<f64> {
        let total = self.total_bytes?;
        (total > 0).then(|| (self.received_bytes as f64 / total as f64).clamp(0.0, 1.0))
    }
}

/// How a transfer started, which the caller may want to report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartMode {
    /// No usable partial file; transferring from zero.
    Fresh,
    /// Continued from a checkpoint via `206 Partial Content`.
    Resumed,
    /// A resume was attempted but the server sent the whole file, so it restarted.
    RestartedByServer,
}

#[derive(Debug, Clone)]
pub struct DownloadOutcome {
    pub path: PathBuf,
    pub bytes: u64,
    pub mode: StartMode,
}

/// Decides how to begin from a checkpoint and a probe. Pure, so testable without a network.
pub fn plan_start(
    checkpoint: Option<&Checkpoint>,
    current_etag: Option<&str>,
    partial_len: u64,
) -> u64 {
    match checkpoint {
        Some(cp) if partial_len > 0 && cp.is_resumable_against(current_etag) => partial_len,
        _ => 0,
    }
}

/// What a stopped download left behind, and so where the next attempt continues from.
struct Leftover {
    checkpoint: Option<Checkpoint>,
    /// Set when a zip unpacked part way can continue from the entry it stopped in.
    unpack_point: Option<UnpackPoint>,
    resume_from: u64,
}

async fn leftover(destination: &Path, unpack_into: Option<&Path>) -> Leftover {
    let partial_len = tokio::fs::metadata(destination)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    let mut checkpoint = Checkpoint::load(destination).await;
    let folder_kept = match unpack_into {
        Some(dir) => tokio::fs::try_exists(dir).await.unwrap_or(false),
        None => false,
    };
    // A zip unpacked part way continues from the entry it stopped in, if it can be told unchanged.
    let unpack_point = checkpoint
        .as_ref()
        .filter(|cp| folder_kept && cp.etag.is_some())
        .and_then(|cp| cp.unpack);
    let resume_from = match unpack_point {
        Some(point) => point.next_entry_at,
        None => {
            // The file is written before its sidecar, so it can be ahead after a crash.
            let file_checkpoint = checkpoint
                .as_mut()
                .filter(|cp| cp.unpack.is_none())
                .map(|cp| {
                    cp.reconcile(partial_len);
                    &*cp
                });
            plan_start(
                file_checkpoint,
                file_checkpoint.and_then(|c| c.etag.as_deref()),
                partial_len,
            )
        }
    };
    Leftover {
        checkpoint,
        unpack_point,
        resume_from,
    }
}

/// Where a stopped download will continue from, worked out as the next attempt will.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumePoint {
    pub at: u64,
    /// Whether an `ETag` lets the next attempt continue. `None` when nothing was saved.
    pub resumable: Option<bool>,
}

pub async fn resume_point(destination: &Path, unpack_into: Option<&Path>) -> ResumePoint {
    let left = leftover(destination, unpack_into).await;
    ResumePoint {
        at: left.resume_from,
        resumable: left.checkpoint.map(|cp| cp.etag.is_some()),
    }
}

/// Checks a `206` starts where we asked: another range would corrupt the file.
pub fn content_range_starts_at(header: &str, expected_start: u64) -> bool {
    // Format: `bytes <start>-<end>/<total>`
    header
        .trim()
        .strip_prefix("bytes ")
        .and_then(|rest| rest.split_once('/')?.0.split_once('-'))
        .is_some_and(|(start, _)| start.trim().parse() == Ok(expected_start))
}

/// Filename from `Content-Disposition`, preferring `filename*` for non-ASCII titles.
pub fn filename_from_disposition(header: &str) -> Option<String> {
    let field = |name: &str| {
        let value = &header[header.find(name)? + name.len()..];
        Some(value.split(';').next().unwrap_or_default().trim())
    };
    // `UTF-8''<percent-encoded>`
    if let Some((_charset, encoded)) = field("filename*=").and_then(|v| v.split_once("''")) {
        return Some(percent_decode(encoded));
    }
    let value = field("filename=")?.trim_matches('"');
    (!value.is_empty()).then(|| value.to_string())
}

fn percent_decode(value: &str) -> String {
    let mut out = Vec::with_capacity(value.len());
    let mut rest = value.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        let byte = tail
            .get(..2)
            .filter(|_| first == b'%')
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        out.push(byte.unwrap_or(first));
        rest = if byte.is_some() { &tail[2..] } else { tail };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Space available on the filesystem holding `path`, when it can be determined.
pub fn available_space(path: &Path) -> Option<u64> {
    disk_space(path).map(|space| space.available)
}

#[derive(Debug, Clone, Copy)]
pub struct DiskSpace {
    pub available: u64,
    pub total: u64,
}

/// The target folder may not exist yet, so its closest parent that does is asked about.
#[cfg(any(unix, windows))]
fn nearest_existing(path: &Path) -> Option<&Path> {
    path.ancestors().find(|path| path.exists())
}

/// Counts of blocks and their size, which macOS and Linux give different types.
#[cfg(unix)]
fn blocks(count: impl Into<u64>) -> u64 {
    count.into()
}

#[cfg(unix)]
pub fn disk_space(path: &Path) -> Option<DiskSpace> {
    use std::os::unix::ffi::OsStrExt;

    let path = std::ffi::CString::new(nearest_existing(path)?.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` is a valid NUL-terminated string; `stat` is read only after success.
    let stat = unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut stat) != 0 {
            return None;
        }
        stat
    };
    Some(DiskSpace {
        available: blocks(stat.f_bavail).saturating_mul(blocks(stat.f_frsize)),
        total: blocks(stat.f_blocks).saturating_mul(blocks(stat.f_frsize)),
    })
}

#[cfg(windows)]
pub fn disk_space(path: &Path) -> Option<DiskSpace> {
    use std::os::windows::ffi::OsStrExt;

    let path = nearest_existing(path)?.as_os_str();
    let wide: Vec<u16> = path.encode_wide().chain(Some(0)).collect();
    let mut space = DiskSpace {
        available: 0,
        total: 0,
    };

    // SAFETY: `wide` is NUL-terminated, and null is allowed for the out-param we skip.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut space.available,
            &mut space.total,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(space)
}

#[cfg(windows)]
extern "system" {
    fn GetDiskFreeSpaceExW(
        directory: *const u16,
        free_bytes_available_to_caller: *mut u64,
        total_number_of_bytes: *mut u64,
        total_number_of_free_bytes: *mut u64,
    ) -> i32;
}

#[cfg(not(any(unix, windows)))]
pub fn disk_space(_path: &Path) -> Option<DiskSpace> {
    // Callers treat `None` as "unknown" and skip the preflight rather than blocking.
    None
}

pub fn check_space(target: &Path, needed: u64) -> CoreResult<()> {
    let Some(available) = available_space(target) else {
        // Unknown is not the same as insufficient; let the transfer try.
        return Ok(());
    };
    if available < needed {
        return Err(CoreError::InsufficientSpace {
            path: target.display().to_string(),
            needed,
            available,
        });
    }
    Ok(())
}

/// A speed cap shared with running downloads, so a change applies on the next chunk.
#[derive(Debug, Clone, Default)]
pub struct RateLimit(Arc<AtomicU64>);

impl RateLimit {
    /// A limit in bytes per second. Zero means unlimited.
    pub fn new(bytes_per_second: u64) -> Self {
        Self(Arc::new(AtomicU64::new(bytes_per_second)))
    }

    pub fn set(&self, bytes_per_second: u64) {
        self.0.store(bytes_per_second, Ordering::Relaxed);
    }

    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// A cooperative stop: the loop flushes and checkpoints. After a cancel the caller discards it.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicU8>);

const RUNNING: u8 = 0;
const CANCELLED: u8 = 1;
const PAUSED: u8 = 2;

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(CANCELLED, Ordering::Relaxed);
    }

    /// Does not soften a cancel already asked for.
    pub fn pause(&self) {
        let _ = self
            .0
            .compare_exchange(RUNNING, PAUSED, Ordering::Relaxed, Ordering::Relaxed);
    }

    /// Whether the transfer was asked to stop, by a cancel or a pause.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed) != RUNNING
    }

    /// Fails once a stop was asked for, for loops that end on an error.
    pub(crate) fn check(&self) -> CoreResult<()> {
        if self.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        Ok(())
    }

    pub fn is_paused(&self) -> bool {
        self.0.load(Ordering::Relaxed) == PAUSED
    }

    /// The error a stopped transfer ends with.
    pub fn stop_error(&self) -> CoreError {
        if self.is_paused() {
            CoreError::Paused
        } else {
            CoreError::Cancelled
        }
    }
}

/// How often a transfer waiting on a stalled connection looks for a stop.
const STOP_POLL: Duration = Duration::from_millis(250);

enum Next<T> {
    Chunk(T),
    End,
    Stopped,
}

/// Paces a transfer by reading more slowly, so TCP backpressure really cuts the bandwidth.
#[derive(Debug)]
struct RateLimiter {
    limit: RateLimit,
    /// The limit the current budget was measured against, so a change is noticed.
    window_limit: u64,
    started: Instant,
    transferred: u64,
}

const MIN_DELAY: Duration = Duration::from_millis(2);

impl RateLimiter {
    /// A limiter with a fixed rate, to keep the pacing arithmetic testable without a shared handle.
    #[cfg(test)]
    fn new(bytes_per_second: u64) -> Self {
        Self::shared(RateLimit::new(bytes_per_second))
    }

    fn shared(limit: RateLimit) -> Self {
        Self {
            window_limit: limit.get(),
            limit,
            started: Instant::now(),
            transferred: 0,
        }
    }

    /// How long to wait after taking `bytes`. Delays below [`MIN_DELAY`] are skipped.
    fn delay_after(&mut self, bytes: u64) -> Option<Duration> {
        let current = self.limit.get();

        // A changed limit starts over, or a lowered cap would demand one enormous sleep.
        if current != self.window_limit {
            self.window_limit = current;
            self.started = Instant::now();
            self.transferred = 0;
        }

        if current == 0 {
            return None;
        }
        self.transferred += bytes;

        // Measured from the transfer's own start, so a burst is repaid over following chunks.
        let earned = Duration::from_secs_f64(self.transferred as f64 / current as f64);
        earned
            .checked_sub(self.started.elapsed())
            .filter(|delay| *delay >= MIN_DELAY)
    }
}

/// Turns received bytes into progress reports for one transfer.
struct Meter {
    started: Instant,
    baseline: u64,
    total_bytes: Option<u64>,
    resumable: bool,
}

impl Meter {
    fn at(&self, received_bytes: u64) -> Progress {
        let elapsed = self.started.elapsed().as_secs_f64();
        Progress {
            received_bytes,
            total_bytes: self.total_bytes,
            bytes_per_second: if elapsed > 0.0 {
                (received_bytes - self.baseline) as f64 / elapsed
            } else {
                0.0
            },
            resumable: self.resumable,
        }
    }
}

/// What a download produced: a file saved as sent, or a folder unpacked while it arrived.
#[derive(Debug, Clone)]
pub enum Outcome {
    File(DownloadOutcome),
    Unpacked { dir: PathBuf, bytes: u64 },
}

/// How much of a download is gathered before it goes to disk.
const WRITE_BUFFER: usize = 1024 * 1024;

/// Enough of a body to see a zip header, or a plain tar's `ustar` marker at byte 257.
const SNIFF_BYTES: usize = 262;

pub struct Downloader {
    http: reqwest::Client,
    /// Shared so the cap can be changed while a transfer is running.
    rate_limit: RateLimit,
    /// Shared so the transfer can be stopped from outside.
    cancel: Cancel,
}

impl Downloader {
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            http,
            rate_limit: RateLimit::default(),
            cancel: Cancel::default(),
        }
    }

    pub fn with_shared_rate_limit(mut self, limit: RateLimit) -> Self {
        self.rate_limit = limit;
        self
    }

    pub fn with_cancel(mut self, cancel: Cancel) -> Self {
        self.cancel = cancel;
        self
    }

    /// Transfers `url` into `destination`. `authorize` keeps this crate free of the caller's auth.
    pub async fn download<F, A>(
        &self,
        url: &str,
        destination: &Path,
        authorize: A,
        on_progress: F,
    ) -> CoreResult<DownloadOutcome>
    where
        F: FnMut(Progress) + Send,
        A: Fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder + Send + Sync,
    {
        match self
            .download_or_unpack(url, destination, None, authorize, on_progress)
            .await?
        {
            Outcome::File(outcome) => Ok(outcome),
            Outcome::Unpacked { .. } => unreachable!("nothing is unpacked without a folder for it"),
        }
    }

    /// As [`Self::download`], but a zip or tar is unpacked into `unpack_into` as it arrives.
    pub async fn download_or_unpack<F, A>(
        &self,
        url: &str,
        destination: &Path,
        unpack_into: Option<&Path>,
        authorize: A,
        mut on_progress: F,
    ) -> CoreResult<Outcome>
    where
        F: FnMut(Progress) + Send,
        A: Fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder + Send + Sync,
    {
        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        let Leftover {
            checkpoint,
            unpack_point,
            resume_from,
        } = leftover(destination, unpack_into).await;

        let mut request = authorize(self.http.get(url));
        if resume_from > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={resume_from}-"));
            // A changed file comes back whole instead of being continued.
            if let Some(etag) = checkpoint.as_ref().and_then(|c| c.etag.as_deref()) {
                request = request.header(reqwest::header::IF_RANGE, etag);
            }
        }

        let response = request.send().await?;
        // Nothing left to send: the last stop came right after the final byte.
        if response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE
            && unpack_point.is_none()
            && resume_from > 0
            && checkpoint.is_some_and(|cp| cp.total_bytes == Some(resume_from))
        {
            Checkpoint::clear(destination).await?;
            return Ok(Outcome::File(DownloadOutcome {
                path: destination.to_path_buf(),
                bytes: resume_from,
                mode: StartMode::Resumed,
            }));
        }
        let response = response.error_for_status()?;
        let status = response.status();
        let headers = response.headers().clone();
        let header = |name| headers.get(name).and_then(|v| v.to_str().ok());
        // Games come as octet streams. A sign-in page or an API's JSON is not the game.
        let content_type = header(reqwest::header::CONTENT_TYPE).unwrap_or_default();
        if content_type.starts_with("text/html") {
            return Err(CoreError::SignInRequired);
        }
        if content_type.starts_with("application/json") {
            return Err(CoreError::Other(
                "the server offers this game as a link, not a file".into(),
            ));
        }

        // A weak validator cannot vouch for a byte range.
        let etag = header(reqwest::header::ETAG)
            .filter(|v| !v.starts_with("W/"))
            .map(str::to_string);
        let accepts_ranges = status == reqwest::StatusCode::PARTIAL_CONTENT
            || header(reqwest::header::ACCEPT_RANGES)
                .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
        let resumable = etag.is_some() && accepts_ranges;
        let filename =
            header(reqwest::header::CONTENT_DISPOSITION).and_then(filename_from_disposition);

        let honoured = status == reqwest::StatusCode::PARTIAL_CONTENT
            && header(reqwest::header::CONTENT_RANGE)
                .is_some_and(|range| content_range_starts_at(range, resume_from));
        let (mode, mut written) = match resume_from {
            0 => (StartMode::Fresh, 0),
            _ if honoured => (StartMode::Resumed, resume_from),
            // The whole file, or a range we did not ask for: safer to start again.
            _ => (StartMode::RestartedByServer, 0),
        };

        // `Content-Length` counts only what is still to come.
        let total_bytes = response.content_length().map(|len| len + written);

        if let (Some(point), Some(dir), StartMode::Resumed) = (unpack_point, unpack_into, mode) {
            let checkpoint = Checkpoint::new(total_bytes, etag, filename);
            return self
                .unpack(
                    response.bytes_stream(),
                    destination,
                    dir,
                    crate::extract::ArchiveKind::Zip,
                    checkpoint,
                    Some(point),
                    &mut on_progress,
                )
                .await;
        }

        let mut stream = response.bytes_stream();
        let mut head = Vec::new();
        // A resumed transfer continues a file, so only a whole body is unpacked.
        // A disk image can start like a compressed tar, and is only told apart by its end.
        let is_image = filename
            .as_deref()
            .is_some_and(|name| crate::executable::has_extension(Path::new(name), "dmg"));
        if let Some(dir) = unpack_into.filter(|_| mode != StartMode::Resumed && !is_image) {
            let mut seen = 0;
            while seen < SNIFF_BYTES {
                match stream.next().await {
                    Some(Ok(chunk)) => {
                        seen += chunk.len();
                        head.push(chunk);
                    }
                    Some(Err(e)) => return Err(e.into()),
                    None => break,
                }
            }
            let first: Vec<u8> = head.iter().flatten().copied().take(SNIFF_BYTES).collect();
            if let Some(kind) = crate::extract::streamable_kind(&first) {
                let stream = futures_util::stream::iter(head.into_iter().map(Ok)).chain(stream);
                // Only a zip records where it can resume.
                let checkpoint = Checkpoint::new(
                    total_bytes,
                    etag.filter(|_| resumable && kind == crate::extract::ArchiveKind::Zip),
                    filename,
                );
                return self
                    .unpack(
                        stream,
                        destination,
                        dir,
                        kind,
                        checkpoint,
                        None,
                        &mut on_progress,
                    )
                    .await;
            }
        }
        // Whatever was sniffed is the start of the file.
        let mut stream = futures_util::stream::iter(head.into_iter().map(Ok)).chain(stream);

        let file = if written > 0 {
            let mut options = tokio::fs::OpenOptions::new();
            let mut f = options.write(true).open(destination).await?;
            // Discard anything past the resume point; it was never acknowledged.
            f.set_len(written).await?;
            f.seek(std::io::SeekFrom::End(0)).await?;
            f
        } else {
            tokio::fs::File::create(destination).await?
        };
        // Each write to a bare tokio file is a trip to the blocking pool, and chunks are a few KiB.
        let mut file = tokio::io::BufWriter::with_capacity(WRITE_BUFFER, file);

        let mut cp = Checkpoint::new(total_bytes, etag, filename);
        cp.received_bytes = written;

        // Before any bytes move, so even an immediate failure can be resumed from.
        cp.save(destination).await?;

        let meter = Meter {
            started: Instant::now(),
            baseline: written,
            total_bytes,
            resumable,
        };
        let mut last_flush = Instant::now();
        let mut limiter = RateLimiter::shared(self.rate_limit.clone());
        let pumped: CoreResult<()> = loop {
            let chunk = match self.next_unless_stopped(&mut stream).await {
                Next::Chunk(Ok(chunk)) => chunk,
                Next::Chunk(Err(e)) => break Err(e.into()),
                Next::End => break Ok(()),
                Next::Stopped => break Err(self.cancel.stop_error()),
            };
            if let Err(e) = file.write_all(&chunk).await {
                break Err(e.into());
            }
            written += chunk.len() as u64;
            on_progress(meter.at(written));
            if let Some(delay) = limiter.delay_after(chunk.len() as u64) {
                tokio::time::sleep(delay).await;
            }
            if last_flush.elapsed() >= FLUSH_INTERVAL {
                if let Err(e) = flush(&mut file, &mut cp, destination, written).await {
                    break Err(e);
                }
                last_flush = Instant::now();
            }
        };

        // Kept whatever happened: the periodic flush can be behind, and a next attempt resumes.
        let flushed = flush(&mut file, &mut cp, destination, written).await;
        if let (Err(_), Err(e)) = (&pumped, &flushed) {
            tracing::warn!("could not record download progress for {destination:?}: {e}");
        }
        pumped.and(flushed)?;
        drop(file);
        if let Some(expected) = total_bytes.filter(|expected| *expected != written) {
            return Err(CoreError::SizeMismatch {
                expected,
                actual: written,
            });
        }
        Checkpoint::clear(destination).await?;

        Ok(Outcome::File(DownloadOutcome {
            path: destination.to_path_buf(),
            bytes: written,
            mode,
        }))
    }

    /// The next chunk, polling for a stop meanwhile so a stalled connection still pauses promptly.
    async fn next_unless_stopped<S: futures_util::Stream + Unpin>(
        &self,
        stream: &mut S,
    ) -> Next<S::Item> {
        loop {
            if self.cancel.is_cancelled() {
                return Next::Stopped;
            }
            match tokio::time::timeout(STOP_POLL, stream.next()).await {
                Ok(Some(item)) => return Next::Chunk(item),
                Ok(None) => return Next::End,
                Err(_) => {}
            }
        }
    }

    /// Unpacks an archive as it downloads. Only a zip with an `ETag` can continue later.
    #[allow(clippy::too_many_arguments)]
    async fn unpack<S, F>(
        &self,
        mut stream: S,
        destination: &Path,
        dir: &Path,
        kind: crate::extract::ArchiveKind,
        mut checkpoint: Checkpoint,
        resume: Option<UnpackPoint>,
        on_progress: &mut F,
    ) -> CoreResult<Outcome>
    where
        S: futures_util::Stream<Item = reqwest::Result<bytes::Bytes>> + Unpin,
        F: FnMut(Progress),
    {
        if resume.is_none() {
            // Left by an earlier attempt that was saved as a file.
            let _ = tokio::fs::remove_file(destination).await;
            let _ = Checkpoint::clear(destination).await;
            if tokio::fs::try_exists(dir).await.unwrap_or(false) {
                tokio::fs::remove_dir_all(dir).await?;
            }
        }
        let resumable = checkpoint.etag.is_some();
        let start = resume.unwrap_or_default();
        let mark = crate::zip_stream::ResumeMark::new(start);
        let record = |checkpoint: &mut Checkpoint| {
            let point = mark.get();
            checkpoint.received_bytes = point.next_entry_at;
            checkpoint.unpack = Some(point);
        };

        let (chunks, receiver) = tokio::sync::mpsc::channel::<std::io::Result<bytes::Bytes>>(16);
        let unpacker = {
            let (dir, cancel, mark) = (dir.to_path_buf(), self.cancel.clone(), mark.clone());
            tokio::task::spawn_blocking(move || {
                let reader = ChunkReader {
                    chunks: receiver,
                    current: bytes::Bytes::new(),
                };
                crate::extract::unpack_stream(kind, reader, &dir, &cancel, &mark)
            })
        };

        // Recorded before any bytes move, so even an immediate failure can be resumed from.
        if resumable {
            record(&mut checkpoint);
            checkpoint.save(destination).await?;
        }

        let mut received = start.next_entry_at;
        let meter = Meter {
            started: Instant::now(),
            baseline: received,
            total_bytes: checkpoint.total_bytes,
            resumable,
        };
        let mut last_flush = Instant::now();
        let mut limiter = RateLimiter::shared(self.rate_limit.clone());
        let pumped: CoreResult<()> = loop {
            let chunk = match self.next_unless_stopped(&mut stream).await {
                Next::Chunk(Ok(chunk)) => chunk,
                Next::Chunk(Err(e)) => break Err(e.into()),
                Next::End => break Ok(()),
                Next::Stopped => break Err(self.cancel.stop_error()),
            };
            let len = chunk.len() as u64;
            // A closed channel means the unpacker stopped, and its own error says why.
            if chunks.send(Ok(chunk)).await.is_err() {
                break Ok(());
            }
            received += len;
            on_progress(meter.at(received));
            if let Some(delay) = limiter.delay_after(len) {
                tokio::time::sleep(delay).await;
            }
            if resumable && last_flush.elapsed() >= FLUSH_INTERVAL {
                record(&mut checkpoint);
                if let Err(e) = checkpoint.save(destination).await {
                    break Err(e);
                }
                last_flush = Instant::now();
            }
        };

        if let Err(e) = &pumped {
            let _ = chunks.send(Err(std::io::Error::other(e.to_string()))).await;
        }
        drop(chunks);
        let unpacked = unpacker
            .await
            .map_err(|e| CoreError::Other(format!("unpacking stopped unexpectedly: {e}")))?;

        let result = match (pumped, unpacked) {
            // The unpacker reports a pause as the cancel it saw.
            (Err(_), _) | (Ok(()), Err(_)) if self.cancel.is_cancelled() => {
                Err(self.cancel.stop_error())
            }
            (Err(e), _) | (Ok(()), Err(e)) => Err(e),
            (Ok(()), Ok(bytes)) => Ok(Outcome::Unpacked {
                dir: dir.to_path_buf(),
                bytes,
            }),
        };

        let keep = match &result {
            Ok(_) => {
                Checkpoint::clear(destination).await?;
                return result;
            }
            Err(CoreError::Paused) => true,
            Err(CoreError::Cancelled | CoreError::CannotStream(_)) => false,
            Err(_) => resumable,
        };
        if keep {
            if resumable {
                record(&mut checkpoint);
                if let Err(e) = checkpoint.save(destination).await {
                    tracing::warn!("could not record unpack progress for {destination:?}: {e}");
                }
            }
        } else {
            let _ = Checkpoint::clear(destination).await;
            if let Err(e) = tokio::fs::remove_dir_all(dir).await {
                tracing::warn!("could not remove the partly unpacked {dir:?}: {e}");
            }
        }
        result
    }
}

/// Hands downloaded chunks to the blocking unpacker. A closed channel is the end of the body.
struct ChunkReader {
    chunks: tokio::sync::mpsc::Receiver<std::io::Result<bytes::Bytes>>,
    current: bytes::Bytes,
}

impl std::io::Read for ChunkReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.current.is_empty() {
            match self.chunks.blocking_recv() {
                Some(chunk) => self.current = chunk?,
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.current.len());
        buf[..n].copy_from_slice(&self.current.split_to(n));
        Ok(n)
    }
}

/// Puts everything received on disk, then records how much that is.
async fn flush(
    file: &mut tokio::io::BufWriter<tokio::fs::File>,
    cp: &mut Checkpoint,
    destination: &Path,
    written: u64,
) -> CoreResult<()> {
    let flushed = file.flush().await;
    cp.received_bytes = written;
    cp.save(destination).await?;
    Ok(flushed?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_limit_takes_effect_on_a_running_transfer() {
        // A download already in flight must pick up a new cap.
        let limit = RateLimit::new(0);
        let mut limiter = RateLimiter::shared(limit.clone());
        assert_eq!(limiter.delay_after(10_000), None, "unlimited to begin with");

        limit.set(1_000);
        // The first chunk after a change opens a fresh window, so only the next is delayed.
        limiter.delay_after(10_000);
        assert!(
            limiter.delay_after(10_000).is_some(),
            "a newly applied cap must start pacing"
        );

        limit.set(0);
        assert_eq!(
            limiter.delay_after(10_000),
            None,
            "lifting the cap frees it"
        );
    }

    #[test]
    fn lowering_the_limit_does_not_demand_a_catch_up_sleep() {
        // Old bytes against a slower rate would make one huge sleep that looks frozen.
        let limit = RateLimit::new(10_000_000);
        let mut limiter = RateLimiter::shared(limit.clone());
        limiter.delay_after(5_000_000);

        limit.set(1_000);
        let delay = limiter.delay_after(1);
        assert!(
            delay.is_none_or(|d| d < Duration::from_secs(1)),
            "got {delay:?}"
        );
    }

    #[test]
    fn a_cancel_signal_is_visible_through_every_clone() {
        // The loop holds a clone, which must see a cancel through the registry's copy.
        let cancel = Cancel::new();
        let held_by_download = cancel.clone();
        assert!(!held_by_download.is_cancelled());
        cancel.cancel();
        assert!(held_by_download.is_cancelled());
    }

    #[test]
    fn a_rate_limiter_asks_for_no_delay_when_under_budget() {
        let mut limiter = RateLimiter::new(1_000_000);
        // One byte earns a microsecond of budget, too little to sleep for.
        assert!(limiter.delay_after(1).is_none());
    }

    #[test]
    fn a_rate_limiter_delays_once_ahead_of_budget() {
        let mut limiter = RateLimiter::new(1_000);
        // Ten seconds' worth of bytes taken at once must be paid back.
        let delay = limiter.delay_after(10_000).expect("a delay");
        assert!(delay.as_secs_f64() > 9.0, "got {delay:?}");
    }

    #[test]
    fn a_zero_limit_never_delays() {
        let mut limiter = RateLimiter::new(0);
        assert!(limiter.delay_after(1_000_000).is_none());
    }

    #[test]
    fn the_limit_is_measured_across_the_whole_transfer() {
        // The budget is cumulative, so later chunks repay a burst.
        let mut limiter = RateLimiter::new(1_000);
        let first = limiter.delay_after(2_000).expect("a delay");
        let second = limiter.delay_after(2_000).expect("a delay");
        assert!(
            second > first,
            "budget must accumulate: {first:?} then {second:?}"
        );
    }

    #[test]
    fn content_range_must_match_the_requested_offset() {
        assert!(content_range_starts_at("bytes 100-199/200", 100));
        assert!(!content_range_starts_at("bytes 0-199/200", 100));
        assert!(!content_range_starts_at("garbage", 100));
        assert!(!content_range_starts_at("bytes 100-199", 100));
    }

    #[test]
    fn plan_start_resumes_only_with_a_matching_validator() {
        let mut cp = Checkpoint::new(Some(100), Some("v1".into()), None);
        cp.received_bytes = 40;
        assert_eq!(plan_start(Some(&cp), Some("v1"), 40), 40);
        // ETag changed underneath us.
        assert_eq!(plan_start(Some(&cp), Some("v2"), 40), 0);
        // No checkpoint at all.
        assert_eq!(plan_start(None, None, 40), 0);
        // Checkpoint exists but nothing is on disk.
        assert_eq!(plan_start(Some(&cp), Some("v1"), 0), 0);
    }

    #[test]
    fn parses_a_plain_content_disposition() {
        assert_eq!(
            filename_from_disposition(r#"attachment; filename="Celeste.zip""#).as_deref(),
            Some("Celeste.zip")
        );
    }

    #[test]
    fn prefers_the_rfc5987_encoded_filename() {
        // Gameyfin sends both forms; the encoded one carries non-ASCII titles correctly.
        let header =
            "attachment; filename=\"Game Title.zip\"; filename*=utf-8''Game%E2%84%A2%20Title.zip";
        assert_eq!(
            filename_from_disposition(header).as_deref(),
            Some("Game™ Title.zip")
        );
    }

    #[test]
    fn malformed_disposition_yields_nothing() {
        assert_eq!(filename_from_disposition("attachment"), None);
        assert_eq!(filename_from_disposition(""), None);
    }

    #[test]
    fn available_space_is_reported_for_a_real_directory() {
        let space = disk_space(&std::env::temp_dir()).unwrap();
        assert!(space.available > 0, "expected a positive figure");
        assert!(space.total >= space.available);
    }

    #[test]
    fn space_check_rejects_an_impossible_download() {
        let err = check_space(&std::env::temp_dir(), u64::MAX / 2).unwrap_err();
        assert!(matches!(err, CoreError::InsufficientSpace { .. }));
    }

    #[test]
    fn space_check_passes_for_a_small_download() {
        check_space(&std::env::temp_dir(), 1024).unwrap();
    }
}
