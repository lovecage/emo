//! What moves in the window (docs/window.md, *The rings* and *The guy*): the rows of levels the
//! rings show, how he holds his head, and whether any of it still changes. It knows nothing of how
//! it's drawn (gpu.rs, guy.rs).

use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};

use super::guy::Pose;
use crate::sound::beats::Beat;
use crate::sound::spectrum::{Spectrum, HEIGHTS};

/// Rows kept: what the most reverb shows (`stage.hlsl`), the one still changing included.
pub const ROWS: usize = 44;
/// Seconds of song from one row to the next.
const ROW_EVERY: f32 = 0.055;
/// How fast the rings settle once the sound stops, per second.
const SETTLE: f32 = 5.5;
/// The reverb the rings show at least while no song is in.
const IDLE_REVERB: f32 = 0.35;
/// Seconds the rings take to spread out from him when emo opens.
const SPREAD: f32 = 0.9;

/// His nod: the tilt between beats and what a beat adds, in degrees; the share of a beat he takes to
/// go down, so he's lowest on it; how much further the bass boost makes him nod.
const NOD_UP: f32 = -5.0;
const NOD_DOWN: f32 = 30.0;
const NOD_FALL: f32 = 0.30;
const NOD_BOOST: f32 = 0.28;
/// His loose hair follows his head this many seconds later, and goes a little further.
const HAIR_LAG: f32 = 0.09;
const HAIR_SWING: f32 = 1.12;
/// The slow sway to a song with no clear beat: its lean in degrees and its seconds.
const SWAY: f32 = 4.0;
const SWAY_EVERY: f32 = 5.0;
/// The tilt he looks up with, in degrees, while something is dragged over the window.
const LOOK_UP: f32 = -15.0;
/// One shake of the head: its seconds and its turn in radians.
const SHAKE: f32 = 0.75;
const SHAKE_TURN: f32 = 0.38;
/// How far he turns, in radians, to the page that slides in when the tab changes.
const GLANCE: f32 = 0.5;
/// Seconds after the sound stops before his eye opens, the time it takes, and one blink's.
const EYE_WAIT: f32 = 0.35;
const EYE_OPEN: f32 = 0.18;
const BLINK: f32 = 0.18;
/// The shortest and longest time between blinks.
const BLINK_EVERY: (f32, f32) = (2.5, 6.5);
/// Nothing on screen has changed for this long: there's nothing more to draw.
const CALM: f32 = 0.2;

/// The sound being heard.
pub struct Sound<'a> {
    pub frame: &'a dyn Fn(i64) -> [f32; 2],
    /// The frame heard now.
    pub at: f64,
    /// Frames heard a second: the sound's rate times its speed.
    pub rate: f32,
    pub speed: f32,
    pub boost: f32,
    pub beat: Beat,
}

pub struct Stage {
    spectrum: Spectrum,
    /// The newest first; the first is still changing.
    rows: VecDeque<[f32; HEIGHTS]>,
    /// How far the first row is on its way to the second's place, 0 to 1.
    pub part: f32,
    pub reverb: f32,
    pub bass: f32,
    /// The share of the rings shown: they spread out when emo opens.
    pub reach: f32,
    pub pose: Pose,
    loud: f32,
    /// How much he nods and sways now, 0 to 1, and how low the last beat took his head.
    nod: f32,
    sway: f32,
    dip: f32,
    look: f32,
    /// How far he should glance to the side now, from -1 (left) to 1, and how far he does.
    pub glance: f32,
    glanced: f32,
    /// Seconds: into a shake, into the sway, since the sound stopped, to the next blink, into one.
    shake: Option<f32>,
    swayed: f32,
    quiet: f32,
    pub blink_in: f32,
    blink: Option<f32>,
    eye: f32,
    /// The head's tilt over the last moments, for the hair.
    tilts: VecDeque<(f32, f32)>,
    calm: f32,
    seed: u32,
}

/// Row `j`'s heights at rest: soft waves while no song is in, else a circle.
pub fn at_rest(idle: bool, j: usize, i: usize) -> f32 {
    if !idle {
        return 0.0;
    }
    // The first and the last height meet at the top of the ring.
    let (turn, j) = (TAU * i as f32 / (HEIGHTS - 1) as f32, j as f32);
    0.42 + 0.10 * (3.0 * turn + 0.32 * j).sin() + 0.07 * (5.0 * turn - 0.21 * j).sin()
}

