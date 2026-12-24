//! Unpacks a download. Formats come from the bytes, and every path stays inside the folder.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::error::{CoreError, CoreResult};
use crate::host::Host;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    SevenZip,
    /// RAR. Unpacked by UnRAR on Windows and macOS, and by an installed tool on Linux.
    Rar,
    /// A tar, optionally compressed. How Linux builds of a game usually arrive.
    Tar(TarCompression),
    /// An ISO 9660 or UDF disc image. Unpacked by 7-Zip on Linux, and by mounting it elsewhere.
    DiscImage,
    /// A `.dmg`, opened by macOS itself. Not recognised anywhere else.
    MacDiskImage,
    /// A `.pkg`, whose app is taken out without running it. Not recognised anywhere else.
    MacPackage,
    /// A plain file that is not an archive, such as a bare executable.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscFormat {
    Iso9660,
    /// Also a bridge disc carrying both: only UDF holds long names and files over 4 GiB.
    Udf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarCompression {
    None,
    Gzip,
    Xz,
    Zstd,
    Bzip2,
}

impl ArchiveKind {
    pub fn label(self) -> &'static str {
        match self {
            ArchiveKind::Zip => "zip",
            ArchiveKind::SevenZip => "7z",
            ArchiveKind::Rar => "rar",
            ArchiveKind::Tar(TarCompression::None) => "tar",
            ArchiveKind::Tar(TarCompression::Gzip) => "tar.gz",
            ArchiveKind::Tar(TarCompression::Xz) => "tar.xz",
            ArchiveKind::Tar(TarCompression::Zstd) => "tar.zst",
            ArchiveKind::Tar(TarCompression::Bzip2) => "tar.bz2",
            ArchiveKind::DiscImage => "disc image",
            ArchiveKind::MacDiskImage => "Mac disk image",
            ArchiveKind::MacPackage => "Mac installer package",
            ArchiveKind::None => "not an archive",
        }
    }
}

pub fn detect(path: &Path) -> CoreResult<ArchiveKind> {
    let mut file = File::open(path)?;
    if let Some(kind) = mac_container(&mut file)? {
        return Ok(kind);
    }
    let mut magic = [0u8; 8];
    let read = file.read(&mut magic)?;
    let kind = detect_bytes(&magic[..read]);
    if kind != ArchiveKind::None {
        return Ok(kind);
    }

    // A plain tar has no signature at offset zero; the `ustar` marker is at byte 257. Checked last.
    if file.seek(SeekFrom::Start(TAR_MAGIC_OFFSET)).is_ok() {
        let mut marker = [0u8; 5];
        if file.read_exact(&mut marker).is_ok() && &marker == b"ustar" {
            return Ok(ArchiveKind::Tar(TarCompression::None));
        }
    }

    if is_disc_image(&mut file)? {
        return Ok(ArchiveKind::DiscImage);
    }
    Ok(ArchiveKind::None)
}

const TAR_MAGIC_OFFSET: u64 = 257;

/// A disc's volume descriptors start at sector 16, one per 2 KiB sector.
const VOLUME_DESCRIPTORS_OFFSET: u64 = 0x8000;
const SECTOR: usize = 2048;
/// Enough sectors for a bridge disc's ISO descriptors, Joliet's and then UDF's.
const DESCRIPTOR_SECTORS: u64 = 16;

pub(crate) fn is_disc_image(file: &mut File) -> CoreResult<bool> {
    Ok(disc_format(file)?.is_some())
}

/// ISO 9660 names its descriptors `CD001`. A pure UDF disc has none, only `NSR02` or `NSR03`.
fn disc_format(file: &mut File) -> CoreResult<Option<DiscFormat>> {
    file.seek(SeekFrom::Start(VOLUME_DESCRIPTORS_OFFSET))?;
    let mut descriptors = Vec::new();
    Read::by_ref(file)
        .take(DESCRIPTOR_SECTORS * SECTOR as u64)
        .read_to_end(&mut descriptors)?;

    let ids: Vec<&[u8]> = descriptors
        .chunks(SECTOR)
        .filter_map(|sector| sector.get(1..6))
        .collect();
    let named = |id: &[u8]| ids.contains(&id);
    Ok(if named(b"NSR02") || named(b"NSR03") {
        Some(DiscFormat::Udf)
    } else {
        named(b"CD001").then_some(DiscFormat::Iso9660)
    })
}

/// A Mac's own formats. Looked for first, as a disk image can start like a compressed tar.
pub(crate) fn mac_container(file: &mut File) -> CoreResult<Option<ArchiveKind>> {
    if Host::current() != Host::Mac {
        return Ok(None);
    }
    let kind = crate::mac::container(file)?;
    file.seek(SeekFrom::Start(0))?;
    Ok(kind)
}

pub(crate) fn detect_bytes(magic: &[u8]) -> ArchiveKind {
    // Local file header, or an empty/spanned archive.
    if magic.starts_with(b"PK\x03\x04") || magic.starts_with(b"PK\x05\x06") {
        return ArchiveKind::Zip;
    }
    if magic.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return ArchiveKind::SevenZip;
    }
    // RAR 1.5-4.x and 5.x share this prefix, which is enough to identify the format.
    if magic.starts_with(b"Rar!\x1a\x07") {
        return ArchiveKind::Rar;
    }
    // Compression wrappers; the contents are assumed to be a tar.
    if magic.starts_with(&[0x1F, 0x8B]) {
        return ArchiveKind::Tar(TarCompression::Gzip);
    }
    if magic.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]) {
        return ArchiveKind::Tar(TarCompression::Xz);
    }
    if magic.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return ArchiveKind::Tar(TarCompression::Zstd);
    }
    if magic.starts_with(b"BZh") {
        return ArchiveKind::Tar(TarCompression::Bzip2);
    }
    ArchiveKind::None
}

/// The archive kind if it can unpack as it arrives. A 7z has its index last, a rar needs a tool.
pub fn streamable_kind(head: &[u8]) -> Option<ArchiveKind> {
    let marker = TAR_MAGIC_OFFSET as usize;
    match detect_bytes(head) {
        ArchiveKind::Zip => crate::zip_stream::is_streamable(head).then_some(ArchiveKind::Zip),
        kind @ ArchiveKind::Tar(_) => Some(kind),
        _ => (head.get(marker..marker + 5) == Some(&b"ustar"[..]))
            .then_some(ArchiveKind::Tar(TarCompression::None)),
    }
}

/// Unpacks a download as it arrives. Only a zip moves `mark`, so only a zip can resume.
pub fn unpack_stream<R: Read>(
    kind: ArchiveKind,
    reader: R,
    destination: &Path,
    cancel: &crate::download::Cancel,
    mark: &crate::zip_stream::ResumeMark,
) -> CoreResult<u64> {
    match kind {
        ArchiveKind::Zip => {
            crate::zip_stream::extract_stream_from(reader, destination, cancel, mark)
        }
        ArchiveKind::Tar(compression) => {
            unpack_tar(reader, destination, compression, |_| cancel.check())
        }
        other => Err(CoreError::CannotStream(format!(
            "a {} cannot be unpacked while it downloads",
            other.label()
        ))),
    }
}

/// Whether a download is a `.torrent` rather than the game, as the torrent provider answers.
pub fn is_torrent_metainfo(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut head = [0u8; 1024];
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    is_torrent_bytes(&head[..read])
}

pub(crate) fn is_torrent_bytes(head: &[u8]) -> bool {
    // Bencode has no magic number, but every torrent is one dictionary with an `info` key.
    head.first() == Some(&b'd') && head.windows(6).any(|w| w == b"4:info" || w == b"8:announ")
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ExtractProgress {
    pub entries_done: u64,
    pub entries_total: u64,
    pub bytes_written: u64,
    /// Total uncompressed size, when the format can tell us. Zero when unknown.
    pub bytes_total: u64,
}

impl ExtractProgress {
    /// By bytes where possible: one huge file would leave an entry count at zero.
    pub fn percent(&self) -> f64 {
        if self.bytes_total > 0 {
            return ((self.bytes_written as f64 / self.bytes_total as f64) * 100.0)
                .clamp(0.0, 100.0);
        }
        if self.entries_total == 0 {
            return 0.0;
        }
        ((self.entries_done as f64 / self.entries_total as f64) * 100.0).clamp(0.0, 100.0)
    }
}

/// Joins an entry path, `None` for absolute paths, drive prefixes and `..`, which are skipped.
pub fn safe_join(destination: &Path, entry: &str) -> Option<PathBuf> {
    // Archives use forward slashes, but a Windows-built one may contain backslashes.
    let normalised = entry.replace('\\', "/");
    let candidate = Path::new(&normalised);

    let mut out = destination.to_path_buf();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => out.push(part),
            // Anything else is either meaningless here or an escape attempt.
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }

    // Belt and braces: the result must still be under the destination.
    out.starts_with(destination).then_some(out)
}

