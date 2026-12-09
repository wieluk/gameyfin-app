//! Reading controllers on a dedicated thread, since `gilrs` polls and is not `Send`. Directions
//! repeat here, where the cadence is steady; what a button does is the frontend's call.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WindowEvent};

/// How often the pad is sampled. 60Hz: fast enough that a press never feels dropped.
const POLL_INTERVAL: Duration = Duration::from_millis(16);

/// The pace with no pad, reading off or the window behind another: quick enough to notice a pad
/// arriving, slow enough that an idle app is not waking the CPU sixty times a second.
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// How long a direction is held before repeating: long enough that one deliberate press
/// moves exactly one item.
const REPEAT_DELAY: Duration = Duration::from_millis(400);

/// The cadence once repeating has started.
const REPEAT_INTERVAL: Duration = Duration::from_millis(140);

/// Held this long past the first repeat, a direction speeds up for long lists.
const REPEAT_SPEEDUP_AFTER: Duration = Duration::from_millis(1000);

/// The cadence after speeding up.
const REPEAT_FAST_INTERVAL: Duration = Duration::from_millis(80);

/// How far the left stick must be pushed to count as a direction. Well past the dead zone, so
/// a stick resting near it, or springing back through the centre, does not move the focus.
const STICK_PRESS: f32 = 0.5;

/// How far a held direction may ease off before it counts as released.
const STICK_RELEASE: f32 = 0.35;

/// Bends the right stick's response: a gentle push scrolls slowly, a full one fast.
const SCROLL_CURVE: f32 = 1.8;

/// Past this, a trigger counts as pressed.
const TRIGGER_PRESS: f32 = 0.65;

/// Below this, it counts as released. The gap stops a half-held trigger chattering.
const TRIGGER_RELEASE: f32 = 0.45;

/// How long the pad in use must rest before another takes over. A mirrored copy of it
/// (Steam Input, a streaming host) reports the same input within this, so it never counts.
const SWITCH_IDLE: Duration = Duration::from_millis(1000);

/// How far another pad's stick must go to take over, so drift or a nudge on the shelf cannot.
const SWITCH_AXIS: f32 = 0.5;

/// How long a hold button must stay down to count. Mirrored by the `pad-hold` animation in styles.css.
const HOLD_TIME: Duration = Duration::from_millis(700);

/// A logical button, named for what the frontend binds rather than for a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum Button {
    South,
    East,
    West,
    North,
    LeftBumper,
    RightBumper,
    LeftTrigger,
    RightTrigger,
    Select,
    Start,
    Up,
    Down,
    Left,
    Right,
}

impl Button {
    /// Directions auto-repeat when held; face buttons must not.
    fn repeats(self) -> bool {
        matches!(
            self,
            Button::Up | Button::Down | Button::Left | Button::Right
        )
    }

    /// Buttons whose action needs a deliberate hold, so they also report holding and letting go.
    fn holds(self) -> bool {
        matches!(self, Button::West)
    }
}

/// Where a button is in its press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum Phase {
    Press,
    /// A held direction firing again, which activating a button must ignore.
    Repeat,
    /// A hold button kept down for [`HOLD_TIME`]. Sent once per press.
    Hold,
    /// A hold button let go, so the frontend can drop its countdown.
    Release,
}

/// One button event, sent to the webview.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
struct ButtonEvent {
    button: Button,
    phase: Phase,
}

/// A hold button that is down: the raw button is read back each poll to see it let go.
struct Holding {
    raw: gilrs::Button,
    button: Button,
    since: Instant,
    fired: bool,
}

impl Holding {
    /// What to send this poll, given whether the button is still down.
    fn update(&mut self, down: bool, now: Instant) -> Option<Phase> {
        if !down {
            return Some(Phase::Release);
        }
        if !self.fired && now.duration_since(self.since) >= HOLD_TIME {
            self.fired = true;
            return Some(Phase::Hold);
        }
        None
    }
}

/// Right stick position for continuous scrolling: 0 at the dead zone, 1 at full push, curved.
#[derive(Debug, Clone, Copy, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
struct AxisEvent {
    right_x: f32,
    right_y: f32,
}

/// Whether a controller is attached at all.
#[derive(Default, Debug, Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionEvent {
    connected: bool,
    /// The pad's name, for showing which one is in use.
    name: Option<String>,
}

