use super::*;

fn dev(id: &str, name: &str) -> Device {
    Device {
        id: Some(id.into()),
        name: name.into(),
    }
}

fn machine() -> Vec<Device> {
    vec![
        dev("cable", "CABLE Input (VB-Audio Virtual Cable)"),
        dev("usb-1", "Speakers (USB Audio Device)"),
        dev("realtek", "Speakers (Realtek(R) Audio)"),
    ]
}

fn cable() -> Want {
    Want::named("CABLE Input (VB-Audio Virtual Cable)")
}

fn usb() -> Want {
    Want::named("Speakers (USB Audio Device)")
}

fn running(source: &str, targets: &[&str]) -> Observed {
    Observed {
        running: true,
        source: Some(source.into()),
        targets: targets.iter().map(|t| t.to_string()).collect(),
        ..Default::default()
    }
}

#[test]
fn normalize_strips_the_port_prefix_windows_adds() {
    assert_eq!(
        normalize("Speakers (2- USB Audio Device)"),
        "speakers (usb audio device)"
    );
    assert_eq!(
        normalize("Speakers (USB Audio Device)"),
        "speakers (usb audio device)"
    );
    assert_eq!(normalize("Headset (12- Jabra)"), "headset (jabra)");
    // Digits that are part of the name stay.
    assert_eq!(normalize("Speakers (2 USB)"), "speakers (2 usb)");
    assert_eq!(normalize("Realtek(R) Audio"), "realtek(r) audio");
}

#[test]
fn resolve_prefers_id_then_exact_name_then_normalized() {
    let mut devices = machine();
    // Same device, renamed in Windows: the ID still finds it.
    devices[1].name = "My Headphones".into();
    let want = Want {
        id: Some("usb-1".into()),
        name: "Speakers (USB Audio Device)".into(),
    };
    assert_eq!(resolve(&devices, &want), Some(1));

    // Unknown ID, exact name.
    let want = Want {
        id: Some("gone".into()),
        name: "Speakers (Realtek(R) Audio)".into(),
    };
    assert_eq!(resolve(&devices, &want), Some(2));
}

#[test]
fn resolve_follows_a_usb_device_to_another_port() {
    let devices = vec![
        dev("cable", "CABLE Input (VB-Audio Virtual Cable)"),
        dev("usb-2", "Speakers (2- USB Audio Device)"),
    ];
    let want = Want {
        id: Some("usb-1".into()),
        name: "Speakers (USB Audio Device)".into(),
    };
    assert_eq!(resolve(&devices, &want), Some(1));
}

#[test]
fn resolve_refuses_to_guess_between_two_similar_devices() {
    let devices = vec![
        dev("a", "Speakers (2- USB Audio Device)"),
        dev("b", "Speakers (3- USB Audio Device)"),
    ];
    assert_eq!(resolve(&devices, &usb()), None);
    // An exact name still wins over the ambiguity.
    assert_eq!(
        resolve(&devices, &Want::named("Speakers (3- USB Audio Device)")),
        Some(1)
    );
}

#[test]
fn boot_with_everything_present_starts() {
    let plan = plan(&cable(), &[usb()], &machine(), &Observed::default());
    assert_eq!(
        plan,
        vec![Action::Start {
            source: 0,
            targets: vec![1]
        }]
    );
}

#[test]
fn boot_before_the_headphones_appear_waits() {
    let devices = vec![dev("cable", "CABLE Input (VB-Audio Virtual Cable)")];
    let plan = plan(&cable(), &[usb()], &devices, &Observed::default());
    assert_eq!(
        plan,
        vec![Action::Wait(
            "Waiting for Speakers (USB Audio Device)".into()
        )]
    );
}

#[test]
fn boot_before_the_source_appears_waits() {
    let devices = vec![dev("usb-1", "Speakers (USB Audio Device)")];
    let plan = plan(&cable(), &[usb()], &devices, &Observed::default());
    assert_eq!(
        plan,
        vec![Action::Wait(
            "Waiting for CABLE Input (VB-Audio Virtual Cable)".into()
        )]
    );
}

#[test]
fn a_missing_output_does_not_hold_up_the_others() {
    let plan = plan(
        &cable(),
        &[Want::named("Headset (Bluetooth)"), usb()],
        &machine(),
        &Observed::default(),
    );
    assert_eq!(
        plan,
        vec![Action::Start {
            source: 0,
            targets: vec![1]
        }]
    );
}

