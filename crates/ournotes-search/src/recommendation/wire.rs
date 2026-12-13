//! The wire format of a recommendation request (`ournotes-deck.recommendation-request/2`).

use super::*;
use serde::de::{self, Deserializer};

/// Deserialize an `i64` from either a JSON integer or a positive base-10 integer string.
fn id_from_int_or_str<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum IdWire {
        Int(i64),
        Str(String),
    }
    match IdWire::deserialize(d)? {
        IdWire::Int(v) => Ok(v),
        IdWire::Str(s) => s.trim().parse::<i64>().map_err(|_| de::Error::custom(format!("invalid integer id {s:?}"))),
    }
}

fn opt_id_from_int_or_str<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OptIdWire {
        Int(i64),
        Str(String),
    }
    match Option::<OptIdWire>::deserialize(d)? {
        None => Ok(None),
        Some(OptIdWire::Int(v)) => Ok(Some(v)),
        Some(OptIdWire::Str(s)) => {
            if s.trim().is_empty() {
                Ok(None)
            } else {
                s.trim().parse::<i64>().map(Some).map_err(|_| de::Error::custom(format!("invalid integer id {s:?}")))
            }
        }
    }
}

fn vec_id_from_int_or_str<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<i64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum IdWire {
        Int(i64),
        Str(String),
    }
    let items = Vec::<IdWire>::deserialize(d)?;
    items
        .into_iter()
        .map(|item| match item {
            IdWire::Int(v) => Ok(v),
            IdWire::Str(s) => {
                s.trim().parse::<i64>().map_err(|_| de::Error::custom(format!("invalid integer id {s:?}")))
            }
        })
        .collect()
}

