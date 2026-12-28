//! Playing a Live model frame by frame, from judged notes or from raw judgements.

use super::*;

pub(super) enum ProbeAdvance {
    Reached(usize),
    Touched(usize),
    StoppedBefore(usize),
}

impl LiveModel {
    /// Plays every frame of `play` (frame delta times 0); returns the final score.
    pub fn run(&mut self, play: &LivePlay) -> Result<i32, Error> {
        self.random.set_seed(play.base_seed);
        for f in &play.frames {
            self.frame_timed(f.time_ms, &f.judged, 0f32)?;
        }
        Ok(self.score.score)
    }

    /// Plays every frame of `play` with its delta time in seconds (`delta_times[i]` for frame `i`); returns the final
    /// score.
    pub fn run_timed(&mut self, play: &LivePlay, delta_times: &[f32]) -> Result<i32, Error> {
        if delta_times.len() != play.frames.len() {
            return Err(Error::Input("one delta time per frame".into()));
        }
        self.random.set_seed(play.base_seed);
        for (f, &dt) in play.frames.iter().zip(delta_times) {
            self.frame_timed(f.time_ms, &f.judged, dt)?;
        }
        Ok(self.score.score)
    }

    /// Runs a fresh model with a complete post-shuffle random state, without reseeding.
    /// Ignores play.base_seed. This does not reset gameplay state: construct a new model per root.
    pub fn run_with_random(&mut self, play: &LivePlay, delta_times: &[f32], random: LiveRandom) -> Result<i32, Error> {
        if delta_times.len() != play.frames.len() {
            return Err(Error::Input("one delta time per frame".into()));
        }
        self.random = random;
        for (frame, &dt) in play.frames.iter().zip(delta_times) {
            self.frame_timed(frame.time_ms, &frame.judged, dt)?;
        }
        Ok(self.score.score)
    }

    /// Plays like [`LiveModel::run_with_random`], but after every `every` frames (not after the last) asks `stop` with
    /// the settled score [`LiveModel::settle`]; `Ok(None)` when it stops the play early.
    pub fn run_with_cutoff(
        &mut self,
        play: &LivePlay,
        delta_times: &[f32],
        random: LiveRandom,
        every: usize,
        mut stop: impl FnMut(Settled) -> bool,
    ) -> Result<Option<i32>, Error> {
        if delta_times.len() != play.frames.len() {
            return Err(Error::Input("one delta time per frame".into()));
        }
        // future[i]: the earliest chart time of a note judged after frame i (its note command's filing time).
        let mut future = vec![i32::MAX; play.frames.len()];
        let mut earliest = i32::MAX;
        for (i, frame) in play.frames.iter().enumerate().rev() {
            future[i] = earliest;
            for j in &frame.judged {
                if let Some(n) = self.notes.get(&j.note_id) {
                    earliest = earliest.min(n.time_ms);
                }
            }
        }
        self.random = random;
        let every = every.max(1);
        let last = play.frames.len().saturating_sub(1);
        for (i, (frame, &dt)) in play.frames.iter().zip(delta_times).enumerate() {
            self.frame_timed(frame.time_ms, &frame.judged, dt)?;
            if i < last && (i + 1) % every == 0 && stop(self.settle(future[i])) {
                return Ok(None);
            }
        }
        Ok(Some(self.score.score))
    }

    /// Search cutoff after a frame: every score frame below `frame` is final, holding `total` points (`fixed` of them
    /// fixed Gekisou rank bonus scores). `future_note_ms` is the earliest chart time of a note judged in a later frame.
    ///
    /// A duration-adjustment row (15000) with a value below zero keeps this prefix empty: its later execution can
    /// move a running effect's finish before the current frame.
    ///
    /// A later command lands at a time no earlier than the least of: this frame's time (skill execution and
    /// re-application times; live skill events not yet fired), pending timed finishes, the positive music length
    /// (finish-time clamp), `future_note_ms` (note commands, and checker override times taken from notes judged
    /// later), the start of every Gekisou range not yet finished (range-start and range-state override times,
    /// override times read from the playing range's judged notes and the solo ranking rewind), and the end of every
    /// externally ranked range awaiting its confirmation (the fixed rank bonus). Commands file at `get_frame` of
    /// their time, capped to the final addressable frame, and a rewind keeps the frames up to its own. The calculator
    /// keeps that final frame open and settles only frames strictly below the horizon, so every settled frame
    /// retains its final score.
    pub fn settle(&mut self, future_note_ms: i32) -> Settled {
        if self.has_negative_duration_adjust {
            return Settled { frame: 0, total: 0, fixed: 0 };
        }
        let mut horizon = self.frame_time.min(future_note_ms);
        if self.music_length_ms > 0 {
            horizon = horizon.min(self.music_length_ms);
        }
        for skill in &self.live {
            for effect in &skill.effects {
                if let Some(finish) = effect.state.pending_finish_ms(effect.act) {
                    horizon = horizon.min(finish);
                }
            }
        }
        for skill in &self.cond {
            for updater in &skill.updater.updaters {
                let effect = skill.updater.effect(updater.effect);
                if let Some(finish) = updater.state.pending_finish_ms(effect.act) {
                    horizon = horizon.min(finish);
                }
            }
        }
        if let Some(gk) = &self.gk {
            for (idx, (range, state)) in gk.ctrl.ranges.iter().zip(&gk.ctrl.states).enumerate() {
                if state.state < gekisou::S_FINISH {
                    horizon = horizon.min(range.start_ms);
                }
                if gk.external_ranking && !gk.rank_bonus.iter().any(|bonus| bonus.0 == idx) {
                    horizon = horizon.min(range.end_ms);
                }
            }
        }
        let frame = get_frame(horizon).max(0) as usize;
        let (total, fixed) = self.score.settle(frame);
        Settled { frame: self.score.settled_frame().min(frame) as i32, total, fixed }
    }