#[test]
fn the_source_is_never_also_an_output() {
    let plan = plan(&cable(), &[cable(), usb()], &machine(), &Observed::default());
    assert_eq!(
        plan,
        vec![Action::Start {
            source: 0,
            targets: vec![1]
        }]
    );
}

#[test]
fn healthy_and_complete_means_nothing_to_do() {
    let now = running(
        "CABLE Input (VB-Audio Virtual Cable)",
        &["Speakers (USB Audio Device)"],
    );
    assert!(plan(&cable(), &[usb()], &machine(), &now).is_empty());
}

#[test]
fn a_failed_output_is_reopened() {
    let mut now = running(
        "CABLE Input (VB-Audio Virtual Cable)",
        &["Speakers (USB Audio Device)"],
    );
    now.failed_targets = vec![("Speakers (USB Audio Device)".into(), "invalidated".into())];
    assert_eq!(
        plan(&cable(), &[usb()], &machine(), &now),
        vec![
            Action::Remove {
                name: "Speakers (USB Audio Device)".into(),
                reason: "invalidated".into()
            },
            Action::Add("Speakers (USB Audio Device)".into()),
        ]
    );
}

#[test]
fn an_unplugged_output_is_dropped_and_the_rest_keep_playing() {
    let devices = vec![
        dev("cable", "CABLE Input (VB-Audio Virtual Cable)"),
        dev("realtek", "Speakers (Realtek(R) Audio)"),
    ];
    let now = running(
        "CABLE Input (VB-Audio Virtual Cable)",
        &["Speakers (USB Audio Device)", "Speakers (Realtek(R) Audio)"],
    );
    let realtek = Want::named("Speakers (Realtek(R) Audio)");
    assert_eq!(
        plan(&cable(), &[usb(), realtek], &devices, &now),
        vec![Action::Remove {
            name: "Speakers (USB Audio Device)".into(),
            reason: "it is no longer connected".into()
        }]
    );
}

#[test]
fn a_replugged_output_joins_again() {
    let now = running(
        "CABLE Input (VB-Audio Virtual Cable)",
        &["Speakers (Realtek(R) Audio)"],
    );
    let realtek = Want::named("Speakers (Realtek(R) Audio)");
    assert_eq!(
        plan(&cable(), &[usb(), realtek], &machine(), &now),
        vec![Action::Add("Speakers (USB Audio Device)".into())]
    );
}

#[test]
fn the_last_output_leaving_stops_and_waits() {
    let devices = vec![dev("cable", "CABLE Input (VB-Audio Virtual Cable)")];
    let now = running(
        "CABLE Input (VB-Audio Virtual Cable)",
        &["Speakers (USB Audio Device)"],
    );
    let plan = plan(&cable(), &[usb()], &devices, &now);
    assert!(matches!(plan[0], Action::Stop(_)));
    assert!(matches!(plan[1], Action::Wait(_)));
}

#[test]
fn a_failed_capture_restarts_everything() {
    let mut now = running(
        "CABLE Input (VB-Audio Virtual Cable)",
        &["Speakers (USB Audio Device)"],
    );
    now.capture_failed = Some("device invalidated".into());
    let plan = plan(&cable(), &[usb()], &machine(), &now);
    assert!(matches!(
        &plan[..],
        [Action::Restart { source: 0, targets, .. }] if targets == &vec![1]
    ));
}

#[test]
fn a_moved_usb_output_is_followed_to_its_new_name() {
    let devices = vec![
        dev("cable", "CABLE Input (VB-Audio Virtual Cable)"),
        dev("usb-2", "Speakers (2- USB Audio Device)"),
    ];
    let plan = plan(&cable(), &[usb()], &devices, &Observed::default());
    assert_eq!(
        plan,
        vec![Action::Start {
            source: 0,
            targets: vec![1]
        }]
    );
}

#[test]
fn backoff_doubles_up_to_a_ceiling_and_never_gives_up() {
    let t0 = Instant::now();
    let mut b = Backoff::default();
    assert!(b.ready(t0));
    assert_eq!(b.failed(t0), Duration::from_millis(500));
    assert!(!b.ready(t0));
    assert!(b.ready(t0 + Duration::from_millis(500)));
    assert_eq!(b.failed(t0), Duration::from_secs(1));
    assert_eq!(b.failed(t0), Duration::from_secs(2));
    for _ in 0..50 {
        b.failed(t0);
    }
    assert_eq!(b.failed(t0), Backoff::MAX);
    assert!(b.ready(t0 + Backoff::MAX));
    b.succeeded();
    assert!(b.ready(t0));
    assert_eq!(b.failures(), 0);
}
