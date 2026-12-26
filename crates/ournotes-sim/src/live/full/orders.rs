//! One live played in many performance orders.
//!
//! Until a member acts (its chart skill event fires, or one of its condition skills starts an effect or draws a random
//! value), the live does not depend on where that member performs: its skills only read the live's state, and their
//! own state moves with them. So a model can move members that have not acted to other positions, and the result
//! plays on exactly as a model built for the new order. [`OrderedLive::simulate_orders`] uses this to play the
//! frames that orders share only once.
//!
//! [`OrderedLive::simulate_orders_bounded`] also gives up on the orders as soon as their payoffs cannot reach a
//! threshold. The played orders form a tree: a node is a set of orders that share a model, and it splits into one
//! child per position a member takes in its orders. The play keeps a bound on the payoff sum of every node on the
//! path from the root to the node being played, from the caller's bounds and the exact payoffs of the orders done.

use std::cmp::Reverse;
use std::ops::ControlFlow;

use super::*;

thread_local! {
    static SKIP_TRACE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with per-frame `LiveModel::trace` recording disabled inside `OrderedLive::play_orders`.
/// `frames_played()` remains exact, and existing trace-inspecting callers are unaffected.
pub fn without_trace<R>(f: impl FnOnce() -> R) -> R {
    struct Guard(bool);
    impl Drop for Guard {
        fn drop(&mut self) {
            SKIP_TRACE.with(|c| c.set(self.0));
        }
    }
    let prev = SKIP_TRACE.with(|c| c.replace(true));
    let _guard = Guard(prev);
    f()
}

/// The inputs of a live whose members can perform in any order.
#[derive(Clone, Debug)]
pub struct OrderedLive {
    /// The members in a reference order. An order lists, for each performance position, an index into this list.
    pub performers: Vec<Performer>,
    pub notes: Vec<LiveNote>,
    /// The chart's skill events `(performance position, time)`.
    pub events: Vec<(i32, i32)>,
    pub params: LiveParams,
    pub gekisou: Option<GekisouSetup>,
    pub rank_confirmations: Option<Vec<crate::replay::RankConfirmation>>,
    pub play: LivePlay,
    /// The delta time of each frame of `play`, in seconds.
    pub delta_times: Vec<f32>,
    /// The lottery-related skills of the master: a deck that reads a probability in a live without a LUCK range then
    /// plays its native score without a random draw ([`prepare_lottery_free`]). `None` plays every deck as it is.
    pub lottery_free: Option<std::sync::Arc<LuckSkills>>,
}

/// The work [`OrderedLive::simulate_orders`] or [`OrderedLive::simulate_orders_bounded`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrderSharing {
    /// Frames played, every replay included.
    pub frames: u64,
    /// Frames a separate simulation of each distinct order plays.
    pub separate_frames: u64,
    /// Points where the orders went separate ways.
    pub branches: u64,
    /// Frames played again after a member acted unannounced (not through a chart skill event).
    pub replayed: u64,
    /// Model copies made.
    pub clones: u64,
    /// Calls of the bound.
    pub bounds: u64,
    /// The last bound on the aggregate payoff of all orders: their sum for sum evaluation, or their maximum
    /// for maximum evaluation. Exact when every order completed; `None` without bounds.
    pub bound: Option<i128>,
}

/// How [`OrderedLive::simulate_orders_bounded`] ended. Either way the orders visited have their exact results.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrdersOutcome {
    /// Every order was visited.
    Complete(OrderSharing),
    /// The aggregate payoff of all orders is below the threshold; the remaining orders were given up.
    Stopped(OrderSharing),
    /// The bound asked to stop; the remaining orders were given up, and the aggregate payoff is not known to lie
    /// below the threshold.
    Interrupted(OrderSharing),
}

/// Completion of a maximum search over orders and an optional previously attained payoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaximumOrdersOutcome {
    /// Every requested order was evaluated, so its complete score/life vector is available.
    AllOrders(OrderSharing),
    /// The maximum is proved. Omitted orders have a strict upper bound below an attained payoff;
    /// their individual outcomes remain unknown. Equal-payoff orders are always evaluated.
    MaximumProven { sharing: OrderSharing, omitted_orders: usize },
    /// The maximum is proved below the supplied threshold.
    BelowThreshold(OrderSharing),
    /// Evaluation was interrupted; completed orders supply witnesses but no maximum proof.
    Interrupted(OrderSharing),
}

impl From<OrdersOutcome> for MaximumOrdersOutcome {
    fn from(value: OrdersOutcome) -> Self {
        match value {
            OrdersOutcome::Complete(sharing) => Self::AllOrders(sharing),
            OrdersOutcome::Stopped(sharing) => Self::BelowThreshold(sharing),
            OrdersOutcome::Interrupted(sharing) => Self::Interrupted(sharing),
        }
    }
}

