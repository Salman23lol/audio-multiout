//! Exercises adding and removing targets while audio is flowing.
//!
//! These open real Windows audio endpoints, so they are `#[ignore]`d by default
//! and run with `cargo test -- --ignored`.

use multiout_engine::{Engine, EngineConfig, devices};

/// Pick a source and two targets that can actually be opened.
///
/// Picking by index alone is not enough on a real machine: a virtual cable
/// held exclusively by another program answers `AUDCLNT_E_DEVICE_IN_USE`, and
/// a test that chose it would fail for reasons that have nothing to do with
/// the engine. Each candidate is opened once, briefly, to find out.
fn pick() -> Option<(usize, String, String)> {
    let entries = devices::output_devices().ok()?;
    let source = entries.iter().position(|e| e.is_default).unwrap_or(0);

    let usable: Vec<String> = entries
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != source)
        .filter(|(_, e)| can_open(&e.name))
        .map(|(_, e)| e.name.clone())
        .collect();

    if usable.len() < 2 {
        return None;
    }
    Some((source, usable[0].clone(), usable[1].clone()))
}

/// Whether a device will let us play on it right now.
fn can_open(name: &str) -> bool {
    match multiout_engine::Playback::open(name, 48_000, 2, 40) {
        Ok((playback, _prod)) => {
            // Opened only to find out; released immediately.
            drop(playback);
            true
        }
        Err(_) => false,
    }
}

fn index_of(name: &str) -> usize {
    devices::output_devices()
        .unwrap()
        .iter()
        .position(|e| e.name == name)
        .expect("device vanished")
}

#[test]
#[ignore = "needs at least three usable output devices"]
fn targets_can_be_added_and_removed_while_running() {
    let Some((source, first, second)) = pick() else {
        eprintln!("skipping: fewer than three output devices this machine will open");
        return;
    };

    let engine = Engine::start(EngineConfig {
        eq: Default::default(),
        source,
        targets: vec![(index_of(&first), 1.0)],
        latency_ms: 80,
    })
    .expect("engine should start with one target");

    let names = |e: &Engine| -> Vec<String> { e.targets().into_iter().map(|t| t.name).collect() };

    assert_eq!(names(&engine), vec![first.clone()]);

    // Add a second device mid-run.
    engine
        .add_target(&second, 1.0)
        .expect("adding a second target should work while running");
    let after_add = names(&engine);
    assert_eq!(after_add.len(), 2, "got {after_add:?}");
    assert!(after_add.contains(&first) && after_add.contains(&second));

    // The snapshot must describe the same set, so the meters stay in step.
    let snap = engine.snapshot();
    let snap_names: Vec<String> = snap.targets.iter().map(|t| t.name.clone()).collect();
    assert_eq!(snap_names.len(), 2, "snapshot disagrees: {snap_names:?}");

    // Adding the same device twice is refused rather than doubling it.
    assert!(engine.add_target(&second, 1.0).is_err());
    // So is adding the source, which already plays on its own.
    assert!(engine.add_target(engine.source_name(), 1.0).is_err());
    // And a device that does not exist.
    assert!(engine.add_target("no such device", 1.0).is_err());
    // None of that disturbed the running set.
    assert_eq!(names(&engine).len(), 2);

    // Remove the first; the second must keep playing.
    engine
        .remove_target(&first)
        .expect("removing a target should work while running");
    assert_eq!(names(&engine), vec![second.clone()]);

    // Removing it again is an error, not a panic.
    assert!(engine.remove_target(&first).is_err());

    // Re-adding a removed device works.
    engine.add_target(&first, 1.0).expect("re-add should work");
    assert_eq!(names(&engine).len(), 2);

    engine.stop();
}

#[test]
#[ignore = "needs at least three usable output devices"]
fn removing_every_target_leaves_the_engine_alive() {
    let Some((source, first, second)) = pick() else {
        eprintln!("skipping: fewer than three output devices this machine will open");
        return;
    };

    let engine = Engine::start(EngineConfig {
        eq: Default::default(),
        source,
        targets: vec![(index_of(&first), 1.0), (index_of(&second), 1.0)],
        latency_ms: 80,
    })
    .expect("engine should start");
    assert_eq!(engine.targets().len(), 2);

    engine.remove_target(&first).unwrap();
    engine.remove_target(&second).unwrap();

    // No targets left, but capture keeps running so devices can be re-added.
    assert!(engine.targets().is_empty());
    assert!(engine.snapshot().targets.is_empty());

    engine
        .add_target(&first, 1.0)
        .expect("re-add after emptying");
    assert_eq!(engine.targets().len(), 1);

    engine.stop();
}

