use std::path::Path;
use std::sync::Arc;

use kira::{Decibels, Frame, Panning};

use crate::backend::linear_to_decibels;
use crate::error::AudioError;

/// A placed voice's gain (in decibels, as kira tweens it) and pan, ramped
/// from `from` to `to` across the next rendered tick and then held, the
/// way the live backend's per-tick tweens move the same values (ADR-0062).
#[derive(Clone, Copy)]
struct Placement {
    from_db: f32,
    to_db: f32,
    from_pan: f32,
    to_pan: f32,
}

struct Voice {
    id: u64,
    frames: Arc<[Frame]>,
    clip_rate: u32,
    /// Fractional position in *source* (clip-rate) frame units — advanced
    /// by `speed * clip_rate / sample_rate` per output sample, which is what makes
    /// this a linear-interpolation resampler rather than requiring every
    /// clip to already match the mixdown's output rate.
    pos: f64,
    /// How much faster than recorded it plays.
    speed: f64,
    /// The volume at the end of the next rendered tick, ramped to from
    /// `volume_from` across its samples (ADR-0080), as the live backend's
    /// tween does.
    volume: f32,
    volume_from: f32,
    looping: bool,
    /// `Some` for a placed voice (ADR-0062), whose clip `audio_step` has
    /// already mixed down to mono.
    placement: Option<Placement>,
}

/// A low-pass over everything (ADR-0115): kira's `Filter`, over again, so
/// `mix` sounds as `play` does. Simper's state-variable filter, 12 dB an
/// octave.
#[derive(Clone, Copy)]
struct Muffler {
    /// Hertz and a volume, now and at the end of the next rendered tick.
    from: (f32, f32),
    to: (f32, f32),
    low: [Frame; 2],
}

impl Muffler {
    fn pass(&mut self, frame: Frame, t: f32, sample_rate: u32) -> Frame {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        let cutoff = f64::from(mix(self.from.0, self.to.0));
        let share = (cutoff / f64::from(sample_rate)).clamp(0.0001, 0.4999);
        let g = (std::f64::consts::PI * share).tan();
        let a1 = 1.0 / (1.0 + g * (g + 2.0));
        let (a2, a3) = (g * a1, g * g * a1);
        let v3 = frame - self.low[1];
        let v1 = self.low[0] * (a1 as f32) + v3 * (a2 as f32);
        let v2 = self.low[1] + self.low[0] * (a2 as f32) + v3 * (a3 as f32);
        self.low = [v1 * 2.0 - self.low[0], v2 * 2.0 - self.low[1]];
        v2 * mix(self.from.1, self.to.1)
    }
}

/// A deterministic, device-free mixer — the offline half of the
/// offscreen/live split `engine render`/`engine play` already established
/// (ADR-0004/0010), applied to audio (ADR-0016). Voices are summed via
/// simple linear-interpolation resampling; the whole thing is pure
/// arithmetic over already-decoded samples, so `engine mix` run twice with
/// the same seed/ticks produces byte-identical WAV output, the same
/// discipline every other deterministic-output command in this engine
/// holds to.
///
/// Unlike `LiveAudioBackend` (a thin wrapper over kira's own real-time
/// mixer), a voice here is identified by a plain `u64` id (`play`'s return
/// value) rather than a real device handle — but it's stoppable the same
/// way: a one-shot or looping voice, once started, keeps running until it
/// either finishes (one-shot), the mixdown ends (loop), or `stop_voice` is
/// called on it (e.g. by `audio_step`'s despawn-eviction).
#[derive(Default)]
pub struct Mixdown {
    sample_rate: u32,
    samples: Vec<Frame>,
    voices: Vec<Voice>,
    next_voice_id: u64,
    /// Fractional output-frame count left over from the last `render`
    /// call, carried into the next one — without this, rounding
    /// `dt * sample_rate` independently per call drifts the total frame
    /// count away from `elapsed_time * sample_rate` whenever `sample_rate`
    /// doesn't evenly divide the tick rate (true of this crate's own
    /// golden-WAV fixture, 8000Hz @ 60Hz).
    frame_accum: f64,
    muffler: Option<Muffler>,
}