/// One completed order's power-parameterized native program and power-independent terminal life.
#[derive(Clone, Debug)]
pub struct RecordedOrder {
    /// Index in the caller's order array.
    pub index: usize,
    pub program: std::sync::Arc<ScoreProgram>,
    pub final_life: i32,
    pub random_draws: u64,
}

/// A set of orders that agree on the `fixed` positions, with a model that has played a common prefix for all of them.
/// The model holds the members in the arrangement `assign` (position -> member) and no member of an open position has
/// acted yet.
struct Node {
    model: LiveModel,
    assign: Vec<usize>,
    fixed: u32,
    orders: Vec<usize>,
}

/// The caller's bound on the selected payoff reduction.
type UpperFn<'u> = dyn FnMut(&[usize], &LiveModel, Settled) -> Result<ControlFlow<(), i128>, Error> + 'u;

struct Bounds<'u> {
    stop_below: i128,
    check_every: usize,
    reduction: Reduction,
    pruning: Option<&'u mut MaximumPruning>,
    upper: &'u mut UpperFn<'u>,
}

struct MaximumPruning {
    attained: Option<i128>,
    omitted_orders: usize,
}

#[derive(Clone, Copy)]
enum Reduction {
    Sum,
    Maximum,
}

impl Reduction {
    fn identity(self) -> i128 {
        match self {
            Self::Sum => 0,
            Self::Maximum => i128::MIN,
        }
    }

    fn combine(self, left: i128, right: i128) -> i128 {
        match self {
            Self::Sum => left + right,
            Self::Maximum => left.max(right),
        }
    }

    fn bound(self, left: i128, right: i128) -> i128 {
        match self {
            Self::Sum => left.saturating_add(right),
            Self::Maximum => left.max(right),
        }
    }
}

/// Why a bounded play returned early.
enum Halt {
    Stopped,
    Interrupted,
    Dominated,
}

/// What the play knows of the aggregate payoff of one node on the path to the node being played.
struct Level {
    /// The least bound given for the node.
    cap: i128,
    /// Whether the node has split. Its orders are then those of the children done (payoffs summing to `done`), those
    /// of the children not started (bounds `rest`) and those of the child being played (the next level).
    split: bool,
    done: i128,
    rest: Vec<i128>,
}

struct Driver<'a, 'u, 'v> {
    live: &'a OrderedLive,
    orders: &'a [Vec<usize>],
    /// `future[p]`: the earliest chart time of a note judged in frame `p` or later.
    future: Vec<i32>,
    bounds: Option<Bounds<'u>>,
    visit: &'v mut (dyn FnMut(usize, &LiveModel) -> Result<i128, Error> + 'v),
    /// Entries whose outcomes are neither evaluated nor excluded by a strict maximum bound.
    left: usize,
    levels: Vec<Level>,
    stats: OrderSharing,
}

impl OrderedLive {
    fn check_order(&self, order: &[usize]) -> Result<(), Error> {
        let n = self.performers.len();
        if order.len() != n {
            return Err(Error::Input(format!("{order:?} is not an order of {n} members")));
        }
        if n <= 32 {
            let mut seen = [false; 32];
            if order.iter().any(|&s| s >= n || std::mem::replace(&mut seen[s], true)) {
                return Err(Error::Input(format!("{order:?} is not an order of {n} members")));
            }
        } else {
            let mut seen = vec![false; n];
            if order.iter().any(|&s| s >= n || std::mem::replace(&mut seen[s], true)) {
                return Err(Error::Input(format!("{order:?} is not an order of {n} members")));
            }
        }
        Ok(())
    }

    /// Builds the live for one order: `order[p]` performs at position `p`.
    pub fn model(&self, master: &Master, order: &[usize]) -> Result<LiveModel, Error> {
        self.check_order(order)?;
        let deck: Vec<Performer> = order.iter().map(|&s| self.performers[s].clone()).collect();
        let mut model = match &self.gekisou {
            None => LiveModel::new(master, &deck, &self.notes, &self.events, self.params)?,
            Some(g) if self.rank_confirmations.is_some() => {
                LiveModel::new_gekisou_external(master, &deck, &self.notes, &self.events, self.params, g)?
            }
            Some(g) => LiveModel::new_gekisou(master, &deck, &self.notes, &self.events, self.params, g)?,
        };
        if let Some(confirmations) = &self.rank_confirmations {
            model.set_rank_confirmation_timeline(confirmations)?;
        }
        if let Some(skills) = &self.lottery_free {
            prepare_lottery_free(&mut model, skills)?;
        }
        Ok(model)
    }

    /// Plays the whole live in one order with the given random streams.
    pub fn simulate(&self, master: &Master, order: &[usize], random: LiveRandom) -> Result<LiveModel, Error> {
        let mut model = self.model(master, order)?;
        model.set_random(random);
        model.play_frames(&self.play, &self.delta_times, self.play.frames.len())?;
        Ok(model)
    }

