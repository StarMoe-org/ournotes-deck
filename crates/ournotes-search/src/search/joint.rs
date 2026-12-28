//! Joint member/Snap relaxation of the uniform member-order target (`super::uniform`).
//!
//! The cheap envelope bounds the score of a team in one performance order by `P * min(A0 + sum of the slots' position
//! gains, G) * (1 + eps)`. Its expectation over the 120 orders is at most the same expression with every gain
//! replaced by its mean over the five positions (linearity of the gain sum, Jensen for the concave `min`), so every
//! node bound reads position-mean gains, and a cap read at [`super::uniform::MEAN_ORDERS`] bounds the sum over the
//! orders. The per-note fine and raw caps keep their per-order structure: a complete team gets one of each per
//! order, and their sum bounds its value.
use super::expectation::PhysicalDeck;
use super::{
    Objective, Pool, SearchRequest,
    budget::SearchBudget,
    snaps::{CarrierKeys, JointFineBounds, JointScratch, SnapLive},
    tables::Tables,
};
use crate::{
    domain::CandidateDomain,
    types::{Metric, SimulationInput},
};
use ournotes_sim::Error;
use ournotes_sim::scenario::EventPayoffInput;
use std::collections::{HashMap, HashSet};

mod bonus;
mod carrier_split;
mod classes;
mod compile;
mod composition;
mod correlated;
mod cutoff;
mod lambda;
mod law_clusters;
#[cfg(test)]
mod network_point_tests;
mod order_steps;
mod orders;
mod point_bound;
mod point_route;
mod points;
mod prefix_character;
mod prefix_resource;
#[cfg(test)]
mod ranked_item_tests;
mod relax;
mod relax_tables;
mod resource;
mod split_tables;
mod tail;
pub(crate) use crate::search::caps::term_cap;
pub(crate) use bonus::BonusScratch;
use compile::row_spread;
use law_clusters::LawPart;
pub(crate) use law_clusters::{LawClusters, LawTables, MAX_CLUSTERS, NO_KIND, pack};
pub(crate) use order_steps::OrderSteps;
pub(crate) use orders::TeamCaps;
use point_bound::{PointBound, ScoreTarget};
use relax::order_gain_bound;
use tail::TailTables;
pub(crate) use tail::{PAIR_BLOCK, TailState};

pub(crate) use super::slots::SLOTS;

/// A bound module: an upper bound of the payoff numerator, over the performance-order masses `orders`, of every
/// completion of a partial team. `p` holds the members of `SLOTS[..depth]` (the leader first) and, with
/// `snaps_placed`, the Snaps of those slots (joint traversal); otherwise their Snaps are still free (composition
/// traversal). A complete team (`depth == 5`) is bounded over its Snap pairings. None when the module does not apply
/// to the node. Both traversals prune a node whose module bound is below the K-th payoff, or equal to it with a smaller
/// power bound; the modules of a compiled `JointBounds` are listed by [`JointBounds::modules`].
pub(crate) trait NodeBound {
    /// The module's key in the telemetry (`joint.modules`, `composition.modules`).
    fn name(&self) -> &'static str;
    fn node_upper(
        &self,
        pool: &Pool,
        p: &PhysicalDeck,
        depth: usize,
        snaps_placed: bool,
        orders: &[([usize; 5], u128)],
    ) -> Option<i128>;
}

/// Per physical slot choice masks (index = domain Snap index plus one, 0 = None) for a domain partition. A forced
/// slot must take a choice from its mask and the prefix relaxation charges it with those choices only. An excluded
/// mask only filters enumeration; the relaxation keeps every choice there.
#[derive(Clone, Debug, Default)]
pub(crate) struct SlotRules {
    pub(crate) forced: [Option<Vec<bool>>; 5],
    pub(crate) excluded: [Option<Vec<bool>>; 5],
}

