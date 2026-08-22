//! Exercises adding and removing targets while audio is flowing.
//!
//! These open real Windows audio endpoints, so they are `#[ignore]`d by default
//! and run with `cargo test -- --ignored`.

use multiout_engine::{Engine, EngineConfig, devices};

/// Pick a source and two targets that are not the source.
fn pick() -> Option<(usize, String, String)> {
    let entries = devices::output_devices().ok()?;
    let source = entries.iter().position(|e| e.is_default).unwrap_or(0);
    let others: Vec<String> = entries
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != source)
        .map(|(_, e)| e.name.clone())
        .collect();
    if others.len() < 2 {
        return None;
    }
    Some((source, others[0].clone(), others[1].clone()))
}

fn index_of(name: &str) -> usize {
    devices::output_devices()
        .unwrap()
        .iter()
        .position(|e| e.name == name)
        .expect("device vanished")
}

#[test]
#[ignore = "needs at least three real output devices"]
fn targets_can_be_added_and_removed_while_running() {
    let Some((source, first, second)) = pick() else {
        eprintln!("skipping: fewer than three output devices");
        return;
    };

    let engine = Engine::start(EngineConfig {
        eq: Default::default(),
        source,
        targets: vec![(index_of(&first), 1.0)],
        latency_ms: 80,
    })
    .expect("engine should start with one target");

    let names = |e: &Engine| -> Vec<String> {
        e.targets().into_iter().map(|t| t.name).collect()
    };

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
#[ignore = "needs at least three real output devices"]
fn removing_every_target_leaves_the_engine_alive() {
    let Some((source, first, second)) = pick() else {
        eprintln!("skipping: fewer than three output devices");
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

    engine.add_target(&first, 1.0).expect("re-add after emptying");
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