    /// Plays the whole live in every order of `orders`, all with the same random streams, and calls `visit` with the
    /// index of each order and its finished model (equal orders share one). The result for each order is that of
    /// [`OrderedLive::simulate`].
    ///
    /// The orders share a model until a member whose position is still open acts. The model then goes back to the
    /// frame before, and continues once for each position that member takes in the orders (for a skill event, once for
    /// each member the orders put at the event's position).
    pub fn simulate_orders(
        &self,
        master: &Master,
        orders: &[Vec<usize>],
        random: LiveRandom,
        mut visit: impl FnMut(usize, &LiveModel) -> Result<(), Error>,
    ) -> Result<OrderSharing, Error> {
        let mut payoff = |i: usize, m: &LiveModel| visit(i, m).map(|()| 0i128);
        match self.play_orders(master, orders, random, false, None, &mut payoff)? {
            OrdersOutcome::Complete(s) | OrdersOutcome::Stopped(s) | OrdersOutcome::Interrupted(s) => Ok(s),
        }
    }

    /// Plays the orders like [`OrderedLive::simulate_orders`] while their payoffs can still sum to `stop_below` or
    /// more. `visit` returns the payoff of an order from its finished model; every entry of `orders` counts once,
    /// repeated orders included.
    ///
    /// `upper(ids, model, settled)` bounds the payoff sum of the orders `ids` (indices into `orders`) of a node:
    /// `Continue(c)` claims that their payoffs sum to at most `c`, and `Break(())` stops the play. The model has
    /// played the frames the node's orders share and holds the members of the positions they agree on in place;
    /// `settled` is [`LiveModel::settle`] of it. The play asks for a bound
    /// - on all orders, before the first frame;
    /// - on every child of a node that splits, after moving its members;
    /// - on the node being played, every `check_every` frames it plays (never with `check_every` 0).
    ///
    /// The bound on the payoff sum of all orders combines, along the path from the root to the node being played,
    /// each node's least bound with the exact payoffs of the orders done and the bounds of the children not started.
    /// It never grows when the bounds hold; the children of a node are played from the largest bound down. Once it is
    /// below `stop_below` the play returns [`OrdersOutcome::Stopped`]. A node whose payoffs sum to more than one of
    /// its bounds is an error.
    #[allow(clippy::too_many_arguments)]
    pub fn simulate_orders_bounded(
        &self,
        master: &Master,
        orders: &[Vec<usize>],
        random: LiveRandom,
        stop_below: i128,
        check_every: usize,
        mut upper: impl FnMut(&[usize], &LiveModel, Settled) -> Result<ControlFlow<(), i128>, Error>,
        mut visit: impl FnMut(usize, &LiveModel) -> Result<i128, Error>,
    ) -> Result<OrdersOutcome, Error> {
        let bounds = Bounds { stop_below, check_every, reduction: Reduction::Sum, pruning: None, upper: &mut upper };
        self.play_orders(master, orders, random, false, Some(bounds), &mut visit)
    }

    /// Record programs through the same prefix-sharing tree. `program_bytes` bounds retained exported
    /// programs; None means the complete group exceeded that budget. Native evaluation still completes.
    pub fn simulate_orders_recorded(
        &self,
        master: &Master,
        orders: &[Vec<usize>],
        random: LiveRandom,
        program_bytes: usize,
        mut visit: impl FnMut(usize, &LiveModel) -> Result<(), Error>,
    ) -> Result<(OrderSharing, Option<Vec<RecordedOrder>>), Error> {
        let mut collector = ProgramCollector::new(program_bytes, orders.len());
        let record = collector.rows.is_some();
        let mut visitor = |index: usize, model: &LiveModel| {
            visit(index, model)?;
            collector.visit(index, model)?;
            Ok(0)
        };
        let outcome = self.play_orders(master, orders, random, record, None, &mut visitor)?;
        let stats = match outcome {
            OrdersOutcome::Complete(stats) | OrdersOutcome::Stopped(stats) | OrdersOutcome::Interrupted(stats) => stats,
        };
        Ok((stats, collector.finish(outcome)))
    }

    /// Bounded prefix-sharing evaluation with optional complete program capture. A pruned/interrupted group
    /// never yields cached programs, even if some orders completed before the stop.
    #[allow(clippy::too_many_arguments)]
    pub fn simulate_orders_bounded_recorded(
        &self,
        master: &Master,
        orders: &[Vec<usize>],
        random: LiveRandom,
        program_bytes: usize,
        stop_below: i128,
        check_every: usize,
        upper: impl FnMut(&[usize], &LiveModel, Settled) -> Result<ControlFlow<(), i128>, Error>,
        visit: impl FnMut(usize, &LiveModel) -> Result<i128, Error>,
    ) -> Result<(OrdersOutcome, Option<Vec<RecordedOrder>>), Error> {
        let (outcome, programs) = self.simulate_orders_bounded_recorded_partial(
            master,
            orders,
            random,
            program_bytes,
            stop_below,
            check_every,
            upper,
            visit,
        )?;
        let complete = matches!(outcome, OrdersOutcome::Complete(_))
            && programs.as_ref().is_some_and(|programs| programs.len() == orders.len());
        Ok((outcome, complete.then_some(programs).flatten()))
    }