/// Lets the poll thread be told to stop reading without being torn down.
#[derive(Clone, Default)]
pub struct Handle {
    enabled: Arc<AtomicBool>,
    focused: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    name: Arc<std::sync::RwLock<Option<String>>>,
    deadzone: Arc<std::sync::RwLock<f32>>,
}

impl Handle {
    pub fn new(enabled: bool, deadzone: f64) -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(enabled)),
            focused: Arc::new(AtomicBool::new(true)),
            connected: Arc::new(AtomicBool::new(false)),
            name: Arc::default(),
            deadzone: Arc::new(std::sync::RwLock::new(deadzone as f32)),
        }
    }

    /// Turn reading on or off. Takes effect on the next poll.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    /// Whether the app's window is in front. Takes effect on the next poll.
    pub fn set_focused(&self, focused: bool) {
        self.focused.store(focused, Ordering::Relaxed);
    }

    pub fn set_deadzone(&self, deadzone: f64) {
        if let Ok(mut slot) = self.deadzone.write() {
            *slot = deadzone.clamp(0.05, 0.9) as f32;
        }
    }

    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Whether a controller is attached and being read. Always false while reading is off.
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    /// The pad in use and its name, for a window that missed the `gamepad-connection` event.
    pub fn connection(&self) -> ConnectionEvent {
        ConnectionEvent {
            connected: self.connected(),
            name: self.name.read().ok().and_then(|name| name.clone()),
        }
    }

    fn set_connection(&self, name: Option<&str>) {
        if let Ok(mut slot) = self.name.write() {
            *slot = name.map(str::to_string);
        }
        self.connected.store(name.is_some(), Ordering::Relaxed);
    }

    fn focused(&self) -> bool {
        self.focused.load(Ordering::Relaxed)
    }

    fn deadzone(&self) -> f32 {
        self.deadzone.read().map(|d| *d).unwrap_or(0.25)
    }
}

/// Translate a `gilrs` button into ours, ignoring the ones nothing is bound to.
fn map_button(button: gilrs::Button) -> Option<Button> {
    use gilrs::Button as G;
    Some(match button {
        G::South => Button::South,
        G::East => Button::East,
        G::West => Button::West,
        G::North => Button::North,
        G::LeftTrigger => Button::LeftBumper,
        G::RightTrigger => Button::RightBumper,
        G::LeftTrigger2 => Button::LeftTrigger,
        G::RightTrigger2 => Button::RightTrigger,
        G::Select => Button::Select,
        G::Start => Button::Start,
        G::DPadUp => Button::Up,
        G::DPadDown => Button::Down,
        G::DPadLeft => Button::Left,
        G::DPadRight => Button::Right,
        _ => return None,
    })
}

/// The direction a stick position means, given the one it meant last poll. The larger axis
/// wins, so a diagonal push moves focus once rather than twice.
fn stick_direction(x: f32, y: f32, deadzone: f32, held: Option<Button>) -> Option<Button> {
    let press = STICK_PRESS.max(deadzone);
    if x.abs().max(y.abs()) >= press {
        return Some(if x.abs() > y.abs() {
            if x > 0.0 {
                Button::Right
            } else {
                Button::Left
            }
        } else {
            // gilrs reports the stick's Y as positive when pushed up.
            if y > 0.0 {
                Button::Up
            } else {
                Button::Down
            }
        });
    }
    let release = STICK_RELEASE.max(deadzone).min(press);
    held.filter(|direction| {
        let along = match direction {
            Button::Up => y,
            Button::Down => -y,
            Button::Right => x,
            Button::Left => -x,
            _ => 0.0,
        };
        along >= release
    })
}

/// A right stick axis for scrolling: see `AxisEvent`.
fn scroll_amount(value: f32, deadzone: f32) -> f32 {
    let past = ((value.abs() - deadzone) / (1.0 - deadzone)).clamp(0.0, 1.0);
    past.powf(SCROLL_CURVE).copysign(value)
}

/// Tracks how long a direction has been held, and when it should fire again.
struct Repeater {
    held: Option<Button>,
    since: Instant,
    last_fired: Instant,
}

impl Repeater {
    fn new() -> Self {
        Self {
            held: None,
            since: Instant::now(),
            last_fired: Instant::now(),
        }
    }

