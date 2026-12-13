//! The music and event-parameter inputs selected by each player-deck live mode (client 1.3.1).
//!
//! `ArenaLiveMusicData` (from `MasterArenaLeagueRegulation`) overrides power music type, skill target music type
//! and Gekisou missions. `MasterChallengeMusic` and `MasterTryMusic` override power and skill target music type
//! and enable event parameter bonuses (`SoloLiveModeExtensions.AddsEventBonusToDeckPower`).

use crate::cards::{MemberView, SongView};
use crate::error::Error;
use crate::live::full::GekisouSetup;
use crate::master::{LiveMusicRow, Master, MissionLiveStageRow};

/// A live mode and its master music id(s). Challenge, Try and MissionStage ids belong to `MasterChallengeMusic`,
/// `MasterTryMusic` and `MasterMissionLiveStage`; Arena pairs a base `MasterLiveMusic` id with either a
/// `MasterArenaLeagueRegulation` id or an explicit Arena league rule (`ArenaCustom`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    Free(i64),
    Mission(i64),
    MissionStage(i64),
    Battle(i64),
    Arena { live_music_id: i64, regulation_id: i64 },
    ArenaCustom { live_music_id: i64, band_id: i64, music_type: i64, missions: [i64; 3] },
    Challenge(i64),
    Try(i64),
}

impl Scenario {
    /// Whether this venue natively plays Gekisou ranges.
    pub fn is_gekisou(self) -> bool {
        matches!(
            self,
            Self::Mission(_) | Self::MissionStage(_) | Self::Battle(_) | Self::Arena { .. } | Self::ArenaCustom { .. }
        )
    }

    /// Whether this venue natively scores multiplayer / network room ranks (`Battle` or `Arena`).
    pub fn is_multiplayer_venue(self) -> bool {
        matches!(self, Self::Battle(_) | Self::Arena { .. } | Self::ArenaCustom { .. })
    }

    /// Explicit Arena band restriction when declared on the scenario.
    pub fn arena_band_id(self) -> Option<i64> {
        match self {
            Self::ArenaCustom { band_id, .. } => Some(band_id),
            _ => None,
        }
    }
}

/// Optional per-run song rule overrides (`musicType` and Gekisou `missions`).
/// Zero values keep the song's native setting; `music_type == 99` selects All attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SongRulesOverride {
    #[serde(default)]
    pub music_type: i64,
    #[serde(default)]
    pub missions: [i64; 3],
}

/// Explicit reward room mode overriding the venue default (`Solo` on Battle/Arena, or `Battle` on Free).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EventRoomMode {
    Battle,
    Solo,
}

/// Resolved inputs to deck power and the live simulator. These do not decide server-awarded rewards.
#[derive(Clone, Debug)]
pub struct ResolvedScenario {
    /// The base song (owns the chart ids and score rank group).
    pub live_music_id: i64,
    /// The parameter view used by both slot bonuses and leader-skill conditions.
    pub power_music: SongView,
    pub calc_event_parameter: bool,
    /// Skill condition 4012 (`PlayTargetMusicType`) resolved music type.
    pub skill_target_music_type: i64,
    /// The three resolved mission slots, before selecting the chart's fever ranges.
    pub gekisou_missions: [i64; 3],
}

fn music(master: &Master, id: i64) -> Result<&LiveMusicRow, Error> {
    master.live_music(id).ok_or_else(|| Error::Master(format!("unknown live music {id}")))
}