    /// Like the complete recorded variant, but retain independently completed order programs when the
    /// remaining tree is pruned or interrupted. No unfinished order ever has a program entry.
    #[allow(clippy::too_many_arguments)]
    pub fn simulate_orders_bounded_recorded_partial(
        &self,
        master: &Master,
        orders: &[Vec<usize>],
        random: LiveRandom,
        program_bytes: usize,
        stop_below: i128,
        check_every: usize,
        mut upper: impl FnMut(&[usize], &LiveModel, Settled) -> Result<ControlFlow<(), i128>, Error>,
        mut visit: impl FnMut(usize, &LiveModel) -> Result<i128, Error>,
    ) -> Result<(OrdersOutcome, Option<Vec<RecordedOrder>>), Error> {
        let mut collector = ProgramCollector::new(program_bytes, orders.len());
        let record = collector.rows.is_some();
        let mut visitor = |index: usize, model: &LiveModel| {
            let payoff = visit(index, model)?;
            collector.visit(index, model)?;
            Ok(payoff)
        };
        let bounds = Bounds { stop_below, check_every, reduction: Reduction::Sum, pruning: None, upper: &mut upper };
        let outcome = self.play_orders(master, orders, random, record, Some(bounds), &mut visitor)?;
        Ok((outcome, collector.finish_partial()))
    }

    /// Bounded prefix-sharing evaluation of the maximum terminal payoff. `upper` bounds the maximum payoff
    /// among its order indices, and `visit` returns each completed order's exact payoff. Node bounds combine
    /// by maximum. Independently completed order programs remain available after a stop or interruption.
    #[allow(clippy::too_many_arguments)]
    pub fn simulate_orders_maximum_bounded_recorded_partial(
        &self,
        master: &Master,
        orders: &[Vec<usize>],
        random: LiveRandom,
        program_bytes: usize,
        stop_below: i128,
        check_every: usize,
        mut upper: impl FnMut(&[usize], &LiveModel, Settled) -> Result<ControlFlow<(), i128>, Error>,
        mut visit: impl FnMut(usize, &LiveModel) -> Result<i128, Error>,
    ) -> Result<(OrdersOutcome, Option<Vec<RecordedOrder>>), Error> {
        let mut collector = ProgramCollector::new(program_bytes, orders.len());
        let record = collector.rows.is_some();
        let mut visitor = |index: usize, model: &LiveModel| {
            let payoff = visit(index, model)?;
            collector.visit(index, model)?;
            Ok(payoff)
        };
        let bounds =
            Bounds { stop_below, check_every, reduction: Reduction::Maximum, pruning: None, upper: &mut upper };
        let outcome = self.play_orders(master, orders, random, record, Some(bounds), &mut visitor)?;
        Ok((outcome, collector.finish_partial()))
    }

    /// Proves the maximum while omitting subtrees strictly below an attained payoff. Bounds apply to the
    /// maximum of the supplied order indices, just as in the full maximum evaluation method. `attained`
    /// must be the exact payoff of a previously completed order in this same immutable live; it participates
    /// in the final maximum even when its order is absent from `orders`. `stop_below` may reject the supplied
    /// orders only when that prior witness also falls below the threshold.
    ///
    /// A maximum proof can omit individual outcomes; only independently completed orders yield programs.
    /// Bound callbacks continue to poll cancellation before a subtree is omitted and at frame checkpoints.
    #[allow(clippy::too_many_arguments)]
    pub fn maximize_orders_bounded_recorded_partial(
        &self,
        master: &Master,
        orders: &[Vec<usize>],
        random: LiveRandom,
        program_bytes: usize,
        stop_below: i128,
        check_every: usize,
        attained: Option<i128>,
        mut upper: impl FnMut(&[usize], &LiveModel, Settled) -> Result<ControlFlow<(), i128>, Error>,
        mut visit: impl FnMut(usize, &LiveModel) -> Result<i128, Error>,
    ) -> Result<(MaximumOrdersOutcome, Option<Vec<RecordedOrder>>), Error> {
        let mut collector = ProgramCollector::new(program_bytes, orders.len());
        let record = collector.rows.is_some();
        let mut visitor = |index: usize, model: &LiveModel| {
            let payoff = visit(index, model)?;
            collector.visit(index, model)?;
            Ok(payoff)
        };
        let mut pruning = MaximumPruning { attained, omitted_orders: 0 };
        let stop_below = if attained.is_some_and(|payoff| payoff >= stop_below) { i128::MIN } else { stop_below };
        let bounds = Bounds {
            stop_below,
            check_every,
            reduction: Reduction::Maximum,
            pruning: Some(&mut pruning),
            upper: &mut upper,
        };
        let outcome = self.play_orders(master, orders, random, record, Some(bounds), &mut visitor)?;
        let outcome = match outcome {
            OrdersOutcome::Complete(mut sharing) => {
                sharing.bound = pruning.attained.or(sharing.bound);
                if pruning.omitted_orders == 0 {
                    MaximumOrdersOutcome::AllOrders(sharing)
                } else {
                    MaximumOrdersOutcome::MaximumProven { sharing, omitted_orders: pruning.omitted_orders }
                }
            }
            other => other.into(),
        };
        Ok((outcome, collector.finish_partial()))
    }