#[test]
#[ignore = "needs real output devices"]
fn a_bad_target_does_not_stop_the_good_ones() {
    let Some((source, first, _)) = pick() else {
        return;
    };

    // One valid index and one nonsense index: the run should still come up.
    let engine = Engine::start(EngineConfig {
        eq: Default::default(),
        source,
        targets: vec![(index_of(&first), 1.0), (9999, 1.0)],
        latency_ms: 80,
    })
    .expect("a bad index should not sink the whole run");

    assert_eq!(engine.targets().len(), 1);
    assert!(
        engine.fault().is_some(),
        "the failure should be reported, not swallowed"
    );
    engine.stop();
}

/* ------------------------------------------------------------------ taps -- */

#[test]
#[ignore = "needs at least three usable output devices"]
fn a_tap_receives_the_same_audio_the_speakers_get() {
    // The claim the network feature rests on: a room is fed from the existing
    // fan-out, not from a second capture. If this ever stops being true, the
    // audio sent over the network stops matching what is playing locally.
    let Some((source, first, _)) = pick() else {
        eprintln!("skipping: fewer than three output devices this machine will open");
        return;
    };

    let engine = Engine::start(EngineConfig {
        eq: Default::default(),
        source,
        targets: vec![(index_of(&first), 1.0)],
        latency_ms: 80,
    })
    .expect("engine should start");

    let tap = engine.add_tap(200).expect("a tap should open");
    assert_eq!(tap.sample_rate, engine.source_rate());
    assert_eq!(tap.channels, engine.source_channels());

    // Whatever the machine is playing — including silence — the tap must be
    // fed at the capture rate. Silence still occupies the buffer.
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert!(
        tap.buffered() > 0,
        "the tap was never fed by the capture callback"
    );

    // The stream comes out once, and the tap stays as the handle keeping it
    // fed; asking twice gives nothing rather than a second copy.
    let mut tap = tap;
    assert!(tap.take_audio().is_some());
    assert!(
        tap.take_audio().is_none(),
        "a tap handed out its stream twice"
    );
    drop(tap);

    engine.stop();
}

#[test]
#[ignore = "needs at least three usable output devices"]
fn a_tap_that_is_never_drained_does_not_disturb_the_speakers() {
    // The rule that keeps a stalled network room from being an audio problem:
    // the capture callback must never wait on a full tap.
    let Some((source, first, _)) = pick() else {
        eprintln!("skipping: fewer than three output devices this machine will open");
        return;
    };

    let engine = Engine::start(EngineConfig {
        eq: Default::default(),
        source,
        targets: vec![(index_of(&first), 1.0)],
        latency_ms: 80,
    })
    .expect("engine should start");

    // A tiny buffer, never read: full within a few blocks.
    let _tap = engine.add_tap(20).expect("a tap should open");
    std::thread::sleep(std::time::Duration::from_secs(2));

    let snapshot = engine.snapshot();
    assert!(
        engine.fault().is_none(),
        "the engine faulted: {:?}",
        engine.fault()
    );
    assert_eq!(
        snapshot.targets.len(),
        1,
        "the speaker stopped being a target while a tap was full"
    );
    engine.stop();
}

#[test]
#[ignore = "needs at least three usable output devices"]
fn stopping_the_engine_does_not_wait_for_a_tap_to_be_dropped() {
    // A regression test for a deadlock that only appears with real devices.
    //
    // A `Tap` holds a sender on the engine's command channel for its whole
    // life, so a shutdown that waited for the channel to close would wait for
    // the last tap — and a tap outliving the engine by a moment is ordinary:
    // it is what happens whenever mirroring is stopped while a network room is
    // still open. `stop()` blocked for ever, inside the call meant to shut
    // everything down.
    let Some((source, first, _)) = pick() else {
        eprintln!("skipping: fewer than three output devices this machine will open");
        return;
    };

    let engine = Engine::start(EngineConfig {
        eq: Default::default(),
        source,
        targets: vec![(index_of(&first), 1.0)],
        latency_ms: 80,
    })
    .expect("engine should start");

    // Deliberately still alive when the engine is told to stop.
    let tap = engine.add_tap(200).expect("a tap should open");

    let started = std::time::Instant::now();
    engine.stop();
    let took = started.elapsed();

    assert!(
        took < std::time::Duration::from_secs(5),
        "stop() took {took:?} while a tap was still held"
    );

    // And dropping the tap afterwards is harmless, not a panic on a dead
    // channel.
    drop(tap);
}