impl Scenario {
    pub fn resolve(self, master: &Master) -> Result<ResolvedScenario, Error> {
        let (base, power_music, calc_event_parameter, mut missions) = match self {
            Self::Free(id) | Self::Mission(id) | Self::Battle(id) => {
                let base = music(master, id)?;
                let missions = [base.gekisou_mission_1, base.gekisou_mission_2, base.gekisou_mission_3];
                (base, SongView::from_row(base), false, missions)
            }
            Self::MissionStage(id) => {
                let stage = master
                    .mission_live_stage(id)
                    .ok_or_else(|| Error::Master(format!("unknown mission live stage {id}")))?;
                let base = music(master, stage.music_id)?;
                // App.Runtime/App/MissionLiveLiveMusicData.get_MusicType forwards to _originalLiveMusicData
                // (ignoring stage._liveMusicType) and keeps calc_event_parameter false.
                // Per App.Runtime/App.Utility/LiveMusicUtility.GetRegulatedMusic, MissionLive runs with
                // liveMode == SoloLive (0 != ArenaLive), so in-live LiveMusicScore Gekisou missions also keep
                // base MasterLiveMusic._gekisouMission1..3 (stage._gekisouMission1..3 only drives prepare UI).
                let missions = [base.gekisou_mission_1, base.gekisou_mission_2, base.gekisou_mission_3];
                (base, SongView::from_row(base), false, missions)
            }
            Self::Challenge(id) => {
                let row =
                    master.challenge_music(id).ok_or_else(|| Error::Master(format!("unknown challenge music {id}")))?;
                let base = music(master, row.live_music_id)?;
                // Per App.Runtime/App.Utility/LiveMusicUtility.GetRegulatedMusic, only ArenaLive (liveMode == 3)
                // feeds OverrideMusicData into in-live LiveMusicScore Gekisou missions; Solo/Challenge keeps base missions.
                let missions = [base.gekisou_mission_1, base.gekisou_mission_2, base.gekisou_mission_3];
                (base, SongView::from_challenge_row(master, row)?, true, missions)
            }
            Self::Try(id) => {
                let row = master.try_music(id).ok_or_else(|| Error::Master(format!("unknown try music {id}")))?;
                let base = music(master, row.live_music_id)?;
                let missions = [base.gekisou_mission_1, base.gekisou_mission_2, base.gekisou_mission_3];
                (base, SongView::from_try_row(master, row)?, true, missions)
            }
            Self::Arena { live_music_id, regulation_id } => {
                let base = music(master, live_music_id)?;
                let reg = master
                    .arena_league_regulation(regulation_id)
                    .ok_or_else(|| Error::Master(format!("unknown arena league regulation {regulation_id}")))?;
                let mut missions = [base.gekisou_mission_1, base.gekisou_mission_2, base.gekisou_mission_3];
                for (slot, over) in
                    missions.iter_mut().zip([reg.gekisou_mission_1, reg.gekisou_mission_2, reg.gekisou_mission_3])
                {
                    if over != 0 {
                        *slot = over;
                    }
                }
                (base, SongView::from_arena_regulation(base, reg), false, missions)
            }
            Self::ArenaCustom { live_music_id, band_id, music_type, missions: over_missions } => {
                if !(1..=5).contains(&band_id) {
                    return Err(Error::Input(format!("arena bandId {band_id} must be in 1..=5")));
                }
                if !matches!(music_type, 0..=5 | 99) {
                    return Err(Error::Input(format!("arena musicType {music_type} must be 0, 1..=5, or 99")));
                }
                if over_missions.iter().any(|&m| !(0..=3).contains(&m)) {
                    return Err(Error::Input("arena missions must each be in 0..=3".into()));
                }
                let base = music(master, live_music_id)?;
                if base.has_band_metadata() && !base.matches_band(band_id) {
                    return Err(Error::Input(format!(
                        "live music {live_music_id} does not belong to arena band {band_id}"
                    )));
                }
                let mut song = SongView::from_row(base);
                if music_type != 0 {
                    song.music_type = music_type;
                }
                let mut missions = [base.gekisou_mission_1, base.gekisou_mission_2, base.gekisou_mission_3];
                for (slot, over) in missions.iter_mut().zip(over_missions) {
                    if over != 0 {
                        *slot = over;
                    }
                }
                (base, song, false, missions)
            }
        };
        let skill_target_music_type = power_music.music_type;
        if !matches!(skill_target_music_type, 0..=5 | 99) {
            return Err(Error::Game(format!("ToSkillTargetType rejects music type {skill_target_music_type}")));
        }
        let _ = &mut missions;
        Ok(ResolvedScenario {
            live_music_id: base.id,
            power_music,
            calc_event_parameter,
            skill_target_music_type,
            gekisou_missions: missions,
        })
    }
}

impl ResolvedScenario {
    pub fn gekisou_setup(&self, fevers: &[(i32, i32)]) -> GekisouSetup {
        GekisouSetup { fevers: fevers.to_vec(), missions: self.gekisou_missions.to_vec() }
    }
}

