//! Watches the server for lost sign-ins, outages, new games and changed files, and the library file.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gameyfin_api::{Game, GameyfinClient};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::task::JoinSet;

use crate::library_state::{GameRecord, LibraryState};
use crate::state::AppState;

const WATCH_FILE: &str = "server-watch.json";

/// One request asking who is signed in, so it can run often.
const TICK: Duration = Duration::from_secs(2 * 60);
/// The catalogue is the whole library, so it is fetched every few ticks.
const CATALOG_EVERY: u32 = 5;
/// Failed checks in a row before an outage is told, so a blip or a resume from sleep is not.
const OUTAGE_AFTER: u32 = 2;

/// What the last check saw, kept across restarts so games added while the app was closed count.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Seen {
    /// The server and user the games belong to; another account starts afresh.
    account: Option<String>,
    game_ids: BTreeSet<i64>,
    /// The server size already told per game, so each change is told once.
    announced_sizes: BTreeMap<i64, u64>,
}

/// How often installed games' files are measured. Rarely, since it can wake a sleeping disk.
const MEASURE_EVERY: Duration = Duration::from_secs(12 * 60 * 60);
/// When a file that could not be measured is tried again. Not at every check, for the same reason.
const REMEASURE_AFTER: Duration = Duration::from_secs(30 * 60);
/// How many files are measured at once, so one slow disk does not hold up the rest.
const MEASURE_AT_ONCE: usize = 4;
/// The first server that answers for a file's length without counting a download.
const MEASURES_SINCE: semver::Version = semver::Version::new(2, 6, 1);

/// When each game's file is next measured, and its listed size at the last try.
#[derive(Debug, Default)]
struct Measured(HashMap<i64, (u64, Instant)>);

impl Measured {
    fn is_due(&self, game: &Game, now: Instant) -> bool {
        self.0
            .get(&game.id)
            .is_none_or(|&(listed, next)| listed != game.metadata.file_size || now >= next)
    }

    fn note(&mut self, game: &Game, file: Measure, now: Instant) {
        let wait = match file {
            Measure::NotAsked => REMEASURE_AFTER,
            Measure::NotAFile | Measure::File(_) => MEASURE_EVERY,
        };
        self.0
            .insert(game.id, (game.metadata.file_size, now + wait));
    }
}

/// What the server said about a game's file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Measure {
    /// Not due, or the server gave no answer.
    NotAsked,
    /// A folder, or a server that does not say.
    NotAFile,
    File(u64),
}

/// The connection as this run has seen it.
#[derive(Debug, Default)]
struct Link {
    failures: u32,
    told_outage: bool,
    told_sign_out: bool,
    /// `(authenticated, offline)`, so the window hears about a change straight away.
    last: Option<(bool, bool)>,
}

#[derive(Debug, PartialEq, Eq)]
enum LinkEvent {
    SignedOut,
    Unreachable,
    Back,
}

/// A catalogue entry, reduced to what the checks compare.
struct Listed<'a> {
    id: i64,
    title: &'a str,
    size: u64,
}

/// Tries again to read or save the library file after it failed, also without a window open.
pub async fn retry_library(app: AppHandle) {
    let state = app.state::<AppState>();
    let mut last = None;
    loop {
        tokio::time::sleep(Duration::from_secs(15)).await;
        let library = state.library();
        library.retry().await;
        let problem = library.problem();
        if last != problem {
            last = problem;
            let _ = app.emit("connection-changed", ());
        }
    }
}

