//! Non-Steam shortcuts in Steam's binary `shortcuts.vdf`. Other launchers share the file, so it
//! is parsed into a generic tree and written back with only this app's entry changed.

use std::path::{Path, PathBuf};

/// One node of a VDF document. `Map` keeps insertion order: Steam indexes shortcuts by
/// position, so reordering silently reassigns entries.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Map(Vec<(String, Value)>),
    Str(String),
    Int(i32),
    /// A 64-bit value, kept only so documents containing one survive a round trip.
    Wide(u64),
}

impl Value {
    /// The nested map under `key`, if this is a map and that entry is one.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Map(entries) => entries
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    fn entries_mut(&mut self) -> Option<&mut Vec<(String, Value)>> {
        match self {
            Value::Map(entries) => Some(entries),
            _ => None,
        }
    }
}

mod tag {
    pub const MAP: u8 = 0x00;
    pub const STR: u8 = 0x01;
    pub const INT: u8 = 0x02;
    pub const WIDE_U64: u8 = 0x07;
    pub const END: u8 = 0x08;
}

#[derive(Debug, thiserror::Error)]
pub enum VdfError {
    #[error("unexpected end of file while reading {0}")]
    Truncated(&'static str),
    #[error("unknown value tag {0:#04x} at byte {1}")]
    UnknownTag(u8, usize),
    #[error("a key or string was not valid UTF-8")]
    NotUtf8,
}

/// Parses a VDF document. The top level is a map with no opening tag of its own, so this
/// reads until the input runs out rather than to a terminator.
pub fn parse(bytes: &[u8]) -> Result<Value, VdfError> {
    let mut cursor = 0usize;
    let mut entries = Vec::new();
    while cursor < bytes.len() {
        // Steam terminates the outermost map too; anything after it is padding.
        if bytes[cursor] == tag::END {
            break;
        }
        let (key, value) = read_entry(bytes, &mut cursor)?;
        entries.push((key, value));
    }
    Ok(Value::Map(entries))
}

fn read_entry(bytes: &[u8], cursor: &mut usize) -> Result<(String, Value), VdfError> {
    let tag = *bytes.get(*cursor).ok_or(VdfError::Truncated("a tag"))?;
    *cursor += 1;
    let key = read_cstring(bytes, cursor)?;

    let value = match tag {
        tag::MAP => read_map(bytes, cursor)?,
        tag::STR => Value::Str(read_cstring(bytes, cursor)?),
        tag::INT => Value::Int(read_i32(bytes, cursor)?),
        tag::WIDE_U64 => Value::Wide(read_u64(bytes, cursor)?),
        other => return Err(VdfError::UnknownTag(other, *cursor)),
    };
    Ok((key, value))
}

fn read_map(bytes: &[u8], cursor: &mut usize) -> Result<Value, VdfError> {
    let mut entries = Vec::new();
    loop {
        match bytes.get(*cursor) {
            None => return Err(VdfError::Truncated("a map")),
            Some(&tag::END) => {
                *cursor += 1;
                return Ok(Value::Map(entries));
            }
            Some(_) => {
                let (key, value) = read_entry(bytes, cursor)?;
                entries.push((key, value));
            }
        }
    }
}

fn read_cstring(bytes: &[u8], cursor: &mut usize) -> Result<String, VdfError> {
    let start = *cursor;
    let end = bytes[start..]
        .iter()
        .position(|&b| b == 0)
        .map(|offset| start + offset)
        .ok_or(VdfError::Truncated("a string"))?;
    *cursor = end + 1;
    // Steam writes UTF-8, but a hand-edited file need not be. Lossy rather than fatal:
    // one mangled title is better than refusing to read the user's whole library.
    Ok(String::from_utf8_lossy(&bytes[start..end]).into_owned())
}

fn read_i32(bytes: &[u8], cursor: &mut usize) -> Result<i32, VdfError> {
    let slice = bytes
        .get(*cursor..*cursor + 4)
        .ok_or(VdfError::Truncated("an integer"))?;
    *cursor += 4;
    Ok(i32::from_le_bytes(
        slice.try_into().expect("checked length"),
    ))
}

fn read_u64(bytes: &[u8], cursor: &mut usize) -> Result<u64, VdfError> {
    let slice = bytes
        .get(*cursor..*cursor + 8)
        .ok_or(VdfError::Truncated("a wide integer"))?;
    *cursor += 8;
    Ok(u64::from_le_bytes(
        slice.try_into().expect("checked length"),
    ))
}

pub fn serialize(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    if let Value::Map(entries) = value {
        for (key, child) in entries {
            write_entry(&mut out, key, child);
        }
    }
    // The outermost map is terminated too, matching what Steam writes.
    out.push(tag::END);
    out
}

fn write_entry(out: &mut Vec<u8>, key: &str, value: &Value) {
    match value {
        Value::Map(entries) => {
            out.push(tag::MAP);
            write_cstring(out, key);
            for (child_key, child) in entries {
                write_entry(out, child_key, child);
            }
            out.push(tag::END);
        }
        Value::Str(text) => {
            out.push(tag::STR);
            write_cstring(out, key);
            write_cstring(out, text);
        }
        Value::Int(number) => {
            out.push(tag::INT);
            write_cstring(out, key);
            out.extend_from_slice(&number.to_le_bytes());
        }
        Value::Wide(number) => {
            out.push(tag::WIDE_U64);
            write_cstring(out, key);
            out.extend_from_slice(&number.to_le_bytes());
        }
    }
}

fn write_cstring(out: &mut Vec<u8>, text: &str) {
    // A NUL inside the text would terminate the field early and shift every byte after
    // it, so it is dropped rather than written.
    out.extend(text.bytes().filter(|&b| b != 0));
    out.push(0);
}

/// A non-Steam game as this app writes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Shortcut {
    pub app_name: String,
    /// The program Steam runs. Stored quoted, which is what Steam itself writes.
    pub exe: String,
    pub start_dir: String,
    pub icon: String,
    pub launch_options: String,
    /// Marks the entry as ours, so it can be found again to update or remove.
    pub tags: Vec<String>,
}