    /// Report the direction currently held, returning one if it should fire now.
    fn update(&mut self, direction: Option<Button>) -> Option<(Button, bool)> {
        let now = Instant::now();
        match direction {
            None => {
                self.held = None;
                None
            }
            Some(button) if self.held != Some(button) => {
                // A new direction fires at once, then waits out the delay.
                self.held = Some(button);
                self.since = now;
                self.last_fired = now;
                Some((button, false))
            }
            Some(button) => {
                if now.duration_since(self.since) < REPEAT_DELAY {
                    return None;
                }
                let interval =
                    if now.duration_since(self.since) >= REPEAT_DELAY + REPEAT_SPEEDUP_AFTER {
                        REPEAT_FAST_INTERVAL
                    } else {
                        REPEAT_INTERVAL
                    };
                if now.duration_since(self.last_fired) < interval {
                    return None;
                }
                self.last_fired = now;
                Some((button, true))
            }
        }
    }
}

#[derive(Default)]
struct TriggerState {
    pressed: bool,
}

impl TriggerState {
    /// True when the trigger has just crossed into being pressed.
    fn update(&mut self, value: f32) -> bool {
        if self.pressed {
            if value < TRIGGER_RELEASE {
                self.pressed = false;
            }
            false
        } else if value > TRIGGER_PRESS {
            self.pressed = true;
            true
        } else {
            false
        }
    }
}

/// Which pad drives the app. The one in use keeps it until it rests, and only its input counts,
/// so a copy of it cannot double a press. Generic so the rules are testable without pads.
struct PadChoice<Id> {
    current: Option<Id>,
    /// None while the current pad was only picked as a fallback, so any pad may take over.
    last_input: Option<Instant>,
}

impl<Id: Copy + PartialEq> PadChoice<Id> {
    fn new() -> Self {
        Self {
            current: None,
            last_input: None,
        }
    }

    /// Input from `id`: whether it counts. It makes `id` the current pad when that one rests.
    fn input(&mut self, id: Id, now: Instant) -> bool {
        let resting = self
            .last_input
            .is_none_or(|at| now.duration_since(at) >= SWITCH_IDLE);
        if self.current != Some(id) && !resting {
            return false;
        }
        self.current = Some(id);
        self.last_input = Some(now);
        true
    }

    /// The current pad is still held, which sends no events but is use all the same.
    fn held(&mut self, now: Instant) {
        if self.current.is_some() {
            self.last_input = Some(now);
        }
    }

    fn disconnected(&mut self, id: Id) {
        if self.current == Some(id) {
            *self = Self::new();
        }
    }

    /// A pad to read before any is used. Unused, so the first pad touched takes over.
    fn fallback(&mut self, id: Id) {
        self.current = Some(id);
        self.last_input = None;
    }
}

/// Starts the polling thread. A plain thread, not a task: `gilrs` is not `Send` and wants
/// polling rather than awaiting.
pub fn spawn(app: AppHandle, handle: Handle) {
    std::thread::Builder::new()
        .name("gamepad".into())
        .spawn(move || run(app, handle))
        .map(|_| ())
        .unwrap_or_else(|e| tracing::warn!("could not start the gamepad thread: {e}"));
}

/// Follows the main window's focus, so a controller drives the app only while it is in front.
pub fn follow_focus(app: &AppHandle, handle: Handle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    handle.set_focused(crate::notify::is_focused(app));
    window.on_window_event(move |event| {
        if let WindowEvent::Focused(focused) = event {
            handle.set_focused(*focused);
        }
    });
}

