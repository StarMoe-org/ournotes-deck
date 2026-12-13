//! The skill effect state machine and the condition skill updater (snap, Gekisou and Gekisou support skills).
//!
//! An effect state moves Stay -> ExecuteFrame (started, with the trigger time) -> Executing -> EndFrame (with the
//! finish time) -> Stay. Appliers act on ExecuteFrame and EndFrame (some also on Executing). An effect with a
//! cumulative condition carries its count in the state while it runs.

use std::collections::VecDeque;

use super::conditions::{CheckCtx, Checker, Cumulative};
use super::gekisou::{Controller, M_ALL};
use crate::error::Error;
use crate::num::{FxHashMap, ceil_to_i32};

pub(crate) const STAY: u8 = 0;
pub(crate) const EXECUTE_FRAME: u8 = 2;
pub(crate) const EXECUTING: u8 = 3;
pub(crate) const END_FRAME: u8 = 4;

/// Trigger types of condition skills.
pub(crate) const ONE_SHOT: i64 = 1;
pub(crate) const SUSTAINED: i64 = 2;

/// Effect updaters per effect.
const POOL: usize = 5;

/// Shared by the real trigger updater and the LUCK replay's direct 7021 probes.
pub(crate) fn mission_gate_open(gate: Option<i64>, ctx: &CheckCtx) -> Result<bool, Error> {
    let Some(mission) = gate else { return Ok(true) };
    if mission == M_ALL {
        return Ok(true);
    }
    let c = ctx.gk.ok_or_else(|| Error::Unsupported("Gekisou skill in a live without Gekisou".into()))?.ctrl;
    Ok(mission_open(c, mission))
}

/// Whether the gate of `mission` (a mission, not [`M_ALL`]) is open this frame: a range of the mission changed state
/// or is the playing range.
#[inline]
fn mission_open(c: &Controller, mission: i64) -> bool {
    if c.state_updates.iter().any(|&i| c.ranges[i].mission == mission) {
        return true;
    }
    let i = c.current_playing_index;
    i >= 0 && c.ranges[i as usize].mission == mission
}

/// One effect state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EffectState {
    /// 0 Stay, 2 ExecuteFrame, 3 Executing, 4 EndFrame.
    pub state: u8,
    pub execute_ms: i32,
    pub finish_ms: i32,
    /// Duration added by extensions, in ms.
    pub extended_ms: f32,
    /// The cumulative condition's count (kept after the effect ends).
    pub cumulative_count: i64,
    /// The cumulative condition's unit and maximum count (0 without one).
    pub cumulative_unit: i64,
    pub cumulative_max: i64,
}

impl Default for EffectState {
    fn default() -> Self {
        // The client's effect state starts with -1 in both timestamp fields.
        // An unused pool instance has no execution or finish time yet.
        Self {
            state: STAY,
            execute_ms: -1,
            finish_ms: -1,
            extended_ms: 0.0,
            cumulative_count: 0,
            cumulative_unit: 0,
            cumulative_max: 0,
        }
    }
}

impl EffectState {
    /// A timed finish that a later update can file at an earlier music time.
    /// The elapsed-time comparison rounds to binary32 before deciding whether
    /// this timestamp has passed. Its unwrapped value is nondecreasing in
    /// nonnegative extensions.
    pub(super) fn pending_finish_ms(&self, act: f32) -> Option<i32> {
        if !matches!(self.state, EXECUTE_FRAME | EXECUTING) || act.is_nan() || act <= 0.0 {
            return None;
        }
        let duration = act * 1000f32 + self.extended_ms;
        // No rounded i32 elapsed time is strictly above this duration.
        if duration.is_nan() || duration >= i32::MAX as f32 {
            return None;
        }
        Some(self.execute_ms.wrapping_add(ceil_to_i32(duration)))
    }
}

/// The frame values the updaters read.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameInput {
    pub time_ms: i32,
    pub music_length_ms: i32,
    pub is_live_finished: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TriggerResult {
    pub is_trigger: bool,
    pub time_ms: i32,
    pub end_time_ms: Option<i32>,
}

const NO_TRIGGER: TriggerResult = TriggerResult { is_trigger: false, time_ms: 0, end_time_ms: None };

#[inline]
pub(super) fn clamp_music(time_ms: i32, music_length_ms: i32) -> i32 {
    if music_length_ms > 0 && music_length_ms <= time_ms { music_length_ms } else { time_ms }
}

#[inline]
fn finish_frame_time_ms(inp: FrameInput, trigger: TriggerResult) -> i32 {
    trigger.end_time_ms.unwrap_or(inp.time_ms)
}

/// The checkers an effect update may ask.
pub(crate) struct UpdateCheckers<'c> {
    /// Start condition (asked in Stay on every update).
    pub condition: Option<&'c mut Checker>,
    /// Release condition (ends an executing effect).
    pub release: Option<&'c mut Checker>,
}

