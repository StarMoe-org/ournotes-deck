//! The native score expectations of many skill orders of one formation from the recordings of its five
//! rotations.
//!
//! In rotation `j` the member `(j + q) % 5` performs at position `q`, so every member performs at every position in
//! exactly one rotation. A recording holds two kinds of events: the member factor commands without a lottery
//! factor, owned by the position of their performer, and everything else (notes, combo inputs, Rush commands,
//! lottery and probe filing places, score queries and rank bonuses). When every rotation records the same events of
//! the second kind, the certificate below shows that they are the same in every order, and that a member's commands
//! are a function of the member, its position and those events alone. The schedule of an order is then the common
//! events with, at each position, the member commands of the rotation that places the order's member there; the
//! native calculator applies a frame's commands in owner order, and the commands of two positions have distinct
//! owners, so merging the positions' commands into one filing order changes no order's factor history.
//! [`super::exact_paths::ExactReplay`] follows all orders of such a merged schedule at once.
//!
//! The certificate, checked on the formation's models and rotation recordings:
//! - Gekisou combo and Just state is written only by condition skills whose predicates read no live-skill
//!   activation, and the binary32 sums of its bonuses are exact. Such a writer runs at the same times in every
//!   order, and the controller folds the writes of a frame in its later recount. Every judgement takes all of the
//!   bonus changes filed between two judgements or none of them (no judgement falls between their times), so the
//!   recount takes them together in any filing order; combo protection is only read by a judgement that breaks the
//!   combo, and the play has none when the formation protects combos.
//! - Notes deal no damage, so life stays from 1 (the initial life without skill damage) up to twice the maximum
//!   (the initial life without recovery), and every life predicate gives one answer over that range.
//! - Only the performers held in place convert judgements.
//! - The rotations share their calculators and agree on every event that is not a member command.
//!
//! A member's conversions likewise depend only on the member, its position and the common events. The performers whose
//! conversions can change a judgement of the play therefore stay in place: the orders that give them the same positions form a block, whose
//! rotations move only the other performers over the other positions, and the judgements they convert are common
//! events of the block. The lottery law of an order is composed from the lottery kinds of its
//! performers when the caller holds them ([`LotteryKinds::order_laws`]), and otherwise recorded once for the class of
//! orders that its recording shows to share it ([`LuckDpCache::certified_order_class`]), and per order when a
//! recording shows no class. A live without a LUCK range draws no lottery: every note keeps class 00, and each order
//! follows one history ([`lottery_free_orders`]).
//!
//! Orders the certificate does not cover are evaluated one by one with [`luck_exact_score`](super::luck_exact_score).

use super::exact::{
    LuckExactProfile, LuckExactScore, Observers, PowerTwin, Schedule, Stopwatch, check_probes, exact_model,
    exact_schedule, exact_score, has_luck, lottery_law, no_lottery, record_exact, record_exact_det, rush_percent,
};
use super::exact_paths::{MAX_LANES, Orders, first_orders};
use super::*;
use crate::live::full::luck_dp::{
    LotteryKinds, LotteryLive, OrderClass, PAIR_POSITIONS, PositionPairs, luck_play_converts,
};

const MEMBERS: usize = 5;

/// Effect types that write the Gekisou controller's combo and Just state.
const GEKISOU_WRITERS: [i64; 8] = [12000, 12002, 12003, 12004, 13000, 13002, 13003, 13004];

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LuckExactOrders {
    /// The score of each requested order.
    pub scores: Vec<LuckExactScore>,
    /// Why the orders were evaluated one by one; absent when they came from the rotations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alone: Option<String>,
    /// Distinct lottery laws, the reduced recordings made for them, and joint replays run.
    pub laws: usize,
    pub law_recordings: usize,
    pub replays: usize,
    pub profile: LuckExactOrdersProfile,
}

/// The work of one evaluation. Timings are filled only in diagnostic builds.
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LuckExactOrdersProfile {
    /// Models of the orders and rotations, lottery laws, rotation recordings and joint evaluations.
    pub setup_ms: f64,
    pub law_ms: f64,
    pub record_ms: f64,
    pub evaluate_ms: f64,
}

impl LotteryLive<'_> {
    fn model(&self, deck: &[Performer]) -> Result<LiveModel, Error> {
        exact_model(self.master, deck, self.notes, self.events, self.params, self.setup, self.ranking)
    }

    fn law(
        &self,
        deck: &[Performer],
        curves: &mut LuckDpCache,
    ) -> Result<std::sync::Arc<LuckDpCertifiedResult>, Error> {
        let Self { master, skills, notes, events, params, setup, play, delta_times, ranking } = *self;
        lottery_law(master, skills, notes, events, params, setup, play, delta_times, deck, ranking, curves)
    }

    /// The law of `deck` with the orders of its performers that share it.
    fn order_class(&self, deck: &[Performer], curves: &mut LuckDpCache) -> Result<Option<OrderClass>, Error> {
        let Self { master, skills, notes, events, params, setup, play, delta_times, ranking } = *self;
        curves.certified_order_class(master, skills, notes, events, params, setup, play, delta_times, deck, ranking)
    }
}

/// The expected native score of each of `orders` of the five performers of `deck`, as [`luck_exact_score`](super::luck_exact_score) gives
/// it for the deck in that order; `order[q]` is the index in `deck` of the performer at position `q`.
#[allow(clippy::too_many_arguments)]
pub fn luck_exact_orders(
    master: &Master,
    skills: &LuckSkills,
    deck: &[Performer],
    notes: &[LiveNote],
    events: &[(i32, i32)],
    params: LiveParams,
    setup: &GekisouSetup,
    play: &LivePlay,
    delta_times: &[f32],
    ranking: Option<&[crate::replay::RankConfirmation]>,
    orders: &[[usize; MEMBERS]],
    curves: Option<&mut LuckDpCache>,
    details: bool,
) -> Result<LuckExactOrders, Error> {
    let live = LotteryLive { master, skills, notes, events, params, setup, play, delta_times, ranking };
    exact_orders(&live, deck, orders, None, curves, details, None)
}

/// The native score of each of `orders` of the five performers of `deck` (`order[q]` the index in `deck` of the
/// performer at position `q`) in a live without a LUCK range, from the recordings of the formation's five rotations.
/// Every play of such a live is deterministic: the replay follows one history per order, and each score is the
/// integer it gives. [`Error::Unsupported`] or [`Error::Capacity`] says why the rotations do not give the scores: a
/// LUCK range, a performer that converts a judgement of the play (whose orders a simulation with cutoffs plays faster
/// than the blocks of rotations that hold it in place), orders the certificate of this module does not cover, or a
/// score that is not one integer.
#[allow(clippy::too_many_arguments)]
pub fn lottery_free_orders(
    master: &Master,
    skills: &LuckSkills,
    deck: &[Performer],
    notes: &[LiveNote],
    events: &[(i32, i32)],
    params: LiveParams,
    setup: &GekisouSetup,
    play: &LivePlay,
    delta_times: &[f32],
    ranking: Option<&[crate::replay::RankConfirmation]>,
    orders: &[[usize; MEMBERS]],
) -> Result<Vec<i32>, Error> {
    let plan = prepare_lottery_free_plan(
        master,
        skills,
        deck,
        notes,
        events,
        params,
        setup,
        play,
        delta_times,
        ranking,
        orders,
    )?;
    plan.scores(params.total_power)
}

/// Prepared rotations, common event stream and per-rotation member commands of a lottery-free live. The recordings
/// are independent of band power (only note scores and derived rank bonuses read it), so a plan built for one
/// performer skill profile can be replayed at any total power with [`Self::scores`].
pub struct LotteryFreePlan {
    order_count: usize,
    blocks: Vec<BlockPlan>,
}

impl LotteryFreePlan {
    /// Exact native score of every order of the plan at `total_power`.
    pub fn scores(&self, total_power: i32) -> Result<Vec<i32>, Error> {
        let mut scores = vec![0i32; self.order_count];
        for block in &self.blocks {
            let block_scores = replay_block(block, total_power)?;
            for (&index, score) in block.indices.iter().zip(block_scores) {
                scores[index] = score;
            }
        }
        Ok(scores)
    }
}

struct BlockPlan {
    indices: Vec<usize>,
    orders: Vec<[usize; MEMBERS]>,
    open: Vec<usize>,
    free: Vec<usize>,
    k: usize,
    by_rp: [[Vec<(usize, usize, crate::live::skill::FactorCommand)>; MEMBERS]; MEMBERS],
    notes_meta: Vec<DetNoteMeta>,
    det_events: DetStream,
    plan: DetPlan,
    frames: usize,
    next_slot: usize,
    calc_template: crate::live::score::LiveScoreCalculator,
}

/// Prepare a [`LotteryFreePlan`] for the same arguments as [`lottery_free_orders`].
#[allow(clippy::too_many_arguments)]
pub fn prepare_lottery_free_plan(
    master: &Master,
    skills: &LuckSkills,
    deck: &[Performer],
    notes: &[LiveNote],
    events: &[(i32, i32)],
    params: LiveParams,
    setup: &GekisouSetup,
    play: &LivePlay,
    delta_times: &[f32],
    ranking: Option<&[crate::replay::RankConfirmation]>,
    orders: &[[usize; MEMBERS]],
) -> Result<LotteryFreePlan, Error> {
    prepare_lottery_free_plan_limited(
        master,
        skills,
        deck,
        notes,
        events,
        params,
        setup,
        play,
        delta_times,
        ranking,
        orders,
        MAX_PINNED,
    )
}

/// [`prepare_lottery_free_plan`] with an explicit cap on judgement-converting performers held in place.
/// Search passes 1 when it wants the cheaper single-converter plan to stay ahead of `OrderedLive` prefix sharing.
#[allow(clippy::too_many_arguments)]
pub fn prepare_lottery_free_plan_limited(
    master: &Master,
    skills: &LuckSkills,
    deck: &[Performer],
    notes: &[LiveNote],
    events: &[(i32, i32)],
    params: LiveParams,
    setup: &GekisouSetup,
    play: &LivePlay,
    delta_times: &[f32],
    ranking: Option<&[crate::replay::RankConfirmation]>,
    orders: &[[usize; MEMBERS]],
    max_pinned: usize,
) -> Result<LotteryFreePlan, Error> {
    if deck.len() != MEMBERS {
        return Err(Error::Input("an order evaluation takes five performers".into()));
    }
    if has_luck(setup) {
        return Err(refuse("a LUCK range draws lotteries"));
    }
    let permutation = |order: &[usize; MEMBERS]| {
        let mut seen = [false; MEMBERS];
        order.iter().all(|&member| member < MEMBERS && !std::mem::replace(&mut seen[member], true))
    };
    if !orders.iter().all(permutation) {
        return Err(Error::Input("an order is a permutation of the five performers".into()));
    }
    let live = LotteryLive { master, skills, notes, events, params, setup, play, delta_times, ranking };
    lottery_free_plan(&live, deck, orders, max_pinned)
}