/// How low his head is `phase` of the way to the next beat, 0 to 1.
fn dip(phase: f32) -> f32 {
    let up = 1.0 - NOD_FALL;
    if phase > up {
        let t = (phase - up) / NOD_FALL;
        t * t * (3.0 - 2.0 * t)
    } else {
        0.5 + 0.5 * (PI * phase / up).cos()
    }
}

/// `value` moved towards `target`, `speed` a second.
fn ease(value: &mut f32, target: f32, speed: f32, dt: f32) {
    *value += (target - *value) * (1.0 - (-speed * dt).exp());
}

/// `value` moved towards `target` in a straight line, all the way in `seconds`.
pub fn slide(value: &mut f32, target: f32, seconds: f32, dt: f32) {
    let step = dt / seconds;
    *value += (target - *value).clamp(-step, step);
}

impl Default for Stage {
    fn default() -> Stage {
        Stage {
            spectrum: Spectrum::default(),
            rows: (0..ROWS)
                .map(|j| std::array::from_fn(|i| at_rest(true, j, i)))
                .collect(),
            part: 0.0,
            reverb: IDLE_REVERB,
            bass: 0.0,
            reach: 0.0,
            pose: Pose {
                eye: 1.0,
                ..Pose::default()
            },
            loud: 0.0,
            nod: 0.0,
            sway: 0.0,
            dip: 0.0,
            look: 0.0,
            glance: 0.0,
            glanced: 0.0,
            shake: None,
            swayed: 0.0,
            quiet: EYE_WAIT,
            blink_in: BLINK_EVERY.0,
            blink: None,
            eye: 1.0,
            tilts: VecDeque::new(),
            calm: 0.0,
            seed: 0x9E37_79B9,
        }
    }
}

impl Stage {
    pub fn rows(&self) -> impl Iterator<Item = &[f32; HEIGHTS]> {
        self.rows.iter()
    }

    /// Moves everything `dt` seconds on. `sound`: what is heard, if anything. `idle`: no song is in.
    /// `look`: something is dragged over the window.
    pub fn step(&mut self, dt: f32, sound: Option<&Sound>, reverb: f32, idle: bool, look: bool) {
        let before = (self.pose, self.reverb, self.bass, self.reach);
        let mut change = self.move_rings(dt, sound, idle);
        let reverb = if idle { reverb.max(IDLE_REVERB) } else { reverb };
        ease(&mut self.reverb, reverb, 14.0, dt);
        slide(&mut self.reach, 1.0, SPREAD, dt);
        self.move_head(dt, sound, look);
        let (pose, was) = (self.pose, before.0);
        for (now, was) in [
            (pose.pitch, was.pitch),
            (pose.yaw, was.yaw),
            (pose.roll, was.roll),
            (pose.hair, was.hair),
            (pose.eye, was.eye),
            (self.reverb, before.1),
            (self.bass, before.2),
            (self.reach, before.3),
        ] {
            change = change.max((now - was).abs());
        }
        // What the eye can't see: a two-thousandth of a radian or of a ring's height.
        self.calm = if change > 0.0005 || sound.is_some() {
            0.0
        } else {
            self.calm + dt
        };
    }

    /// The rows; returns how much one changed at most.
    fn move_rings(&mut self, dt: f32, sound: Option<&Sound>, idle: bool) -> f32 {
        let Some(sound) = sound else {
            self.spectrum.clear();
            self.bass *= (-SETTLE * dt).exp();
            self.loud = 0.0;
            let mut change = 0f32;
            for (j, row) in self.rows.iter_mut().enumerate() {
                for (i, height) in row.iter_mut().enumerate() {
                    let was = *height;
                    ease(height, at_rest(idle, j, i), SETTLE, dt);
                    change = change.max((*height - was).abs());
                }
            }
            return change;
        };
        self.spectrum
            .step(sound.frame, sound.at as i64, sound.rate, sound.boost, dt);
        let now = self.spectrum.heights();
        ease(&mut self.bass, self.spectrum.bass().min(1.1), 18.0, dt);
        let loudest = now.iter().copied().fold(0.0, f32::max);
        ease(&mut self.loud, loudest, 6.0, dt);
        self.part += dt * sound.speed / ROW_EVERY;
        while self.part >= 1.0 {
            self.part -= 1.0;
            // The reverb smears a row a little more on every step out.
            let smear = 0.10 + 0.5 * self.reverb;
            for row in &mut self.rows {
                let old = *row;
                for i in 0..HEIGHTS {
                    let near = 0.25 * (old[(i + HEIGHTS - 1) % HEIGHTS] + old[(i + 1) % HEIGHTS]) + 0.5 * old[i];
                    row[i] += (near - old[i]) * smear;
                }
            }
            self.rows.push_front(now);
            self.rows.truncate(ROWS);
        }
        self.rows[0] = now;
        1.0
    }

