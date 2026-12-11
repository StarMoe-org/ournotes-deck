//! Plays of a live: the per-note play of the per-order model, and the judgement stream of the whole-live simulation.
//!
//! [`LiveModel`] scores a stated play with live skills only. Model: Gekisou off and snap (support) skills excluded;
//! the play gives every judged note (judgement, life at the judgement, the combo the score reads) and the life in the
//! frame where each skill event fires. The result is the score with every factor command applied once in frame
//! order. The game recalculates frames when a command lands in a frame it already scored; when such a frame already
//! held factor commands, its float state can differ from this result in the last bit.
//!
//! [`JudgementStream`] is the input of the whole-live simulation ([`crate::live::full`]): the frames of a play and
//! the notes judged in each; life, combo and skills then follow from the simulation.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::live::full::{GekisouSetup, JudgedNote, LivePlay, PlayFrame};
use crate::live::score::{
    COMBO, ComboTable, LiveScoreCalculator, LiveScoreSettings, PERFECT, get_frame, get_luck_factor_percent,
};
use crate::live::skill::{FactorCommand, NotePlay, apply_factor, live_skill_commands};
use crate::live::skip::{Chart, is_judgement_note};
use crate::master::Master;
use crate::num::{floor_to_i32, min_ignoring_nan, trunc_to_i32};

/// A stated play.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Play {
    /// Every judged note.
    pub notes: Vec<NotePlay>,
    /// Life in the frame where skill event `index` fires.
    pub life_at_event: Vec<i32>,
    /// Assist mode (scales every note by the assist percentage).
    #[serde(default)]
    pub assist: bool,
}

/// `NoteSimulateJudgement` of a Perfect.
const SIMULATE_PERFECT: i64 = 5;

impl Play {
    /// The default play ("theoretical best") of a live with Gekisou off: every judged note is judged Perfect (the
    /// Just judgement is only enabled inside Gekisou Just-count ranges), so the play is a full combo. The life follows
    /// the life controller from `life_base` with the Perfect damage of `MasterLiveJudgementParameter`; the combo a
    /// note's score reads is the number of judged notes at earlier chart times.
    pub fn theoretical_best(master: &Master, chart: &Chart) -> Result<Play, Error> {
        let base = master
            .live_settings
            .iter()
            .find(|r| r.key == "life_base")
            .ok_or_else(|| Error::Master("MasterLiveSettings life_base missing".into()))?;
        let base: i32 = base.value.trim().parse().map_err(|_| Error::Master("life_base is not an integer".into()))?;
        let damage = master
            .judgement_parameters
            .iter()
            .find(|r| r.note_simulate_judgement == SIMULATE_PERFECT)
            .ok_or_else(|| Error::Master("MasterLiveJudgementParameter has no Perfect row".into()))?
            .damage;
        if damage != 0 {
            // the life at a skill event would depend on the frame schedule
            return Err(Error::Unsupported(format!("a Perfect judgement costs {damage} life")));
        }
        let mut judged: Vec<_> = chart.notes.iter().filter(|n| is_judgement_note(n.note_type)).collect();
        judged.sort_by_key(|n| (n.time_ms, n.id));
        let mut notes = Vec::with_capacity(judged.len());
        let (mut before, mut i) = (0i32, 0usize);
        while i < judged.len() {
            let t = judged[i].time_ms;
            let j = i + judged[i..].iter().take_while(|n| n.time_ms == t).count();
            for n in &judged[i..j] {
                notes.push(NotePlay {
                    note_id: n.id,
                    time_ms: n.time_ms,
                    note_type: n.note_type,
                    score_type: PERFECT,
                    life: base,
                    combo: before,
                });
            }
            before = before.wrapping_add((j - i) as i32);
            i = j;
        }
        let events = chart.skill_events.iter().map(|e| e.index.max(0) as usize + 1).max().unwrap_or(0);
        Ok(Play { notes, life_at_event: vec![base; events], assist: false })
    }
}

/// Frame rate of [`JudgementStream::theoretical_best`].
pub const THEORETICAL_FPS: i64 = 60;
/// Frame rates accepted by [`JudgementStream::with_accuracy_at_fps`].
pub const SUPPORTED_FRAME_RATES: [i64; 4] = [30, 60, 90, 120];
/// How long [`JudgementStream::theoretical_best`] keeps playing after the last judged note and the last skill event.
pub const THEORETICAL_TAIL_MS: i32 = 2000;
/// Frame delta time in seconds of the default plays, and of a judgement stream without `deltaTimes`.
pub const THEORETICAL_DT: f32 = 1.0 / 60.0;