fn vec_binding_wire<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<(i64, Option<i64>)>, D::Error> {
    #[derive(Deserialize)]
    struct BindingPair(
        #[serde(deserialize_with = "id_from_int_or_str")] i64,
        #[serde(deserialize_with = "opt_id_from_int_or_str")] Option<i64>,
    );
    let pairs = Vec::<BindingPair>::deserialize(d)?;
    Ok(pairs.into_iter().map(|BindingPair(m, s)| (m, s)).collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RequestWire {
    pub(super) format: String,
    pub(super) goal: GoalWire,
    #[serde(default)]
    pub(super) aggregation: Option<String>,
    #[serde(default)]
    pub(super) metric: Option<MetricWire>,
    #[serde(default)]
    pub(super) event_ids: Option<Vec<i64>>,
    #[serde(default)]
    pub(super) manual_event: bool,
    #[serde(default)]
    pub(super) event_effects: Option<Vec<ManualEventEffectWire>>,
    #[serde(default)]
    pub(super) event_context: Option<EventContextWire>,
    #[serde(default)]
    pub(super) room: Option<RoomWire>,
    #[serde(default)]
    pub(super) constraints: Option<ConstraintsWire>,
    #[serde(default)]
    pub(super) k: Option<i64>,
    #[serde(default)]
    pub(super) limits: Option<LimitsWire>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ManualEventEffectWire {
    pub(super) resource_type: i64,
    pub(super) character_id: i64,
    pub(super) band_id: i64,
    pub(super) card_type: i64,
    pub(super) tag_id: i64,
    pub(super) member_card_id: i64,
    pub(super) support_card_id: i64,
    pub(super) bonus_type: i64,
    pub(super) per_rank: [i64; 5],
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SongRulesWire {
    #[serde(default)]
    pub(super) music_type: i64,
    #[serde(default)]
    pub(super) missions: [i64; 3],
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ArenaRuleWire {
    pub(super) band_id: i64,
    pub(super) music_type: i64,
    pub(super) missions: [i64; 3],
    #[serde(default)]
    pub(super) mode: Option<String>,
    #[serde(default)]
    pub(super) objective: Option<String>,
    #[serde(default)]
    pub(super) max_base_loss: Option<f64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SongEntryWire {
    pub(super) music_id: i64,
    pub(super) difficulty: String,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct JustWindowPolicyWire {
    pub(super) minimum_ms: f64,
    #[serde(default)]
    pub(super) min_coverage: f64,
    #[serde(default)]
    pub(super) min_duration_ms: f64,
    #[serde(default)]
    pub(super) min_continuous_ms: f64,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct GoalWire {
    pub(super) kind: String,
    #[serde(default)]
    pub(super) music_id: Option<i64>,
    #[serde(default)]
    pub(super) music_ids: Option<Vec<i64>>,
    #[serde(default)]
    pub(super) mission_live_stage_id: Option<i64>,
    #[serde(default)]
    pub(super) arena_league_regulation_id: Option<i64>,
    #[serde(default)]
    pub(super) arena: Option<ArenaRuleWire>,
    #[serde(default)]
    pub(super) songs: Option<Vec<SongEntryWire>>,
    #[serde(default)]
    pub(super) challenge_music_id: Option<i64>,
    #[serde(default)]
    pub(super) challenge_music_ids: Option<Vec<i64>>,
    #[serde(default)]
    pub(super) try_music_id: Option<i64>,
    #[serde(default)]
    pub(super) try_music_ids: Option<Vec<i64>>,
    #[serde(default)]
    pub(super) multi_song: Option<String>,
    #[serde(default)]
    pub(super) song_rules: Option<SongRulesWire>,
    #[serde(default)]
    pub(super) difficulty: Option<String>,
    #[serde(default)]
    pub(super) rank: Option<i64>,
    #[serde(default)]
    pub(super) ranks: Option<[i64; 3]>,
    #[serde(default)]
    pub(super) min_combo_bonus: Option<i64>,
    #[serde(default)]
    pub(super) min_just_window_ms: Option<f64>,
    #[serde(default)]
    pub(super) just_window: Option<JustWindowPolicyWire>,
    #[serde(default)]
    pub(super) luck_samples: Option<u32>,
    #[serde(default)]
    pub(super) accuracy: Option<AccuracyWire>,
    /// Explicit complete play, pattern play, or extended accuracy+options object.
    #[serde(default)]
    pub(super) play: Option<Value>,
    #[serde(default)]
    pub(super) event_parameter: Option<bool>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AccuracyWire {
    #[serde(default)]
    pub(super) great_fraction: Option<f64>,
    #[serde(default)]
    pub(super) good_fraction: Option<f64>,
    #[serde(default)]
    pub(super) bad_fraction: Option<f64>,
    #[serde(default)]
    pub(super) miss_fraction: Option<f64>,
    #[serde(default)]
    pub(super) just_fraction: Option<f64>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct MetricWire {
    pub(super) kind: String,
    #[serde(default)]
    pub(super) secondary_priority: Option<String>,
    #[serde(default)]
    pub(super) threshold: Option<i32>,
    #[serde(default)]
    pub(super) min_final_life: Option<i32>,
    #[serde(default)]
    pub(super) event_id: Option<i64>,
    #[serde(default)]
    pub(super) resource_type: Option<i64>,
    #[serde(default)]
    pub(super) resource_id: Option<i64>,
    #[serde(default)]
    pub(super) consumption: Option<i32>,
    /// The levels of a `combined` metric, each a list of weighted terms.
    #[serde(default)]
    pub(super) levels: Option<Vec<Vec<MetricTermWire>>>,
}

/// One term of a `combined` metric: a metric kind with its fields and a weight. The request's
/// `metric.consumption` covers every event term.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct MetricTermWire {
    pub(super) kind: String,
    #[serde(default)]
    pub(super) weight: Option<i64>,
    #[serde(default)]
    pub(super) threshold: Option<i32>,
    #[serde(default)]
    pub(super) min_final_life: Option<i32>,
    #[serde(default)]
    pub(super) event_id: Option<i64>,
    #[serde(default)]
    pub(super) resource_type: Option<i64>,
    #[serde(default)]
    pub(super) resource_id: Option<i64>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct EventContextWire {
    /// Project one result's event rewards. Synthetic counters are never account balances or inventory.
    #[serde(default)]
    pub(super) reward_projection: bool,
    #[serde(default)]
    pub(super) result_clock: Option<ResultClockWire>,
    #[serde(default)]
    pub(super) local_events: Vec<LocalEvent>,
    #[serde(default)]
    pub(super) event_windows: Option<Vec<EventWindow>>,
    #[serde(default)]
    pub(super) multiplayer_ranks: Option<Vec<MultiplayerRankInput>>,
    #[serde(default)]
    pub(super) multiplayer_result_panel: Option<MultiplayerResultPanelInput>,
    #[serde(default)]
    pub(super) skip_score_rank: Option<i64>,
    #[serde(default)]
    pub(super) extra_event_point: i32,
    #[serde(default)]
    pub(super) gekisou_ranking: Option<i32>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ResultClockWire {
    #[serde(rename = "kind", alias = "execution")]
    pub(super) execution: String,
    #[serde(default, rename = "liveStartJstTicks", alias = "savedStartJstTicks")]
    pub(super) saved_start_jst_ticks: Option<i64>,
    #[serde(deserialize_with = "id_from_int_or_str")]
    pub(super) server_now_jst_ticks: i64,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RoomWire {
    #[serde(default)]
    pub(super) mode: Option<String>,
    pub(super) players: u8,
    #[serde(default)]
    pub(super) others_average_score: Option<i32>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub(super) struct ConstraintsWire {
    #[serde(deserialize_with = "opt_id_from_int_or_str")]
    pub(super) leader: Option<i64>,
    #[serde(deserialize_with = "vec_id_from_int_or_str")]
    pub(super) include_members: Vec<i64>,
    #[serde(deserialize_with = "vec_id_from_int_or_str")]
    pub(super) include_snaps: Vec<i64>,
    #[serde(deserialize_with = "vec_id_from_int_or_str")]
    pub(super) exclude_members: Vec<i64>,
    #[serde(deserialize_with = "vec_id_from_int_or_str")]
    pub(super) exclude_snaps: Vec<i64>,
    pub(super) no_snaps: bool,
    #[serde(deserialize_with = "vec_binding_wire")]
    pub(super) bindings: Vec<(i64, Option<i64>)>,
    pub(super) min_mission_members: [usize; 3],
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct LimitsWire {
    #[serde(default)]
    pub(super) time_limit_ms: Option<u64>,
}
