//! Non-macOS media placeholder: media elements keep their layout and controls, but playback is
//! unavailable until the platform has a video decoding backend.

use serde_json::Value;

pub struct Player {
    pub src: String,
    pub frame: Option<()>,
    pub looping: bool,
}

impl Player {
    pub fn open(src: &str, _video: bool) -> Option<Player> {
        Some(Player { src: src.to_owned(), frame: None, looping: false })
    }

    pub fn play(&mut self) {}
    pub fn pause(&mut self) {}
    pub fn seek(&mut self, _seconds: f64) {}
    pub fn set_volume(&mut self, _volume: f64) {}
    pub fn set_rate(&mut self, _rate: f64) {}
    pub fn set_muted(&mut self, _muted: bool) {}
    pub fn playing(&self) -> bool { false }
    pub fn current_time(&self) -> f64 { 0.0 }
    pub fn duration(&self) -> f64 { f64::NAN }
    pub fn natural_size(&self) -> Option<(f32, f32)> { None }
    pub fn poll(&mut self, events: &mut Vec<Value>) -> bool {
        events.push(serde_json::json!({ "event": "error" }));
        false
    }
}

pub fn clock(seconds: f64) -> String {
    let s = if seconds.is_finite() { seconds.max(0.0) as u64 } else { 0 };
    format!("{}:{:02}", s / 60, s % 60)
}