    /// Continues a play: plays frames `frames_played()..end` of `play`, frame `i` with delta time `delta_times[i]`.
    /// A clone taken between frames continues exactly as the original does.
    pub fn play_frames(&mut self, play: &LivePlay, delta_times: &[f32], end: usize) -> Result<(), Error> {
        if delta_times.len() != play.frames.len() {
            return Err(Error::Input("one delta time per frame".into()));
        }
        let start = self.frames_played();
        if start > end || end > play.frames.len() {
            return Err(Error::Input(format!("frames {start}..{end} outside a play of {}", play.frames.len())));
        }
        let mut i = start;
        while i < end {
            if let Some(j) = self.quiet_run_end(play, i, end)? {
                self.skip_quiet_frames(play, i, j)?;
                i = j;
            } else {
                let f = &play.frames[i];
                self.frame_timed(f.time_ms, &f.judged, delta_times[i])?;
                i += 1;
            }
        }
        Ok(())
    }

    /// Whether [`Self::play_frames`] may fold quiet frames: trace/program/bounds recording, raw timing and phase
    /// snapshots observe every frame.
    fn can_skip_quiet_frames(&self) -> bool {
        let n = self.cond.len();
        !self.record_trace
            && self.raw_runtime.is_none()
            && self.phase_life.is_none()
            && (self.score.quiet_for_skip() || self.score.quiet_recording_skip())
            && n <= 64
            && self.cond_asleep_valid
            && !self.cond_asleep_events
            && self.cond_asleep_finished == self.is_live_finished
            && self.cond_asleep_gk == self.gk.is_some()
            && self.cond_asleep_missions == 0
            && (self.notes.is_empty() || self.done_note_ids.len() < self.notes.len())
            && self.gk.as_ref().is_none_or(|gk| {
                !gk.external_ranking
                    || gk
                        .pending_ranks
                        .iter()
                        .zip(&gk.completed_scores)
                        .all(|(pending, &completed)| !completed || pending.is_none())
            })
    }

    /// The latest chart time up to which every condition and live skill is either asleep or provably unchanged on a
    /// frame with no chart events and no judged notes; `None` when some skill is not steady now.
    fn steady_skip_until(&self) -> Option<i64> {
        let now = i64::from(self.frame_time);
        let mut until = i64::MAX;
        let asleep = self.cond_asleep_mask;
        for (ui, c) in self.cond.iter().enumerate() {
            let bit = 1u64 << ui;
            if asleep & bit != 0 {
                continue;
            }
            let guard = c.updater.quiet_guard()?;
            if now >= guard {
                return None;
            }
            if c.updater.quiet_touches() && self.touched_skills & position_bit(c.member as i32) == 0 {
                return None;
            }
            until = until.min(guard);
        }
        if !self.enabled_live.is_empty() {
            if !self.live_quiet_valid || self.live_quiet_dirty {
                return None;
            }
            for &si in &self.enabled_live {
                let guard = self.live[si].quiet_guard()?;
                if now >= guard {
                    return None;
                }
                until = until.min(guard);
            }
        }
        Some(until)
    }

    /// The end (exclusive) of the quiet run from `start`: frames whose native play changes no observable state
    /// except `frame_time`, `frames_played`, the per-frame Gekisou clears and the score/life sync at the run end.
    /// `None` when frame `start` is not quiet.
    fn quiet_run_end(&mut self, play: &LivePlay, start: usize, end: usize) -> Result<Option<usize>, Error> {
        if !self.can_skip_quiet_frames() {
            return Ok(None);
        }
        let first = &play.frames[start];
        let first_t = first.time_ms;
        let next_rank_frame = self.rank_timeline.get(self.next_rank_confirmation).map_or(usize::MAX, |c| c.frame);
        if !first.judged.is_empty() || first_t < self.frame_time || next_rank_frame <= start {
            return Ok(None);
        }
        if self.score.quiet_recording_skip() && !self.score.is_forward_from(first_t) {
            return Ok(None);
        }
        if let Some(gk) = self.gk.as_ref()
            && (!gk.fever.quiet_at(first_t) || !gk.ctrl.quiet_frame_at(first_t))
        {
            return Ok(None);
        }
        let steady_until = if self.quiet_steady_valid {
            self.quiet_steady_until
        } else {
            let Some(until) = self.steady_skip_until() else {
                return Ok(None);
            };
            self.quiet_steady_until = until;
            self.quiet_steady_valid = true;
            until
        };
        let mut next_event_ms = i32::MAX;
        if self.events_left > 0 {
            for (i, &(_, ev_t)) in self.events.iter().enumerate() {
                if !self.fired[i] && ev_t < next_event_ms {
                    next_event_ms = ev_t;
                }
            }
        }
        let next_combo_change = self.combo.next_change_time(self.frame_time)?;
        let gk = self.gk.as_ref();
        let mut last_t = self.frame_time;
        let mut j = start;
        while j < end {
            let t = play.frames[j].time_ms;
            if !play.frames[j].judged.is_empty() {
                break;
            }
            if t < last_t {
                break;
            }
            if next_rank_frame <= j {
                break;
            }
            if next_event_ms <= t {
                break;
            }
            if t > next_combo_change {
                break;
            }
            if i64::from(t) >= steady_until {
                break;
            }
            if let Some(gk) = gk
                && (!gk.fever.quiet_at(t) || !gk.ctrl.quiet_frame_at(t))
            {
                break;
            }
            last_t = t;
            j += 1;
        }
        Ok((j > start).then_some(j))
    }