/// Validates a 5-member deck against `MasterMissionLiveStage` formation restrictions:
/// every character in `stage.character_ids` must be present in the deck, and if `stage.card_types`
/// is non-empty, every member's `card_type` must belong to `stage.card_types`.
pub fn validate_mission_live_deck(stage: &MissionLiveStageRow, members: &[&MemberView; 5]) -> Result<(), Error> {
    for &required_character in &stage.character_ids {
        if !members.iter().any(|m| m.character_id == required_character) {
            return Err(Error::Input(format!(
                "mission live stage {} requires character {required_character}",
                stage.id
            )));
        }
    }
    if !stage.card_types.is_empty() {
        for member in members {
            if !stage.card_types.contains(&member.card_type) {
                return Err(Error::Input(format!(
                    "mission live stage {} forbids member {} card type {}",
                    stage.id, member.id, member.card_type
                )));
            }
        }
    }
    Ok(())
}

/// One resolution shared by power, chart evaluation, mission setup and search.
/// Construct a pool through `pool` so its precomputed bonuses use the same frozen event snapshot.
#[derive(Clone, Debug)]
pub struct ResolvedContext {
    pub scenario: Scenario,
    pub resolved: ResolvedScenario,
    pub score_id: Option<i64>,
    pub gekisou: GekisouSetup,
    pub power_event_ids: Vec<i64>,
    pub power_snapshot_jst_ticks: Option<i64>,
    pub result_clock: Option<crate::event::EventResultClock>,
    /// Declared network rank arrivals (client 1.3.1 MultiLive queries `(start_ms, end_ms)` at `Complete(7)`
    /// for every completing range without Solo's first-completion `break`, then applies rank bonuses on confirmation).
    pub rank_confirmations: Option<Vec<crate::replay::RankConfirmation>>,
}

impl ResolvedContext {
    pub fn resolve(
        master: &Master,
        scenario: Scenario,
        score_id: Option<i64>,
        fevers: &[(i32, i32)],
        power_event_ids: Vec<i64>,
    ) -> Result<Self, Error> {
        let resolved = scenario.resolve(master)?;
        let base = music(master, resolved.live_music_id)?;
        if let Some(id) = score_id {
            if id == 0 || ![base.easy_id, base.normal_id, base.hard_id, base.expert_id].contains(&id) {
                return Err(Error::Input(format!("chart {id} does not belong to resolved base song {}", base.id)));
            }
            master.live_music_score(id).ok_or_else(|| Error::Master(format!("missing chart row {id}")))?;
        }
        if fevers.iter().any(|&(start, end)| end < start) || fevers.windows(2).any(|w| w[1].0 < w[0].0) {
            return Err(Error::Input("fever ranges must have start <= end and be sorted by start".into()));
        }
        let mut seen = std::collections::HashSet::new();
        for id in &power_event_ids {
            if !seen.insert(*id) {
                return Err(Error::Input(format!("duplicate power snapshot event {id}")));
            }
            master.event(*id).ok_or_else(|| Error::Master(format!("unknown power snapshot event {id}")))?;
        }
        let gekisou = resolved.gekisou_setup(fevers);
        Ok(Self {
            scenario,
            resolved,
            score_id,
            gekisou,
            power_event_ids,
            power_snapshot_jst_ticks: None,
            result_clock: None,
            rank_confirmations: None,
        })
    }

