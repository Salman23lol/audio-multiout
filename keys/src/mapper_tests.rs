//! Tests for the mapping decision engine.

use super::*;
use crate::config::{Layer, Profile, Remap};

fn k(name: &str) -> Key {
    Key::parse(name).unwrap_or_else(|| panic!("unknown test key {name}"))
}

fn remap(from: &str, to: &str) -> Remap {
    Remap {
        from: k(from),
        to: Action::key(k(to)),
        on_double: None,
        enabled: true,
    }
}

/// One always-on profile with the given base remaps and layers.
fn config(remaps: Vec<Remap>, layers: Vec<Layer>) -> KeyConfig {
    KeyConfig {
        double_tap_ms: 250,
        enabled: true,
        profiles: vec![Profile {
            remaps,
            layers,
            ..Profile::new("Default")
        }],
    }
}

fn nav_layer(trigger: &str, remaps: Vec<Remap>) -> Layer {
    Layer {
        name: "Nav".into(),
        trigger: k(trigger),
        tap_sends_original: false,
        tap_action: None,
        remaps,
        enabled: true,
    }
}

// ---------------------------------------------------------------- base remaps

#[test]
fn unmapped_keys_pass_straight_through() {
    let mut m = Mapper::new(config(vec![remap("CapsLock", "LeftCtrl")], vec![]));
    assert_eq!(m.on_key(k("A"), true), Decision::passthrough());
    assert_eq!(m.on_key(k("A"), false), Decision::passthrough());
}

#[test]
fn a_remapped_key_presses_and_releases_its_target() {
    let mut m = Mapper::new(config(vec![remap("CapsLock", "LeftCtrl")], vec![]));

    let down = m.on_key(k("CapsLock"), true);
    assert!(down.swallow);
    assert_eq!(down.synth, vec![Synth::Down(k("LeftCtrl"))]);

    let up = m.on_key(k("CapsLock"), false);
    assert!(up.swallow);
    assert_eq!(up.synth, vec![Synth::Up(k("LeftCtrl"))]);
}

#[test]
fn modifiers_wrap_the_target_and_unwind_in_reverse() {
    let cfg = config(
        vec![Remap {
            on_double: None,
            enabled: true,
            from: k("F13"),
            to: Action::Key {
                key: k("S"),
                ctrl: true,
                shift: true,
                alt: false,
                win: false,
            },
        }],
        vec![],
    );
    let mut m = Mapper::new(cfg);

    assert_eq!(
        m.on_key(k("F13"), true).synth,
        vec![
            Synth::Down(k("LeftCtrl")),
            Synth::Down(k("LeftShift")),
            Synth::Down(k("S")),
        ]
    );
    // Release the key first, then the modifiers in reverse order.
    assert_eq!(
        m.on_key(k("F13"), false).synth,
        vec![
            Synth::Up(k("S")),
            Synth::Up(k("LeftShift")),
            Synth::Up(k("LeftCtrl")),
        ]
    );
}

#[test]
fn blocked_keys_vanish_in_both_directions() {
    let cfg = config(
        vec![Remap {
            on_double: None,
            enabled: true,
            from: k("CapsLock"),
            to: Action::Block,
        }],
        vec![],
    );
    let mut m = Mapper::new(cfg);

    assert_eq!(m.on_key(k("CapsLock"), true), Decision::swallow());
    assert_eq!(m.on_key(k("CapsLock"), false), Decision::swallow());
}

#[test]
fn text_is_typed_once_on_press_not_again_on_release() {
    let cfg = config(
        vec![Remap {
            on_double: None,
            enabled: true,
            from: k("F13"),
            to: Action::Text {
                text: "hello@example.com".into(),
            },
        }],
        vec![],
    );
    let mut m = Mapper::new(cfg);

    assert_eq!(
        m.on_key(k("F13"), true).synth,
        vec![Synth::Text("hello@example.com".into())]
    );
    // The release must not type it a second time.
    assert_eq!(m.on_key(k("F13"), false), Decision::swallow());
}

#[test]
fn holding_a_remapped_key_repeats_the_target() {
    let mut m = Mapper::new(config(vec![remap("A", "B")], vec![]));
    assert_eq!(m.on_key(k("A"), true).synth, vec![Synth::Down(k("B"))]);
    // Windows sends repeated downs while held; each must re-press the target
    // so auto-repeat still works.
    assert_eq!(m.on_key(k("A"), true).synth, vec![Synth::Down(k("B"))]);
    assert_eq!(m.on_key(k("A"), false).synth, vec![Synth::Up(k("B"))]);
}