    fn play_orders(
        &self,
        master: &Master,
        orders: &[Vec<usize>],
        random: LiveRandom,
        record: bool,
        bounds: Option<Bounds<'_>>,
        visit: &mut dyn FnMut(usize, &LiveModel) -> Result<i128, Error>,
    ) -> Result<OrdersOutcome, Error> {
        let has_bounds = bounds.is_some();
        let Some(first) = orders.first() else {
            let stats = OrderSharing { bound: has_bounds.then_some(0), ..OrderSharing::default() };
            return Ok(OrdersOutcome::Complete(stats));
        };
        for o in orders {
            self.check_order(o)?;
        }
        let mut model = self.model(master, first)?;
        model.set_record_trace(!SKIP_TRACE.with(std::cell::Cell::get));
        model.set_random(random);
        if record {
            model.begin_score_program_recording()?;
        }
        let mut distinct: Vec<&Vec<usize>> = orders.iter().collect();
        distinct.sort();
        distinct.dedup();
        let frames = self.play.frames.len();
        let mut future = vec![i32::MAX; frames + 1];
        for (p, frame) in self.play.frames.iter().enumerate().rev() {
            let judged = frame.judged.iter().filter_map(|j| model.notes.get(&j.note_id));
            future[p] = judged.fold(future[p + 1], |t, n| t.min(n.time_ms));
        }
        let stats = OrderSharing { separate_frames: distinct.len() as u64 * frames as u64, ..OrderSharing::default() };
        let mut driver =
            Driver { live: self, orders, future, bounds, visit, left: orders.len(), levels: Vec::new(), stats };
        let mut root = Node { model, assign: first.clone(), fixed: 0, orders: (0..orders.len()).collect() };
        let cap = match driver.bound_of(&root.orders, &mut root.model)? {
            ControlFlow::Break(()) => return Ok(OrdersOutcome::Interrupted(driver.stats)),
            ControlFlow::Continue(cap) => cap,
        };
        Ok(match driver.run_bounded(root, cap)? {
            ControlFlow::Continue(total) => {
                if has_bounds {
                    driver.stats.bound = Some(total);
                }
                OrdersOutcome::Complete(driver.stats)
            }
            ControlFlow::Break(Halt::Stopped) => OrdersOutcome::Stopped(driver.stats),
            ControlFlow::Break(Halt::Interrupted) => OrdersOutcome::Interrupted(driver.stats),
            ControlFlow::Break(Halt::Dominated) => unreachable!("dominated nodes return an omitted subtree"),
        })
    }

    /// The positions whose chart skill events fire in frame `frame` of a model that has played the frames before it.
    fn announced_positions(&self, model: &LiveModel, frame: usize) -> u32 {
        let t = self.play.frames[frame].time_ms;
        self.events
            .iter()
            .zip(&model.fired)
            .filter(|&(&(_, at), &fired)| !fired && at <= t)
            .fold(0, |m, (&(position, _), _)| m | position_bit(position))
    }
}

struct ProgramCollector {
    rows: Option<Vec<RecordedOrder>>,
    programs: std::collections::HashSet<usize>,
    used: usize,
    budget: usize,
    expected: usize,
    collecting: bool,
}

impl ProgramCollector {
    fn new(budget: usize, orders: usize) -> Self {
        let used = orders.saturating_mul(std::mem::size_of::<RecordedOrder>());
        Self {
            rows: (used < budget).then(|| Vec::with_capacity(orders)),
            programs: Default::default(),
            used,
            budget,
            expected: orders,
            collecting: true,
        }
    }

    fn visit(&mut self, index: usize, model: &LiveModel) -> Result<(), Error> {
        if !self.collecting {
            return Ok(());
        }
        let Some(rows) = &mut self.rows else {
            return Ok(());
        };
        let Some(program) = model.recorded_score_program()? else {
            self.collecting = false;
            return Ok(());
        };
        let address = std::sync::Arc::as_ptr(&program) as usize;
        let bytes = if self.programs.insert(address) {
            program.allocated_bytes() + 2 * std::mem::size_of::<usize>()
        } else {
            0
        };
        self.used = self.used.saturating_add(bytes);
        if self.used > self.budget {
            self.collecting = false;
            self.programs.clear();
            return Ok(());
        }
        rows.push(RecordedOrder { index, program, final_life: model.current_life(), random_draws: model.draws() });
        Ok(())
    }