    pub fn pool<'m>(&self, master: &'m Master, roster: &crate::cards::Roster) -> Result<crate::pool::Pool<'m>, Error> {
        let mut frozen = roster.clone();
        frozen.player.events = self.power_event_ids.clone();
        crate::pool::Pool::new(master, &frozen)
    }

    pub fn validate_pool(&self, pool: &crate::pool::Pool) -> Result<(), Error> {
        if pool.player.events != self.power_event_ids || pool.power_event_snapshot != self.power_event_ids {
            return Err(Error::Input(
                "power event snapshot differs from resolved scenario; rebuild the pool with context.pool".into(),
            ));
        }
        Ok(())
    }

    /// Applies explicit per-run `songRules` (`musicType` and, when Gekisou is active, range `missions`).
    pub fn apply_song_rules(&mut self, rules: SongRulesOverride, allow_missions: bool) -> Result<(), Error> {
        if !matches!(rules.music_type, 0..=5 | 99) {
            return Err(Error::Input(format!("songRules.musicType {} must be 0, 1..=5, or 99", rules.music_type)));
        }
        if rules.missions.iter().any(|&m| !(0..=3).contains(&m)) {
            return Err(Error::Input("songRules.missions must each be in 0..=3".into()));
        }
        if !allow_missions && rules.missions.iter().any(|&m| m != 0) {
            return Err(Error::Input("songRules.missions requires a Gekisou venue".into()));
        }
        if rules.music_type != 0 {
            self.resolved.power_music.music_type = rules.music_type;
            self.resolved.skill_target_music_type = rules.music_type;
        }
        if allow_missions {
            for (slot, over) in self.resolved.gekisou_missions.iter_mut().zip(rules.missions) {
                if over != 0 {
                    *slot = over;
                }
            }
            self.gekisou.missions = self.resolved.gekisou_missions.to_vec();
        }
        Ok(())
    }

    /// Whether reward rank resolution uses multiplayer room totals (`battle_score_rank`) or solo `score_rank`.
    pub fn uses_multiplayer_score_rank(&self, input: &EventPayoffInput) -> bool {
        match input.room_mode {
            Some(EventRoomMode::Battle) => true,
            Some(EventRoomMode::Solo) => false,
            None => self.scenario.is_multiplayer_venue(),
        }
    }
}

/// JSON boundary takes normalized DateTime ticks, never implicitly parsed date strings.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContextInput {
    pub power_snapshot: PowerSnapshotInput,
    pub result_clock: Option<ResultClockInput>,
    pub event_payoff: Option<EventPayoffInput>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PowerSnapshotInput {
    pub event_ids: Vec<i64>,
    pub captured_jst_ticks: Option<i64>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(tag = "execution", rename_all = "camelCase", deny_unknown_fields)]
pub enum ResultClockInput {
    Played {
        #[serde(rename = "savedStartJstTicks")]
        saved_start_jst_ticks: Option<i64>,
        #[serde(rename = "serverNowJstTicks")]
        server_now_jst_ticks: i64,
    },
    Skip {
        #[serde(rename = "serverNowJstTicks")]
        server_now_jst_ticks: i64,
    },
}

impl ResultClockInput {
    pub fn resolve(&self) -> Result<crate::event::EventResultClock, Error> {
        use crate::event::EventResultClock;
        Ok(match *self {
            Self::Played { saved_start_jst_ticks, server_now_jst_ticks } => {
                if let Some(t) = saved_start_jst_ticks {
                    check_ticks(t)?;
                }
                check_ticks(server_now_jst_ticks)?;
                EventResultClock::Played { live_start_jst_ticks: saved_start_jst_ticks, server_now_jst_ticks }
            }
            Self::Skip { server_now_jst_ticks } => {
                check_ticks(server_now_jst_ticks)?;
                EventResultClock::Skip { server_now_jst_ticks }
            }
        })
    }
}

fn check_ticks(ticks: i64) -> Result<(), Error> {
    if !(0..=3_155_378_975_999_999_999).contains(&ticks) {
        return Err(Error::Input("normalized DateTime ticks must be in [0,3155378975999999999]; date strings require an explicit InvariantCulture compatibility adapter".into()));
    }
    Ok(())
}

impl ContextInput {
    pub fn resolve(
        &self,
        master: &Master,
        scenario: Scenario,
        score_id: Option<i64>,
        fevers: &[(i32, i32)],
    ) -> Result<ResolvedContext, Error> {
        if let Some(t) = self.power_snapshot.captured_jst_ticks {
            check_ticks(t)?;
        }
        let mut context =
            ResolvedContext::resolve(master, scenario, score_id, fevers, self.power_snapshot.event_ids.clone())?;
        context.power_snapshot_jst_ticks = self.power_snapshot.captured_jst_ticks;
        context.result_clock = self.result_clock.as_ref().map(ResultClockInput::resolve).transpose()?;
        Ok(context)
    }
}