    /// Folds quiet frames `start..end` (proved by [`Self::quiet_run_end`]) into their end state: the same
    /// Gekisou per-frame clears/updates, life sync and score cursor as playing every frame, with `frame_time` and
    /// `frames_played` advanced to the run end.
    fn skip_quiet_frames(&mut self, play: &LivePlay, start: usize, end: usize) -> Result<(), Error> {
        let recording = self.score.quiet_recording_skip();
        if recording {
            for i in start..end {
                let t = play.frames[i].time_ms;
                self.score.skip_quiet_recording(t);
                if self.gk.is_some() {
                    self.score.bounds_probability_ready(t);
                }
            }
        }
        let t_last = play.frames[end - 1].time_ms;
        self.program_has_started = true;
        self.frame_time = t_last;
        self.frame_events.clear();
        self.judged.clear();
        // `begin_frame_internal` moves a previous confirmation into `frame_rank_confirmation`, which the frame's
        // skill phases consume and `finish_frame_results` discards; every condition skill sleeps on these frames.
        self.prev_confirmed_rank = None;
        if let Some(gk) = self.gk.as_mut() {
            gk.fever.update(t_last, &mut gk.fever_updates);
            debug_assert!(gk.fever_updates.is_empty(), "quiet frame with a fever transition");
            let current = self.score.score;
            {
                let mut h = Handle { sc: &mut self.scorectl, score: &mut self.score };
                let mut env = Env { random: &mut self.random, handle: &mut h };
                gk.ctrl.before_update(0.0, t_last, &gk.fever_updates, current, &mut env)?;
            }
            debug_assert!(
                gk.ctrl.state_updates.is_empty() && gk.ctrl.current_playing_index < 0,
                "quiet frame changed a Gekisou range"
            );
            {
                let mut h = Handle { sc: &mut self.scorectl, score: &mut self.score };
                let mut env = Env { random: &mut self.random, handle: &mut h };
                gk.ctrl.update(t_last, &[], &[], current, &mut env)?;
            }
            gk.prev_lots.clear();
            gk.prev_lot_ms = 0;
        }
        self.frames_played += end - start;
        for &si in &self.enabled_live {
            self.live[si].trigger = TriggerResult::default();
        }
        self.life.sync_current_life(t_last)?;
        if !recording {
            if self.score.can_advance_quiet_to(t_last) {
                self.score.advance_quiet(t_last);
            } else {
                let info = self.gk.as_ref().map(|g| &g.ctrl as &dyn GekisouComboInfo);
                self.score.calculate(t_last, &self.combo, info)?;
            }
        }
        self.frame_score = self.score.score;
        Ok(())
    }

    /// Advances the probe play from `frames_played()` toward `limit`, skipping quiet runs in bulk and stopping
    /// before `stop_frame` or right after a frame where an open position touched skills or events.
    pub(super) fn advance_probe(
        &mut self,
        play: &LivePlay,
        delta_times: &[f32],
        limit: usize,
        open: u32,
        stop_frame: usize,
    ) -> Result<ProbeAdvance, Error> {
        let start = self.frames_played();
        let mut i = start;
        while i < limit {
            if i >= stop_frame {
                return Ok(ProbeAdvance::StoppedBefore(i));
            }
            let run_end = limit.min(stop_frame);
            if let Some(j) = self.quiet_run_end(play, i, run_end)? {
                self.skip_quiet_frames(play, i, j)?;
                i = j;
                continue;
            }
            let f = &play.frames[i];
            self.frame_timed(f.time_ms, &f.judged, delta_times[i])?;
            i += 1;
            if (self.touched_events | self.touched_skills) & open != 0 {
                return Ok(ProbeAdvance::Touched(i - 1));
            }
        }
        if i >= stop_frame && i < limit {
            return Ok(ProbeAdvance::StoppedBefore(i));
        }
        Ok(ProbeAdvance::Reached(i))
    }

    /// Plays one frame at music time `t` (delta time 0).
    pub fn frame(&mut self, t: i32, judged: &[JudgedNote]) -> Result<(), Error> {
        self.frame_timed(t, judged, 0f32)
    }