/// Judgement of the Miss result.
const SIMULATE_MISS: i32 = 1;
/// Judgement of the Bad result.
const SIMULATE_BAD: i32 = 2;
/// Judgement of the Good result.
const SIMULATE_GOOD: i32 = 3;
/// Judgement of the Great result.
const SIMULATE_GREAT: i32 = 4;
/// Judgement of the Just result.
const SIMULATE_JUST: i32 = 6;
/// The Gekisou mission that counts Just judgements.
const MISSION_JUST_COUNT: i64 = 3;
/// A live has at most three Gekisou ranges.
const MAX_FEVERS: usize = 3;

/// A judgement stream: the frames of a play, the notes judged in each frame, the live's random seed and the assist
/// flag. It is the play of the whole-live simulation; life, combo and skills follow from the simulation.
///
/// JSON (`camelCase`):
///
/// ```json
/// {"frames": [0, 16, 33, 50], "judged": [[2, 1, 5, 1030], [3, 2, 4, 1047]], "baseSeed": 0, "assist": false}
/// ```
///
/// `frames` holds the music time of each frame in ms, in play order (non-decreasing). Each `judged` row is
/// `[frame, noteId, judgement, judgementTimeMs]`: the note is judged in frame `frames[frame]` with the note judgement
/// before skill conversion (`NoteSimulateJudgement`: 1 Miss, 2 Bad, 3 Good, 4 Great, 5 Perfect, 6 Just) at the given
/// judgement time; the rows of one frame are judged in the order they appear. `baseSeed` (default 0) seeds the
/// live's random streams; `assist` (default false) scales every note by the assist percentage. The optional
/// `deltaTimes` holds the delta time in seconds of each frame (default [`THEORETICAL_DT`] for every frame); only a
/// live with Gekisou reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JudgementStream {
    pub frames: Vec<i32>,
    #[serde(default)]
    pub judged: Vec<[i32; 4]>,
    #[serde(default)]
    pub base_seed: i32,
    #[serde(default)]
    pub assist: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_times: Option<Vec<f32>>,
}

/// When a live with Gekisou enables the Just judgement, and for which notes. Every fever is one Gekisou range; the
/// Just judgement is enabled while a range with the Just-count mission is playing: from the first frame whose time
/// reaches the fever's start (the fever turns on) up to, not including, the first later frame whose time reaches the
/// fever's end (the fever turns off). A note can be judged Just only when its note judgement type has a Just timing
/// row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JustRule {
    types: HashSet<i32>,
    /// Every fever `(start, end)` in chart order, and whether its range counts Just judgements.
    fevers: Vec<(i32, i32, bool)>,
}

impl JustRule {
    /// The rule of a live: the Just timing rows of the master and the song's fevers and missions.
    pub fn new(master: &Master, setup: &GekisouSetup) -> Result<JustRule, Error> {
        if setup.fevers.len() > MAX_FEVERS {
            return Err(Error::Unsupported("more than three fevers".into()));
        }
        let mut fevers = Vec::with_capacity(setup.fevers.len());
        for (i, &(start, end)) in setup.fevers.iter().enumerate() {
            let m = *setup.missions.get(i).ok_or_else(|| Error::Input("fewer missions than fevers".into()))?;
            fevers.push((start, end, m == MISSION_JUST_COUNT));
        }
        let types = master
            .live_judgement_timings
            .iter()
            .filter(|r| r.note_simulate_judgement == SIMULATE_JUST as i64)
            .map(|r| r.note_judgement_type as i32)
            .collect();
        Ok(JustRule { types, fevers })
    }

    /// Frame index windows `[first, last)` in which the Just judgement is enabled, for a play with these frame times.
    pub fn windows(&self, frames: &[i32]) -> Vec<(usize, usize)> {
        self.fevers
            .iter()
            .filter(|f| f.2)
            .filter_map(|&(start, end, _)| {
                let first = frames.iter().position(|&t| t >= start)?;
                let last = frames[first + 1..].iter().position(|&t| t >= end).map_or(frames.len(), |p| first + 1 + p);
                Some((first, last))
            })
            .collect()
    }

    /// Whether a note judgement type has a Just timing row.
    pub fn allows(&self, judgement_type: i32) -> bool {
        self.types.contains(&judgement_type)
    }