/// Per-result event inputs for counter increments and exact-grade reward projections.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventPayoffInput {
    pub consumed_count: i32,
    #[serde(default)]
    pub local_events: Vec<crate::event::LocalEvent>,
    pub event_windows: Option<Vec<crate::event::EventWindow>>,
    pub event_window_adapter: Option<String>,
    /// External total-score ranks keyed by terminal local score, not guessed solo ranks.
    pub multiplayer_ranks: Option<Vec<MultiplayerRankInput>>,
    /// Explicit result-panel adapter. It models the result panel, not network save semantics.
    pub multiplayer_result_panel: Option<MultiplayerResultPanelInput>,
    /// Declared room model, evaluated separately for each terminal local score.
    pub multiplayer_score_policy: Option<MultiplayerScorePolicy>,
    /// 1.3.1 server-supplied Skip score rank (`LiveSkipRewardApplier.ResolveSkipScoreRank`).
    /// `None` or `Some(0)` falls back to `MasterParameter["live_skip_result_score_rank"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_score_rank: Option<i64>,
    /// Flat post-bonus event PT (`tryPoint + rankingPoint`) added on played boost routes.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub extra_event_point: i32,
    /// Explicit final Gekisou placement for ranking event PT, independent of per-range score ranks.
    /// Native nonpositive or missing rankings pay zero. None keeps the supplied flat extra unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gekisou_ranking: Option<i32>,
    /// Optional explicit room mode overriding the venue default (`Solo` on Battle/Arena, or `Battle` on Free).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_mode: Option<EventRoomMode>,
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum MultiplayerScorePolicy {
    SameScore { players: i64 },
    FixedOthersAverage { players: i64, score: i32 },
}