pub(crate) struct JointBounds {
    a: Vec<i64>,
    w: Vec<Vec<i64>>,
    lead: Vec<Vec<i64>>,
    profile: Vec<usize>,
    /// Position-mean gains (every position of a row holds the row's mean): the gains of every node bound.
    gains: Vec<Vec<[f64; 5]>>,
    /// The per-position gains of the envelope, for the per-order caps of complete teams and the order-step bound.
    order_gains: Vec<Vec<[f64; 5]>>,
    /// Per member and choice, at least how far its largest per-position gain lies above its position-mean gain: with
    /// them a node's position-mean gain sum bounds the gain sum of every order too (see `PointBound::mean_payoff`).
    spread: Vec<Vec<f64>>,
    /// `spread_top[k]`: at least the sum of the largest member spreads of any `k` distinct domain members.
    spread_top: [f64; 6],
    /// Per position, the largest per-position gain of any domain member and choice.
    column: [f64; 5],
    a0: f64,
    global: f64,
    eps: f64,
    points: Option<PointBound>,
    /// The least final life of a score and life target: an order whose final life cap is below it pays nothing.
    min_final_life: Option<i64>,
    fine: Option<std::sync::Arc<JointFineBounds>>,
    correlation_scales: [f64; 3],
    tails: Option<std::sync::Arc<TailTables>>,
    composition: Option<composition::CompositionTables>,
    /// Bound modules both traversals consult after the built-in bounds (see `NodeBound`).
    modules: Vec<Box<dyn NodeBound>>,
    gekisou: bool,
    class_search: bool,
    class_resource_caps: bool,
    prefix_resource: Option<std::sync::Arc<prefix_resource::PrefixResourceTables>>,
    prefix_character: Option<std::sync::Arc<prefix_character::PrefixCharacterTables>>,
    /// Optional per-slot choice rules of a domain partition; see `SlotRules`.
    rules: Option<SlotRules>,
    /// Table form of the free-slot relaxation (identical values); None keeps the member/Snap scan.
    relax_tables: Option<std::sync::Arc<relax_tables::RelaxTables>>,
    /// Table form of each forced slot's term for the current rules.
    forced_tables: [Option<std::sync::Arc<relax_tables::ForcedTable>>; 5],
    /// Cached forced-slot tables keyed by the choice mask (cleared whenever `compile_tables` runs).
    forced_cache: ournotes_sim::num::FxHashMap<Vec<bool>, std::sync::Arc<relax_tables::ForcedTable>>,
    /// With a point bound: the candidates as the passes of the order-step bound read them.
    step_pairs: Option<std::sync::Arc<order_steps::StepPairs>>,
    /// (pool member, choice index: 0=None, j+1=domain.snaps[j]). Ordering only.
    pub(crate) choices: Vec<(usize, usize)>,
    /// With a Gekisou combo range: the cheap bounds of decks with few combo carriers (see `CarrierLevels`).
    carrier_levels: Option<CarrierLevels>,
    /// With carrier keys: the node bounds split by the carriers of the slots to fill (see `carrier_split`).
    carrier_split: Option<carrier_split::CarrierSplit>,
    /// The lottery laws the bounds weigh (see [`JointBounds::compile_with_laws`]).
    laws: Vec<std::sync::Arc<ournotes_sim::live::full::LuckDpCertifiedResult>>,
    /// The domain's bounds under clusters of those laws, whose traversals take the place of one under these (see
    /// `LawClusters`).
    law_clusters: Option<Box<LawClusters>>,
    /// With bounds of one such cluster: the cluster, whose traversal visits the teams of its multisets of kinds.
    part: Option<LawPart>,
    /// With the node bounds of each order's payoff (see [`JointBounds::order_maximum`]): the position potentials whose
    /// sum the base coefficients hold.
    order_potentials: Option<[f64; 5]>,
    /// The sum of those potentials, rounded up (0 otherwise), which per-order quantities leave out.
    order_offset: f64,
    /// After [`JointBounds::cap_scores`]: the root key ([`JointBounds::root_key`]) of each pair of `choices` in the
    /// leader slot before the cap (None where it did not compute), which orders the root loop (see `warm::RootOrder`).
    root_keys: Option<Vec<Option<(i128, i64)>>>,
    /// Pool Snap index -> domain Snap index (`u32::MAX` if absent).
    snap_index: Vec<u32>,
    /// Per member, `(w[m][j], j)` sorted by weight descending, then `j` ascending.
    w_sorted: Vec<Vec<(i64, u32)>>,
}

/// The cheap bounds of decks with at most `n < 5` Gekisou combo carriers (a slot whose member and Snap bring combo
/// bonus windows). Such a deck's Gekisou combo factor is at most the one the `n` largest members' bonuses build, so
/// every level is the whole cheap bound family recompiled from a linear envelope at most the pool-wide one. A node
/// with `c` carriers placed and `r` slots to fill covers decks with at most `c + r` carriers.
struct CarrierLevels {
    /// `carrier[m][choice]` (choice: domain Snap index plus one, 0 = None).
    carrier: Vec<Vec<bool>>,
    /// `at[n]` for `n < 5`; None reads the next level, finally the pool-wide bounds.
    at: Vec<Option<Box<JointBounds>>>,
    /// The envelopes keyed by the carriers a prefix placed (see `CarrierKeys`).
    keys: Option<std::rc::Rc<CarrierKeys>>,
}

