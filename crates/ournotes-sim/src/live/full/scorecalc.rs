//! Incremental live score: commands filed in 40 ms frames, frames executed as the music time advances, and frames
//! undone and executed again when a command lands in a frame that was already executed.
//!
//! Undoing a frame subtracts its note scores and, per factor field, the float sum of the factor changes the frame
//! applied (one subtraction per field), so the float state after an undo can differ in the last bits from the state
//! before the frame ran; the score follows that state exactly.
//!
//! A fixed score (the Gekisou rank bonus) is filed at the next calculation under the frame of its time and added to
//! the score at once; when that frame is undone and executed again, it is also counted as rank bonus score.

use super::combo::ComboCounter;
use super::luck_score_bounds::{BoundsEvent, BoundsTrace, ProbeRow};
use super::score_program::{Kernel, Recorder, ScoreProgram, ValueId};
use crate::error::Error;
use crate::live::score::{GekisouComboInfo, LiveScoreCalculator, ScoreFactorState, get_frame};
use crate::live::skill::{FactorCommand, apply_factor};

/// Frames kept after the music length.
const EXTRA_FRAMES: i32 = 50;

/// The factor changes one frame applied.
#[derive(Clone, Copy, Debug, Default)]
struct FrameDiff {
    band_total_power: i32,
    combo: f32,
    note: f32,
    just: f32,
    perfect: f32,
    great: f32,
    good: f32,
    luck: i32,
}

fn mill(m: i32) -> f32 {
    if m != 0 { m as f32 / 100000f32 } else { 0f32 }
}

impl FrameDiff {
    fn is_cache_zero(&self) -> bool {
        // Exhaustive destructuring forces new fields to be reviewed before empty frame storage can
        // be compacted in a cache-key snapshot. In particular, negative zero is not positive zero.
        let Self { band_total_power, combo, note, just, perfect, great, good, luck } = *self;
        band_total_power == 0
            && luck == 0
            && [combo, note, just, perfect, great, good].into_iter().all(|value| value.to_bits() == 0)
    }

    fn add(&mut self, cmd: &FactorCommand) {
        self.band_total_power = self.band_total_power.wrapping_add(cmd.band_total_power);
        self.luck = self.luck.wrapping_add(cmd.luck);
        let (fc, fn_, fj) = (mill(cmd.combo_mill), mill(cmd.note_mill), mill(cmd.judge_mill));
        if fc != 0.0 {
            self.combo += fc;
        }
        if fn_ != 0.0 {
            self.note += fn_;
        }
        match cmd.judgement {
            6 => self.just += fj,
            5 => self.perfect += fj,
            4 => self.great += fj,
            3 => self.good += fj,
            _ => {}
        }
    }

    fn undo(&mut self, s: &mut ScoreFactorState) {
        s.band_total_power = s.band_total_power.wrapping_sub(self.band_total_power);
        s.just -= self.just;
        s.perfect -= self.perfect;
        s.combo_score_up -= self.combo;
        s.note_score_up -= self.note;
        s.added_luck_bonus = s.added_luck_bonus.wrapping_sub(self.luck);
        s.great -= self.great;
        s.good -= self.good;
        *self = FrameDiff::default();
    }
}

/// Diagnostics only: `(time, note id, last executed score, [Gekisou combo, combo, score-up factor])`.
#[cfg(feature = "search-diagnostics")]
pub type FiledNote = (i32, i32, i32, [f32; 3]);

/// A note score command: chart time, the life frozen at the judgement, note id, note type and score type.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NoteCommand {
    pub time_ms: i32,
    pub life: i32,
    pub note_id: i32,
    pub note_type: i32,
    pub score_type: i32,
    added: i32,
    /// Diagnostics only: the last execution's Gekisou combo factor, combo factor and score-up factor.
    #[cfg(feature = "search-diagnostics")]
    factors: [f32; 3],
    /// Tests only: the factor state of the last execution [combo, note, Just, Perfect, Great, Good].
    #[cfg(test)]
    state: [f32; 6],
}

impl NoteCommand {
    pub(crate) fn new(time_ms: i32, life: i32, note_id: i32, note_type: i32, score_type: i32) -> NoteCommand {
        NoteCommand {
            time_ms,
            life,
            note_id,
            note_type,
            score_type,
            added: 0,
            #[cfg(feature = "search-diagnostics")]
            factors: [0.0; 3],
            #[cfg(test)]
            state: [0.0; 6],
        }
    }
}

const SCORE_PAGE_SHIFT: usize = 6;
const SCORE_PAGE_SIZE: usize = 1 << SCORE_PAGE_SHIFT;
const SCORE_PAGE_MASK: usize = SCORE_PAGE_SIZE - 1;

#[derive(Clone, Debug)]
struct ScorePage {
    notes: Box<[Vec<NoteCommand>; SCORE_PAGE_SIZE]>,
    factors: Box<[Vec<FactorCommand>; SCORE_PAGE_SIZE]>,
    diffs: [FrameDiff; SCORE_PAGE_SIZE],
}