impl MultiplayerScorePolicy {
    pub fn players(&self) -> i64 {
        match *self {
            Self::SameScore { players } | Self::FixedOthersAverage { players, .. } => players,
        }
    }
    pub fn validate(&self) -> Result<(), Error> {
        if !(1..=5).contains(&self.players()) || matches!(self, Self::FixedOthersAverage { score, .. } if *score < 0) {
            return Err(Error::Input("room requires 1..5 players and a nonnegative other-player score".into()));
        }
        Ok(())
    }
    pub fn total_and_count(&self, local_score: i32) -> Result<(i32, i64), Error> {
        self.validate()?;
        let peer = match *self {
            Self::SameScore { .. } => local_score,
            Self::FixedOthersAverage { score, .. } => score,
        };
        let mut total = local_score;
        for _ in 1..self.players() {
            total = total
                .checked_add(peer)
                .ok_or_else(|| Error::Game("declared room checked Int32 score sum overflow".into()))?;
        }
        Ok((total, self.players()))
    }
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MultiplayerRankInput {
    pub local_final_score: i32,
    pub resolved_total_score_rank: i64,
}

/// Other players are explicit; local disconnection is independent of their flags.
/// Scores of disconnected participants remain in the checked Int32 total.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MultiplayerResultPanelInput {
    /// Position of the local player in the original result list. Other players retain their list order.
    pub local_player_index: usize,
    pub local_disconnected: bool,
    pub other_players: Vec<PeerResultInput>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PeerResultInput {
    pub final_score: i32,
    pub disconnected: bool,
}

impl MultiplayerResultPanelInput {
    pub fn total_and_count(&self, local_score: i32) -> Result<(i32, i64), Error> {
        if self.other_players.len() > 4 {
            return Err(Error::Input("multiplayer result panel allows at most four other players".into()));
        }
        if self.local_player_index > self.other_players.len() {
            return Err(Error::Input("localPlayerIndex is outside the original multiplayer result list".into()));
        }
        let mut total = 0i32;
        let mut count = i64::from(!self.local_disconnected);
        for position in 0..=self.other_players.len() {
            let score = if position == self.local_player_index {
                local_score
            } else {
                let p = &self.other_players[position - usize::from(position > self.local_player_index)];
                count += i64::from(!p.disconnected);
                p.final_score
            };
            total = total
                .checked_add(score)
                .ok_or_else(|| Error::Game("multiplayer result-panel checked Int32 score sum overflow".into()))?;
        }
        Ok((total, count))
    }
}

impl ResolvedContext {
    /// Select held events at the RESULT clock, never the power capture clock.
    pub fn event_request(
        &self,
        master: &Master,
        input: &EventPayoffInput,
        target_event_id: i64,
    ) -> Result<crate::event::EventPointRequest, Error> {
        use crate::event::{EventResultClock, EventResultRoute};
        master.event(target_event_id).ok_or_else(|| Error::Input(format!("unknown target event {target_event_id}")))?;
        if let Scenario::Challenge(id) = self.scenario {
            let selected = master
                .challenge_music(id)
                .ok_or_else(|| Error::Master(format!("unknown challenge music {id}")))?
                .event_id;
            if selected != target_event_id {
                return Err(Error::Input(format!(
                    "challenge music {id} belongs to event {selected}, not target event {target_event_id}"
                )));
            }
        }
        if let Scenario::Try(id) = self.scenario {
            let selected =
                master.try_music(id).ok_or_else(|| Error::Master(format!("unknown try music {id}")))?.event_id;
            if selected != target_event_id {
                return Err(Error::Input(format!(
                    "try music {id} belongs to event {selected}, not target event {target_event_id}"
                )));
            }
        }
        let clock = self.result_clock.ok_or_else(|| {
            Error::Input("event payoff requires a separate resultClock; power capture time is not a result time".into())
        })?;
        let mut seen = std::collections::HashSet::new();
        let windows = input.resolve_event_windows(master)?;
        for w in &windows {
            if !seen.insert(w.event_id) {
                return Err(Error::Input(format!("duplicate event window {}", w.event_id)));
            }
            master.event(w.event_id).ok_or_else(|| Error::Input(format!("unknown window event {}", w.event_id)))?;
            check_ticks(w.start_jst_ticks)?;
            if let Some(end) = w.end_jst_ticks {
                check_ticks(end)?;
            }
        }
        seen.clear();
        for l in &input.local_events {
            if !seen.insert(l.event_id) {
                return Err(Error::Input(format!("duplicate local event {}", l.event_id)));
            }
            master.event(l.event_id).ok_or_else(|| Error::Input(format!("unknown local event {}", l.event_id)))?;
        }
        let route = match (self.scenario, clock) {
            (Scenario::Challenge(_), EventResultClock::Played { .. }) => {
                EventResultRoute::ChallengePlayed { event_id: target_event_id }
            }
            (Scenario::Challenge(_), EventResultClock::Skip { .. }) => {
                EventResultRoute::ChallengeSkip { event_id: target_event_id }
            }
            (Scenario::Try(_), EventResultClock::Played { .. }) => {
                EventResultRoute::TryPlayed { event_id: target_event_id }
            }
            (Scenario::Try(_), EventResultClock::Skip { .. }) => {
                EventResultRoute::TrySkip { event_id: target_event_id }
            }
            (Scenario::Free(_), EventResultClock::Skip { .. }) => EventResultRoute::NormalSkip,
            (_, EventResultClock::Played { .. }) => EventResultRoute::NormalPlayed,
            _ => return Err(Error::Input("skip event route is verified only for Free, Challenge and Try".into())),
        };
        if input.gekisou_ranking.is_some()
            && (!self.scenario.is_gekisou() || !matches!(route, EventResultRoute::NormalPlayed))
        {
            return Err(Error::Input("gekisouRanking requires a played Mission, Battle or Arena scenario".into()));
        }
        if matches!(input.room_mode, Some(EventRoomMode::Battle))
            && !matches!(
                self.scenario,
                Scenario::Free(_) | Scenario::Battle(_) | Scenario::Arena { .. } | Scenario::ArenaCustom { .. }
            )
        {
            return Err(Error::Input(
                "battle reward room mode is only supported on Free, Battle and Arena lives".into(),
            ));
        }
        let multiplayer = self.uses_multiplayer_score_rank(input)
            && !matches!(
                route,
                EventResultRoute::NormalSkip
                    | EventResultRoute::ChallengeSkip { .. }
                    | EventResultRoute::TrySkip { .. }
            );
        if multiplayer
            && input.multiplayer_ranks.is_none()
            && input.multiplayer_result_panel.is_none()
            && input.multiplayer_score_policy.is_none()
        {
            return Err(Error::Input("Battle/Arena event payoff requires multiplayerRanks from an explicit total-score/peer adapter; solo rank and player-count defaults are not valid".into()));
        }
        if [
            input.multiplayer_ranks.is_some(),
            input.multiplayer_result_panel.is_some(),
            input.multiplayer_score_policy.is_some(),
        ]
        .into_iter()
        .filter(|&present| present)
        .count()
            > 1
        {
            return Err(Error::Input("choose exactly one multiplayer rank, result-panel or room-score adapter".into()));
        }
        if let Some(policy) = &input.multiplayer_score_policy {
            policy.validate()?;
        }
        if input.multiplayer_result_panel.as_ref().is_some_and(|p| p.other_players.len() > 4) {
            return Err(Error::Input("multiplayer result panel allows at most four other players".into()));
        }
        if let Some(ranks) = &input.multiplayer_ranks {
            let mut scores = std::collections::HashSet::new();
            for r in ranks {
                if !scores.insert(r.local_final_score) || !(0..=7).contains(&r.resolved_total_score_rank) {
                    return Err(Error::Input("multiplayerRanks requires unique terminal scores and ranks 0..7".into()));
                }
            }
        }
        Ok(crate::event::EventPointRequest {
            route,
            holding_event_ids: crate::event::holding_event_ids(&windows, clock),
            consumed_count: input.consumed_count,
            local_events: input.local_events.clone(),
            extra_event_point: input.extra_event_point,
        })
    }