    /// The latest fever end (0 without fevers).
    fn last_fever_end(&self) -> i32 {
        self.fevers.iter().map(|f| f.1).fold(0, i32::max)
    }
}

/// The accuracy of a play: the shares of judged notes hit Great, Good, Bad and Miss, and the share of remaining
/// Just-capable notes hit Just. The default (0 Great/Good/Bad/Miss, 1 Just) is the theoretical best play.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Accuracy {
    pub great_fraction: f64,
    #[serde(default)]
    pub good_fraction: f64,
    #[serde(default)]
    pub bad_fraction: f64,
    #[serde(default)]
    pub miss_fraction: f64,
    pub just_fraction: f64,
}

impl Accuracy {
    /// Accuracy with Great and Just fractions only (no Good/Bad/Miss).
    pub const fn new(great_fraction: f64, just_fraction: f64) -> Self {
        Self { great_fraction, good_fraction: 0.0, bad_fraction: 0.0, miss_fraction: 0.0, just_fraction }
    }

    /// Whether any lower-judgement share (Good, Bad or Miss) is positive.
    pub fn has_lower_judgements(&self) -> bool {
        self.good_fraction > 0.0 || self.bad_fraction > 0.0 || self.miss_fraction > 0.0
    }
}

impl Default for Accuracy {
    fn default() -> Self {
        Accuracy::new(0.0, 1.0)
    }
}

/// The judgement counts of an accuracy play ([`JudgementStream::with_accuracy`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccuracyCounts {
    /// Judged notes.
    pub total: usize,
    pub great: usize,
    pub good: usize,
    pub bad: usize,
    pub miss: usize,
    /// The notes not hit Great/Good/Bad/Miss that can be judged Just.
    pub just_eligible: usize,
    pub just: usize,
    pub perfect: usize,
}

/// Selects `count` of `n` positions spread evenly: walking the positions in order, a running remainder grows by
/// `count` and selects a position (dropping by `n`) whenever it reaches `n`. Every prefix of length `p` holds
/// `floor(p * count / n)` selected positions.
fn choose_evenly(n: usize, count: usize, mut select: impl FnMut(usize)) {
    let mut remainder = 0usize;
    for i in 0..n {
        remainder += count;
        if remainder >= n {
            remainder -= n;
            select(i);
        }
    }
}

/// `round(n * fraction)` with halves rounded up, for a fraction in `[0, 1]`.
fn rounded_share(n: usize, fraction: f64) -> usize {
    (n as f64 * fraction).round() as usize
}

fn in_windows(windows: &[(usize, usize)], frame: usize) -> bool {
    windows.iter().any(|&(first, last)| first <= frame && frame < last)
}

/// Frame times at `fps` Hz from 0 up to `end` ms.
fn theoretical_frames_at_fps(end: i64, fps: i64) -> Vec<i32> {
    let mut frames = Vec::new();
    let mut k = 0i64;
    loop {
        let t = k * 1000 / fps;
        if t > end {
            break;
        }
        frames.push(t as i32);
        k += 1;
    }
    frames
}

fn check_fps(fps: i64) -> Result<(), Error> {
    if !SUPPORTED_FRAME_RATES.contains(&fps) {
        return Err(Error::Input(format!("frameRate {fps} is not supported (expected one of 30, 60, 90, 120)")));
    }
    Ok(())
}

fn delta_times_for_fps(frame_count: usize, fps: i64) -> Option<Vec<f32>> {
    if fps == THEORETICAL_FPS {
        None
    } else {
        Some(vec![1.0f32 / fps as f32; frame_count])
    }
}

/// The latest time of any chart note (judged or not) or skill event: the end a complete play's clock must reach.
fn chart_end_ms(chart: &Chart) -> i32 {
    chart.notes.iter().map(|n| n.time_ms).chain(chart.skill_events.iter().map(|e| e.time_ms)).fold(0i32, i32::max)
}

impl JudgementStream {
    /// The default play ("theoretical best") of a live with Gekisou off, at [`THEORETICAL_FPS`]: frame `k` is at
    /// `floor(k * 1000 / 60)` ms for `k = 0, 1, ...` while that time is at most `T + 2000`, with `T` the latest time of
    /// any chart note (judged or not) or a skill event (0 when earlier), so the clock covers the whole chart as a complete
    /// play requires; every judged note is judged Perfect in the first frame whose
    /// time reaches its chart time, with the chart time as its judgement time, in the order (chart time, note id)
    /// within a frame. Gekisou off never enables the Just judgement, so Perfect is the highest; the random seed is 0.
    pub fn theoretical_best(chart: &Chart) -> JudgementStream {
        Self::theoretical_best_at_fps(chart, THEORETICAL_FPS).expect("60 fps is supported")
    }