    /// Plays one frame at music time `t` with delta time `dt` in seconds.
    pub fn frame_timed(&mut self, t: i32, judged: &[JudgedNote], dt: f32) -> Result<(), Error> {
        if self.raw_pending.is_some() {
            return Err(Error::Input("raw frame is open".into()));
        }
        if self.raw_runtime.is_some() && !judged.is_empty() {
            return Err(Error::Input(
                "raw window runtime requires complete raw results, not a judgement stream".into(),
            ));
        }
        self.begin_frame_internal(t, dt)?;
        // judgement conversion and the combo counter, note by note
        let mut results = std::mem::take(&mut self.scratch.results);
        results.clear();
        for j in judged {
            let n = *self.notes.get(&j.note_id).ok_or_else(|| Error::Input(format!("unknown note {}", j.note_id)))?;
            let conv = self.conversion.convert(j.judgement, n.judgement_type, j.judgement_time_ms)?;
            self.combo.add_judgement(n.time_ms, conv)?;
            results.push((n, conv));
            self.judged.push((n.note_id, conv, n.time_ms));
        }
        let finished = self.finish_frame_results(t, &results, &[]);
        self.scratch.results = results;
        finished
    }

    /// Configures raw timing before the first frame. Runtime timings are explicit client data.
    pub fn enable_raw_runtime(&mut self, runtime: RawJudgementRuntime) -> Result<(), Error> {
        if self.raw_pending.is_some() || self.frames_played != 0 {
            return Err(Error::Input("raw runtime must be configured before play".into()));
        }
        self.raw_runtime = Some(runtime);
        Ok(())
    }

    /// The raw judgement runtime, if configured.
    pub fn raw_runtime(&self) -> Option<&RawJudgementRuntime> {
        self.raw_runtime.as_ref()
    }

    /// The raw judgement runtime, if configured, for callers that set its client data (diff converter, Assist).
    pub fn raw_runtime_mut(&mut self) -> Option<&mut RawJudgementRuntime> {
        self.raw_runtime.as_mut()
    }

    /// Starts FT's frame. Submit each updater result immediately to feed converted grades back to NoteLine.
    pub fn begin_raw_frame(&mut self, t: i32, dt: f32) -> Result<(), Error> {
        if self.raw_runtime.is_none() {
            return Err(Error::Input("raw timing runtime is not configured".into()));
        }
        if self.raw_pending.is_some() {
            return Err(Error::Input("raw frame is already open".into()));
        }
        self.begin_frame_internal(t, dt)?;
        self.raw_pending = Some(Vec::new());
        Ok(())
    }

    /// Converter, then the Assist tail hook (only when no skill converter changed the grade), then DiffMsConverter;
    /// origin fields are preserved. Window limit callbacks run later in [`LiveModel::finish_raw_frame`], not while
    /// FT is still running its updaters.
    pub fn submit_raw_judgement(&mut self, mut j: RawJudgedNote) -> Result<crate::live::raw::NoteResult, Error> {
        if self.raw_pending.is_none() {
            return Err(Error::Input("no raw frame is open".into()));
        }
        let n = *self.notes.get(&j.note_id).ok_or_else(|| Error::Input(format!("unknown note {}", j.note_id)))?;
        if n.judgement_type != j.result.judgement_type {
            return Err(Error::Input("raw judgement type differs from chart".into()));
        }
        let incoming_grade = j.result.judgement;
        j.result.judgement = self.conversion.convert(incoming_grade, n.judgement_type, j.result.time_ms)?;
        let runtime =
            self.raw_runtime.as_mut().ok_or_else(|| Error::Input("raw timing runtime is not configured".into()))?;
        let unchanged_by_skill = j.result.judgement == incoming_grade;
        runtime.convert_assist(&mut j, unchanged_by_skill)?;
        j.result.diff_ms = (runtime.diff_converter)(j.result.judgement, j.result.diff_ms);
        self.combo.add_judgement(n.time_ms, j.result.judgement)?;
        self.judged.push((n.note_id, j.result.judgement, n.time_ms));
        self.raw_pending.get_or_insert_with(Vec::new).push(j);
        Ok(j.result)
    }

    /// Finishes FT, then consumes the results in LiveExecutor order, including the window callbacks and their
    /// deferred dictionary deletion before the skill appliers update.
    pub fn finish_raw_frame(&mut self) -> Result<(), Error> {
        let raw = self.raw_pending.take().ok_or_else(|| Error::Input("no raw frame is open".into()))?;
        let results = raw.iter().map(|j| (self.notes[&j.note_id], j.result.judgement)).collect();
        self.finish_frame_internal(self.frame_time, results, &raw)
    }

    /// Convenience only: for callers not requiring per-note NoteLine feedback.
    pub fn frame_raw_timed(
        &mut self,
        t: i32,
        judged: &[RawJudgedNote],
        dt: f32,
    ) -> Result<Vec<crate::live::raw::NoteResult>, Error> {
        self.begin_raw_frame(t, dt)?;
        let mut out = Vec::with_capacity(judged.len());
        for &note in judged {
            out.push(self.submit_raw_judgement(note)?);
        }
        self.finish_raw_frame()?;
        Ok(out)
    }