// --------------------------------------------------------------------- layers

#[test]
fn holding_the_trigger_remaps_through_the_layer() {
    let cfg = config(
        vec![],
        vec![nav_layer("CapsLock", vec![remap("H", "Left"), remap("L", "Right")])],
    );
    let mut m = Mapper::new(cfg);

    // The trigger itself never reaches the system.
    assert_eq!(m.on_key(k("CapsLock"), true), Decision::swallow());

    assert_eq!(m.on_key(k("H"), true).synth, vec![Synth::Down(k("Left"))]);
    assert_eq!(m.on_key(k("H"), false).synth, vec![Synth::Up(k("Left"))]);

    assert_eq!(m.on_key(k("CapsLock"), false), Decision::swallow());

    // Layer is gone, so H is itself again.
    assert_eq!(m.on_key(k("H"), true), Decision::passthrough());
}

#[test]
fn keys_the_layer_does_not_define_fall_back_to_base_remaps() {
    let cfg = config(
        vec![remap("Q", "Escape")],
        vec![nav_layer("CapsLock", vec![remap("H", "Left")])],
    );
    let mut m = Mapper::new(cfg);
    m.on_key(k("CapsLock"), true);

    assert_eq!(m.on_key(k("Q"), true).synth, vec![Synth::Down(k("Escape"))]);
    // And a key defined nowhere still passes through.
    assert_eq!(m.on_key(k("Z"), true), Decision::passthrough());
}

#[test]
fn tapping_the_trigger_sends_its_tap_action() {
    let mut layer = nav_layer("CapsLock", vec![remap("H", "Left")]);
    layer.tap_sends_original = true;
    layer.tap_action = Some(Action::key(k("Escape")));
    let mut m = Mapper::new(config(vec![], vec![layer]));

    m.on_key(k("CapsLock"), true);
    let up = m.on_key(k("CapsLock"), false);
    assert_eq!(
        up.synth,
        vec![Synth::Down(k("Escape")), Synth::Up(k("Escape"))]
    );
}

#[test]
fn tap_defaults_to_the_trigger_key_itself() {
    let mut layer = nav_layer("CapsLock", vec![]);
    layer.tap_sends_original = true;
    let mut m = Mapper::new(config(vec![], vec![layer]));

    m.on_key(k("CapsLock"), true);
    assert_eq!(
        m.on_key(k("CapsLock"), false).synth,
        vec![Synth::Down(k("CapsLock")), Synth::Up(k("CapsLock"))]
    );
}

#[test]
fn using_the_layer_suppresses_the_tap() {
    let mut layer = nav_layer("CapsLock", vec![remap("H", "Left")]);
    layer.tap_sends_original = true;
    let mut m = Mapper::new(config(vec![], vec![layer]));

    m.on_key(k("CapsLock"), true);
    m.on_key(k("H"), true);
    m.on_key(k("H"), false);
    // The layer did its job, so releasing must not also emit CapsLock.
    assert_eq!(m.on_key(k("CapsLock"), false), Decision::swallow());
}

#[test]
fn any_key_counts_as_using_the_layer_even_if_unmapped() {
    let mut layer = nav_layer("CapsLock", vec![remap("H", "Left")]);
    layer.tap_sends_original = true;
    let mut m = Mapper::new(config(vec![], vec![layer]));

    m.on_key(k("CapsLock"), true);
    m.on_key(k("Z"), true); // passes through, but the layer was still held
    m.on_key(k("Z"), false);
    assert_eq!(m.on_key(k("CapsLock"), false), Decision::swallow());
}

#[test]
fn modifiers_alone_do_not_count_as_using_the_layer() {
    // Holding CapsLock and brushing Shift should still tap: Shift on its own
    // has no effect, so the user's intent was a tap.
    let mut layer = nav_layer("CapsLock", vec![]);
    layer.tap_sends_original = true;
    let mut m = Mapper::new(config(vec![], vec![layer]));

    m.on_key(k("CapsLock"), true);
    m.on_key(k("LeftShift"), true);
    m.on_key(k("LeftShift"), false);
    assert!(!m.on_key(k("CapsLock"), false).synth.is_empty());
}

