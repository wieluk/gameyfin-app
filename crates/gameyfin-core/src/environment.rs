//! Per-game environment variables as `KEY=value` lines, split with [`crate::arguments::split`]
//! so quoting works but a pasted value can never reach a shell.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Proton features a game can opt into, offered as switches rather than typed variables.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct LaunchToggles {
    /// Wine's Wayland driver instead of XWayland.
    pub wayland: bool,
    /// 32-bit games through WOW64, so no 32-bit system libraries are needed.
    pub wow64: bool,
}

/// The variables the switches set. Plain Wine reads neither, so only Proton gets them.
pub fn for_toggles(toggles: &LaunchToggles, proton: bool) -> Vec<(String, String)> {
    if !proton {
        return Vec::new();
    }
    [
        (toggles.wayland, "PROTON_ENABLE_WAYLAND"),
        (toggles.wow64, "PROTON_USE_WOW64"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, key)| (key.to_string(), "1".to_string()))
    .collect()
}

/// Asks Proton for its gamepad helper on every window. Left alone, Proton limits it to the
/// dialogs it recognises, and a setup wizard is not one. A value already set is kept.
pub fn gamepad_ui(environment: &mut BTreeMap<String, String>) {
    environment
        .entry("PROTON_USE_XALIA".to_string())
        .or_insert_with(|| "1".to_string());
}

/// Turns Wine's audio drivers off for one process tree, so an installer's music stays quiet
/// while the prefix, and so the game, keeps its sound. Overrides already set win per DLL.
pub fn without_audio(environment: &mut BTreeMap<String, String>) {
    const SILENT: &str = "winepulse.drv=d;winealsa.drv=d;wineoss.drv=d";
    let current = environment
        .get("WINEDLLOVERRIDES")
        .cloned()
        .unwrap_or_default();
    let merged =
        crate::DllOverrides::parse(SILENT).merged_with(crate::DllOverrides::parse(&current));
    environment.insert("WINEDLLOVERRIDES".to_string(), merged.to_env());
}

/// Read a typed block into variables, ignoring blank lines and `#` comments.
pub fn parse(input: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in input.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // One line can hold several assignments, which is how a ProtonDB line is written.
        for token in crate::arguments::split(line) {
            let Some((key, value)) = token.split_once('=') else {
                continue;
            };
            let key = key.trim();
            if !key.is_empty() {
                out.insert(key.to_string(), value.to_string());
            }
        }
    }
    out
}

/// Render variables back into the block a user sees.
pub fn format(vars: &BTreeMap<String, String>) -> String {
    vars.iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_is_turned_off_without_losing_other_overrides() {
        let mut env = BTreeMap::from([(
            "WINEDLLOVERRIDES".to_string(),
            "mscoree=;winealsa.drv=b".to_string(),
        )]);
        without_audio(&mut env);
        let value = &env["WINEDLLOVERRIDES"];
        assert!(value.contains("mscoree="), "{value}");
        assert!(value.contains("winepulse.drv=d"), "{value}");
        // Set by hand for this game, so it stays.
        assert!(value.contains("winealsa.drv=b"), "{value}");
    }

    #[test]
    fn switches_set_their_proton_variable_only_when_on() {
        let both = LaunchToggles {
            wayland: true,
            wow64: true,
        };
        assert_eq!(
            for_toggles(&both, true),
            vec![
                ("PROTON_ENABLE_WAYLAND".to_string(), "1".to_string()),
                ("PROTON_USE_WOW64".to_string(), "1".to_string()),
            ]
        );
        let wow64 = LaunchToggles {
            wow64: true,
            ..LaunchToggles::default()
        };
        assert_eq!(
            for_toggles(&wow64, true),
            vec![("PROTON_USE_WOW64".to_string(), "1".to_string())]
        );
        assert!(for_toggles(&LaunchToggles::default(), true).is_empty());
    }

    #[test]
    fn the_gamepad_helper_is_asked_for_unless_a_value_was_typed() {
        let mut environment = BTreeMap::new();
        gamepad_ui(&mut environment);
        assert_eq!(environment["PROTON_USE_XALIA"], "1");

        let mut typed = parse("PROTON_USE_XALIA=0");
        gamepad_ui(&mut typed);
        assert_eq!(typed["PROTON_USE_XALIA"], "0");
    }

    #[test]
    fn plain_wine_gets_no_proton_variables() {
        let both = LaunchToggles {
            wayland: true,
            wow64: true,
        };
        assert!(for_toggles(&both, false).is_empty());
    }

    fn parsed(input: &str) -> Vec<(String, String)> {
        parse(input).into_iter().collect()
    }

    #[test]
    fn one_assignment_per_line_is_the_common_case() {
        assert_eq!(
            parsed("DXVK_HUD=fps\nVKD3D_CONFIG=dxr11"),
            vec![
                ("DXVK_HUD".to_string(), "fps".to_string()),
                ("VKD3D_CONFIG".to_string(), "dxr11".to_string()),
            ]
        );
    }

    #[test]
    fn a_pasted_protondb_line_holding_several_assignments_is_understood() {
        assert_eq!(
            parsed("PROTON_USE_WINED3D=1 DXVK_HUD=fps"),
            vec![
                ("DXVK_HUD".to_string(), "fps".to_string()),
                ("PROTON_USE_WINED3D".to_string(), "1".to_string()),
            ]
        );
    }

    #[test]
    fn a_quoted_value_keeps_its_spaces() {
        assert_eq!(
            parsed(r#"WINEDLLOVERRIDES="d3d11=n,b;dxgi=n,b""#),
            vec![(
                "WINEDLLOVERRIDES".to_string(),
                "d3d11=n,b;dxgi=n,b".to_string()
            )]
        );
    }

    #[test]
    fn blank_lines_comments_and_lines_without_an_equals_sign_are_dropped() {
        assert_eq!(parsed("\n  \n# DXVK_HUD=fps\njust-a-word\n"), vec![]);
    }

    #[test]
    fn an_empty_value_is_kept_because_unsetting_is_a_real_intent() {
        assert_eq!(
            parsed("DXVK_HUD="),
            vec![("DXVK_HUD".to_string(), String::new())]
        );
    }

    #[test]
    fn shell_syntax_is_not_interpreted() {
        // The value is taken as written, so nothing here reaches a shell.
        assert_eq!(
            parsed("EVIL=$(rm -rf /)"),
            vec![("EVIL".to_string(), "$(rm".to_string())]
        );
    }

    #[test]
    fn the_block_round_trips_through_parse_and_format() {
        let text = "DXVK_HUD=fps\nVKD3D_CONFIG=dxr11";
        assert_eq!(format(&parse(text)), text);
    }
}
