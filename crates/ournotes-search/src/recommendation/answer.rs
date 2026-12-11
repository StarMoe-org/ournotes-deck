//! The answer format (`ournotes-deck.account-recommendation/1`).

use super::*;
use crate::parking::TeamParking;

/// How far a recommendation got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    /// `result` holds the recommendation (progress reports too).
    Ok,
    /// The account lacks facts the goal reads (`missing`); nothing else is wrong.
    Incomplete,
    /// The account or the request is invalid (`errors`, possibly with `missing`).
    Invalid,
    /// The inputs are valid but the computation is unsupported or failed (`errors`).
    Failed,
}

/// Identifies one song and difficulty in cross-song or shared-mean results.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongRef {
    pub music_id: i64,
    pub difficulty: String,
}

/// Coverage summary for cross-song searches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageReport {
    pub covered: usize,
    pub total: usize,
    pub proven: usize,
}

/// Finite-root LUCK sampling metadata when sampling is used instead of exact DP.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RewardSamplingReport {
    pub kind: &'static str,
    pub root_seeds: Vec<u32>,
}

/// One resumable seed team stored in `Answer.continuation`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationTeam {
    pub members: [i64; 5],
    pub snaps: [Option<i64>; 5],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub song: Option<SongRef>,
}

/// Resumable candidate frontier carried between runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Continuation {
    pub teams: Vec<ContinuationTeam>,
}

/// Per-song breakdown inside a shared multi-song mean formation.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamSongScore {
    pub song: SongRef,
    pub power: i32,
    pub mean: f64,
    pub min: f64,
    pub median: f64,
    pub max: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section_metrics: Option<[f64; 3]>,
}

/// Aggregate multi-song breakdown for `multiSong: "mean"` or `arena.mode: "shared"`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamAggregate {
    pub kind: &'static str,
    pub songs: Vec<TeamSongScore>,
}

/// Per-range JUST window coverage metrics for a Gekisou formation.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JustWindowRangeStats {
    pub notes: usize,
    pub covered_notes: f64,
    pub minimum_covered_notes: usize,
    pub coverage: f64,
    pub minimum_coverage: f64,
    pub duration_ms: f64,
    pub covered_ms: f64,
    pub minimum_covered_ms: f64,
    pub longest_ms: f64,
    pub minimum_longest_ms: f64,
    pub peak_ms: i64,
    pub minimum_peak_ms: i64,
}

/// Skill-covered JUST window summary over JUST ranges.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JustWindowCoverage {
    pub target_ms: f64,
    pub plays: usize,
    pub ranges: Vec<JustWindowRangeStats>,
}

/// Gekisou steady and skill-covered JUST window summary for a team.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamJustWindow {
    pub before_ms: i64,
    pub after_ms: i64,
    pub meets_target: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<JustWindowCoverage>,
}

/// Arena range-victory / section-priority performance breakdown.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionPerformance {
    pub versus: bool,
    pub sampled: bool,
    pub ranges: [f64; 3],
    pub base_mean: f64,
    pub reference_base_mean: f64,
    pub bonus_mean: f64,
    pub total_mean: f64,
    pub max_base_loss: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_win: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_metrics: Option<[f64; 3]>,
}

/// One cumulative-skill timing step inside a skill window.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingStep {
    pub step: usize,
    pub time_ms: i32,
    pub notes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_indices: Option<Vec<usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_times_ms: Option<Vec<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_times_ms: Option<Vec<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_kinds: Option<Vec<&'static str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_times_ms: Option<Vec<i32>>,
    pub gain: i64,
}

/// One live-skill window with actionable cumulative timing adjustments.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingWindow {
    pub event: usize,
    pub member: i64,
    pub start_ms: i32,
    pub end_ms: i32,
    pub unit: i64,
    pub notes: Vec<i32>,
    pub steps: Vec<TimingStep>,
}

/// Note-delivery timing bounds and optimal schedule for the best performance order.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderTiming {
    pub order: [i64; 5],
    pub score: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_base_score: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_origin_ms: Option<f64>,
    pub best: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worst: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optimal: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guide_available: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_is_optimal: Option<bool>,
    pub advance_ms: i32,
    pub windows: Vec<TimingWindow>,
}

/// One boundary action in a Gekisou timing guide.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GekisoGuideAction {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<usize>,
    pub time_ms: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_indices: Option<Vec<usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_times_ms: Option<Vec<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_times_ms: Option<Vec<i32>>,
    pub included: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gain: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub combo_gain: Option<i64>,
}

/// Gekisou boundary-note timing guide for the best performance order.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GekisoGuide {
    pub order: [i64; 5],
    pub frame_rate: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub best: Option<i64>,
    pub actions: Vec<GekisoGuideAction>,
}