#[test]
fn the_most_recent_layer_wins_when_two_are_held() {
    let cfg = config(
        vec![],
        vec![
            nav_layer("CapsLock", vec![remap("H", "Left")]),
            Layer {
                name: "Fn".into(),
                trigger: k("RightAlt"),
                remaps: vec![remap("H", "F1")],
                ..nav_layer("RightAlt", vec![])
            },
        ],
    );
    let mut m = Mapper::new(cfg);

    m.on_key(k("CapsLock"), true);
    m.on_key(k("RightAlt"), true);
    assert_eq!(m.on_key(k("H"), true).synth, vec![Synth::Down(k("F1"))]);

    // Drop the newer layer; the older one takes over again.
    m.on_key(k("H"), false);
    m.on_key(k("RightAlt"), false);
    assert_eq!(m.on_key(k("H"), true).synth, vec![Synth::Down(k("Left"))]);
}

#[test]
fn a_disabled_layer_does_not_trigger() {
    let mut layer = nav_layer("CapsLock", vec![remap("H", "Left")]);
    layer.enabled = false;
    let mut m = Mapper::new(config(vec![], vec![layer]));

    assert_eq!(m.on_key(k("CapsLock"), true), Decision::passthrough());
    assert_eq!(m.on_key(k("H"), true), Decision::passthrough());
}

#[test]
fn active_layer_names_are_reported_for_display() {
    let cfg = config(vec![], vec![nav_layer("CapsLock", vec![])]);
    let mut m = Mapper::new(cfg);
    assert!(m.active_layer_names().is_empty());
    m.on_key(k("CapsLock"), true);
    assert_eq!(m.active_layer_names(), vec!["Nav".to_string()]);
    m.on_key(k("CapsLock"), false);
    assert!(m.active_layer_names().is_empty());
}

// ------------------------------------------------------- releases stay honest

#[test]
fn a_key_held_past_its_layer_still_releases_the_right_target() {
    // Press H inside the layer (becomes Left), release the layer, then release
    // H. If the release were re-resolved it would emit H-up and leave Left
    // stuck down forever.
    let cfg = config(vec![], vec![nav_layer("CapsLock", vec![remap("H", "Left")])]);
    let mut m = Mapper::new(cfg);

    m.on_key(k("CapsLock"), true);
    assert_eq!(m.on_key(k("H"), true).synth, vec![Synth::Down(k("Left"))]);
    m.on_key(k("CapsLock"), false);

    assert_eq!(m.on_key(k("H"), false).synth, vec![Synth::Up(k("Left"))]);
}

#[test]
fn a_key_held_across_an_app_switch_still_releases_the_right_target() {
    let cfg = KeyConfig {
        double_tap_ms: 250,
        enabled: true,
        profiles: vec![
            Profile {
                apps: vec!["editor.exe".into()],
                remaps: vec![remap("F13", "Left")],
                ..Profile::new("Editor")
            },
            Profile {
                remaps: vec![remap("F13", "Right")],
                ..Profile::new("Default")
            },
        ],
    };
    let mut m = Mapper::new(cfg);

    m.set_foreground(Some("editor.exe".into()));
    assert_eq!(m.on_key(k("F13"), true).synth, vec![Synth::Down(k("Left"))]);

    // Alt-tab away while still holding the key.
    m.set_foreground(Some("chrome.exe".into()));
    assert_eq!(m.on_key(k("F13"), false).synth, vec![Synth::Up(k("Left"))]);
}

#[test]
fn a_key_held_across_a_config_change_still_releases_the_right_target() {
    let mut m = Mapper::new(config(vec![remap("F13", "Left")], vec![]));
    assert_eq!(m.on_key(k("F13"), true).synth, vec![Synth::Down(k("Left"))]);

    m.set_config(config(vec![remap("F13", "Right")], vec![]));
    assert_eq!(m.on_key(k("F13"), false).synth, vec![Synth::Up(k("Left"))]);
}

// ------------------------------------------------------------- per-app config

#[test]
fn the_foreground_app_selects_the_profile() {
    let cfg = KeyConfig {
        double_tap_ms: 250,
        enabled: true,
        profiles: vec![
            Profile {
                apps: vec!["code.exe".into()],
                remaps: vec![remap("F13", "F5")],
                ..Profile::new("Editor")
            },
            Profile {
                remaps: vec![remap("F13", "MediaPlayPause")],
                ..Profile::new("Default")
            },
        ],
    };
    let mut m = Mapper::new(cfg);

    m.set_foreground(Some("code.exe".into()));
    assert_eq!(m.on_key(k("F13"), true).synth, vec![Synth::Down(k("F5"))]);
    m.on_key(k("F13"), false);

    m.set_foreground(Some("spotify.exe".into()));
    assert_eq!(
        m.on_key(k("F13"), true).synth,
        vec![Synth::Down(k("MediaPlayPause"))]
    );
}