/// What a node's placed Gekisou combo carriers tell its completions (see `CarrierKeys`): their envelope's `A0` and
/// the gains of the placed slots by slot, position-mean (`placed`, for node bounds) and by position (`order_placed`,
/// for the per-order caps of a complete team). The slots to fill keep the gains of the bounds that read it.
pub(crate) struct Keyed {
    a0: f64,
    placed: [[f64; 5]; 5],
    order_placed: [[f64; 5]; 5],
}

fn unavailable(message: &str) -> Error {
    Error::Domain(message.into())
}

fn add_up(a: f64, b: f64) -> f64 {
    (a + b).next_up()
}

/// A gain row with every position replaced by the row's largest excess over the position potentials `v`, at least 0
/// (see [`JointBounds::order_maximum`]).
fn excess_row(g: &[f64; 5], v: &[f64; 5]) -> [f64; 5] {
    [(0..5).map(|p| (g[p] - v[p]).next_up()).fold(0.0, f64::max); 5]
}

impl JointBounds {
    #[inline]
    pub(super) fn snap_pos(&self, domain: &CandidateDomain, snap: usize) -> usize {
        if let Some(&idx) = self.snap_index.get(snap)
            && idx != u32::MAX
        {
            return idx as usize;
        }
        domain.snaps().iter().position(|&v| v == snap).expect("compiled Snap")
    }

    #[cfg(feature = "search-diagnostics")]
    pub(crate) fn describe(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        deck: &PhysicalDeck,
        positions: &[usize; 5],
    ) -> serde_json::Value {
        let (upper, power) = self.upper(pool, domain, deck, 5, positions);
        let gains: Vec<_> = (0..5)
            .map(|slot| {
                let choice =
                    deck.snaps[slot].map_or(0, |snap| domain.snaps().iter().position(|&s| s == snap).unwrap() + 1);
                self.gains[deck.members[slot]][choice][positions[slot]]
            })
            .collect();
        serde_json::json!({"payoffUpper":upper.to_string(),"powerUpper":power,"baseCoefficient":self.a0,
            "marginDiagnostic":self.fine.as_ref().map(|fine| fine.margin_diagnostic(power, deck.members,
                deck.snaps.map(|s| s.map_or(0, |snap| domain.snaps().iter().position(|&v| v == snap).expect("compiled Snap") + 1)), positions, None)),
            "finePayoffUpper":self.fine_upper(domain,deck,power,positions,&mut JointScratch::default()).map(|v|v.to_string()),"globalCoefficient":self.global,"relativeMargin":self.eps,"pairGains":gains,"positions":positions})
    }

    /// The bound every joint node checks first: the cheap bound of the carrier level of the completions of the first
    /// `depth` search slots of `p`, keyed by the performers placed.
    pub(crate) fn node_bound(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        orders: &[([usize; 5], u128)],
    ) -> Result<(i128, i64), Error> {
        self.node_bound_reading(pool, domain, p, depth, orders, true)
    }

    /// [`JointBounds::node_bound`], the other terms of a combined metric at their bonus bounds of the node
    /// (`per_term`) or at their largest bonuses of a team.
    fn node_bound_reading(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        orders: &[([usize; 5], u128)],
        per_term: bool,
    ) -> Result<(i128, i64), Error> {
        let choices = Self::prefix_choices(domain, p, depth);
        let placed = self.carriers_placed(p, depth, &choices);
        let keyed = self.keyed(p, depth, &choices, 5 - depth, 5 - depth);
        self.carrier_level((placed + 5 - depth).min(5)).expected_upper_reading(
            pool,
            domain,
            p,
            depth,
            orders,
            keyed.as_ref(),
            per_term,
        )
    }