impl Default for ScorePage {
    fn default() -> Self {
        Self {
            notes: Box::new(std::array::from_fn(|_| Vec::new())),
            factors: Box::new(std::array::from_fn(|_| Vec::new())),
            diffs: [FrameDiff::default(); SCORE_PAGE_SIZE],
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct IncrementalCalculator {
    pub(super) minimum_score_up: Option<f32>,
    pub(super) bounds_trace: Option<BoundsTrace>,
    program: Option<Recorder>,
    pub calc: LiveScoreCalculator,
    max_frame: i32,
    frame_count: usize,
    pages: Vec<Option<std::sync::Arc<ScorePage>>>,
    prev: i32,
    /// Highest score frame index that has ever received a note, factor, or filed fixed score.
    /// Never decreases on rewind, so quiet-advance fast paths only skip frames strictly above it.
    max_filed_frame: i32,
    /// Tests only: number of `execute` calls per score frame (never compiled into normal builds).
    #[cfg(test)]
    pub(crate) exec_counts: Vec<u32>,
    added: i32,
    pub score: i32,
    /// Filed fixed scores `(frame, score)`.
    fixed: Vec<(i32, i32)>,
    pending_fixed: Option<(i32, i32)>,
    /// Fixed scores counted again by frames executed after an undo.
    pub rank_bonus: i32,
    order_f: Vec<usize>,
    order_n: Vec<usize>,
    /// Search cutoff: frames below `settled_frame` were declared final by [`IncrementalCalculator::settle`]; their note
    /// and fixed scores sum to `settled_total`, of which `settled_fixed` are fixed scores.
    settled_frame: usize,
    settled_total: i64,
    settled_fixed: i64,
    /// Diagnostics only: undos of a frame already declared settled (a broken settledness argument).
    #[cfg(feature = "search-diagnostics")]
    pub settled_violations: u64,
}

impl IncrementalCalculator {
    /// Compact only untouched frame storage in a private identity snapshot. Original lengths are
    /// part of that identity; all other calculator fields still use their complete representation.
    /// Never call this on a model that will execute.
    pub(super) fn compact_cache_snapshot(&mut self) -> Option<[usize; 3]> {
        if self.program.is_some()
            || self.bounds_trace.is_some()
            || self.pages.iter().flatten().any(|page| {
                page.notes.iter().any(|frame| !frame.is_empty())
                    || page.factors.iter().any(|frame| !frame.is_empty())
                    || page.diffs.iter().any(|diff| !diff.is_cache_zero())
            })
        {
            return None;
        }
        let lengths = [self.frame_count; 3];
        self.pages.clear();
        self.frame_count = 0;
        Some(lengths)
    }

    pub(crate) fn new(calc: LiveScoreCalculator, music_length_ms: i32) -> IncrementalCalculator {
        let max_frame = get_frame(music_length_ms) + EXTRA_FRAMES;
        let n = max_frame as usize;
        IncrementalCalculator {
            minimum_score_up: None,
            bounds_trace: None,
            program: None,
            calc,
            max_frame,
            frame_count: n,
            pages: vec![None; n.div_ceil(SCORE_PAGE_SIZE)],
            prev: -1,
            max_filed_frame: -1,
            #[cfg(test)]
            exec_counts: vec![0; n],
            added: -1,
            score: 0,
            fixed: Vec::new(),
            pending_fixed: None,
            rank_bonus: 0,
            order_f: Vec::new(),
            order_n: Vec::new(),
            settled_frame: 0,
            settled_total: 0,
            settled_fixed: 0,
            #[cfg(feature = "search-diagnostics")]
            settled_violations: 0,
        }
    }

    #[inline]
    fn page_mut(&mut self, frame: usize) -> &mut ScorePage {
        let slot = &mut self.pages[frame >> SCORE_PAGE_SHIFT];
        std::sync::Arc::make_mut(slot.get_or_insert_with(|| std::sync::Arc::new(ScorePage::default())))
    }

    #[inline]
    fn notes_at(&self, frame: usize) -> &[NoteCommand] {
        match self.pages[frame >> SCORE_PAGE_SHIFT].as_deref() {
            Some(page) => &page.notes[frame & SCORE_PAGE_MASK],
            None => &[],
        }
    }

    /// Search cutoff: declares the frames below `frame` final, as far as they were executed, and returns the score they
    /// hold `(note and fixed scores, fixed scores)`. The caller guarantees that no later command lands in or rewinds
    /// to such a frame; frames only ever join the settled prefix.
    pub(crate) fn settle(&mut self, frame: usize) -> (i64, i64) {
        let executed = if self.prev < 0 { 0 } else { self.prev as usize + 1 };
        // Later commands clamp to the last addressable frame, so that frame remains open.
        let mut to = frame.min(executed).min(self.frame_count.saturating_sub(1));
        // A pending fixed score files at its frame with the next calculation.
        if let Some((t, _)) = self.pending_fixed {
            to = to.min(get_frame(t).max(0) as usize);
        }
        while self.settled_frame < to {
            let f = self.settled_frame;
            let notes: i64 = self.notes_at(f).iter().map(|n| i64::from(n.added)).sum();
            let fixed = self.fixed_at(f as i32).map_or(0, i64::from);
            self.settled_total += notes + fixed;
            self.settled_fixed += fixed;
            self.settled_frame += 1;
        }
        (self.settled_total, self.settled_fixed)
    }

    /// The first frame not yet declared settled.
    pub(crate) fn settled_frame(&self) -> usize {
        self.settled_frame
    }

    fn file(&mut self, t: i32) -> usize {
        let mut f = get_frame(t);
        if self.max_frame <= f {
            f = self.max_frame - 1;
        }
        self.added = if self.added < 0 { f } else { self.added.min(f) };
        self.max_filed_frame = self.max_filed_frame.max(f);
        f as usize
    }

    pub(crate) fn add_note(&mut self, cmd: NoteCommand) {
        let f = self.file(cmd.time_ms);
        let len = {
            let page = self.page_mut(f);
            let list = &mut page.notes[f & SCORE_PAGE_MASK];
            let len = list.len();
            list.push(cmd);
            len
        };
        if let Some(trace) = &mut self.bounds_trace {
            trace.events.push(BoundsEvent::Note { frame: f, index: len, note: cmd });
            trace.combo.filed(f);
            trace.note_added = true;
        }
        if let Some(program) = &mut self.program {
            program.add_note(f);
        }
    }

    pub(crate) fn add_factor(&mut self, cmd: FactorCommand) {
        let f = self.file(cmd.time_ms);
        if let Some(trace) = &mut self.bounds_trace {
            trace.events.push(BoundsEvent::Factor { frame: f, command: cmd });
        }
        self.page_mut(f).factors[f & SCORE_PAGE_MASK].push(cmd);
    }

    pub(super) fn begin_bounds(&mut self, probes: Vec<ProbeRow>, has_luck: bool) {
        self.bounds_trace = Some(BoundsTrace {
            events: Vec::new(),
            queries: 0,
            frames: self.frame_count,
            probes,
            combo: Default::default(),
            has_luck,
            det_fast: false,
            force_query: false,
            note_added: false,
        });
    }

    pub(super) fn begin_bounds_det(&mut self) {
        self.bounds_trace = Some(BoundsTrace {
            events: Vec::new(),
            queries: 0,
            frames: self.frame_count,
            probes: Vec::new(),
            combo: Default::default(),
            has_luck: false,
            det_fast: true,
            force_query: false,
            note_added: false,
        });
    }

    #[inline]
    pub(super) fn force_det_query(&mut self) {
        if let Some(trace) = &mut self.bounds_trace
            && trace.det_fast
        {
            trace.force_query = true;
        }
    }

    /// A possible Rush filing at `time_ms`: at a play frame's `start`, or by the play frame's lotteries.
    pub(super) fn bounds_potential_rush(&mut self, time_ms: i32, start: bool) {
        if self.bounds_trace.as_ref().is_none_or(|trace| !trace.has_luck) {
            return;
        }
        let frame = get_frame(time_ms).min(self.max_frame - 1) as usize;
        if let Some(trace) = &mut self.bounds_trace {
            trace.events.push(BoundsEvent::Potential { frame, start });
        }
    }

    pub(super) fn bounds_potential_skills(&mut self, time_ms: i32, boundary_ms: i32) {
        if self.bounds_trace.is_none() {
            return;
        }
        let frame = get_frame(time_ms).min(self.max_frame - 1) as usize;
        if let Some(trace) = &mut self.bounds_trace
            && !trace.probes.is_empty()
        {
            trace.events.push(BoundsEvent::Probe { frame, time_ms, boundary_ms });
        }
    }

    pub(super) fn bounds_last_query(&self) -> Option<usize> {
        self.bounds_trace.as_ref().and_then(|trace| trace.queries.checked_sub(1))
    }

    pub(super) fn bounds_probability_ready(&mut self, time_ms: i32) {
        if let Some(trace) = &mut self.bounds_trace {
            trace.events.push(BoundsEvent::ProbabilityReady(time_ms));
        }
    }

    pub(super) fn bounds_rank(
        &mut self,
        range: usize,
        time_ms: i32,
        percent: i64,
        start: Option<usize>,
        end: Option<usize>,
    ) {
        if let Some(trace) = &mut self.bounds_trace {
            trace.events.push(BoundsEvent::Rank { range, time_ms, percent, start, end });
        }
    }

    /// Sets the fixed score filed by the next calculation (only the last one set counts).
    pub(crate) fn add_fixed(&mut self, time_ms: i32, score: i32) {
        self.pending_fixed = Some((time_ms, score));
        if let Some(program) = &mut self.program {
            program.pending_literal(score);
        }
    }

    pub(crate) fn begin_program(&mut self) -> Result<(), Error> {
        if self.program.is_some()
            || self.prev != -1
            || self.added != -1
            || self.pending_fixed.is_some()
            || !self.fixed.is_empty()
            || self
                .pages
                .iter()
                .flatten()
                .any(|p| p.notes.iter().any(|v| !v.is_empty()) || p.factors.iter().any(|v| !v.is_empty()))
        {
            return Err(Error::Input("score program requires a fresh score calculator".into()));
        }
        self.program = Some(Recorder::new(self.calc.state.band_total_power, self.frame_count));
        Ok(())
    }

    pub(crate) fn finish_program(&mut self) -> Result<ScoreProgram, Error> {
        self.program.take().ok_or_else(|| Error::Input("score program was not started".into()))?.finish(self.score)
    }

    pub(crate) fn export_program(&self) -> Result<Option<std::sync::Arc<ScoreProgram>>, Error> {
        self.program.as_ref().map(|program| program.export(self.score)).transpose()
    }

    pub(crate) fn program_snapshot(&self) -> Option<ValueId> {
        self.program.as_ref().map(Recorder::snapshot)
    }

    pub(crate) fn record_rank_bonus(
        &mut self,
        start: Option<ValueId>,
        end: Option<ValueId>,
        pct: i64,
    ) -> Result<(), Error> {
        if let Some(program) = &mut self.program {
            program.pending_rank(start, end, pct)?;
        }
        Ok(())
    }

    /// Diagnostics only: every filed note's last executed score and factors, and the filed fixed scores.
    #[cfg(feature = "search-diagnostics")]
    pub(crate) fn filed_scores(&self) -> (Vec<FiledNote>, Vec<(i32, i32)>) {
        let notes = (0..self.frame_count)
            .flat_map(|f| self.notes_at(f).iter())
            .map(|n| (n.time_ms, n.note_id, n.added, n.factors))
            .collect();
        (notes, self.fixed.clone())
    }

    /// Tests only: the number of score frames, and every note of the executed frames with its last execution's
    /// factor state.
    #[cfg(test)]
    pub(crate) fn executed_states(&self) -> (usize, Vec<(i32, [f32; 6])>) {
        let executed = ((self.prev + 1).max(0) as usize).min(self.frame_count);
        let notes = (0..executed).flat_map(|f| self.notes_at(f).iter()).map(|n| (n.note_id, n.state)).collect();
        (self.frame_count, notes)
    }

    fn fixed_at(&self, f: i32) -> Option<i32> {
        self.fixed.iter().find(|x| x.0 == f).map(|x| x.1)
    }

    #[inline]
    fn clamp_frame(&self, t: i32) -> i32 {
        let g = get_frame(t);
        if g < 0 {
            0
        } else if self.max_frame <= g {
            self.max_frame - 1
        } else {
            g
        }
    }

    /// Whether advancing to `t` moves forward (never rewinds below `self.prev`).
    #[inline]
    pub(super) fn is_forward_from(&self, t: i32) -> bool {
        self.clamp_frame(t) >= self.prev
    }

    /// Whether the calculator has no pending work that a per-frame `calculate` would observe or file: clean cursor
    /// state, no pending fixed score and no bounds trace. A score program records only executed notes, factors and
    /// fixed scores, so a quiet frame advances the cursor without changing the program.
    pub(super) fn quiet_for_skip(&self) -> bool {
        self.added < 0 && self.pending_fixed.is_none() && self.bounds_trace.is_none()
    }

    /// Whether a quiet frame may be folded while the lightweight deterministic bounds recorder is active: clean
    /// cursor at or past every filed command, no pending fixed score, no program, and a `det_fast` recorder without
    /// probes or luck.
    pub(super) fn quiet_recording_skip(&self) -> bool {
        self.added < 0
            && self.pending_fixed.is_none()
            && self.prev >= self.max_filed_frame
            && self.program.is_none()
            && self.bounds_trace.as_ref().is_some_and(|trace| {
                trace.det_fast && trace.probes.is_empty() && !trace.has_luck
            })
    }

    /// Folds one quiet frame of a `det_fast` recording: emits the two `Query` events the two per-frame `calculate`
    /// calls would emit and advances the cursor to the frame of `t`. The frame has no notes, factors, pending fixed
    /// score or bounds trace combo changes, so both calls are pure cursor advances plus a `Query` push.
    pub(super) fn skip_quiet_recording(&mut self, t: i32) {
        let to = self.clamp_frame(t);
        debug_assert!(
            self.added < 0 && self.pending_fixed.is_none() && self.prev >= self.max_filed_frame && to >= self.prev
        );
        if let Some(trace) = &mut self.bounds_trace {
            trace.events.push(BoundsEvent::Query { time_ms: t, to });
            trace.queries += 1;
            trace.events.push(BoundsEvent::Query { time_ms: t, to });
            trace.queries += 1;
            let _ = std::mem::take(&mut trace.force_query);
            let _ = std::mem::take(&mut trace.note_added);
        }
        self.prev = to;
        self.added = -1;
    }

    /// Whether advancing the cursor to `t` cannot skip any execution or undo: clean cursor at or past every filed
    /// command (`max_filed_frame`), forward target frame, no pending fixed score, no bounds trace and no filed fixed
    /// score in any frame. A score program records only executed notes, factors and fixed scores, and frames above
    /// `max_filed_frame` contain none of them, so an active program does not block the advance.
    pub(super) fn can_advance_quiet_to(&self, t: i32) -> bool {
        self.added < 0
            && self.pending_fixed.is_none()
            && self.bounds_trace.is_none()
            && self.fixed.is_empty()
            && self.prev >= self.max_filed_frame
            && self.clamp_frame(t) >= self.prev
    }

    /// Advances the clean cursor to the clamped frame of `t` (see [`Self::can_advance_quiet_to`]).
    pub(super) fn advance_quiet(&mut self, t: i32) {
        debug_assert!(self.can_advance_quiet_to(t));
        self.prev = self.clamp_frame(t);
        self.added = -1;
    }

    /// Whether calling [`Self::calculate`] at `t` would be a complete no-op (no dirty frames, no pending fixed score,
    /// no bounds trace, and same clamped frame index).
    #[inline]
    pub(crate) fn is_clean_at(&self, t: i32) -> bool {
        if self.added >= 0 || self.pending_fixed.is_some() || self.bounds_trace.is_some() {
            return false;
        }
        self.clamp_frame(t) == self.prev
    }

    /// Brings the score to the frame of `t`, undoing first down to the earliest frame that received a command.
    pub(crate) fn calculate(
        &mut self,
        t: i32,
        combo: &ComboCounter,
        gekisou: Option<&dyn GekisouComboInfo>,
    ) -> Result<i32, Error> {
        let g = get_frame(t);
        let mut to = if g < 0 { 0 } else { g };
        if self.max_frame <= g {
            to = self.max_frame - 1;
        }
        let u = if self.added < 0 { to } else { to.min(self.added - 1) };
        let start = if u < self.prev {
            for f in (u + 1..=self.prev).rev() {
                self.undo(f as usize);
            }
            u + 1
        } else {
            self.prev + 1
        };
        for f in start..=to {
            self.execute(f as usize, combo, gekisou)?;
        }
        if let Some((ft, fs)) = self.pending_fixed.take() {
            let ff = get_frame(ft);
            if self.fixed_at(ff).is_some() {
                return Err(Error::Game("two fixed scores in one frame".into()));
            }
            self.fixed.push((ff, fs));
            self.max_filed_frame = self.max_filed_frame.max(ff);
            self.score = self.score.wrapping_add(fs);
            if let Some(program) = &mut self.program {
                program.file_fixed(ff)?;
            }
        }
        self.prev = to;
        self.added = -1;
        if let Some(trace) = &mut self.bounds_trace {
            // Observe every currently addressable note, including notes this recorder did not reexecute.
            // The support evaluator uses these values on every possible native rewind path. Notes outside the
            // stale frames have unchanged combo inputs, so observing them again would emit nothing.
            let frames = ((to + 1).max(0) as usize).min(self.frame_count);
            let last = self.max_frame - 1;
            let stale = trace.combo.begin(frames, combo, gekisou, |t| get_frame(t).min(last).max(0) as usize);
            for frame in stale.iter().flat_map(|&(from, until)| from..until) {
                let notes = match self.pages[frame >> SCORE_PAGE_SHIFT].as_deref() {
                    Some(page) => &page.notes[frame & SCORE_PAGE_MASK],
                    None => continue,
                };
                for (index, note) in notes.iter().enumerate() {
                    let (ordinary, gk) = combo_inputs(&self.calc, combo, gekisou, note.time_ms)?;
                    if trace.combo.changed(frame, index, (ordinary.to_bits(), gk.to_bits())) {
                        trace.events.push(BoundsEvent::Combo { frame, index, ordinary, gekisou: gk });
                    }
                }
            }
            trace.combo.end(stale);
            #[cfg(test)]
            for frame in 0..frames {
                let notes = match self.pages[frame >> SCORE_PAGE_SHIFT].as_deref() {
                    Some(page) => &page.notes[frame & SCORE_PAGE_MASK],
                    None => continue,
                };
                for (index, note) in notes.iter().enumerate() {
                    let (ordinary, gk) = combo_inputs(&self.calc, combo, gekisou, note.time_ms)?;
                    assert_eq!(trace.combo.seen(frame, index), Some((ordinary.to_bits(), gk.to_bits())));
                }
            }
            let _ = std::mem::take(&mut trace.force_query);
            let _ = std::mem::take(&mut trace.note_added);
            // Emit every native calculate call as a Query (also in `det_fast`): `common` then depends only on
            // calculate call sites (never on member-specific `added` dirt), so `split.common` stays identical across
            // rotations and `trace.queries` keeps 1:1 `bounds_last_query()` ordinals. `lottery_free_block` replays
            // every non-merged Query and merges only clean non-rewinding runs with an identical `execute(f)` sequence.
            trace.events.push(BoundsEvent::Query { time_ms: t, to });
            trace.queries += 1;
        }
        Ok(self.score)
    }

    fn undo(&mut self, f: usize) {
        #[cfg(feature = "search-diagnostics")]
        if f < self.settled_frame {
            self.settled_violations += 1;
        }
        if let Some(program) = &mut self.program {
            program.undo(f);
        }
        let mut score = self.score;
        let fixed = self.fixed_at(f as i32);
        if self.pages[f >> SCORE_PAGE_SHIFT].is_some() {
            let page = std::sync::Arc::make_mut(self.pages[f >> SCORE_PAGE_SHIFT].as_mut().expect("present"));
            let off = f & SCORE_PAGE_MASK;
            for n in &page.notes[off] {
                score = score.wrapping_sub(n.added);
            }
            page.diffs[off].undo(&mut self.calc.state);
        }
        if let Some(v) = fixed {
            score = score.wrapping_sub(v);
        }
        self.score = score;
    }

    fn execute(&mut self, f: usize, combo: &ComboCounter, gekisou: Option<&dyn GekisouComboInfo>) -> Result<(), Error> {
        #[cfg(test)]
        {
            self.exec_counts[f] += 1;
        }
        let has_work = self.pages[f >> SCORE_PAGE_SHIFT].as_deref().is_some_and(|page| {
            let off = f & SCORE_PAGE_MASK;
            !page.factors[off].is_empty() || !page.notes[off].is_empty()
        });
        if has_work {
            let off = f & SCORE_PAGE_MASK;
            let page = std::sync::Arc::make_mut(self.pages[f >> SCORE_PAGE_SHIFT].as_mut().expect("present"));
            let (fl, nl, diff) = (&page.factors[off], &mut page.notes[off], &mut page.diffs[off]);
            let (mut a, mut b) = (0usize, 0usize);
            let use_order_f = fl.len() > 1;
            let use_order_n = nl.len() > 1;
            if use_order_f {
                self.order_f.clear();
                self.order_f.extend(0..fl.len());
                self.order_f.sort_by_key(|&i| (fl[i].time_ms, fl[i].owner_id));
            }
            if use_order_n {
                self.order_n.clear();
                self.order_n.extend(0..nl.len());
                self.order_n.sort_by_key(|&i| (nl[i].time_ms, nl[i].note_id));
            }
            while a < fl.len() || b < nl.len() {
                let fi = if use_order_f { self.order_f.get(a).copied() } else { (a < fl.len()).then_some(a) };
                let ni = if use_order_n { self.order_n.get(b).copied() } else { (b < nl.len()).then_some(b) };
                if let Some(fi) = fi
                    && ni.is_none_or(|ni| nl[ni].time_ms >= fl[fi].time_ms)
                {
                    let c = &fl[fi];
                    apply_factor(&mut self.calc.state, c);
                    diff.add(c);
                    a += 1;
                } else {
                    let ni = ni.expect("note index remaining");
                    let n = &mut nl[ni];
                    let c = combo.timing_combo(n.time_ms)?;
                    let (s, score_up) = if let Some(program) = &mut self.program {
                        let (s, score_up, note_pct, judge_pct, combo_factor, luck) =
                            self.calc.note_score_with_factors(c, n.life, n.time_ms, n.note_type, n.score_type, gekisou)?;
                        let kernel = Kernel::from_terms(
                            &self.calc,
                            n.life,
                            note_pct,
                            judge_pct,
                            combo_factor,
                            score_up,
                            luck,
                            program.origin_power(),
                        );
                        program.execute_note(f, ni, kernel);
                        (s, score_up)
                    } else {
                        self.calc.note_score_and_score_up(c, n.life, n.time_ms, n.note_type, n.score_type, gekisou)?
                    };
                    observe_score_up(&mut self.minimum_score_up, score_up);
                    #[cfg(feature = "search-diagnostics")]
                    {
                        let cum = match &self.calc.combo_table {
                            Some(table) => table.get_cumulative_factor(crate::live::score::COMBO, c)?,
                            None => 0.0,
                        };
                        n.factors = [
                            self.calc.gekisou_combo_bonus_factor(gekisou, n.time_ms)?,
                            self.calc.state.combo_score_up + (crate::num::min_ignoring_nan(cum, 1f32) + 1f32),
                            self.calc.state.note_score_up + self.calc.state.judgement_factor(n.score_type),
                        ];
                    }
                    #[cfg(test)]
                    {
                        let st = &self.calc.state;
                        n.state = [st.combo_score_up, st.note_score_up, st.just, st.perfect, st.great, st.good];
                    }
                    n.added = s;
                    self.score = self.score.wrapping_add(s);
                    b += 1;
                }
            }
        }
        if let Some(v) = self.fixed_at(f as i32) {
            if let Some(program) = &mut self.program {
                program.execute_fixed(f as i32);
            }
            self.score = self.score.wrapping_add(v);
            self.rank_bonus = self.rank_bonus.wrapping_add(v);
        }
        Ok(())
    }
}

fn observe_score_up(minimum: &mut Option<f32>, score_up: f32) {
    if let Some(value) = minimum
        && !value.is_nan()
        && score_up.partial_cmp(value) != Some(std::cmp::Ordering::Greater)
    {
        *value = score_up;
    }
}

/// The (ordinary, Gekisou) combo factors the score reads for a note at `time_ms`.
fn combo_inputs(
    calc: &LiveScoreCalculator,
    combo: &ComboCounter,
    gekisou: Option<&dyn GekisouComboInfo>,
    time_ms: i32,
) -> Result<(f32, f32), Error> {
    let count = combo.timing_combo(time_ms)?;
    let ordinary = calc
        .combo_table
        .as_ref()
        .map_or(Ok(0.0), |table| table.get_cumulative_factor(crate::live::score::COMBO, count))?
        .min(1.0)
        + 1.0;
    let gk = calc.gekisou_combo_bonus_factor(gekisou, time_ms)?;
    if !ordinary.is_finite() || !gk.is_finite() {
        return Err(Error::Unsupported("score bounds encountered nonfinite combo inputs".into()));
    }
    Ok((ordinary, gk))
}

/// Per-score-frame upper bound on `IncrementalCalculator::execute` calls for a `LiveModel` play schedule.
///
/// Cursor identities from `calculate` (`scorecalc.rs`): with `to` the clamped target frame and `added` the minimum
/// filed bucket (`-1` when clean), `u = if added < 0 { to } else { to.min(added - 1) }` and `execute` runs on
/// `start..=to` with `start = if u < prev { u + 1 } else { prev + 1 } = min(u, prev) + 1`. Every executed frame `f`
/// therefore satisfies `L <= f <= to` whenever `L <= min(u, prev) + 1`. Also after any `calculate`, `prev` equals
/// `to` regardless of the entry `prev`.
///
/// Inputs (all already mapped to score-frame indices in `0..max_frame`):
/// - `play_to[i]`: exact `to` of play frame `i`'s Call A / Call B `calculate(score_t)` (both pass the same `score_t`,
///   so after Call A and again after Call B `prev == play_to[i]`).
/// - `play_added_lo[i]`: lower bound on `added` whenever commands are filed in play frame `i` before or between its
///   `calculate` calls (`added >= play_added_lo[i]` or `added == -1`); pass `0` when no floor is certified.
/// - `freeze_pairs`: `(play_frame_index, to_start, to_end_ub)` candidate Complete freeze pairs (`to_start` the
///   `Calculate(start_ms)` target, `to_end_ub` an upper bound on `Calculate(end_ms)`'s `to`). Any subset of a
///   frame's pairs may run in any order; each pair runs `Calculate(start_ms)` then `Calculate(end_ms)` back to back.
///
/// Every returned entry `e[u]` (for `u < e.len()`) satisfies `e[u] >=` the true total `execute(u)` count of every
/// play matching these inputs; for `u >= e.len()` no candidate `calculate` ever reaches `to >= u`, so the true count
/// is exactly `0`. `factor_roundings` (`3 * executions`) covers each execution paired with its prior non-empty `undo`
/// (`FrameDiff` is zeroed on undo, so non-trivial undos of frame `u` never outnumber `execute(u)`; empty-diff undos
/// only subtract `0.0`, which is exact in binary32).
#[doc(hidden)]
pub fn cursor_exec_envelope(
    max_frame: i32,
    play_to: &[i32],
    play_added_lo: &[i32],
    freeze_pairs: &[(usize, i32, i32)],
) -> Vec<u32> {
    if max_frame <= 0 || play_to.is_empty() {
        return Vec::new();
    }
    let last = max_frame - 1;
    let cl = |v: i32| v.clamp(0, last);
    let mut plays = Vec::with_capacity(play_to.len());
    for (i, &to) in play_to.iter().enumerate() {
        let to = cl(to);
        let lo = play_added_lo.get(i).copied().unwrap_or(0).min(to);
        plays.push((to, lo));
    }
    let mut pairs_by_frame: Vec<Vec<(i32, i32)>> = vec![Vec::new(); play_to.len()];
    let mut to_max = 0i32;
    for &(i, a, b) in freeze_pairs {
        if i >= play_to.len() {
            continue;
        }
        let (s, e_ub) = (cl(a), cl(b));
        pairs_by_frame[i].push((s, e_ub));
        to_max = to_max.max(e_ub);
    }
    to_max = plays.iter().map(|&(to, _)| to).fold(to_max, i32::max);
    let len = to_max as usize + 1;
    let mut diff = vec![0i64; len + 1];
    let add_iv = |lo: i32, hi: i32, diff: &mut [i64]| {
        let (lo, hi) = (lo.max(0), hi.min(to_max));
        if lo <= hi {
            diff[lo as usize] += 1;
            diff[hi as usize + 1] -= 1;
        }
    };

    // Initial `prev` is `-1` (`IncrementalCalculator::new`). After frame `i`, `prev` is `to_i` when no freeze pair
    // ran, or `to_e_exact >= to_s` of the last pair that ran; `prev_lo` below is the minimum over both cases and all
    // subsets of candidate pairs, and is monotone (smaller `prev_lo` only widens later intervals).
    let mut prev_lo = -1i32;
    for (i, &(to_i, lo_i)) in plays.iter().enumerate() {
        let u_min = lo_i - 1;
        let la = (u_min.min(prev_lo) + 1).max(0);
        add_iv(la, to_i, &mut diff);
        let lb = (u_min.min(to_i) + 1).max(0);
        add_iv(lb, to_i, &mut diff);

        if !pairs_by_frame[i].is_empty() {
            let min_pair_start = pairs_by_frame[i].iter().map(|&(s, _)| s).min().unwrap_or(to_i);
            let freeze_prev_lo = to_i.min(min_pair_start).max(0);
            for &(s, e_ub) in &pairs_by_frame[i] {
                // `Calculate(start_ms)`: entry `prev >= freeze_prev_lo` and `u >= lo_i - 1`.
                let ls = ((lo_i - 1).min(freeze_prev_lo) + 1).max(0);
                add_iv(ls, s, &mut diff);
                // `Calculate(end_ms)` immediately follows `Calculate(start_ms)` with no command filing between:
                // `added == -1` so `u = to_e_exact >= to_s` (`end_ms >= start_ms`), and `prev = to_s`, hence
                // `first = min(u, prev) + 1 = to_s + 1` exactly.
                add_iv(s + 1, e_ub, &mut diff);
            }
            prev_lo = freeze_prev_lo;
        } else {
            prev_lo = to_i;
        }
    }

    let mut e = Vec::with_capacity(len);
    let mut acc = 0i64;
    for &d in diff.iter().take(len) {
        acc += d;
        e.push(acc.max(1).min(i64::from(u32::MAX)) as u32);
    }
    e
}

#[cfg(test)]
mod score_up_observation_tests {
    use super::observe_score_up;

    #[test]
    fn observation_covers_reexecutions_and_preserves_nan() {
        let mut minimum = None;
        observe_score_up(&mut minimum, 0.25);
        assert!(minimum.is_none());
        minimum = Some(f32::INFINITY);
        for score_up in [1.5, 0.75, 2.0, 0.5, 1.0] {
            observe_score_up(&mut minimum, score_up);
        }
        assert_eq!(minimum, Some(0.5));
        observe_score_up(&mut minimum, f32::NAN);
        observe_score_up(&mut minimum, 0.1);
        assert!(minimum.unwrap().is_nan());
    }
}

#[cfg(test)]
mod cursor_envelope_tests {
    use super::*;
    use super::super::gekisou::S_COMPLETE;
    use crate::live::full::{GekisouSetup, JudgedNote, LiveModel, LiveNote, LiveParams, Performer};
    use crate::live::score::LiveScoreSettings;
    use crate::master::Master;
    use crate::replay::RankConfirmation;
    use serde_json::json;

    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next_u64() % n as u64) as usize
        }
    }