/// One update of an effect state.
pub(crate) fn effect_update(
    st: &mut EffectState,
    act: f32,
    inp: FrameInput,
    trigger: TriggerResult,
    checkers: UpdateCheckers,
    finish_frame: bool,
    ctx: &mut CheckCtx,
) -> Result<bool, Error> {
    match st.state {
        STAY => {
            let ok = match checkers.condition {
                None => true,
                Some(c) => c.check(ctx)?.0,
            };
            if ok && trigger.is_trigger {
                st.state = EXECUTE_FRAME;
                st.execute_ms = trigger.time_ms;
            }
            Ok(ok && trigger.is_trigger)
        }
        EXECUTE_FRAME => {
            let t = inp.time_ms;
            if finish_frame {
                st.state = END_FRAME;
                st.finish_ms = finish_frame_time_ms(inp, trigger);
            } else if checkers.release.is_some() {
                st.state = EXECUTING;
            } else {
                let dur = act * 1000f32 + st.extended_ms;
                let elapsed = t.wrapping_sub(st.execute_ms) as f32;
                if dur > elapsed {
                    st.state = EXECUTING;
                } else {
                    st.state = END_FRAME;
                    st.finish_ms = t;
                }
            }
            Ok(true)
        }
        EXECUTING => {
            let (released, release_override) = match checkers.release {
                None => (false, None),
                Some(c) => {
                    let hit = c.check(ctx)?.0;
                    (hit, if hit { c.override_time() } else { None })
                }
            };
            let dur = act * 1000f32 + st.extended_ms;
            let elapsed = inp.time_ms.wrapping_sub(st.execute_ms) as f32;
            let by_time = dur < elapsed && act > 0f32;
            if !(released || finish_frame || by_time) {
                return Ok(false);
            }
            st.state = END_FRAME;
            let mut finish = if released {
                release_override.unwrap_or(if finish_frame { finish_frame_time_ms(inp, trigger) } else { inp.time_ms })
            } else if finish_frame {
                finish_frame_time_ms(inp, trigger)
            } else {
                st.execute_ms.wrapping_add(ceil_to_i32(dur))
            };
            if inp.music_length_ms > 0 && inp.music_length_ms <= finish {
                finish = inp.music_length_ms;
            }
            st.finish_ms = finish;
            Ok(true)
        }
        END_FRAME => {
            st.state = STAY;
            Ok(true)
        }
        s => Err(Error::Game(format!("effect state {s} out of range"))),
    }
}

/// Whether a sustained effect has an activation time: `act > 0` and not approximately `int.MaxValue`.
fn has_activation_time(act: f32) -> bool {
    if act.is_nan() || act <= 0f32 {
        return false;
    }
    let big = 2147483647f32;
    let m = act.abs().max(big);
    let tol = (m * 1e-6f32).max(f32::from_bits(1) * 8f32);
    tol <= (big - act).abs()
}

/// One effect of a condition skill.
#[derive(Clone, Debug)]
pub(crate) struct CondEffect {
    pub effect_id: i64,
    pub trigger_type: i64,
    pub act: f32,
    pub phase: i64,
    pub trigger: Option<Checker>,
    pub condition: Option<Checker>,
    pub execute_limit: i64,
    pub reset: Option<Checker>,
    /// Index of the effect's row data in the model.
    pub row: usize,
    /// The cumulative condition (each effect updater counts its own).
    pub cumulative: Option<Cumulative>,
}

/// An effect updater of a condition skill: its own state, release checker and cumulative counter.
#[derive(Clone, Debug)]
pub(crate) struct EffectUpdater {
    pub effect: usize,
    pub index: usize,
    pub state: EffectState,
    pub(super) release: Option<Checker>,
    phase: i64,
    cumulative: Option<Cumulative>,
}

impl EffectUpdater {
    fn update(
        &mut self,
        act: f32,
        inp: FrameInput,
        trigger: TriggerResult,
        finish_frame: bool,
        ctx: &mut CheckCtx,
    ) -> Result<bool, Error> {
        let s0 = self.state.state;
        let checkers = UpdateCheckers { condition: None, release: self.release.as_mut() };
        let r = effect_update(&mut self.state, act, inp, trigger, checkers, finish_frame, ctx)?;
        if let Some(c) = self.cumulative.as_mut() {
            let s1 = self.state.state;
            if (s0 == STAY && s1 == EXECUTE_FRAME) || s0 == EXECUTE_FRAME || (s0 == EXECUTING && s1 == EXECUTING) {
                self.state.cumulative_count = c.update_count(ctx)?;
            } else if s0 == END_FRAME {
                c.reset();
            }
        }
        Ok(r)
    }