    /// The key the root loop orders the leader pair `choices[index]` by, the depth-1 prefix `p` holding it: the one
    /// [`JointBounds::cap_scores`] kept, or else the node bound with the other terms of a combined metric at their
    /// largest bonuses of a team. When the rewards of the best teams agree, their expected scores rank them, and the
    /// bonus bounds of the other terms would rank first the leaders with the largest bonuses rather than those whose
    /// teams reach the higher scores. None for the node bound itself.
    pub(crate) fn root_key(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        index: usize,
        orders: &[([usize; 5], u128)],
    ) -> Result<Option<(i128, i64)>, Error> {
        if let Some(key) = self.root_keys.as_ref().and_then(|keys| keys.get(index).copied().flatten()) {
            return Ok(Some(key));
        }
        if !self.points.as_ref().is_some_and(|pt| !pt.others.is_empty()) {
            return Ok(None);
        }
        self.node_bound_reading(pool, domain, p, 1, orders, false).map(Some)
    }

    /// The bound the warm start ranks prefixes and teams by: [`JointBounds::expected_upper`] with the other terms of a
    /// combined metric at their largest bonuses of a team, as the root loop orders its leaders
    /// ([`JointBounds::root_key`]).
    pub(crate) fn warm_upper(
        &self,
        pool: &Pool,
        domain: &CandidateDomain,
        p: &PhysicalDeck,
        depth: usize,
        orders: &[([usize; 5], u128)],
    ) -> Result<(i128, i64), Error> {
        self.expected_upper_reading(pool, domain, p, depth, orders, None, false)
    }

    /// The cheap bounds of every deck with at most `n` Gekisou combo carriers (the pool-wide ones from 5 on).
    pub(crate) fn carrier_level(&self, n: usize) -> &JointBounds {
        match &self.carrier_levels {
            Some(levels) => levels.at.iter().skip(n).flatten().next().map_or(self, |b| b),
            None => self,
        }
    }

    /// The lottery laws the bounds weigh; empty when every note takes its largest luck factor.
    pub(crate) fn laws(&self) -> &[std::sync::Arc<ournotes_sim::live::full::LuckDpCertifiedResult>] {
        &self.laws
    }

    /// Whether the node bounds bound the payoff of each performance order (see [`JointBounds::order_maximum`]).
    pub(crate) fn is_order_maximum(&self) -> bool {
        self.order_potentials.is_some()
    }

    /// `x` less the potential sum the base coefficients hold (see [`JointBounds::order_maximum`]): a node bound's base
    /// coefficient as the per-order caps read it, or a per-order gain sum in the units of the node bounds.
    fn less_offset(&self, x: f64) -> f64 {
        if self.order_offset == 0.0 { x } else { (x - self.order_offset).next_up() }
    }

    /// The bounds of the domain under clusters of the laws these weigh, when they are split.
    pub(crate) fn law_clusters(&self) -> Option<&LawClusters> {
        self.law_clusters.as_deref()
    }

    /// Splits the bounds by `clusters` of the laws they weigh, compiled for the same domain.
    pub(crate) fn set_law_clusters(&mut self, clusters: LawClusters) {
        self.law_clusters = Some(Box::new(clusters));
    }

    /// Whether the bounds cover a team whose performance orders have the lottery laws `own`: they weigh no law, or
    /// each of `own` is among their laws.
    pub(crate) fn cover_laws(&self, own: &[std::sync::Arc<ournotes_sim::live::full::LuckDpCertifiedResult>]) -> bool {
        crate::search::snaps::LuckLaws::new(&self.laws).is_none_or(|laws| laws.cover(own))
    }

    /// Whether a member and choice of the domain is a Gekisou combo carrier (false without carrier levels).
    pub(crate) fn is_carrier(&self, member: usize, choice: usize) -> bool {
        self.carrier_levels.as_ref().is_some_and(|l| l.carrier[member][choice])
    }

    /// The choice of each of the first `depth` search slots of a prefix, by slot (0 = None, `j + 1` = Snap `j`).
    pub(crate) fn prefix_choices(domain: &CandidateDomain, p: &PhysicalDeck, depth: usize) -> [usize; 5] {
        let mut choices = [0; 5];
        for &slot in &SLOTS[..depth] {
            choices[slot] =
                p.snaps[slot].map_or(0, |s| domain.snaps().iter().position(|&v| v == s).expect("compiled Snap") + 1);
        }
        choices
    }

    /// The Gekisou combo carriers among the first `depth` search slots of a prefix (0 without carrier levels).
    pub(crate) fn carriers_placed(&self, p: &PhysicalDeck, depth: usize, choices: &[usize; 5]) -> usize {
        SLOTS[..depth].iter().filter(|&&slot| self.is_carrier(p.members[slot], choices[slot])).count()
    }