/// The answer to one recommendation, final or a progress report.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub format: &'static str,
    /// The lowercase hex SHA-256 of the deck data text, which an account's `datasetId` must name.
    pub dataset_id: Option<String>,
    /// False for progress reports.
    #[serde(rename = "final")]
    pub is_final: bool,
    pub status: Status,
    pub missing: Vec<Issue>,
    pub errors: Vec<Issue>,
    pub result: Option<AnswerResult>,
    /// Resumable candidate teams to warm-start a follow-up run (`seedJson`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continuation: Option<Continuation>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnswerResult {
    /// The goal as computed, with its defaults and the chart's score id.
    pub goal: Value,
    /// The metric as computed (null for the power goal).
    pub metric: Option<Value>,
    /// How the values of the performance orders combine into a team's value.
    pub aggregation: Aggregation,
    /// The value model of Maximum aggregation; absent under Expected aggregation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum_model: Option<MaximumModel>,
    /// `search` in progress reports, `done` in the final answer.
    pub phase: &'static str,
    /// Why the search stopped (`"complete"`, `"timeLimit"`, `"candidateLimit"`, `"sampled"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_reason: Option<&'static str>,
    /// Cross-song coverage counters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CoverageReport>,
    /// Finite-root LUCK sampling metadata when sampling is active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reward_sampling: Option<RewardSamplingReport>,
    pub elapsed_ms: f64,
    pub optimality: OptimalityReport,
    /// Best first.
    pub teams: Vec<Team>,
    /// The account's scope.
    pub account: Value,
    /// Diagnostics of the search, with `memory`.
    pub telemetry: Value,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimalityReport {
    /// Whether the teams are proven to be the best `k`.
    pub proven: bool,
    /// The best team's value (rounded down; a probability for probability metrics).
    pub lower_bound: Option<Value>,
    /// A value no team can exceed (rounded up; a probability for probability metrics), when known.
    pub upper_bound: Option<Value>,
    pub best_gap: Option<f64>,
    pub kth_gap: Option<f64>,
    /// Share of the search tree decided, for a progress bar.
    pub fraction: Option<f64>,
}

/// A member card and its Snap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct Pair {
    pub member: i64,
    pub snap: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Team {
    pub rank: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub song: Option<SongRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aggregate: Option<TeamAggregate>,
    pub leader: Pair,
    /// The other four, in ascending member card id order; where they sit does not change the value.
    pub others: [Pair; 4],
    pub power: i32,
    /// Null for the power goal.
    pub value: Option<TeamValue>,
    /// Active event bonus percentage (e.g. `250.0` for +250%).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bonus_percent: Option<f64>,
    /// A played live's order results; null for skip, power and progress reports.
    pub orders: Option<Orders>,
    /// Maximum aggregation of a played live: the first performance order, in lexicographic order, whose value is the
    /// team's value. Null otherwise; `orders.best` serves Expected aggregation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub best_order: Option<BestOrder>,
    /// The canonical layout: the leader in slot 2, the others in slots 0, 1, 3, 4.
    pub layout: Layout,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rank_certified: Option<bool>,
    /// Exact expectations for a Challenge-point priority objective.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_rewards: Option<TeamEventRewards>,
    /// A combined metric: the team's value on each level, in the order of `metric.levels`. `value.payoff` is that
    /// of the first level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub levels: Option<Vec<TeamLevel>>,
    /// Exact event PT parking plays for active eventPoints goals.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parking: Option<TeamParking>,
    /// Gekisou steady/covered JUST window metrics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub just_window: Option<TeamJustWindow>,
    /// Arena section-priority / range-victory performance metrics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section_performance: Option<SectionPerformance>,
    /// Cumulative-skill optimal timing ceiling and schedule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timing: Option<OrderTiming>,
    /// Gekisou boundary-note timing guide.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gekiso_guide: Option<GekisoGuide>,
}

/// A team's value on one level of a combined metric.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamLevel {
    /// The exact expectation of the level's weighted sum.
    pub value: PayoffValue,
    /// The exact expectation of each term's payoff, unweighted, in the order of the level's terms. Null for a
    /// term that reads terminal life.
    pub terms: Vec<Option<PayoffValue>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamEventRewards {
    pub challenge_points: PayoffValue,
    pub event_points: PayoffValue,
    pub event_items: PayoffValue,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamValue {
    /// The expected score, rounded down; under Maximum aggregation the score of the best order.
    pub score: i64,
    pub exact: Option<Fraction>,
    /// Bounds of the expected score when it is only known within them.
    pub interval: Option<Interval>,
    /// The expected (Maximum aggregation: the greatest order) metric value when the metric is not the score.
    pub payoff: Option<PayoffValue>,
}

pub type Interval = FractionInterval;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PayoffValue {
    pub score: f64,
    pub exact: Option<Fraction>,
    pub interval: Option<Interval>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Orders {
    pub count: usize,
    pub min: OrderPoint,
    /// The 60th smallest score (lower median), a real order.
    pub median: OrderPoint,
    pub max: OrderPoint,
    /// The order with the highest metric value (then score).
    pub best: BestOrder,
    /// The score of each order, by lexicographic order index over the layout's slots.
    pub values: Vec<i64>,
    /// The metric value of each order when the metric is not the score.
    pub payoff_values: Option<Vec<i64>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct OrderPoint {
    pub score: i64,
    /// Member card ids in performance order.
    pub order: [i64; 5],
}

#[derive(Clone, Debug, Serialize)]
pub struct BestOrder {
    pub score: i64,
    pub payoff: Option<i64>,
    pub order: [i64; 5],
}

#[derive(Clone, Debug, Serialize)]
pub struct Layout {
    pub members: [i64; 5],
    pub snaps: [Option<i64>; 5],
}

/// Progress reports of [`crate::engine::recommend_account`]: each is a complete answer (`final: false`).
pub struct AnswerProgress<'a> {
    pub interval: Duration,
    pub report: &'a mut dyn FnMut(&Answer),
}