// ------------------------------------------------------------- global on/off

#[test]
fn a_disabled_config_passes_everything_through() {
    let mut cfg = config(vec![remap("CapsLock", "LeftCtrl")], vec![]);
    cfg.enabled = false;
    let mut m = Mapper::new(cfg);

    assert_eq!(m.on_key(k("CapsLock"), true), Decision::passthrough());
    assert_eq!(m.on_key(k("CapsLock"), false), Decision::passthrough());
}

#[test]
fn disabling_mid_hold_does_not_leave_state_behind() {
    let mut m = Mapper::new(config(vec![remap("A", "B")], vec![]));
    m.on_key(k("A"), true);

    let mut off = config(vec![remap("A", "B")], vec![]);
    off.enabled = false;
    m.set_config(off);
    assert_eq!(m.on_key(k("A"), false), Decision::passthrough());

    // Re-enabling starts clean rather than resuming a phantom hold.
    m.set_config(config(vec![remap("A", "B")], vec![]));
    assert_eq!(m.on_key(k("A"), true).synth, vec![Synth::Down(k("B"))]);
}

#[test]
fn held_layers_are_comparable_without_allocating() {
    // The hook callback uses this to avoid building display names on every
    // keystroke, so it must track activation exactly.
    let cfg = config(
        vec![],
        vec![
            nav_layer("CapsLock", vec![]),
            Layer {
                name: "Fn".into(),
                trigger: k("RightAlt"),
                ..nav_layer("RightAlt", vec![])
            },
        ],
    );
    let mut m = Mapper::new(cfg);

    let mut cached: Vec<Key> = Vec::new();
    assert!(!m.triggers_differ(&cached), "nothing held, nothing cached");

    m.on_key(k("CapsLock"), true);
    assert!(m.triggers_differ(&cached));
    cached.extend(m.active_triggers());
    assert_eq!(cached, vec![k("CapsLock")]);
    assert!(!m.triggers_differ(&cached));

    // A normal keystroke inside the layer must not look like a change.
    m.on_key(k("Z"), true);
    m.on_key(k("Z"), false);
    assert!(!m.triggers_differ(&cached));

    m.on_key(k("RightAlt"), true);
    assert!(m.triggers_differ(&cached));
    cached.clear();
    cached.extend(m.active_triggers());
    assert_eq!(cached, vec![k("CapsLock"), k("RightAlt")]);

    m.on_key(k("CapsLock"), false);
    m.on_key(k("RightAlt"), false);
    assert!(m.triggers_differ(&cached));
}

#[test]
fn a_disabled_remap_is_ignored_but_kept() {
    // Parking a mapping must leave the key alone entirely, not block it.
    let mut r = remap("CapsLock", "LeftCtrl");
    r.enabled = false;
    let mut m = Mapper::new(config(vec![r], vec![]));

    assert_eq!(m.on_key(k("CapsLock"), true), Decision::passthrough());
    assert_eq!(m.on_key(k("CapsLock"), false), Decision::passthrough());
}

#[test]
fn a_disabled_layer_remap_falls_through_to_the_base_mapping() {
    let mut layered = remap("H", "Left");
    layered.enabled = false;
    let mut m = Mapper::new(config(
        vec![remap("H", "Escape")],
        vec![nav_layer("CapsLock", vec![layered])],
    ));

    m.on_key(k("CapsLock"), true);
    assert_eq!(m.on_key(k("H"), true).synth, vec![Synth::Down(k("Escape"))]);
}

// ------------------------------------------------------------- double tap

/// A remap that does one thing on a single tap and another on a double.
fn dbl(from: &str, single: &str, double: &str) -> Remap {
    Remap {
        from: k(from),
        to: Action::key(k(single)),
        on_double: Some(Action::key(k(double))),
        enabled: true,
    }
}