    fn move_head(&mut self, dt: f32, sound: Option<&Sound>, look: bool) {
        // He nods to what can be heard: a silent stretch leaves him still.
        let heard = ((self.loud - 0.1) / 0.2).clamp(0.0, 1.0);
        let (nods, sways) = match sound.map(|s| s.beat) {
            Some(Beat::At(phase)) => {
                self.dip = dip(phase);
                (heard, 0.0)
            }
            Some(Beat::None) => (0.0, heard),
            Some(Beat::Outside) | None => (0.0, 0.0),
        };
        ease(&mut self.nod, nods, 7.0, dt);
        ease(&mut self.sway, sways, 2.0, dt);
        ease(&mut self.look, if look { 1.0 } else { 0.0 }, 12.0, dt);
        let boost = sound.map_or(0.0, |s| s.boost);
        let push = self.nod * (0.95 + NOD_BOOST * boost);
        self.swayed = (self.swayed + dt) % SWAY_EVERY;
        let swing = TAU * self.swayed / SWAY_EVERY;
        let tilt = (NOD_UP + NOD_DOWN * self.dip) * push + self.sway * 0.8 * SWAY * (2.0 * swing).sin();
        self.pose.pitch = (tilt * (1.0 - self.look) + LOOK_UP * self.look).to_radians();
        self.pose.roll = (self.sway * SWAY * swing.sin()).to_radians();
        self.shake = self.shake.map(|t| t + dt).filter(|t| *t < SHAKE);
        ease(&mut self.glanced, self.glance, 14.0, dt);
        let shake = self.shake.map_or(0.0, |t| {
            let t = t / SHAKE;
            SHAKE_TURN * (TAU * 2.0 * t).sin() * (1.0 - t)
        });
        self.pose.yaw = shake + GLANCE * self.glanced;

        // The hair is where the head was a moment ago.
        for tilt in &mut self.tilts {
            tilt.0 += dt;
        }
        self.tilts.push_front((0.0, self.pose.pitch));
        let late = self.tilts.iter().position(|t| t.0 >= HAIR_LAG);
        self.tilts.truncate(late.map_or(self.tilts.len(), |i| i + 1));
        self.pose.hair = self.tilts.back().map_or(0.0, |t| t.1) * HAIR_SWING;

        // His eye is closed while he listens. Else it's open, and he blinks now and then.
        self.quiet = if sound.is_some() { 0.0 } else { self.quiet + dt };
        let open = self.quiet >= EYE_WAIT || look || self.shake.is_some();
        slide(&mut self.eye, if open { 1.0 } else { 0.0 }, EYE_OPEN, dt);
        self.blink = self.blink.map(|t| t + dt).filter(|t| *t < BLINK);
        self.blink_in -= dt;
        if self.blink_in <= 0.0 {
            self.blink = (self.eye > 0.0).then_some(0.0);
            self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let (shortest, longest) = BLINK_EVERY;
            self.blink_in = shortest + (longest - shortest) * (self.seed >> 16) as f32 / 65_535.0;
        }
        self.pose.eye = self.eye * self.blink.map_or(1.0, |t| (2.0 * t / BLINK - 1.0).abs());
    }

    /// Whether the next frame would look different.
    pub fn moving(&self) -> bool {
        self.calm < CALM
    }

    /// Something is about to change: the frames start again.
    pub fn wake(&mut self) {
        self.calm = 0.0;
    }

    /// The time for a blink has come while nothing was drawn.
    pub fn blink_now(&mut self) {
        self.blink_in = 0.0;
        self.wake();
    }

    /// He shakes his head, once.
    pub fn shake_head(&mut self) {
        self.shake = Some(0.0);
        self.wake();
    }

    /// The picture for a PC that shows no animations: the rings at rest, his eye closed to a song.
    pub fn stand_still(&mut self, playing: bool, reverb: f32) {
        *self = Stage {
            reach: 1.0,
            reverb: reverb.max(IDLE_REVERB),
            pose: Pose {
                eye: if playing { 0.0 } else { 1.0 },
                ..Pose::default()
            },
            ..Stage::default()
        };
        self.calm = CALM;
    }
}