    /// Resolve the exact terminal grade using the declared solo, room or skip result model.
    pub fn event_score_rank(
        &self,
        master: &Master,
        input: &EventPayoffInput,
        route: &crate::event::EventResultRoute,
        final_score: i32,
    ) -> Result<i64, Error> {
        let group = music(master, self.resolved.live_music_id)?.live_score_rank_group;
        let rank = if matches!(
            *route,
            crate::event::EventResultRoute::NormalSkip
                | crate::event::EventResultRoute::ChallengeSkip { .. }
                | crate::event::EventResultRoute::TrySkip { .. }
        ) {
            // Skip first resolves its EXP row from the computed score. That lookup can fail before the skip
            // result rank is resolved. 1.3.1 ResolveSkipScoreRank prefers serverScoreRank (2..=7) and falls back
            // to MasterParameter["live_skip_result_score_rank"] when serverScoreRank is absent or 0.
            crate::event::score_rank(master, group, i64::from(final_score))?;
            crate::event::resolve_skip_score_rank(master, input.skip_score_rank)?.rank
        } else if self.uses_multiplayer_score_rank(input) {
            if let Some(policy) = &input.multiplayer_score_policy {
                let (total, count) = policy.total_and_count(final_score)?;
                crate::event::battle_score_rank(master, group, i64::from(total), count)
            } else if let Some(panel) = &input.multiplayer_result_panel {
                let (total, count) = panel.total_and_count(final_score)?;
                crate::event::battle_score_rank(master, group, i64::from(total), count)
            } else {
                input
                    .multiplayer_ranks
                    .as_ref()
                    .and_then(|rows| rows.iter().find(|r| r.local_final_score == final_score))
                    .ok_or_else(|| {
                        Error::Input(format!(
                            "no explicit multiplayer total-score rank for terminal local score {final_score}"
                        ))
                    })?
                    .resolved_total_score_rank
            }
        } else {
            crate::event::score_rank(master, group, i64::from(final_score))?
        };
        Ok(rank)
    }