/// The tag written on every shortcut this app creates, so ours can be told from the user's
/// hand-made entries.
pub const OWNER_TAG: &str = "Gameyfin";

impl Shortcut {
    /// The id Steam derives for a non-Steam game: CRC-32 of exe and name with the top bit
    /// set. Computed here because it names the artwork files and identifies our own entry.
    pub fn app_id(&self) -> u32 {
        let mut hasher = Crc32::new();
        hasher.update(self.exe.as_bytes());
        hasher.update(self.app_name.as_bytes());
        hasher.finish() | 0x8000_0000
    }

    fn to_value(&self, existing: Option<&Value>) -> Value {
        // Start from the existing entry so fields Steam maintains, like LastPlayTime and artwork,
        // survive each write.
        let mut entries: Vec<(String, Value)> = match existing {
            Some(Value::Map(current)) => current.clone(),
            _ => Vec::new(),
        };

        let tags = Value::Map(
            self.tags
                .iter()
                .enumerate()
                .map(|(i, tag)| (i.to_string(), Value::Str(tag.clone())))
                .collect(),
        );

        // `appid` is stored as a signed 32-bit value; the top bit we set above makes it
        // negative, which is exactly what Steam writes.
        set(&mut entries, "appid", Value::Int(self.app_id() as i32));
        set(&mut entries, "AppName", Value::Str(self.app_name.clone()));
        set(&mut entries, "Exe", Value::Str(self.exe.clone()));
        set(&mut entries, "StartDir", Value::Str(self.start_dir.clone()));
        // An icon the user chose in Steam wins over ours.
        let icon_is_unset = entries
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("icon"))
            .and_then(|(_, v)| v.as_str())
            .is_none_or(str::is_empty);
        if icon_is_unset {
            set(&mut entries, "icon", Value::Str(self.icon.clone()));
        }
        set(
            &mut entries,
            "LaunchOptions",
            Value::Str(self.launch_options.clone()),
        );
        set(&mut entries, "tags", tags);