/// Keeps only the executable bit: setuid and world write have no place in a game's files.
#[cfg(unix)]
pub(crate) fn set_mode(target: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;

    let executable = if mode & 0o111 != 0 { 0o111 } else { 0 };
    let _ = std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o644 | executable));
}

/// Sets the archive's mode. Zips from Windows carry none, so programs are told by their bytes.
#[cfg(unix)]
pub(crate) fn apply_mode(target: &Path, mode: Option<u32>) {
    match mode {
        Some(mode) if mode & 0o111 != 0 => set_mode(target, mode),
        _ if is_native_program(target) => set_mode(target, 0o755),
        Some(mode) => set_mode(target, mode),
        None => {}
    }
}

#[cfg(not(unix))]
pub(crate) fn apply_mode(_target: &Path, _mode: Option<u32>) {}

/// Whether a file is a program of this system or a script with a shebang.
#[cfg(unix)]
pub(crate) fn is_native_program(path: &Path) -> bool {
    let mut head = Vec::with_capacity(8);
    File::open(path)
        .and_then(|file| file.take(8).read_to_end(&mut head))
        .is_ok_and(|_| head.starts_with(b"#!") || runs_natively(Host::current(), &head))
}

/// Whether these first bytes are a program made for `host`.
#[cfg(unix)]
fn runs_natively(host: Host, head: &[u8]) -> bool {
    match host {
        Host::Mac => crate::mac::is_mach_o(head),
        _ => head.starts_with(&[0x7F, b'E', b'L', b'F']),
    }
}

/// Marks a program that lost its executable bit on the way here as runnable again.
pub fn make_runnable(program: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let runnable =
            std::fs::metadata(program).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0);
        if !runnable {
            apply_mode(program, None);
        }
    }
    #[cfg(not(unix))]
    let _ = program;
}

/// Whether a Unix mode marks a symbolic link, whose content is the path it points to.
fn is_link_mode(mode: u32) -> bool {
    mode & 0o170_000 == 0o120_000
}

/// Makes a folder below `destination`. A link in its way is replaced, never followed: an earlier
/// archive may have left one, and later entries win as they do in tar.
pub(crate) fn make_dir(destination: &Path, dir: &Path) -> std::io::Result<()> {
    if let Ok(below) = dir.strip_prefix(destination) {
        let mut step = destination.to_path_buf();
        for part in below {
            step.push(part);
            if step.is_symlink() {
                remove_link(&step)?;
            }
        }
    }
    std::fs::create_dir_all(dir)
}

/// Windows deletes a link to a folder as a folder.
fn remove_link(link: &Path) -> std::io::Result<()> {
    std::fs::remove_file(link).or_else(|e| std::fs::remove_dir(link).map_err(|_| e))
}

/// Creates a file to unpack into, with its folder, never writing through a link.
pub(crate) fn create_file(destination: &Path, path: &Path) -> std::io::Result<File> {
    if let Some(parent) = path.parent() {
        make_dir(destination, parent)?;
    }
    if path.is_symlink() {
        remove_link(path)?;
    }
    File::create(path)
}

/// Whether any step below `destination`, the last included, is a link.
pub(crate) fn passes_a_link(destination: &Path, path: &Path) -> bool {
    path.ancestors()
        .take_while(|step| *step != destination)
        .any(Path::is_symlink)
}

/// Readies a place to write to: a real folder, with nothing at its name.
fn clear_way(destination: &Path, target: &Path) -> bool {
    let folder = target.parent().unwrap_or(destination);
    if let Err(e) = make_dir(destination, folder) {
        tracing::warn!("could not make {}: {e}", folder.display());
        return false;
    }
    let _ = std::fs::remove_file(target);
    true
}

/// Takes `a/..` out of a link, leaving `..` only in front. Behind a folder that is itself a
/// link, the system would climb from that link's target, out of reach of [`resolve_link`].
fn tidy_link(link: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in link.components() {
        match component {
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Links, made last so no entry is written through one and Windows has something to copy.
#[derive(Default)]
pub(crate) struct Links {
    hard: Vec<(PathBuf, PathBuf)>,
    soft: Vec<(PathBuf, PathBuf)>,
}

impl Links {
    fn hard(&mut self, target: PathBuf, source: PathBuf) {
        self.hard.push((target, source));
    }

    fn soft(&mut self, target: PathBuf, link: PathBuf) {
        self.soft.push((target, link));
    }

    /// Settles an unpacked file by its mode: a link kept for later, or what it may do.
    pub(crate) fn file_or_link(&mut self, path: PathBuf, mode: Option<u32>) {
        match mode {
            Some(mode) if is_link_mode(mode) => self.soft_from_file(path),
            mode => apply_mode(&path, mode),
        }
    }

    /// Takes a link that was unpacked as a small file holding the path it points to.
    fn soft_from_file(&mut self, target: PathBuf) {
        const LONGEST: u64 = 4096;
        let short = std::fs::metadata(&target).is_ok_and(|meta| meta.len() <= LONGEST);
        match std::fs::read(&target) {
            Ok(text) if short && !text.is_empty() => {
                let link = String::from_utf8_lossy(&text).into_owned();
                self.soft(target, link.into());
            }
            _ => tracing::warn!("not a readable link: {}", target.display()),
        }
    }

    pub(crate) fn place(self, destination: &Path) {
        for (target, source) in self.hard {
            if passes_a_link(destination, &source) || !clear_way(destination, &target) {
                tracing::warn!("skipping link {}: unsafe", target.display());
                continue;
            }
            // The same bytes under a second name; a filesystem without links gets a copy.
            if std::fs::hard_link(&source, &target).is_err() {
                if let Err(e) = std::fs::copy(&source, &target) {
                    tracing::warn!("could not create {}: {e}", target.display());
                }
            }
        }
        for (target, link) in self.soft {
            // A relative link resolves against its own directory, not the destination root.
            let base = target.parent().unwrap_or(destination);
            let Some(resolved) = resolve_link(destination, base, &link) else {
                tracing::warn!(
                    "skipping link {} -> {}: it points outside the folder",
                    target.display(),
                    link.display()
                );
                continue;
            };
            if clear_way(destination, &target) {
                place_link(&tidy_link(&link), &resolved, &target);
            }
        }
    }
}

pub fn extract<F>(archive: &Path, destination: &Path, on_progress: F) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    extract_with(archive, destination, None, on_progress)
}

/// Unpacks an archive. The password is harmless when it turns out not to be needed.
pub fn extract_with<F>(
    archive: &Path,
    destination: &Path,
    password: Option<&str>,
    mut on_progress: F,
) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    std::fs::create_dir_all(destination)?;

    match detect(archive)? {
        ArchiveKind::Zip => extract_zip(archive, destination, password, &mut on_progress),
        ArchiveKind::SevenZip => extract_7z(archive, destination, password, &mut on_progress),
        ArchiveKind::Rar => {
            let written = extract_rar(archive, destination, password, &mut on_progress)?;
            // A link in it may lead out, whichever tool unpacked it.
            #[cfg(target_os = "macos")]
            drop_links_leaving(destination, destination)?;
            // Packed on Windows, it carries no modes for the tools to restore.
            #[cfg(unix)]
            make_writable(destination)?;
            Ok(written)
        }
        ArchiveKind::Tar(compression) => {
            extract_tar(archive, destination, compression, &mut on_progress)
        }
        ArchiveKind::DiscImage => extract_disc_image(archive, destination, &mut on_progress),
        #[cfg(target_os = "macos")]
        ArchiveKind::MacDiskImage => {
            crate::mac::extract_image(archive, destination, &mut on_progress)
        }
        #[cfg(target_os = "macos")]
        ArchiveKind::MacPackage => {
            crate::mac::extract_package(archive, destination, &mut on_progress)
        }
        _ => Err(CoreError::UnsupportedArchive {
            path: archive.display().to_string(),
        }),
    }
}

fn extract_zip<F>(
    archive: &Path,
    destination: &Path,
    password: Option<&str>,
    on_progress: &mut F,
) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    let file = BufReader::new(File::open(archive)?);
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| CoreError::Other(format!("could not read the zip archive: {e}")))?;

    // The central directory knows every uncompressed size, so progress can count bytes.
    let bytes_total: u64 = (0..zip.len())
        .filter_map(|i| zip.by_index_raw(i).ok().map(|e| e.size()))
        .sum();
    let entries_total = zip.len() as u64;
    let progress = |entries_done, bytes_written| ExtractProgress {
        entries_done,
        entries_total,
        bytes_written,
        bytes_total,
    };
    // At once, so the UI shows a real total before the first chunk lands.
    on_progress(progress(0, 0));

    let mut unpacker = Unpacker::new(destination);
    for index in 0..zip.len() {
        let done = index as u64;
        let mut entry = match password {
            Some(password) => zip.by_index_decrypt(index, password.as_bytes()),
            None => zip.by_index(index),
        }
        .map_err(|e| match e {
            zip::result::ZipError::UnsupportedArchive(zip::result::ZipError::PASSWORD_REQUIRED) => {
                password_needed()
            }
            e => CoreError::Other(format!("could not read archive entry: {e}")),
        })?;

        let Some(target) = entry
            .enclosed_name()
            .and_then(|name| safe_join(destination, &name.to_string_lossy()))
        else {
            tracing::warn!(
                "skipping unsafe archive entry: {}",
                entry.name().unwrap_or_default()
            );
            continue;
        };

        if entry.is_dir() {
            make_dir(destination, &target)?;
        } else {
            let mode = entry.unix_mode();
            unpacker.file(target, &mut entry, mode, |written| {
                on_progress(progress(done, written));
                CoreResult::Ok(())
            })?;
        }
        on_progress(progress(done + 1, unpacker.written));
    }
    Ok(unpacker.finish())
}

