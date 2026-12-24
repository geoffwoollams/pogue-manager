//! The sound when a station has run out: two bell notes, made here and played by whichever of the usual players is there.
use std::process::{Command, Stdio};

const RATE: u32 = 44100;

fn wav(loud: f32) -> Vec<u8> {
    let n = (RATE as f32 * 1.4) as u32;
    let note = |t: f32, f: f32| {
        if t < 0.0 {
            return 0.0;
        }
        let w = |k: f32| (t * f * k * std::f32::consts::TAU).sin();
        (w(1.0) + 0.4 * w(2.0) + 0.15 * w(3.0)) * (-4.0 * t).exp() * (t * 200.0).min(1.0)
    };
    let mut o = Vec::with_capacity(44 + 2 * n as usize);
    o.extend(b"RIFF");
    o.extend((36 + 2 * n).to_le_bytes());
    o.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    o.extend(RATE.to_le_bytes());
    o.extend((2 * RATE).to_le_bytes());
    o.extend(b"\x02\0\x10\0data");
    o.extend((2 * n).to_le_bytes());
    for i in 0..n {
        let t = i as f32 / RATE as f32;
        let s = note(t, 880.0) + note(t - 0.28, 659.3);
        o.extend(((s * loud).clamp(-1.0, 1.0) * 32000.0).round().to_le_bytes_i16());
    }
    o
}

trait Sample {
    fn to_le_bytes_i16(self) -> [u8; 2];
}
impl Sample for f32 {
    fn to_le_bytes_i16(self) -> [u8; 2] {
        (self as i16).to_le_bytes()
    }
}

/// Plays it from a file in the app's folder: not every player takes it any other way.
pub fn play(dir: &std::path::Path) {
    ring(dir.join("bell.wav"), 0.42);
}

/// For what isn't as urgent.
pub fn quietly(dir: &std::path::Path) {
    ring(dir.join("bell-quiet.wav"), 0.14);
}

fn ring(file: std::path::PathBuf, loud: f32) {
    std::thread::spawn(move || {
        let data = wav(loud);
        if std::fs::read(&file).ok().as_ref() != Some(&data) {
            if let Err(e) = std::fs::write(&file, &data) {
                eprintln!("pogue-manager: no sound: {}: {e}", file.display());
                return;
            }
        }
        for (player, args) in [("pw-play", &[][..]), ("paplay", &[]), ("aplay", &["-q"])] {
            let done = Command::new(player).args(args).arg(&file).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
            if done.is_ok_and(|s| s.success()) {
                return;
            }
        }
        eprintln!("pogue-manager: no sound: pw-play, paplay and aplay all failed");
    });
}