    /// Theoretical best play with Gekisou off at a declared frame rate (`30 | 60 | 90 | 120` Hz).
    pub fn theoretical_best_at_fps(chart: &Chart, fps: i64) -> Result<JudgementStream, Error> {
        check_fps(fps)?;
        let mut judged: Vec<_> = chart.notes.iter().filter(|n| is_judgement_note(n.note_type)).collect();
        judged.sort_by_key(|n| (n.time_ms, n.id));
        let last = chart_end_ms(chart).max(0);
        let frames = theoretical_frames_at_fps(last as i64 + THEORETICAL_TAIL_MS as i64, fps);
        let rows = judged
            .iter()
            .map(|n| {
                let f = frames.partition_point(|&t| t < n.time_ms);
                [f as i32, n.id, SIMULATE_PERFECT as i32, n.time_ms]
            })
            .collect();
        let delta_times = delta_times_for_fps(frames.len(), fps);
        Ok(JudgementStream { frames, judged: rows, base_seed: 0, assist: false, delta_times })
    }

    /// The default play ("theoretical best") of a live with Gekisou on, at [`THEORETICAL_FPS`] with delta time
    /// [`THEORETICAL_DT`]: frame `k` is at `floor(k * 1000 / 60)` ms while that time is at most `T + 2000`, with `T` the
    /// latest time of any chart note, a skill event or a fever end (0 when earlier), so that every Gekisou range
    /// completes. Every judged note is judged in the first frame whose time reaches its chart time, with the chart time
    /// as its judgement time, in the order (chart time, note id) within a frame. A note is judged Just when the rule
    /// allows its judgement type and the Just judgement is enabled in its frame ([`JustRule`]), else Perfect; the
    /// random seed is 0. `judgement_types[i]` is the note judgement type of `chart.notes[i]`.
    pub fn theoretical_best_gekisou(
        chart: &Chart,
        judgement_types: &[i32],
        rule: &JustRule,
    ) -> Result<JudgementStream, Error> {
        Self::theoretical_best_gekisou_at_fps(chart, judgement_types, rule, THEORETICAL_FPS)
    }

    /// Theoretical best play with Gekisou on at a declared frame rate (`30 | 60 | 90 | 120` Hz).
    pub fn theoretical_best_gekisou_at_fps(
        chart: &Chart,
        judgement_types: &[i32],
        rule: &JustRule,
        fps: i64,
    ) -> Result<JudgementStream, Error> {
        check_fps(fps)?;
        check_types(chart, judgement_types)?;
        let mut judged: Vec<_> =
            chart.notes.iter().zip(judgement_types).filter(|(n, _)| is_judgement_note(n.note_type)).collect();
        judged.sort_by_key(|(n, _)| (n.time_ms, n.id));
        let last = chart_end_ms(chart).max(rule.last_fever_end()).max(0);
        let frames = theoretical_frames_at_fps(last as i64 + THEORETICAL_TAIL_MS as i64, fps);
        let windows = rule.windows(&frames);
        let rows = judged
            .iter()
            .map(|&(n, &jt)| {
                let f = frames.partition_point(|&t| t < n.time_ms);
                let j =
                    if rule.allows(jt) && in_windows(&windows, f) { SIMULATE_JUST } else { SIMULATE_PERFECT as i32 };
                [f as i32, n.id, j, n.time_ms]
            })
            .collect();
        let delta_times = delta_times_for_fps(frames.len(), fps);
        Ok(JudgementStream { frames, judged: rows, base_seed: 0, assist: false, delta_times })
    }

    /// The play of a stated accuracy at 60 fps, built from the theoretical best play.
    pub fn with_accuracy(
        chart: &Chart,
        judgement_types: &[i32],
        rule: Option<&JustRule>,
        accuracy: Accuracy,
    ) -> Result<(JudgementStream, AccuracyCounts), Error> {
        Self::with_accuracy_at_fps(chart, judgement_types, rule, accuracy, THEORETICAL_FPS)
    }

