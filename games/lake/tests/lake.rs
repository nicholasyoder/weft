//! The lake, headless: it loads from what's committed, what should float
//! does, the hoist's boulder sinks and is hung up again, stones are thrown
//! and the first ones go, walking in goes under, and a run is the same
//! twice.

use engine_cli::ops::{InspectRequest, Response, TestRequest};
use serde_json::Value;

fn inspect(ticks: u32, inputs: Option<&str>) -> Value {
    let recording = inputs.map(|inputs| {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("lake-test-{}-{n}.toml", std::process::id()));
        let scene = concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/lake.toml");
        let text = format!("version = 1\nscene = {scene:?}\nseed = 1\nticks = {ticks}\n{inputs}");
        std::fs::write(&path, text).unwrap();
        path
    });
    let request = InspectRequest {
        ticks: recording.is_none().then_some(ticks.into()),
        recording,
        ..Default::default()
    };
    lake::game().inspect_op(request).unwrap().into_json()
}

fn named<'a>(dump: &'a Value, name: &str) -> Option<&'a Value> {
    let mut entities = dump["entities"].as_array().unwrap().iter();
    entities
        .find(|e| e["components"]["SceneName"] == name)
        .map(|e| &e["components"])
}

fn height(dump: &Value, name: &str) -> f64 {
    named(dump, name).unwrap()["Transform"]["position"][1]
        .as_f64()
        .unwrap()
}

#[test]
fn things_float_and_the_boulder_sinks_and_is_hung_up_again() {
    let hanging = inspect(120, None);
    assert!(height(&hanging, "hoisted_boulder") > 2.5);
    let later = inspect(540, None);
    for name in [
        "crate_adrift_0",
        "crate_adrift_1",
        "crate_adrift_2",
        "log_0",
        "log_2",
        "barrel_0",
    ] {
        let y = height(&later, name);
        assert!(y.abs() < 0.35, "{name} at {y}");
    }
    assert!(height(&later, "hoisted_boulder") < -1.0);
    // What's on the pier is still there.
    assert!(height(&later, "crate_pier_1") > 1.5);
    let again = inspect(740, None);
    assert!(height(&again, "hoisted_boulder") > 2.5);
}

#[test]
fn a_click_throws_one_stone_and_the_first_go_past_the_most() {
    let click = |at: u32| format!("[[inputs]]\nat = {at}\nfor = 3\nbuttons = [\"Left\"]\n");
    let one = inspect(40, Some(&click(5)));
    assert!(named(&one, "stone_0").is_some() && named(&one, "stone_1").is_none());
    let z = named(&one, "stone_0").unwrap()["Transform"]["position"][2]
        .as_f64()
        .unwrap();
    assert!(z < 31.0, "thrown toward the lake: {z}");
    let many: String = (0..18).map(|n| click(5 + 6 * n)).collect();
    let dump = inspect(130, Some(&many));
    assert!(named(&dump, "stone_1").is_none() && named(&dump, "stone_2").is_some());
    assert!(named(&dump, "stone_17").is_some());
}

#[test]
fn the_committed_recording_ends_under_water() {
    let request = InspectRequest {
        recording: Some(concat!(env!("CARGO_MANIFEST_DIR"), "/recordings/wade.toml").into()),
        ..Default::default()
    };
    let dump = lake::game().inspect_op(request).unwrap().into_json();
    let eye = named(&dump, "camera").unwrap()["Transform"]["position"][1].clone();
    assert!(eye.as_f64().unwrap() < -0.3, "{eye}");
    assert!(named(&dump, "stone_0").is_some());
}

#[test]
fn a_run_is_the_same_twice() {
    let request = TestRequest {
        ticks: Some(200),
        ..Default::default()
    };
    lake::game().test_op(request).unwrap();
}
