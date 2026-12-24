//! The sound when a station has run out: two bell notes, made here and played by whichever of the usual players is there.
use std::io::Write;
use std::process::{Command, Stdio};

const RATE: u32 = 44100;

fn wav() -> Vec<u8> {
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
        o.extend(((s * 0.42).clamp(-1.0, 1.0) * 32000.0).round().to_le_bytes_i16());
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

pub fn play() {
    std::thread::spawn(|| {
        let data = wav();
        for (player, args) in [("pw-play", &["-"][..]), ("paplay", &[]), ("aplay", &["-q"])] {
            let Ok(mut c) = Command::new(player).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { continue };
            let sent = c.stdin.take().is_some_and(|mut i| i.write_all(&data).is_ok());
            if c.wait().is_ok_and(|s| s.success()) && sent {
                return;
            }
        }
        eprintln!("pogue-arcade: no sound: pw-play, paplay and aplay all failed");
    });
}