/// Fast deterministic replay for lottery-free lives: bypasses `order_shape` x 120, `BoundsEvent` cloning, and
/// `ExactReplay` interval tracking, replaying each order's factor commands with exact native `f32`/`i32` arithmetic
/// matching `IncrementalCalculator` line for line.
fn lottery_free_plan(
    live: &LotteryLive,
    deck: &[Performer],
    orders: &[[usize; MEMBERS]],
    max_pinned: usize,
) -> Result<LotteryFreePlan, Error> {
    let pinned = converters(live, deck);
    if pinned.len() > max_pinned {
        return Err(if max_pinned <= 1 {
            refuse("a performer converts a judgement of the play")
        } else {
            refuse("more performers convert judgements than the rotations hold in place")
        });
    }
    if pinned.len() > MAX_PINNED {
        return Err(refuse("more performers convert judgements than the rotations hold in place"));
    }
    let mut blocks = Vec::<(Vec<usize>, Vec<usize>)>::new();
    for (index, order) in orders.iter().enumerate() {
        let at: Vec<usize> = pinned
            .iter()
            .map(|&member| order.iter().position(|&other| other == member).expect("an order is a permutation"))
            .collect();
        match blocks.iter_mut().find(|(other, _)| *other == at) {
            Some((_, block)) => block.push(index),
            None => blocks.push((at, vec![index])),
        }
    }
    let mut out_blocks = Vec::with_capacity(blocks.len());
    let mut life = None;
    let mut base_model = live.model(deck)?;
    base_model.set_record_trace(false);
    let mut assign: Vec<usize> = (0..MEMBERS).collect();
    for (at, block) in &blocks {
        let block_orders: Vec<_> = block.iter().map(|&index| orders[index]).collect();
        let mut bp = prepare_block(live, &mut base_model, &mut assign, &pinned, at, &block_orders, &mut life)?;
        bp.indices = block.clone();
        out_blocks.push(bp);
    }
    Ok(LotteryFreePlan { order_count: orders.len(), blocks: out_blocks })
}

fn replay_block(block: &BlockPlan, total_power: i32) -> Result<Vec<i32>, Error> {
    let mut det_calc = block.calc_template.clone();
    det_calc.state = crate::live::score::ScoreFactorState::new(total_power);
    let mut det = DetCalc::new(&mut det_calc, block.frames, &block.notes_meta);
    let mut slot_scores = vec![0i32; block.next_slot];
    let mut out = Vec::with_capacity(block.orders.len());
    let mut order_cmds: Vec<(usize, usize, usize, crate::live::skill::FactorCommand)> = Vec::new();
    for order in &block.orders {
        order_cmds.clear();
        for (pos, &member) in order.iter().enumerate() {
            let rot = match block.open.iter().position(|&other| other == pos) {
                Some(i) => {
                    (block.free.iter().position(|&other| other == member).expect("a free performer") + block.k - i)
                        % block.k
                }
                None => 0,
            };
            for &(gap, frame, cmd) in &block.by_rp[rot][pos] {
                order_cmds.push((gap, rot, frame, cmd));
            }
        }
        // Preserve the exact filing order of `exact_orders.rs`: ascending gap, then rotation index, then intra-gap order.
        order_cmds.sort_by_key(|&(gap, rot, _, _)| (gap, rot));
        out.push(replay_det_order_planned(&mut det, &block.det_events, &block.plan, &order_cmds, &mut slot_scores)?);
    }
    Ok(out)
}

#[derive(Clone, Copy)]
enum DetEvent {
    Note { frame: usize, idx: u32 },
    Combo { idx: u32, ordinary: f32, gekisou: f32 },
    Factor { frame: usize, cmd: crate::live::skill::FactorCommand },
    Query { to: i32, slot: Option<u8> },
    Rank { time_ms: i32, percent: i64, start: Option<u8>, end: u8 },
}

const DK_NOTE: u8 = 0;
const DK_COMBO: u8 = 1;
const DK_FACTOR: u8 = 2;
const DK_QUERY: u8 = 3;
const DK_RANK: u8 = 4;

#[derive(Clone, Copy)]
struct DetFactorArg {
    frame: u32,
    cmd: crate::live::skill::FactorCommand,
}

#[derive(Clone, Copy)]
struct DetQueryArg {
    to: i32,
    slot: i16,
}

#[derive(Clone, Copy)]
struct DetRankArg {
    time_ms: i32,
    percent: i64,
    start: i16,
    end: i16,
}

/// Columnar form of the common `det_events` sequence in `lottery_free_block`. Events keep their exact push order
/// (one `gaps` and `kinds` entry per event; each kind's payload pushed to its own array and consumed in order via
/// per-kind cursors during replay). The hot loop reads only contiguous 1-byte `kinds` and 4-byte `gaps` columns
/// instead of striding over a 56-byte tagged union array, keeping per-order state traffic in L1/L2.
struct DetStream {
    gaps: Vec<u32>,
    kinds: Vec<u8>,
    note_args: Vec<u64>,
    combo_args: Vec<(u32, f32, f32)>,
    factor_args: Vec<DetFactorArg>,
    query_args: Vec<DetQueryArg>,
    rank_args: Vec<DetRankArg>,
}