fn extract_7z<F>(
    archive: &Path,
    destination: &Path,
    password: Option<&str>,
    on_progress: &mut F,
) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    // Entry by entry: `decompress_file` reports nothing until it is done.
    let key = match password {
        Some(password) => sevenz_rust2::Password::from(password),
        None => sevenz_rust2::Password::empty(),
    };
    let mut reader = sevenz_rust2::ArchiveReader::open(archive, key)
        .map_err(|e| CoreError::Other(format!("could not read the 7z archive: {e}")))?;

    let files = &reader.archive().files;
    let entries_total = files.len() as u64;
    let bytes_total: u64 = files
        .iter()
        .filter(|f| f.has_stream())
        .map(|f| f.size())
        .sum();
    let progress = |entries_done, bytes_written| ExtractProgress {
        entries_done,
        entries_total,
        bytes_written,
        bytes_total,
    };
    on_progress(progress(0, 0));

    let mut entries_done = 0u64;
    let mut unpacker = Unpacker::new(destination);
    reader
        .for_each_entries(|entry, reader| {
            entries_done += 1;
            let Some(target) = unpacker.target(entry.name()) else {
                return Ok(true);
            };
            if entry.is_directory() {
                make_dir(destination, &target)?;
            } else {
                // 7-Zip keeps the Unix mode in the high half, and says so with this flag.
                const HAS_UNIX_MODE: u32 = 0x8000;
                let attributes = entry.windows_attributes();
                let mode = (attributes & HAS_UNIX_MODE != 0).then_some(attributes >> 16);
                unpacker.file(target, reader, mode, |written| {
                    on_progress(progress(entries_done, written));
                    Result::<_, sevenz_rust2::Error>::Ok(())
                })?;
            }
            on_progress(progress(entries_done, unpacker.written));
            Ok(true)
        })
        .map_err(|e| CoreError::Other(format!("could not extract the 7z archive: {e}")))?;
    Ok(unpacker.finish())
}

/// Writes entries below one folder, for every format unpacked in process.
struct Unpacker<'a> {
    destination: &'a Path,
    links: Links,
    buffer: Vec<u8>,
    written: u64,
}

impl<'a> Unpacker<'a> {
    fn new(destination: &'a Path) -> Self {
        Self {
            destination,
            links: Links::default(),
            buffer: vec![0u8; 256 * 1024],
            written: 0,
        }
    }

    /// Where an entry goes, or `None` for one that would leave the destination.
    fn target(&self, name: &str) -> Option<PathBuf> {
        let target = safe_join(self.destination, name);
        if target.is_none() {
            tracing::warn!("skipping unsafe archive entry: {name}");
        }
        target
    }

    /// Writes one file. `after_chunk` gets the total so far and can stop the unpack with an error.
    fn file<E: From<std::io::Error>>(
        &mut self,
        target: PathBuf,
        reader: &mut (impl Read + ?Sized),
        mode: Option<u32>,
        mut after_chunk: impl FnMut(u64) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut out = create_file(self.destination, &target)?;
        loop {
            let read = reader.read(&mut self.buffer)?;
            if read == 0 {
                break;
            }
            out.write_all(&self.buffer[..read])?;
            self.written += read as u64;
            after_chunk(self.written)?;
        }
        drop(out);
        self.links.file_or_link(target, mode);
        Ok(())
    }

    /// Makes the links found on the way and returns the bytes written.
    fn finish(self) -> u64 {
        self.links.place(self.destination);
        self.written
    }
}

/// Said plainly: a missing password otherwise reads as a broken download.
fn password_needed() -> CoreError {
    CoreError::Other(
        "this archive is password protected. Set the password in Settings, under Downloads, and \
         try again."
            .to_string(),
    )
}

/// Counts what passes through. Around the file, since the unpacked total is not known.
struct Counting<R> {
    inner: R,
    read: Arc<AtomicU64>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.read.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}

/// Unpack a tar file. Progress counts bytes read from the file, since a tar has no index.
fn extract_tar<F>(
    archive: &Path,
    destination: &Path,
    compression: TarCompression,
    on_progress: &mut F,
) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    let bytes_total = std::fs::metadata(archive)?.len();
    let consumed = Arc::new(AtomicU64::new(0));
    let file = Counting {
        inner: BufReader::new(File::open(archive)?),
        read: consumed.clone(),
    };
    unpack_tar(file, destination, compression, |entries_done| {
        on_progress(ExtractProgress {
            entries_done,
            entries_total: 0,
            bytes_written: consumed.load(Ordering::Relaxed),
            bytes_total,
        });
        Ok(())
    })
}

/// Unpacks a tar from any reader. `after_chunk` can stop it by returning an error.
fn unpack_tar<'a, R: Read + 'a>(
    reader: R,
    destination: &Path,
    compression: TarCompression,
    mut after_chunk: impl FnMut(u64) -> CoreResult<()>,
) -> CoreResult<u64> {
    let stream: Box<dyn Read + 'a> = match compression {
        TarCompression::None => Box::new(reader),
        TarCompression::Gzip => Box::new(flate2::read::MultiGzDecoder::new(reader)),
        TarCompression::Xz => Box::new(liblzma::read::XzDecoder::new(reader)),
        TarCompression::Bzip2 => Box::new(bzip2::read::MultiBzDecoder::new(reader)),
        TarCompression::Zstd => Box::new(
            zstd::stream::read::Decoder::new(reader)
                .map_err(|e| CoreError::Other(format!("could not read the zstd stream: {e}")))?,
        ),
    };

    let mut tar = tar::Archive::new(stream);
    // Ownership and timestamps mean nothing here; the executable bit is set explicitly below.
    tar.set_preserve_permissions(false);
    tar.set_preserve_mtime(false);
    after_chunk(0)?;

    let entries = tar
        .entries()
        .map_err(|e| CoreError::Other(format!("could not read the tar archive: {e}")))?;

    let mut entries_done = 0u64;
    let mut unpacker = Unpacker::new(destination);
    for entry in entries {
        // A bad first header means the compressed data was never a tar at all.
        let mut entry = entry.map_err(|e| match entries_done {
            0 => CoreError::CannotStream(format!("not a tar archive: {e}")),
            _ => CoreError::Other(format!("could not read a tar entry: {e}")),
        })?;
        let name = entry
            .path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();

        let Some(target) = unpacker.target(&name) else {
            entries_done += 1;
            continue;
        };

        let kind = entry.header().entry_type();
        if kind.is_dir() {
            make_dir(destination, &target)?;
        } else if kind.is_file() {
            // Without type bits, which a tar keeps elsewhere.
            let mode = entry.header().mode().ok().map(|mode| mode & 0o7777);
            unpacker.file(target, &mut entry, mode, |_| after_chunk(entries_done))?;
        } else if kind.is_symlink() || kind.is_hard_link() {
            let Ok(Some(link)) = entry.link_name() else {
                entries_done += 1;
                continue;
            };
            // A hard link names another entry, a symbolic one a path relative to itself.
            if kind.is_symlink() {
                unpacker.links.soft(target, link.into_owned());
            } else if let Some(source) = safe_join(destination, &link.to_string_lossy()) {
                unpacker.links.hard(target, source);
            } else {
                tracing::warn!("skipping link {name}: it points outside the folder");
            }
        } else {
            // Devices and fifos have no business in a game archive and need privileges.
            tracing::warn!("skipping {name}: not a file, directory or link");
        }

        entries_done += 1;
        after_chunk(entries_done)?;
    }
    Ok(unpacker.finish())
}