pub async fn run(app: AppHandle) {
    let state = app.state::<AppState>();
    let file = state.config_dir().join(WATCH_FILE);
    let mut seen: Seen = crate::persist::read_json_or_default(&file).await;
    let mut link = Link::default();
    let mut measured = Measured::default();
    let mut ticks = 0u32;
    loop {
        tokio::time::sleep(TICK).await;
        let settings = state.settings();
        // Signed out on purpose, or still connecting at startup: nothing to watch.
        if !settings.has_session() || state.client().is_none() {
            link = Link::default();
            continue;
        }
        let server = server_name(settings.server_url.as_deref());
        let (authenticated, offline) = state.check_session(true).await;
        if link.last != Some((authenticated, offline)) {
            link.last = Some((authenticated, offline));
            let _ = app.emit("connection-changed", ());
        }
        match link_event(&mut link, authenticated, offline) {
            Some(LinkEvent::SignedOut) => crate::notify::signed_out(&app, &server).await,
            Some(LinkEvent::Unreachable) => crate::notify::server_unreachable(&app, &server).await,
            Some(LinkEvent::Back) => crate::notify::server_back(&app, &server).await,
            None => {}
        }

        if authenticated && !offline && ticks.is_multiple_of(CATALOG_EVERY) {
            let before = seen.clone();
            check_catalog(&app, &mut seen, &mut measured).await;
            if seen != before {
                if let Err(e) = crate::persist::write_json(&file, &seen, false).await {
                    tracing::warn!("could not record what the server holds: {e}");
                }
            }
        }
        ticks = ticks.wrapping_add(1);
    }
}

async fn check_catalog(app: &AppHandle, seen: &mut Seen, measured: &mut Measured) {
    let state = app.state::<AppState>();
    let signed_in = state.account.read().await;
    let settings = state.settings();
    let account = format!(
        "{}|{}",
        settings.server_url.unwrap_or_default(),
        settings.username.unwrap_or_default()
    );
    let games = match state.games().await {
        Ok(games) => games,
        Err(e) => return tracing::debug!("could not check the library for changes: {e}"),
    };
    let mut listed: Vec<Listed> = games
        .iter()
        .map(|g| Listed {
            id: g.id,
            title: &g.title,
            size: g.metadata.file_size,
        })
        .collect();

    if seen.account.as_deref() != Some(&account) {
        *measured = Measured::default();
    }
    let added = added_games(seen, &account, &listed);
    if !added.is_empty() {
        crate::notify::new_games(app, &added).await;
    }

    let library = state.library();
    let installed = |library: &LibraryState| -> HashMap<i64, GameRecord> {
        games
            .iter()
            .map(|g| (g.id, library.record(g.id)))
            .filter(|(_, record)| record.is_installed())
            .collect()
    };
    let now = Instant::now();
    let records = installed(&library);
    let due: Vec<(Game, bool)> = games
        .iter()
        .filter(|g| measured.is_due(g, now))
        // One recorded with a length came from a server that measures.
        .filter_map(|g| Some((g.clone(), records.get(&g.id)?.file_bytes.is_some())))
        .collect();
    let client = state.client();
    // Signing in or out waits for this, and everything else then waits for that.
    drop(signed_in);
    let files = match client {
        Some(client) if !due.is_empty() => {
            measure_files(&client, settings.download_provider.as_deref(), &due).await
        }
        _ => HashMap::new(),
    };

    let _signed_in = state.account.read().await;
    // Another library by now, which these answers say nothing about.
    if !Arc::ptr_eq(&library, &state.library()) {
        return;
    }
    for (game, _) in &due {
        if let Some(file) = files.get(&game.id) {
            measured.note(game, *file, Instant::now());
        }
    }
    // Read again: a game can be installed or removed while its file is measured.
    let installed = installed(&library);
    let mut downloaded = HashMap::new();
    for game in &mut listed {
        let Some(record) = installed.get(&game.id) else {
            continue;
        };
        let file = files.get(&game.id).copied().unwrap_or(Measure::NotAsked);
        if record.file_bytes.is_none() && file == Measure::File(record.source_bytes) {
            // Downloaded before lengths were recorded, and still the same file.
            library
                .update_record(game.id, |r| r.file_bytes = Some(r.source_bytes))
                .await;
        }
        let (now, then) = sizes_to_compare(record, game.size, file);
        game.size = now;
        downloaded.insert(game.id, then);
    }
    let sizes = changed_sizes(seen, &listed, |id| downloaded.get(&id).copied());
    for (game_id, size) in sizes.baselines {
        library
            .update_record(game_id, |r| r.source_bytes = size)
            .await;
    }
    for (game_id, title) in sizes.changed {
        crate::notify::game_files_changed(app, game_id, &title).await;
    }
}