/// A position that moves on evenly between the ones the audio thread reports, a buffer apart.
#[derive(Default)]
pub struct Clock {
    at: f64,
}

/// Further off than this many seconds is a seek, not a buffer's step.
const JUMP: f64 = 0.15;

impl Clock {
    /// `reported`: the position now, moving `rate` a second.
    pub fn follow(&mut self, reported: f64, rate: f64, dt: f32) -> f64 {
        self.at += rate * dt as f64;
        let off = reported - self.at;
        if off.abs() > JUMP * rate {
            self.at = reported;
        } else {
            self.at += off * (1.0 - (-6.0 * dt as f64).exp());
        }
        self.at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    fn play(stage: &mut Stage, seconds: f32, beat: impl Fn(f32) -> Beat) -> Vec<Pose> {
        let frame = |i: i64| [0.6 * (TAU * 60.0 * i as f32 / 48_000.0).sin(); 2];
        (0..(seconds / DT) as usize)
            .map(|i| {
                let t = i as f32 * DT;
                let sound = Sound {
                    frame: &frame,
                    at: t as f64 * 48_000.0,
                    rate: 48_000.0,
                    speed: 1.0,
                    boost: 0.0,
                    beat: beat(t),
                };
                stage.step(DT, Some(&sound), 0.0, false, false);
                stage.pose
            })
            .collect()
    }

    fn rest(stage: &mut Stage, seconds: f32) {
        for _ in 0..(seconds / DT) as usize {
            stage.step(DT, None, 0.0, false, false);
        }
    }

    #[test]
    fn his_head_is_lowest_on_the_beat() {
        let mut stage = Stage::default();
        let poses = play(&mut stage, 6.0, |t| Beat::At(t % 1.0));
        let settled = &poses[180..];
        let lowest = (0..settled.len())
            .max_by(|a, b| settled[*a].pitch.total_cmp(&settled[*b].pitch))
            .unwrap();
        let phase = lowest as f32 * DT % 1.0;
        assert!(phase.min(1.0 - phase) < 0.04, "{phase}");
        assert!(settled[lowest].pitch.to_degrees() > 20.0);
        assert!(settled.iter().all(|p| p.eye == 0.0 && p.roll.abs() < 0.01));
    }

    #[test]
    fn he_sways_without_a_beat() {
        let mut stage = Stage::default();
        let poses = play(&mut stage, 8.0, |_| Beat::None);
        assert!(poses.iter().any(|p| p.roll > 0.03) && poses.iter().any(|p| p.roll < -0.03));
        assert!(poses.iter().all(|p| p.pitch.to_degrees() < 10.0));
    }

    #[test]
    fn everything_settles_and_stops() {
        let mut stage = Stage::default();
        play(&mut stage, 3.0, |t| Beat::At(t % 1.0));
        assert!(stage.moving() && stage.rows().any(|r| r[HEIGHTS / 2] > 0.3));
        stage.blink_in = 100.0;
        rest(&mut stage, 2.5);
        assert!(!stage.moving());
        assert!(stage.rows().all(|r| r.iter().all(|h| *h < 0.01)));
        assert_eq!(stage.pose.eye, 1.0);
        assert!(stage.pose.pitch.abs() < 0.001);
        // A blink wakes it and it stops again; so does a shake of the head.
        stage.blink_now();
        assert!(stage.moving());
        stage.step(DT, None, 0.0, false, false);
        stage.blink_in = 100.0;
        rest(&mut stage, 0.09);
        assert!(stage.pose.eye < 0.5);
        rest(&mut stage, 1.0);
        assert!(!stage.moving() && stage.pose.eye == 1.0);
        stage.shake_head();
        rest(&mut stage, 0.15);
        assert!(stage.pose.yaw.abs() > 0.1);
        rest(&mut stage, 2.0);
        assert!(!stage.moving() && stage.pose.yaw == 0.0);
    }

    #[test]
    fn follows_a_position_reported_in_steps() {
        let mut clock = Clock::default();
        let mut last = 0.0;
        for i in 0..600 {
            let now = i as f64 / 60.0;
            // Reported every 22 ms.
            let at = clock.follow((now / 0.022).floor() * 0.022, 1.0, DT);
            if i > 60 {
                assert!((at - now).abs() < 0.03, "{at} {now}");
                assert!((at - last - 1.0 / 60.0).abs() < 0.004);
            }
            last = at;
        }
        // A seek lands at once.
        assert!((clock.follow(100.0, 1.0, DT) - 100.0).abs() < 1e-9);
    }
}