#[test]
fn a_single_tap_waits_for_the_window_then_fires() {
    let mut m = Mapper::new(config(vec![dbl("PrintScreen", "MediaPrev", "Left")], vec![]));

    // Nothing may escape immediately: until the window closes we cannot know
    // which of the two actions was meant.
    assert_eq!(m.on_key_at(k("PrintScreen"), true, 1_000), Decision::swallow());
    assert_eq!(m.on_key_at(k("PrintScreen"), false, 1_060), Decision::swallow());
    assert!(m.has_pending());

    // Still inside the window: nothing yet.
    assert!(m.poll(1_100).is_empty());

    // Window closed: the single-tap action fires as a complete tap.
    assert_eq!(
        m.poll(1_260),
        vec![Synth::Down(k("MediaPrev")), Synth::Up(k("MediaPrev"))]
    );
    assert!(!m.has_pending());
    // And only once.
    assert!(m.poll(2_000).is_empty());
}

#[test]
fn a_second_tap_inside_the_window_fires_the_double_action_instead() {
    let mut m = Mapper::new(config(vec![dbl("Pause", "MediaNext", "Right")], vec![]));

    m.on_key_at(k("Pause"), true, 1_000);
    m.on_key_at(k("Pause"), false, 1_050);

    let second = m.on_key_at(k("Pause"), true, 1_180);
    assert_eq!(
        second.synth,
        vec![Synth::Down(k("Right")), Synth::Up(k("Right"))]
    );

    // The held-back single tap must be cancelled, not fired afterwards.
    assert!(!m.has_pending());
    assert!(m.poll(9_999).is_empty());
}

#[test]
fn a_second_tap_after_the_window_is_two_singles_not_a_double() {
    let mut m = Mapper::new(config(vec![dbl("Pause", "MediaNext", "Right")], vec![]));

    m.on_key_at(k("Pause"), true, 1_000);
    m.on_key_at(k("Pause"), false, 1_050);
    assert_eq!(
        m.poll(1_260),
        vec![Synth::Down(k("MediaNext")), Synth::Up(k("MediaNext"))]
    );

    // Well outside the window, so this starts a fresh single tap.
    assert_eq!(m.on_key_at(k("Pause"), true, 2_000), Decision::swallow());
    assert_eq!(
        m.poll(2_260),
        vec![Synth::Down(k("MediaNext")), Synth::Up(k("MediaNext"))]
    );
}

#[test]
fn three_taps_are_a_double_then_a_single() {
    let mut m = Mapper::new(config(vec![dbl("Pause", "MediaNext", "Right")], vec![]));

    m.on_key_at(k("Pause"), true, 1_000);
    let two = m.on_key_at(k("Pause"), true, 1_100);
    assert_eq!(two.synth, vec![Synth::Down(k("Right")), Synth::Up(k("Right"))]);

    // The third tap starts over rather than counting as part of the double.
    assert_eq!(m.on_key_at(k("Pause"), true, 1_200), Decision::swallow());
    assert_eq!(
        m.poll(1_460),
        vec![Synth::Down(k("MediaNext")), Synth::Up(k("MediaNext"))]
    );
}

#[test]
fn the_window_boundary_counts_as_a_double() {
    let mut m = Mapper::new(config(vec![dbl("Pause", "MediaNext", "Right")], vec![]));
    m.on_key_at(k("Pause"), true, 1_000);
    // Exactly at the limit: inclusive, so this is still a double tap.
    let second = m.on_key_at(k("Pause"), true, 1_250);
    assert_eq!(second.synth, vec![Synth::Down(k("Right")), Synth::Up(k("Right"))]);
}

#[test]
fn keys_without_a_double_action_stay_instant() {
    // Only the key that opted in pays the delay; everything else is immediate.
    let mut m = Mapper::new(config(
        vec![dbl("Pause", "MediaNext", "Right"), remap("CapsLock", "LeftCtrl")],
        vec![],
    ));

    assert_eq!(
        m.on_key_at(k("CapsLock"), true, 1_000).synth,
        vec![Synth::Down(k("LeftCtrl"))]
    );
    assert!(!m.has_pending());
}

#[test]
fn the_physical_release_of_a_double_tap_key_is_swallowed() {
    // Otherwise PrintScreen's own key-up would reach Windows and open the
    // snipping tool behind the remap.
    let mut m = Mapper::new(config(vec![dbl("PrintScreen", "MediaPrev", "Left")], vec![]));
    m.on_key_at(k("PrintScreen"), true, 1_000);
    assert_eq!(m.on_key_at(k("PrintScreen"), false, 1_040), Decision::swallow());
    m.poll(1_300);
    // Released again after the action fired: still must not leak through.
    assert_eq!(m.on_key_at(k("PrintScreen"), false, 1_400), Decision::swallow());
}

