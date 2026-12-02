use std::time::Duration;

/// Predict when a prepared frame will reach the terminal. The media clock is
/// always sampled from mpv; this estimate compensates only local drawing work.
#[derive(Default)]
pub struct Presentation {
    cost: Option<f64>,
}

impl Presentation {
    pub fn target(&self, position: f64, paused: bool) -> f64 {
        position
            + if paused {
                0.0
            } else {
                self.cost.unwrap_or(0.0)
            }
    }

    pub fn record(&mut self, elapsed: Duration) {
        // A stall must not make subsequent frames jump far into the future.
        let sample = elapsed.as_secs_f64().min(0.25);
        self.cost = Some(match self.cost {
            Some(previous) => previous * 0.5 + sample * 0.5,
            None => sample,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Result, audio::Player, media::Decoder};
    use std::{process::Command, thread, time::Instant};

    #[test]
    fn compensates_rendering_without_advancing_a_paused_frame() {
        let mut timing = Presentation::default();
        assert_eq!(timing.target(1.0, false), 1.0);
        timing.record(Duration::from_millis(80));
        assert!((timing.target(1.0, false) - 1.08).abs() < 1e-9);
        assert_eq!(timing.target(1.0, true), 1.0);
        timing.record(Duration::from_millis(20));
        assert!((timing.target(1.0, false) - 1.05).abs() < 1e-9);
        timing.record(Duration::from_secs(10));
        assert!(timing.target(1.0, false) <= 1.25);
    }

    #[test]
    fn frames_match_audible_time_with_fast_and_slow_presentation() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("sync.mp4");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=32x32:rate=60",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-t",
                "3",
                "-c:v",
                "mpeg4",
                "-c:a",
                "aac",
            ])
            .arg(&path)
            .status()?;
        assert!(status.success());
        for delay in [Duration::from_millis(1), Duration::from_millis(80)] {
            let mut player = Player::start(&path, Some("null"), 0, true)?;
            let mut decoder = Decoder::start(&path, 0.0, (16, 8), 60)?;
            let mut frame = decoder.first()?;
            let mut next = None;
            let mut timing = Presentation::default();
            player.set("pause", false)?;
            let deadline = Instant::now() + Duration::from_secs(1);
            while player.number("audio-pts")?.is_none() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            }
            let mut errors = Vec::new();
            for index in 0..15 {
                let position = player.clock()?.unwrap();
                decoder.advance(&mut frame, &mut next, timing.target(position, false), 60)?;
                let started = Instant::now();
                // Emulate terminal backpressure after selecting the frame.
                thread::sleep(delay);
                timing.record(started.elapsed());
                let audible = player.number("audio-pts")?.unwrap();
                if index >= 3 {
                    errors.push(frame.time - audible);
                }
                thread::sleep(Duration::from_millis(16).saturating_sub(delay));
            }
            let mean = errors.iter().sum::<f64>() / errors.len() as f64;
            assert!(
                mean.abs() < 0.035,
                "A/V offset with {delay:?} writes: {mean:.3}s"
            );
            assert!(
                errors.iter().all(|error| error.abs() < 0.07),
                "A/V drift with {delay:?} writes: {errors:?}"
            );
        }
        Ok(())
    }
}