impl Mixdown {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            samples: Vec::new(),
            voices: Vec::new(),
            next_voice_id: 0,
            frame_accum: 0.0,
            muffler: None,
        }
    }

    /// Starts a voice and returns an id `stop_voice` can later use to end
    /// it early — the offline equivalent of the live backend's
    /// `StaticSoundHandle`, needed so despawn-eviction (`audio_step`'s
    /// `AudioCache::evict_despawned`) can stop a looping voice here too,
    /// not just on the live backend.
    pub fn play(
        &mut self,
        frames: Arc<[Frame]>,
        clip_rate: u32,
        volume: f32,
        looping: bool,
    ) -> u64 {
        let id = self.next_voice_id;
        self.next_voice_id += 1;
        self.voices.push(Voice {
            id,
            frames,
            clip_rate,
            pos: 0.0,
            speed: 1.0,
            volume,
            volume_from: volume,
            looping,
            placement: None,
        });
        id
    }

    /// Starts a placed voice (ADR-0062) heard at `gain` (linear) and
    /// `pan` (`-1` left to `1` right) from its first sample, with no ramp
    /// in. [`Mixdown::place`] moves it later.
    pub fn play_placed(
        &mut self,
        frames: Arc<[Frame]>,
        clip_rate: u32,
        volume: f32,
        looping: bool,
        gain: f32,
        pan: f32,
    ) -> u64 {
        let id = self.play(frames, clip_rate, volume, looping);
        let db = linear_to_decibels(gain).0;
        self.voices.last_mut().expect("just pushed").placement = Some(Placement {
            from_db: db,
            to_db: db,
            from_pan: pan,
            to_pan: pan,
        });
        id
    }

    /// Sets where a placed voice is heard by the end of the next rendered
    /// tick: its gain and pan ramp there across that tick's samples, gain
    /// in decibels and pan linearly, as the live backend's tweens do. A
    /// no-op for a finished or unplaced voice.
    pub fn place(&mut self, id: u64, gain: f32, pan: f32) {
        if let Some(placement) = self
            .voices
            .iter_mut()
            .find(|voice| voice.id == id)
            .and_then(|voice| voice.placement.as_mut())
        {
            placement.to_db = linear_to_decibels(gain).0;
            placement.to_pan = pan;
        }
    }

    /// Sets a voice's volume by the end of the next rendered tick, ramped
    /// across its samples (ADR-0080). A no-op for a finished voice.
    pub fn set_volume(&mut self, id: u64, volume: f32) {
        if let Some(voice) = self.voices.iter_mut().find(|voice| voice.id == id) {
            voice.volume = volume;
        }
    }

    /// Sets how fast a voice plays, 1 as recorded (ADR-0101): twice as
    /// fast is an octave up, as kira's playback rate. A no-op for a
    /// finished voice.
    pub fn set_speed(&mut self, id: u64, speed: f32) {
        if let Some(voice) = self.voices.iter_mut().find(|voice| voice.id == id) {
            voice.speed = f64::from(speed);
        }
    }

    /// Turns a voice's loop on or off (ADR-0080): off, the pass it's in
    /// plays to its end. A no-op for a finished voice.
    pub fn set_looping(&mut self, id: u64, looping: bool) {
        if let Some(voice) = self.voices.iter_mut().find(|voice| voice.id == id) {
            voice.looping = looping;
        }
    }

    /// Muffles everything by the end of the next rendered tick (ADR-0115):
    /// a low-pass's cutoff in hertz, and a volume. `None` opens it up
    /// again, and then samples are exactly what the voices add up to.
    pub fn muffle(&mut self, by: Option<(f32, f32)>) {
        const OPEN: (f32, f32) = (20_000.0, 1.0);
        match (&mut self.muffler, by) {
            (Some(m), by) => m.to = by.unwrap_or(OPEN),
            (None, None) => {}
            (None, Some(to)) => {
                self.muffler = Some(Muffler {
                    from: OPEN,
                    to,
                    low: [Frame::ZERO; 2],
                });
            }
        }
        // Open since the last tick.
        if by.is_none() && self.muffler.is_some_and(|m| m.from == OPEN) {
            self.muffler = None;
        }
    }

    /// Whether voice `id` is still sounding: `false` once a one-shot has
    /// run out or the voice was stopped.
    pub fn is_playing(&self, id: u64) -> bool {
        self.voices.iter().any(|voice| voice.id == id)
    }

    /// Ends a voice immediately (no fade — unlike the live backend's
    /// `Tween::default()` stop, `Mixdown` has no fade concept; this is a
    /// deliberate difference, not a bug). A no-op if `id` already finished
    /// (a one-shot that ran out) or was never valid.
    pub fn stop_voice(&mut self, id: u64) {
        self.voices.retain(|voice| voice.id != id);
    }

    /// Renders `dt` seconds of audio, appending to the internal buffer and
    /// advancing (or, for a finished non-looping voice, removing) every
    /// active voice.
    pub fn render(&mut self, dt: f32) {
        // The tiny epsilon before `floor` absorbs `dt`'s own f32->f64
        // promotion error (e.g. `0.01f32 as f64` is a hair under `0.01`) —
        // without it, a `dt`/`sample_rate` pair that's supposed to land on
        // a whole frame count (like the unit tests below deliberately use)
        // would floor one frame short essentially every time, which
        // `.round()`'s old per-call behavior happened to paper over.
        const EPSILON: f64 = 1e-6;
        self.frame_accum += dt as f64 * self.sample_rate as f64;
        let frame_count = (self.frame_accum + EPSILON).floor() as usize;
        self.frame_accum -= frame_count as f64;
        for i in 0..frame_count {
            // How far through this tick's ramp this sample is: the last
            // sample lands on the target, as a tween over the tick does.
            let t = (i + 1) as f32 / frame_count as f32;
            let mut mixed = Frame::ZERO;
            self.voices.retain_mut(|voice| {
                let mut sample = sample_at(&voice.frames, voice.pos);
                // Exactly `volume` when it hasn't changed.
                let mut volume = voice.volume_from + (voice.volume - voice.volume_from) * t;
                if let Some(p) = voice.placement {
                    let db = p.from_db + (p.to_db - p.from_db) * t;
                    let pan = p.from_pan + (p.to_pan - p.from_pan) * t;
                    volume *= Decibels(db).as_amplitude();
                    sample = sample.panned(Panning(pan));
                }
                mixed.left += sample.left * volume;
                mixed.right += sample.right * volume;

                voice.pos += voice.speed * voice.clip_rate as f64 / self.sample_rate as f64;
                let len = voice.frames.len() as f64;
                if len <= 0.0 {
                    return false;
                }
                if voice.pos >= len {
                    if voice.looping {
                        voice.pos %= len;
                        true
                    } else {
                        false
                    }
                } else {
                    true
                }
            });
            if let Some(muffler) = &mut self.muffler {
                mixed = muffler.pass(mixed, t, self.sample_rate);
            }
            self.samples.push(Frame::new(
                mixed.left.clamp(-1.0, 1.0),
                mixed.right.clamp(-1.0, 1.0),
            ));
        }
        if frame_count > 0 {
            if let Some(muffler) = &mut self.muffler {
                muffler.from = muffler.to;
            }
            for voice in &mut self.voices {
                voice.volume_from = voice.volume;
                if let Some(p) = voice.placement.as_mut() {
                    p.from_db = p.to_db;
                    p.from_pan = p.to_pan;
                }
            }
        }
    }

    pub fn write_wav(&self, path: &Path) -> Result<(), AudioError> {
        let map_err = |source: hound::Error| AudioError::MixWriteFailed {
            path: path.display().to_string(),
            source,
        };
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: self.sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec).map_err(map_err)?;
        for frame in &self.samples {
            writer
                .write_sample((frame.left * i16::MAX as f32) as i16)
                .map_err(map_err)?;
            writer
                .write_sample((frame.right * i16::MAX as f32) as i16)
                .map_err(map_err)?;
        }
        writer.finalize().map_err(map_err)
    }

    #[cfg(test)]
    pub(crate) fn samples(&self) -> &[Frame] {
        &self.samples
    }
}