    pub(super) fn begin_frame_internal(&mut self, t: i32, dt: f32) -> Result<(), Error> {
        self.quiet_steady_valid = false;
        while let Some(c) = self.rank_timeline.get(self.next_rank_confirmation) {
            if c.frame > self.frames_played() {
                break;
            }
            let (range, rank, percent) = (c.range, c.rank, c.percent);
            self.queue_gekisou_rank_confirmation(range, rank, percent)?;
            self.next_rank_confirmation += 1;
        }
        self.program_has_started = true;
        self.frame_time = t;
        self.score.bounds_potential_rush(t, true);
        self.frame_rank_confirmation = self.prev_confirmed_rank.take();
        if let Some(gk) = self.gk.as_mut() {
            gk.fever.update(t, &mut gk.fever_updates);
            let current = self.score.score;
            let mut h = Handle { sc: &mut self.scorectl, score: &mut self.score };
            let mut env = Env { random: &mut self.random, handle: &mut h };
            gk.ctrl.before_update(dt, t, &gk.fever_updates, current, &mut env)?;
            // PlayingState.OnBeforeUpdateGekisou dispatches each changed range before FT updates notes.
            // Just missions enable grade 6 at Start, then restore the client's force setting at End.
            if let Some(runtime) = self.raw_runtime.as_mut() {
                for &idx in &gk.ctrl.state_updates {
                    if gk.ctrl.ranges[idx].mission == 3 {
                        let enabled = match gk.ctrl.states[idx].state {
                            gekisou::S_START => true,
                            gekisou::S_END => runtime.force_enable_just_judgement,
                            _ => continue,
                        };
                        runtime.set_just_judgement_enabled(enabled);
                    }
                }
            }
        }
        self.frame_events.clear();
        if self.events_left > 0 {
            for (i, &(index, ev_t)) in self.events.iter().enumerate() {
                if !self.fired[i] && ev_t <= t {
                    self.fired[i] = true;
                    self.events_left -= 1;
                    self.frame_events.push((index, ev_t));
                    self.touched_events |= position_bit(index);
                }
            }
        }
        self.judged.clear();
        Ok(())
    }

    pub(super) fn finish_frame_internal(
        &mut self,
        t: i32,
        results: Vec<(LiveNote, i32)>,
        raw: &[RawJudgedNote],
    ) -> Result<(), Error> {
        self.finish_frame_results(t, &results, raw)
    }

    /// Brings the score cursor to `score_t`, advancing it without a frame walk when no command or fixed score is
    /// pending, or running the native calculation otherwise.
    fn settle_score(&mut self, score_t: i32) -> Result<(), Error> {
        if self.score.is_clean_at(score_t) {
            return Ok(());
        }
        if self.score.can_advance_quiet_to(score_t) {
            self.score.advance_quiet(score_t);
            Ok(())
        } else {
            let info = self.gk.as_ref().map(|g| &g.ctrl as &dyn GekisouComboInfo);
            self.score.calculate(score_t, &self.combo, info)?;
            Ok(())
        }
    }

