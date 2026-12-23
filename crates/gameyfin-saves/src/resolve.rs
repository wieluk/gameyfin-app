//! Maps a game onto a Ludusavi entry. A wrong match would overwrite another game's save.

use crate::api::{ApiOutput, FoundGame};
use crate::error::SaveResult;
use crate::ludusavi::{GameQuery, Ludusavi};

/// Minimum fuzzy score to offer: keeps "Celeste" (0.85), drops "Aces and Adventures" (0.75).
const FUZZY_FLOOR: f64 = 0.80;

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub title: String,
    /// `None` for exact/ID matches, which are certain.
    pub score: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TitleMatch {
    /// Identified by store ID or an exact manifest title. Safe to use unattended.
    Certain(String),
    /// Plausible, but a human should confirm before saves are written anywhere.
    Ambiguous(Vec<Candidate>),
    /// The manifest has nothing for this game; it needs a custom-game entry.
    None,
}

impl TitleMatch {
    /// The title to use without asking the user, if there is one.
    pub fn unattended(&self) -> Option<&str> {
        match self {
            TitleMatch::Certain(title) => Some(title),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct GameIdentity {
    pub title: String,
    /// From the Steam plugin's entry in `GameMetadata.originalIds`, when the server exposes it.
    pub steam_app_id: Option<u32>,
}

pub async fn resolve(lud: &Ludusavi, identity: &GameIdentity) -> SaveResult<TitleMatch> {
    let by_title = |normalized, fuzzy| GameQuery::Title {
        title: identity.title.clone(),
        normalized,
        fuzzy,
    };

    // 1. A store id is exact.
    if let Some(app_id) = identity.steam_app_id {
        if let Some(title) = single_title(lud, &GameQuery::SteamId(app_id)).await? {
            return Ok(TitleMatch::Certain(title));
        }
    }

    // 2. Exact title. Ludusavi resolves aliases here too.
    if let Some(title) = single_title(lud, &by_title(false, false)).await? {
        return Ok(TitleMatch::Certain(title));
    }

    // 3. Normalized, forgiving about editions and punctuation. Still certain when single.
    let normalized = candidates(lud.find(&by_title(true, false)).await?);
    match normalized.as_slice() {
        [] => {}
        [only] => return Ok(TitleMatch::Certain(only.title.clone())),
        _ => return Ok(TitleMatch::Ambiguous(normalized)),
    }

    // 4. Fuzzy, never accepted unattended: a confident wrong match is the worst case.
    let mut found = candidates(lud.find(&by_title(false, true)).await?);
    found.retain(|c| c.score.is_none_or(|s| s >= FUZZY_FLOOR));
    if found.is_empty() {
        return Ok(TitleMatch::None);
    }
    Ok(TitleMatch::Ambiguous(found))
}

/// A lookup that yields exactly one title, or nothing.
async fn single_title(lud: &Ludusavi, query: &GameQuery) -> SaveResult<Option<String>> {
    let out = lud.find(query).await?;
    let mut keys = out.games.into_keys();
    match (keys.next(), keys.next()) {
        (Some(title), None) => Ok(Some(title)),
        _ => Ok(None),
    }
}

fn candidates(out: ApiOutput<FoundGame>) -> Vec<Candidate> {
    let mut list: Vec<Candidate> = out
        .games
        .into_iter()
        .map(|(title, game)| Candidate {
            title,
            score: game.score,
        })
        .collect();
    // Best first. Scoreless (exact) entries outrank scored ones.
    let rank = |c: &Candidate| c.score.unwrap_or(f64::INFINITY);
    list.sort_by(|a, b| rank(b).total_cmp(&rank(a)));
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{CommandOutput, FakeRunner};
    use std::sync::Arc;

    fn lud(responses: Vec<CommandOutput>) -> (Ludusavi, Arc<FakeRunner>) {
        let runner = Arc::new(FakeRunner::new(responses));
        (
            Ludusavi::with_runner("/l", "/cfg", Box::new(runner.clone())),
            runner,
        )
    }

    fn identity(title: &str) -> GameIdentity {
        GameIdentity {
            title: title.into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn steam_id_short_circuits_everything() {
        let (l, runner) = lud(vec![FakeRunner::ok(r#"{"games":{"Celeste":{}}}"#)]);
        let id = GameIdentity {
            title: "Celeste (2018)".into(),
            steam_app_id: Some(504230),
        };

        let m = resolve(&l, &id).await.unwrap();
        assert_eq!(m, TitleMatch::Certain("Celeste".into()));
        // Exactly one lookup: no title searches were needed.
        assert_eq!(runner.call_count(), 1);
        assert!(runner.call(0).contains(&"--steam-id".to_string()));
    }

    #[tokio::test]
    async fn falls_through_to_exact_title_when_no_ids() {
        let (l, runner) = lud(vec![FakeRunner::ok(r#"{"games":{"Hades":{}}}"#)]);
        let m = resolve(&l, &identity("Hades")).await.unwrap();
        assert_eq!(m, TitleMatch::Certain("Hades".into()));
        assert_eq!(runner.call_count(), 1);
    }

    #[tokio::test]
    async fn single_normalized_hit_is_certain() {
        let (l, runner) = lud(vec![
            FakeRunner::ok(r#"{"games":{}}"#),                 // exact: miss
            FakeRunner::ok(r#"{"games":{"Outer Wilds":{}}}"#), // normalized: one hit
        ]);
        let m = resolve(&l, &identity("outer wilds")).await.unwrap();
        assert_eq!(m, TitleMatch::Certain("Outer Wilds".into()));
        assert!(runner.call(1).contains(&"--normalized".to_string()));
    }

    #[tokio::test]
    async fn multiple_normalized_hits_need_confirmation() {
        let (l, _) = lud(vec![
            FakeRunner::ok(r#"{"games":{}}"#),
            FakeRunner::ok(r#"{"games":{"Doom":{},"Doom II":{}}}"#),
        ]);
        let m = resolve(&l, &identity("doom")).await.unwrap();
        match m {
            TitleMatch::Ambiguous(c) => assert_eq!(c.len(), 2),
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn high_fuzzy_score_is_still_never_accepted_unattended() {
        let (l, _) = lud(vec![
            FakeRunner::ok(r#"{"games":{}}"#),
            FakeRunner::ok(r#"{"games":{}}"#),
            FakeRunner::ok(r#"{"games":{"Celeste":{"score":0.98}}}"#),
        ]);
        let m = resolve(&l, &identity("Celest")).await.unwrap();
        // A lone fuzzy hit is still confirmed with the user.
        assert!(matches!(m, TitleMatch::Ambiguous(_)));
        assert_eq!(m.unattended(), None);
    }

    #[tokio::test]
    async fn weak_fuzzy_candidates_are_discarded() {
        let (l, _) = lud(vec![
            FakeRunner::ok(r#"{"games":{}}"#),
            FakeRunner::ok(r#"{"games":{}}"#),
            FakeRunner::ok(r#"{"games":{"Something Else":{"score":0.31}}}"#),
        ]);
        let m = resolve(&l, &identity("Totally Unknown Game"))
            .await
            .unwrap();
        assert_eq!(m, TitleMatch::None);
    }

    #[tokio::test]
    async fn candidates_are_ranked_best_first() {
        let (l, _) = lud(vec![
            FakeRunner::ok(r#"{"games":{}}"#),
            FakeRunner::ok(r#"{"games":{}}"#),
            FakeRunner::ok(r#"{"games":{"Far":{"score":0.83},"Near":{"score":0.95}}}"#),
        ]);
        match resolve(&l, &identity("nearish")).await.unwrap() {
            TitleMatch::Ambiguous(c) => {
                assert_eq!(c[0].title, "Near");
                assert_eq!(c[1].title, "Far");
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn fuzzy_floor_drops_noise_but_keeps_real_near_misses() {
        // Real Ludusavi 0.31 output for the query "celest".
        let (l, _) = lud(vec![
            FakeRunner::ok(r#"{"games":{}}"#),
            FakeRunner::ok(r#"{"games":{}}"#),
            FakeRunner::ok(
                r#"{"games":{"Aces and Adventures":{"score":0.75},"Celeste":{"score":0.8492},"Celestial":{"score":0.7963}}}"#,
            ),
        ]);
        match resolve(&l, &identity("celest")).await.unwrap() {
            TitleMatch::Ambiguous(c) => {
                let titles: Vec<_> = c.iter().map(|x| x.title.as_str()).collect();
                assert_eq!(titles, vec!["Celeste"]);
            }
            other => panic!("expected ambiguous, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn steam_id_matching_nothing_falls_through() {
        let (l, runner) = lud(vec![
            FakeRunner::ok(r#"{"games":{}}"#),                // steam id: miss
            FakeRunner::ok(r#"{"games":{"Indie Game":{}}}"#), // exact title: hit
        ]);
        let id = GameIdentity {
            title: "Indie Game".into(),
            steam_app_id: Some(999999),
        };
        let m = resolve(&l, &id).await.unwrap();
        assert_eq!(m, TitleMatch::Certain("Indie Game".into()));
        assert_eq!(runner.call_count(), 2);
    }
}