    fn base_calc() -> LiveScoreCalculator {
        let mut note_pct = std::collections::HashMap::new();
        note_pct.insert(1, 100);
        let mut judge_pct = std::collections::HashMap::new();
        judge_pct.insert(5, 100);
        let settings = LiveScoreSettings {
            score_adjustment_factor: 1.0,
            life_onus_factor: 0.5,
            note_factor_percent: note_pct,
            judgement_score_factor_percent: judge_pct,
        };
        let mut calc = LiveScoreCalculator::new(5365, 20, 5, &settings, 1.0, 1.0, None);
        calc.music_difficulty_factor = 1.0;
        calc
    }

    fn to_of(t: i32, max_frame: i32) -> i32 {
        get_frame(t).clamp(0, max_frame - 1)
    }

    fn assert_counts_bounded(exec_counts: &[u32], bound: &[u32], ctx: &str) {
        for (u, &actual) in exec_counts.iter().enumerate() {
            let b = bound.get(u).copied().unwrap_or(0);
            assert!(
                u64::from(actual) <= u64::from(b),
                "{ctx}: score frame {u} executed {actual} times, envelope gave {b} (bound len {})",
                bound.len()
            );
        }
    }

    #[test]
    fn random_cursor_schedules_never_exceed_envelope() {
        let base = base_calc();
        for seed in 0..10_000u64 {
            let mut rng = Rng(seed.wrapping_mul(0xD1342543DE82FB1B).wrapping_add(7));
            let score_length = 800 + rng.below(12_000) as i32;
            let max_frame = get_frame(score_length) + EXTRA_FRAMES;
            let note_times: Vec<i32> = (0..rng.below(24)).map(|_| rng.below(score_length as usize) as i32).collect();
            let n_frames = 12 + rng.below(80);
            let mut frame_ts = Vec::with_capacity(n_frames);
            let mut t = rng.below(40) as i32;
            for _ in 0..n_frames {
                frame_ts.push(t);
                let step = [0i32, 16, 17, 33, 40, 80, 150][rng.below(7)];
                t = t.wrapping_add(step);
                if rng.below(35) == 0 {
                    t = t.wrapping_add(score_length / 3);
                }
            }

            // Per frame: commands filed before Call A, commands filed between Call A and Call B, and commands
            // that can be filed in `gekisou_after` before each candidate freeze pair. Candidate pairs for the
            // envelope are passed as (play frame index, to_start, to_end_ub) on their designated frame only.
            let mut pre_a: Vec<Vec<i32>> = Vec::with_capacity(n_frames);
            let mut mid_ab: Vec<Vec<i32>> = Vec::with_capacity(n_frames);
            let mut pre_freeze: Vec<Vec<Vec<i32>>> = Vec::with_capacity(n_frames);
            let mut frame_freezes: Vec<Vec<(i32, i32)>> = Vec::with_capacity(n_frames);
            let mut freeze_candidates: Vec<(usize, i32, i32)> = Vec::new();
            for i in 0..n_frames {
                let t_hi = (frame_ts[i].max(0) + 600) as usize;
                pre_a.push((0..rng.below(5)).map(|_| rng.below(t_hi) as i32).collect());
                mid_ab.push((0..rng.below(4)).map(|_| rng.below(t_hi) as i32).collect());
                let n_pairs = rng.below(4);
                let mut pairs = Vec::new();
                let mut pf = Vec::new();
                for _ in 0..n_pairs {
                    let s_ms = rng.below((score_length + 400) as usize) as i32;
                    let e_ms = s_ms + rng.below(400) as i32;
                    pairs.push((s_ms, e_ms));
                    freeze_candidates.push((i, to_of(s_ms, max_frame), to_of(e_ms, max_frame)));
                    pf.push((0..rng.below(3)).map(|_| rng.below(t_hi) as i32).collect());
                }
                frame_freezes.push(pairs);
                pre_freeze.push(pf);
            }

            let mut inc = IncrementalCalculator::new(base.clone(), score_length);
            let combo = ComboCounter::new(note_times.len().max(1));
            let mut used_fixed_buckets = std::collections::HashSet::new();
            let mut play_to = Vec::with_capacity(n_frames);
            let mut play_added_lo = Vec::with_capacity(n_frames);
            let mut tail_done = false;
            for i in 0..n_frames {
                if rng.below(18) == 0 {
                    tail_done = true;
                }
                let ti = frame_ts[i];
                let score_t = if tail_done { ti.max(score_length) } else { ti };
                play_to.push(to_of(score_t, max_frame));
                let note_ms = if !note_times.is_empty() && rng.below(5) == 0 {
                    Some(note_times[rng.below(note_times.len())])
                } else {
                    None
                };
                let mut all_ms: Vec<i32> = Vec::new();
                all_ms.extend(&pre_a[i]);
                all_ms.extend(&mid_ab[i]);
                if let Some(nm) = note_ms {
                    all_ms.push(nm);
                }
                for v in &pre_freeze[i] {
                    all_ms.extend(v);
                }
                let lo = if rng.below(3) != 0 && !all_ms.is_empty() {
                    all_ms.iter().map(|&ms| to_of(ms, max_frame)).min().unwrap()
                } else {
                    0
                };
                play_added_lo.push(lo);

                for (k, &ms) in pre_a[i].iter().enumerate() {
                    let f = FactorCommand {
                        time_ms: ms,
                        owner_id: 100 + k as i32,
                        note_mill: 31000,
                        ..Default::default()
                    };
                    inc.add_factor(f);
                }
                if let Some(nm) = note_ms {
                    let nid = (note_times.iter().position(|&x| x == nm).unwrap() + 1) as i32;
                    inc.add_note(NoteCommand::new(nm, 1000, nid, 1, 5));
                }
                inc.calculate(score_t, &combo, None).unwrap();

                for (k, &ms) in mid_ab[i].iter().enumerate() {
                    let f = FactorCommand {
                        time_ms: ms,
                        owner_id: 300 + k as i32,
                        note_mill: 17000,
                        ..Default::default()
                    };
                    inc.add_factor(f);
                }
                if !inc.is_clean_at(score_t) {
                    inc.calculate(score_t, &combo, None).unwrap();
                }

                let n_pairs = frame_freezes[i].len();
                let mut order: Vec<usize> = (0..n_pairs).collect();
                for k in (1..order.len()).rev() {
                    order.swap(k, rng.below(k + 1));
                }
                let run_subset: Vec<usize> = order.into_iter().filter(|_| rng.below(4) != 0).collect();
                for &pi in &run_subset {
                    for (k, &ms) in pre_freeze[i][pi].iter().enumerate() {
                        let f = FactorCommand {
                            time_ms: ms,
                            owner_id: 700 + k as i32,
                            note_mill: 9000,
                            ..Default::default()
                        };
                        inc.add_factor(f);
                    }
                    let (s_ms, e_ms) = frame_freezes[i][pi];
                    inc.calculate(s_ms, &combo, None).unwrap();
                    inc.calculate(e_ms, &combo, None).unwrap();
                }
                // At most one fixed score per play frame (Loop 2 style), never reusing a filed score bucket.
                if rng.below(4) == 0 && n_pairs > 0 {
                    let e_ms = frame_freezes[i][rng.below(n_pairs)].1;
                    if used_fixed_buckets.insert(get_frame(e_ms)) {
                        inc.add_fixed(e_ms, 12345);
                    }
                }
            }

            let bound = cursor_exec_envelope(max_frame, &play_to, &play_added_lo, &freeze_candidates);
            assert_counts_bounded(&inc.exec_counts, &bound, &format!("synthetic seed {seed}"));
        }
    }