        // Defaults only for a new entry: overwriting these would undo deliberate choices
        // the user made in Steam's own interface.
        if existing.is_none() {
            set(&mut entries, "ShortcutPath", Value::Str(String::new()));
            set(&mut entries, "IsHidden", Value::Int(0));
            set(&mut entries, "AllowDesktopConfig", Value::Int(1));
            set(&mut entries, "AllowOverlay", Value::Int(1));
            set(&mut entries, "OpenVR", Value::Int(0));
            set(&mut entries, "Devkit", Value::Int(0));
            set(&mut entries, "DevkitGameID", Value::Str(String::new()));
            set(&mut entries, "DevkitOverrideAppID", Value::Int(0));
            set(&mut entries, "LastPlayTime", Value::Int(0));
            set(&mut entries, "FlatpakAppID", Value::Str(String::new()));
        }

        Value::Map(entries)
    }
}

/// Insert or replace a key, matched case-insensitively, since Steam varies the
/// capitalisation between versions (`appid` vs `Appid`).
fn set(entries: &mut Vec<(String, Value)>, key: &str, value: Value) {
    match entries
        .iter_mut()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
    {
        Some((_, slot)) => *slot = value,
        None => entries.push((key.to_string(), value)),
    }
}

/// Adds or updates one shortcut, matched by app id, so running it twice for a game updates
/// the entry rather than adding a duplicate.
pub fn upsert(document: &mut Value, shortcut: &Shortcut) {
    let list = shortcuts_map(document);
    let target = shortcut.app_id() as i32;

    let existing = list
        .iter()
        .position(|(_, entry)| matches!(entry.get("appid"), Some(Value::Int(id)) if *id == target));

    match existing {
        Some(index) => {
            let updated = shortcut.to_value(Some(&list[index].1));
            list[index].1 = updated;
        }
        None => {
            // Steam keys entries by their index as a string; the next free one is the
            // current length, since the list is always contiguous.
            let key = list.len().to_string();
            list.push((key, shortcut.to_value(None)));
        }
    }
}

/// Remove a shortcut by app id. True when one was there.
pub fn remove(document: &mut Value, app_id: u32) -> bool {
    let list = shortcuts_map(document);
    let target = app_id as i32;
    let Some(index) = list
        .iter()
        .position(|(_, entry)| matches!(entry.get("appid"), Some(Value::Int(id)) if *id == target))
    else {
        return false;
    };
    list.remove(index);
    // Steam reads the list by index, so the keys have to stay contiguous; leaving a hole
    // makes every entry after it invisible.
    for (position, (key, _)) in list.iter_mut().enumerate() {
        *key = position.to_string();
    }
    true
}

pub fn names(document: &Value) -> Vec<String> {
    let Some(Value::Map(list)) = document.get("shortcuts") else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|(_, entry)| entry.get("AppName").and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

fn shortcuts_map(document: &mut Value) -> &mut Vec<(String, Value)> {
    let entries = document
        .entries_mut()
        .expect("a parsed document is always a map");

    if !entries
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("shortcuts"))
    {
        entries.push(("shortcuts".to_string(), Value::Map(Vec::new())));
    }

    entries
        .iter_mut()
        .find(|(k, _)| k.eq_ignore_ascii_case("shortcuts"))
        .and_then(|(_, value)| value.entries_mut())
        .expect("just ensured it is a map")
}

/// Where Steam might be on Linux, relative to home. The Flatpak path is listed because that
/// install keeps `userdata` inside its sandbox and has no native path at all.
#[cfg(not(windows))]
const STEAM_ROOTS: [&str; 4] = [
    ".local/share/Steam",
    ".steam/steam",
    ".steam/root",
    ".var/app/com.valvesoftware.Steam/data/Steam",
];

/// Every folder Steam might be installed in, most likely first.
#[cfg(not(windows))]
fn roots(home: &Path) -> Vec<PathBuf> {
    STEAM_ROOTS.iter().map(|root| home.join(root)).collect()
}

/// Windows Steam lives outside the profile, wherever its installer was pointed.
#[cfg(windows)]
fn roots(_home: &Path) -> Vec<PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    distinct_roots(
        [
            crate::registry::string(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
            crate::registry::string(
                HKEY_LOCAL_MACHINE,
                r"SOFTWARE\WOW6432Node\Valve\Steam",
                "InstallPath",
            ),
            Some(r"C:\Program Files (x86)\Steam".to_string()),
        ]
        .into_iter()
        .flatten(),
    )
}