    fn finish_frame_results(
        &mut self,
        t: i32,
        results: &[(LiveNote, i32)],
        raw: &[RawJudgedNote],
    ) -> Result<(), Error> {
        let frame_rank_confirmation = self.frame_rank_confirmation.take();
        // LiveExecutor.OnUpdate (Assist level) runs after FT, before UpdateCurrentFrameParameters.
        if let Some(runtime) = self.raw_runtime.as_mut() {
            runtime.after_ft(results)?;
        }
        // Native SimulatorStatus.FinishedAllNoteUpdate: totalNoteCount > 0 && doneCount >= totalNoteCount.
        // Every Done transition in UpdaterBase fires _onNoteJudgement, so distinct judged note ids count Done notes.
        for &(id, _, _) in &self.judged {
            self.done_note_ids.insert(id);
        }
        let finished_all_note_update = !self.notes.is_empty() && self.done_note_ids.len() >= self.notes.len();
        // FTLiveSimulator.GetComboEvaluationTimeMs: finishedAllNoteUpdate ? int.MaxValue : currentTimeMs.
        let eval_t = if finished_all_note_update { i32::MAX } else { t };
        // LiveExecutor.GetScoreCalculateTimeMs: finishedAllNoteUpdate ? max(t, CalculationEndTimeMs) : t.
        let score_t = if finished_all_note_update { t.max(self.calculation_end_time_ms) } else { t };
        // The live combo controller consumes the simulator's frame delta, not the score combo directly.
        let simulator_combo = self.combo.timing_combo(eval_t)?;
        let added_combo = simulator_combo.wrapping_sub(self.simulator_previous_combo).max(0);
        self.simulator_previous_combo = simulator_combo;
        if results.iter().any(|(_, judgement)| matches!(judgement, 1 | 2)) {
            self.current_combo = 0;
        }
        self.current_combo = self.current_combo.wrapping_add(added_combo);
        // note damage, frozen life and the note score commands
        for (result_index, &(n, conv)) in results.iter().enumerate() {
            self.life.add_note_damage(n.time_ms, conv)?;
            let life = self.life.get_life_at_ms(n.time_ms)?;
            // LiveScoreController.AddNoteScore checks the operation table before converting the score type.
            // Unscored simulator results (including type 122 / Pass) still reach life, combo and callbacks.
            let is_scored = if !self.scored_note_overflow && (0..64).contains(&n.note_operate_type) {
                (self.scored_note_mask >> n.note_operate_type) & 1 != 0
            } else {
                self.score.calc.note_factor_percent.contains_key(&n.note_operate_type)
            };
            if is_scored {
                let score_type = convert_score_type(conv as i64)?;
                self.score.add_note(NoteCommand::new(n.time_ms, life, n.note_id, n.note_operate_type, score_type));
            }
            // Window limit callbacks per consumed result (UpdateCurrentFrameParameters).
            if let (Some(note), Some(runtime)) = (raw.get(result_index), self.raw_runtime.as_mut()) {
                runtime.on_executor_judgement(*note)?;
            }
        }
        if let Some(runtime) = self.raw_runtime.as_mut() {
            runtime.frame_finish();
        }
        self.settle_score(score_t)?;
        // skills
        #[cfg(feature = "search-diagnostics")]
        if let Some(mut probes) = self.rush_probes.take() {
            let observed = probes.observe(self);
            self.rush_probes = Some(probes);
            observed?;
        }
        let inp =
            FrameInput { time_ms: t, music_length_ms: self.music_length_ms, is_live_finished: self.is_live_finished };
        for &si in &self.enabled_live {
            self.live[si].trigger = TriggerResult::default();
        }
        if !self.frame_events.is_empty() {
            let mut pushed = false;
            for pool in &mut self.live_pools {
                if let Some(&(_, time_ms)) =
                    self.frame_events.iter().rev().find(|&&(index, _)| index as i64 == pool.member as i64)
                {
                    let si =
                        pool.available.pop_front().ok_or_else(|| Error::Game("live skill pool is empty".into()))?;
                    let s = &mut self.live[si];
                    s.trigger = TriggerResult { is_trigger: true, time_ms, end_time_ms: None, frame_execute_count: 1 };
                    // Execute calls Stay, not UpdateEndFrame: counters and checker state survive.
                    for e in &mut s.effects {
                        e.state.state = STAY;
                        e.state.released_on_execute = None;
                    }
                    self.enabled_live.push(si);
                    pushed = true;
                }
            }
            if pushed {
                self.enabled_live
                    .sort_by_key(|&i| self.live[i].key.wrapping_mul(10).wrapping_add(self.live[i].index as i64));
            }
        }
        let mask_path = self.cond.len() <= 64;
        let mut asleep_mask = 0u64;
        let mut recomputed = false;
        if mask_path {
            let events_nonempty = !self.frame_events.is_empty();
            let gk_present = self.gk.is_some();
            let mission_mask = if let Some(g) = self.gk.as_ref() {
                let c = &g.ctrl;
                let cur_mission = if c.current_playing_index >= 0 {
                    Some(c.ranges[c.current_playing_index as usize].mission)
                } else {
                    None
                };
                self.gate_missions.iter().enumerate().fold(0u64, |m, (b, &mission)| {
                    let open =
                        cur_mission == Some(mission) || c.state_updates.iter().any(|&i| c.ranges[i].mission == mission);
                    if open { m | (1u64 << b) } else { m }
                })
            } else {
                0
            };
            if !self.cond_asleep_valid
                || events_nonempty
                || self.cond_asleep_events
                || inp.is_live_finished != self.cond_asleep_finished
                || gk_present != self.cond_asleep_gk
                || mission_mask != self.cond_asleep_missions
            {
                let mut mask = 0u64;
                let mut idle_mask = 0u64;
                let mut exec_mask = 0u64;
                let gk = self.gk.as_ref().map(|g| &g.ctrl);
                for (ui, c) in self.cond.iter().enumerate() {
                    let bit = 1u64 << ui;
                    if c.updater.sleeps(&self.frame_events, inp.is_live_finished, gk) {
                        mask |= bit;
                    }
                    if c.updater.has_idle_plan() {
                        idle_mask |= bit;
                    }
                    if c.updater.is_executing() {
                        exec_mask |= bit;
                    }
                }
                self.cond_asleep_mask = mask;
                self.cond_asleep_valid = true;
                self.cond_asleep_events = events_nonempty;
                self.cond_asleep_finished = inp.is_live_finished;
                self.cond_asleep_gk = gk_present;
                self.cond_asleep_missions = mission_mask;
                self.cond_idle_mask = idle_mask;
                self.cond_exec_mask = exec_mask;
                recomputed = true;
            }
            asleep_mask = self.cond_asleep_mask;
        } else {
            for c in self.cond.iter_mut() {
                c.updater.begin_frame();
            }
        }
        let mut quiet_mask = 0u64;
        if mask_path
            && self.frame_events.is_empty()
            && !inp.is_live_finished
            && self.gk.as_ref().is_none_or(|g| g.ctrl.state_updates.is_empty())
        {
            let now = i64::from(t);
            let judged_empty = self.judged.is_empty();
            if !self.cond_quiet_valid
                || self.cond_quiet_dirty
                || self.cond_quiet_judged != judged_empty
                || now >= self.cond_quiet_until
            {
                let mut mask = 0u64;
                let mut until = i64::MAX;
                for (ui, c) in self.cond.iter().enumerate() {
                    if let Some(guard) = c.updater.quiet_guard()
                        && now < guard
                        && (!c.updater.quiet_needs_no_judged() || judged_empty)
                        && (!c.updater.quiet_touches() || self.touched_skills & position_bit(c.member as i32) != 0)
                    {
                        mask |= 1u64 << ui;
                        until = until.min(guard);
                    }
                }
                self.cond_quiet_mask = mask;
                self.cond_quiet_until = until;
                self.cond_quiet_valid = true;
                self.cond_quiet_dirty = false;
                self.cond_quiet_judged = judged_empty;
            }
            quiet_mask = self.cond_quiet_mask;
        }
        let all_bits =
            if mask_path { if self.cond.len() == 64 { u64::MAX } else { (1u64 << self.cond.len()) - 1 } } else { 0 };
        let mut skip_mask = asleep_mask | quiet_mask;
        let judged_empty = self.judged.is_empty();
        let gk_present = self.gk.is_some();
        let quiet_inputs = self.frame_events.is_empty()
            && !inp.is_live_finished
            && self.gk.as_ref().is_none_or(|g| g.ctrl.state_updates.is_empty());
        if quiet_inputs && (!self.live_quiet_valid || self.live_quiet_dirty) {
            let rows = &self.rows;
            for i in 0..self.enabled_live.len() {
                let si = self.enabled_live[i];
                self.live[si].refresh_quiet(rows, gk_present);
            }
            self.live_quiet_valid = true;
            self.live_quiet_dirty = false;
        }
        let mut live_processed = false;
        let (mut listed, mut updated, mut live_effects) = (
            std::mem::take(&mut self.scratch.listed),
            std::mem::take(&mut self.scratch.updated),
            std::mem::take(&mut self.scratch.live_effects),
        );
        let mut sleeping = FrameSleep::default();
        let mut begun_mask = 0u64;
        let all_skipped = mask_path
            && self.phase_life.is_none()
            && (skip_mask & all_bits) == all_bits
            && (self.enabled_live.is_empty()
                || (quiet_inputs
                    && self.enabled_live.iter().all(|&si| self.live[si].quiet_at(i64::from(t), judged_empty))));
        for ph in PHASES {
            if all_skipped {
                break;
            }
            listed.clear();
            if let Some(phase_life) = self.phase_life.as_mut() {
                phase_life[(ph - 1) as usize] = self.life.peek_life_at_ms(t)?;
            }
            live_effects.clear();
            if self.reads_live_effects {
                for &si in &self.enabled_live {
                    let s = &self.live[si];
                    for e in &s.effects {
                        live_effects.push(conditions::LiveEffectSnapshot {
                            member: s.member,
                            state: e.state.state,
                            act: e.act,
                            execute_ms: e.state.execute_ms,
                            extended_ms: e.state.extended_ms,
                        });
                    }
                }
            }
            if mask_path && self.enabled_live.is_empty() && (skip_mask & all_bits) == all_bits {
                continue;
            }
            let mut snapshot_offset = 0usize;
            for &si in &self.enabled_live {
                let effect_len = self.live[si].effects.len();
                if quiet_inputs && self.live[si].quiet_at(i64::from(t), judged_empty) {
                    snapshot_offset += effect_len;
                    continue;
                }
                live_processed = true;
                if self.live[si].parent_state == END_FRAME {
                    let s = &mut self.live[si];
                    s.parent_state = STAY;
                    // Parent cleanup calls Stay; it must not reset cumulative counters.
                    for e in &mut s.effects {
                        e.state.state = STAY;
                        e.state.released_on_execute = None;
                    }
                    if self.reads_live_effects {
                        for dst in &mut live_effects[snapshot_offset..snapshot_offset + effect_len] {
                            dst.state = STAY;
                        }
                    }
                    snapshot_offset += effect_len;
                    continue;
                }
                let mut changed = false;
                for ei in 0..effect_len {
                    if ph < 1 || self.live[si].effects[ei].phase == ph {
                        let effect_changed = {
                            let gk_view = self.gk.as_ref().map(|g| GkView {
                                ctrl: &g.ctrl,
                                prev_lots: &g.prev_lots,
                                prev_lot_ms: g.prev_lot_ms,
                            });
                            let mut ctx = CheckCtx {
                                life: &mut self.life,
                                random: &mut self.random,
                                frame_time: t,
                                current_combo: self.current_combo,
                                judged: &self.judged,
                                events: &self.frame_events,
                                live_effects: &live_effects,
                                gk: gk_view,
                                prev_confirmed_rank: frame_rank_confirmation,
                            };
                            let s = &mut self.live[si];
                            s.effects[ei].update(inp, s.trigger, &mut ctx)?
                        };
                        if effect_changed {
                            changed = true;
                            if self.reads_live_effects {
                                let e = &self.live[si].effects[ei];
                                let dst = &mut live_effects[snapshot_offset + ei];
                                dst.state = e.state.state;
                                dst.execute_ms = e.state.execute_ms;
                                dst.extended_ms = e.state.extended_ms;
                            }
                        }
                    }
                }
                if changed {
                    let s = &mut self.live[si];
                    s.parent_state = aggregate_live_state(&s.effects);
                }
                for (ei, e) in self.live[si].effects.iter().enumerate() {
                    if e.state.state != STAY
                        && (ph < 1 || e.phase == ph)
                        && self.rows[e.row].applier.observes(e.state.state)
                    {
                        listed.push(Listed::Live { skill: si, effect: ei });
                    }
                }
                snapshot_offset += effect_len;
            }
            let gk_view =
                self.gk.as_ref().map(|g| GkView { ctrl: &g.ctrl, prev_lots: &g.prev_lots, prev_lot_ms: g.prev_lot_ms });
            let mut ctx = CheckCtx {
                life: &mut self.life,
                random: &mut self.random,
                frame_time: t,
                current_combo: self.current_combo,
                judged: &self.judged,
                events: &self.frame_events,
                live_effects: &live_effects,
                gk: gk_view,
                prev_confirmed_rank: frame_rank_confirmation,
            };
            if mask_path {
                if ph == PHASES[0] && !recomputed {
                    #[cfg(any(test, feature = "search-diagnostics"))]
                    super::idle_plan::skipped_n((asleep_mask & self.cond_idle_mask).count_ones());
                }
                let mut active_bits = (!skip_mask) & all_bits;
                if active_bits != 0 {
                    self.cond_quiet_dirty = true;
                }
                while active_bits != 0 {
                    let ui = active_bits.trailing_zeros() as usize;
                    let bit = 1u64 << ui;
                    active_bits &= active_bits - 1;
                    let c = &mut self.cond[ui];
                    if begun_mask & bit == 0 {
                        c.updater.begin_frame();
                        begun_mask |= bit;
                    }
                    let draws = ctx.random.draws();
                    c.updater.update_into(ph, inp, &mut ctx, &mut updated)?;
                    if !updated.is_empty() || ctx.random.draws() != draws {
                        self.touched_skills |= position_bit(c.member as i32);
                    }
                    for &x in &updated {
                        let updater = &c.updater.updaters[x];
                        if updater.state.state != STAY
                            && self.rows[c.updater.effect(updater.effect).row].applier.observes(updater.state.state)
                        {
                            listed.push(Listed::Cond { updater: ui, u: x });
                        }
                    }
                    let now_exec = c.updater.is_executing();
                    if c.updater.asleep() {
                        #[cfg(any(test, feature = "search-diagnostics"))]
                        {
                            asleep_mask |= bit;
                        }
                        skip_mask |= bit;
                    }
                    if now_exec != (self.cond_exec_mask & bit != 0) {
                        if now_exec {
                            self.cond_exec_mask |= bit;
                        } else {
                            self.cond_exec_mask &= !bit;
                        }
                        self.cond_asleep_valid = false;
                    }
                }
            } else {
                for (ui, c) in self.cond.iter_mut().enumerate() {
                    if sleeping.skip(ph, ui, &c.updater, ctx.events, inp.is_live_finished, ctx.gk.map(|g| g.ctrl)) {
                        continue;
                    }
                    let draws = ctx.random.draws();
                    c.updater.update_into(ph, inp, &mut ctx, &mut updated)?;
                    if !updated.is_empty() || ctx.random.draws() != draws {
                        self.touched_skills |= position_bit(c.member as i32);
                    }
                    for &x in &updated {
                        let updater = &c.updater.updaters[x];
                        if updater.state.state != STAY
                            && self.rows[c.updater.effect(updater.effect).row].applier.observes(updater.state.state)
                        {
                            listed.push(Listed::Cond { updater: ui, u: x });
                        }
                    }
                }
            }
            if !listed.is_empty() {
                self.cond_quiet_dirty = true;
                self.live_quiet_dirty = true;
            }
            for &item in &listed {
                self.apply(item)?;
            }
        }
        (self.scratch.listed, self.scratch.updated, self.scratch.live_effects) = (listed, updated, live_effects);
        if live_processed {
            self.live_quiet_dirty = true;
        }
        // EndFrame: a newly freed instance is not available to this frame's triggers.
        for &si in &self.enabled_live {
            let s = &self.live[si];
            if s.parent_state == STAY {
                let pool = self
                    .live_pools
                    .iter_mut()
                    .find(|p| p.key == s.key && p.member == s.member)
                    .ok_or_else(|| Error::Game("missing live skill pool".into()))?;
                pool.available.push_back(si);
            }
        }
        self.enabled_live.retain(|&si| self.live[si].parent_state != STAY);
        self.life.sync_current_life(t)?;
        let luck_end_ms = self.gk.as_ref().and_then(|g| {
            let active_luck = g.ctrl.current_playing_index >= 0 && {
                let cur = g.ctrl.current_playing_index as usize;
                g.ctrl.ranges[cur].mission == gekisou::M_LUCK
                    && matches!(g.ctrl.states[cur].state, gekisou::S_START | gekisou::S_PLAYING)
            };
            if active_luck {
                return None;
            }
            g.ctrl
                .state_updates
                .iter()
                .rev()
                .find(|&&i| g.ctrl.ranges[i].mission == gekisou::M_LUCK && g.ctrl.states[i].state == gekisou::S_END)
                .map(|&i| g.ctrl.ranges[i].end_ms)
        });
        if let Some(end_ms) = luck_end_ms {
            let probe_time = engine::clamp_music(end_ms.wrapping_add(1), self.music_length_ms);
            self.score.bounds_potential_skills(probe_time, t);
        } else {
            self.score.bounds_potential_skills(t, t);
            // An untimed sustained score-up that ends at or after the music length files its end there.
            if self.music_length_ms > 0 && self.music_length_ms < t {
                self.score.bounds_potential_skills(self.music_length_ms, t);
            }
        }
        self.settle_score(score_t)?;
        self.frame_score = self.score.score;
        if self.gk.is_some() {
            self.gekisou_after(t, results)?;
        }
        self.frames_played += 1;
        if self.record_trace {
            self.trace.push((t, self.score.score));
        }
        Ok(())
    }
}