/// Asks for the length of each game's file: a server lists the size of its last full scan, so a
/// replaced file can go unnoticed for long. The flag says the server is known to measure.
/// Leaves out the games it did not get to.
async fn measure_files(
    client: &GameyfinClient,
    preferred: Option<&str>,
    due: &[(Game, bool)],
) -> HashMap<i64, Measure> {
    let mut files = HashMap::new();
    let Ok(providers) = client.download_providers().await else {
        return files;
    };
    let Some(provider) = crate::ipc::session::choose_provider(&providers, preferred) else {
        return files;
    };
    let version = client.server_version().await.ok().flatten();
    let measures = version.is_some_and(|v| measures_files(&v));

    let mut waiting = due.iter();
    let mut asked = JoinSet::new();
    let mut reachable = true;
    loop {
        while reachable && asked.len() < MEASURE_AT_ONCE {
            let Some((game, known)) = waiting.next() else {
                break;
            };
            if !known && !measures {
                files.insert(game.id, Measure::NotAFile);
                continue;
            }
            let (client, game, provider) = (client.clone(), game.clone(), provider.key.clone());
            asked.spawn(async move { (game.id, client.file_length(&game, &provider).await) });
        }
        let Some(answer) = asked.join_next().await else {
            return files;
        };
        let Ok((game_id, answer)) = answer else {
            continue;
        };
        let file = match answer {
            Ok(Some(length)) => Measure::File(length),
            Ok(None) => Measure::NotAFile,
            Err(e) => {
                tracing::debug!(game_id, "could not measure the file: {e}");
                // The rest wait for the next check, which starts past the ones that failed.
                reachable &= !e.is_unreachable();
                Measure::NotAsked
            }
        };
        files.insert(game_id, file);
    }
}

fn measures_files(version: &str) -> bool {
    semver::Version::parse(version.trim_start_matches('v')).is_ok_and(|v| v >= MEASURES_SINCE)
}

/// The server's size now and the one downloaded. A zero for now leaves the game for later.
fn sizes_to_compare(record: &GameRecord, listed: u64, file: Measure) -> (u64, u64) {
    match (record.file_bytes, file) {
        (Some(then), Measure::File(now)) => (now, then),
        // The listed size can be older than the file that was downloaded.
        (Some(then), Measure::NotAsked) => (0, then),
        (None, Measure::File(now)) if now == record.source_bytes => (now, now),
        _ => (listed, record.source_bytes),
    }
}

/// The server's host, which is how people know it.
fn server_name(url: Option<&str>) -> String {
    url.and_then(|u| reqwest::Url::parse(u).ok())
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "Gameyfin".to_string())
}

/// What to tell about this check, at most once per change.
fn link_event(link: &mut Link, authenticated: bool, offline: bool) -> Option<LinkEvent> {
    if offline {
        link.failures += 1;
        if link.failures >= OUTAGE_AFTER && !link.told_outage {
            link.told_outage = true;
            return Some(LinkEvent::Unreachable);
        }
        return None;
    }
    link.failures = 0;
    let back = std::mem::take(&mut link.told_outage);
    if !authenticated {
        // Back but signed out: signing in is the news.
        if !link.told_sign_out {
            link.told_sign_out = true;
            return Some(LinkEvent::SignedOut);
        }
        return None;
    }
    link.told_sign_out = false;
    back.then_some(LinkEvent::Back)
}