    /// The keyed envelope of the completions of a prefix with at most `r` more carriers among its `free` slots to
    /// fill (see `CarrierKeys`).
    pub(crate) fn keyed(
        &self,
        p: &PhysicalDeck,
        depth: usize,
        choices: &[usize; 5],
        r: usize,
        free: usize,
    ) -> Option<Keyed> {
        let keys = self.carrier_levels.as_ref()?.keys.as_ref()?;
        let mut ids = [0u16; 5];
        let mut n = 0;
        for &slot in &SLOTS[..depth] {
            if let Some(id) = keys.list(p.members[slot], choices[slot]) {
                ids[n] = id;
                n += 1;
            }
        }
        let env = keys.envelope(&ids[..n], r);
        let mut order_placed = [[0f64; 5]; 5];
        for &slot in &SLOTS[..depth] {
            order_placed[slot] = keys.gains(&env, p.members[slot], choices[slot]);
        }
        let placed = order_placed.map(|g| match &self.order_potentials {
            Some(v) => excess_row(&g, v),
            None => super::uniform::mean_row(&g),
        });
        let a0 = keys.a0(&env, SLOTS[..depth].iter().map(|&slot| (p.members[slot], choices[slot])), free);
        let a0 = if self.order_offset == 0.0 { a0 } else { add_up(a0, self.order_offset) };
        Some(Keyed { a0, placed, order_placed })
    }

    /// The number of carrier levels compiled apart from the pool-wide bounds.
    pub(crate) fn carrier_level_count(&self) -> usize {
        self.carrier_levels.as_ref().map_or(0, |l| l.at.iter().flatten().count())
    }

    /// Snaps whose compiled per-entry reach supplies useful conversion partition boundaries.
    pub(crate) fn conversion_snaps(&self, domain: &CandidateDomain) -> Vec<usize> {
        self.fine.as_ref().map_or_else(Vec::new, |fine| fine.conversion_snaps(domain.members(), domain.snaps()))
    }

    /// Diagnostic: the largest mean-gain uplift a conversion Snap brings over the best non-conversion choice of
    /// the same member, as `(absolute, relative)`.
    pub(crate) fn conversion_gain_delta(&self, domain: &CandidateDomain, converting: &[usize]) -> (f64, f64) {
        let mut max_delta = 0.0f64;
        let mut max_ratio = 0.0f64;
        for &m in domain.members() {
            if self.gains[m].is_empty() {
                continue;
            }
            let mut conv_max = f64::NEG_INFINITY;
            let mut base_max = f64::NEG_INFINITY;
            let gain = |choice: usize| -> Option<f64> {
                let row = self.gains[m].get(choice)?;
                Some(row.iter().copied().fold(f64::MIN, f64::max))
            };
            if let Some(g) = gain(0) {
                base_max = base_max.max(g);
            }
            for (pos, &s) in domain.snaps().iter().enumerate() {
                if let Some(g) = gain(pos + 1) {
                    if converting.contains(&s) {
                        conv_max = conv_max.max(g);
                    } else {
                        base_max = base_max.max(g);
                    }
                }
            }
            if conv_max.is_finite() && base_max.is_finite() {
                let delta = (conv_max - base_max).max(0.0);
                max_delta = max_delta.max(delta);
                if base_max > 0.0 {
                    max_ratio = max_ratio.max(delta / base_max);
                }
            }
        }
        (max_delta, max_ratio)
    }

    /// Clones these bounds with cleared slot rules so a partition that matches the root domain can call
    /// [`Self::set_rules`] without mutating the root bounds or recompiling them.
    pub(crate) fn clone_for_rules(&self) -> Option<Self> {
        if !self.modules.is_empty()
            || self.composition.is_some()
            || self.carrier_levels.is_some()
            || self.carrier_split.is_some()
            || self.law_clusters.is_some()
            || self.part.is_some()
        {
            return None;
        }
        Some(Self {
            a: self.a.clone(),
            w: self.w.clone(),
            lead: self.lead.clone(),
            profile: self.profile.clone(),
            gains: self.gains.clone(),
            order_gains: self.order_gains.clone(),
            spread: self.spread.clone(),
            spread_top: self.spread_top,
            column: self.column,
            a0: self.a0,
            global: self.global,
            eps: self.eps,
            points: self.points.clone(),
            min_final_life: self.min_final_life,
            fine: self.fine.clone(),
            correlation_scales: self.correlation_scales,
            tails: self.tails.clone(),
            composition: None,
            modules: Vec::new(),
            gekisou: self.gekisou,
            class_search: self.class_search,
            class_resource_caps: self.class_resource_caps,
            prefix_resource: self.prefix_resource.clone(),
            prefix_character: self.prefix_character.clone(),
            rules: None,
            relax_tables: self.relax_tables.clone(),
            forced_tables: Default::default(),
            forced_cache: Default::default(),
            step_pairs: self.step_pairs.clone(),
            choices: self.choices.clone(),
            carrier_levels: None,
            carrier_split: None,
            laws: self.laws.clone(),
            law_clusters: None,
            part: None,
            order_potentials: self.order_potentials,
            order_offset: self.order_offset,
            root_keys: self.root_keys.clone(),
            snap_index: self.snap_index.clone(),
            w_sorted: self.w_sorted.clone(),
        })
    }