/// `SteamPath` is written lower case with forward slashes, so the same folder arrives spelled
/// several ways and is compared the way Windows would.
#[cfg(any(windows, test))]
fn distinct_roots(candidates: impl IntoIterator<Item = String>) -> Vec<PathBuf> {
    let mut seen = Vec::new();
    let mut roots = Vec::new();
    for candidate in candidates {
        let path = candidate.trim().replace('/', "\\");
        let path = path.trim_end_matches('\\');
        if path.is_empty() {
            continue;
        }
        let key = path.to_lowercase();
        if !seen.contains(&key) {
            seen.push(key);
            roots.push(PathBuf::from(path));
        }
    }
    roots
}

/// Every `shortcuts.vdf` under `home`, one per Steam account, since a shared machine has
/// one each and the game should reach all of them.
pub fn shortcut_files(home: &Path) -> Vec<PathBuf> {
    shortcut_files_in(roots(home))
}

fn shortcut_files_in(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    // Steam links its own folders to each other, so the same account turns up more than once.
    let mut seen = Vec::new();
    for root in roots {
        let userdata = root.join("userdata");
        let Ok(accounts) = std::fs::read_dir(&userdata) else {
            continue;
        };
        for account in accounts.flatten() {
            // `userdata/0` is Steam's placeholder for "no account", not a real profile.
            if account.file_name() == "0" {
                continue;
            }
            let config = account.path().join("config");
            if !config.is_dir() {
                continue;
            }
            let real = config.canonicalize().unwrap_or_else(|_| config.clone());
            if !seen.contains(&real) {
                seen.push(real);
                found.push(config.join("shortcuts.vdf"));
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Steam's own folder, the one holding `steamapps` and `userdata`. A save scanner wants it
/// because Proton keeps each game's prefix under `steamapps/compatdata`.
pub fn root(home: &Path) -> Option<PathBuf> {
    roots(home)
        .into_iter()
        .find(|root| root.join("userdata").is_dir())
}

pub fn is_installed(home: &Path) -> bool {
    root(home).is_some()
}

/// Custom artwork Steam shows for a shortcut, kept in each account's `config/grid` folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Artwork {
    /// The library grid tile.
    Portrait,
    /// The recent games row.
    Wide,
    /// The banner across the top of the game's page.
    Hero,
    Icon,
}

impl Artwork {
    pub const ALL: [Artwork; 4] = [
        Artwork::Portrait,
        Artwork::Wide,
        Artwork::Hero,
        Artwork::Icon,
    ];

    /// The name without an extension: Steam keeps whichever format the user picked.
    fn stem(self, app_id: u32) -> String {
        match self {
            Artwork::Portrait => format!("{app_id}p"),
            Artwork::Wide => format!("{app_id}"),
            Artwork::Hero => format!("{app_id}_hero"),
            Artwork::Icon => format!("{app_id}_icon"),
        }
    }

    pub fn path(self, grid: &Path, app_id: u32) -> PathBuf {
        grid.join(format!("{}.png", self.stem(app_id)))
    }
}

/// The artwork folder belonging to the same account as `shortcuts_file`.
pub fn grid_dir(shortcuts_file: &Path) -> PathBuf {
    shortcuts_file.with_file_name("grid")
}

/// Formats Steam saves custom artwork in, so art the user chose is found whatever its type.
const ARTWORK_EXTENSIONS: [&str; 3] = ["png", "jpg", "jpeg"];

pub fn has_artwork(grid: &Path, app_id: u32, kind: Artwork) -> bool {
    let stem = kind.stem(app_id);
    ARTWORK_EXTENSIONS
        .iter()
        .any(|extension| grid.join(format!("{stem}.{extension}")).is_file())
}

/// Server images arrive as JPEG or WebP, and Steam only reliably reads PNG.
pub fn decode_artwork(bytes: &[u8]) -> Option<image::DynamicImage> {
    image::load_from_memory(bytes).ok()
}

pub fn encode_artwork(image: &image::DynamicImage) -> Option<Vec<u8>> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, image::ImageFormat::Png)
        .ok()
        .map(|()| bytes.into_inner())
}

/// Writes one piece of artwork unless some is already there, which may be the user's own
/// choice from Steam. True when it was written.
pub fn write_artwork(grid: &Path, app_id: u32, kind: Artwork, png: &[u8]) -> std::io::Result<bool> {
    if has_artwork(grid, app_id, kind) {
        return Ok(false);
    }
    std::fs::create_dir_all(grid)?;
    let path = kind.path(grid, app_id);
    let temporary = path.with_extension("gameyfin-tmp");
    std::fs::write(&temporary, png)?;
    std::fs::rename(&temporary, &path)?;
    Ok(true)
}

/// Removes the PNGs this app writes. Art the user saved in another format is left alone.
pub fn remove_artwork(grid: &Path, app_id: u32) {
    for kind in Artwork::ALL {
        let _ = std::fs::remove_file(kind.path(grid, app_id));
    }
}

/// Reads a `shortcuts.vdf`, empty when there is none yet. Any other failure is an error: writing
/// back over a file that could not be read would erase every shortcut in it.
pub fn read_document(path: &Path) -> std::io::Result<Value> {
    match std::fs::read(path) {
        Ok(bytes) => parse(&bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Value::Map(Vec::new())),
        Err(e) => Err(e),
    }
}

/// Writes a document back, keeping one backup: this file is the only record of every
/// non-Steam game from every launcher, so a bug here would be silent and unrecoverable.
pub fn write_document(path: &Path, document: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if path.exists() {
        let backup = path.with_extension("vdf.gameyfin-backup");
        // Best effort: a backup that cannot be written must not stop the write, but it is
        // worth knowing about.
        if let Err(e) = std::fs::copy(path, &backup) {
            tracing::warn!(?backup, "could not back up Steam's shortcuts file: {e}");
        }
    }

    // Written beside the target and renamed, so an interrupted write leaves the original
    // intact rather than a half-file Steam will reject.
    let temporary = path.with_extension("vdf.gameyfin-tmp");
    std::fs::write(&temporary, serialize(document))?;
    std::fs::rename(&temporary, path)
}

/// CRC-32 (IEEE, reflected), which is how Steam derives a shortcut id. Twenty lines rather
/// than a dependency, since nothing else in the app needs a CRC.
struct Crc32(u32);

impl Crc32 {
    fn new() -> Self {
        Self(0xFFFF_FFFF)
    }

    fn update(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            let index = ((self.0 ^ u32::from(byte)) & 0xFF) as usize;
            self.0 = (self.0 >> 8) ^ TABLE[index];
        }
    }

    fn finish(self) -> u32 {
        self.0 ^ 0xFFFF_FFFF
    }
}