    /// Call inside each random-law atom, not on E(score).
    pub fn preview_event_points(
        &self,
        pool: &crate::pool::Pool,
        deck: &crate::pool::Deck,
        input: &EventPayoffInput,
        target_event_id: i64,
        final_score: i32,
    ) -> Result<crate::event::EventPointPreview, Error> {
        self.validate_pool(pool)?;
        pool.check_deck(deck)?;
        let request = self.event_request(pool.master, input, target_event_id)?;
        let rank = self.event_score_rank(pool.master, input, &request.route, final_score)?;
        let members = deck.members.map(|i| crate::bonus::event_member(pool.master, &pool.members[i]));
        let snaps = deck.snaps.map(|i| i.map(|i| crate::bonus::event_snap(&pool.snaps[i])));
        let member_refs = members.each_ref().map(Some);
        let snap_refs = snaps.each_ref().map(|s| s.as_ref());
        if let Some(ranking) = input.gekisou_ranking {
            // Ranking PT depends on this event's deck bonus and uses native Int32 wrapping before it enters
            // ComputeEventPointGain as a flat extra. Settle each held event separately; groups may differ.
            let mut points = Vec::new();
            let mut challenge_points = Vec::new();
            let mut local_events = request.local_events.clone();
            let mut missing_point_rows = Vec::new();
            let rate = crate::event::boost_bonus(pool.master, i64::from(input.consumed_count))?[4] as i32;
            for &event_id in &request.holding_event_ids {
                let bonus = crate::event::event_point_bonus_10000(
                    &[crate::event::event_effects(pool.master, event_id)],
                    &member_refs,
                    Some(&snap_refs),
                )?;
                let ranking_point =
                    crate::event::gekisou_ranking_event_point(pool.master, event_id, ranking, bonus, rate)?;
                let mut one = request.clone();
                one.holding_event_ids = vec![event_id];
                one.local_events = local_events;
                one.extra_event_point = input.extra_event_point.wrapping_add(ranking_point);
                let preview =
                    crate::event::preview_client_event_points(pool.master, &one, &member_refs, Some(&snap_refs), rank)?;
                points.extend(preview.points);
                challenge_points.extend(preview.challenge_points.into_iter().filter(|(id, _)| *id == event_id));
                local_events = preview.local_events;
                missing_point_rows.extend(preview.missing_point_rows);
            }
            return Ok(crate::event::EventPointPreview { points, challenge_points, local_events, missing_point_rows });
        }
        crate::event::preview_client_event_points(pool.master, &request, &member_refs, Some(&snap_refs), rank)
    }
}

impl EventPayoffInput {
    pub fn resolve_event_windows(&self, master: &Master) -> Result<Vec<crate::event::EventWindow>, Error> {
        match (&self.event_windows, self.event_window_adapter.as_deref()) {
            (Some(windows), None) => Ok(windows.clone()),
            (None, Some("canonical-master-no-offset")) => master.events.iter().map(crate::event::event_window_canonical).collect(),
            _ => Err(Error::Input("eventPayoff requires eventWindows (explicit normalized ticks) OR eventWindowAdapter=canonical-master-no-offset; arbitrary InvariantCulture date strings need an external adapter".into())),
        }
    }
}

impl ResolvedContext {
    /// Project the exact terminal grade of a held event before taking any expectation.
    pub fn preview_event_items(
        &self,
        pool: &crate::pool::Pool,
        deck: &crate::pool::Deck,
        input: &EventPayoffInput,
        target_event_id: i64,
        final_score: i32,
    ) -> Result<crate::event::EventItemPreview, Error> {
        self.validate_pool(pool)?;
        pool.check_deck(deck)?;
        let request = self.event_request(pool.master, input, target_event_id)?;
        let rank = self.event_score_rank(pool.master, input, &request.route, final_score)?;
        if !request.holding_event_ids.contains(&target_event_id) {
            return Ok(crate::event::EventItemPreview { rewards: Vec::new(), missing_reward_ids: Vec::new() });
        }
        let members = deck.members.map(|i| crate::bonus::event_member(pool.master, &pool.members[i]));
        let snaps = deck.snaps.map(|i| i.map(|i| crate::bonus::event_snap(&pool.snaps[i])));
        crate::event::preview_ranked_event_items(
            pool.master,
            &crate::event::RankedEventItemRequest {
                route: request.route,
                consumed_count: input.consumed_count,
                event_id: target_event_id,
                score_rank: rank,
            },
            &members.each_ref().map(Some),
            Some(&snaps.each_ref().map(|s| s.as_ref())),
        )
    }
}

pub fn item_payoff(
    preview: &crate::event::EventItemPreview,
    event_id: i64,
    resource_type: i64,
    resource_id: i64,
) -> Result<i128, Error> {
    preview
        .rewards
        .iter()
        .filter(|r| r.event_id == event_id && r.resource_type == resource_type && r.resource_id == resource_id)
        .try_fold(0i128, |sum, r| {
            sum.checked_add(i128::from(r.amount)).ok_or_else(|| Error::Domain("ranked item payoff overflow".into()))
        })
}