    /// Whether every row of `gains` is identical across all five performance positions (true for position-mean gains
    /// and for `order_maximum_with` excesses), so a forced slot's relaxation depends only on the mask, not the slot.
    pub(crate) fn has_uniform_gains(&self) -> bool {
        self.gains.iter().flatten().all(|row| row[1..].iter().all(|&g| g.to_bits() == row[0].to_bits()))
    }

    /// Restrict the choices of physical slots for the following traversal (`None` lifts the rules).
    pub(crate) fn set_rules(&mut self, pool: &Pool, domain: &CandidateDomain, rules: Option<SlotRules>) {
        if let Some(levels) = &mut self.carrier_levels {
            for b in levels.at.iter_mut().flatten() {
                b.set_rules(pool, domain, rules.clone());
            }
        }
        if let Some(clusters) = &mut self.law_clusters {
            for b in &mut clusters.bounds {
                b.set_rules(pool, domain, rules.clone());
            }
        }
        self.forced_tables = Default::default();
        if let (Some(r), Some(t)) = (&rules, self.relax_tables.as_deref()) {
            for slot in 0..5 {
                if let Some(mask) = &r.forced[slot] {
                    let table = if let Some(cached) = self.forced_cache.get(mask) {
                        std::sync::Arc::clone(cached)
                    } else {
                        let built =
                            std::sync::Arc::new(relax_tables::ForcedTable::compile(self, pool, domain, t, mask));
                        self.forced_cache.insert(mask.clone(), std::sync::Arc::clone(&built));
                        built
                    };
                    self.forced_tables[slot] = Some(table);
                }
            }
        }
        self.rules = rules;
    }

    /// Whether the rules allow `choice` (domain Snap index plus one, 0 = None) in physical `slot`.
    pub(crate) fn allows(&self, slot: usize, choice: usize) -> bool {
        self.rules.as_ref().is_none_or(|r| {
            r.forced[slot].as_ref().is_none_or(|m| m[choice]) && r.excluded[slot].as_ref().is_none_or(|m| !m[choice])
        })
    }

    pub(crate) fn is_pt(&self) -> bool {
        self.points.as_ref().is_some_and(|pt| pt.target.is_none())
    }

    /// A bounded terminal objective may close its remaining Snap assignments once a power-ranked proposal
    /// actually attains the whole composition's primary cap. The same proof covers PT and score targets.
    pub(crate) fn has_terminal_payoff_cap(&self) -> bool {
        self.points.is_some()
    }

    pub(crate) fn prefers_compositions(&self) -> bool {
        !self.gekisou || self.class_search
    }

    pub(crate) fn uses_class_search(&self) -> bool {
        self.class_search
    }

    #[cfg(feature = "search-diagnostics")]
    pub(crate) fn enable_class_search(
        &mut self,
        pool: &Pool,
        domain: &CandidateDomain,
        resource_caps: bool,
    ) -> Result<(), Error> {
        if !self.gekisou || self.points.is_some() || self.fine.is_none() {
            return Err(unavailable("class schedule requires a compiled Gekisou score objective"));
        }
        self.class_search = true;
        self.class_resource_caps = resource_caps;
        self.composition = composition::CompositionTables::compile(self, pool, domain);
        Ok(())
    }

    #[cfg(feature = "search-diagnostics")]
    pub(crate) fn has_class_bounds(&self) -> bool {
        self.gekisou && self.points.is_none() && self.fine.is_some()
    }

    /// The bound modules of these bounds (see `NodeBound`).
    pub(crate) fn modules(&self) -> &[Box<dyn NodeBound>] {
        &self.modules
    }

    pub(crate) fn has_fine(&self) -> bool {
        self.fine.is_some()
    }
}