    fn finish(self, outcome: OrdersOutcome) -> Option<Vec<RecordedOrder>> {
        if matches!(outcome, OrdersOutcome::Complete(_))
            && self.rows.as_ref().is_some_and(|rows| rows.len() == self.expected)
        {
            self.rows
        } else {
            None
        }
    }

    fn finish_partial(self) -> Option<Vec<RecordedOrder>> {
        self.rows.filter(|rows| !rows.is_empty())
    }
}

impl Driver<'_, '_, '_> {
    fn reduction(&self) -> Reduction {
        self.bounds.as_ref().map_or(Reduction::Sum, |bounds| bounds.reduction)
    }

    fn dominated(&self, cap: i128) -> bool {
        self.bounds
            .as_ref()
            .and_then(|bounds| bounds.pruning.as_ref())
            .and_then(|pruning| pruning.attained)
            .is_some_and(|attained| cap < attained)
    }

    fn omit(&mut self, orders: usize) {
        self.left -= orders;
        self.bounds.as_mut().and_then(|bounds| bounds.pruning.as_mut()).expect("maximum pruning").omitted_orders +=
            orders;
    }

    /// The caller's bound on the aggregate payoff of the orders `ids`, which `model` plays.
    fn bound_of(&mut self, ids: &[usize], model: &mut LiveModel) -> Result<ControlFlow<(), i128>, Error> {
        let Some(bounds) = &mut self.bounds else { return Ok(ControlFlow::Continue(i128::MAX)) };
        let played = model.frames_played();
        let settled = model.settle(self.future[played]);
        self.stats.bounds += 1;
        (bounds.upper)(ids, &*model, settled)
    }

    /// The bound on the aggregate payoff of all orders.
    fn total_bound(&self) -> i128 {
        let reduction = self.reduction();
        self.levels.iter().rev().fold(reduction.identity(), |below, l| {
            if l.split {
                let rest = l.rest.iter().fold(reduction.identity(), |s, &c| reduction.bound(s, c));
                l.cap.min(reduction.bound(reduction.bound(l.done, rest), below))
            } else {
                l.cap
            }
        })
    }

    /// Stops once the aggregate bound is below the threshold and some order remains.
    fn check(&mut self) -> Option<Halt> {
        let stop_below = self.bounds.as_ref()?.stop_below;
        let bound = self.total_bound();
        self.stats.bound = Some(bound);
        (bound < stop_below && self.left > 0).then_some(Halt::Stopped)
    }

    fn visit_order(&mut self, i: usize, model: &LiveModel) -> Result<i128, Error> {
        self.left -= 1;
        let payoff = (self.visit)(i, model)?;
        if let Some(pruning) = self.bounds.as_mut().and_then(|bounds| bounds.pruning.as_mut()) {
            pruning.attained = Some(pruning.attained.map_or(payoff, |attained| attained.max(payoff)));
        }
        Ok(payoff)
    }

    /// Takes a new bound on the node being played, which `model` plays.
    fn refine(&mut self, ids: &[usize], model: &mut LiveModel) -> Result<Option<Halt>, Error> {
        match self.bound_of(ids, model)? {
            ControlFlow::Break(()) => Ok(Some(Halt::Interrupted)),
            ControlFlow::Continue(c) => {
                let level = self.levels.last_mut().expect("level of the node");
                level.cap = level.cap.min(c);
                let cap = level.cap;
                Ok(self.check().or_else(|| self.dominated(cap).then_some(Halt::Dominated)))
            }
        }
    }

    /// Plays a node whose aggregate payoff is at most `cap`; returns its exact aggregate.
    fn run_bounded(&mut self, mut node: Node, cap: i128) -> Result<ControlFlow<Halt, i128>, Error> {
        let count = node.orders.len();
        if self.dominated(cap) {
            // The bound may have been computed before a sibling finished. Poll the callback again before
            // using it to omit work, preserving cancellation even when every remaining subtree is dominated.
            if let ControlFlow::Break(()) = self.bound_of(&node.orders, &mut node.model)? {
                return Ok(ControlFlow::Break(Halt::Interrupted));
            }
            self.omit(count);
            return Ok(ControlFlow::Continue(i128::MIN));
        }
        self.levels.push(Level { cap, split: false, done: self.reduction().identity(), rest: Vec::new() });
        let flow = match self.check() {
            Some(halt) => ControlFlow::Break(halt),
            None => self.run_node(node)?,
        };
        let level = self.levels.pop().expect("level of the node");
        match flow {
            ControlFlow::Break(Halt::Dominated) => {
                self.omit(count);
                Ok(ControlFlow::Continue(i128::MIN))
            }
            ControlFlow::Continue(sum) if sum > level.cap => {
                Err(Error::Input(format!("orders whose aggregate payoff is {sum} were bounded by {}", level.cap)))
            }
            flow => Ok(flow),
        }
    }

    fn run_node(&mut self, node: Node) -> Result<ControlFlow<Halt, i128>, Error> {
        let Node { mut model, mut assign, fixed, orders: ids } = node;
        let (live, orders) = (self.live, self.orders);
        let reduction = self.reduction();
        let end = live.play.frames.len();
        let start = model.frames_played();
        let every = self.bounds.as_ref().map_or(0, |b| b.check_every);
        let only = &orders[ids[0]];
        if ids.iter().all(|&i| orders[i] == *only) {
            model.move_to(&mut assign, only)?;
            let mut at = start;
            while at < end {
                let next = if every == 0 { end } else { end.min(at + every) };
                model.play_frames(&live.play, &live.delta_times, next)?;
                self.stats.frames += (next - at) as u64;
                at = next;
                if at < end
                    && let Some(halt) = self.refine(&ids, &mut model)?
                {
                    return Ok(ControlFlow::Break(halt));
                }
            }
            let mut sum = reduction.identity();
            for &i in &ids {
                sum = reduction.combine(sum, self.visit_order(i, &model)?);
            }
            return Ok(ControlFlow::Continue(sum));
        }
        let open = position_mask(assign.len()) & !fixed;
        // Play ahead on a copy until a member of an open position acts. A chart skill event of an open position is
        // known before its frame, so the copy itself is then the state before that frame; any other action is seen
        // only after its frame, and the frames since the node's start are played again on the original.
        let mut probe = model.clone();
        self.stats.clones += 1;
        let next_open_ms = live
            .events
            .iter()
            .zip(&probe.fired)
            .filter(|&(&(position, _), &fired)| !fired && position_bit(position) & open != 0)
            .map(|(&(_, at), _)| at)
            .min();
        let mut acted = None;
        let stop_frame = match next_open_ms {
            Some(at) => (start..end).find(|&i| live.play.frames[i].time_ms >= at).unwrap_or(end),
            None => end,
        };
        let mut i = start;
        while i < end {
            if next_open_ms.is_some_and(|at| at <= live.play.frames[i].time_ms) {
                acted = Some((i, true));
                break;
            }
            let limit = if every == 0 { end } else { end.min(i + every - (i - start) % every) };
            match probe.advance_probe(&live.play, &live.delta_times, limit, open, stop_frame)? {
                super::frames::ProbeAdvance::Touched(frame) => {
                    self.stats.frames += (frame + 1 - i) as u64;
                    acted = Some((frame, false));
                    break;
                }
                super::frames::ProbeAdvance::StoppedBefore(frame) => {
                    self.stats.frames += (frame - i) as u64;
                    acted = Some((frame, true));
                    break;
                }
                super::frames::ProbeAdvance::Reached(next) => {
                    self.stats.frames += (next - i) as u64;
                    i = next;
                    if i < end
                        && every != 0
                        && (i - start).is_multiple_of(every)
                        && let Some(halt) = self.refine(&ids, &mut probe)?
                    {
                        return Ok(ControlFlow::Break(halt));
                    }
                }
            }
        }
        let Some((frame, announced)) = acted else {
            // Nobody in an open position ever acted: the orders differ only in where idle members stand.
            let mut sum = reduction.identity();
            for &i in &ids {
                probe.move_to(&mut assign, &orders[i])?;
                sum = reduction.combine(sum, self.visit_order(i, &probe)?);
            }
            return Ok(ControlFlow::Continue(sum));
        };
        let (skills, events) = if announced {
            model = probe;
            (0, live.announced_positions(&model, frame) & open)
        } else {
            model.play_frames(&live.play, &live.delta_times, frame)?;
            self.stats.frames += (frame - start) as u64;
            self.stats.replayed += (frame - start) as u64;
            (probe.touched_skills & open, probe.touched_events & open)
        };
        self.stats.branches += 1;
        // Each child fixes one more (position, member) pair.
        let mut groups: Vec<(usize, usize, Vec<usize>)> = Vec::new();
        let mut add = |position: usize, member: usize, i: usize| match groups
            .iter_mut()
            .find(|c| c.0 == position && c.1 == member)
        {
            Some(c) => c.2.push(i),
            None => groups.push((position, member, vec![i])),
        };
        if skills != 0 {
            let member = assign[skills.trailing_zeros() as usize];
            for &i in &ids {
                let position = orders[i].iter().position(|&s| s == member).expect("checked order");
                add(position, member, i);
            }
        } else {
            let position = events.trailing_zeros() as usize;
            for &i in &ids {
                add(position, orders[i][position], i);
            }
        }
        let last = groups.len() - 1;
        let mut shared = Some(model);
        let mut children = Vec::with_capacity(groups.len());
        for (c, (position, member, child_ids)) in groups.into_iter().enumerate() {
            let mut child = if c == last {
                shared.take().expect("shared model")
            } else {
                self.stats.clones += 1;
                shared.as_ref().expect("shared model").clone()
            };
            let mut child_assign = assign.clone();
            let from = child_assign.iter().position(|&s| s == member).expect("member in arrangement");
            let mut map: Vec<usize> = (0..child_assign.len()).collect();
            map.swap(from, position);
            child.move_members(&map)?;
            child_assign.swap(from, position);
            let cap = match self.bound_of(&child_ids, &mut child)? {
                ControlFlow::Break(()) => return Ok(ControlFlow::Break(Halt::Interrupted)),
                ControlFlow::Continue(cap) => cap,
            };
            let fixed = fixed | position_bit(position as i32);
            children.push((cap, Node { model: child, assign: child_assign, fixed, orders: child_ids }));
        }
        // The largest bounds first: their exact payoffs replace the most of the bound early.
        children.sort_by_key(|c| Reverse(c.0));
        let level = self.levels.last_mut().expect("level of the node");
        level.split = true;
        level.rest = children.iter().rev().map(|c| c.0).collect();
        if let Some(halt) = self.check() {
            return Ok(ControlFlow::Break(halt));
        }
        let mut sum = reduction.identity();
        for (cap, child) in children {
            self.levels.last_mut().expect("level of the node").rest.pop();
            match self.run_bounded(child, cap)? {
                ControlFlow::Break(halt) => return Ok(ControlFlow::Break(halt)),
                ControlFlow::Continue(payoffs) => {
                    sum = reduction.combine(sum, payoffs);
                    let level = self.levels.last_mut().expect("level of the node");
                    level.done = reduction.combine(level.done, payoffs);
                    if let Some(halt) = self.check() {
                        return Ok(ControlFlow::Break(halt));
                    }
                }
            }
        }
        Ok(ControlFlow::Continue(sum))
    }
}