/// Games new since the last check. An account's first check only records them.
fn added_games(seen: &mut Seen, account: &str, games: &[Listed]) -> Vec<(i64, String)> {
    // More likely a hiccup than a wiped library, and all would be new next time.
    if games.is_empty() {
        return Vec::new();
    }
    let known = seen.account.as_deref() == Some(account) && !seen.game_ids.is_empty();
    if seen.account.as_deref() != Some(account) {
        seen.announced_sizes.clear();
    }
    let added = if known {
        games
            .iter()
            .filter(|g| !seen.game_ids.contains(&g.id))
            .map(|g| (g.id, g.title.to_string()))
            .collect()
    } else {
        Vec::new()
    };
    seen.account = Some(account.to_string());
    seen.game_ids = games.iter().map(|g| g.id).collect();
    added
}

#[derive(Debug, Default, PartialEq)]
struct SizeChanges {
    /// Installed before sizes were recorded, so today's size is taken as what is installed.
    baselines: Vec<(i64, u64)>,
    changed: Vec<(i64, String)>,
}

/// Installed games whose server size changed. `downloaded` is zero when never recorded.
fn changed_sizes(
    seen: &mut Seen,
    games: &[Listed],
    downloaded: impl Fn(i64) -> Option<u64>,
) -> SizeChanges {
    let mut out = SizeChanges::default();
    for game in games {
        // A server that has not measured the game yet reports nothing to compare.
        if game.size == 0 {
            continue;
        }
        match downloaded(game.id) {
            Some(0) => out.baselines.push((game.id, game.size)),
            Some(local) if local != game.size => {
                if seen.announced_sizes.get(&game.id) != Some(&game.size) {
                    seen.announced_sizes.insert(game.id, game.size);
                    out.changed.push((game.id, game.title.to_string()));
                }
            }
            // Up to date again, or no longer installed.
            _ => {
                seen.announced_sizes.remove(&game.id);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(games: &[(i64, &'static str, u64)]) -> Vec<Listed<'static>> {
        games
            .iter()
            .map(|&(id, title, size)| Listed { id, title, size })
            .collect()
    }

    #[test]
    fn an_outage_is_told_once_after_two_failed_checks() {
        let mut link = Link::default();
        assert_eq!(link_event(&mut link, true, false), None);
        assert_eq!(link_event(&mut link, true, true), None);
        assert_eq!(
            link_event(&mut link, true, true),
            Some(LinkEvent::Unreachable)
        );
        assert_eq!(link_event(&mut link, true, true), None);
        assert_eq!(link_event(&mut link, true, false), Some(LinkEvent::Back));
        assert_eq!(link_event(&mut link, true, false), None);
    }

    #[test]
    fn a_blip_is_not_an_outage() {
        let mut link = Link::default();
        assert_eq!(link_event(&mut link, true, true), None);
        assert_eq!(link_event(&mut link, true, false), None);
        assert_eq!(link_event(&mut link, true, true), None);
    }

    #[test]
    fn a_lost_login_is_told_once_until_signed_in_again() {
        let mut link = Link::default();
        assert_eq!(
            link_event(&mut link, false, false),
            Some(LinkEvent::SignedOut)
        );
        assert_eq!(link_event(&mut link, false, false), None);
        assert_eq!(link_event(&mut link, true, false), None);
        assert_eq!(
            link_event(&mut link, false, false),
            Some(LinkEvent::SignedOut)
        );
    }

    #[test]
    fn coming_back_signed_out_tells_only_the_sign_out() {
        let mut link = Link::default();
        link_event(&mut link, true, true);
        link_event(&mut link, true, true);
        assert_eq!(
            link_event(&mut link, false, false),
            Some(LinkEvent::SignedOut)
        );
    }

    #[test]
    fn the_first_look_at_a_library_only_records_it() {
        let mut seen = Seen::default();
        let games = listed(&[(1, "Hades", 10), (2, "Celeste", 20)]);
        assert!(added_games(&mut seen, "a", &games).is_empty());

        let games = listed(&[(1, "Hades", 10), (2, "Celeste", 20), (3, "Tunic", 30)]);
        assert_eq!(added_games(&mut seen, "a", &games), [(3, "Tunic".into())]);
        assert!(added_games(&mut seen, "a", &games).is_empty());
    }

    #[test]
    fn another_account_or_an_empty_answer_announces_nothing() {
        let mut seen = Seen::default();
        added_games(&mut seen, "a", &listed(&[(1, "Hades", 10)]));
        assert!(added_games(&mut seen, "a", &[]).is_empty());
        assert_eq!(seen.game_ids.len(), 1);

        let other = listed(&[(5, "Tunic", 10), (6, "Inside", 10)]);
        assert!(added_games(&mut seen, "b", &other).is_empty());
        assert_eq!(seen.account.as_deref(), Some("b"));
    }

    #[test]
    fn a_changed_size_of_an_installed_game_is_told_once() {
        let mut seen = Seen::default();
        // 1 is installed at the server's size, 2 at an older one, 3 is not installed.
        let installed = |id| match id {
            1 => Some(10),
            2 => Some(15),
            _ => None,
        };
        let games = listed(&[(1, "Hades", 10), (2, "Celeste", 20), (3, "Tunic", 30)]);
        let changes = changed_sizes(&mut seen, &games, installed);
        assert_eq!(changes.changed, [(2, "Celeste".into())]);
        assert!(changes.baselines.is_empty());
        assert!(changed_sizes(&mut seen, &games, installed)
            .changed
            .is_empty());

        // Another change is news again.
        let games = listed(&[(2, "Celeste", 25)]);
        assert_eq!(
            changed_sizes(&mut seen, &games, installed).changed,
            [(2, "Celeste".into())]
        );
        // Downloaded again, so the record is forgotten.
        changed_sizes(&mut seen, &games, |_| Some(25));
        assert!(seen.announced_sizes.is_empty());
    }

    #[test]
    fn an_unrecorded_or_unmeasured_size_is_not_a_change() {
        let mut seen = Seen::default();
        let games = listed(&[(1, "Hades", 10), (2, "Celeste", 0)]);
        let changes = changed_sizes(&mut seen, &games, |_| Some(0));
        assert_eq!(changes.baselines, [(1, 10)]);
        assert!(changes.changed.is_empty());
    }

    #[test]
    fn a_file_is_compared_by_its_own_length_not_the_listed_size() {
        let record = GameRecord {
            source_bytes: 100,
            file_bytes: Some(150),
            ..GameRecord::default()
        };
        // Downloaded after the last full scan: the listed size is the older file's.
        assert_eq!(
            sizes_to_compare(&record, 100, Measure::File(150)),
            (150, 150)
        );
        // Replaced, and no scan has noticed.
        assert_eq!(
            sizes_to_compare(&record, 100, Measure::File(170)),
            (170, 150)
        );
        assert_eq!(sizes_to_compare(&record, 100, Measure::NotAsked).0, 0);
        assert_eq!(
            sizes_to_compare(&record, 120, Measure::NotAFile),
            (120, 100)
        );
    }

    #[test]
    fn without_a_recorded_length_the_listed_size_still_counts() {
        let record = GameRecord {
            source_bytes: 100,
            ..GameRecord::default()
        };
        for file in [Measure::NotAsked, Measure::NotAFile, Measure::File(108)] {
            assert_eq!(sizes_to_compare(&record, 120, file), (120, 100), "{file:?}");
        }
        // Still the file that was downloaded, whatever the server lists.
        assert_eq!(
            sizes_to_compare(&record, 120, Measure::File(100)),
            (100, 100)
        );
    }

    #[test]
    fn a_file_not_measured_this_time_is_neither_news_nor_forgotten() {
        let mut seen = Seen::default();
        seen.announced_sizes.insert(1, 170);
        let changes = changed_sizes(&mut seen, &listed(&[(1, "Hades", 0)]), |_| Some(150));
        assert_eq!(changes, SizeChanges::default());
        assert_eq!(seen.announced_sizes.get(&1), Some(&170));
    }

    fn game(id: i64, size: u64) -> Game {
        let mut game = Game {
            id,
            ..Game::default()
        };
        game.metadata.file_size = size;
        game
    }

    #[test]
    fn a_failed_measurement_is_tried_again_long_before_an_answered_one() {
        let mut measured = Measured::default();
        let start = Instant::now();
        let games = [game(1, 10), game(2, 20), game(3, 30)];
        assert!(games.iter().all(|g| measured.is_due(g, start)));

        measured.note(&games[0], Measure::File(10), start);
        measured.note(&games[1], Measure::NotAsked, start);
        // The third was never reached, so it stays due.
        let due = |after| {
            let now = start + after;
            games.each_ref().map(|g| measured.is_due(g, now))
        };
        assert_eq!([false, false, true], due(Duration::from_secs(60)));
        assert_eq!([false, true, true], due(REMEASURE_AFTER));
        assert_eq!([true, true, true], due(MEASURE_EVERY));
        // A new listed size is a reason to look at once.
        assert!(measured.is_due(&game(1, 11), start));
    }

    /// A server whose file for game `n` is answered with `files[n - 1]`.
    async fn server_with(files: &[usize]) -> (mockito::ServerGuard, Vec<mockito::Mock>) {
        let mut server = mockito::Server::new_async().await;
        server
            .mock("POST", "/connect/DownloadProviderEndpoint/getProviders")
            .with_header("content-type", "application/json")
            .with_body(r#"[{"key":"direct","name":"Direct","priority":1}]"#)
            .create_async()
            .await;
        let mut asked = Vec::new();
        for (index, &status) in files.iter().enumerate() {
            let path = format!("/download/{}", index + 1);
            asked.push(
                server
                    .mock("HEAD", mockito::Matcher::Regex(format!("^{path}(\\?.*)?$")))
                    .with_status(status)
                    .with_header("accept-ranges", "bytes")
                    .with_header("etag", "\"x\"")
                    .with_header("content-length", "170")
                    .create_async()
                    .await,
            );
        }
        (server, asked)
    }

    async fn measure(server: &mockito::ServerGuard, games: i64) -> HashMap<i64, Measure> {
        let auth = Arc::new(gameyfin_api::DeviceTokenAuth::new("token"));
        let client = GameyfinClient::new(server.url(), auth).unwrap();
        let due: Vec<_> = (1..=games).map(|id| (game(id, 10), true)).collect();
        measure_files(&client, None, &due).await
    }

    #[tokio::test]
    async fn one_file_that_cannot_be_measured_does_not_hide_the_others() {
        let (server, _asked) = server_with(&[500, 200, 404, 200, 200, 200]).await;
        let files = measure(&server, 6).await;
        for id in [1, 3] {
            assert_eq!(Some(&Measure::NotAsked), files.get(&id), "{id}");
        }
        for id in [2, 4, 5, 6] {
            assert_eq!(Some(&Measure::File(170)), files.get(&id), "{id}");
        }
    }

    #[tokio::test]
    async fn an_unreachable_server_is_not_asked_about_every_game() {
        let (server, asked) = server_with(&[503; 12]).await;
        let files = measure(&server, 12).await;
        assert!(files.values().all(|file| *file == Measure::NotAsked));
        // Those under way finish; the rest stay due.
        assert_eq!(MEASURE_AT_ONCE, files.len());
        assert!(!asked[MEASURE_AT_ONCE].matched_async().await);
    }

    #[test]
    fn only_servers_that_do_not_count_it_are_asked_for_a_length() {
        for (version, measures) in [
            ("2.6.0", false),
            ("2.6.1", true),
            ("2.8.2", true),
            ("v2.10.0", true),
            ("unknown", false),
        ] {
            assert_eq!(measures_files(version), measures, "{version}");
        }
    }

    #[test]
    fn the_server_is_named_by_its_host() {
        assert_eq!(
            server_name(Some("https://games.example.org:8080")),
            "games.example.org"
        );
        assert_eq!(server_name(None), "Gameyfin");
    }
}