    fn live_model_fixture(fevers: &[(i32, i32)], note_times: &[i32], score_length: i32, external: bool) -> LiveModel {
        let lots: Vec<_> =
            (0..5).map(|kind| json!({"_id":kind+1,"_chanceLotType":kind,"_lotResult":3,"_weight":1})).collect();
        let tables = json!({
            "MasterLiveSettings":[
                {"_id":1,"_key":"note_score_adjustment_factor","_value":"3"},
                {"_id":2,"_key":"note_score_life_onus_factor","_value":"0.5"},
                {"_id":3,"_key":"life_base","_value":"1000"},
                {"_id":4,"_key":"life_denger","_value":"300"},
                {"_id":5,"_key":"gekisou_luck_gauge_max","_value":"140"},
                {"_id":6,"_key":"gekisou_luck_gauge_max_rush","_value":"70"},
                {"_id":7,"_key":"gekisou_luck_rush_score_bonus_percent","_value":"10"}],
            "MasterLiveNoteParameter":[{"_id":1,"_noteOperateType":1,"_scorePercent":100}],
            "MasterLiveJudgementParameter":[
                {"_id":1,"_noteSimulateJudgement":5,"_scorePercent":100,"_damage":0},
                {"_id":2,"_noteSimulateJudgement":6,"_scorePercent":100,"_damage":0}],
            "MasterLiveJudgementTiming":[
                {"_id":1,"_noteJudgementType":1,"_noteSimulateJudgement":5,"_afterMs":100},
                {"_id":2,"_noteJudgementType":1,"_noteSimulateJudgement":6,"_afterMs":100}],
            "MasterLiveGekisouLuckBasePoint":[
                {"_id":1,"_noteCategory":0,"_noteSimulateJudgement":5,"_weight":1,"_basePoint":0},
                {"_id":2,"_noteCategory":0,"_noteSimulateJudgement":6,"_weight":1,"_basePoint":0}],
            "MasterLiveGekisouLuckBonusLot":lots,
            "MasterSkillEffectSetting":[],
            "MasterLiveSkillEffect":[],
            "MasterGekisouSkill":[{"_id":1,"_gekisouMissionType":1}],
            "MasterGekisouSkillEffect":[]
        });
        let texts: Vec<_> = tables
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, rows)| (name.clone(), json!({"_allData":rows}).to_string()))
            .collect();
        let master =
            Master::from_json_tables(|name| texts.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()))
                .unwrap();
        let notes: Vec<LiveNote> = note_times
            .iter()
            .enumerate()
            .map(|(i, &time_ms)| LiveNote { note_id: i as i32 + 1, time_ms, note_operate_type: 1, judgement_type: 1 })
            .collect();
        let params = LiveParams {
            total_power: 1000,
            music_level: 20,
            converted_note_count: note_times.len() as i32,
            music_length_ms: score_length,
            score_music_length_ms: Some(score_length),
            skill_target_music_type: 0,
            assist_factor: 1.0,
        };
        if fevers.is_empty() {
            LiveModel::new(&master, &[Performer::default()], &notes, &[], params).unwrap()
        } else {
            let setup = GekisouSetup { fevers: fevers.to_vec(), missions: vec![1, 1, 1] };
            if external {
                LiveModel::new_gekisou_external(&master, &[Performer::default()], &notes, &[], params, &setup).unwrap()
            } else {
                LiveModel::new_gekisou(&master, &[Performer::default()], &notes, &[], params, &setup).unwrap()
            }
        }
    }

    #[test]
    fn post_last_note_command_bucket_executes_four_times_on_tail_frames() {
        // Pins the concrete schedule behind `score_windows` `over(160, 200)`: play ticks 0,40,80,120,160,200,
        // command floor buckets [0,0,40,0,120,160] -> `lo` [0,0,1,0,3,4], `to` [0,1,2,3,4,5]. On frame 160
        // (`to=4`, `added=3` from a command in bucket 3: `u=2`, `start=3`) Call A and Call B both execute `3..=4`.
        // On frame 200 (`to=5`, `added=4` from a command in bucket 4: `u=3`, `start=4`) Call A and Call B both
        // execute `4..=5`. Together score frame 4 executes 2 + 2 = 4 times.
        let base = base_calc();
        let score_length = 1000;
        let max_frame = get_frame(score_length) + EXTRA_FRAMES;
        let mut inc = IncrementalCalculator::new(base, score_length);
        let combo = ComboCounter::new(1);
        let lo = [0, 0, 1, 0, 3, 4];
        let play_to: Vec<i32> = [0, 40, 80, 120, 160, 200].iter().map(|&t| to_of(t, max_frame)).collect();
        let ts = [0, 40, 80, 120, 160, 200];
        for i in 0..ts.len() {
            // File a factor at chart time `lo[i] * 40` so its bucket is `to_of(lo[i]*40)` <= `lo[i]` (choose exact
            // bucket boundary `lo[i] * 40` whose `get_frame` is `lo[i]` since multiples of 40 map exactly).
            let cmd_ms = lo[i] * 40;
            assert_eq!(to_of(cmd_ms, max_frame), lo[i]);
            inc.add_factor(FactorCommand {
                time_ms: cmd_ms,
                owner_id: 50 + i as i32,
                note_mill: 40000,
                ..Default::default()
            });
            inc.calculate(ts[i], &combo, None).unwrap();
            inc.add_factor(FactorCommand {
                time_ms: cmd_ms,
                owner_id: 200 + i as i32,
                note_mill: 15000,
                ..Default::default()
            });
            if !inc.is_clean_at(ts[i]) {
                inc.calculate(ts[i], &combo, None).unwrap();
            }
        }
        assert_eq!(inc.exec_counts[4], 4, "score frame 4 must execute exactly 4 times in this trace");
        let envelope = cursor_exec_envelope(max_frame, &play_to, &lo, &[]);
        assert!(envelope[4] >= 4);
        assert_counts_bounded(&inc.exec_counts, &envelope, "concrete tail-rewind trace");
    }

    #[test]
    fn live_model_plays_never_exceed_envelope_without_command_floors() {
        // `play_added_lo` is all zero (no command-floor certificate assumed), so this checks every native
        // `LiveModel` `calculate` call site (Call A, conditional Call B, Solo/external freeze pairs) and its
        // `score_t` post-last-note extension directly against instrumented `execute` counts.
        let mut rng = Rng(0xB5297A4D6A9E1234);
        let mut plays_with_freezes = 0usize;
        for play_id in 0..1200usize {
            let kind = play_id % 3;
            let score_length = 2400 + rng.below(10_000) as i32;
            let n_notes = 4 + rng.below(14);
            let mut note_times: Vec<i32> = (0..n_notes)
                .map(|i| ((i + 1) as i32 * (score_length - 1000) / (n_notes as i32 + 2)) + rng.below(60) as i32)
                .collect();
            note_times.sort_unstable();
            let fevers: Vec<(i32, i32)> = if kind == 0 {
                Vec::new()
            } else {
                // Overlapping durations allowed, but every `end_ms` occupies a distinct 40 ms score bucket so two
                // rank `add_fixed` bonuses never collide in one fixed-score bucket (native Dictionary.Add throws).
                let nf = 1 + rng.below(3);
                let base_bucket = 8 + rng.below(10) as i32;
                (0..nf)
                    .map(|r| {
                        let e = (base_bucket + (r as i32) * 4) * 40;
                        let dur = 120 + rng.below(900) as i32;
                        ((e - dur).max(0), e)
                    })
                    .collect()
            };
            let mut model = live_model_fixture(&fevers, &note_times, score_length, kind == 2);
            if kind == 2 {
                let mut confs: Vec<RankConfirmation> = Vec::new();
                for r in 0..fevers.len() {
                    if rng.below(4) != 0 {
                        confs.push(RankConfirmation {
                            frame: rng.below(40),
                            range: r,
                            rank: (1 + rng.below(5)) as i32,
                            percent: rng.below(51) as i64,
                        });
                    }
                }
                model.set_rank_confirmation_timeline(&confs).unwrap();
            }
            let max_frame = model.score.max_frame;
            let n_frames = 60 + rng.below(120);
            let mut play_to = Vec::with_capacity(n_frames);
            let play_added_lo = vec![0i32; n_frames];
            let mut freeze_pairs: Vec<(usize, i32, i32)> = Vec::new();
            let mut judged_ids = std::collections::HashSet::new();
            let mut t = 0i32;
            for i in 0..n_frames {
                t += [0, 16, 20, 33, 40, 70][rng.below(6)];
                if i > n_frames / 2 && rng.below(12) == 0 {
                    t = (t + 40).max(score_length + rng.below(300) as i32);
                }
                let mut hits = Vec::new();
                for (ni, &nt) in note_times.iter().enumerate() {
                    let id = ni as i32 + 1;
                    if judged_ids.contains(&id) {
                        continue;
                    }
                    let due = nt.saturating_sub(40);
                    if (t >= due && rng.below(2) == 0) || (i + 8 >= n_frames) {
                        judged_ids.insert(id);
                        hits.push(JudgedNote { note_id: id, judgement: 5, judgement_time_ms: t.min(nt) });
                    }
                }
                let dt = [0.0f32, 0.016, 0.033, 0.05][rng.below(4)];
                model.frame_timed(t, &hits, dt).unwrap();
                let finished = !model.notes.is_empty() && model.done_note_ids.len() >= model.notes.len();
                let score_t = if finished { t.max(model.calculation_end_time_ms) } else { t };
                play_to.push(to_of(score_t, max_frame));

                if !fevers.is_empty() {
                    let states: Vec<u8> = model
                        .gk
                        .as_ref()
                        .map(|g| g.ctrl.states.iter().map(|s| s.state).collect())
                        .unwrap_or_default();
                    // Ranges in S_COMPLETE right after `frame_timed` are the ones that reached Complete on this
                    // frame (`before_update` advances 7 -> 8 on the next frame). Solo freezes the first of them;
                    // external freezes all not yet frozen. Supplying all of them is an admissible superset.
                    for (idx, &st) in states.iter().enumerate() {
                        if st == S_COMPLETE {
                            freeze_pairs.push((
                                i,
                                to_of(fevers[idx].0, max_frame),
                                to_of(fevers[idx].1, max_frame),
                            ));
                        }
                    }
                }
                if rng.below(5) == 0 {
                    let ft_ms = rng.below(score_length as usize) as i32;
                    model.score.add_factor(FactorCommand {
                        time_ms: ft_ms,
                        owner_id: 5000 + i as i32,
                        note_mill: 23000,
                        ..Default::default()
                    });
                }
            }
            let bound = cursor_exec_envelope(max_frame, &play_to, &play_added_lo, &freeze_pairs);
            assert_counts_bounded(&model.score.exec_counts, &bound, &format!("LiveModel play {play_id} kind {kind}"));
            if !freeze_pairs.is_empty() {
                plays_with_freezes += 1;
            }
        }
        assert!(plays_with_freezes > 500, "expected Gekisou freeze coverage, got {plays_with_freezes}");
    }

    #[test]
    fn can_advance_quiet_rejects_rewind_over_filed_commands_and_backward_targets() {
        let mut combo = ComboCounter::new(8);
        combo.add_judgement(400, 5).unwrap();
        combo.add_judgement(1000, 5).unwrap();

        let mut inc = IncrementalCalculator::new(base_calc(), 2000);
        assert!(inc.can_advance_quiet_to(0));
        inc.add_note(NoteCommand::new(400, 1000, 1, 1, 5));
        inc.add_note(NoteCommand::new(1000, 1000, 2, 1, 5));
        inc.add_factor(FactorCommand { time_ms: 920, owner_id: 1, note_mill: 10000, ..Default::default() });
        let full_score = inc.calculate(1200, &combo, None).unwrap();
        assert!(inc.can_advance_quiet_to(1200));
        assert!(inc.can_advance_quiet_to(1600));
        assert!(!inc.can_advance_quiet_to(400), "backward target must not skip undo");

        // Rewinding clears `added` to -1 while leaving filed commands in frames above `prev`.
        let _ = inc.calculate(400, &combo, None).unwrap();
        assert_eq!(inc.added, -1);
        assert!(!inc.can_advance_quiet_to(1200), "must re-execute filed commands above rewound cursor");
        let replayed_score = inc.calculate(1200, &combo, None).unwrap();
        assert_eq!(replayed_score, full_score);
        assert!(inc.can_advance_quiet_to(1200));
        assert!(inc.can_advance_quiet_to(1600));

        // Same invariant holds for `quiet_recording_skip` under `det_fast`.
        let mut det = IncrementalCalculator::new(base_calc(), 2000);
        det.begin_bounds_det();
        det.add_note(NoteCommand::new(400, 1000, 1, 1, 5));
        det.add_note(NoteCommand::new(1000, 1000, 2, 1, 5));
        det.calculate(1200, &combo, None).unwrap();
        assert!(det.quiet_recording_skip());
        assert!(det.is_forward_from(1200));
        assert!(!det.is_forward_from(400));
        det.calculate(400, &combo, None).unwrap();
        assert!(!det.quiet_recording_skip(), "det_fast skip must not jump past filed commands after rewind");
    }
}