#[test]
fn double_tap_works_inside_a_layer() {
    let layer = Layer {
        name: "Media".into(),
        trigger: k("CapsLock"),
        remaps: vec![dbl("J", "MediaPlayPause", "Right")],
        ..nav_layer("CapsLock", vec![])
    };
    let mut m = Mapper::new(config(vec![], vec![layer]));

    m.on_key_at(k("CapsLock"), true, 1_000);
    assert_eq!(m.on_key_at(k("J"), true, 1_010), Decision::swallow());
    let second = m.on_key_at(k("J"), true, 1_120);
    assert_eq!(second.synth, vec![Synth::Down(k("Right")), Synth::Up(k("Right"))]);
}

#[test]
fn disabling_the_mapper_drops_a_pending_tap() {
    let mut m = Mapper::new(config(vec![dbl("Pause", "MediaNext", "Right")], vec![]));
    m.on_key_at(k("Pause"), true, 1_000);
    assert!(m.has_pending());

    let mut off = config(vec![dbl("Pause", "MediaNext", "Right")], vec![]);
    off.enabled = false;
    m.set_config(off);
    m.on_key_at(k("Pause"), false, 1_050);

    // Nothing may fire after the mapper was turned off.
    assert!(m.poll(9_999).is_empty());
}

#[test]
fn one_double_tap_key_does_not_swallow_anothers_held_back_tap() {
    // Two keys both carry a double tap, and both are tapped inside the
    // window — ordinary typing for somebody who has set several up. The first
    // key's single tap is being held back when the second is pressed, and it
    // still has to arrive: a keystroke that is silently dropped is the worst
    // thing a remapper can do.
    let mut m = Mapper::new(config(
        vec![dbl("Pause", "MediaNext", "Right"), dbl("F13", "MediaPrev", "Left")],
        vec![],
    ));

    m.on_key_at(k("Pause"), true, 1_000);
    m.on_key_at(k("Pause"), false, 1_030);

    // Second key, well inside the first key's window.
    let second = m.on_key_at(k("F13"), true, 1_100);

    // Pause's single tap has to have come out by now — either with this
    // event, or still waiting to be polled.
    let emitted: Vec<Synth> = second
        .synth
        .iter()
        .cloned()
        .chain(m.poll(1_400))
        .chain(m.poll(2_000))
        .collect();

    assert!(
        emitted.contains(&Synth::Down(k("MediaNext"))),
        "the first key's tap was dropped: got {emitted:?}"
    );
}

#[test]
fn the_exact_config_saved_on_this_machine_remaps_its_three_keys() {
    // End -> MediaPrev, PageUp -> MediaPlayPause, PageDown -> MediaNext,
    // exactly as keys.json stores them, fed through serde the way the app
    // loads them rather than built by hand.
    let json = r#"{
      "enabled": true,
      "profiles": [{
        "name": "Default", "apps": [],
        "remaps": [
          {"from":"End","to":{"kind":"key","key":"MediaPrev","ctrl":false,"shift":false,"alt":false,"win":false},"on_double":null,"enabled":true},
          {"from":"PageUp","to":{"kind":"key","key":"MediaPlayPause","ctrl":false,"shift":false,"alt":false,"win":false},"on_double":null,"enabled":true},
          {"from":"PageDown","to":{"kind":"key","key":"MediaNext","ctrl":false,"shift":false,"alt":false,"win":false},"on_double":null,"enabled":true}
        ],
        "layers": [], "enabled": true
      }],
      "double_tap_ms": 250
    }"#;
    let cfg: KeyConfig = serde_json::from_str(json).expect("the saved file should load");
    let mut m = Mapper::new(cfg);
    m.set_foreground(Some("opera.exe".into()));

    for (from, to) in [
        ("End", "MediaPrev"),
        ("PageUp", "MediaPlayPause"),
        ("PageDown", "MediaNext"),
    ] {
        let d = m.on_key(k(from), true);
        assert!(d.swallow, "{from} passed through unmapped");
        assert_eq!(d.synth, vec![Synth::Down(k(to))], "{from} sent the wrong thing");
        let u = m.on_key(k(from), false);
        assert_eq!(u.synth, vec![Synth::Up(k(to))], "{from} release mismatched");
    }
}