/// The mask of positions `0..n`.
fn position_mask(n: usize) -> u32 {
    (0..n).fold(0, |m, k| m | position_bit(k as i32))
}

impl LiveModel {
    /// Rearranges the members from `assign` (position -> member) to `order`, updating `assign`.
    pub(crate) fn move_to(&mut self, assign: &mut [usize], order: &[usize]) -> Result<(), Error> {
        if assign.len() <= 32 {
            let mut map = [0usize; 32];
            for (k, member) in assign.iter().enumerate() {
                map[k] = order
                    .iter()
                    .position(|s| s == member)
                    .ok_or_else(|| Error::Input("orders of different members".into()))?;
            }
            self.move_members(&map[..assign.len()])?;
        } else {
            let mut map = Vec::with_capacity(assign.len());
            for member in assign.iter() {
                map.push(
                    order
                        .iter()
                        .position(|s| s == member)
                        .ok_or_else(|| Error::Input("orders of different members".into()))?,
                );
            }
            self.move_members(&map)?;
        }
        assign.copy_from_slice(order);
        Ok(())
    }

    /// Moves the member at performance position `k` to position `map[k]`. A member that has acted (see
    /// [`OrderedLive`]) keeps its position.
    pub(crate) fn move_members(&mut self, map: &[usize]) -> Result<(), Error> {
        let valid = if map.len() <= 32 {
            let mut seen = [false; 32];
            map.iter().all(|&k| k < map.len() && !std::mem::replace(&mut seen[k], true))
        } else {
            let mut sorted = map.to_vec();
            sorted.sort_unstable();
            !sorted.iter().enumerate().any(|(i, &k)| i != k)
        };
        if !valid {
            return Err(Error::Input(format!("{map:?} is not a permutation")));
        }
        let moved = map.iter().enumerate().filter(|&(k, &to)| k != to).fold(0, |m, (k, _)| m | position_bit(k as i32));
        if moved & (self.touched_events | self.touched_skills) != 0 {
            return Err(Error::Input("a member that has acted keeps its position".into()));
        }
        #[cfg(feature = "search-diagnostics")]
        if self.rush_probes.is_some() {
            return Err(Error::Input("members cannot move while rush probes record".into()));
        }
        let to = |k: usize| map.get(k).copied().ok_or_else(|| Error::Input(format!("no position for member {k}")));
        for s in &mut self.live {
            let (k, t) = (s.member, to(s.member)?);
            if t != k {
                s.member = t;
                s.key = s.key.wrapping_add(t as i64 - k as i64);
                for e in &mut s.effects {
                    for c in [e.condition.as_mut(), e.release.as_mut()].into_iter().flatten() {
                        c.move_positions(map);
                    }
                }
            }
        }
        for p in &mut self.live_pools {
            let (k, t) = (p.member, to(p.member)?);
            p.member = t;
            p.key = p.key.wrapping_add(t as i64 - k as i64);
        }
        self.live_pools.sort_by_key(|p| p.key);
        for c in &mut self.cond {
            let (k, t) = (c.member, to(c.member)?);
            if t != k {
                c.updater.move_position(map, k);
                c.member = t;
            }
        }
        self.cond.sort_by_key(CondSkill::list_key);
        self.cond_asleep_valid = false;
        self.cond_quiet_valid = false;
        self.live_quiet_valid = false;
        self.quiet_steady_valid = false;
        Ok(())
    }
}
