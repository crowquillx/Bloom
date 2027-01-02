//! Stands in for the seek preview helper. The query of the requested URL says what to do: `end=N`
//! has frames 0 to N-1, `mode` picks a misbehaviour.

use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

pub fn run(directory: &str) -> i32 {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let request: serde_json::Value = serde_json::from_str(&input).unwrap();
    let url = url::Url::parse(request["url"].as_str().unwrap()).unwrap();
    let query = |name: &str| url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned()).unwrap_or_default();
    let (mode, end) = (query("mode"), query("end").parse().unwrap_or(i64::MAX));
    if mode == "early-exit" { return 3; }
    for (turn, index) in request["order"].as_array().unwrap().iter().map(|index| index.as_i64().unwrap()).enumerate() {
        if turn > 0 { std::thread::sleep(Duration::from_millis(request["paceMs"].as_u64().unwrap())); }
        if mode == "wrong-stage" { say("ready", index); std::thread::sleep(Duration::from_secs(60)); }
        if mode == "wrong-frame" { say("begin", index + 1); std::thread::sleep(Duration::from_secs(60)); }
        say("begin", index);
        if mode == "stall" { std::thread::sleep(Duration::from_secs(60)); }
        if index >= end { return 4; }
        let path = Path::new(directory).join(format!("frame-{index}.jpg"));
        let (width, height) = if mode == "large" { (321, 180) } else { (320, 180) };
        if mode == "broken" { std::fs::write(&path, b"\xff\xd8\xff nonsense").unwrap(); }
        else { image::GrayImage::from_pixel(width, height, image::Luma([(40 + index) as u8])).save(&path).unwrap(); }
        say("ready", index);
    }
    0
}

fn say(stage: &str, index: i64) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{stage} {index}").unwrap();
    out.flush().unwrap();
}