fn sample_at(frames: &[Frame], pos: f64) -> Frame {
    if frames.is_empty() {
        return Frame::ZERO;
    }
    let i0 = pos.floor() as usize;
    let frac = (pos - i0 as f64) as f32;
    let f0 = frames.get(i0).copied().unwrap_or(Frame::ZERO);
    let f1 = frames.get(i0 + 1).copied().unwrap_or(f0);
    Frame::new(
        f0.left + (f1.left - f0.left) * frac,
        f0.right + (f1.right - f0.right) * frac,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constant_clip(value: f32, len: usize) -> Arc<[Frame]> {
        vec![Frame::new(value, value); len].into()
    }

    #[test]
    fn silence_with_no_voices() {
        let mut mix = Mixdown::new(1000);
        mix.render(0.01);
        assert_eq!(mix.samples().len(), 10);
        assert!(mix.samples().iter().all(|f| *f == Frame::ZERO));
    }

    #[test]
    fn one_shot_at_matching_rate_reproduces_the_clip_then_stops() {
        let mut mix = Mixdown::new(1000);
        mix.play(constant_clip(0.5, 5), 1000, 1.0, false);
        mix.render(0.01); // 10 output samples, clip is 5 long
        let samples = mix.samples();
        assert_eq!(samples.len(), 10);
        for s in &samples[0..5] {
            assert!((s.left - 0.5).abs() < 1e-6, "{s:?}");
        }
        for s in &samples[5..10] {
            assert_eq!(*s, Frame::ZERO, "voice should have stopped after 5 samples");
        }
    }

    #[test]
    fn volume_scales_linearly() {
        let mut mix = Mixdown::new(1000);
        mix.play(constant_clip(1.0, 4), 1000, 0.25, false);
        mix.render(0.004);
        for s in mix.samples() {
            assert!((s.left - 0.25).abs() < 1e-6, "{s:?}");
        }
    }

    #[test]
    fn speed_plays_a_clip_through_in_less_time() {
        let mut mix = Mixdown::new(1000);
        let ramp: Vec<Frame> = (0..8).map(|i| Frame::from_mono(i as f32 / 10.0)).collect();
        let id = mix.play(ramp.into(), 1000, 1.0, false);
        mix.set_speed(id, 2.0);
        mix.render(0.006);
        let heard: Vec<f32> = mix.samples().iter().map(|s| s.left).collect();
        for (got, want) in heard.iter().zip([0.0, 0.2, 0.4, 0.6, 0.0, 0.0]) {
            assert!((got - want).abs() < 1e-6, "{heard:?}");
        }
        assert!(!mix.is_playing(id));
    }

    #[test]
    fn looping_voice_wraps_and_never_stops() {
        let mut mix = Mixdown::new(1000);
        mix.play(constant_clip(0.3, 3), 1000, 1.0, true);
        mix.render(0.01); // 10 samples from a 3-sample looping clip
        assert_eq!(mix.samples().len(), 10);
        for s in mix.samples() {
            assert!((s.left - 0.3).abs() < 1e-6, "{s:?}");
        }
    }

    #[test]
    fn stop_voice_silences_it_immediately_but_leaves_other_voices_playing() {
        let mut mix = Mixdown::new(1000);
        let stopped = mix.play(constant_clip(0.3, 3), 1000, 1.0, true);
        mix.play(constant_clip(0.6, 3), 1000, 1.0, true);
        mix.render(0.002); // 2 samples with both voices active
        mix.stop_voice(stopped);
        mix.render(0.002); // 2 more samples with only the second voice active
        let samples = mix.samples();
        assert_eq!(samples.len(), 4);
        for s in &samples[0..2] {
            assert!((s.left - 0.9).abs() < 1e-6, "{s:?}");
        }
        for s in &samples[2..4] {
            assert!((s.left - 0.6).abs() < 1e-6, "{s:?}");
        }
    }

    #[test]
    fn stop_voice_on_an_already_finished_one_shot_is_a_no_op() {
        let mut mix = Mixdown::new(1000);
        let id = mix.play(constant_clip(0.5, 2), 1000, 1.0, false);
        mix.render(0.002); // exhausts the 2-sample one-shot
        mix.stop_voice(id); // must not panic on a since-removed voice
        assert_eq!(mix.samples().len(), 2);
    }

    #[test]
    fn two_voices_sum_and_clamp() {
        let mut mix = Mixdown::new(1000);
        mix.play(constant_clip(0.8, 4), 1000, 1.0, true);
        mix.play(constant_clip(0.8, 4), 1000, 1.0, true);
        mix.render(0.004);
        for s in mix.samples() {
            assert_eq!(s.left, 1.0, "expected clamping to +1.0, got {s:?}");
        }
    }

    #[test]
    fn same_inputs_produce_byte_identical_output() {
        let run = || {
            let mut mix = Mixdown::new(8000);
            mix.play(constant_clip(0.6, 200), 8000, 0.9, false);
            mix.play(constant_clip(-0.2, 50), 8000, 0.5, true);
            for _ in 0..5 {
                mix.render(1.0 / 60.0);
            }
            mix.samples().to_vec()
        };
        let a: Vec<(u32, u32)> = run()
            .iter()
            .map(|f| (f.left.to_bits(), f.right.to_bits()))
            .collect();
        let b: Vec<(u32, u32)> = run()
            .iter()
            .map(|f| (f.left.to_bits(), f.right.to_bits()))
            .collect();
        assert_eq!(a, b);
    }

    #[test]
    fn a_placed_voice_pans_with_kiras_law() {
        let mut mix = Mixdown::new(1000);
        mix.play_placed(constant_clip(0.5, 4), 1000, 1.0, true, 1.0, 1.0);
        mix.render(0.002);
        for s in mix.samples() {
            assert_eq!(s.left, 0.0, "{s:?}");
            assert!(
                (s.right - 0.5 * std::f32::consts::SQRT_2).abs() < 1e-6,
                "{s:?}"
            );
        }
        let mut centred = Mixdown::new(1000);
        centred.play_placed(constant_clip(0.5, 4), 1000, 1.0, true, 1.0, 0.0);
        centred.render(0.002);
        for s in centred.samples() {
            assert!((s.left - 0.5).abs() < 1e-6 && (s.right - 0.5).abs() < 1e-6);
        }
    }

    #[test]
    fn a_placed_voice_ramps_to_its_new_place_across_one_tick_then_holds() {
        let mut mix = Mixdown::new(1000);
        let id = mix.play_placed(constant_clip(1.0, 4), 1000, 1.0, true, 1.0, 0.0);
        mix.place(id, 0.1, 0.0); // -20 dB
        mix.render(0.004);
        mix.render(0.004);
        let left: Vec<f32> = mix.samples().iter().map(|s| s.left).collect();
        // -5, -10, -15, -20 dB across the first tick, then held at -20.
        let expected = [-5.0f32, -10.0, -15.0, -20.0, -20.0, -20.0, -20.0, -20.0]
            .map(|db| 10f32.powf(db / 20.0));
        for (got, want) in left.iter().zip(expected) {
            assert!((got - want).abs() < 1e-5, "{left:?}");
        }
    }

    #[test]
    fn is_playing_ends_with_a_one_shot() {
        let mut mix = Mixdown::new(1000);
        let id = mix.play_placed(constant_clip(0.5, 2), 1000, 1.0, false, 1.0, 0.0);
        assert!(mix.is_playing(id));
        mix.render(0.004);
        assert!(!mix.is_playing(id));
    }

    /// Regression test for known-issues.md's "no carried fractional
    /// remainder" bug: at 8000Hz/60Hz (this crate's own golden-WAV
    /// fixture rate — 8000.0 / 60.0 = 133.33... frames/tick, not a whole
    /// number), rendering many ticks independently used to round each
    /// tick's frame count on its own and drift away from the true
    /// elapsed-time frame count. 600 ticks of 1/60s at 8000Hz is exactly
    /// 10 seconds — 80000 frames — a boundary naive per-tick rounding
    /// would very likely miss.
    #[test]
    fn many_ticks_track_elapsed_time_without_drift() {
        let mut mix = Mixdown::new(8000);
        for _ in 0..600 {
            mix.render(1.0 / 60.0);
        }
        assert_eq!(mix.samples().len(), 80000);
    }

    /// How loud a tone at `hz` comes out, held muffled by `by`.
    fn loudness(hz: f32, by: Option<(f32, f32)>) -> f32 {
        let rate = 44_100;
        let tone: Vec<Frame> = (0..rate)
            .map(|i| Frame::from_mono((i as f32 * hz * std::f32::consts::TAU / rate as f32).sin()))
            .collect();
        let mut mix = Mixdown::new(rate);
        mix.play(tone.into(), rate, 0.5, true);
        for _ in 0..30 {
            mix.muffle(by);
            mix.render(1.0 / 60.0);
        }
        let late = &mix.samples()[10_000..20_000];
        (late.iter().map(|f| f.left * f.left).sum::<f32>() / late.len() as f32).sqrt()
    }

    #[test]
    fn muffled_it_keeps_the_low_and_loses_the_high() {
        let by = Some((480.0, 1.0));
        let (low, high) = (loudness(100.0, by), loudness(4000.0, by));
        let plain = loudness(4000.0, None);
        assert!((plain - 0.3535).abs() < 1e-3, "{plain}");
        assert!(low > 0.3, "{low}");
        // 12 dB an octave, three octaves up.
        assert!(high < plain * 0.03, "{high}");
        assert!((loudness(100.0, Some((480.0, 0.5))) / low - 0.5).abs() < 1e-3);
    }

    #[test]
    fn opened_up_again_it_is_exactly_what_it_was() {
        let run = |under: std::ops::Range<u32>| {
            let mut mix = Mixdown::new(8000);
            let noise: Vec<Frame> = (0..997)
                .map(|i| Frame::from_mono(((i * 7919) % 997) as f32 / 997.0 - 0.5))
                .collect();
            mix.play(noise.into(), 8000, 0.7, true);
            for tick in 0..60 {
                mix.muffle(under.contains(&tick).then_some((500.0, 0.6)));
                mix.render(1.0 / 60.0);
            }
            mix.samples().to_vec()
        };
        let (dry, dipped) = (run(0..0), run(20..30));
        assert_eq!(dry[..2600], dipped[..2600]);
        assert_ne!(dry[3000..3500], dipped[3000..3500]);
        // Two ticks after: one comes back up, and then nothing's left of it.
        assert_eq!(dry[4300..], dipped[4300..]);
        // No click where it closes and opens.
        let jump = |s: &[Frame]| {
            s.windows(2)
                .map(|w| (w[1].left - w[0].left).abs())
                .fold(0.0_f32, f32::max)
        };
        assert!(jump(&dipped) <= jump(&dry) * 1.05);
    }
}