/// Resolves a link target without the disk. `..` is fine, leaving `destination` is not.
fn resolve_link(destination: &Path, base: &Path, link: &Path) -> Option<PathBuf> {
    let normalised = link.to_string_lossy().replace('\\', "/");

    let mut out = base.to_path_buf();
    for component in Path::new(&normalised).components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                // Never above the destination, whatever the archive claims.
                if out == destination || !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }

    out.starts_with(destination).then_some(out)
}

#[cfg(unix)]
fn place_link(link: &Path, _resolved: &Path, target: &Path) {
    // Recreated as written so the game sees the layout its archive described.
    if let Err(e) = std::os::unix::fs::symlink(link, target) {
        tracing::warn!("could not create link {}: {e}", target.display());
    }
}

/// On Windows, where creating a symlink needs elevated rights, copy the target instead.
#[cfg(not(unix))]
fn place_link(_link: &Path, resolved: &Path, target: &Path) {
    if let Err(e) = std::fs::copy(resolved, target) {
        tracing::warn!(
            "could not copy {} for link {}: {e}",
            resolved.display(),
            target.display()
        );
    }
}

/// Unpacks a RAR in-process with UnRAR: Windows and macOS have no tool that reads every one.
#[cfg(any(windows, target_os = "macos"))]
fn extract_rar<F>(
    archive: &Path,
    destination: &Path,
    password: Option<&str>,
    on_progress: &mut F,
) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    let expected = rar_unpacked_size(archive, password)
        .unwrap_or_else(|| std::fs::metadata(archive).map(|m| m.len()).unwrap_or(0));
    let (archive, target, password) = (
        archive.to_path_buf(),
        destination.to_path_buf(),
        password.map(str::to_string),
    );
    with_sampled_progress(destination, expected, on_progress, move || {
        unrar_into(&archive, &target, password.as_deref())
    })
}

#[cfg(any(windows, target_os = "macos", test))]
fn open_rar<'a>(archive: &'a Path, password: Option<&'a str>) -> unrar::Archive<'a> {
    match password {
        Some(password) => unrar::Archive::with_password(archive, password),
        None => unrar::Archive::new(archive),
    }
}

/// The total unpacked size. `None` when encrypted headers get no password.
#[cfg(any(windows, target_os = "macos", test))]
fn rar_unpacked_size(archive: &Path, password: Option<&str>) -> Option<u64> {
    let listing = open_rar(archive, password).open_for_listing().ok()?;
    listing
        .map(|entry| entry.ok().map(|e| e.unpacked_size))
        .sum()
}

/// Entry by entry rather than UnRAR's own paths, so every name goes through [`safe_join`].
#[cfg(any(windows, target_os = "macos", test))]
fn unrar_into(archive: &Path, destination: &Path, password: Option<&str>) -> CoreResult<()> {
    let mut cursor = open_rar(archive, password)
        .open_for_processing()
        .map_err(unrar_error)?;

    while let Some(header) = cursor.read_header().map_err(unrar_error)? {
        let entry = header.entry();
        let name = entry.filename.to_string_lossy().into_owned();
        cursor = match safe_join(destination, &name) {
            None => {
                tracing::warn!("skipping unsafe archive entry: {name}");
                header.skip()
            }
            Some(target) if entry.is_directory() => {
                make_dir(destination, &target)?;
                header.skip()
            }
            Some(target) => {
                // UnRAR writes the file itself, and says so when the way there is not clear.
                clear_way(destination, &target);
                header.extract_to(&target)
            }
        }
        .map_err(unrar_error)?;
    }
    Ok(())
}

#[cfg(any(windows, target_os = "macos", test))]
fn unrar_error(e: unrar::error::UnrarError) -> CoreError {
    use unrar::error::Code;
    match e.code {
        Code::MissingPassword | Code::BadPassword => password_needed(),
        _ => CoreError::Other(format!("could not unpack the rar archive: {e}")),
    }
}

/// External programs that can unpack a RAR, in order of preference.
#[cfg(not(any(windows, target_os = "macos")))]
const RAR_TOOLS: &[(&str, &[&str])] = &[
    ("unar", &["-force-overwrite", "-quiet", "-output-directory"]),
    ("7zz", &["x", "-y", "-o"]),
    ("7z", &["x", "-y", "-o"]),
    ("7za", &["x", "-y", "-o"]),
    ("unrar", &["x", "-y"]),
    ("bsdtar", &["-xf"]),
];

/// Tools that unpack into the working directory instead of taking an output flag.
#[cfg(not(any(windows, target_os = "macos")))]
const EXTRACTS_INTO_WORKING_DIR: &[&str] = &["unrar", "bsdtar"];

/// Every installed tool from [`RAR_TOOLS`]: Debian's `p7zip` is there but lacks the codec.
#[cfg(not(any(windows, target_os = "macos")))]
fn installed_rar_tools() -> Vec<(&'static str, &'static [&'static str])> {
    RAR_TOOLS
        .iter()
        .filter(|(name, _)| crate::runtime::find_program(name).is_some())
        .map(|(name, flags)| (*name, *flags))
        .collect()
}

/// What to install for RAR. `unar` first, since it needs no separate codec.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn rar_tool_hint() -> String {
    format!(
        "RAR archives need an external tool. Install unar, for example `{}`. The 7z in \
         Debian's and Ubuntu's p7zip package cannot read RAR on its own; its codec is the \
         separate p7zip-rar package.",
        crate::runtime::install_command("unar")
    )
}

/// Tries the installed RAR tools in turn. Each takes a password differently, so none is passed.
#[cfg(not(any(windows, target_os = "macos")))]
fn extract_rar<F>(
    archive: &Path,
    destination: &Path,
    _password: Option<&str>,
    on_progress: &mut F,
) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    let tools = installed_rar_tools();
    if tools.is_empty() {
        return Err(CoreError::Other(rar_tool_hint()));
    }

    // Every tool is tried: a codec-less p7zip found first must not hide an installed unar.
    let has_unar = tools.iter().any(|(name, _)| *name == "unar");
    let mut first_failure: Option<String> = None;
    for (tool, flags) in tools {
        match run_unpack_tool(tool, flags, archive, destination, on_progress) {
            Ok(written) => return Ok(written),
            Err(e) => {
                tracing::warn!(tool, error = %e, "RAR tool could not unpack the archive");
                first_failure.get_or_insert_with(|| e.to_string());
            }
        }
    }

    // A codec-less 7z only says "Unsupported Method", so name what to install.
    let reported = first_failure.unwrap_or_else(rar_tool_hint);
    Err(CoreError::Other(if has_unar {
        reported
    } else {
        format!("{reported}. {}", rar_tool_hint())
    }))
}

/// Unpacks with one named tool, a RAR or a disc image.
#[cfg(not(any(windows, target_os = "macos")))]
fn run_unpack_tool<F>(
    tool: &str,
    flags: &[&str],
    archive: &Path,
    destination: &Path,
    on_progress: &mut F,
) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    let program = crate::runtime::find_program(tool)
        .ok_or_else(|| CoreError::Other(format!("{tool} is not installed")))?;

    let mut command = std::process::Command::new(&program);
    // No stdin, so a tool that stops to ask fails instead of waiting forever.
    command.stdin(std::process::Stdio::null());
    for flag in flags {
        // The 7-Zip family joins the output directory to its flag with no separator.
        if *flag == "-o" {
            command.arg(format!("-o{}", destination.display()));
        } else {
            command.arg(flag);
        }
    }
    if tool == "unar" {
        command.arg(destination).arg(archive);
    } else if EXTRACTS_INTO_WORKING_DIR.contains(&tool) {
        command.arg(archive).current_dir(destination);
    } else {
        command.arg(archive);
    }

    tracing::info!(
        tool,
        ?archive,
        ?destination,
        "unpacking with an external tool"
    );

    // libarchive's RAR support is partial and can "succeed" with wrong files.
    if tool == "bsdtar" {
        tracing::warn!(
            "falling back to bsdtar for a RAR; install unar if this archive unpacks \
             incorrectly"
        );
    }

    // The compressed size stands in as a rough total.
    let expected = std::fs::metadata(archive).map(|m| m.len()).unwrap_or(0);
    let tool = tool.to_string();
    // Links from an earlier archive go first, so the tool cannot write through one.
    let root = destination.to_path_buf();
    drop_links_leaving(&root, &root)?;
    with_sampled_progress(destination, expected, on_progress, move || {
        let output = command
            .output()
            .map_err(|e| CoreError::Other(format!("could not run {tool}: {e}")))?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        // 7-Zip exits with 1 for a warning, such as padding after the end of a disc image.
        if tool.starts_with("7z") && output.status.code() == Some(1) {
            tracing::warn!(tool, warning = %stderr, "unpacked with warnings");
        } else if !output.status.success() {
            return Err(CoreError::Other(format!(
                "{tool} could not unpack the archive: {stderr}"
            )));
        }
        drop_links_leaving(&root, &root)
    })
}