static TABLE: [u32; 256] = build_table();

const fn build_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut value = i as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 {
                0xEDB8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[i] = value;
        i += 1;
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_shortcut(name: &str) -> Shortcut {
        Shortcut {
            app_name: name.to_string(),
            exe: format!("\"/games/{name}/run.sh\""),
            start_dir: format!("\"/games/{name}\""),
            icon: String::new(),
            launch_options: String::new(),
            tags: vec![OWNER_TAG.to_string()],
        }
    }

    #[test]
    fn crc32_matches_the_known_check_value() {
        // The standard CRC-32 check value for "123456789".
        let mut crc = Crc32::new();
        crc.update(b"123456789");
        assert_eq!(crc.finish(), 0xCBF4_3926);
    }

    #[test]
    fn an_app_id_is_negative_and_stable_per_game() {
        // Steam stores it signed, so the top bit is what makes it read as negative there.
        let id = a_shortcut("Celeste").app_id();
        assert_ne!(id & 0x8000_0000, 0);
        assert!((id as i32) < 0);

        assert_eq!(a_shortcut("Hades").app_id(), a_shortcut("Hades").app_id());
        assert_ne!(a_shortcut("Hades").app_id(), a_shortcut("Tunic").app_id());
    }

    #[test]
    fn a_document_survives_a_round_trip() {
        let mut document = Value::Map(Vec::new());
        upsert(&mut document, &a_shortcut("Celeste"));
        upsert(&mut document, &a_shortcut("Tunic"));

        let bytes = serialize(&document);
        let reparsed = parse(&bytes).expect("what we wrote is readable");
        assert_eq!(reparsed, document);
        assert_eq!(names(&reparsed), vec!["Celeste", "Tunic"]);
    }

    #[test]
    fn keys_written_by_other_tools_are_preserved() {
        // Heroic and Lutris write here too, and their entries must survive.
        let mut document = Value::Map(vec![(
            "shortcuts".to_string(),
            Value::Map(vec![(
                "0".to_string(),
                Value::Map(vec![
                    ("appid".to_string(), Value::Int(-12345)),
                    ("AppName".to_string(), Value::Str("Someone else's".into())),
                    ("SomeFutureKey".to_string(), Value::Wide(42)),
                ]),
            )]),
        )]);

        upsert(&mut document, &a_shortcut("Celeste"));
        let reparsed = parse(&serialize(&document)).unwrap();

        assert_eq!(names(&reparsed), vec!["Someone else's", "Celeste"]);
        let theirs = reparsed.get("shortcuts").unwrap().get("0").unwrap();
        assert_eq!(theirs.get("SomeFutureKey"), Some(&Value::Wide(42)));
    }

    #[test]
    fn adding_the_same_game_twice_updates_rather_than_duplicates() {
        let mut document = Value::Map(Vec::new());
        upsert(&mut document, &a_shortcut("Celeste"));

        let mut changed = a_shortcut("Celeste");
        changed.launch_options = "--fullscreen".to_string();
        upsert(&mut document, &changed);

        assert_eq!(names(&document).len(), 1);
        let entry = document.get("shortcuts").unwrap().get("0").unwrap();
        assert_eq!(
            entry.get("LaunchOptions"),
            Some(&Value::Str("--fullscreen".into()))
        );
    }

    #[test]
    fn steams_own_fields_are_not_reset_by_an_update() {
        // Overwriting these would undo the user's per-game choices in Steam every time
        // the app touched the file.
        let mut document = Value::Map(Vec::new());
        upsert(&mut document, &a_shortcut("Celeste"));

        {
            let list = shortcuts_map(&mut document);
            let entry = list[0].1.entries_mut().unwrap();
            set(entry, "LastPlayTime", Value::Int(1_700_000_000));
            set(entry, "AllowOverlay", Value::Int(0));
        }

        upsert(&mut document, &a_shortcut("Celeste"));
        let entry = document.get("shortcuts").unwrap().get("0").unwrap();
        assert_eq!(entry.get("LastPlayTime"), Some(&Value::Int(1_700_000_000)));
        assert_eq!(entry.get("AllowOverlay"), Some(&Value::Int(0)));
    }

    #[test]
    fn removing_an_entry_renumbers_the_rest() {
        // Steam reads the list by index; a hole hides everything after it.
        let mut document = Value::Map(Vec::new());
        for name in ["A", "B", "C"] {
            upsert(&mut document, &a_shortcut(name));
        }

        assert!(remove(&mut document, a_shortcut("B").app_id()));
        assert_eq!(names(&document), vec!["A", "C"]);

        let Some(Value::Map(list)) = document.get("shortcuts") else {
            panic!("expected a list");
        };
        assert_eq!(
            list.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            vec!["0", "1"]
        );

        // An id that was never there is reported rather than silently succeeding.
        assert!(!remove(&mut document, 123));
    }

    #[test]
    fn a_truncated_file_is_an_error_rather_than_a_panic() {
        // Steam can be mid-write, and a crash leaves a partial file.
        let mut bytes = serialize(&{
            let mut d = Value::Map(Vec::new());
            upsert(&mut d, &a_shortcut("Celeste"));
            d
        });
        bytes.truncate(bytes.len() / 2);
        assert!(parse(&bytes).is_err());

        // An unknown tag is rejected rather than guessed at.
        assert!(matches!(
            parse(&[0x7F, b'k', 0, 0]),
            Err(VdfError::UnknownTag(0x7F, _))
        ));
    }

    #[test]
    fn case_differences_in_steams_keys_do_not_create_duplicates() {
        // Steam has shipped both `appid` and `AppID`; a case-sensitive match would give
        // one entry two ids.
        let shortcut = a_shortcut("Celeste");
        let mut document = Value::Map(vec![(
            "Shortcuts".to_string(),
            Value::Map(vec![(
                "0".to_string(),
                Value::Map(vec![
                    ("AppID".to_string(), Value::Int(shortcut.app_id() as i32)),
                    ("appname".to_string(), Value::Str("Celeste".into())),
                ]),
            )]),
        )]);

        upsert(&mut document, &shortcut);

        let Some(Value::Map(list)) = document.get("shortcuts") else {
            panic!("expected the list");
        };
        assert_eq!(list.len(), 1, "matched the existing entry");
        let Value::Map(entry) = &list[0].1 else {
            panic!("expected a map");
        };
        let ids = entry
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("appid"))
            .count();
        assert_eq!(ids, 1, "one id, not two spellings of it");
    }

    #[test]
    fn a_nul_in_a_title_cannot_shift_the_rest_of_the_file() {
        let mut shortcut = a_shortcut("Celeste");
        shortcut.app_name = "Cel\0este".to_string();
        let mut document = Value::Map(Vec::new());
        upsert(&mut document, &shortcut);

        let reparsed = parse(&serialize(&document)).expect("still readable");
        assert_eq!(names(&reparsed), vec!["Celeste"]);
    }

    #[test]
    fn writing_keeps_a_backup_and_is_atomic() {
        let dir = std::env::temp_dir().join(format!("gameyfin-vdf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shortcuts.vdf");

        let mut first = Value::Map(Vec::new());
        upsert(&mut first, &a_shortcut("Celeste"));
        write_document(&path, &first).unwrap();
        assert!(!path.with_extension("vdf.gameyfin-backup").exists());

        let mut second = first.clone();
        upsert(&mut second, &a_shortcut("Tunic"));
        write_document(&path, &second).unwrap();

        let backup = path.with_extension("vdf.gameyfin-backup");
        assert!(backup.exists(), "the previous file is kept");
        assert_eq!(
            names(&parse(&std::fs::read(&backup).unwrap()).unwrap()).len(),
            1
        );
        assert_eq!(names(&read_document(&path).unwrap()).len(), 2);
        assert!(!path.with_extension("vdf.gameyfin-tmp").exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_file_reads_as_an_empty_document() {
        let document = read_document(Path::new("/definitely/not/here/shortcuts.vdf")).unwrap();
        assert_eq!(document, Value::Map(Vec::new()));
        assert!(names(&document).is_empty());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_an_error_rather_than_empty() {
        let dir = std::env::temp_dir().join(format!("gameyfin-vdf-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shortcuts.vdf");
        // A type this parser does not know, which Steam may add at any time.
        std::fs::write(&path, b"\x00shortcuts\x00\x63odd\x00\x08\x08").unwrap();
        assert!(read_document(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_account_reached_through_steams_own_links_counts_once() {
        let home = std::env::temp_dir().join(format!("gameyfin-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let real = home.join(".local/share/Steam");
        std::fs::create_dir_all(real.join("userdata/1234/config")).unwrap();
        std::fs::create_dir_all(home.join(".steam")).unwrap();
        for link in ["steam", "root"] {
            std::os::unix::fs::symlink(&real, home.join(".steam").join(link)).unwrap();
        }
        assert_eq!(
            shortcut_files(&home),
            [real.join("userdata/1234/config/shortcuts.vdf")]
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn every_signed_in_account_is_found() {
        let root = std::env::temp_dir().join(format!("gameyfin-steam-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for account in ["0", "1234", "5678"] {
            std::fs::create_dir_all(root.join("userdata").join(account).join("config")).unwrap();
        }

        let files = shortcut_files_in(vec![root.clone(), root.join("missing")]);
        assert_eq!(files.len(), 2, "the `0` placeholder is not an account");
        assert!(files.iter().all(|p| p.ends_with("shortcuts.vdf")));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn steam_is_found_under_home_on_linux() {
        let home = std::env::temp_dir().join(format!("gameyfin-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".local/share/Steam/userdata/1234/config")).unwrap();

        assert_eq!(shortcut_files(&home).len(), 1);
        assert_eq!(root(&home), Some(home.join(".local/share/Steam")));
        assert!(is_installed(&home));

        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn windows_spellings_of_one_folder_count_once() {
        let roots = distinct_roots([
            "c:/program files (x86)/steam".to_string(),
            r"C:\Program Files (x86)\Steam\".to_string(),
            "  ".to_string(),
            r"D:\Games\Steam".to_string(),
        ]);
        assert_eq!(
            roots,
            vec![
                PathBuf::from(r"c:\program files (x86)\steam"),
                PathBuf::from(r"D:\Games\Steam"),
            ]
        );
    }

    #[test]
    fn artwork_is_named_after_the_shortcut_beside_its_account() {
        let file = Path::new("/s/userdata/1234/config/shortcuts.vdf");
        let grid = grid_dir(file);
        assert_eq!(grid, Path::new("/s/userdata/1234/config/grid"));
        let names: Vec<_> = Artwork::ALL
            .iter()
            .map(|kind| kind.path(&grid, 2284631436))
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "2284631436p.png",
                "2284631436.png",
                "2284631436_hero.png",
                "2284631436_icon.png"
            ]
        );
    }

    #[test]
    fn artwork_the_user_chose_is_never_replaced_or_removed() {
        let grid = std::env::temp_dir().join(format!("gameyfin-grid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&grid);
        std::fs::create_dir_all(&grid).unwrap();
        // Steam keeps the user's pick in its own format.
        std::fs::write(grid.join("7_hero.jpg"), b"theirs").unwrap();

        assert!(write_artwork(&grid, 7, Artwork::Portrait, b"ours").unwrap());
        assert!(!write_artwork(&grid, 7, Artwork::Portrait, b"newer").unwrap());
        assert!(!write_artwork(&grid, 7, Artwork::Hero, b"ours").unwrap());
        assert_eq!(std::fs::read(grid.join("7p.png")).unwrap(), b"ours");

        remove_artwork(&grid, 7);
        assert!(!grid.join("7p.png").exists());
        assert_eq!(std::fs::read(grid.join("7_hero.jpg")).unwrap(), b"theirs");

        std::fs::remove_dir_all(&grid).unwrap();
    }

    #[test]
    fn artwork_is_converted_to_png() {
        let image = image::DynamicImage::new_rgb8(4, 2);
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();

        let png = encode_artwork(&decode_artwork(jpeg.get_ref()).unwrap()).unwrap();
        assert_eq!(image::guess_format(&png).unwrap(), image::ImageFormat::Png);
        assert!(decode_artwork(b"not an image").is_none());
    }

    #[test]
    fn an_icon_the_user_set_in_steam_survives_an_update() {
        let mut document = Value::Map(Vec::new());
        let mut ours = a_shortcut("Celeste");
        ours.icon = "/grid/ours.png".to_string();
        upsert(&mut document, &ours);
        let icon = |document: &Value| {
            document
                .get("shortcuts")
                .unwrap()
                .get("0")
                .unwrap()
                .get("icon")
                .cloned()
        };
        assert_eq!(icon(&document), Some(Value::Str("/grid/ours.png".into())));

        {
            let list = shortcuts_map(&mut document);
            let entry = list[0].1.entries_mut().unwrap();
            set(entry, "icon", Value::Str("/theirs.ico".into()));
        }
        upsert(&mut document, &ours);
        assert_eq!(icon(&document), Some(Value::Str("/theirs.ico".into())));
    }

    // Windows looks in the registry, which a test machine may fill with a real Steam.
    #[cfg(not(windows))]
    #[test]
    fn no_steam_means_no_files_and_no_error() {
        let home = std::env::temp_dir().join(format!("gameyfin-nosteam-{}", std::process::id()));
        assert!(shortcut_files(&home).is_empty());
        assert!(!is_installed(&home));
    }
}