fn run(app: AppHandle, handle: Handle) {
    let mut gilrs = match gilrs::Gilrs::new() {
        Ok(gilrs) => gilrs,
        Err(e) => {
            // Entirely survivable: a machine with no input devices, or a sandbox without
            // permission to read them. The app works from the keyboard and mouse.
            tracing::info!("controller support unavailable: {e}");
            return;
        }
    };

    tracing::info!("gamepad polling started");
    let mut repeater = Repeater::new();
    let mut holding: Option<Holding> = None;
    let mut stick_held: Option<Button> = None;
    let mut left_trigger = TriggerState::default();
    let mut right_trigger = TriggerState::default();
    let mut connected = false;
    let mut choice = PadChoice::new();
    // The pad the frontend was last told about, so a switch updates the name only.
    let mut announced: Option<gilrs::GamepadId> = None;

    loop {
        let active = connected && handle.enabled() && handle.focused();
        let interval = if active {
            POLL_INTERVAL
        } else {
            IDLE_POLL_INTERVAL
        };
        std::thread::sleep(interval);

        // Events must be drained even while disabled, or the queue grows without bound
        // and re-enabling replays every press made in between.
        let mut events = Vec::new();
        while let Some(event) = gilrs.next_event() {
            events.push(event);
        }
        // The current pad first, so its mirrored copy in the same batch cannot take over.
        events.sort_by_key(|event| choice.current != Some(event.id));

        let now = Instant::now();
        let deadzone = handle.deadzone();
        let mut pressed = Vec::new();
        for event in events {
            match event.event {
                gilrs::EventType::ButtonPressed(button, _) => {
                    if !choice.input(event.id, now) {
                        continue;
                    }
                    if let Some(mapped) = map_button(button) {
                        // Directions are driven by the held-state scan below so the d-pad and
                        // the stick repeat identically; a raw press here would double them up.
                        if !mapped.repeats() {
                            pressed.push(mapped);
                        }
                        if mapped.holds() {
                            holding = Some(Holding {
                                raw: button,
                                button: mapped,
                                since: now,
                                fired: false,
                            });
                        }
                    }
                }
                gilrs::EventType::AxisChanged(axis, value, _) => {
                    let threshold = if choice.current == Some(event.id) {
                        deadzone
                    } else if takes_over(axis) {
                        SWITCH_AXIS.max(deadzone)
                    } else {
                        continue;
                    };
                    if value.abs() >= threshold {
                        choice.input(event.id, now);
                    }
                }
                gilrs::EventType::Disconnected => choice.disconnected(event.id),
                _ => {}
            }
        }

        if !handle.enabled() {
            if connected {
                connected = false;
                announced = None;
                handle.set_connection(None);
                let _ = app.emit(
                    "gamepad-connection",
                    ConnectionEvent {
                        connected: false,
                        name: None,
                    },
                );
            }
            continue;
        }

        if choice
            .current
            .is_none_or(|id| gilrs.connected_gamepad(id).is_none())
        {
            match gilrs.gamepads().find(|(_, pad)| pad.is_connected()) {
                Some((id, _)) => choice.fallback(id),
                None => choice = PadChoice::new(),
            }
        }
        let active = choice
            .current
            .and_then(|id| gilrs.connected_gamepad(id).map(|pad| (id, pad)));

        let Some((id, pad)) = active else {
            if connected {
                connected = false;
                announced = None;
                handle.set_connection(None);
                tracing::info!("controller disconnected");
                let _ = app.emit(
                    "gamepad-connection",
                    ConnectionEvent {
                        connected: false,
                        name: None,
                    },
                );
            }
            continue;
        };

        if announced != Some(id) {
            if connected {
                tracing::info!(name = pad.name(), "switched to another controller");
            } else {
                tracing::info!(name = pad.name(), "controller connected");
            }
            connected = true;
            announced = Some(id);
            // Held directions and triggers belong to the pad they were read from.
            repeater = Repeater::new();
            holding = None;
            stick_held = None;
            left_trigger = TriggerState::default();
            right_trigger = TriggerState::default();
            handle.set_connection(Some(pad.name()));
            let _ = app.emit(
                "gamepad-connection",
                ConnectionEvent {
                    connected: true,
                    name: Some(pad.name().to_string()),
                },
            );
        }

        // A pad is read from the device rather than from the window, so presses keep arriving
        // while another program has focus. They are still tracked, only not delivered: a button
        // meant for the game in front must not also drive the library behind it.
        let deliver = handle.focused();
        let send = |button, phase| {
            if deliver {
                let _ = app.emit("gamepad-button", ButtonEvent { button, phase });
            }
        };

        for button in pressed {
            send(button, Phase::Press);
        }
        if let Some(hold) = holding.as_mut() {
            let phase = hold.update(pad.is_pressed(hold.raw), now);
            if let Some(phase) = phase {
                send(hold.button, phase);
            }
            if phase == Some(Phase::Release) {
                holding = None;
            }
        }

        // Triggers are axes on most pads and buttons on some, so both are read and the
        // hysteresis state settles which it was.
        let lt =
            axis(&pad, gilrs::Axis::LeftZ).max(button_value(&pad, gilrs::Button::LeftTrigger2));
        let rt =
            axis(&pad, gilrs::Axis::RightZ).max(button_value(&pad, gilrs::Button::RightTrigger2));
        if left_trigger.update(lt) {
            send(Button::LeftTrigger, Phase::Press);
        }
        if right_trigger.update(rt) {
            send(Button::RightTrigger, Phase::Press);
        }

        // The d-pad and the left stick are one input as far as navigation is concerned.
        let dpad = held_direction(&pad);
        stick_held = stick_direction(
            axis(&pad, gilrs::Axis::LeftStickX),
            axis(&pad, gilrs::Axis::LeftStickY),
            deadzone,
            stick_held,
        );
        let stick = stick_held;
        let direction = dpad.or(stick);
        if let Some((button, repeat)) = repeater.update(direction) {
            send(button, if repeat { Phase::Repeat } else { Phase::Press });
        }

        // The right stick scrolls, and is sent as a position rather than as steps.
        let right_x = axis(&pad, gilrs::Axis::RightStickX);
        let right_y = axis(&pad, gilrs::Axis::RightStickY);
        let scrolling = right_x.abs() >= deadzone || right_y.abs() >= deadzone;
        if deliver && scrolling {
            let _ = app.emit(
                "gamepad-axis",
                AxisEvent {
                    right_x: scroll_amount(right_x, deadzone),
                    right_y: scroll_amount(right_y, deadzone),
                },
            );
        }

        if direction.is_some()
            || scrolling
            || left_trigger.pressed
            || right_trigger.pressed
            || holding.is_some()
        {
            choice.held(now);
        }
    }
}