    /// The play of a stated accuracy at `fps` (`30 | 60 | 90 | 120` Hz).
    /// When Good/Bad/Miss are zero, selects Great notes via `choose_evenly(total, great)` identically to the original
    /// Great/Just builder. When any of Good/Bad/Miss are positive, spreads the combined non-Perfect share evenly across
    /// the chart and partitions those positions evenly across Miss, Bad, Good and Great.
    pub fn with_accuracy_at_fps(
        chart: &Chart,
        judgement_types: &[i32],
        rule: Option<&JustRule>,
        accuracy: Accuracy,
        fps: i64,
    ) -> Result<(JudgementStream, AccuracyCounts), Error> {
        check_fps(fps)?;
        let Accuracy { great_fraction, good_fraction, bad_fraction, miss_fraction, just_fraction } = accuracy;
        for (name, value) in [
            ("greatFraction", great_fraction),
            ("goodFraction", good_fraction),
            ("badFraction", bad_fraction),
            ("missFraction", miss_fraction),
            ("justFraction", just_fraction),
        ] {
            if !(0.0..=1.0).contains(&value) {
                return Err(Error::Input(format!("accuracy {name} {value} is not in [0, 1]")));
            }
        }
        if great_fraction + good_fraction + bad_fraction + miss_fraction > 1.0 + 1e-9 {
            return Err(Error::Input(
                "accuracy greatFraction + goodFraction + badFraction + missFraction must not exceed 1".into(),
            ));
        }
        let mut stream = match rule {
            Some(rule) => Self::theoretical_best_gekisou_at_fps(chart, judgement_types, rule, fps)?,
            None if just_fraction != 0.0 => {
                return Err(Error::Input("accuracy justFraction must be 0 with Gekisou off".into()));
            }
            None => {
                check_types(chart, judgement_types)?;
                Self::theoretical_best_at_fps(chart, fps)?
            }
        };
        let total = stream.judged.len();
        let mut great = rounded_share(total, great_fraction);
        let mut good = rounded_share(total, good_fraction);
        let mut bad = rounded_share(total, bad_fraction);
        let mut miss = rounded_share(total, miss_fraction);
        let mut excess = (great + good + bad + miss).saturating_sub(total);
        for bucket in [&mut miss, &mut bad, &mut good, &mut great] {
            let cut = excess.min(*bucket);
            *bucket -= cut;
            excess -= cut;
        }
        let mut grade = vec![SIMULATE_PERFECT as i32; total];
        if good == 0 && bad == 0 && miss == 0 {
            choose_evenly(total, great, |i| grade[i] = SIMULATE_GREAT);
        } else {
            let non_perfect = great + good + bad + miss;
            let mut slots = Vec::with_capacity(non_perfect);
            choose_evenly(total, non_perfect, |i| slots.push(i));
            let assign = |pool: &mut Vec<usize>, count: usize, code: i32, out: &mut [i32]| {
                if count == 0 {
                    return;
                }
                let mut picked = vec![false; pool.len()];
                choose_evenly(pool.len(), count, |k| picked[k] = true);
                let mut next = Vec::with_capacity(pool.len() - count);
                for (k, &idx) in pool.iter().enumerate() {
                    if picked[k] {
                        out[idx] = code;
                    } else {
                        next.push(idx);
                    }
                }
                *pool = next;
            };
            assign(&mut slots, miss, SIMULATE_MISS, &mut grade);
            assign(&mut slots, bad, SIMULATE_BAD, &mut grade);
            assign(&mut slots, good, SIMULATE_GOOD, &mut grade);
            for idx in slots {
                grade[idx] = SIMULATE_GREAT;
            }
        }
        let eligible: Vec<usize> = (0..total)
            .filter(|&i| grade[i] == SIMULATE_PERFECT as i32 && stream.judged[i][2] == SIMULATE_JUST)
            .collect();
        let just = rounded_share(eligible.len(), just_fraction);
        choose_evenly(eligible.len(), just, |k| grade[eligible[k]] = SIMULATE_JUST);
        for (row, g) in stream.judged.iter_mut().zip(grade) {
            row[2] = g;
        }
        let counts = AccuracyCounts {
            total,
            great,
            good,
            bad,
            miss,
            just_eligible: eligible.len(),
            just,
            perfect: total - great - good - bad - miss - just,
        };
        Ok((stream, counts))
    }

    /// The delta time in seconds of every frame: `deltaTimes`, or [`THEORETICAL_DT`] for every frame without it. An
    /// Input error when the lengths differ or a delta time is negative or not finite.
    pub fn delta_times(&self) -> Result<Vec<f32>, Error> {
        match &self.delta_times {
            None => Ok(vec![THEORETICAL_DT; self.frames.len()]),
            Some(d) => {
                if d.len() != self.frames.len() {
                    return Err(Error::Input(format!(
                        "judgement stream: {} delta times for {} frames",
                        d.len(),
                        self.frames.len()
                    )));
                }
                if d.iter().any(|x| !x.is_finite() || *x < 0.0) {
                    return Err(Error::Input("judgement stream: a delta time is negative or not finite".into()));
                }
                Ok(d.clone())
            }
        }
    }