/// Removes links below `dir` that lead out of `root`, as an external tool may have made them.
#[cfg(unix)]
pub(crate) fn drop_links_leaving(root: &Path, dir: &Path) -> CoreResult<()> {
    let real_root = root.canonicalize()?;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_symlink() {
            let inside = match path.canonicalize() {
                Ok(real) => real.starts_with(&real_root),
                // Dangling, so its text is all there is to go by.
                Err(_) => std::fs::read_link(&path).is_ok_and(|link| {
                    link == tidy_link(&link) && resolve_link(root, dir, &link).is_some()
                }),
            };
            if !inside {
                tracing::warn!(
                    "removing link {}: it points outside the folder",
                    path.display()
                );
                remove_link(&path)?;
            }
        } else if path.is_dir() {
            drop_links_leaving(root, &path)?;
        }
    }
    Ok(())
}

/// 7-Zip reads both formats. bsdtar and unar miss UDF, which most DVD-sized games use.
#[cfg(not(any(windows, target_os = "macos")))]
const DISC_IMAGE_TOOLS: &[&str] = &["7zz", "7z"];

#[cfg(not(any(windows, target_os = "macos")))]
fn disc_image_tool_hint() -> String {
    format!(
        "Disc images need 7-Zip. Install it, for example `{}`.",
        crate::runtime::install_command("7zip")
    )
}

/// Named, since 7-Zip guesses without an extension and may pick a bridge disc's ISO side.
#[cfg(not(any(windows, target_os = "macos")))]
fn extract_disc_image<F>(image: &Path, destination: &Path, on_progress: &mut F) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    let tool = DISC_IMAGE_TOOLS
        .iter()
        .copied()
        .find(|tool| crate::runtime::find_program(tool).is_some())
        .ok_or_else(|| CoreError::Other(disc_image_tool_hint()))?;
    let format = match disc_format(&mut File::open(image)?)? {
        Some(DiscFormat::Udf) => "-tudf",
        _ => "-tiso",
    };
    let written = run_unpack_tool(
        tool,
        &["x", "-y", format, "-o"],
        image,
        destination,
        on_progress,
    )?;
    make_writable(destination)?;
    Ok(written)
}

/// macOS opens discs and disk images alike.
#[cfg(target_os = "macos")]
fn extract_disc_image<F>(image: &Path, destination: &Path, on_progress: &mut F) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    crate::mac::extract_image(image, destination, on_progress)
}

/// Windows reads ISO and UDF itself, so the image is mounted and its files copied out.
#[cfg(windows)]
fn extract_disc_image<F>(image: &Path, destination: &Path, on_progress: &mut F) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    let mounted = MountedImage::mount(image)?;
    let expected = directory_size(&mounted.root).unwrap_or(0);
    let (source, target) = (mounted.root.clone(), destination.to_path_buf());
    let written = with_sampled_progress(destination, expected, on_progress, move || {
        copy_tree(&source, &target)
    })?;
    drop(mounted);
    make_writable(destination)?;
    Ok(written)
}