/// The axes a resting pad cannot move by itself. Triggers are left out: some rest at full
/// travel, so a value past the threshold says nothing about a hand on them.
fn takes_over(axis: gilrs::Axis) -> bool {
    use gilrs::Axis as A;
    matches!(
        axis,
        A::LeftStickX | A::LeftStickY | A::RightStickX | A::RightStickY | A::DPadX | A::DPadY
    )
}

fn axis(pad: &gilrs::Gamepad<'_>, axis: gilrs::Axis) -> f32 {
    pad.axis_data(axis).map(|data| data.value()).unwrap_or(0.0)
}

fn button_value(pad: &gilrs::Gamepad<'_>, button: gilrs::Button) -> f32 {
    pad.button_data(button)
        .map(|data| data.value())
        .unwrap_or(0.0)
}

fn held_direction(pad: &gilrs::Gamepad<'_>) -> Option<Button> {
    for (button, direction) in [
        (gilrs::Button::DPadUp, Button::Up),
        (gilrs::Button::DPadDown, Button::Down),
        (gilrs::Button::DPadLeft, Button::Left),
        (gilrs::Button::DPadRight, Button::Right),
    ] {
        if pad.is_pressed(button) {
            return Some(direction);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_pad_touched_takes_over_from_a_fallback() {
        // An idle virtual pad listed first must not keep the one in the player's hands out.
        let now = Instant::now();
        let mut choice = PadChoice::new();
        choice.fallback(1);
        assert!(choice.input(2, now));
        assert_eq!(choice.current, Some(2));
    }

    #[test]
    fn a_copy_of_the_pad_in_use_does_not_count() {
        // Steam Input mirrors a pad as a second one, which would otherwise double every press.
        let now = Instant::now();
        let mut choice = PadChoice::new();
        assert!(choice.input(1, now));
        assert!(!choice.input(2, now));
        assert!(!choice.input(2, now + SWITCH_IDLE / 2));
        assert_eq!(choice.current, Some(1));
    }

    #[test]
    fn another_pad_takes_over_once_the_current_one_rests() {
        let now = Instant::now();
        let mut choice = PadChoice::new();
        choice.input(1, now);
        assert!(choice.input(2, now + SWITCH_IDLE));
        assert_eq!(choice.current, Some(2));
    }

    #[test]
    fn holding_the_current_pad_keeps_it() {
        // A held direction sends no events, but the player is still using that pad.
        let now = Instant::now();
        let mut choice = PadChoice::new();
        choice.input(1, now);
        choice.held(now + SWITCH_IDLE / 2);
        assert!(!choice.input(2, now + SWITCH_IDLE));
    }

    #[test]
    fn unplugging_the_current_pad_frees_the_choice() {
        let now = Instant::now();
        let mut choice = PadChoice::new();
        choice.input(1, now);
        choice.disconnected(2);
        assert_eq!(choice.current, Some(1));
        choice.disconnected(1);
        assert!(choice.input(2, now));
    }

    #[test]
    fn a_hold_fires_once_after_the_hold_time_and_then_releases() {
        let start = Instant::now();
        let mut hold = Holding {
            raw: gilrs::Button::West,
            button: Button::West,
            since: start,
            fired: false,
        };
        assert_eq!(hold.update(true, start + Duration::from_millis(100)), None);
        assert_eq!(hold.update(true, start + HOLD_TIME), Some(Phase::Hold));
        assert_eq!(hold.update(true, start + HOLD_TIME * 2), None, "only once");
        assert_eq!(
            hold.update(false, start + HOLD_TIME * 3),
            Some(Phase::Release)
        );
    }

    #[test]
    fn a_quick_tap_releases_without_holding() {
        let start = Instant::now();
        let mut hold = Holding {
            raw: gilrs::Button::West,
            button: Button::West,
            since: start,
            fired: false,
        };
        assert_eq!(
            hold.update(false, start + Duration::from_millis(80)),
            Some(Phase::Release)
        );
    }

    #[test]
    fn only_directions_repeat() {
        // Auto-repeating "activate" would launch a game several times from one press.
        assert!(Button::Up.repeats());
        assert!(Button::Left.repeats());
        assert!(!Button::South.repeats());
        assert!(!Button::Start.repeats());
    }

    #[test]
    fn a_stick_inside_the_dead_zone_is_not_a_direction() {
        // A worn stick rests off centre; without this it reads as a held direction
        // forever and the focus never stops moving.
        assert_eq!(stick_direction(0.1, 0.1, 0.25, None), None);
        assert_eq!(stick_direction(0.0, 0.0, 0.25, None), None);
    }

    #[test]
    fn a_diagonal_push_resolves_to_one_direction() {
        // Firing both would move the focus two places from one gesture.
        assert_eq!(stick_direction(0.9, 0.4, 0.25, None), Some(Button::Right));
        assert_eq!(stick_direction(0.4, 0.9, 0.25, None), Some(Button::Up));
        assert_eq!(stick_direction(-0.9, 0.4, 0.25, None), Some(Button::Left));
        assert_eq!(stick_direction(0.4, -0.9, 0.25, None), Some(Button::Down));
    }

    #[test]
    fn a_larger_dead_zone_takes_more_push() {
        assert_eq!(stick_direction(0.6, 0.0, 0.25, None), Some(Button::Right));
        assert_eq!(stick_direction(0.6, 0.0, 0.7, None), None);
    }

    #[test]
    fn a_stick_resting_near_the_threshold_does_not_flicker() {
        assert_eq!(
            stick_direction(0.0, -0.3, 0.25, None),
            None,
            "not pushed far enough yet"
        );
        let held = stick_direction(0.0, -0.55, 0.25, None);
        assert_eq!(held, Some(Button::Down));
        // Easing off a little keeps the direction instead of releasing and pressing again.
        assert_eq!(stick_direction(0.0, -0.45, 0.25, held), Some(Button::Down));
        assert_eq!(stick_direction(0.0, -0.2, 0.25, held), None);
    }

    #[test]
    fn a_stick_springing_back_through_the_centre_moves_nothing() {
        // Let go after holding down, the stick overshoots upwards for a moment.
        assert_eq!(stick_direction(0.0, 0.3, 0.25, Some(Button::Down)), None);
    }

    #[test]
    fn scrolling_starts_gently_past_the_dead_zone() {
        assert_eq!(scroll_amount(0.2, 0.25), 0.0);
        assert_eq!(scroll_amount(1.0, 0.25), 1.0);
        assert_eq!(scroll_amount(-1.0, 0.25), -1.0);
        let half = scroll_amount(0.625, 0.25);
        assert!(
            half > 0.0 && half < 0.5,
            "halfway through the travel is slower than linear"
        );
        assert_eq!(scroll_amount(-0.625, 0.25), -half);
    }

    #[test]
    fn a_trigger_needs_a_full_release_before_it_fires_again() {
        // Without the gap, a trigger held near the threshold chatters.
        let mut trigger = TriggerState::default();
        assert!(!trigger.update(0.5), "below the press threshold");
        assert!(trigger.update(0.7), "crossed it");
        assert!(!trigger.update(0.9), "already pressed, not a new press");
        assert!(!trigger.update(0.5), "still above the release threshold");
        assert!(!trigger.update(0.2), "released, but that is not a press");
        assert!(trigger.update(0.7), "pressed again");
    }

    #[test]
    fn a_new_direction_fires_immediately() {
        let mut repeater = Repeater::new();
        assert_eq!(
            repeater.update(Some(Button::Down)),
            Some((Button::Down, false))
        );
        // Held, but not yet long enough to repeat.
        assert_eq!(repeater.update(Some(Button::Down)), None);
        // Changing direction fires at once rather than waiting out the old delay.
        assert_eq!(repeater.update(Some(Button::Up)), Some((Button::Up, false)));
    }

    #[test]
    fn releasing_clears_the_repeat() {
        let mut repeater = Repeater::new();
        repeater.update(Some(Button::Down));
        assert_eq!(repeater.update(None), None);
        // The same direction after a release is a fresh press, not a repeat.
        assert_eq!(
            repeater.update(Some(Button::Down)),
            Some((Button::Down, false))
        );
    }

    #[test]
    fn a_held_direction_repeats_once_the_delay_has_passed() {
        let mut repeater = Repeater::new();
        repeater.update(Some(Button::Down));
        // Rather than sleeping, wind the clock back past both thresholds.
        repeater.since -= REPEAT_DELAY + Duration::from_millis(10);
        repeater.last_fired -= REPEAT_INTERVAL + Duration::from_millis(10);
        assert_eq!(
            repeater.update(Some(Button::Down)),
            Some((Button::Down, true))
        );
        // And not again until the interval has passed once more.
        assert_eq!(repeater.update(Some(Button::Down)), None);
    }

    #[test]
    fn a_long_hold_repeats_faster() {
        let mut repeater = Repeater::new();
        repeater.update(Some(Button::Down));
        repeater.since -= REPEAT_DELAY + REPEAT_SPEEDUP_AFTER + Duration::from_millis(10);
        repeater.last_fired -= REPEAT_FAST_INTERVAL + Duration::from_millis(10);
        assert_eq!(
            repeater.update(Some(Button::Down)),
            Some((Button::Down, true))
        );
    }

    #[test]
    fn the_dead_zone_is_clamped_to_something_usable() {
        // A zero dead zone makes every pad drift; a huge one makes the stick feel dead.
        let handle = Handle::new(true, 0.25);
        handle.set_deadzone(0.0);
        assert!(handle.deadzone() >= 0.05);
        handle.set_deadzone(5.0);
        assert!(handle.deadzone() <= 0.9);
    }

    #[test]
    fn input_is_delivered_only_while_the_window_is_in_front() {
        // Otherwise a press meant for the game being played also moves the library behind it.
        let handle = Handle::new(true, 0.25);
        assert!(
            handle.focused(),
            "a window that has just started is in front"
        );
        handle.set_focused(false);
        assert!(!handle.focused());
        handle.set_focused(true);
        assert!(handle.focused());
    }

    #[test]
    fn reading_can_be_turned_off_and_on() {
        let handle = Handle::new(true, 0.25);
        assert!(handle.enabled());
        handle.set_enabled(false);
        assert!(!handle.enabled());
        handle.set_enabled(true);
        assert!(handle.enabled());
    }

    #[test]
    fn the_face_buttons_map_to_their_logical_names() {
        assert_eq!(map_button(gilrs::Button::South), Some(Button::South));
        assert_eq!(map_button(gilrs::Button::DPadLeft), Some(Button::Left));
        // Shoulder and trigger naming in gilrs is off by one from what people say aloud:
        // `LeftTrigger` is the bumper and `LeftTrigger2` the analogue trigger.
        assert_eq!(
            map_button(gilrs::Button::LeftTrigger),
            Some(Button::LeftBumper)
        );
        assert_eq!(
            map_button(gilrs::Button::LeftTrigger2),
            Some(Button::LeftTrigger)
        );
        assert_eq!(map_button(gilrs::Button::Unknown), None);
    }
}