impl DetStream {
    fn with_capacity(cap: usize) -> Self {
        Self {
            gaps: Vec::with_capacity(cap),
            kinds: Vec::with_capacity(cap),
            note_args: Vec::new(),
            combo_args: Vec::new(),
            factor_args: Vec::new(),
            query_args: Vec::new(),
            rank_args: Vec::new(),
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.kinds.len()
    }

    fn push(&mut self, gap: usize, ev: DetEvent) -> Result<(), Error> {
        let g = u32::try_from(gap).map_err(|_| refuse("too many common events"))?;
        self.gaps.push(g);
        match ev {
            DetEvent::Note { frame, idx } => {
                self.kinds.push(DK_NOTE);
                let f = u32::try_from(frame).map_err(|_| refuse("note frame exceeds u32"))?;
                self.note_args.push(u64::from(f) | (u64::from(idx) << 32));
            }
            DetEvent::Combo { idx, ordinary, gekisou } => {
                self.kinds.push(DK_COMBO);
                self.combo_args.push((idx, ordinary, gekisou));
            }
            DetEvent::Factor { frame, cmd } => {
                self.kinds.push(DK_FACTOR);
                let f = u32::try_from(frame).map_err(|_| refuse("factor frame exceeds u32"))?;
                self.factor_args.push(DetFactorArg { frame: f, cmd });
            }
            DetEvent::Query { to, slot } => {
                self.kinds.push(DK_QUERY);
                let s = slot.map_or(-1i16, i16::from);
                self.query_args.push(DetQueryArg { to, slot: s });
            }
            DetEvent::Rank { time_ms, percent, start, end } => {
                self.kinds.push(DK_RANK);
                let st = start.map_or(-1i16, i16::from);
                self.rank_args.push(DetRankArg { time_ms, percent, start: st, end: i16::from(end) });
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn from_pairs(pairs: &[(usize, DetEvent)]) -> Result<Self, Error> {
        let mut s = Self::with_capacity(pairs.len());
        for &(g, ev) in pairs {
            s.push(g, ev)?;
        }
        Ok(s)
    }
}

#[derive(Clone, Copy)]
struct DetNoteMeta {
    time_ms: i32,
    note_id: i32,
    life: i32,
    note_pct: i32,
    judge_pct: i32,
    score_type: i32,
}

#[derive(Clone, Copy, Default)]
struct DetDiff {
    band_total_power: i32,
    combo: f32,
    note: f32,
    just: f32,
    perfect: f32,
    great: f32,
    good: f32,
    luck: i32,
}

impl DetDiff {
    #[inline]
    fn add(&mut self, cmd: &crate::live::skill::FactorCommand) {
        let mill = |m: i32| if m != 0 { m as f32 / 100000f32 } else { 0f32 };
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

    #[inline]
    fn undo(&mut self, s: &mut crate::live::score::ScoreFactorState) {
        s.band_total_power = s.band_total_power.wrapping_sub(self.band_total_power);
        s.just -= self.just;
        s.perfect -= self.perfect;
        s.combo_score_up -= self.combo;
        s.note_score_up -= self.note;
        s.added_luck_bonus = s.added_luck_bonus.wrapping_sub(self.luck);
        s.great -= self.great;
        s.good -= self.good;
        *self = Self::default();
    }
}

struct DetCalc<'a> {
    calc: &'a mut LiveScoreCalculator,
    base_state: crate::live::score::ScoreFactorState,
    notes_meta: &'a [DetNoteMeta],
    combo: Vec<(f32, f32)>,
    frame_notes: Vec<Vec<(u32, i32)>>,
    frame_factors: Vec<Vec<crate::live::skill::FactorCommand>>,
    diffs: Vec<DetDiff>,
    dirty_frames: Vec<usize>,
    dirty_bits: Vec<u64>,
    order_f: Vec<usize>,
    order_n: Vec<usize>,
    fixed: Vec<(i32, i32)>,
    pending_fixed: Option<(i32, i32)>,
    prev: i32,
    added: i32,
    score: i32,
}

impl<'a> DetCalc<'a> {
    fn new(calc: &'a mut LiveScoreCalculator, frames: usize, notes_meta: &'a [DetNoteMeta]) -> Self {
        let mut frame_notes = Vec::with_capacity(frames);
        frame_notes.resize_with(frames, Vec::new);
        let mut frame_factors = Vec::with_capacity(frames);
        frame_factors.resize_with(frames, Vec::new);
        let base_state = calc.state;
        Self {
            calc,
            base_state,
            notes_meta,
            combo: vec![(1.0, 1.0); notes_meta.len()],
            frame_notes,
            frame_factors,
            diffs: vec![DetDiff::default(); frames],
            dirty_frames: Vec::new(),
            dirty_bits: vec![0u64; frames.div_ceil(64)],
            order_f: Vec::new(),
            order_n: Vec::new(),
            fixed: Vec::new(),
            pending_fixed: None,
            prev: -1,
            added: -1,
            score: 0,
        }
    }

    fn reset(&mut self) {
        for &f in &self.dirty_frames {
            self.frame_notes[f].clear();
            self.frame_factors[f].clear();
            self.diffs[f] = DetDiff::default();
        }
        self.dirty_frames.clear();
        self.dirty_bits.fill(0);
        self.combo.fill((1.0, 1.0));
        self.fixed.clear();
        self.pending_fixed = None;
        self.calc.state = self.base_state;
        self.prev = -1;
        self.added = -1;
        self.score = 0;
    }

    #[inline]
    fn mark_frame(&mut self, f: usize) {
        if self.frame_notes[f].is_empty() && self.frame_factors[f].is_empty() {
            self.dirty_frames.push(f);
        }
        self.dirty_bits[f >> 6] |= 1u64 << (f & 63);
    }

    #[inline]
    fn add_note(&mut self, f: usize, idx: u32) {
        self.mark_frame(f);
        self.frame_notes[f].push((idx, 0));
        let fi = f as i32;
        if self.added < 0 || fi < self.added {
            self.added = fi;
        }
    }

    #[inline]
    fn add_factor(&mut self, f: usize, cmd: crate::live::skill::FactorCommand) {
        self.mark_frame(f);
        self.frame_factors[f].push(cmd);
        let fi = f as i32;
        if self.added < 0 || fi < self.added {
            self.added = fi;
        }
    }

    #[inline]
    fn fixed_at(&self, frame: i32) -> Option<i32> {
        self.fixed.iter().find(|&&(f, _)| f == frame).map(|&(_, v)| v)
    }

    #[inline]
    fn undo(&mut self, f: usize) {
        let mut score = self.score;
        for &(_, added) in &self.frame_notes[f] {
            score = score.wrapping_sub(added);
        }
        self.diffs[f].undo(&mut self.calc.state);
        if let Some(v) = self.fixed_at(f as i32) {
            score = score.wrapping_sub(v);
        }
        self.score = score;
    }

    #[inline]
    fn execute(&mut self, f: usize) {
        let fl = &self.frame_factors[f];
        let nl = &mut self.frame_notes[f];
        if !fl.is_empty() || !nl.is_empty() {
            let diff = &mut self.diffs[f];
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
                let meta = self.notes_meta;
                self.order_n.sort_by_key(|&i| {
                    let m = meta[nl[i].0 as usize];
                    (m.time_ms, m.note_id)
                });
            }
            let (mut a, mut b) = (0usize, 0usize);
            while a < fl.len() || b < nl.len() {
                let fi = if use_order_f { self.order_f.get(a).copied() } else { (a < fl.len()).then_some(a) };
                let ni = if use_order_n { self.order_n.get(b).copied() } else { (b < nl.len()).then_some(b) };
                if let Some(fi) = fi
                    && ni.is_none_or(|ni| self.notes_meta[nl[ni].0 as usize].time_ms >= fl[fi].time_ms)
                {
                    let c = &fl[fi];
                    crate::live::skill::apply_factor(&mut self.calc.state, c);
                    diff.add(c);
                    a += 1;
                } else {
                    let ni = ni.expect("note index remaining");
                    let (idx, added_slot) = &mut nl[ni];
                    let m = self.notes_meta[*idx as usize];
                    let (ordinary, gk) = self.combo[*idx as usize];
                    let combo_factor = gk * (self.calc.state.combo_score_up + ordinary);
                    let (score_up, luck) = self.calc.score_up_and_luck(m.score_type, m.time_ms);
                    let s =
                        self.calc.note_score_from_pcts(m.life, m.note_pct, m.judge_pct, combo_factor, score_up, luck);
                    *added_slot = s;
                    self.score = self.score.wrapping_add(s);
                    b += 1;
                }
            }
        }
        if let Some(v) = self.fixed_at(f as i32) {
            self.score = self.score.wrapping_add(v);
        }
    }

    #[inline]
    fn calculate(&mut self, to: i32) -> Result<i32, Error> {
        if self.added < 0 && to == self.prev && self.pending_fixed.is_none() {
            return Ok(self.score);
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
        let frames = self.dirty_bits.len() * 64;
        if start <= to {
            let mut f = start.max(0) as usize;
            let end = (to as usize).min(frames.saturating_sub(1));
            while f <= end {
                let wi = f >> 6;
                let mut word = self.dirty_bits[wi] & (!0u64 << (f & 63));
                while word != 0 {
                    let bit = word.trailing_zeros() as usize;
                    let ff = (wi << 6) + bit;
                    if ff > end {
                        break;
                    }
                    self.execute(ff);
                    word &= word - 1;
                }
                f = (wi + 1) << 6;
            }
        }
        if let Some((ft, fs)) = self.pending_fixed.take() {
            let ff = crate::live::score::get_frame(ft);
            if self.fixed_at(ff).is_some() {
                return Err(Error::Game("two fixed scores in one frame".into()));
            }
            if ff >= 0 && (ff as usize) < self.dirty_bits.len() * 64 {
                let uf = ff as usize;
                self.dirty_bits[uf >> 6] |= 1u64 << (uf & 63);
            }
            self.fixed.push((ff, fs));
            self.score = self.score.wrapping_add(fs);
        }
        self.prev = to;
        self.added = -1;
        Ok(self.score)
    }
}

#[inline]
fn flush_deferred_calc(det: &mut DetCalc<'_>, deferred_to: &mut Option<i32>) -> Result<(), Error> {
    if let Some(t0) = deferred_to.take() {
        det.calculate(t0)?;
    }
    Ok(())
}

/// Replays one target order's interleaved member `order_cmds` (pre-sorted by `(gap, rot)` with stable order)
/// and common `det_events` on `det`, writing rank snapshot scores into `slot_scores` and returning `det.score`.
///
/// When `MERGE` is true, consecutive deferred `calculate(t0)` -> `calculate(to)` pairs with no
/// intervening state mutation or observation, `added < 0`, `pending_fixed.is_none()`, `t0 >= prev` and `to >= t0`
/// are collapsed to one `calculate(to)`: both forms execute `execute(f)` for exactly `f` in `(prev+1)..=to` in
/// ascending order on the same initial state, touch neither `pending_fixed` nor `added`, and leave `prev = to`,
/// `added = -1`. Every observation or mutation flushes `deferred_to` first. The unit test cross-checks both modes
/// bit-for-bit over random schedules; production passes constant `true` so the flag optimizes out.
#[cfg(test)]
fn replay_det_order<const MERGE: bool>(
    det: &mut DetCalc<'_>,
    stream: &DetStream,
    order_cmds: &[(usize, usize, usize, crate::live::skill::FactorCommand)],
    slot_scores: &mut [i32],
) -> Result<i32, Error> {
    det.reset();
    let mut ci = 0usize;
    let (mut cn, mut cc, mut cf, mut cq, mut cr) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut deferred_to: Option<i32> = None;
    for i in 0..stream.kinds.len() {
        let gap = stream.gaps[i] as usize;
        if ci < order_cmds.len() && order_cmds[ci].0 <= gap {
            flush_deferred_calc(det, &mut deferred_to)?;
            while ci < order_cmds.len() && order_cmds[ci].0 <= gap {
                let (_, _, frame, cmd) = order_cmds[ci];
                det.add_factor(frame, cmd);
                ci += 1;
            }
        }
        match stream.kinds[i] {
            DK_NOTE => {
                flush_deferred_calc(det, &mut deferred_to)?;
                let a = stream.note_args[cn];
                cn += 1;
                det.add_note((a as u32) as usize, (a >> 32) as u32);
            }
            DK_COMBO => {
                flush_deferred_calc(det, &mut deferred_to)?;
                let (idx, ordinary, gekisou) = stream.combo_args[cc];
                cc += 1;
                det.combo[idx as usize] = (ordinary, gekisou);
            }
            DK_FACTOR => {
                flush_deferred_calc(det, &mut deferred_to)?;
                let fa = stream.factor_args[cf];
                cf += 1;
                det.add_factor(fa.frame as usize, fa.cmd);
            }
            DK_QUERY => {
                let qa = stream.query_args[cq];
                cq += 1;
                let to = qa.to;
                let slot = if qa.slot < 0 { None } else { Some(qa.slot as u8) };
                if !MERGE {
                    // Reference oracle: literal e8ea250 behavior, immediate calculate on every Query.
                    let s = det.calculate(to)?;
                    if let Some(slot) = slot {
                        slot_scores[slot as usize] = s;
                    }
                    continue;
                }
                if slot.is_none()
                    && let Some(t0) = deferred_to
                    && det.added < 0
                    && det.pending_fixed.is_none()
                    && t0 >= det.prev
                    && to >= t0
                {
                    deferred_to = Some(to);
                    continue;
                }
                flush_deferred_calc(det, &mut deferred_to)?;
                if let Some(slot) = slot {
                    let s = det.calculate(to)?;
                    slot_scores[slot as usize] = s;
                } else {
                    deferred_to = Some(to);
                }
            }
            DK_RANK => {
                flush_deferred_calc(det, &mut deferred_to)?;
                let r = stream.rank_args[cr];
                cr += 1;
                let s0 = if r.start < 0 { 0 } else { slot_scores[r.start as usize] };
                let s1 = slot_scores[r.end as usize];
                let bonus = ((i128::from(s1.wrapping_sub(s0)) * i128::from(r.percent)) / 100) as i32;
                det.pending_fixed = Some((r.time_ms, bonus));
            }
            _ => unreachable!("DetStream kind is one of DK_NOTE..=DK_RANK"),
        }
    }
    while ci < order_cmds.len() {
        flush_deferred_calc(det, &mut deferred_to)?;
        let (_, _, frame, cmd) = order_cmds[ci];
        det.add_factor(frame, cmd);
        ci += 1;
    }
    flush_deferred_calc(det, &mut deferred_to)?;
    Ok(det.score)
}

#[derive(Clone, Copy)]
enum SkelItem {
    Event { gap: u32, kind: u8, idx: u32 },
    Run { start: u32, end: u32, complex: bool },
}

/// Compressed replay plan over a [`DetStream`]: non-query events stay individual, while maximal runs of `Query`
/// events are represented once (a run is `complex` when it has a rank slot or a decreasing `to`).
struct DetPlan {
    items: Vec<SkelItem>,
    query_gaps: Vec<u32>,
}

impl DetPlan {
    fn new(stream: &DetStream) -> Self {
        let mut items = Vec::new();
        let mut query_gaps = Vec::with_capacity(stream.query_args.len());
        let (mut cn, mut cc, mut cf, mut cq, mut cr) = (0u32, 0u32, 0u32, 0u32, 0u32);
        let mut run_start: Option<u32> = None;
        let mut run_complex = false;
        let mut last_to = 0i32;
        for i in 0..stream.kinds.len() {
            let gap = stream.gaps[i];
            let kind = stream.kinds[i];
            if kind == DK_QUERY {
                let qa = stream.query_args[cq as usize];
                query_gaps.push(gap);
                if run_start.is_none() {
                    run_start = Some(cq);
                    run_complex = qa.slot >= 0;
                } else if qa.slot >= 0 || qa.to < last_to {
                    run_complex = true;
                }
                last_to = qa.to;
                cq += 1;
                continue;
            }
            if let Some(start) = run_start.take() {
                items.push(SkelItem::Run { start, end: cq, complex: run_complex });
            }
            let idx = match kind {
                DK_NOTE => {
                    let v = cn;
                    cn += 1;
                    v
                }
                DK_COMBO => {
                    let v = cc;
                    cc += 1;
                    v
                }
                DK_FACTOR => {
                    let v = cf;
                    cf += 1;
                    v
                }
                DK_RANK => {
                    let v = cr;
                    cr += 1;
                    v
                }
                _ => unreachable!("DetStream kind is one of DK_NOTE..=DK_RANK"),
            };
            items.push(SkelItem::Event { gap, kind, idx });
        }
        if let Some(start) = run_start.take() {
            items.push(SkelItem::Run { start, end: cq, complex: run_complex });
        }
        Self { items, query_gaps }
    }
}

#[inline]
fn replay_query_merged(
    det: &mut DetCalc<'_>,
    qa: DetQueryArg,
    deferred_to: &mut Option<i32>,
    slot_scores: &mut [i32],
) -> Result<(), Error> {
    let to = qa.to;
    let slot = if qa.slot < 0 { None } else { Some(qa.slot as u8) };
    if slot.is_none()
        && let Some(t0) = *deferred_to
        && det.added < 0
        && det.pending_fixed.is_none()
        && t0 >= det.prev
        && to >= t0
    {
        *deferred_to = Some(to);
        return Ok(());
    }
    flush_deferred_calc(det, deferred_to)?;
    if let Some(slot) = slot {
        let s = det.calculate(to)?;
        slot_scores[slot as usize] = s;
    } else {
        *deferred_to = Some(to);
    }
    Ok(())
}

/// Replays one order over a precomputed [`DetPlan`]; equivalent to [`replay_det_order::<true>`] but skips over runs
/// of clean `Query` events in O(1) instead of visiting every query.
fn replay_det_order_planned(
    det: &mut DetCalc<'_>,
    stream: &DetStream,
    plan: &DetPlan,
    order_cmds: &[(usize, usize, usize, crate::live::skill::FactorCommand)],
    slot_scores: &mut [i32],
) -> Result<i32, Error> {
    det.reset();
    let mut ci = 0usize;
    let mut deferred_to: Option<i32> = None;
    for item in &plan.items {
        match *item {
            SkelItem::Event { gap, kind, idx } => {
                let gap = gap as usize;
                if ci < order_cmds.len() && order_cmds[ci].0 <= gap {
                    flush_deferred_calc(det, &mut deferred_to)?;
                    while ci < order_cmds.len() && order_cmds[ci].0 <= gap {
                        let (_, _, frame, cmd) = order_cmds[ci];
                        det.add_factor(frame, cmd);
                        ci += 1;
                    }
                }
                flush_deferred_calc(det, &mut deferred_to)?;
                match kind {
                    DK_NOTE => {
                        let a = stream.note_args[idx as usize];
                        det.add_note((a as u32) as usize, (a >> 32) as u32);
                    }
                    DK_COMBO => {
                        let (i, ordinary, gekisou) = stream.combo_args[idx as usize];
                        det.combo[i as usize] = (ordinary, gekisou);
                    }
                    DK_FACTOR => {
                        let fa = stream.factor_args[idx as usize];
                        det.add_factor(fa.frame as usize, fa.cmd);
                    }
                    DK_RANK => {
                        let r = stream.rank_args[idx as usize];
                        let s0 = if r.start < 0 { 0 } else { slot_scores[r.start as usize] };
                        let s1 = slot_scores[r.end as usize];
                        let bonus = ((i128::from(s1.wrapping_sub(s0)) * i128::from(r.percent)) / 100) as i32;
                        det.pending_fixed = Some((r.time_ms, bonus));
                    }
                    _ => unreachable!("DetStream kind is one of DK_NOTE..=DK_RANK"),
                }
            }
            SkelItem::Run { start, end, complex } => {
                let end = end as usize;
                let mut q = start as usize;
                if complex {
                    while q < end {
                        let qg = plan.query_gaps[q] as usize;
                        if ci < order_cmds.len() && order_cmds[ci].0 <= qg {
                            flush_deferred_calc(det, &mut deferred_to)?;
                            while ci < order_cmds.len() && order_cmds[ci].0 <= qg {
                                let (_, _, frame, cmd) = order_cmds[ci];
                                det.add_factor(frame, cmd);
                                ci += 1;
                            }
                        }
                        replay_query_merged(det, stream.query_args[q], &mut deferred_to, slot_scores)?;
                        q += 1;
                    }
                    continue;
                }
                while q < end {
                    let qg = plan.query_gaps[q] as usize;
                    if ci < order_cmds.len() && order_cmds[ci].0 <= qg {
                        flush_deferred_calc(det, &mut deferred_to)?;
                        while ci < order_cmds.len() && order_cmds[ci].0 <= qg {
                            let (_, _, frame, cmd) = order_cmds[ci];
                            det.add_factor(frame, cmd);
                            ci += 1;
                        }
                    }
                    let p = if ci < order_cmds.len() {
                        let c = order_cmds[ci].0 as u32;
                        if c > plan.query_gaps[end - 1] {
                            end
                        } else {
                            let (mut lo, mut hi) = (q, end);
                            while lo < hi {
                                let mid = (lo + hi) / 2;
                                if plan.query_gaps[mid] < c {
                                    lo = mid + 1;
                                } else {
                                    hi = mid;
                                }
                            }
                            lo
                        }
                    } else {
                        end
                    };
                    let p = p.max(q + 1);
                    let n = p - q;
                    debug_assert!(deferred_to.is_none());
                    if n == 1 {
                        deferred_to = Some(stream.query_args[q].to);
                    } else {
                        let first_to = stream.query_args[q].to;
                        let second_to = stream.query_args[q + 1].to;
                        let clean = det.added < 0
                            && det.pending_fixed.is_none()
                            && first_to >= det.prev
                            && second_to >= first_to;
                        if !clean {
                            let _ = det.calculate(first_to)?;
                        }
                        deferred_to = Some(stream.query_args[p - 1].to);
                    }
                    q = p;
                }
            }
        }
    }
    while ci < order_cmds.len() {
        flush_deferred_calc(det, &mut deferred_to)?;
        let (_, _, frame, cmd) = order_cmds[ci];
        det.add_factor(frame, cmd);
        ci += 1;
    }
    flush_deferred_calc(det, &mut deferred_to)?;
    Ok(det.score)
}

fn prepare_block(
    live: &LotteryLive,
    base_model: &mut LiveModel,
    assign: &mut [usize],
    pinned: &[usize],
    at: &[usize],
    orders: &[[usize; MEMBERS]],
    life: &mut Option<IntegerBounds>,
) -> Result<BlockPlan, Error> {
    let open: Vec<usize> = (0..MEMBERS).filter(|position| !at.contains(position)).collect();
    let free: Vec<usize> = (0..MEMBERS).filter(|member| !pinned.contains(member)).collect();
    let k = open.len();
    let mut rotations = Vec::with_capacity(k);
    for rotation in 0..k {
        let mut order = [0; MEMBERS];
        for (&member, &position) in pinned.iter().zip(at) {
            order[position] = member;
        }
        for (i, &position) in open.iter().enumerate() {
            order[position] = free[(rotation + i) % k];
        }
        base_model.move_to(assign, &order)?;
        let mut model = base_model.clone();
        check_recorder(&model, live.skills)?;
        if life.is_none() {
            *life = Some(certify(&model)?);
            let breaks = live
                .play
                .frames
                .iter()
                .flat_map(|frame| &frame.judged)
                .any(|note| !matches!(note.judgement, 0 | 3..=7));
            if breaks && model.rows.iter().any(|row| row.effect_type == 12004) {
                return Err(refuse("a judgement breaks a protected combo"));
            }
        }
        let calc = model.score.calc.clone();
        model.set_luck_weights(live.skills, Vec::new())?;
        let trace = record_exact_det(&mut model, live.play, live.delta_times)?;
        if pinned.is_empty() && model.converted_judgements() != 0 {
            return Err(refuse("a judgement is converted"));
        }
        if model.life.has_note_damage() {
            return Err(refuse("a note deals damage"));
        }
        if model.gk.as_ref().is_some_and(|gk| !gk.ctrl.bonus_changes_fold_alike()) {
            return Err(refuse("a judgement falls between the times of Gekisou bonus changes filed together"));
        }
        rotations.push((model, calc, trace));
    }
    let splits = rotations.iter().map(|(_, _, trace)| split(trace)).collect::<Result<Vec<_>, _>>()?;
    let (first, calc, trace) = &rotations[0];
    for ((model, other_calc, other), split) in rotations.iter().zip(&splits).skip(1) {
        if !same_calc(calc, other_calc)
            || (other.frames, other.queries, model.music_length_ms)
                != (trace.frames, trace.queries, first.music_length_ms)
            || split.common.len() != splits[0].common.len()
            || !split.common.iter().zip(&splits[0].common).all(|(a, b)| same_common(a, b))
        {
            return Err(refuse("the rotations differ in an event that is not a member command"));
        }
    }
    let common = &splits[0].common;
    let mut query_slots: FxHashMap<usize, u8> = FxHashMap::default();
    let mut next_slot = 0u8;
    for event in common {
        if let BoundsEvent::Rank { start, end, .. } = event {
            let Some(end_q) = *end else {
                return Err(refuse("rank end query was not recorded"));
            };
            for q in (*start).into_iter().chain(std::iter::once(end_q)) {
                if let std::collections::hash_map::Entry::Vacant(e) = query_slots.entry(q) {
                    if next_slot == u8::MAX {
                        return Err(refuse("too many rank snapshot queries"));
                    }
                    e.insert(next_slot);
                    next_slot += 1;
                }
            }
        }
    }
    let mut notes_meta = Vec::<DetNoteMeta>::new();
    let mut note_index: FxHashMap<(usize, usize), u32> = FxHashMap::default();
    let mut det_events = DetStream::with_capacity(common.len());
    let mut seen_queries = 0usize;
    for (gap, event) in common.iter().enumerate() {
        match event {
            BoundsEvent::Note { frame, index, note } => {
                let note_pct = *calc
                    .note_factor_percent
                    .get(&note.note_type)
                    .ok_or_else(|| Error::Game(format!("note type {} has no score percent", note.note_type)))?;
                let judge_pct = *calc
                    .judgement_score_factor_percent
                    .get(&note.score_type)
                    .ok_or_else(|| Error::Game(format!("score type {} has no score percent", note.score_type)))?;
                let idx = u32::try_from(notes_meta.len()).map_err(|_| refuse("too many notes"))?;
                notes_meta.push(DetNoteMeta {
                    time_ms: note.time_ms,
                    note_id: note.note_id,
                    life: note.life,
                    note_pct,
                    judge_pct,
                    score_type: note.score_type,
                });
                note_index.insert((*frame, *index), idx);
                det_events.push(gap, DetEvent::Note { frame: *frame, idx })?;
            }
            BoundsEvent::Combo { frame, index, ordinary, gekisou } => {
                if let Some(&idx) = note_index.get(&(*frame, *index)) {
                    det_events.push(gap, DetEvent::Combo { idx, ordinary: *ordinary, gekisou: *gekisou })?;
                } else {
                    return Err(refuse("a combo event precedes its note"));
                }
            }
            BoundsEvent::Factor { frame, command } => {
                if command.band_total_power != 0 {
                    return Err(refuse("recorder produced an unproved power command"));
                }
                det_events.push(gap, DetEvent::Factor { frame: *frame, cmd: *command })?;
            }
            BoundsEvent::Query { to, .. } => {
                let slot = query_slots.get(&seen_queries).copied();
                seen_queries += 1;
                det_events.push(gap, DetEvent::Query { to: *to, slot })?;
            }
            BoundsEvent::Rank { time_ms, percent, start, end, .. } => {
                let end_q = end.ok_or_else(|| refuse("rank end query was not recorded"))?;
                let start_slot = start.map(|q| query_slots[&q]);
                let end_slot = query_slots[&end_q];
                det_events.push(
                    gap,
                    DetEvent::Rank { time_ms: *time_ms, percent: *percent, start: start_slot, end: end_slot },
                )?;
            }
            BoundsEvent::Potential { .. } | BoundsEvent::ProbabilityReady(_) => {}
            BoundsEvent::Probe { .. } => {
                return Err(refuse("unexpected probe event in lottery-free live"));
            }
        }
    }
    let mut by_rp: [[Vec<(usize, usize, crate::live::skill::FactorCommand)>; MEMBERS]; MEMBERS] = Default::default();
    for (rot, s) in splits.iter().enumerate() {
        for (gap, cmds) in s.members.iter().enumerate() {
            for &(pos, event) in cmds {
                if let BoundsEvent::Factor { frame, command } = event {
                    if command.band_total_power != 0 {
                        return Err(refuse("recorder produced an unproved power command"));
                    }
                    by_rp[rot][pos].push((gap, *frame, *command));
                }
            }
        }
    }
    let plan = DetPlan::new(&det_events);
    let calc_template = calc.clone();
    Ok(BlockPlan {
        indices: Vec::new(),
        orders: orders.to_vec(),
        open,
        free,
        k,
        by_rp,
        notes_meta,
        det_events,
        plan,
        frames: trace.frames,
        next_slot: usize::from(next_slot),
        calc_template,
    })
}

/// [`luck_exact_orders`] with the lottery law of each order given: `laws[i]` is the law [`luck_order_laws`] gives
/// `orders[i]` for the same formation and live, so the evaluation records none.
#[allow(clippy::too_many_arguments)]
pub fn luck_exact_orders_with_laws(
    master: &Master,
    skills: &LuckSkills,
    deck: &[Performer],
    notes: &[LiveNote],
    events: &[(i32, i32)],
    params: LiveParams,
    setup: &GekisouSetup,
    play: &LivePlay,
    delta_times: &[f32],
    ranking: Option<&[crate::replay::RankConfirmation]>,
    orders: &[[usize; MEMBERS]],
    laws: &[std::sync::Arc<LuckDpCertifiedResult>],
    curves: Option<&mut LuckDpCache>,
    details: bool,
) -> Result<LuckExactOrders, Error> {
    if laws.len() != orders.len() {
        return Err(Error::Input("one lottery law per order".into()));
    }
    let live = LotteryLive { master, skills, notes, events, params, setup, play, delta_times, ranking };
    exact_orders(&live, deck, orders, Some(laws), curves, details, None)
}

/// Whether the formation `deck` scores the same as at band power `power` on every lottery path of every one of
/// `orders`, in the live of [`luck_exact_orders`]. The band power enters a native note score alone: no predicate reads
/// the score, the recorder admits no power command, and the lottery recording reads no score. When every note value of
/// the evaluation has a single integer score in each lottery class, the same at both powers, every note scores the
/// same on every path at both powers, so every snapshot, rank bonus and final score does too. `laws` holds the lottery
/// law of each order when the caller has them. False means the comparison found a note value that may score
/// differently or several integers.
#[allow(clippy::too_many_arguments)]
pub fn luck_exact_orders_power_twin(
    master: &Master,
    skills: &LuckSkills,
    deck: &[Performer],
    notes: &[LiveNote],
    events: &[(i32, i32)],
    params: LiveParams,
    setup: &GekisouSetup,
    play: &LivePlay,
    delta_times: &[f32],
    ranking: Option<&[crate::replay::RankConfirmation]>,
    orders: &[[usize; MEMBERS]],
    laws: Option<&[std::sync::Arc<LuckDpCertifiedResult>]>,
    curves: Option<&mut LuckDpCache>,
    power: i32,
) -> Result<bool, Error> {
    if laws.is_some_and(|laws| laws.len() != orders.len()) {
        return Err(Error::Input("one lottery law per order".into()));
    }
    if !has_luck(setup) {
        return Err(refuse("the live has no LUCK range"));
    }
    let live = LotteryLive { master, skills, notes, events, params, setup, play, delta_times, ranking };
    let mut twin = PowerTwin::new(power);
    match exact_orders(&live, deck, orders, laws, curves, false, Some(&mut twin)) {
        Ok(_) => Ok(twin.equal()),
        // The comparison ends the evaluation at the first note value that may score differently.
        Err(_) if !twin.equal() => Ok(false),
        Err(error) => Err(error),
    }
}

/// The scores of `orders`; `twin` compares every note value scored with its scores at another power.
fn exact_orders(
    live: &LotteryLive,
    deck: &[Performer],
    orders: &[[usize; MEMBERS]],
    laws: Option<&[std::sync::Arc<LuckDpCertifiedResult>]>,
    curves: Option<&mut LuckDpCache>,
    details: bool,
    mut twin: Option<&mut PowerTwin>,
) -> Result<LuckExactOrders, Error> {
    if deck.len() != MEMBERS {
        return Err(Error::Input("an order evaluation takes five performers".into()));
    }
    let permutation = |order: &[usize; MEMBERS]| {
        let mut seen = [false; MEMBERS];
        order.iter().all(|&member| member < MEMBERS && !std::mem::replace(&mut seen[member], true))
    };
    if !orders.iter().all(permutation) {
        return Err(Error::Input("an order is a permutation of the five performers".into()));
    }
    let mut local = LuckDpCache::new(usize::MAX);
    let curves = curves.unwrap_or(&mut local);
    let mut profile = LuckExactOrdersProfile::default();
    let alone = match splice(live, deck, orders, laws, curves, details, &mut profile, twin.as_deref_mut()) {
        Ok(spliced) => return Ok(spliced),
        Err(error) => error.to_string(),
    };
    // The orders one by one score every note value again.
    if let Some(twin) = twin.as_deref_mut() {
        twin.restart();
    }
    let mut watch = Stopwatch::start();
    let scores = orders
        .iter()
        .enumerate()
        .map(|(index, order)| {
            let law = laws.map(|laws| laws[index].clone());
            let observers = Observers { reads: None, twin: twin.as_deref_mut() };
            exact_score(live, &ordered(deck, order), law, Some(&mut *curves), details, observers)
        })
        .collect::<Result<Vec<_>, _>>()?;
    profile.evaluate_ms += watch.lap();
    Ok(LuckExactOrders { scores, alone: Some(alone), laws: 0, law_recordings: 0, replays: 0, profile })
}

fn ordered(deck: &[Performer], order: &[usize; MEMBERS]) -> Vec<Performer> {
    order.iter().map(|&member| deck[member].clone()).collect()
}

/// A rotation's recording split at its common events: the common events, and the member commands with their
/// positions before each of them and after the last.
struct Split<'a> {
    common: Vec<&'a BoundsEvent>,
    members: Vec<Vec<(usize, &'a BoundsEvent)>>,
}

fn split(trace: &BoundsTrace) -> Result<Split<'_>, Error> {
    let mut split = Split { common: Vec::new(), members: vec![Vec::new()] };
    for event in &trace.events {
        match member_position(event)? {
            Some(position) => split.members.last_mut().expect("a gap").push((position, event)),
            None => {
                split.common.push(event);
                split.members.push(Vec::new());
            }
        }
    }
    Ok(split)
}

/// The performer position of a member factor command; None for any other event.
fn member_position(event: &BoundsEvent) -> Result<Option<usize>, Error> {
    let BoundsEvent::Factor { command, .. } = event else {
        return Ok(None);
    };
    if command.luck != 0 {
        if command.owner_id != -1 {
            return Err(refuse("a lottery factor command has a performer owner"));
        }
        return Ok(None);
    }
    let position = usize::try_from(command.owner_id / 100).ok().filter(|&position| position < MEMBERS);
    match position {
        Some(position) if matches!(command.owner_id % 100, 1 | 2) => Ok(Some(position)),
        _ => Err(refuse("a member factor command has no performer position")),
    }
}

/// Whether two rotations recorded the same common event. A note's score reads only whether its life is positive.
fn same_common(a: &BoundsEvent, b: &BoundsEvent) -> bool {
    use BoundsEvent as E;
    match (a, b) {
        (E::Note { frame, index, note }, E::Note { frame: f, index: i, note: n }) => {
            (frame, index, note.time_ms, note.note_id, note.note_type, note.score_type)
                == (f, i, n.time_ms, n.note_id, n.note_type, n.score_type)
                && note.life > 0
                && n.life > 0
        }
        (E::Factor { frame, command }, E::Factor { frame: f, command: c }) => frame == f && command == c,
        (E::Potential { frame, start }, E::Potential { frame: f, start: s }) => (frame, start) == (f, s),
        (E::Probe { frame, time_ms, boundary_ms }, E::Probe { frame: f, time_ms: t, boundary_ms: b }) => {
            (frame, time_ms, boundary_ms) == (f, t, b)
        }
        (E::Query { time_ms, to }, E::Query { time_ms: t, to: o }) => (time_ms, to) == (t, o),
        (E::Combo { frame, index, ordinary, gekisou }, E::Combo { frame: f, index: i, ordinary: o, gekisou: g }) => {
            (frame, index, ordinary.to_bits(), gekisou.to_bits()) == (f, i, o.to_bits(), g.to_bits())
        }
        (E::ProbabilityReady(time), E::ProbabilityReady(t)) => time == t,
        (
            E::Rank { range, time_ms, percent, start, end },
            E::Rank { range: r, time_ms: t, percent: p, start: s, end: e },
        ) => (range, time_ms, percent, start, end) == (r, t, p, s, e),
        _ => false,
    }
}

fn same_calc(a: &LiveScoreCalculator, b: &LiveScoreCalculator) -> bool {
    let factors = |c: &LiveScoreCalculator| {
        [
            c.score_adjustment_factor,
            c.music_difficulty_factor,
            c.life_onus_factor,
            c.event_bonus_factor,
            c.assist_factor,
        ]
        .map(f32::to_bits)
    };
    factors(a) == factors(b)
        && a.converted_note_count == b.converted_note_count
        && a.note_factor_percent == b.note_factor_percent
        && a.judgement_score_factor_percent == b.judgement_score_factor_percent
        && a.state == b.state
        && a.combo_table == b.combo_table
        && a.luck_weight.is_none()
        && b.luck_weight.is_none()
}

/// Every checker of a predicate tree satisfies `test`.
fn all_checkers(checker: &Checker, test: &impl Fn(&Checker) -> bool) -> bool {
    test(checker)
        && match checker {
            Checker::And { items, .. } | Checker::Or { items, .. } => items.iter().all(|item| all_checkers(item, test)),
            Checker::Not(inner) => all_checkers(inner, test),
            _ => true,
        }
}

/// Whether a life checker gives one answer for every life in `low..=high`.
fn life_constant(checker: &Checker, low: i64, high: i64) -> bool {
    let same = |value: &Option<i64>, test: fn(i64, i64) -> bool| {
        value.map_or(low == high, |value| test(low, value) == test(high, value))
    };
    match checker {
        Checker::LifeAtLeast(value) => same(value, |life, value| life >= value),
        Checker::LifeAtMost(value) => same(value, |life, value| life <= value),
        Checker::LifeGreater(value) => same(value, |life, value| life > value),
        Checker::LifeLess(value) => same(value, |life, value| life < value),
        Checker::LifeChanged { .. } | Checker::LifePercent { .. } | Checker::LifeDelta { .. } => low == high,
        Checker::Scripted { .. } => false,
        _ => true,
    }
}

/// The static part of the certificate, on a model of the formation before it plays: the bounds of the life of
/// every order while notes deal no damage.
fn certify(model: &LiveModel) -> Result<IntegerBounds, Error> {
    for skill in &model.live {
        if skill.effects.iter().any(|effect| GEKISOU_WRITERS.contains(&model.rows[effect.row].effect_type)) {
            return Err(refuse("a live skill writes Gekisou state"));
        }
    }
    let live_activation = |checker: &Checker| {
        !matches!(checker, Checker::SameMemberLiveSkill(_) | Checker::SnapMemberLiveSkillEffecting { .. })
    };
    let mut bonuses = 1i64;
    for skill in &model.cond {
        for (index, effect) in skill.updater.effects().iter().enumerate() {
            let row = &model.rows[effect.row];
            if !GEKISOU_WRITERS.contains(&row.effect_type) {
                continue;
            }
            let releases = skill.updater.updaters.iter().filter(|updater| updater.effect == index);
            let mut checkers = [&effect.trigger, &effect.condition, &effect.reset]
                .into_iter()
                .flatten()
                .chain(releases.filter_map(|updater| updater.release.as_ref()));
            if !checkers.all(|checker| all_checkers(checker, &live_activation)) {
                return Err(refuse("a Gekisou state writer reads a live-skill activation"));
            }
            if matches!(row.effect_type, 12000 | 13000) {
                bonuses = bonuses.saturating_add(row.effect_value.saturating_abs());
            }
        }
    }
    if bonuses >= 1 << 24 {
        return Err(refuse("Gekisou bonus sums may round"));
    }
    let initial = i64::from(model.life.initial_life());
    let has = |effect_type: i64| model.rows.iter().any(|row| row.effect_type == effect_type);
    let low = if has(3002) { 1 } else { initial };
    let high = if has(3001) { initial.max(2 * i64::from(model.life.max_life())) } else { initial };
    let life = |checker: &Option<Checker>| {
        checker.as_ref().is_none_or(|checker| all_checkers(checker, &|checker| life_constant(checker, low, high)))
    };
    let cumulative = |cumulative: &Option<conditions::Cumulative>| {
        low == high || !matches!(cumulative, Some(conditions::Cumulative::LifePerN { .. }))
    };
    let live = model
        .live
        .iter()
        .flat_map(|skill| &skill.effects)
        .all(|effect| life(&effect.condition) && life(&effect.release) && cumulative(&effect.cumulative));
    let cond = model.cond.iter().all(|skill| {
        skill.updater.effects().iter().all(|effect| {
            life(&effect.trigger) && life(&effect.condition) && life(&effect.reset) && cumulative(&effect.cumulative)
        }) && skill.updater.updaters.iter().all(|updater| life(&updater.release))
    });
    if !live || !cond {
        return Err(refuse("a life predicate may answer differently in another order"));
    }
    let bound = |life: i64| i32::try_from(life).map_err(|_| refuse("the life range exceeds a native integer"));
    Ok(IntegerBounds { lower: bound(low)?, upper: bound(high)? })
}

/// The lottery law of each order, and how many reduced recordings it took. The laws are composed from the lottery
/// kinds of the performers when `kinds` holds them all. Otherwise each order takes the law of the first class whose
/// pairs of performers it orders as the class's order does, and an order that no class covers records its own class.
/// Once a recording shows no class, every order not yet covered records its law alone.
fn order_laws(
    live: &LotteryLive,
    deck: &[Performer],
    orders: &[[usize; MEMBERS]],
    curves: &mut LuckDpCache,
    kinds: Option<&mut LotteryKinds<'_>>,
) -> Result<(Vec<std::sync::Arc<LuckDpCertifiedResult>>, usize), Error> {
    if let Some(kinds) = kinds
        && let Some(laws) = kinds.order_laws(live, deck, orders, curves)?
    {
        return Ok((laws, 0));
    }
    let pair = |a: usize, b: usize| -> PositionPairs { 1 << (PAIR_POSITIONS * a.min(b) + a.max(b)) };
    type Class = ([usize; MEMBERS], PositionPairs, std::sync::Arc<LuckDpCertifiedResult>);
    let mut classes = Vec::<Class>::new();
    let (mut laws, mut law_recordings, mut classless) = (Vec::with_capacity(orders.len()), 0, false);
    for order in orders {
        let mut at = [0; MEMBERS];
        for (position, &member) in order.iter().enumerate() {
            at[member] = position;
        }
        let keeps = |(class_at, pairs, _): &&Class| {
            (0..MEMBERS).all(|a| {
                (a + 1..MEMBERS).all(|b| pairs & pair(a, b) == 0 || (at[a] < at[b]) == (class_at[a] < class_at[b]))
            })
        };
        if let Some((_, _, law)) = classes.iter().find(keeps) {
            laws.push(law.clone());
            continue;
        }
        let deck = ordered(deck, order);
        law_recordings += 1;
        if !classless {
            match live.order_class(&deck, curves)? {
                Some(OrderClass { law, pairs: positions }) => {
                    let mut pairs = 0;
                    for a in 0..MEMBERS {
                        for b in a + 1..MEMBERS {
                            if positions & pair(a, b) != 0 {
                                pairs |= pair(order[a], order[b]);
                            }
                        }
                    }
                    classes.push((at, pairs, law.clone()));
                    laws.push(law);
                    continue;
                }
                None => (classless, law_recordings) = (true, law_recordings + 1),
            }
        }
        laws.push(live.law(&deck, curves)?);
    }
    Ok((laws, law_recordings))
}

/// The certified lottery law of each of `orders` of a five-performer formation (`deck` in slot order, each order the
/// slots in performance order) in `live`, as [`luck_exact_orders`] takes them. `kinds` composes them from the lottery
/// kinds of the performers when it can, and keeps the kinds and laws read here.
pub fn luck_order_laws(
    live: &LotteryLive<'_>,
    deck: &[Performer],
    orders: &[[usize; MEMBERS]],
    curves: &mut LuckDpCache,
    kinds: Option<&mut LotteryKinds<'_>>,
) -> Result<Vec<std::sync::Arc<LuckDpCertifiedResult>>, Error> {
    if deck.len() != MEMBERS {
        return Err(Error::Input("an order evaluation takes five performers".into()));
    }
    let permutation = |order: &[usize; MEMBERS]| {
        let mut seen = [false; MEMBERS];
        order.iter().all(|&member| member < MEMBERS && !std::mem::replace(&mut seen[member], true))
    };
    if !orders.iter().all(permutation) {
        return Err(Error::Input("an order is a permutation of the five performers".into()));
    }
    Ok(order_laws(live, deck, orders, curves, kinds)?.0)
}

/// The probe rows in native filing order and the probe phase binding of a formation's model before it plays.
pub(super) fn order_shape(model: &mut LiveModel, skills: &LuckSkills) -> Result<(Vec<ProbeRow>, bool), Error> {
    check_recorder(model, skills)?;
    let probes = probes_in_native_order(model, skills)?;
    check_probes(&probes)?;
    model.set_luck_weights(skills, Vec::new())?;
    Ok((probes, bind_probe_phase(model, skills)))
}

/// The scores of `orders` from the rotations' recordings, or why the certificate does not cover them. `given` holds
/// the law of each order when the caller has them; `twin` compares the note values with their scores at its power.
///
/// The performers whose conversions can change a judgement of the play stay in place: the orders that give them the
/// same positions form a block, whose rotations move only the other performers over the other positions
/// ([`splice_block`]).
#[allow(clippy::too_many_arguments)]
fn splice(
    live: &LotteryLive,
    deck: &[Performer],
    orders: &[[usize; MEMBERS]],
    given: Option<&[std::sync::Arc<LuckDpCertifiedResult>]>,
    curves: &mut LuckDpCache,
    details: bool,
    profile: &mut LuckExactOrdersProfile,
    mut twin: Option<&mut PowerTwin>,
) -> Result<LuckExactOrders, Error> {
    let mut watch = Stopwatch::start();
    let pinned = converters(live, deck);
    if pinned.len() > MAX_PINNED {
        return Err(refuse("more performers convert judgements than the rotations hold in place"));
    }
    // The shape of each order, on one model of the formation whose members move to each order in turn: members that
    // have not acted move to other positions exactly as a model built for the new order (see `OrderedLive`).
    let mut model = live.model(deck)?;
    let mut assign: Vec<usize> = (0..MEMBERS).collect();
    let mut shapes = Vec::with_capacity(orders.len());
    for order in orders {
        model.move_to(&mut assign, order)?;
        shapes.push(order_shape(&mut model, live.skills)?);
    }
    profile.setup_ms += watch.lap();
    let mut blocks = Vec::<(Vec<usize>, Vec<usize>)>::new();
    for (index, order) in orders.iter().enumerate() {
        let at: Vec<usize> = pinned
            .iter()
            .map(|&member| order.iter().position(|&other| other == member).expect("an order is a permutation"))
            .collect();
        match blocks.iter_mut().find(|(other, _)| *other == at) {
            Some((_, block)) => block.push(index),
            None => blocks.push((at, vec![index])),
        }
    }
    let mut scores = vec![None; orders.len()];
    let mut distinct = Vec::<std::sync::Arc<LuckDpCertifiedResult>>::new();
    let (mut law_recordings, mut replays, mut life) = (0, 0, None);
    for (at, block) in &blocks {
        let pick = |index: &usize| (orders[*index], shapes[*index].clone());
        let (block_orders, block_shapes): (Vec<_>, Vec<_>) = block.iter().map(pick).unzip();
        let block_given: Option<Vec<_>> = given.map(|laws| block.iter().map(|&index| laws[index].clone()).collect());
        let spliced = splice_block(
            live,
            deck,
            Block { pinned: &pinned, at, orders: &block_orders, shapes: &block_shapes, given: block_given.as_deref() },
            curves,
            details,
            profile,
            twin.as_deref_mut(),
            &mut life,
            &mut watch,
        )?;
        for (&index, score) in block.iter().zip(spliced.scores) {
            scores[index] = Some(score);
        }
        for law in spliced.laws {
            if !distinct.iter().any(|other| std::sync::Arc::ptr_eq(other, &law)) {
                distinct.push(law);
            }
        }
        law_recordings += spliced.law_recordings;
        replays += spliced.replays;
    }
    Ok(LuckExactOrders {
        scores: scores.into_iter().map(|score| score.expect("every order has a block")).collect(),
        alone: None,
        laws: distinct.len(),
        law_recordings,
        replays,
        profile: *profile,
    })
}

/// The most performers [`splice`] holds in place: a block of orders then still takes its scores from three rotations.
const MAX_PINNED: usize = 2;

/// The performers of `deck` whose judgement conversions can change a judgement of the play. A judgement reaches every
/// converter as the play declares it, and the first converter that changes it makes the only change, so a performer
/// whose conversions change none of the declared judgements converts none in any formation.
fn converters(live: &LotteryLive, deck: &[Performer]) -> Vec<usize> {
    (0..MEMBERS)
        .filter(|&member| luck_play_converts(live.master, std::slice::from_ref(&deck[member]), live.notes, live.play))
        .collect()
}

/// The orders of one block of [`splice`]: each places the performer `pinned[t]` at the position `at[t]`.
struct Block<'a> {
    pinned: &'a [usize],
    at: &'a [usize],
    orders: &'a [[usize; MEMBERS]],
    shapes: &'a [(Vec<ProbeRow>, bool)],
    given: Option<&'a [std::sync::Arc<LuckDpCertifiedResult>]>,
}

/// What [`splice_block`] gives: the score and the law of each order of the block, the reduced recordings made for
/// the laws and the joint replays run.
struct SplicedBlock {
    scores: Vec<LuckExactScore>,
    laws: Vec<std::sync::Arc<LuckDpCertifiedResult>>,
    law_recordings: usize,
    replays: usize,
}

/// The scores of a block's orders from the recordings of its rotations. With `k` free positions `open` and free
/// performers `free`, rotation `j` places `free[(j + i) % k]` at `open[i]` and every pinned performer at its position,
/// so every free performer takes every free position in exactly one rotation. The certificate of this module then
/// holds for the block's orders as it does for all orders with five rotations: a pinned performer's commands and
/// conversions are a function of the performer, its position and the common events, so every rotation of the block
/// files them alike, and the judgements its conversions change are common events of the block. `life` keeps the life
/// bounds of the first rotation certified.
#[allow(clippy::too_many_arguments)]
fn splice_block(
    live: &LotteryLive,
    deck: &[Performer],
    block: Block<'_>,
    curves: &mut LuckDpCache,
    details: bool,
    profile: &mut LuckExactOrdersProfile,
    mut twin: Option<&mut PowerTwin>,
    life: &mut Option<IntegerBounds>,
    watch: &mut Stopwatch,
) -> Result<SplicedBlock, Error> {
    let Block { pinned, at, orders, shapes, given } = block;
    let luck = has_luck(live.setup);
    let open: Vec<usize> = (0..MEMBERS).filter(|position| !at.contains(position)).collect();
    let free: Vec<usize> = (0..MEMBERS).filter(|member| !pinned.contains(member)).collect();
    let k = open.len();
    let mut rotations = Vec::with_capacity(k);
    for rotation in 0..k {
        let mut order = [0; MEMBERS];
        for (&member, &position) in pinned.iter().zip(at) {
            order[position] = member;
        }
        for (i, &position) in open.iter().enumerate() {
            order[position] = free[(rotation + i) % k];
        }
        let mut model = live.model(&ordered(deck, &order))?;
        check_recorder(&model, live.skills)?;
        if life.is_none() {
            *life = Some(certify(&model)?);
            // Good to Just keep the combo; waiting and passed notes leave it.
            let breaks = live
                .play
                .frames
                .iter()
                .flat_map(|frame| &frame.judged)
                .any(|note| !matches!(note.judgement, 0 | 3..=7));
            if breaks && model.rows.iter().any(|row| row.effect_type == 12004) {
                return Err(refuse("a judgement breaks a protected combo"));
            }
        }
        let probes = probes_in_native_order(&model, live.skills)?;
        let calc = model.score.calc.clone();
        model.set_luck_weights(live.skills, Vec::new())?;
        let trace = record_exact(&mut model, probes, luck, live.play, live.delta_times)?;
        if pinned.is_empty() && model.converted_judgements() != 0 {
            return Err(refuse("a judgement is converted"));
        }
        if model.life.has_note_damage() {
            return Err(refuse("a note deals damage"));
        }
        if model.gk.as_ref().is_some_and(|gk| !gk.ctrl.bonus_changes_fold_alike()) {
            return Err(refuse("a judgement falls between the times of Gekisou bonus changes filed together"));
        }
        rotations.push((model, calc, trace));
    }
    let splits = rotations.iter().map(|(_, _, trace)| split(trace)).collect::<Result<Vec<_>, _>>()?;
    let (first, calc, trace) = &rotations[0];
    for ((model, other_calc, other), split) in rotations.iter().zip(&splits).skip(1) {
        if !same_calc(calc, other_calc)
            || (other.frames, other.queries, model.music_length_ms)
                != (trace.frames, trace.queries, first.music_length_ms)
            || split.common.len() != splits[0].common.len()
            || !split.common.iter().zip(&splits[0].common).all(|(a, b)| same_common(a, b))
        {
            return Err(refuse("the rotations differ in an event that is not a member command"));
        }
    }
    let rush_percent = rush_percent(live.master, calc)?;
    let life = life.expect("the first rotation's certificate");
    let frame_times: Vec<_> = first.trace.iter().map(|&(time, _)| time).collect();
    profile.record_ms += watch.lap();
    let (laws, law_recordings) = match given {
        Some(laws) => (laws.to_vec(), 0),
        // Without a LUCK range every note keeps class 00 and nothing files a Rush.
        None if !luck => (vec![no_lottery(live.play, live.skills); orders.len()], 0),
        None => order_laws(live, deck, orders, curves, None)?,
    };
    profile.law_ms += watch.lap();
    // Orders that share one replay: the same probe phase binding, probe rows in all or none, and the same possible
    // lottery transitions.
    let mut groups = Vec::<Vec<usize>>::new();
    for (index, (rows, phase)) in shapes.iter().enumerate() {
        let shares = |other: &usize| {
            let ((other_rows, other_phase), law, other_law) = (&shapes[*other], &laws[index], &laws[*other]);
            other_phase == phase
                && other_rows.is_empty() == rows.is_empty()
                && (std::sync::Arc::ptr_eq(law, other_law)
                    || (law.probe_transitions == other_law.probe_transitions
                        && law.rush_transitions == other_law.rush_transitions))
        };
        match groups.iter_mut().find(|group| group.len() < MAX_LANES && shares(&group[0])) {
            Some(group) => group.push(index),
            None => groups.push(vec![index]),
        }
    }
    let mut scores = vec![None; orders.len()];
    for group in &groups {
        // The lanes whose order takes the commands of rotation `j` at position `q`, by `[j][q]`: those of the rotation
        // that places the order's performer there, and those of the first rotation at a pinned position.
        let mut lanes = [[0 as Orders; MEMBERS]; MEMBERS];
        for (lane, &index) in group.iter().enumerate() {
            for (position, &member) in orders[index].iter().enumerate() {
                let rotation = match open.iter().position(|&other| other == position) {
                    Some(i) => (free.iter().position(|&other| other == member).expect("a free performer") + k - i) % k,
                    None => 0,
                };
                lanes[rotation][position] |= 1 << lane;
            }
        }
        let all = first_orders(group.len());
        let common = &splits[0].common;
        let mut events = Vec::new();
        for gap in 0..=common.len() {
            for (rotation, split) in splits.iter().enumerate() {
                for &(position, event) in &split.members[gap] {
                    let orders = lanes[rotation][position];
                    if orders != 0 {
                        events.push((event.clone(), orders));
                    }
                }
            }
            if let Some(&event) = common.get(gap) {
                events.push((event.clone(), all));
            }
        }
        // The orders of each distinct set of probe rows.
        let mut configs = Vec::<(Orders, Vec<ProbeRow>)>::new();
        for (lane, &index) in group.iter().enumerate() {
            let rows = &shapes[index].0;
            let same = |other: &Vec<ProbeRow>| {
                other.len() == rows.len()
                    && other.iter().zip(rows).all(|(a, b)| (a.owner, a.value.to_bits()) == (b.owner, b.value.to_bits()))
            };
            match configs.iter_mut().find(|(_, other)| same(other)) {
                Some((orders, _)) => *orders |= 1 << lane,
                None => configs.push((1 << lane, rows.clone())),
            }
        }
        let phase = &shapes[group[0]].1;
        let schedule = Schedule {
            events,
            frames: trace.frames,
            queries: trace.queries,
            configs,
            frame_times: frame_times.clone(),
            music_length_ms: first.music_length_ms,
            lanes: group.len(),
            final_lives: vec![life; group.len()],
        };
        let group_laws: Vec<_> = group.iter().map(|&index| laws[index].clone()).collect();
        let results = exact_schedule(
            &schedule,
            calc,
            rush_percent,
            &group_laws,
            live.play,
            *phase,
            live.setup.fevers.len(),
            true,
            None,
            details,
            LuckExactProfile::default(),
            Stopwatch::start(),
            Observers { reads: None, twin: twin.as_deref_mut() },
        )?;
        for (&index, score) in group.iter().zip(results) {
            scores[index] = Some(score);
        }
    }
    profile.evaluate_ms += watch.lap();
    Ok(SplicedBlock {
        scores: scores.into_iter().map(|score| score.expect("every order has a group")).collect(),
        laws,
        law_recordings,
        replays: groups.len(),
    })
}

#[cfg(test)]
mod det_replay_tests {
    use super::*;
    use crate::live::full::combo::ComboCounter;
    use crate::live::full::scorecalc::{IncrementalCalculator, NoteCommand};
    use crate::live::score::LiveScoreSettings;

    fn factor(time_ms: i32, owner_id: i32, note_mill: i32) -> crate::live::skill::FactorCommand {
        crate::live::skill::FactorCommand {
            time_ms,
            owner_id,
            note_mill,
            combo_mill: 0,
            judgement: 0,
            judge_mill: 0,
            band_total_power: 0,
            luck: 0,
        }
    }

    /// A det_fast recording must emit a Query on every tick where native calculate rewinds or executes work.
    /// Skipping a factor-only rewind at an unchanged score frame (`to == prev`) drops a float round-trip of
    /// FrameDiff undo/execute (`s.note_score_up -= diff.note` is not exact in binary32), so DetCalc's factor
    /// state and integer note scores drift from native IncrementalCalculator. Checks DetCalc at EVERY emitted
    /// Query (matching `time_ms` occurrences in order, as `slot_scores` used by `Rank` do) and at the final score.
    fn assert_det_replay_matches_native(tail_queries: &[i32], after_last_query_factors: &[i32]) {
        let power = 5365;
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
        let mut calc = LiveScoreCalculator::new(power, 20, 5, &settings, 1.0, 1.0, None);
        calc.music_difficulty_factor = 1.0;

        let mut inc = IncrementalCalculator::new(calc.clone(), 4000);
        inc.begin_bounds_det();
        let mut plain = IncrementalCalculator::new(calc.clone(), 4000);
        let combo = ComboCounter::new(4);
        let mut native_by_time: std::collections::HashMap<i32, std::collections::VecDeque<i32>> =
            std::collections::HashMap::new();

        let mut step = |t: i32, inc: &mut IncrementalCalculator, plain: &mut IncrementalCalculator| -> i32 {
            let expected = plain.calculate(t, &combo, None).unwrap();
            let got = inc.calculate(t, &combo, None).unwrap();
            assert_eq!(got, expected, "native vs plain score at t={t}");
            native_by_time.entry(t).or_default().push_back(got);
            got
        };

        // Permanent baseline factor, then a note judged on the tick before factor-only rewinds land.
        inc.add_factor(factor(10, 999, 40688));
        plain.add_factor(factor(10, 999, 40688));
        step(10, &mut inc, &mut plain);

        inc.add_note(NoteCommand::new(65, 1000, 1, 1, 5));
        plain.add_note(NoteCommand::new(65, 1000, 1, 1, 5));
        step(50, &mut inc, &mut plain);

        // Factor-only rewind ticks inside an already-calculated frame (`to == prev`, `note_added == false`).
        let mut t = 60;
        let mut last_native = plain.calculate(50, &combo, None).unwrap();
        for (i, &mill) in tail_queries.iter().enumerate() {
            let f = factor(t - 5, 201 + i as i32, mill);
            inc.add_factor(f);
            plain.add_factor(f);
            last_native = step(t, &mut inc, &mut plain);
            t += 10;
        }
        // Factors filed after the last calculate call are not yet part of native `score` either.
        for &ft in after_last_query_factors {
            let f = factor(ft, 301, 12345);
            inc.add_factor(f);
            plain.add_factor(f);
        }

        let trace = inc.bounds_trace.as_ref().expect("det recorder");
        let mut notes_meta = Vec::<DetNoteMeta>::new();
        let mut note_index = FxHashMap::default();
        for event in &trace.events {
            if let BoundsEvent::Note { frame, index, note } = event {
                let idx = notes_meta.len() as u32;
                notes_meta.push(DetNoteMeta {
                    time_ms: note.time_ms,
                    note_id: note.note_id,
                    life: note.life,
                    note_pct: *calc.note_factor_percent.get(&note.note_type).unwrap(),
                    judge_pct: *calc.judgement_score_factor_percent.get(&note.score_type).unwrap(),
                    score_type: note.score_type,
                });
                note_index.insert((*frame, *index), idx);
            }
        }

        let mut det_calc = calc.clone();
        let mut det = DetCalc::new(&mut det_calc, trace.frames, &notes_meta);
        for event in &trace.events {
            match event {
                BoundsEvent::Note { frame, index, .. } => {
                    det.add_note(*frame, note_index[&(*frame, *index)]);
                }
                BoundsEvent::Combo { frame, index, ordinary, gekisou } => {
                    let idx = note_index[&(*frame, *index)];
                    det.combo[idx as usize] = (*ordinary, *gekisou);
                }
                BoundsEvent::Factor { frame, command } => det.add_factor(*frame, *command),
                BoundsEvent::Query { time_ms, to } => {
                    det.calculate(*to).unwrap();
                    let native_at_query = native_by_time
                        .get_mut(time_ms)
                        .and_then(std::collections::VecDeque::pop_front)
                        .expect("a recorded Query must correspond to a native calculate call");
                    assert_eq!(det.score, native_at_query, "DetCalc score mismatch at query time_ms={time_ms}");
                }
                _ => {}
            }
        }
        assert_eq!(det.score, last_native, "final DetCalc score must match native last calculated score");
    }

    #[test]
    fn det_calc_matches_native_across_factor_only_rewind_ticks() {
        // Two factor-only rewinds on same-frame play ticks 60 and 70; the last calculate has no later Query to
        // absorb it.
        assert_det_replay_matches_native(&[59531, 5000], &[]);
        // Also with member factors filed after the final Query (must not be pre-counted in DetCalc::score).
        assert_det_replay_matches_native(&[59531, 5000], &[72, 75]);
        // Non-advancing interleaved factor-only rewinds before another advancing query.
        assert_det_replay_matches_native(&[59531, 12000, 5000, 31000], &[88]);
    }
    /// Literal reference replay loop over `Vec<(usize, DetEvent)>` (independent of `DetStream` and merge code).
    fn run_ref_order(
        det: &mut DetCalc<'_>,
        det_events: &[(usize, DetEvent)],
        order_cmds: &[(usize, usize, usize, crate::live::skill::FactorCommand)],
        slot_scores: &mut [i32],
    ) -> Result<i32, Error> {
        det.reset();
        let mut ci = 0usize;
        for &(gap, ref ev) in det_events {
            while ci < order_cmds.len() && order_cmds[ci].0 <= gap {
                let (_, _, frame, cmd) = order_cmds[ci];
                det.add_factor(frame, cmd);
                ci += 1;
            }
            match *ev {
                DetEvent::Note { frame, idx } => det.add_note(frame, idx),
                DetEvent::Combo { idx, ordinary, gekisou } => det.combo[idx as usize] = (ordinary, gekisou),
                DetEvent::Factor { frame, cmd } => det.add_factor(frame, cmd),
                DetEvent::Query { to, slot } => {
                    let s = det.calculate(to)?;
                    if let Some(slot) = slot {
                        slot_scores[slot as usize] = s;
                    }
                }
                DetEvent::Rank { time_ms, percent, start, end } => {
                    let s0 = start.map_or(0, |s| slot_scores[s as usize]);
                    let s1 = slot_scores[end as usize];
                    let bonus = ((i128::from(s1.wrapping_sub(s0)) * i128::from(percent)) / 100) as i32;
                    det.pending_fixed = Some((time_ms, bonus));
                }
            }
        }
        while ci < order_cmds.len() {
            let (_, _, frame, cmd) = order_cmds[ci];
            det.add_factor(frame, cmd);
            ci += 1;
        }
        Ok(det.score)
    }

    fn assert_state_bits_eq(a: &crate::live::score::ScoreFactorState, b: &crate::live::score::ScoreFactorState) {
        assert_eq!(a.band_total_power, b.band_total_power);
        assert_eq!(a.added_luck_bonus, b.added_luck_bonus);
        assert_eq!(a.gekisou_rank_bonus_score, b.gekisou_rank_bonus_score);
        assert_eq!(a.combo_score_up.to_bits(), b.combo_score_up.to_bits(), "combo_score_up bits differ");
        assert_eq!(a.note_score_up.to_bits(), b.note_score_up.to_bits(), "note_score_up bits differ");
        assert_eq!(a.just.to_bits(), b.just.to_bits(), "just bits differ");
        assert_eq!(a.perfect.to_bits(), b.perfect.to_bits(), "perfect bits differ");
        assert_eq!(a.great.to_bits(), b.great.to_bits(), "great bits differ");
        assert_eq!(a.good.to_bits(), b.good.to_bits(), "good bits differ");
    }

    #[test]
    fn det_replay_clean_query_merge_matches_unmerged_bit_exact() {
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
        let mut base_calc = LiveScoreCalculator::new(5365, 20, 5, &settings, 1.0, 1.0, None);
        base_calc.music_difficulty_factor = 1.0;
        let mut notes_meta = Vec::new();
        for i in 0..64u32 {
            notes_meta.push(DetNoteMeta {
                time_ms: (i as i32) * 250 + 10,
                note_id: 100 + i as i32,
                life: 900 + (i as i32 * 37 % 200),
                note_pct: 100 + (i as i32 % 5),
                judge_pct: 100,
                score_type: 5,
            });
        }
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut rng = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for trial in 0..500 {
            let mut det_events: Vec<(usize, DetEvent)> = Vec::new();
            let mut gap = 0usize;
            let mut prev_to = 0i32;
            let mut max_slot: usize = 0;
            let mut any_slot = false;
            let mut rank_seq = 0i32;
            let n_ev = 220 + (rng() % 180) as usize;
            for _ in 0..n_ev {
                if rng() % 3 == 0 && gap < 40 {
                    gap += 1;
                }
                let pick = rng() % 100;
                if pick < 22 {
                    det_events.push((gap, DetEvent::Note { frame: (rng() % 70) as usize, idx: (rng() % 64) as u32 }));
                } else if pick < 38 {
                    let f = (rng() % 70) as i32;
                    let mut c =
                        factor(f * 100 + (rng() % 80) as i32, (rng() % 12) as i32 * 100 + 1, (rng() % 9000) as i32);
                    c.combo_mill = (rng() % 5000) as i32 - 1000;
                    c.judgement = [6, 5, 4, 3][(rng() % 4) as usize];
                    c.judge_mill = (rng() % 4000) as i32 - 500;
                    det_events.push((gap, DetEvent::Factor { frame: f as usize, cmd: c }));
                } else if pick < 90 {
                    let delta = rng() % 10;
                    let to = if delta < 2 && prev_to > 12 {
                        prev_to - (rng() % 10) as i32 - 1
                    } else {
                        prev_to + (delta as i32)
                    };
                    prev_to = to.clamp(0, 79);
                    let slot = if rng() % 5 == 0 {
                        let s = (rng() % 8) as usize;
                        max_slot = max_slot.max(s);
                        any_slot = true;
                        Some(s as u8)
                    } else {
                        None
                    };
                    det_events.push((gap, DetEvent::Query { to: prev_to, slot }));
                } else if pick < 94 {
                    det_events.push((
                        gap,
                        DetEvent::Combo {
                            idx: (rng() % 64) as u32,
                            ordinary: 1.0 + (rng() % 50) as f32 * 0.01,
                            gekisou: 1.0,
                        },
                    ));
                } else if any_slot {
                    let end = (rng() % (max_slot as u64 + 1)) as u8;
                    let start = if rng() % 3 == 0 { None } else { Some((rng() % (end as u64 + 1)) as u8) };
                    // Widely spaced score-frame indices so distinct pending_fixed entries never share a frame
                    // (mirrors production Rank events on distinct range boundaries).
                    rank_seq += 1;
                    det_events.push((
                        gap,
                        DetEvent::Rank {
                            time_ms: 1_000_000 + rank_seq * 100_000,
                            percent: 10 + (rng() % 90) as i64,
                            start,
                            end,
                        },
                    ));
                }
            }
            for sub in 0..4 {
                let mut order_cmds: Vec<(usize, usize, usize, crate::live::skill::FactorCommand)> = Vec::new();
                let n_cmd = (rng() % 40) as usize;
                for _ in 0..n_cmd {
                    let g = if gap == 0 { 0 } else { (rng() as usize) % (gap + 1) };
                    let rot = (rng() % 5) as usize;
                    let f = (rng() % 70) as i32;
                    let cmd = factor(f * 100 + (rng() % 80) as i32, (rng() % 5) as i32 + 1, (rng() % 8000) as i32);
                    order_cmds.push((g, rot, f as usize, cmd));
                }
                order_cmds.sort_by_key(|&(g, rot, _, _)| (g, rot));

                let stream = DetStream::from_pairs(&det_events).unwrap();
                assert_eq!(stream.len(), det_events.len());

                // Independent reference loop over the original Vec<(usize, DetEvent)> (literal e8ea250 loop).
                let mut calc_r = base_calc.clone();
                let mut dr = DetCalc::new(&mut calc_r, 80, &notes_meta);
                let mut sr = vec![0i32; 8];
                let rr = run_ref_order(&mut dr, &det_events, &order_cmds, &mut sr);

                let mut calc_a = base_calc.clone();
                let mut da = DetCalc::new(&mut calc_a, 80, &notes_meta);
                let mut sa = vec![0i32; 8];
                let ra = replay_det_order::<false>(&mut da, &stream, &order_cmds, &mut sa);

                let mut calc_b = base_calc.clone();
                let mut db = DetCalc::new(&mut calc_b, 80, &notes_meta);
                let mut sb = vec![0i32; 8];
                let rb = replay_det_order::<true>(&mut db, &stream, &order_cmds, &mut sb);

                let mut calc_p = base_calc.clone();
                let mut dp = DetCalc::new(&mut calc_p, 80, &notes_meta);
                let mut sp = vec![0i32; 8];
                let plan = DetPlan::new(&stream);
                let rp = replay_det_order_planned(&mut dp, &stream, &plan, &order_cmds, &mut sp);

                for (tag, res, ss, d) in
                    [("soa-unmerged", &ra, &sa, &da), ("soa-merged", &rb, &sb, &db), ("soa-planned", &rp, &sp, &dp)]
                {
                    match (rr.as_ref(), res.as_ref()) {
                        (Ok(ref_score), Ok(got)) => {
                            assert_eq!(*got, *ref_score, "{tag} score differs at trial={trial} sub={sub}");
                            assert_eq!(*ss, sr, "{tag} slot_scores differ at trial={trial} sub={sub}");
                        }
                        (Err(_), Err(_)) => {}
                        _ => {
                            panic!("{tag} Ok/Err differs from reference at trial={trial} sub={sub}: {rr:?} vs {res:?}")
                        }
                    }
                    assert_eq!(d.prev, dr.prev, "{tag} prev differs at trial={trial} sub={sub}");
                    assert_eq!(d.added, dr.added, "{tag} added differs at trial={trial} sub={sub}");
                    assert_eq!(d.pending_fixed, dr.pending_fixed, "{tag} pending_fixed differs");
                    assert_state_bits_eq(&d.calc.state, &dr.calc.state);
                }
            }
        }
    }
}