    /// Checks every raw Just of the stream against a live with Gekisou: an Input error when a Just is given to a note
    /// whose judgement type has no Just timing row, or in a frame where the Just judgement is not enabled.
    /// `judgement_types[i]` is the note judgement type of `chart.notes[i]`.
    pub fn check_just(&self, chart: &Chart, judgement_types: &[i32], rule: &JustRule) -> Result<(), Error> {
        check_types(chart, judgement_types)?;
        let windows = rule.windows(&self.frames);
        for r in &self.judged {
            let [f, note_id, judgement, _] = *r;
            if judgement != SIMULATE_JUST {
                continue;
            }
            let frame = usize::try_from(f)
                .ok()
                .filter(|&i| i < self.frames.len())
                .ok_or_else(|| Error::Input(format!("judgement stream: frame {f} out of range")))?;
            let jt = chart
                .notes
                .iter()
                .position(|n| n.id == note_id)
                .map(|i| judgement_types[i])
                .ok_or_else(|| Error::Input(format!("judgement stream: unknown note {note_id}")))?;
            if !rule.allows(jt) {
                return Err(Error::Input(format!(
                    "judgement stream: Just for note {note_id}, whose judgement type {jt} has no Just judgement"
                )));
            }
            if !in_windows(&windows, frame) {
                return Err(Error::Input(format!(
                    "judgement stream: Just for note {note_id} in frame {f}, where the Just judgement is not enabled"
                )));
            }
        }
        Ok(())
    }

    /// Checks the stream (frame indexes in range, non-decreasing frame times, judgements 1..=6) and builds the play
    /// the simulation reads.
    pub fn to_live_play(&self) -> Result<LivePlay, Error> {
        if self.frames.windows(2).any(|w| w[1] < w[0]) {
            return Err(Error::Input("judgement stream: frame times decrease".into()));
        }
        let mut frames: Vec<PlayFrame> =
            self.frames.iter().map(|&t| PlayFrame { time_ms: t, judged: Vec::new() }).collect();
        for r in &self.judged {
            let [f, note_id, judgement, judgement_time_ms] = *r;
            let frame = usize::try_from(f)
                .ok()
                .and_then(|i| frames.get_mut(i))
                .ok_or_else(|| Error::Input(format!("judgement stream: frame {f} out of range")))?;
            if !(1..=6).contains(&judgement) {
                return Err(Error::Input(format!("judgement stream: judgement {judgement} outside 1..=6")));
            }
            frame.judged.push(JudgedNote { note_id, judgement, judgement_time_ms });
        }
        Ok(LivePlay { frames, base_seed: self.base_seed })
    }
}