    /// 1.3.1 `SkillEffectUpdater.UpdateCumulativeValueOnly`: refreshes cumulative count when present and returns
    /// whether a cumulative condition is attached.
    fn update_cumulative_only(&mut self, ctx: &mut CheckCtx) -> Result<bool, Error> {
        if let Some(c) = self.cumulative.as_mut() {
            self.state.cumulative_count = c.update_count(ctx)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

/// A sustained effect: a single current updater without a duration, or overlapping timed updaters.
#[derive(Clone, Debug)]
struct Sustained {
    queue: VecDeque<usize>,
    current: Option<usize>,
    enabled: bool,
    timed: bool,
    executing: Vec<usize>,
}

/// A residual observer for one-shot rows whose only possible trigger is a member's
/// live event. An empty member list means every trigger is the pure Fixed(false).
/// Effect metadata is immutable after construction; checker state may still change.
#[derive(Clone, Debug)]
struct IdleTriggerPlan {
    members: Vec<i32>,
}

impl IdleTriggerPlan {
    fn compile(effects: &[CondEffect]) -> Option<Self> {
        if effects.is_empty() {
            return None;
        }
        let mut members = Vec::new();
        for effect in effects {
            if effect.trigger_type != ONE_SHOT || effect.reset.is_some() {
                return None;
            }
            match effect.trigger.as_ref()? {
                Checker::Fixed(false) => {}
                Checker::SameMemberLiveSkill(member) => {
                    if !members.contains(member) {
                        members.push(*member);
                    }
                }
                // In particular, never infer purity from an AND/OR/NOT result:
                // short-circuit checks can reset counters or consume SKILL RNG.
                _ => return None,
            }
        }
        Some(Self { members })
    }

    fn quiet(&self, events: &[(i32, i32)]) -> bool {
        !events.iter().any(|(member, _)| self.members.contains(member))
    }
}

/// Native phases containing effects. Other phase values keep the general update path.
/// Effect phases are immutable after construction; the diagnostic idle-plan switch also disables this gate.
#[derive(Clone, Copy, Debug)]
pub(super) struct EffectPhases(u8);

impl EffectPhases {
    const ALL: Self = Self(3);

    pub(super) fn compile(phases: impl Iterator<Item = i64>) -> Self {
        #[cfg(any(test, feature = "search-diagnostics"))]
        if !super::idle_plan::enabled() {
            return Self::ALL;
        }
        Self(phases.fold(0, |mask, phase| {
            mask | match phase {
                1 => 1,
                2 => 2,
                _ => 0,
            }
        }))
    }

    #[inline]
    pub(super) fn observes(self, phase: i64) -> bool {
        match phase {
            1 => self.0 & 1 != 0,
            2 => self.0 & 2 != 0,
            _ => true,
        }
    }
}

/// The updater of one condition skill.
#[derive(Clone, Debug)]
pub(crate) struct ConditionSkillUpdater {
    effects: Vec<CondEffect>,
    phases: EffectPhases,
    sorted: Vec<usize>,
    pub updaters: Vec<EffectUpdater>,
    stacks: Vec<Vec<usize>>,
    sustained: Vec<Option<Sustained>>,
    executing: Vec<usize>,
    execute_count: FxHashMap<i64, i64>,
    trigger_checked: bool,
    cache: Vec<Option<TriggerResult>>,
    /// Gekisou (support) skills trigger only while a range of this mission is concerned (4: always).
    gate: Option<i64>,
    idle_plan: Option<IdleTriggerPlan>,
    idle_frame: bool,
    /// The gate keeps this frame's triggers closed (or the live finished) and no one-shot instance executes: every
    /// phase of the frame then only clears the trigger cache.
    gated_frame: bool,
}

impl ConditionSkillUpdater {
    /// `release(e)` builds a fresh release checker for an updater of effect `e`; `gate` is the mission of a Gekisou
    /// (support) skill.
    pub(crate) fn new(
        effects: Vec<CondEffect>,
        mut release: impl FnMut(usize) -> Result<Option<Checker>, Error>,
        gate: Option<i64>,
    ) -> Result<ConditionSkillUpdater, Error> {
        let idle_plan = IdleTriggerPlan::compile(&effects);
        #[cfg(any(test, feature = "search-diagnostics"))]
        let idle_plan = {
            let enabled = super::idle_plan::enabled();
            super::idle_plan::built(idle_plan.is_some(), enabled);
            if enabled { idle_plan } else { None }
        };
        let mut ids: Vec<i64> = effects.iter().map(|e| e.effect_id).collect();
        ids.sort_unstable();
        if ids.windows(2).any(|w| w[0] == w[1]) {
            return Err(Error::Master("condition skill with a duplicate effect id".into()));
        }
        let mut sorted: Vec<usize> = (0..effects.len()).collect();
        sorted.sort_by_key(|&e| effects[e].effect_id);
        let mut updaters = Vec::new();
        let mut stacks = vec![Vec::new(); effects.len()];
        let mut sustained = vec![None; effects.len()];
        for (e, ef) in effects.iter().enumerate() {
            if ef.trigger_type != ONE_SHOT && ef.trigger_type != SUSTAINED {
                continue;
            }
            let mut pool = Vec::with_capacity(POOL);
            for index in 0..POOL {
                pool.push(updaters.len());
                let mut state = EffectState::default();
                if let Some(c) = &ef.cumulative {
                    state.cumulative_count = c.init_count();
                    state.cumulative_unit = c.unit();
                    state.cumulative_max = c.max();
                }
                updaters.push(EffectUpdater {
                    effect: e,
                    index,
                    state,
                    release: release(e)?,
                    phase: ef.phase,
                    cumulative: ef.cumulative.clone(),
                });
            }
            if ef.trigger_type == ONE_SHOT {
                stacks[e] = pool;
            } else {
                sustained[e] = Some(Sustained {
                    queue: pool.into(),
                    current: None,
                    enabled: false,
                    timed: has_activation_time(ef.act),
                    executing: Vec::new(),
                });
            }
        }
        let n = effects.len();
        // Keep the general path's error for an unsupported trigger type, even in a phase with no updater.
        let phases = if effects.iter().all(|effect| matches!(effect.trigger_type, ONE_SHOT | SUSTAINED)) {
            EffectPhases::compile(effects.iter().map(|effect| effect.phase))
        } else {
            EffectPhases::ALL
        };
        Ok(ConditionSkillUpdater {
            effects,
            phases,
            sorted,
            updaters,
            stacks,
            sustained,
            executing: Vec::new(),
            execute_count: FxHashMap::default(),
            trigger_checked: false,
            cache: vec![None; n],
            gate,
            idle_plan,
            idle_frame: false,
            gated_frame: false,
        })
    }

    /// Whether the Gekisou gate lets the triggers be checked this frame.
    fn gate_open(&self, ctx: &CheckCtx) -> Result<bool, Error> {
        mission_gate_open(self.gate, ctx)
    }

    pub(crate) fn begin_frame(&mut self) {
        self.trigger_checked = false;
        self.idle_frame = false;
        self.gated_frame = false;
    }

    /// Whether an earlier call of this frame found the skill idle or its triggers closed. Every later call of the frame
    /// then returns at once without reading the context or changing the skill, so a frame loop may skip it.
    #[inline]
    pub(crate) fn asleep(&self) -> bool {
        self.idle_frame || self.gated_frame
    }

    /// Whether the first call of a frame (with the frame's fired `events`, `finished` input and Gekisou controller
    /// `gk`) would put the skill to sleep: no instance runs, and the idle plan admits the events or the triggers are
    /// closed. Such a frame reads no checker, draws nothing and lists no updater; it only sets this frame's trigger
    /// cache and flags, which the first call of any later frame rewrites before reading them. A frame loop may
    /// therefore skip the skill for the whole frame. False when the gate check would fail (a mission gate without
    /// Gekisou), so that the call reports the failure.
    #[inline]
    pub(crate) fn sleeps(&self, events: &[(i32, i32)], finished: bool, gk: Option<&Controller>) -> bool {
        if !self.executing.is_empty() {
            return false;
        }
        let mission = self.gate.filter(|&mission| mission != M_ALL);
        if mission.is_some() && gk.is_none() {
            return false;
        }
        if self.idle_plan.as_ref().is_some_and(|plan| plan.quiet(events)) {
            #[cfg(any(test, feature = "search-diagnostics"))]
            super::idle_plan::skipped();
            return true;
        }
        finished || mission.zip(gk).is_some_and(|(mission, c)| !mission_open(c, mission))
    }

    /// The effects of the skill (read only).
    pub(super) fn effects(&self) -> &[CondEffect] {
        &self.effects
    }

    /// Renumber the effect rows, for a model whose row list is renumbered the same way. The rows are read only
    /// through these numbers.
    pub(super) fn renumber_rows(&mut self, mut number: impl FnMut(usize) -> usize) {
        for effect in &mut self.effects {
            effect.row = number(effect.row);
        }
    }

    /// Relabel identities on a private cache-key snapshot, never on an executing model. Keep the
    /// already compiled order and all aliases: native wrapping may make that order differ from row
    /// order, and distinct updater pools can share the same actual state key.
    pub(super) fn canonicalize_cache_ids(&mut self, label: &mut impl FnMut(i64) -> i64) {
        for effect in &mut self.effects {
            effect.effect_id = label(effect.effect_id);
        }
        self.execute_count = self.execute_count.drain().map(|(id, count)| (label(id), count)).collect();
    }

    /// Installs semantic probability checks on the selected score rows before recording. Replacing
    /// probability leaves preserves every trigger/reset property used to compile the idle plan.
    pub(super) fn condition_score_probabilities(&mut self, score_rows: &[bool]) -> Result<bool, Error> {
        let mut found = false;
        for effect in &mut self.effects {
            if score_rows[effect.row] {
                for checker in [&mut effect.trigger, &mut effect.condition, &mut effect.reset] {
                    found |= super::nominal_expectation::condition_checker(checker)?;
                }
            }
        }
        for updater in &mut self.updaters {
            if score_rows[self.effects[updater.effect].row] {
                found |= super::nominal_expectation::condition_checker(&mut updater.release)?;
            }
        }
        Ok(found)
    }

    /// Folds the life comparisons of the conditions of the effects whose row `folds` over the life range `range`
    /// ([`Checker::fold_life`]). An effect reads its condition only once it triggered, so the triggers, the resets
    /// and the idle plan stand.
    pub(super) fn fold_life_conditions(&mut self, range: (i32, i32), folds: impl Fn(usize) -> bool) {
        for effect in &mut self.effects {
            if folds(effect.row)
                && let Some(condition) = effect.condition.as_mut()
            {
                condition.fold_life(range);
            }
        }
    }

    /// Effect metadata stays private so a compiled idle plan cannot be invalidated
    /// by a caller replacing a trigger, reset checker or trigger type after build.
    pub(super) fn effect(&self, index: usize) -> &CondEffect {
        &self.effects[index]
    }

    pub(crate) fn gate_mission(&self) -> Option<i64> {
        self.gate
    }

    /// Moves the skill from performance position `from` to `map[from]`: effect ids (whose last digit is the position),
    /// the position checks of every checker and the idle plan's members.
    pub(crate) fn move_position(&mut self, map: &[usize], from: usize) {
        let shift = map[from] as i64 - from as i64;
        for ef in &mut self.effects {
            ef.effect_id = ef.effect_id.wrapping_add(shift);
            for c in [ef.trigger.as_mut(), ef.condition.as_mut(), ef.reset.as_mut()].into_iter().flatten() {
                c.move_positions(map);
            }
        }
        // The position shift can cross the signed boundary of a wrapped effect key.
        self.sorted.sort_by_key(|&e| self.effects[e].effect_id);
        for u in &mut self.updaters {
            if let Some(c) = u.release.as_mut() {
                c.move_positions(map);
            }
        }
        if let Some(plan) = self.idle_plan.as_mut() {
            for m in &mut plan.members {
                if let Some(&to) = usize::try_from(*m).ok().and_then(|i| map.get(i)) {
                    *m = to as i32;
                }
            }
        }
        self.execute_count = self.execute_count.drain().map(|(id, n)| (id.wrapping_add(shift), n)).collect();
    }

    fn update_one(
        &mut self,
        u: usize,
        inp: FrameInput,
        trigger: TriggerResult,
        finish_frame: bool,
        ctx: &mut CheckCtx,
    ) -> Result<bool, Error> {
        let act = self.effects[self.updaters[u].effect].act;
        self.updaters[u].update(act, inp, trigger, finish_frame, ctx)
    }

    /// Updates the skill for one phase; returns the effect updaters whose states the appliers see, in order.
    pub(crate) fn update(&mut self, phase: i64, inp: FrameInput, ctx: &mut CheckCtx) -> Result<Vec<usize>, Error> {
        let mut updated = Vec::new();
        self.update_into(phase, inp, ctx, &mut updated)?;
        Ok(updated)
    }

    /// [`ConditionSkillUpdater::update`] into a caller's buffer (cleared first), so a live reuses one allocation. The
    /// idle check stays small enough to inline into the frame loop; most calls of a live end there.
    #[inline]
    pub(crate) fn update_into(
        &mut self,
        phase: i64,
        inp: FrameInput,
        ctx: &mut CheckCtx,
        updated: &mut Vec<usize>,
    ) -> Result<(), Error> {
        updated.clear();
        if self.trigger_checked && !self.phases.observes(phase) {
            return Ok(());
        }
        // Keep active instances on the original path, including EndFrame -> Stay
        // recycling and instances of another phase. On an idle frame these admitted
        // triggers are pure false, so no condition, release, cumulative or applier is
        // observed. Preserve the exact trigger cache and finished/gate behavior.
        let first_idle = !self.trigger_checked
            && self.executing.is_empty()
            && self.idle_plan.as_ref().is_some_and(|plan| plan.quiet(ctx.events));
        if first_idle {
            self.trigger_checked = true;
            let open = !inp.is_live_finished
                && match self.gate_open(ctx) {
                    Ok(open) => open,
                    Err(e) => {
                        self.cache.fill(None);
                        return Err(e);
                    }
                };
            self.cache.fill(open.then_some(TriggerResult {
                is_trigger: false,
                time_ms: inp.time_ms,
                end_time_ms: None,
            }));
            self.idle_frame = true;
        } else if !self.trigger_checked && self.executing.is_empty() {
            let closed = inp.is_live_finished
                || match self.gate_open(ctx) {
                    Ok(open) => !open,
                    Err(e) => {
                        // The active path marks the frame checked and clears the cache before the gate fails.
                        self.trigger_checked = true;
                        self.cache.fill(None);
                        return Err(e);
                    }
                };
            if closed {
                // The active path would clear the cache and check nothing: no reset, trigger or sustained effect
                // runs with an empty cache, and no one-shot instance can start in a later phase of this frame.
                self.trigger_checked = true;
                self.cache.fill(None);
                self.gated_frame = true;
            }
        }
        #[cfg(any(test, feature = "search-diagnostics"))]
        super::idle_plan::update(self.idle_frame, first_idle);
        if self.idle_frame || self.gated_frame {
            return Ok(());
        }
        self.update_active(phase, inp, ctx, updated)
    }

    /// The non-idle part of [`ConditionSkillUpdater::update_into`]; `updated` arrives empty.
    fn update_active(
        &mut self,
        phase: i64,
        inp: FrameInput,
        ctx: &mut CheckCtx,
        updated: &mut Vec<usize>,
    ) -> Result<(), Error> {
        let observes_phase = self.phases.observes(phase);
        let mut done = Vec::new();
        if observes_phase {
            for i in 0..self.executing.len() {
                let u = self.executing[i];
                if phase < 1 || self.updaters[u].phase == phase {
                    self.update_one(u, inp, NO_TRIGGER, false, ctx)?;
                    if self.updaters[u].state.state == STAY {
                        done.push(u);
                    } else {
                        updated.push(u);
                    }
                }
            }
        }
        if !self.trigger_checked {
            self.trigger_checked = true;
            self.cache.iter_mut().for_each(|c| *c = None);
            if inp.is_live_finished || !self.gate_open(ctx)? {
                self.finish_update(done);
                return Ok(());
            }
            for ef in self.effects.iter_mut() {
                if let Some(r) = ef.reset.as_mut()
                    && r.check(ctx)?.0
                {
                    self.execute_count.remove(&ef.effect_id);
                }
            }
            for &e in &self.sorted {
                let tr = match self.effects[e].trigger.as_mut() {
                    None => NO_TRIGGER,
                    Some(c) => {
                        let (hit, _) = c.check(ctx)?;
                        TriggerResult {
                            is_trigger: hit,
                            time_ms: c.override_time().unwrap_or(inp.time_ms),
                            end_time_ms: if hit { None } else { c.override_end_time() },
                        }
                    }
                };
                self.cache[e] = Some(tr);
            }
        }
        // Trigger/reset checks are phase-independent and must run on the first call. With no effect in
        // this phase, neither active instances nor sustained/one-shot rows can update or be listed.
        if !observes_phase {
            return Ok(());
        }
        for si in 0..self.sorted.len() {
            let e = self.sorted[si];
            let Some(tr) = self.cache[e] else { continue };
            let trigger_type = self.effects[e].trigger_type;
            if trigger_type == SUSTAINED {
                if phase < 1 || self.effects[e].phase == phase {
                    self.update_sustained(e, inp, tr, ctx, updated)?;
                }
                continue;
            }
            if trigger_type != ONE_SHOT {
                // ConditionSkillUpdater.Update throws ArgumentOutOfRangeException here; a live never gets here
                // because the constructor already rejects such rows.
                return Err(Error::Game(format!("ArgumentOutOfRangeException: skill trigger type {trigger_type}")));
            }
            if !tr.is_trigger {
                continue;
            }
            let Some(&top) = self.stacks[e].last() else { continue };
            if phase >= 1 && self.updaters[top].phase != phase {
                continue;
            }
            let ef = &mut self.effects[e];
            if ef.execute_limit > 0
                && let Some(&n) = self.execute_count.get(&ef.effect_id)
                && ef.execute_limit <= n
            {
                continue;
            }
            if let Some(c) = ef.condition.as_mut()
                && !c.check(ctx)?.0
            {
                continue;
            }
            let (limited, eid) = (ef.execute_limit > 0, ef.effect_id);
            let u = self.stacks[e].pop().expect("non-empty stack");
            self.update_one(
                u,
                inp,
                TriggerResult { is_trigger: true, time_ms: tr.time_ms, end_time_ms: None },
                false,
                ctx,
            )?;
            self.executing.push(u);
            updated.push(u);
            if limited {
                *self.execute_count.entry(eid).or_insert(0) += 1;
            }
        }
        self.finish_update(done);
        Ok(())
    }

    /// Puts the one-shot updaters that went back to Stay back on their stacks.
    fn finish_update(&mut self, done: Vec<usize>) {
        for u in done {
            let e = self.updaters[u].effect;
            self.stacks[e].push(u);
            if let Some(p) = self.executing.iter().position(|&x| x == u) {
                self.executing.remove(p);
            }
        }
    }

    /// Appends the updaters of sustained effect `e` that the appliers see to `updated`.
    fn update_sustained(
        &mut self,
        e: usize,
        inp: FrameInput,
        tr: TriggerResult,
        ctx: &mut CheckCtx,
        updated: &mut Vec<usize>,
    ) -> Result<(), Error> {
        let execute_ms = if tr.is_trigger { tr.time_ms } else { inp.time_ms };
        let mut s = self.sustained[e].take().expect("sustained updater");
        let r = if s.timed {
            self.timed_sustained_step(&mut s, e, inp, tr, ctx, updated)
        } else {
            self.sustained_step(&mut s, e, execute_ms, inp, tr, ctx).map(|u| updated.extend(u))
        };
        self.sustained[e] = Some(s);
        r
    }

    fn timed_sustained_step(
        &mut self,
        s: &mut Sustained,
        e: usize,
        inp: FrameInput,
        tr: TriggerResult,
        ctx: &mut CheckCtx,
        updated: &mut Vec<usize>,
    ) -> Result<(), Error> {
        if tr.is_trigger {
            let condition = self.effects[e]
                .condition
                .as_mut()
                .ok_or_else(|| Error::Game("timed sustained effect has no condition checker".into()))?;
            if !s.enabled {
                condition.reset(ctx)?;
                s.enabled = true;
            }
            let fresh = if condition.check(ctx)?.0 {
                condition.reset(ctx)?;
                let u = s.queue.pop_front().ok_or_else(|| Error::Game("sustained effect queue is empty".into()))?;
                s.executing.push(u);
                Some(u)
            } else {
                None
            };
            let mut done = Vec::new();
            for &u in &s.executing {
                let trigger = TriggerResult {
                    is_trigger: fresh == Some(u),
                    time_ms: if fresh == Some(u) { tr.time_ms } else { inp.time_ms },
                    end_time_ms: None,
                };
                if self.update_one(u, inp, trigger, false, ctx)? {
                    updated.push(u);
                    if self.updaters[u].state.state == STAY {
                        done.push(u);
                    }
                }
            }
            for u in done {
                s.queue.push_back(u);
                s.executing.retain(|&x| x != u);
            }
        } else {
            // Unlike the untimed path, forced end returns the updater to the queue immediately.
            // Its EndFrame state survives there until a later Update, not an implicit Stay/reset.
            for &u in &s.executing {
                self.update_one(u, inp, tr, true, ctx)?;
                updated.push(u);
                s.queue.push_back(u);
            }
            s.executing.clear();
            s.enabled = false;
        }
        Ok(())
    }

    fn sustained_step(
        &mut self,
        s: &mut Sustained,
        e: usize,
        execute_ms: i32,
        inp: FrameInput,
        tr: TriggerResult,
        ctx: &mut CheckCtx,
    ) -> Result<Option<usize>, Error> {
        let mut cur = s.current;
        if let Some(c) = cur
            && self.updaters[c].state.state == END_FRAME
        {
            self.update_one(c, inp, NO_TRIGGER, false, ctx)?;
            s.queue.push_back(c);
            s.current = None;
            cur = None;
        }
        if let Some(c) = cur
            && self.updaters[c].state.state == EXECUTE_FRAME
        {
            self.updaters[c].state.state = EXECUTING;
        }
        if tr.is_trigger {
            if !s.enabled {
                if let Some(c) = self.effects[e].condition.as_mut() {
                    c.reset(ctx)?;
                }
                s.enabled = true;
            }
            let cond_ok = match self.effects[e].condition.as_mut() {
                Some(c) => c.check(ctx)?.0,
                None => true,
            };
            if cond_ok {
                if cur.is_none() {
                    let c = s.queue.pop_front().ok_or_else(|| Error::Game("sustained effect queue is empty".into()))?;
                    s.current = Some(c);
                    if self.update_one(
                        c,
                        inp,
                        TriggerResult { is_trigger: true, time_ms: execute_ms, end_time_ms: None },
                        false,
                        ctx,
                    )? {
                        return Ok(Some(c));
                    }
                    return Ok(None);
                }
            } else if cur.is_none() {
                return Ok(None);
            }
            if let Some(c) = cur
                && self.updaters[c].update_cumulative_only(ctx)?
            {
                return Ok(Some(c));
            }
        } else {
            if let Some(c) = cur {
                self.update_one(c, inp, tr, true, ctx)?;
                s.enabled = false;
                return Ok(Some(c));
            }
            s.enabled = false;
        }
        Ok(None)
    }
}

/// The condition skills (the first 64 of a live) that sleep through the current frame. A frame loop asks
/// [`FrameSleep::skip`] before it calls a skill in a phase.
#[derive(Default)]
pub(crate) struct FrameSleep(u64);

impl FrameSleep {
    /// Whether the loop skips skill `index` in `phase`: in the first phase when it sleeps through the frame
    /// ([`ConditionSkillUpdater::sleeps`]), in a later phase when it did or went to sleep in an earlier one,
    /// or when its triggers are already checked and it has no effect in this phase.
    #[inline]
    pub(crate) fn skip(
        &mut self,
        phase: i64,
        index: usize,
        updater: &ConditionSkillUpdater,
        events: &[(i32, i32)],
        finished: bool,
        gk: Option<&Controller>,
    ) -> bool {
        let bit = 1u64.checked_shl(index as u32).unwrap_or(0);
        if phase == super::PHASES[0] {
            let sleeps = bit != 0 && updater.sleeps(events, finished, gk);
            if sleeps {
                self.0 |= bit;
            }
            sleeps
        } else {
            self.0 & bit != 0 || updater.asleep() || (updater.trigger_checked && !updater.phases.observes(phase))
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use crate::live::full::life::LifeController;
    use crate::live::random::LiveRandom;

    fn timed(condition: Option<Checker>) -> ConditionSkillUpdater {
        let e = CondEffect {
            effect_id: 1,
            trigger_type: SUSTAINED,
            act: 1.0,
            phase: 2,
            trigger: Some(Checker::Fixed(true)),
            condition,
            execute_limit: 1,
            reset: None,
            row: 0,
            cumulative: None,
        };
        ConditionSkillUpdater::new(vec![e], |_| Ok(None), None).unwrap()
    }

    fn step(
        u: &mut ConditionSkillUpdater,
        time: i32,
        finished: bool,
        judged: &[(i32, i32, i32)],
    ) -> Result<Vec<usize>, Error> {
        let mut life = LifeController::new(1000, FxHashMap::default(), 10_000).unwrap();
        let mut random = LiveRandom::new(7);
        let mut ctx = CheckCtx {
            life: &mut life,
            random: &mut random,
            frame_time: time,
            judged,
            events: &[],
            live_effects: &[],
            gk: None,
            prev_confirmed_rank: None,
            current_combo: 0,
        };
        u.begin_frame();
        u.update(2, FrameInput { time_ms: time, music_length_ms: 10_000, is_live_finished: finished }, &mut ctx)
    }

    #[test]
    fn unused_condition_pool_timestamps_remain_unset_until_execution() {
        let mut u = timed(Some(Checker::Fixed(false)));
        for time in [0, 900] {
            assert!(step(&mut u, time, false, &[]).unwrap().is_empty());
            assert!(u.updaters.iter().all(|p| (p.state.execute_ms, p.state.finish_ms) == (-1, -1)));
        }
        u.effects[0].condition = Some(Checker::Fixed(true));
        assert_eq!(step(&mut u, 1000, false, &[]).unwrap(), vec![0]);
        assert_eq!((u.updaters[0].state.execute_ms, u.updaters[0].state.finish_ms), (1000, -1));
        assert!(u.updaters[1..].iter().all(|p| (p.state.execute_ms, p.state.finish_ms) == (-1, -1)));
    }

    #[test]
    fn timed_sustained_allocates_before_updating_older_instances() {
        let mut u = timed(Some(Checker::Fixed(true)));
        for i in 0..5 {
            step(&mut u, i * 100, false, &[]).unwrap();
        }
        assert_eq!(u.sustained[0].as_ref().unwrap().executing.len(), 5);
        assert!(u.execute_count.is_empty()); // OneShot execute limits do not govern sustained allocation.
        assert!(matches!(step(&mut u, 5000, false, &[]), Err(Error::Game(_))));
    }

    #[test]
    fn timed_sustained_recycles_forced_end_without_implicit_stay() {
        let mut u = timed(Some(Checker::Fixed(true)));
        assert_eq!(step(&mut u, 0, false, &[]).unwrap(), vec![0]);
        assert_eq!(step(&mut u, 100, false, &[]).unwrap(), vec![0, 1]);
        u.effects[0].trigger = Some(Checker::Fixed(false));
        assert_eq!(step(&mut u, 200, false, &[]).unwrap(), vec![0, 1]);
        assert_eq!(u.updaters[0].state.state, END_FRAME);
        assert_eq!(u.sustained[0].as_ref().unwrap().queue.iter().copied().collect::<Vec<_>>(), vec![2, 3, 4, 0, 1]);
        u.effects[0].trigger = Some(Checker::Fixed(true));
        for t in [300, 400, 500] {
            step(&mut u, t, false, &[]).unwrap();
        }
        let changed = step(&mut u, 600, false, &[]).unwrap();
        assert!(changed.contains(&0));
        assert_eq!(u.updaters[0].state.state, STAY); // Dequeued EndFrame updates to Stay, not ExecuteFrame.
        assert_eq!(u.sustained[0].as_ref().unwrap().executing, vec![2, 3, 4]);
    }

    #[test]
    fn timed_sustained_resets_its_condition_after_each_hit() {
        let checker =
            Checker::NoteJudgementCount { n: 2, consecutive: false, targets: vec![5], count: 19, override_ms: None };
        let mut u = timed(Some(checker));
        assert!(step(&mut u, 0, false, &[(1, 5, 0)]).unwrap().is_empty());
        assert_eq!(step(&mut u, 100, false, &[(2, 5, 100)]).unwrap(), vec![0]);
        assert_eq!(step(&mut u, 200, false, &[(3, 5, 200)]).unwrap(), vec![0]);
        let changed = step(&mut u, 300, false, &[(4, 5, 300)]).unwrap();
        assert_eq!(changed, vec![1]);
        assert!(matches!(u.effects[0].condition, Some(Checker::NoteJudgementCount { count: 0, .. })));
    }

    #[test]
    fn timed_sustained_null_condition_fails_only_when_enabled() {
        let mut u = timed(None);
        u.effects[0].trigger = Some(Checker::Fixed(false));
        assert!(step(&mut u, 0, false, &[]).unwrap().is_empty());
        u.effects[0].trigger = Some(Checker::Fixed(true));
        assert!(matches!(step(&mut u, 100, false, &[]), Err(Error::Game(_))));
    }

    #[test]
    fn live_finished_freezes_sustained_without_running_its_disabled_path() {
        let mut u = timed(Some(Checker::Fixed(true)));
        step(&mut u, 0, false, &[]).unwrap();
        u.effects[0].trigger = Some(Checker::Fixed(false));
        assert!(step(&mut u, 100, true, &[]).unwrap().is_empty());
        assert_eq!(u.updaters[0].state.state, EXECUTE_FRAME);
        assert_eq!(step(&mut u, 200, false, &[]).unwrap(), vec![0]);
        assert_eq!(u.updaters[0].state.state, END_FRAME);
    }
}

#[cfg(test)]
#[path = "idle_plan_tests.rs"]
mod idle_tests;