#[cfg(windows)]
fn copy_tree(source: &Path, destination: &Path) -> CoreResult<()> {
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// A mounted disc image, dismounted on drop unless the user had it mounted already.
#[cfg(windows)]
struct MountedImage {
    image: PathBuf,
    root: PathBuf,
    ours: bool,
}

#[cfg(windows)]
impl MountedImage {
    fn mount(image: &Path) -> CoreResult<Self> {
        // `-StorageType ISO` covers UDF and other extensions. The drive letter can lag.
        const SCRIPT: &str = "$ErrorActionPreference = 'Stop'
$image = Get-DiskImage -ImagePath $env:GAMEYFIN_IMAGE -StorageType ISO
$ours = -not $image.Attached
if ($ours) {
    $image = Mount-DiskImage -ImagePath $env:GAMEYFIN_IMAGE -StorageType ISO -Access ReadOnly -PassThru
}
$letter = ''
for ($i = 0; $i -lt 20 -and -not $letter; $i++) {
    $letter = ($image | Get-Volume).DriveLetter
    if (-not $letter) { Start-Sleep -Milliseconds 250 }
}
[string]$letter + ' ' + $ours";

        let image = std::path::absolute(image)?;
        let output = run_powershell(SCRIPT, &image).map_err(|e| {
            CoreError::Other(format!("Windows could not mount the disc image: {e}"))
        })?;
        let mut words = output.split_whitespace();
        let (letter, ours) = match (words.next(), words.next()) {
            (Some(letter), Some(ours)) => (letter, ours.eq_ignore_ascii_case("true")),
            // No letter: PowerShell printed only the flag.
            (Some(ours), None) => ("", ours.eq_ignore_ascii_case("true")),
            _ => ("", false),
        };
        let mounted = MountedImage {
            image,
            root: PathBuf::from(format!("{letter}:\\")),
            ours,
        };
        if letter.is_empty() {
            return Err(CoreError::Other(
                "Windows mounted the disc image without a drive letter".to_string(),
            ));
        }
        Ok(mounted)
    }
}

#[cfg(windows)]
impl Drop for MountedImage {
    fn drop(&mut self) {
        if !self.ours {
            return;
        }
        const SCRIPT: &str = "$ErrorActionPreference = 'Stop'
Dismount-DiskImage -ImagePath $env:GAMEYFIN_IMAGE -StorageType ISO | Out-Null";
        if let Err(e) = run_powershell(SCRIPT, &self.image) {
            tracing::warn!(image = ?self.image, error = %e, "could not dismount the disc image");
        }
    }
}

/// The image path goes in through the environment, so no quoting can turn it into code.
#[cfg(windows)]
fn run_powershell(script: &str, image: &Path) -> CoreResult<String> {
    use std::os::windows::process::CommandExt;

    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("GAMEYFIN_IMAGE", image)
        .creation_flags(crate::process::CREATE_NO_WINDOW)
        .output()?;
    if !output.status.success() {
        return Err(CoreError::Other(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// A disc marks everything read-only, which would stop patches, saves and uninstalling.
// Windows has only the one read-only flag, so clearing it grants nothing beyond the owner.
#[cfg_attr(windows, allow(clippy::permissions_set_readonly_false))]
pub(crate) fn make_writable(dir: &Path) -> CoreResult<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let meta = path.symlink_metadata()?;
        if meta.file_type().is_symlink() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.is_dir() {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            } else {
                apply_mode(&path, Some(meta.permissions().mode()));
            }
        }
        #[cfg(windows)]
        {
            let mut permissions = meta.permissions();
            permissions.set_readonly(false);
            std::fs::set_permissions(&path, permissions)?;
        }
        if meta.is_dir() {
            make_writable(&path)?;
        }
    }
    Ok(())
}

/// Runs a silent unpack on its own thread, sampling the destination's size meanwhile.
pub(crate) fn with_sampled_progress<F>(
    destination: &Path,
    expected: u64,
    on_progress: &mut F,
    work: impl FnOnce() -> CoreResult<()> + Send + 'static,
) -> CoreResult<u64>
where
    F: FnMut(ExtractProgress),
{
    let finished = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel::<ExtractProgress>();

    let sampler = {
        let finished = finished.clone();
        let destination = destination.to_path_buf();
        std::thread::spawn(move || {
            while !finished.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(400));
                let written = directory_size(&destination).unwrap_or(0);
                if tx
                    .send(ExtractProgress {
                        entries_done: 0,
                        entries_total: 0,
                        bytes_written: written,
                        bytes_total: expected,
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
    };

    let worker = std::thread::spawn(work);
    while !worker.is_finished() {
        if let Ok(progress) = rx.recv_timeout(Duration::from_millis(500)) {
            on_progress(progress);
        }
    }

    finished.store(true, Ordering::Relaxed);
    let _ = sampler.join();

    worker
        .join()
        .map_err(|_| CoreError::Other("the unpack stopped unexpectedly".to_string()))??;

    let written = directory_size(destination).unwrap_or(0);
    on_progress(ExtractProgress {
        entries_done: 1,
        entries_total: 1,
        bytes_written: written,
        bytes_total: written,
    });
    Ok(written)
}

/// Total size under a directory. Links are not followed: one may point at a parent.
pub fn directory_size(path: &Path) -> std::io::Result<u64> {
    let mut total = 0;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.path().symlink_metadata()?;
        if meta.is_dir() {
            total += directory_size(&entry.path()).unwrap_or(0);
        } else {
            total += meta.len();
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gameyfin-extract-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_zip_from_magic_bytes() {
        assert_eq!(detect_bytes(b"PK\x03\x04..."), ArchiveKind::Zip);
        assert_eq!(detect_bytes(b"PK\x05\x06"), ArchiveKind::Zip);
    }

    #[test]
    fn a_torrent_file_is_recognised() {
        // What the server's torrent provider actually answers with.
        assert!(is_torrent_bytes(
            b"d8:announce30:http://tracker.example/announce4:infod4:name7:Celestee"
        ));
        // Key order is only conventional, so `info` alone has to be enough.
        assert!(is_torrent_bytes(
            b"d10:created by7:Gameyfin4:infod6:lengthi9ee"
        ));
    }

    #[test]
    fn an_archive_is_not_mistaken_for_a_torrent() {
        assert!(!is_torrent_bytes(b"PK\x03\x04rest of a zip"));
        assert!(!is_torrent_bytes(&[]));
        // Starts like bencode but carries neither key.
        assert!(!is_torrent_bytes(b"deadbeef"));
    }

    #[test]
    fn detects_7z_from_magic_bytes() {
        assert_eq!(
            detect_bytes(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]),
            ArchiveKind::SevenZip
        );
    }

    #[test]
    fn detects_rar_by_signature() {
        // A game that arrives as a RAR with no file extension.
        assert_eq!(detect_bytes(b"Rar!\x1a\x07\x00"), ArchiveKind::Rar);
        // RAR 5 differs only after the shared prefix.
        assert_eq!(detect_bytes(b"Rar!\x1a\x07\x01\x00"), ArchiveKind::Rar);
    }

    fn rar_fixture(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("testdata")
                .join(name),
            &path,
        )
        .unwrap();
        path
    }

    #[test]
    fn unrar_unpacks_a_unicode_name() {
        let dir = scratch("rar-unicode");
        let archive = rar_fixture(&dir, "unicode.rar");
        let dest = dir.join("out");

        unrar_into(&archive, &dest, None).unwrap();
        assert!(dest.join("te…―st✌").is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unrar_uses_the_password_and_asks_for_one_plainly() {
        let dir = scratch("rar-crypted");
        let archive = rar_fixture(&dir, "crypted.rar");
        let dest = dir.join("out");

        let err = unrar_into(&archive, &dest, None).unwrap_err();
        assert!(err.to_string().contains("password protected"), "got {err}");

        unrar_into(&archive, &dest, Some("unrar")).unwrap();
        assert_eq!(
            std::fs::read_to_string(dest.join(".gitignore")).unwrap(),
            "target\nCargo.lock\n"
        );
        assert_eq!(rar_unpacked_size(&archive, Some("unrar")), Some(18));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sampled_progress_ends_at_what_was_written() {
        let dir = scratch("sampled");
        let file = dir.join("game.bin");
        let mut samples = Vec::new();

        let written = with_sampled_progress(&dir, 0, &mut |p| samples.push(p), move || {
            std::fs::write(file, vec![0u8; 64])?;
            Ok(())
        })
        .unwrap();
        assert_eq!(written, 64);
        assert_eq!(samples.last().unwrap().percent(), 100.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_relative_link_that_stays_inside_is_kept() {
        // `../lib/libfoo.so.1` is an ordinary shared-library link and must be allowed.
        let dest = Path::new("/games/celeste");
        assert_eq!(
            resolve_link(dest, &dest.join("bin"), Path::new("../lib/libfoo.so.1")),
            Some(PathBuf::from("/games/celeste/lib/libfoo.so.1"))
        );
        assert_eq!(
            resolve_link(dest, dest, Path::new("./libfoo.so.1.2.3")),
            Some(PathBuf::from("/games/celeste/libfoo.so.1.2.3"))
        );
    }

    /// A zip with the modes and links a Unix packer records.
    #[cfg(unix)]
    fn zip_with_modes(path: &Path, entries: &[(&str, &[u8], Option<u32>)]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, data, mode) in entries {
            let options = zip::write::SimpleFileOptions::default();
            match mode {
                Some(mode) if is_link_mode(*mode) => {
                    let link = std::str::from_utf8(data).unwrap();
                    zip.add_symlink(*name, link, options).unwrap();
                }
                Some(mode) => {
                    zip.start_file(*name, options.unix_permissions(*mode))
                        .unwrap();
                    std::io::Write::write_all(&mut zip, data).unwrap();
                }
                None => {
                    zip.start_file(*name, options).unwrap();
                    std::io::Write::write_all(&mut zip, data).unwrap();
                }
            }
        }
        zip.finish().unwrap();
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// How a program of the system the tests run on starts.
    #[cfg(unix)]
    const NATIVE: &[u8] = if cfg!(target_os = "macos") {
        &[0xCF, 0xFA, 0xED, 0xFE, 0x0C, 0, 0, 1]
    } else {
        b"\x7FELF\x02\x01\x01\0"
    };

    #[cfg(unix)]
    #[test]
    fn a_program_is_told_by_the_system_it_was_made_for() {
        let (elf, mach_o) = (b"\x7FELF\x02\x01\x01\0", b"\xCF\xFA\xED\xFE\x0C\0\0\x01");
        for (host, own, other) in [(Host::Linux, elf, mach_o), (Host::Mac, mach_o, elf)] {
            assert!(runs_natively(host, own), "{host:?}");
            assert!(!runs_natively(host, other), "{host:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_runnable_even_when_the_archive_carries_no_modes() {
        let dir = scratch("nomodes");
        for (name, data) in [
            ("game", NATIVE),
            ("start.sh", b"#!/bin/sh\n"),
            ("a.txt", b"hi"),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, data).unwrap();
            set_mode(&path, 0o644);
            apply_mode(&path, None);
        }
        assert_eq!(mode_of(&dir.join("game")), 0o755);
        assert_eq!(mode_of(&dir.join("start.sh")), 0o755);
        assert_eq!(mode_of(&dir.join("a.txt")), 0o644);

        set_mode(&dir.join("game"), 0o644);
        make_runnable(&dir.join("game"));
        assert_eq!(mode_of(&dir.join("game")), 0o755);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_zip_keeps_its_links_and_never_one_that_leaves_the_folder() {
        let dir = scratch("ziplinks");
        let (archive, out) = (dir.join("game.zip"), dir.join("out"));
        zip_with_modes(
            &archive,
            &[
                // Before its target, as an archive is free to order them.
                ("lib/libfoo.so", b"libfoo.so.1", Some(0o120_777)),
                ("lib/libfoo.so.1", b"library", Some(0o644)),
                ("escape", b"../../outside", Some(0o120_777)),
                ("game", NATIVE, None),
            ],
        );
        extract(&archive, &out, |_| {}).unwrap();

        let link = out.join("lib/libfoo.so");
        assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("libfoo.so.1"));
        assert_eq!(std::fs::read(&link).unwrap(), b"library");
        assert!(!out.join("escape").is_symlink());
        assert_eq!(mode_of(&out.join("game")), 0o755);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_7z_keeps_its_modes_and_links() {
        let dir = scratch("7zmodes");
        let (archive, out) = (dir.join("game.7z"), dir.join("out"));
        let mut writer = sevenz_rust2::ArchiveWriter::create(&archive).unwrap();
        for (name, data, mode) in [
            ("tool", &b"plain"[..], 0o100_755u32),
            ("notes.txt", b"plain", 0o100_644),
            ("link", b"tool", 0o120_777),
        ] {
            let mut entry = sevenz_rust2::ArchiveEntry::new_file(name);
            entry.has_windows_attributes = true;
            entry.windows_attributes = 0x8000 | (mode << 16);
            writer.push_archive_entry(entry, Some(data)).unwrap();
        }
        writer.finish().unwrap();
        extract(&archive, &out, |_| {}).unwrap();

        assert_eq!(mode_of(&out.join("tool")), 0o755);
        assert_eq!(mode_of(&out.join("notes.txt")), 0o644);
        assert_eq!(
            std::fs::read_link(out.join("link")).unwrap(),
            Path::new("tool")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    enum TarEntry {
        File(&'static str),
        Link(&'static str, &'static str),
        Hard(&'static str, &'static str),
    }

    #[cfg(unix)]
    fn tar_of(path: &Path, entries: &[TarEntry]) {
        let mut tar = tar::Builder::new(File::create(path).unwrap());
        for entry in entries {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(0);
            match entry {
                TarEntry::File(name) => {
                    header.set_size(3);
                    tar.append_data(&mut header, name, &b"new"[..]).unwrap();
                }
                TarEntry::Link(name, to) => {
                    header.set_entry_type(tar::EntryType::Symlink);
                    tar.append_link(&mut header, name, to).unwrap();
                }
                TarEntry::Hard(name, to) => {
                    header.set_entry_type(tar::EntryType::Link);
                    tar.append_link(&mut header, name, to).unwrap();
                }
            }
        }
        tar.finish().unwrap();
    }

    /// Unpacks each archive over the last, then checks that nothing reached past `a/b/out`.
    #[cfg(unix)]
    fn unpack_all(name: &str, archives: &[&[TarEntry]]) -> (PathBuf, PathBuf) {
        let dir = scratch(name);
        let out = dir.join("a/b/out");
        for entries in archives {
            let archive = dir.join("game.tar");
            tar_of(&archive, entries);
            extract(&archive, &out, |_| {}).unwrap();
            std::fs::remove_file(&archive).unwrap();
        }
        for (folder, only) in [
            (&dir, "a"),
            (&dir.join("a"), "b"),
            (&dir.join("a/b"), "out"),
        ] {
            let names: Vec<_> = std::fs::read_dir(folder)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(names, [only], "something was written outside");
        }
        (dir, out)
    }

    #[cfg(unix)]
    #[test]
    fn no_chain_of_links_leads_outside() {
        use TarEntry::{File, Hard, Link};
        // `r` is the folder itself, so climbing from behind it would leave.
        let climbs = || [Link("p/q/r", "../.."), Link("e", "p/q/r/../..")];
        let archives: [&[&[TarEntry]]; 5] = [
            &[&[Link("x", "."), Link("x/x/e", "../.."), File("e/f")]],
            &[&climbs(), &[File("e/f")]],
            // Made in one archive, climbed through by a link in the next.
            &[&[Link("x", ".")], &[Link("x/x/e", "../..")], &[File("e/f")]],
            // A relative link means another place under a name higher up.
            &[
                &[Link("p/q/l", "../..")],
                &[Hard("e", "p/q/l")],
                &[File("e/f")],
            ],
            &[&climbs(), &[Hard("copy", "e/secret")]],
        ];
        for (i, archives) in archives.iter().enumerate() {
            let (dir, out) = unpack_all(&format!("chain{i}"), archives);
            let real = out.canonicalize().unwrap();
            for link in ["e", "x/x/e", "p/q/r"] {
                if let Ok(target) = out.join(link).canonicalize() {
                    assert!(target.starts_with(&real), "{i}: {link} leads to {target:?}");
                }
            }
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_later_archive_replaces_links_instead_of_writing_through_them() {
        use TarEntry::{File, Link};
        let (dir, out) = unpack_all(
            "relink",
            &[
                &[File("old/a"), Link("lib", "old"), Link("f", "old/a")],
                &[File("lib/b"), File("f")],
            ],
        );
        assert!(!out.join("lib").is_symlink() && out.join("lib/b").is_file());
        assert!(!out.join("old/b").exists());
        assert!(!out.join("f").is_symlink());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn library_links_still_unpack_again_over_themselves() {
        use TarEntry::{File, Link};
        let tree = || {
            [
                File("lib/libfoo.so.1"),
                Link("lib/libfoo.so", "libfoo.so.1"),
                Link("lib64", "lib"),
                Link("bin/lib", "../lib"),
                Link("odd", "lib/../lib/libfoo.so.1"),
            ]
        };
        let (dir, out) = unpack_all("liblinks", &[&tree(), &tree()]);
        for name in [
            "lib/libfoo.so",
            "lib64/libfoo.so",
            "bin/lib/libfoo.so",
            "odd",
        ] {
            assert_eq!(std::fs::read(out.join(name)).unwrap(), b"new", "{name}");
        }
        assert!(out.join("lib64").is_symlink() && out.join("odd").is_symlink());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn links_an_external_tool_left_pointing_outside_are_removed() {
        use std::os::unix::fs::symlink;
        let dir = scratch("toollinks");
        let out = dir.join("out");
        std::fs::create_dir_all(out.join("sub")).unwrap();
        std::fs::write(out.join("sub/file"), b"x").unwrap();
        for (link, to) in [
            ("sub/up", "../.."),
            ("etc", "/etc"),
            ("gone", "../missing"),
            ("fine", "sub/file"),
            ("later", "sub/missing"),
        ] {
            symlink(to, out.join(link)).unwrap();
        }
        drop_links_leaving(&out, &out).unwrap();
        for gone in ["sub/up", "etc", "gone"] {
            assert!(!out.join(gone).is_symlink(), "{gone}");
        }
        assert!(out.join("fine").is_symlink() && out.join("later").is_symlink());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tar_hard_link_becomes_a_file() {
        let dir = scratch("hardlink");
        let (archive, out) = (dir.join("game.tar"), dir.join("out"));
        let mut tar = tar::Builder::new(File::create(&archive).unwrap());
        let mut header = tar::Header::new_gnu();
        header.set_size(4);
        header.set_mode(0o644);
        tar.append_data(&mut header, "data/one.pak", &b"data"[..])
            .unwrap();
        for (name, source) in [("copy/two.pak", "data/one.pak"), ("bad", "../../secret")] {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Link);
            header.set_size(0);
            tar.append_link(&mut header, name, source).unwrap();
        }
        tar.finish().unwrap();
        drop(tar);
        extract(&archive, &out, |_| {}).unwrap();

        assert_eq!(std::fs::read(out.join("copy/two.pak")).unwrap(), b"data");
        assert!(!out.join("bad").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_out_of_the_destination_is_refused() {
        let dest = Path::new("/games/celeste");
        assert_eq!(
            resolve_link(dest, dest, Path::new("../../etc/passwd")),
            None
        );
        assert_eq!(resolve_link(dest, dest, Path::new("/etc/passwd")), None);
        // One level up from the root is already outside, even without naming a target.
        assert_eq!(resolve_link(dest, dest, Path::new("..")), None);
    }

    #[test]
    fn detects_the_tar_wrappers() {
        assert_eq!(
            detect_bytes(&[0x1F, 0x8B, 0x08, 0x00]),
            ArchiveKind::Tar(TarCompression::Gzip)
        );
        assert_eq!(
            detect_bytes(&[0xFD, b'7', b'z', b'X', b'Z', 0x00]),
            ArchiveKind::Tar(TarCompression::Xz)
        );
        assert_eq!(
            detect_bytes(&[0x28, 0xB5, 0x2F, 0xFD, 0x00]),
            ArchiveKind::Tar(TarCompression::Zstd)
        );
        assert_eq!(
            detect_bytes(b"BZh9"),
            ArchiveKind::Tar(TarCompression::Bzip2)
        );
    }

    #[test]
    fn a_plain_tar_is_recognised_by_the_marker_inside_its_header() {
        // Nothing identifies a tar at offset zero, so the detector has to seek.
        let dir = scratch("tar-detect");
        let archive = dir.join("game.tar");
        {
            let mut builder = tar::Builder::new(File::create(&archive).unwrap());
            let mut header = tar::Header::new_gnu();
            header.set_size(5);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "readme.txt", &b"hello"[..])
                .unwrap();
            builder.finish().unwrap();
        }

        assert_eq!(
            detect(&archive).unwrap(),
            ArchiveKind::Tar(TarCompression::None)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn extracts_a_real_tar_gz_with_progress() {
        let dir = scratch("targz");
        let archive = dir.join("game.tar.gz");

        {
            let encoder = flate2::write::GzEncoder::new(
                File::create(&archive).unwrap(),
                flate2::Compression::default(),
            );
            let mut builder = tar::Builder::new(encoder);
            for (name, body) in [
                ("readme.txt", &b"hello"[..]),
                ("bin/game.sh", &b"binary"[..]),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                builder.append_data(&mut header, name, body).unwrap();
            }
            builder.into_inner().unwrap().finish().unwrap();
        }

        let dest = dir.join("out");
        let mut samples = Vec::new();
        let written = extract(&archive, &dest, |p| samples.push(p)).unwrap();

        assert_eq!(written, 11);
        assert_eq!(
            std::fs::read_to_string(dest.join("readme.txt")).unwrap(),
            "hello"
        );
        assert!(dest.join("bin/game.sh").exists());
        // Counted against the compressed file, whose total is known.
        assert_eq!(
            samples.first().unwrap().bytes_total,
            std::fs::metadata(&archive).unwrap().len()
        );
        assert_eq!(samples.last().unwrap().percent(), 100.0);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tar_entry_cannot_escape_the_destination() {
        let dir = scratch("tar-escape");
        let archive = dir.join("evil.tar");
        {
            let mut header = tar::Header::new_gnu();
            header.set_size(4);
            header.set_mode(0o644);
            // Written into the header, since the `tar` builder refuses to create such an entry.
            let name = b"../escaped.txt";
            header.as_mut_bytes()[..name.len()].copy_from_slice(name);
            header.set_cksum();

            let mut builder = tar::Builder::new(File::create(&archive).unwrap());
            builder.append(&header, &b"evil"[..]).unwrap();
            builder.finish().unwrap();
        }

        let dest = dir.join("out");
        extract(&archive, &dest, |_| {}).unwrap();
        assert!(!dir.join("escaped.txt").exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_executable_is_not_an_archive() {
        // A bare .exe download must be recognised as such, not mis-extracted.
        assert_eq!(detect_bytes(b"MZ\x90\x00"), ArchiveKind::None);
        assert_eq!(detect_bytes(b""), ArchiveKind::None);
    }

    #[test]
    fn safe_join_keeps_normal_paths() {
        let dest = Path::new("/games/celeste");
        assert_eq!(
            safe_join(dest, "bin/Celeste.exe"),
            Some(PathBuf::from("/games/celeste/bin/Celeste.exe"))
        );
    }

    #[test]
    fn safe_join_rejects_traversal() {
        let dest = Path::new("/games/celeste");
        assert_eq!(safe_join(dest, "../../etc/passwd"), None);
        assert_eq!(safe_join(dest, "a/../../../etc/passwd"), None);
    }

    #[test]
    fn safe_join_rejects_absolute_paths() {
        let dest = Path::new("/games/celeste");
        assert_eq!(safe_join(dest, "/etc/passwd"), None);
    }

    #[test]
    fn safe_join_normalises_windows_separators() {
        let dest = Path::new("/games/celeste");
        assert_eq!(
            safe_join(dest, "bin\\x64\\Celeste.exe"),
            Some(PathBuf::from("/games/celeste/bin/x64/Celeste.exe"))
        );
    }

    #[test]
    fn safe_join_ignores_current_dir_segments() {
        let dest = Path::new("/games/celeste");
        assert_eq!(
            safe_join(dest, "./bin/./Celeste.exe"),
            Some(PathBuf::from("/games/celeste/bin/Celeste.exe"))
        );
    }

    #[test]
    fn progress_prefers_bytes_over_entry_counts() {
        // One huge entry, so entry counts would read 0% throughout.
        let p = ExtractProgress {
            entries_done: 0,
            entries_total: 1,
            bytes_written: 512,
            bytes_total: 1024,
        };
        assert_eq!(p.percent(), 50.0);
    }

    #[test]
    fn progress_falls_back_to_entries_when_sizes_are_unknown() {
        let p = ExtractProgress {
            entries_done: 5,
            entries_total: 10,
            bytes_written: 0,
            bytes_total: 0,
        };
        assert_eq!(p.percent(), 50.0);
    }

    #[test]
    fn progress_percent_is_bounded() {
        assert_eq!(ExtractProgress::default().percent(), 0.0);

        let over = ExtractProgress {
            entries_done: 3,
            entries_total: 1,
            bytes_written: 2048,
            bytes_total: 1024,
        };
        assert_eq!(over.percent(), 100.0);
    }

    #[test]
    fn extracts_a_real_zip_with_progress() {
        let dir = scratch("zip");
        let archive = dir.join("game.zip");

        {
            let file = File::create(&archive).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            writer.start_file("readme.txt", options).unwrap();
            std::io::Write::write_all(&mut writer, b"hello").unwrap();
            writer.start_file("bin/game.exe", options).unwrap();
            std::io::Write::write_all(&mut writer, b"binary").unwrap();
            writer.finish().unwrap();
        }

        let dest = dir.join("out");
        let mut samples = Vec::new();
        let written = extract(&archive, &dest, |p| samples.push(p)).unwrap();

        assert_eq!(written, 11);
        // Progress must start from a known total, not appear only at the end.
        assert_eq!(samples.first().unwrap().bytes_total, 11);
        assert!(samples.len() > 1, "expected progress during extraction");
        assert_eq!(
            std::fs::read_to_string(dest.join("readme.txt")).unwrap(),
            "hello"
        );
        assert!(dest.join("bin/game.exe").exists());
        assert_eq!(samples.last().unwrap().percent(), 100.0);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_non_archive_is_reported_clearly() {
        let dir = scratch("plain");
        let file = dir.join("game.exe");
        std::fs::write(&file, b"MZ\x90\x00 not an archive").unwrap();

        let err = extract(&file, &dir.join("out"), |_| {}).unwrap_err();
        assert!(
            matches!(err, CoreError::UnsupportedArchive { .. }),
            "got {err:?}"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn directory_size_does_not_follow_a_link_that_loops() {
        // A link to its own parent is allowed, and following it would recurse forever.
        let dir = scratch("loop");
        std::fs::create_dir_all(dir.join("game")).unwrap();
        std::fs::write(dir.join("game/one.bin"), vec![0u8; 10]).unwrap();
        std::os::unix::fs::symlink("..", dir.join("game/up")).unwrap();

        assert!(directory_size(&dir).unwrap() < 1024);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn directory_size_sums_nested_files() {
        let dir = scratch("size");
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/one.bin"), vec![0u8; 100]).unwrap();
        std::fs::write(dir.join("a/b/two.bin"), vec![0u8; 50]).unwrap();

        assert_eq!(directory_size(&dir).unwrap(), 150);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bridge_disc_is_read_as_udf() {
        let dir = scratch("disc");
        let path = dir.join("game");
        for (ids, expected) in [
            (&[b"CD001", b"CD001"][..], Some(DiscFormat::Iso9660)),
            (&[b"BEA01", b"NSR03", b"TEA01"][..], Some(DiscFormat::Udf)),
            (
                &[b"CD001", b"CD001", b"BEA01", b"NSR02", b"TEA01"][..],
                Some(DiscFormat::Udf),
            ),
            (&[b"BEA01", b"TEA01"][..], None),
        ] {
            let mut data = vec![0u8; 0x8000 + 2048 * ids.len()];
            for (i, id) in ids.iter().enumerate() {
                let at = 0x8000 + 2048 * i + 1;
                data[at..at + 5].copy_from_slice(*id);
            }
            std::fs::write(&path, &data).unwrap();
            assert_eq!(
                disc_format(&mut File::open(&path).unwrap()).unwrap(),
                expected
            );
            let kind = detect(&path).unwrap();
            assert_eq!(
                kind == ArchiveKind::DiscImage,
                expected.is_some(),
                "{ids:?}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn files_from_a_disc_are_made_writable() {
        use std::os::unix::fs::PermissionsExt;

        let dir = scratch("readonly");
        std::fs::create_dir_all(dir.join("game/data")).unwrap();
        std::fs::write(dir.join("game/data/level.pak"), b"x").unwrap();
        std::fs::write(dir.join("game/start.sh"), b"x").unwrap();
        let mode = |path: &str, mode| {
            std::fs::set_permissions(dir.join(path), std::fs::Permissions::from_mode(mode)).unwrap()
        };
        mode("game/data/level.pak", 0o444);
        mode("game/start.sh", 0o555);
        mode("game/data", 0o555);
        mode("game", 0o555);

        make_writable(&dir).unwrap();
        let mode_of = |path: &str| {
            std::fs::metadata(dir.join(path))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode_of("game"), 0o755);
        assert_eq!(mode_of("game/data"), 0o755);
        assert_eq!(mode_of("game/data/level.pak"), 0o644);
        assert_eq!(mode_of("game/start.sh"), 0o755);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