fn check_types(chart: &Chart, judgement_types: &[i32]) -> Result<(), Error> {
    if judgement_types.len() != chart.notes.len() {
        return Err(Error::Input(format!(
            "{} note judgement types for {} chart notes",
            judgement_types.len(),
            chart.notes.len()
        )));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
struct PreNote {
    key: (i32, i32, i32),
    time_ms: i32,
    score_type: i32,
    note_pct: f32,
    judge_pct: f32,
    /// `min(table, 1) + 1` at the note's combo.
    combo_base: f32,
    life: f32,
}

/// A chart, a play and the score settings, prepared for evaluating many decks.
#[derive(Clone, Debug)]
pub struct LiveModel {
    pub music_score_level: i32,
    pub converted_note_count: i32,
    pub max_frame: i32,
    pub music_length_ms: i32,
    pub assist_factor: f32,
    pub events: Vec<(i32, i32)>,
    pub life_at_event: Vec<i32>,
    settings: LiveScoreSettings,
    combo: ComboTable,
    notes: Vec<PreNote>,
    difficulty: f32,
}

impl LiveModel {
    pub fn new(master: &Master, music_score_level: i32, chart: &Chart, play: &Play) -> Result<LiveModel, Error> {
        let settings = LiveScoreSettings::from_master(master)?;
        let combo = ComboTable::from_master(master)?;
        let assist_factor = if play.assist {
            let v = master
                .live_settings
                .iter()
                .find(|r| r.key == "assist_score_percent")
                .ok_or_else(|| Error::Master("MasterLiveSettings assist_score_percent missing".into()))?;
            let p: f32 =
                v.value.trim().parse().map_err(|_| Error::Master("assist_score_percent is not a number".into()))?;
            p / 100f32
        } else {
            1.0
        };
        // The live's music length is the last timing note + 1000 ms, as on the skip path.
        let music_length_ms = chart.last_timing_note_ms.wrapping_add(1000);
        let max_frame = get_frame(music_length_ms).wrapping_add(50);
        let frame = |t: i32| get_frame(t).min(max_frame.wrapping_sub(1));
        let mut notes = Vec::with_capacity(play.notes.len());
        for n in &play.notes {
            let note_pct = *settings
                .note_factor_percent
                .get(&n.note_type)
                .ok_or_else(|| Error::Game(format!("note type {} has no score percent", n.note_type)))?;
            let judge_pct = *settings
                .judgement_score_factor_percent
                .get(&n.score_type)
                .ok_or_else(|| Error::Game(format!("score type {} has no score percent", n.score_type)))?;
            let cum = combo.get_cumulative_factor(COMBO, n.combo)?;
            notes.push(PreNote {
                key: (frame(n.time_ms), n.time_ms, n.note_id),
                time_ms: n.time_ms,
                score_type: n.score_type,
                note_pct: note_pct as f32 / 100f32,
                judge_pct: judge_pct as f32 / 100f32,
                combo_base: min_ignoring_nan(cum, 1f32) + 1f32,
                life: if n.life > 0 { 1f32 } else { settings.life_onus_factor },
            });
        }
        notes.sort_by_key(|n| n.key);
        let events = chart.skill_events.iter().map(|e| (e.index, e.time_ms)).collect();
        Ok(LiveModel {
            music_score_level,
            converted_note_count: chart.converted_note_count,
            max_frame,
            music_length_ms,
            assist_factor,
            events,
            life_at_event: play.life_at_event.clone(),
            difficulty: crate::live::score::get_music_score_level_factor(music_score_level),
            settings,
            combo,
            notes,
        })
    }

    /// Factor commands of the live skills for `performers[k]` = `(live skill id, level)` of performance position k.
    pub fn commands(&self, master: &Master, performers: &[(i64, i64)]) -> Result<Vec<FactorCommand>, Error> {
        live_skill_commands(master, &self.events, performers, &self.life_at_event, self.music_length_ms, None)
    }

    /// The score for a deck power and a command list.
    pub fn score(&self, total_power: i32, commands: &[FactorCommand]) -> i32 {
        let frame = |t: i32| get_frame(t).min(self.max_frame.wrapping_sub(1));
        let mut cmds: Vec<((i32, i32, i32), &FactorCommand)> =
            commands.iter().map(|c| ((frame(c.time_ms), c.time_ms, c.owner_id), c)).collect();
        cmds.sort_by_key(|x| x.0);
        let mut state = crate::live::score::ScoreFactorState::new(total_power);
        let adj = self.settings.score_adjustment_factor;
        let cnc = self.converted_note_count as f32;
        let mut ci = 0;
        let mut total = 0i32;
        for n in &self.notes {
            // a factor goes first unless the note's (frame, time) is earlier
            while ci < cmds.len() && (cmds[ci].0.0, cmds[ci].0.1) <= (n.key.0, n.key.1) {
                apply_factor(&mut state, cmds[ci].1);
                ci += 1;
            }
            let score_up = state.note_score_up + state.judgement_factor(n.score_type);
            let combo_factor = 1f32 * (state.combo_score_up + n.combo_base);
            let luck = get_luck_factor_percent(state.added_luck_bonus);
            let t = (adj * state.band_total_power as f32) * self.difficulty;
            let a = n.note_pct * t;
            let b = n.judge_pct * a;
            let c = (b * combo_factor) * score_up;
            let d = (luck as f32 / 100f32) * c;
            let x = d / cnc;
            let fl = x.floor();
            let y = if fl == f32::INFINITY { -2147483648f32 } else { trunc_to_i32(fl) as f32 };
            let z = self.assist_factor * (n.life * (y * 1f32));
            total = total.wrapping_add(floor_to_i32(z));
            let _ = n.time_ms;
        }
        total
    }

    /// The same score through the general calculator (a paired implementation for tests).
    pub fn score_reference(&self, total_power: i32, play: &Play, commands: &[FactorCommand]) -> Result<i32, Error> {
        let mut calc = LiveScoreCalculator::new(
            total_power,
            self.music_score_level,
            self.converted_note_count,
            &self.settings,
            1.0,
            self.assist_factor,
            Some(self.combo.clone()),
        );
        crate::live::skill::score_with_factors(&mut calc, &play.notes, commands, self.max_frame)
    }

    /// Checks the numeric domain used by the per-order search's monotone-power
    /// reduction and relative-error envelope. The positive `score_up` interval
    /// must enclose every note's rounded score-up state, independently of power.
    /// Evaluation itself retains the unrestricted conversion and wrapping rules.
    #[doc(hidden)]
    pub fn prove_search_domain(
        &self,
        power_upper: i64,
        score_up: [f32; 2],
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<bool, Error> {
        let [factor_low, factor_high] = score_up;
        let domain = || Error::Domain("per-order live score is outside the proven numeric domain".into());
        let power = i32::try_from(power_upper).ok().filter(|&p| p >= 0).ok_or_else(domain)?;
        let nonnegative = |x: f32| x.is_finite() && x >= 0.0;
        let positive = |x: f32| x.is_finite() && x > 0.0;
        if self.notes.len() > (1 << 20)
            || !positive(self.settings.score_adjustment_factor)
            || !positive(self.difficulty)
            || self.converted_note_count <= 0
            || !nonnegative(self.assist_factor)
            || !positive(factor_low)
            || !positive(factor_high)
            || factor_low > factor_high
        {
            return Err(domain());
        }
        // A relative rounding bound requires normal nonzero intermediates.
        // Checking the positive chain at power 1 and its upper endpoint covers
        // every integer power in between. Zero operands stay exactly zero.
        let mul = |a: f32, b: f32| -> Result<f32, Error> {
            let x = a * b;
            if !nonnegative(x) || (a > 0.0 && b > 0.0 && !x.is_normal()) {
                return Err(domain());
            }
            Ok(x)
        };
        let cnc = self.converted_note_count as f32;
        let mut sum = 0i64;
        for n in &self.notes {
            if cancelled() {
                return Ok(false);
            }
            if ![n.note_pct, n.judge_pct, n.combo_base, n.life].into_iter().all(nonnegative) {
                return Err(domain());
            }
            let chain = |p: i32, factor: f32| -> Result<f32, Error> {
                let t = mul(mul(self.settings.score_adjustment_factor, p as f32)?, self.difficulty)?;
                let a = mul(n.note_pct, t)?;
                let b = mul(n.judge_pct, a)?;
                let c = mul(mul(b, n.combo_base)?, factor)?;
                let x = c / cnc;
                if !nonnegative(x) || (c > 0.0 && !x.is_normal()) {
                    return Err(domain());
                }
                Ok(x)
            };
            chain(1, factor_low)?;
            let x = chain(power, factor_high)?;
            // A nonzero rounded integer before the life/assist factors is at
            // least 1. Check that endpoint too, rather than letting a floor to
            // zero conceal underflow in those final multiplications.
            mul(self.assist_factor, mul(n.life, 1.0)?)?;
            let y = trunc_to_i32(x.floor()) as f32;
            let z = mul(self.assist_factor, mul(n.life, y)?)?;
            let cap = floor_to_i32(z);
            sum = sum.checked_add(i64::from(cap)).ok_or_else(domain)?;
            if cap < 0 || sum > i64::from(i32::MAX) {
                return Err(domain());
            }
        }
        Ok(true)
    }

    /// Per-note upper bound data: for each note (processing order) its time, judgement and the real-valued score
    /// per unit of power and per unit of score-up factor.
    #[doc(hidden)]
    pub fn note_coefficients(&self) -> Vec<(i32, i32, f64)> {
        let adj = self.settings.score_adjustment_factor as f64;
        let cnc = self.converted_note_count as f32 as f64;
        self.notes
            .iter()
            .map(|n| {
                let k = [
                    self.assist_factor as f64,
                    n.life as f64,
                    n.judge_pct as f64,
                    n.note_pct as f64,
                    adj,
                    self.difficulty as f64,
                    n.combo_base as f64,
                ]
                .into_iter()
                .fold(1.0, |a, b| if a == 0.0 || b == 0.0 { 0.0 } else { (a * b).next_up() });
                let k = if k == 0.0 { 0.0 } else { (k / cnc).next_up() };
                (n.time_ms, n.score_type, k)
            })
            .collect()
    }
}
