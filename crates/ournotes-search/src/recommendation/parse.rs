//! Parsing and validation of a recommendation request (`ournotes-deck.recommendation-request/2`)
//! against the master data and charts.

use super::*;
use crate::recommendation::play::PlayOptions;
use crate::recommendation::wire::{ArenaRuleWire, ManualEventEffectWire};
use ournotes_sim::event::{EVENT_ITEM, EVENT_POINT, PARAMETER_ALL};
use ournotes_sim::live::model::THEORETICAL_FPS;
use ournotes_sim::master::EventEffectRow;
use ournotes_sim::scenario::{EventRoomMode, SongRulesOverride};

/// Multi-song aggregation mode when multiple songs are requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MultiSongMode {
    Individual,
    Mean,
}

/// Gekisou JUST window constraint (either steady floor `minJustWindowMs` or partial coverage `justWindow`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct JustWindowConstraint {
    pub(crate) minimum_ms: f64,
    pub(crate) min_coverage: f64,
    pub(crate) min_duration_ms: f64,
    pub(crate) min_continuous_ms: f64,
    pub(crate) partial: bool,
}

/// Arena range-victory / section-priority search configuration.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ArenaSectionsConfig {
    pub(crate) max_base_loss: f64,
}

/// One resolved song target (base music + difficulty + chart score id + scenario).
#[derive(Clone, Debug)]
pub(crate) struct SongTarget {
    pub(crate) song_ref: SongRef,
    pub(crate) score_id: i64,
    pub(crate) scenario: Scene,
}

/// A request checked and mapped to the search's request and extended frontend options.
pub(crate) struct Parsed {
    pub(crate) kind: GoalKind,
    pub(crate) goal: Value,
    pub(crate) metric: Option<Value>,
    pub(crate) exclusions: Exclusions,
    pub(crate) k: usize,
    pub(crate) search: RecommendationRequest,
    /// Optional replacement `MasterEventEffect` rows for `manualEvent` / `eventEffects`.
    pub(crate) custom_event_effects: Option<(i64, Vec<EventEffectRow>)>,
    /// Whether `manualEvent` or `eventEffects` forced the event window active.
    pub(crate) manual_event: bool,
    /// Event id whose bonus percentage should be reported on each team.
    pub(crate) bonus_event_id: Option<i64>,
    /// Event bonus kind (`EVENT_POINT`, `EVENT_ITEM`, `PARAMETER_ALL`) for `bonusPercent`.
    pub(crate) bonus_type: Option<i64>,
    /// Whether exact event-PT `parking` options should be attached on final results.
    pub(crate) parking_active: bool,
    /// Target event id for event-PT parking.
    pub(crate) parking_event_id: Option<i64>,
    /// Resolved song targets (empty for `Power`, 1 for single-song, 1..=N for cross-song / shared-mean).
    pub(crate) targets: Vec<SongTarget>,
    /// Multi-song mode (`Individual` for cross-song, `Mean` for shared formation mean, `None` for single song).
    pub(crate) multi_song_mode: Option<MultiSongMode>,
    /// Arena section-priority config when `goal.arena.objective == "sections"`.
    pub(crate) arena_sections: Option<ArenaSectionsConfig>,
    /// Gekisou JUST window constraint (`minJustWindowMs` or `justWindow`).
    pub(crate) just_window_constraint: Option<JustWindowConstraint>,
    /// Requested finite-root LUCK sample count (`0` = exact DP unless great-conversion fallback triggers).
    pub(crate) luck_samples: u32,
    /// Extended play options (`frameRate`, `cumulativeTiming`).
    pub(crate) play_options: PlayOptions,
    /// Raw accuracy and `missEvery` kept so cross-song / shared-mean targets can expand per-song streams.
    pub(crate) raw_play_accuracy: Option<Accuracy>,
    pub(crate) raw_miss_every: u64,
    /// Resolved per-range Gekisou ranks (`1..=5`) for Battle/Arena.
    pub(crate) range_ranks: Option<[i64; 3]>,
}

pub(crate) struct Issues(pub(crate) Vec<Issue>);

impl Issues {
    pub(crate) fn add(&mut self, path: impl Into<String>, code: &str, message: impl Into<String>) {
        self.0.push(Issue { path: path.into(), code: code.into(), message: message.into() });
    }
}

/// A fraction field of `accuracy`: in `[0, 1]`.
pub(super) fn fraction(issues: &mut Issues, path: &str, value: f64) -> Option<f64> {
    if (0.0..=1.0).contains(&value) {
        Some(value)
    } else {
        issues.add(path, "input", format!("{value} is not in [0, 1]"));
        None
    }
}

/// The score id of a difficulty of a base song.
pub(super) fn score_id(data: &DeckData, issues: &mut Issues, music_id: i64, difficulty: Option<&str>) -> Option<i64> {
    let row = data.master.live_music(music_id)?;
    let Some(difficulty) = difficulty else {
        issues.add("goal.difficulty", "input", "the goal needs a difficulty");
        return None;
    };
    let id = match difficulty {
        "easy" => row.easy_id,
        "normal" => row.normal_id,
        "hard" => row.hard_id,
        "expert" => row.expert_id,
        other => {
            issues.add("goal.difficulty", "input", format!("{other} is not easy, normal, hard or expert"));
            return None;
        }
    };
    if id == 0 {
        issues.add("goal.difficulty", "input", format!("live music {music_id} has no {difficulty} chart"));
        return None;
    }
    if data.data_chart(id).is_none() {
        issues.add("goal.difficulty", "input", format!("the deck data has no chart {id}"));
        return None;
    }
    Some(id)
}

/// Validate the declared play before account resolution/search, retaining its public input path.
pub(super) fn complete_stream(
    data: &DeckData,
    kind: GoalKind,
    scene: ournotes_sim::scenario::Scenario,
    song_rules: Option<SongRulesOverride>,
    score_id: i64,
    stream: &JudgementStream,
) -> Result<(), Error> {
    use ournotes_sim::live::skip::is_judgement_note;
    let chart = data.chart(score_id)?;
    let dc = data.data_chart(score_id).ok_or_else(|| Error::Input("chart is absent".into()))?;
    stream.to_live_play()?;
    stream.delta_times()?;
    if stream.frames.is_empty() {
        return Err(Error::Input("complete play requires nonempty frames".into()));
    }
    let expected: BTreeSet<_> = chart.notes.iter().filter(|n| is_judgement_note(n.note_type)).map(|n| n.id).collect();
    let judged: BTreeSet<_> = stream.judged.iter().map(|r| r[1]).collect();
    if expected != judged || judged.len() != stream.judged.len() {
        return Err(Error::Input("complete play must include every judged chart note exactly once, including explicit Miss results, with no unknown notes".into()));
    }
    let mut last =
        chart.notes.iter().map(|n| n.time_ms).chain(chart.skill_events.iter().map(|e| e.time_ms)).max().unwrap_or(0);
    if kind.gekisou() {
        let mut ctx = ournotes_sim::scenario::ResolvedContext::resolve(
            &data.master,
            scene,
            Some(score_id),
            &dc.fevers,
            Vec::new(),
        )?;
        if let Some(rules) = song_rules {
            ctx.apply_song_rules(rules, true)?;
        }
        stream.check_just(&chart, &dc.judgement_types, &JustRule::new(&data.master, &ctx.gekisou)?)?;
        last = last.max(dc.fevers.iter().map(|p| p.1).max().unwrap_or(0));
    } else if stream.judged.iter().any(|r| r[2] == 6) {
        return Err(Error::Input("Gekisou off does not enable raw Just judgements".into()));
    }
    if stream.frames.last().copied().unwrap_or(-1) < last {
        return Err(Error::Input("complete clock ends before chart notes, skill events or Gekisou ranges".into()));
    }
    Ok(())
}

fn parse_event_effects(
    master: &ournotes_sim::master::Master,
    event_id: i64,
    rows: &[ManualEventEffectWire],
    issues: &mut Issues,
) -> Option<Vec<EventEffectRow>> {
    let start = issues.0.len();
    let mut out = Vec::with_capacity(rows.len());
    for (idx, row) in rows.iter().enumerate() {
        let p = |f: &str| format!("eventEffects[{idx}].{f}");
        if !matches!(row.resource_type, 2 | 3) {
            issues.add(p("resourceType"), "input", "resourceType must be 2 (member) or 3 (snap)");
        }
        if !matches!(row.bonus_type, 0..=2) {
            issues.add(p("bonusType"), "input", "bonusType must be 0, 1, or 2");
        }
        if !(0..=5).contains(&row.card_type) {
            issues.add(p("cardType"), "input", "cardType must be in 0..=5");
        }
        if row.tag_id < 0 {
            issues.add(p("tagId"), "input", "tagId must be nonnegative");
        }
        if row.character_id < 0 || (row.character_id > 0 && master.character(row.character_id).is_none()) {
            issues.add(p("characterId"), "input", format!("unknown characterId {}", row.character_id));
        }
        if row.band_id < 0 || (row.band_id > 0 && !master.bands.is_empty() && master.band(row.band_id).is_none()) {
            issues.add(p("bandId"), "input", format!("unknown bandId {}", row.band_id));
        }
        if row.member_card_id < 0
            || (row.member_card_id > 0 && (row.resource_type != 2 || master.member_card(row.member_card_id).is_none()))
        {
            issues.add(p("memberCardId"), "input", format!("invalid memberCardId {}", row.member_card_id));
        }
        if row.support_card_id < 0
            || (row.support_card_id > 0
                && (row.resource_type != 3 || master.support_card(row.support_card_id).is_none()))
        {
            issues.add(p("supportCardId"), "input", format!("invalid supportCardId {}", row.support_card_id));
        }
        if row.per_rank.iter().any(|&v| !(0..=1_000_000).contains(&v)) {
            issues.add(p("perRank"), "input", "perRank values must be in 0..=1000000");
        }
        out.push(EventEffectRow {
            id: idx as i64 + 1,
            event_id,
            event_bonus_type: row.bonus_type,
            resource_type_constraint: row.resource_type,
            character_id: row.character_id,
            band_id: row.band_id,
            card_type: row.card_type,
            tag_id: row.tag_id,
            member_card_id: row.member_card_id,
            support_card_id: row.support_card_id,
            rank1_effect_value: row.per_rank[0],
            rank2_effect_value: row.per_rank[1],
            rank3_effect_value: row.per_rank[2],
            rank4_effect_value: row.per_rank[3],
            rank5_effect_value: row.per_rank[4],
        });
    }
    if issues.0.len() == start { Some(out) } else { None }
}

pub(crate) fn build_network_confirmations(
    data: &DeckData,
    scene: ournotes_sim::scenario::Scenario,
    song_rules: Option<SongRulesOverride>,
    score_id: i64,
    range_ranks: [i64; 3],
) -> Result<Vec<ournotes_sim::replay::RankConfirmation>, Error> {
    let chart = data.data_chart(score_id).ok_or_else(|| Error::Input(format!("missing chart {score_id}")))?;
    if chart.fevers.len() > 3 {
        return Err(Error::Game("native network ranking has at most three Gekisou ranges".into()));
    }
    let mut ctx = ournotes_sim::scenario::ResolvedContext::resolve(
        &data.master,
        scene,
        Some(score_id),
        &chart.fevers,
        Vec::new(),
    )?;
    if let Some(rules) = song_rules {
        ctx.apply_song_rules(rules, true)?;
    }
    let factors = ournotes_sim::live::full::gekisou_rank_factors(&data.master, &ctx.resolved.gekisou_missions)?;
    Ok((0..chart.fevers.len())
        .map(|range| {
            let r = range_ranks[range].clamp(1, 5);
            ournotes_sim::replay::RankConfirmation {
                frame: 0,
                range,
                rank: r as i32,
                percent: factors[range][r as usize - 1],
            }
        })
        .collect())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_play_for_song(
    data: &DeckData,
    kind: GoalKind,
    scene: ournotes_sim::scenario::Scenario,
    song_rules: Option<SongRulesOverride>,
    score_id: i64,
    accuracy: Accuracy,
    miss_every: u64,
    frame_rate: i64,
) -> Result<PlayPolicy, Error> {
    if miss_every == 0 && frame_rate == THEORETICAL_FPS {
        if accuracy == Accuracy::new(0.0, if kind.gekisou() { 1.0 } else { 0.0 }) {
            return Ok(PlayPolicy::TheoreticalBest);
        }
        return Ok(PlayPolicy::Accuracy(accuracy));
    }
    let chart = data.chart(score_id)?;
    let dc = data.data_chart(score_id).ok_or_else(|| Error::Input(format!("missing chart {score_id}")))?;
    let rule = if kind.gekisou() {
        let mut ctx = ournotes_sim::scenario::ResolvedContext::resolve(
            &data.master,
            scene,
            Some(score_id),
            &dc.fevers,
            Vec::new(),
        )?;
        if let Some(rules) = song_rules {
            ctx.apply_song_rules(rules, true)?;
        }
        Some(JustRule::new(&data.master, &ctx.gekisou)?)
    } else {
        None
    };
    let (mut stream, _) =
        JudgementStream::with_accuracy_at_fps(&chart, &dc.judgement_types, rule.as_ref(), accuracy, frame_rate)?;
    if miss_every > 0 {
        for (index, row) in stream.judged.iter_mut().enumerate() {
            if (index as u64 + 1).is_multiple_of(miss_every) {
                row[2] = 1;
            }
        }
    }
    Ok(PlayPolicy::Stream { stream })
}

pub(crate) fn parse_request(data: &DeckData, w: RequestWire, issues: &mut Issues) -> Option<Parsed> {
    let master = &data.master;
    if w.format != REQUEST_FORMAT {
        issues.add("format", "unsupported_format", format!("expected {REQUEST_FORMAT}"));
    }
    let aggregation = match w.aggregation.as_deref().unwrap_or("expected") {
        "expected" => Aggregation::Expected,
        "maximum" => Aggregation::Maximum,
        other => {
            issues.add("aggregation", "input", format!("{other} is not one of expected, maximum"));
            return None;
        }
    };
    let g = &w.goal;
    let Some(kind) = GoalKind::ALL.into_iter().find(|k| k.name() == g.kind) else {
        let names: Vec<&str> = GoalKind::ALL.iter().map(|k| k.name()).collect();
        issues.add("goal.kind", "input", format!("{} is not one of {}", g.kind, names.join(", ")));
        return None;
    };
    for (name, present) in [
        ("musicId", g.music_id.is_some()),
        ("musicIds", g.music_ids.is_some()),
        ("missionLiveStageId", g.mission_live_stage_id.is_some()),
        ("arenaLeagueRegulationId", g.arena_league_regulation_id.is_some()),
        ("arena", g.arena.is_some()),
        ("songs", g.songs.is_some()),
        ("challengeMusicId", g.challenge_music_id.is_some()),
        ("challengeMusicIds", g.challenge_music_ids.is_some()),
        ("tryMusicId", g.try_music_id.is_some()),
        ("tryMusicIds", g.try_music_ids.is_some()),
        ("multiSong", g.multi_song.is_some()),
        ("songRules", g.song_rules.is_some()),
        ("difficulty", g.difficulty.is_some()),
        ("rank", g.rank.is_some()),
        ("ranks", g.ranks.is_some()),
        ("minComboBonus", g.min_combo_bonus.is_some()),
        ("minJustWindowMs", g.min_just_window_ms.is_some()),
        ("justWindow", g.just_window.is_some()),
        ("luckSamples", g.luck_samples.is_some()),
        ("accuracy", g.accuracy.is_some()),
        ("play", g.play.is_some()),
        ("eventParameter", g.event_parameter.is_some()),
    ] {
        if present && !kind.fields().contains(&name) {
            issues.add(format!("goal.{name}"), "input", format!("{name} does not apply to {}", kind.name()));
        }
    }

    // Validate songRules (non-Power, non-Arena).
    let song_rules: Option<SongRulesOverride> = if let Some(sr) = &g.song_rules {
        if kind == GoalKind::Power || kind == GoalKind::ArenaLive {
            issues.add("goal.songRules", "input", "songRules does not apply to power or arenaLive");
            None
        } else {
            let mut ok = true;
            if !matches!(sr.music_type, 0..=5 | 99) {
                issues.add("goal.songRules.musicType", "input", "songRules.musicType must be 0, 1..=5, or 99");
                ok = false;
            }
            if sr.missions.iter().any(|&m| !(0..=3).contains(&m)) {
                issues.add("goal.songRules.missions", "input", "songRules.missions must each be in 0..=3");
                ok = false;
            }
            if ok {
                let missions = if kind.gekisou() { sr.missions } else { [0, 0, 0] };
                if sr.music_type != 0 || missions.iter().any(|&m| m != 0) {
                    Some(SongRulesOverride { music_type: sr.music_type, missions })
                } else {
                    None
                }
            } else {
                None
            }
        }
    } else {
        None
    };

    // Validate Arena custom rule (`goal.arena`).
    let mut arena_band_id: Option<i64> = None;
    let mut arena_mode_shared = false;
    let mut arena_sections: Option<ArenaSectionsConfig> = None;
    let validated_arena: Option<&ArenaRuleWire> = if let Some(ar) = &g.arena {
        let mut ok = true;
        if g.arena_league_regulation_id.is_some() {
            issues.add("goal.arena", "input", "goal.arena and goal.arenaLeagueRegulationId are mutually exclusive");
            ok = false;
        }
        if !(1..=5).contains(&ar.band_id) {
            issues.add("goal.arena.bandId", "input", "arena.bandId must be in 1..=5");
            ok = false;
        }
        if !matches!(ar.music_type, 0..=5 | 99) {
            issues.add("goal.arena.musicType", "input", "arena.musicType must be 0, 1..=5, or 99");
            ok = false;
        }
        if ar.missions.iter().any(|&m| !(0..=3).contains(&m)) {
            issues.add("goal.arena.missions", "input", "arena.missions must each be in 0..=3");
            ok = false;
        }
        match ar.mode.as_deref() {
            None | Some("individual") => {}
            Some("shared") => arena_mode_shared = true,
            Some(other) => {
                issues.add("goal.arena.mode", "input", format!("{other} is not shared or individual"));
                ok = false;
            }
        }
        match ar.objective.as_deref() {
            None | Some("score") => {}
            Some("sections") => {
                let loss = ar.max_base_loss.unwrap_or(0.03);
                if !loss.is_finite() || !(0.0..=1.0).contains(&loss) {
                    issues.add("goal.arena.maxBaseLoss", "input", "maxBaseLoss must be in [0, 1]");
                    ok = false;
                } else {
                    arena_sections = Some(ArenaSectionsConfig { max_base_loss: loss });
                }
            }
            Some(other) => {
                issues.add("goal.arena.objective", "input", format!("{other} is not score or sections"));
                ok = false;
            }
        }
        if ok {
            arena_band_id = Some(ar.band_id);
            Some(ar)
        } else {
            None
        }
    } else {
        None
    };

    // Multi-song list & mode resolution.
    let multi_song_requested = match g.multi_song.as_deref() {
        None => None,
        Some("individual") => Some(MultiSongMode::Individual),
        Some("mean") => Some(MultiSongMode::Mean),
        Some(other) => {
            issues.add("goal.multiSong", "input", format!("{other} is not individual or mean"));
            None
        }
    };
    let list_fields_count = usize::from(g.music_ids.is_some())
        + usize::from(g.challenge_music_ids.is_some())
        + usize::from(g.try_music_ids.is_some());
    if list_fields_count > 1 {
        issues.add("goal", "input", "musicIds, challengeMusicIds and tryMusicIds are mutually exclusive");
    }
    if g.songs.is_some() && validated_arena.is_none() {
        issues.add("goal.songs", "input", "goal.songs requires goal.arena");
    }

    let challenge_skip = kind == GoalKind::Skip && (g.challenge_music_id.is_some() || g.challenge_music_ids.is_some());
    let try_skip = kind == GoalKind::Skip && (g.try_music_id.is_some() || g.try_music_ids.is_some());
    if kind == GoalKind::Skip
        && usize::from(g.music_id.is_some() || g.music_ids.is_some())
            + usize::from(g.challenge_music_id.is_some() || g.challenge_music_ids.is_some())
            + usize::from(g.try_music_id.is_some() || g.try_music_ids.is_some())
            > 1
    {
        let path = if g.challenge_music_id.is_some() || g.challenge_music_ids.is_some() {
            "goal.challengeMusicId"
        } else {
            "goal.tryMusicId"
        };
        issues.add(path, "input", "skip musicId, challengeMusicId and tryMusicId are mutually exclusive");
    }

    // Resolve song targets (single song or multi-song).
    let id_of = |issues: &mut Issues, path: &str, id: Option<i64>, known: bool, what: &str| match id {
        None => {
            issues.add(path, "input", "the goal needs this field");
            None
        }
        Some(id) if !known => {
            issues.add(path, "input", format!("{what} {id} is not in the deck data"));
            None
        }
        Some(id) => Some(id),
    };
    if g.mission_live_stage_id.is_some() && (g.music_id.is_some() || g.music_ids.is_some() || g.multi_song.is_some()) {
        issues.add(
            "goal.missionLiveStageId",
            "input",
            "missionLiveStageId selects its own song and is mutually exclusive with musicId, musicIds and multiSong",
        );
    }
    let music_known = |id: Option<i64>| id.is_some_and(|id| master.live_music(id).is_some());

    let mut targets: Vec<SongTarget> = Vec::new();
    let mut multi_song_mode: Option<MultiSongMode> = None;
    let mut base: Option<i64> = None;
    let mut parsed_scene: Option<Scene> = None;
    let mut score: Option<i64> = None;

    if kind == GoalKind::Power {
        if let Some(id) = g.music_id {
            if !music_known(Some(id)) {
                issues.add("goal.musicId", "input", format!("live music {id} is not in the deck data"));
            } else {
                base = Some(id);
            }
        }
    } else if let (Some(ar), Some(song_entries)) = (validated_arena, &g.songs) {
        if song_entries.is_empty() {
            issues.add("goal.songs", "input", "goal.songs must not be empty");
        } else {
            let mut seen_pairs = BTreeSet::new();
            for (idx, entry) in song_entries.iter().enumerate() {
                if !seen_pairs.insert((entry.music_id, entry.difficulty.as_str())) {
                    issues.add(format!("goal.songs[{idx}]"), "input", "duplicate song/difficulty entry");
                    continue;
                }
                let Some(row) = master.live_music(entry.music_id) else {
                    issues.add(
                        format!("goal.songs[{idx}].musicId"),
                        "input",
                        format!("live music {} is not in the deck data", entry.music_id),
                    );
                    continue;
                };
                if row.has_band_metadata() && !row.matches_band(ar.band_id) {
                    issues.add(
                        format!("goal.songs[{idx}].musicId"),
                        "input",
                        format!("live music {} does not belong to arena band {}", entry.music_id, ar.band_id),
                    );
                    continue;
                }
                if let Some(sid) = score_id(data, issues, entry.music_id, Some(entry.difficulty.as_str())) {
                    targets.push(SongTarget {
                        song_ref: SongRef { music_id: entry.music_id, difficulty: entry.difficulty.clone() },
                        score_id: sid,
                        scenario: Scene::ArenaCustom {
                            music_id: entry.music_id,
                            band_id: ar.band_id,
                            music_type: ar.music_type,
                            missions: ar.missions,
                        },
                    });
                }
            }
            if !targets.is_empty() {
                base = Some(targets[0].song_ref.music_id);
                score = Some(targets[0].score_id);
                parsed_scene = Some(targets[0].scenario.clone());
                if arena_mode_shared {
                    multi_song_mode = Some(MultiSongMode::Mean);
                } else if targets.len() > 1 {
                    multi_song_mode = Some(MultiSongMode::Individual);
                }
            }
        }
    } else if list_fields_count == 1 {
        let diff_str = g.difficulty.as_deref();
        if let Some(ids) = &g.music_ids {
            if ids.is_empty() {
                issues.add("goal.musicIds", "input", "musicIds must not be empty");
            } else {
                let mut seen = BTreeSet::new();
                for (idx, &mid) in ids.iter().enumerate() {
                    if !seen.insert(mid) {
                        issues.add(format!("goal.musicIds[{idx}]"), "input", format!("duplicate musicId {mid}"));
                        continue;
                    }
                    let Some(row) = master.live_music(mid) else {
                        issues.add(
                            format!("goal.musicIds[{idx}]"),
                            "input",
                            format!("live music {mid} is not in the deck data"),
                        );
                        continue;
                    };
                    if let Some(ar) = validated_arena
                        && row.has_band_metadata()
                        && !row.matches_band(ar.band_id)
                    {
                        issues.add(
                            format!("goal.musicIds[{idx}]"),
                            "input",
                            format!("live music {mid} does not belong to arena band {}", ar.band_id),
                        );
                        continue;
                    }
                    if let Some(sid) = score_id(data, issues, mid, diff_str) {
                        let scene = match kind {
                            GoalKind::BattleLive => Scene::Battle { music_id: mid },
                            GoalKind::MissionLive => Scene::Mission { music_id: mid },
                            GoalKind::ArenaLive => {
                                if let Some(ar) = validated_arena {
                                    Scene::ArenaCustom {
                                        music_id: mid,
                                        band_id: ar.band_id,
                                        music_type: ar.music_type,
                                        missions: ar.missions,
                                    }
                                } else if let Some(reg_id) = g.arena_league_regulation_id
                                    && master.arena_league_regulation(reg_id).is_some()
                                {
                                    Scene::Arena { music_id: mid, regulation_id: reg_id }
                                } else {
                                    issues.add(
                                        "goal.arena",
                                        "input",
                                        "arenaLive requires goal.arena or goal.arenaLeagueRegulationId",
                                    );
                                    continue;
                                }
                            }
                            _ => Scene::Free { music_id: mid },
                        };
                        targets.push(SongTarget {
                            song_ref: SongRef { music_id: mid, difficulty: diff_str.unwrap_or("expert").to_string() },
                            score_id: sid,
                            scenario: scene,
                        });
                    }
                }
            }
        } else if let Some(ids) = &g.challenge_music_ids {
            if ids.is_empty() {
                issues.add("goal.challengeMusicIds", "input", "challengeMusicIds must not be empty");
            } else {
                let mut seen = BTreeSet::new();
                for (idx, &cid) in ids.iter().enumerate() {
                    if !seen.insert(cid) {
                        issues.add(
                            format!("goal.challengeMusicIds[{idx}]"),
                            "input",
                            format!("duplicate challengeMusicId {cid}"),
                        );
                        continue;
                    }
                    let Some(row) = master.challenge_music(cid) else {
                        issues.add(
                            format!("goal.challengeMusicIds[{idx}]"),
                            "input",
                            format!("challenge music {cid} is not in the deck data"),
                        );
                        continue;
                    };
                    if let Some(sid) = score_id(data, issues, row.live_music_id, diff_str) {
                        targets.push(SongTarget {
                            song_ref: SongRef {
                                music_id: row.live_music_id,
                                difficulty: diff_str.unwrap_or("expert").to_string(),
                            },
                            score_id: sid,
                            scenario: Scene::Challenge { music_id: cid },
                        });
                    }
                }
            }
        } else if let Some(ids) = &g.try_music_ids {
            if ids.is_empty() {
                issues.add("goal.tryMusicIds", "input", "tryMusicIds must not be empty");
            } else {
                let mut seen = BTreeSet::new();
                for (idx, &tid) in ids.iter().enumerate() {
                    if !seen.insert(tid) {
                        issues.add(format!("goal.tryMusicIds[{idx}]"), "input", format!("duplicate tryMusicId {tid}"));
                        continue;
                    }
                    let Some(row) = master.try_music(tid) else {
                        issues.add(
                            format!("goal.tryMusicIds[{idx}]"),
                            "input",
                            format!("try music {tid} is not in the deck data"),
                        );
                        continue;
                    };
                    if let Some(sid) = score_id(data, issues, row.live_music_id, diff_str) {
                        targets.push(SongTarget {
                            song_ref: SongRef {
                                music_id: row.live_music_id,
                                difficulty: diff_str.unwrap_or("expert").to_string(),
                            },
                            score_id: sid,
                            scenario: Scene::Try { music_id: tid },
                        });
                    }
                }
            }
        }
        if !targets.is_empty() {
            base = Some(targets[0].song_ref.music_id);
            score = Some(targets[0].score_id);
            parsed_scene = Some(targets[0].scenario.clone());
            multi_song_mode = Some(if arena_mode_shared || multi_song_requested == Some(MultiSongMode::Mean) {
                MultiSongMode::Mean
            } else {
                MultiSongMode::Individual
            });
        }
    } else {
        // Single-song path.
        let (sc, b) = match kind {
            GoalKind::MissionLive if g.mission_live_stage_id.is_some() => {
                let row = g.mission_live_stage_id.and_then(|id| master.mission_live_stage(id));
                let id = id_of(
                    issues,
                    "goal.missionLiveStageId",
                    g.mission_live_stage_id,
                    row.is_some(),
                    "mission live stage",
                );
                (id.map(|stage_id| Scene::MissionStage { stage_id }), row.map(|r| r.music_id))
            }
            GoalKind::ArenaLive => {
                let music_id = id_of(issues, "goal.musicId", g.music_id, music_known(g.music_id), "live music");
                if let Some(ar) = validated_arena {
                    if let Some(mid) = music_id
                        && let Some(row) = master.live_music(mid)
                        && row.has_band_metadata()
                        && !row.matches_band(ar.band_id)
                    {
                        issues.add(
                            "goal.musicId",
                            "input",
                            format!("live music {mid} does not belong to arena band {}", ar.band_id),
                        );
                        (None, None)
                    } else {
                        (
                            music_id.map(|mid| Scene::ArenaCustom {
                                music_id: mid,
                                band_id: ar.band_id,
                                music_type: ar.music_type,
                                missions: ar.missions,
                            }),
                            music_id,
                        )
                    }
                } else {
                    let reg_known =
                        g.arena_league_regulation_id.is_some_and(|id| master.arena_league_regulation(id).is_some());
                    let reg_id = id_of(
                        issues,
                        "goal.arenaLeagueRegulationId",
                        g.arena_league_regulation_id,
                        reg_known,
                        "arena league regulation",
                    );
                    (
                        music_id.zip(reg_id).map(|(music_id, regulation_id)| Scene::Arena { music_id, regulation_id }),
                        music_id,
                    )
                }
            }
            GoalKind::ChallengeLive | GoalKind::Skip if kind == GoalKind::ChallengeLive || challenge_skip => {
                let row = g.challenge_music_id.and_then(|id| master.challenge_music(id));
                let id = id_of(issues, "goal.challengeMusicId", g.challenge_music_id, row.is_some(), "challenge music");
                (id.map(|music_id| Scene::Challenge { music_id }), row.map(|r| r.live_music_id))
            }
            GoalKind::TryLive | GoalKind::Skip if kind == GoalKind::TryLive || try_skip => {
                let row = g.try_music_id.and_then(|id| master.try_music(id));
                let id = id_of(issues, "goal.tryMusicId", g.try_music_id, row.is_some(), "try music");
                (id.map(|music_id| Scene::Try { music_id }), row.map(|r| r.live_music_id))
            }
            _ => {
                let id = id_of(issues, "goal.musicId", g.music_id, music_known(g.music_id), "live music");
                let scene = id.map(|music_id| match kind {
                    GoalKind::BattleLive => Scene::Battle { music_id },
                    GoalKind::MissionLive => Scene::Mission { music_id },
                    _ => Scene::Free { music_id },
                });
                (scene, id)
            }
        };
        parsed_scene = sc;
        base = b;
        score = base.and_then(|b| score_id(data, issues, b, g.difficulty.as_deref()));
        if let (Some(b), Some(sid), Some(sc)) = (base, score, parsed_scene.clone()) {
            targets.push(SongTarget {
                song_ref: SongRef { music_id: b, difficulty: g.difficulty.clone().unwrap_or_default() },
                score_id: sid,
                scenario: sc,
            });
            if arena_mode_shared {
                multi_song_mode = Some(MultiSongMode::Mean);
            }
        }
    }

    if multi_song_requested == Some(MultiSongMode::Mean) && list_fields_count == 0 {
        issues.add("goal.multiSong", "input", "multiSong=mean requires musicIds, challengeMusicIds or tryMusicIds");
    }

    // Play accuracy, frameRate, cumulativeTiming, ranks, and Gekisou constraints.
    let mut explicit_play = None;
    let mut play_echo = None;
    let mut play_options = PlayOptions::default();
    let mut raw_play_accuracy = None;
    let mut raw_miss_every = 0u64;
    if let Some(raw) = &g.play {
        if g.accuracy.is_some() {
            issues.add("goal.accuracy", "input", "accuracy and explicit play are mutually exclusive");
        }
        if let Some((policy, echo, opts)) =
            play::parse(data, kind, parsed_scene.as_ref().map(Scene::scenario), song_rules, score, raw, issues)
        {
            explicit_play = Some(policy);
            play_echo = Some(echo);
            play_options = opts;
            if let Some(obj) = raw.as_object()
                && obj.get("kind").and_then(Value::as_str) != Some("stream")
            {
                let great = obj.get("greatFraction").and_then(Value::as_f64).unwrap_or(0.0);
                let good = obj.get("goodFraction").and_then(Value::as_f64).unwrap_or(0.0);
                let bad = obj.get("badFraction").and_then(Value::as_f64).unwrap_or(0.0);
                let miss = obj.get("missFraction").and_then(Value::as_f64).unwrap_or(0.0);
                let just =
                    obj.get("justFraction").and_then(Value::as_f64).unwrap_or(if kind.gekisou() { 1.0 } else { 0.0 });
                raw_play_accuracy = Some(Accuracy {
                    great_fraction: great,
                    good_fraction: good,
                    bad_fraction: bad,
                    miss_fraction: miss,
                    just_fraction: just,
                });
                raw_miss_every = obj.get("missEvery").and_then(Value::as_u64).unwrap_or(0);
            }
        }
    }
    let mut accuracy = None;
    if kind.live() && g.play.is_none() {
        let given = g.accuracy.as_ref();
        let great = given.and_then(|a| a.great_fraction).unwrap_or(0.0);
        let good = given.and_then(|a| a.good_fraction).unwrap_or(0.0);
        let bad = given.and_then(|a| a.bad_fraction).unwrap_or(0.0);
        let miss = given.and_then(|a| a.miss_fraction).unwrap_or(0.0);
        let just = given.and_then(|a| a.just_fraction).unwrap_or(if kind.gekisou() { 1.0 } else { 0.0 });
        let great = fraction(issues, "goal.accuracy.greatFraction", great);
        let good = fraction(issues, "goal.accuracy.goodFraction", good);
        let bad = fraction(issues, "goal.accuracy.badFraction", bad);
        let miss = fraction(issues, "goal.accuracy.missFraction", miss);
        let just = fraction(issues, "goal.accuracy.justFraction", just);
        if !kind.gekisou() && just.is_some_and(|j| j != 0.0) {
            issues.add(
                "goal.accuracy.justFraction",
                "input",
                format!("{} has no Just judgement (Gekisou off): justFraction must be 0", kind.name()),
            );
        }
        if kind.gekisou() && (good.unwrap_or(0.0) > 0.0 || bad.unwrap_or(0.0) > 0.0 || miss.unwrap_or(0.0) > 0.0) {
            issues.add("goal.accuracy", "input", "goodFraction, badFraction and missFraction require Gekisou off");
        }
        if let (Some(g_), Some(go), Some(b_), Some(m_), Some(j_)) = (great, good, bad, miss, just) {
            if g_ + go + b_ + m_ > 1.0 + 1e-9 {
                issues.add(
                    "goal.accuracy",
                    "input",
                    "greatFraction + goodFraction + badFraction + missFraction must not exceed 1",
                );
            } else {
                let acc = Accuracy {
                    great_fraction: g_,
                    good_fraction: go,
                    bad_fraction: b_,
                    miss_fraction: m_,
                    just_fraction: j_,
                };
                accuracy = Some(acc);
                raw_play_accuracy = Some(acc);
            }
        }
    }

    // Gekisou ranks 1..=5 & per-range ranks.
    let mut range_ranks: Option<[i64; 3]> = None;
    let rank = if matches!(kind, GoalKind::BattleLive | GoalKind::ArenaLive) {
        let base_rank = g.rank.unwrap_or(1);
        if !(1..=5).contains(&base_rank) {
            issues.add("goal.rank", "input", format!("rank {base_rank} must be in 1..=5"));
        }
        let ranks = if let Some(rs) = g.ranks {
            if rs.iter().any(|&r| !(1..=5).contains(&r)) {
                issues.add("goal.ranks", "input", "each rank in goal.ranks must be in 1..=5");
            }
            rs
        } else {
            [base_rank; 3]
        };
        range_ranks = Some(ranks);
        Some(base_rank)
    } else if kind == GoalKind::MissionLive {
        if let Some(r) = g.rank
            && r != 1
        {
            issues.add("goal.rank", "input", "missionLive uses solo rank 1 only");
        }
        if let Some(rs) = g.ranks
            && rs.iter().any(|&r| r != 1)
        {
            issues.add("goal.ranks", "input", "missionLive uses solo rank 1 only");
        }
        None
    } else {
        None
    };

    // Gekisou minComboBonus, JUST window policy, luckSamples.
    let min_combo_bonus = if let Some(v) = g.min_combo_bonus {
        if !kind.gekisou() {
            issues.add("goal.minComboBonus", "input", "minComboBonus applies only to Gekisou lives");
            None
        } else if v < 1 || v > i64::from(i32::MAX) {
            issues.add("goal.minComboBonus", "input", "minComboBonus must be >= 1");
            None
        } else {
            (v > 1).then_some(v)
        }
    } else {
        None
    };
    let just_window_constraint = if let Some(jw) = g.just_window {
        if g.min_just_window_ms.is_some() {
            issues.add("goal.minJustWindowMs", "input", "justWindow and minJustWindowMs are mutually exclusive");
        }
        if !kind.gekisou() {
            issues.add("goal.justWindow", "input", "justWindow applies only to Gekisou lives");
            None
        } else if !jw.minimum_ms.is_finite()
            || jw.minimum_ms <= 0.0
            || !jw.min_coverage.is_finite()
            || !(0.0..=1.0).contains(&jw.min_coverage)
            || !jw.min_duration_ms.is_finite()
            || jw.min_duration_ms < 0.0
            || !jw.min_continuous_ms.is_finite()
            || jw.min_continuous_ms < 0.0
            || (jw.min_duration_ms > 0.0 && jw.min_continuous_ms > jw.min_duration_ms)
        {
            issues.add("goal.justWindow", "input", "invalid justWindow coverage policy");
            None
        } else {
            Some(JustWindowConstraint {
                minimum_ms: jw.minimum_ms,
                min_coverage: jw.min_coverage,
                min_duration_ms: jw.min_duration_ms,
                min_continuous_ms: jw.min_continuous_ms,
                partial: true,
            })
        }
    } else if let Some(ms) = g.min_just_window_ms {
        if !kind.gekisou() {
            issues.add("goal.minJustWindowMs", "input", "minJustWindowMs applies only to Gekisou lives");
            None
        } else if !ms.is_finite() || ms < 0.0 {
            issues.add("goal.minJustWindowMs", "input", "minJustWindowMs must be nonnegative");
            None
        } else if ms > 0.0 {
            Some(JustWindowConstraint {
                minimum_ms: ms,
                min_coverage: 1.0,
                min_duration_ms: 0.0,
                min_continuous_ms: 0.0,
                partial: false,
            })
        } else {
            None
        }
    } else {
        None
    };
    let luck_samples = if let Some(n) = g.luck_samples {
        if !kind.gekisou() {
            issues.add("goal.luckSamples", "input", "luckSamples applies only to Gekisou lives");
            0
        } else {
            n
        }
    } else {
        0
    };

    // Room mode & room validation (`battle` / `solo` on Battle, Arena, and Free).
    let mut parsed_room_mode: Option<EventRoomMode> = None;
    if let Some(room) = &w.room {
        if !matches!(kind, GoalKind::BattleLive | GoalKind::ArenaLive | GoalKind::FreeLive) {
            issues.add("room", "input", "room applies only to battleLive, arenaLive or freeLive");
        }
        if !(1..=5).contains(&room.players) {
            issues.add("room.players", "input", "room players must be in 1..=5");
        }
        if room.others_average_score.is_some_and(|score| score < 0) {
            issues.add("room.othersAverageScore", "input", "other players average score must be nonnegative");
        }
        match room.mode.as_deref() {
            None => {
                if kind == GoalKind::FreeLive {
                    parsed_room_mode = Some(EventRoomMode::Solo);
                } else {
                    parsed_room_mode = Some(EventRoomMode::Battle);
                }
            }
            Some("battle") => parsed_room_mode = Some(EventRoomMode::Battle),
            Some("solo") => parsed_room_mode = Some(EventRoomMode::Solo),
            Some(other) => {
                issues.add("room.mode", "input", format!("{other} is not battle or solo"));
            }
        }
    }

    // Metric and event inputs.
    let metric_wire = w.metric.as_ref();
    let mut metric = None;
    let mut consumption = None;
    match (kind, metric_wire) {
        (GoalKind::Power, Some(_)) => issues.add("metric", "input", "the power goal takes no metric"),
        (GoalKind::Power, None) => metric = Some(Metric::Power),
        (_, None) => metric = Some(Metric::Score),
        (_, Some(m)) if m.kind == "combined" => {
            metric = combined_metric(kind, m, challenge_skip, explicit_play.is_some(), issues);
            consumption = m.consumption;
        }
        (_, Some(m)) => match metric_fields(&m.kind) {
            None => issues.add("metric.kind", "input", format!("{} is not a metric", m.kind)),
            Some(_) if !kind.metrics().contains(&m.kind.as_str()) => {
                issues.add("metric.kind", "input", format!("{} does not apply to {}", m.kind, kind.name()))
            }
            Some(fields) => {
                let mut complete = true;
                let secondary_priority = match m.secondary_priority.as_deref() {
                    None => None,
                    Some("eventPointsFirst") => Some(true),
                    Some("eventItemsFirst") => Some(false),
                    Some(_) => {
                        complete = false;
                        issues.add("metric.secondaryPriority", "input", "choose eventPointsFirst or eventItemsFirst");
                        None
                    }
                };
                let fields = if m.kind == "challengePoints" && m.secondary_priority.is_some() {
                    &["eventId", "consumption", "secondaryPriority", "resourceType", "resourceId"][..]
                } else {
                    fields
                };
                for (name, present) in [
                    ("secondaryPriority", m.secondary_priority.is_some()),
                    ("threshold", m.threshold.is_some()),
                    ("minFinalLife", m.min_final_life.is_some()),
                    ("eventId", m.event_id.is_some()),
                    ("resourceType", m.resource_type.is_some()),
                    ("resourceId", m.resource_id.is_some()),
                    ("consumption", m.consumption.is_some()),
                    ("levels", m.levels.is_some()),
                ] {
                    match (present, fields.contains(&name)) {
                        (true, false) => issues.add(
                            format!("metric.{name}"),
                            "input",
                            format!("{name} does not apply to {}", m.kind),
                        ),
                        (false, true) => {
                            complete = false;
                            issues.add(format!("metric.{name}"), "input", format!("{} needs {name}", m.kind));
                        }
                        _ => {}
                    }
                }
                if complete {
                    metric = Some(match (m.kind.as_str(), secondary_priority) {
                        ("challengePoints", Some(points_first)) => {
                            let event_id = m.event_id.unwrap_or_default();
                            let points = Metric::ClientEventPoints { event_id };
                            let items = Metric::RankedEventItems {
                                event_id,
                                resource_type: m.resource_type.expect("complete resource type"),
                                resource_id: m.resource_id.expect("complete resource ID"),
                            };
                            let (second, third) = if points_first { (points, items) } else { (items, points) };
                            Metric::Combined {
                                levels: [Metric::ClientChallengePoints { event_id }, second, third]
                                    .into_iter()
                                    .map(|metric| MetricLevel::new(vec![MetricTerm { metric, weight: 1 }]))
                                    .collect(),
                            }
                        }
                        (kind, _) => simple_metric(
                            kind,
                            m.threshold,
                            m.min_final_life,
                            m.event_id,
                            (m.resource_type, m.resource_id),
                        ),
                    });
                    consumption = m.consumption;
                }
            }
        },
    }
    let metric_kind = match kind {
        GoalKind::Power => "power",
        _ => metric_wire.map_or("score", |m| m.kind.as_str()),
    };
    if metric_kind == "scoreAndLife" && explicit_play.is_none() {
        issues.add("goal.play", "input", "scoreAndLife requires an explicit complete play (pattern or stream); accuracy or an omitted play cannot describe life risk");
    }
    if challenge_skip && metric_kind == "challengePoints" {
        issues.add(
            "metric.kind",
            "input",
            "challenge skip spends challenge points and cannot optimize challenge-point earnings",
        );
    }
    if play_options.cumulative_timing.is_some() && (metric_kind != "score" || aggregation != Aggregation::Maximum) {
        issues.add(
            "goal.play.cumulativeTiming",
            "input",
            "cumulativeTiming applies only to maximum-aggregation score searches",
        );
    }
    if arena_mode_shared && (metric_kind != "score" || aggregation != Aggregation::Expected) {
        issues.add("goal.arena.mode", "input", "arena.mode=shared applies only to expected score");
    }
    if arena_sections.is_some() && (metric_kind != "score" || aggregation != Aggregation::Expected) {
        issues.add("goal.arena.objective", "input", "arena.objective=sections applies only to expected score");
    }
    if multi_song_mode == Some(MultiSongMode::Mean)
        && !arena_mode_shared
        && (metric_kind != "score" || aggregation != Aggregation::Expected || !kind.live())
    {
        issues.add("goal.multiSong", "input", "multiSong=mean applies only to expected score on played lives");
    }
    if kind.metrics().contains(&metric_kind) && support(kind, metric_kind) == Support::Unsupported {
        if kind.metrics().iter().all(|&m| support(kind, m) == Support::Unsupported) {
            issues.add("goal.kind", "unsupported", format!("{} is not supported yet", kind.name()));
        } else {
            issues.add("metric.kind", "unsupported", format!("{metric_kind} is not supported for {} yet", kind.name()));
        }
    }
    let event_metric = metric.as_ref().is_some_and(|m| m.any(|term| term.event().is_some()));
    let event_ids = w.event_ids.clone().unwrap_or_default();
    let mut seen = BTreeSet::new();
    for (i, id) in event_ids.iter().enumerate() {
        if master.event(*id).is_none() {
            issues.add(format!("eventIds[{i}]"), "input", format!("event {id} is not in the deck data"));
        } else if !seen.insert(*id) {
            issues.add(format!("eventIds[{i}]"), "input", format!("event {id} is listed twice"));
        }
    }

    // Manual event & custom eventEffects.
    let manual_event = w.manual_event || w.event_effects.is_some();
    let primary_event_id = metric
        .as_ref()
        .and_then(|m| match m {
            Metric::ClientEventPoints { event_id }
            | Metric::ClientChallengePoints { event_id }
            | Metric::RankedEventItems { event_id, .. } => Some(*event_id),
            Metric::Combined { levels } => levels.first().and_then(|l| l.terms.first()).and_then(|t| t.metric.event()),
            _ => None,
        })
        .or_else(|| event_ids.first().copied());
    let custom_event_effects = if let Some(raw_effects) = &w.event_effects {
        if kind == GoalKind::ChallengeLive || challenge_skip || kind == GoalKind::TryLive || try_skip {
            issues.add("eventEffects", "input", "custom eventEffects are not supported on Challenge or Try routes");
            None
        } else if let Some(ev_id) = primary_event_id {
            parse_event_effects(master, ev_id, raw_effects, issues).map(|rows| (ev_id, rows))
        } else {
            issues.add("eventEffects", "input", "eventEffects requires a target eventId");
            None
        }
    } else {
        None
    };

    let mut result_clock = None;
    let mut event_payoff = None;
    match (&w.event_context, event_metric) {
        (None, true) => issues.add("eventContext", "input", "event metrics need eventContext"),
        (Some(_), false) => issues.add("eventContext", "input", "eventContext applies only to event metrics"),
        (None, false) => {}
        (Some(c), true) => {
            if c.gekisou_ranking.is_some() && !kind.gekisou() {
                issues.add(
                    "eventContext.gekisouRanking",
                    "input",
                    "gekisouRanking requires Mission, Battle or Arena live",
                );
            }
            if c.reward_projection && !c.local_events.is_empty() {
                issues.add(
                    "eventContext.localEvents",
                    "input",
                    "rewardProjection and explicit localEvents are mutually exclusive",
                );
            }
            if let Some(clock) = &c.result_clock {
                result_clock = match (clock.execution.as_str(), clock.saved_start_jst_ticks) {
                    ("played", saved) => Some(ResultClockInput::Played {
                        saved_start_jst_ticks: saved,
                        server_now_jst_ticks: clock.server_now_jst_ticks,
                    }),
                    ("skip", None) => Some(ResultClockInput::Skip { server_now_jst_ticks: clock.server_now_jst_ticks }),
                    ("skip", Some(_)) => {
                        issues.add("eventContext.resultClock.liveStartJstTicks", "input", "a skip has no live start");
                        None
                    }
                    (other, _) => {
                        issues.add("eventContext.resultClock.kind", "input", format!("{other} is not played or skip"));
                        None
                    }
                };
            }
            // When manualEvent is true and explicit eventWindows weren't given, synthesize always-active windows.
            let synthesized_windows = if manual_event && c.event_windows.is_none() {
                Some(
                    master
                        .events
                        .iter()
                        .map(|ev| EventWindow { event_id: ev.id, start_jst_ticks: 0, end_jst_ticks: None })
                        .collect(),
                )
            } else {
                c.event_windows.clone()
            };
            let use_room_policy = parsed_room_mode != Some(EventRoomMode::Solo);
            event_payoff = Some(EventPayoffInput {
                consumed_count: consumption.unwrap_or_default(),
                local_events: if c.reward_projection {
                    master
                        .events
                        .iter()
                        .map(|event| LocalEvent { event_id: event.id, ..LocalEvent::default() })
                        .collect()
                } else {
                    c.local_events.clone()
                },
                event_window_adapter: synthesized_windows.is_none().then(|| "canonical-master-no-offset".to_string()),
                event_windows: synthesized_windows,
                multiplayer_ranks: c.multiplayer_ranks.clone(),
                multiplayer_result_panel: c.multiplayer_result_panel.clone(),
                multiplayer_score_policy: if use_room_policy {
                    w.room.as_ref().map(|room| match room.others_average_score {
                        Some(score) => {
                            MultiplayerScorePolicy::FixedOthersAverage { players: i64::from(room.players), score }
                        }
                        None => MultiplayerScorePolicy::SameScore { players: i64::from(room.players) },
                    })
                } else {
                    None
                },
                skip_score_rank: c.skip_score_rank,
                extra_event_point: c.extra_event_point,
                gekisou_ranking: c.gekisou_ranking,
                room_mode: parsed_room_mode,
            });
        }
    }

    // Constraints, k and limits.
    let c = w.constraints.unwrap_or_default();
    if let Some(leader) = c.leader
        && c.exclude_members.contains(&leader)
    {
        issues.add("constraints.leader", "input", format!("member card {leader} is also excluded"));
    }
    for (i, id) in c.include_members.iter().enumerate() {
        if c.exclude_members.contains(id) {
            issues.add(
                format!("constraints.includeMembers[{i}]"),
                "input",
                format!("member card {id} is also excluded"),
            );
        }
    }
    for (i, id) in c.include_snaps.iter().enumerate() {
        if c.no_snaps {
            issues.add(
                format!("constraints.includeSnaps[{i}]"),
                "input",
                format!("snap {id} cannot be required when noSnaps is true"),
            );
        } else if c.exclude_snaps.contains(id) {
            issues.add(format!("constraints.includeSnaps[{i}]"), "input", format!("snap {id} is also excluded"));
        }
    }
    for (i, &(mid, sid_opt)) in c.bindings.iter().enumerate() {
        if c.exclude_members.contains(&mid) {
            issues.add(format!("constraints.bindings[{i}]"), "input", format!("member card {mid} is also excluded"));
        }
        if let Some(sid) = sid_opt {
            if c.no_snaps {
                issues.add(
                    format!("constraints.bindings[{i}]"),
                    "input",
                    format!("binding snap {sid} conflicts with noSnaps"),
                );
            } else if c.exclude_snaps.contains(&sid) {
                issues.add(
                    format!("constraints.bindings[{i}]"),
                    "input",
                    format!("binding snap {sid} is also excluded"),
                );
            }
        }
    }
    if c.min_mission_members.iter().any(|&v| v > 5) || c.min_mission_members.iter().sum::<usize>() > 5 {
        issues.add(
            "constraints.minMissionMembers",
            "input",
            "minMissionMembers must have each entry in 0..=5 with sum <= 5",
        );
    } else if c.min_mission_members.iter().any(|&v| v > 0) && !kind.gekisou() {
        issues.add("constraints.minMissionMembers", "input", "minMissionMembers applies only to Gekisou lives");
    }

    let k = w.k.unwrap_or(DEFAULT_K as i64);
    if !(1..=MAX_K as i64).contains(&k) {
        issues.add("k", "input", format!("k must be in 1..={MAX_K}"));
    }
    let time_limit_ms = w.limits.and_then(|l| l.time_limit_ms);

    let metric = metric?;
    if kind != GoalKind::Power && parsed_scene.is_none() {
        return None;
    }
    if kind.live() && accuracy.is_none() && explicit_play.is_none() {
        return None;
    }
    if kind != GoalKind::Power && score.is_none() {
        return None;
    }
    let base_id = base.unwrap_or_default();
    let play = explicit_play.unwrap_or_else(|| match accuracy {
        Some(a) if a == Accuracy::new(0.0, if kind.gekisou() { 1.0 } else { 0.0 }) => PlayPolicy::TheoreticalBest,
        Some(a) => PlayPolicy::Accuracy(a),
        None => PlayPolicy::TheoreticalBest,
    });
    let (execution, scenario) = match kind {
        GoalKind::Power => {
            (Execution::Power { music_id: base, event_parameter: g.event_parameter.unwrap_or(false) }, None)
        }
        GoalKind::Skip => (Execution::Skip { score_id: score.expect("checked") }, parsed_scene),
        _ => (Execution::Live { score_id: score.expect("checked"), gekisou: kind.gekisou(), play }, parsed_scene),
    };

    let mut goal = json!({"kind": kind.name()});
    match kind {
        GoalKind::Power => {
            goal["musicId"] = json!(base);
            goal["eventParameter"] = json!(g.event_parameter.unwrap_or(false));
        }
        _ => {
            goal["musicId"] = json!(base_id);
            match &scenario {
                Some(Scene::Arena { regulation_id, .. }) => goal["arenaLeagueRegulationId"] = json!(regulation_id),
                Some(Scene::ArenaCustom { band_id, music_type, missions, .. }) => {
                    goal["arena"] = json!({
                        "bandId": band_id,
                        "musicType": music_type,
                        "missions": missions,
                        "mode": if arena_mode_shared { "shared" } else { "individual" },
                    });
                }
                Some(Scene::MissionStage { stage_id }) => goal["missionLiveStageId"] = json!(stage_id),
                Some(Scene::Challenge { music_id }) => goal["challengeMusicId"] = json!(music_id),
                Some(Scene::Try { music_id }) => goal["tryMusicId"] = json!(music_id),
                _ => {}
            }
            if let Some(rules) = song_rules {
                goal["songRules"] = json!({"musicType": rules.music_type, "missions": rules.missions});
            }
            goal["difficulty"] =
                json!(targets.first().map(|t| t.song_ref.difficulty.as_str()).or(g.difficulty.as_deref()));
            goal["scoreId"] = json!(score);
            if let Some(r) = rank {
                goal["rank"] = json!(r);
            }
            if let Some(rs) = range_ranks
                && rs.iter().any(|&x| x != rs[0])
            {
                goal["ranks"] = json!(rs);
            }
            if let Some(a) = accuracy {
                let mut acc_json = json!({"greatFraction": a.great_fraction, "justFraction": a.just_fraction});
                if a.good_fraction > 0.0 {
                    acc_json["goodFraction"] = json!(a.good_fraction);
                }
                if a.bad_fraction > 0.0 {
                    acc_json["badFraction"] = json!(a.bad_fraction);
                }
                if a.miss_fraction > 0.0 {
                    acc_json["missFraction"] = json!(a.miss_fraction);
                }
                goal["accuracy"] = acc_json;
            }
            if let Some(echo) = play_echo {
                goal["play"] = echo;
            }
        }
    }
    let metric_echo = (kind != GoalKind::Power).then(|| {
        let mut echo = json!({"kind": metric_wire.map_or("score", |m| m.kind.as_str())});
        if let Some(m) = metric_wire {
            for (name, value) in [
                ("threshold", m.threshold.map(i64::from)),
                ("minFinalLife", m.min_final_life.map(i64::from)),
                ("eventId", m.event_id),
                ("resourceType", m.resource_type),
                ("resourceId", m.resource_id),
                ("consumption", m.consumption.map(i64::from)),
            ] {
                if let Some(v) = value {
                    echo[name] = json!(v);
                }
            }
        }
        if let Some(priority) = metric_wire.and_then(|m| m.secondary_priority.as_ref()) {
            echo["secondaryPriority"] = json!(priority);
        }
        if let Some(levels) = metric_wire.and_then(|m| m.levels.as_ref()) {
            let term = |term: &MetricTermWire| {
                let mut echo = json!({"kind": term.kind, "weight": term.weight});
                for (name, value) in [
                    ("threshold", term.threshold.map(i64::from)),
                    ("minFinalLife", term.min_final_life.map(i64::from)),
                    ("eventId", term.event_id),
                    ("resourceType", term.resource_type),
                    ("resourceId", term.resource_id),
                ] {
                    if let Some(v) = value {
                        echo[name] = json!(v);
                    }
                }
                echo
            };
            echo["levels"] = levels.iter().map(|terms| terms.iter().map(term).collect::<Value>()).collect();
        }
        if w.event_context.as_ref().is_some_and(|c| c.reward_projection) {
            echo["rewardProjection"] = json!(true);
        }
        echo
    });

    let k = k.clamp(1, MAX_K as i64) as usize;
    let network_confirmations = if let Some(rs) = range_ranks {
        match build_network_confirmations(data, scenario.as_ref()?.scenario(), song_rules, score?, rs) {
            Ok(cs) => {
                goal["rankConfirmation"] = json!("onCompletion");
                Some(cs)
            }
            Err(error) => {
                issues.0.push(issue("goal.rank", error));
                return None;
            }
        }
    } else {
        None
    };

    // Determine bonusPercent & parking eligibility.
    let (bonus_event_id, bonus_type, parking_active, parking_event_id) = match &metric {
        Metric::ClientEventPoints { event_id } => (Some(*event_id), Some(EVENT_POINT), true, Some(*event_id)),
        Metric::RankedEventItems { event_id, .. } => (Some(*event_id), Some(EVENT_ITEM), false, None),
        Metric::ClientChallengePoints { event_id } => (Some(*event_id), Some(EVENT_POINT), false, None),
        Metric::Combined { levels } => {
            let first_term = levels.first().and_then(|l| l.terms.first()).map(|t| &t.metric);
            match first_term {
                Some(Metric::ClientEventPoints { event_id }) => {
                    (Some(*event_id), Some(EVENT_POINT), true, Some(*event_id))
                }
                Some(Metric::RankedEventItems { event_id, .. }) => {
                    let has_pt = metric.any(|t| matches!(t, Metric::ClientEventPoints { .. }));
                    (Some(*event_id), Some(EVENT_ITEM), has_pt, has_pt.then_some(*event_id))
                }
                Some(Metric::ClientChallengePoints { event_id }) => {
                    let has_pt = metric.any(|t| matches!(t, Metric::ClientEventPoints { .. }));
                    (Some(*event_id), Some(EVENT_POINT), has_pt, has_pt.then_some(*event_id))
                }
                _ => (None, None, false, None),
            }
        }
        Metric::Power if g.event_parameter.unwrap_or(false) => {
            (event_ids.first().copied(), Some(PARAMETER_ALL), false, None)
        }
        _ => (None, None, false, None),
    };

    let search = RecommendationRequest {
        format: crate::types::REQUEST_FORMAT.into(),
        execution,
        scenario,
        context: Some(ContextInput {
            power_snapshot: PowerSnapshotInput { event_ids, captured_jst_ticks: None },
            result_clock,
            event_payoff,
        }),
        metric,
        aggregation,
        goal: None,
        constraints: Constraints {
            leader: c.leader,
            include_members: c.include_members,
            include_snaps: c.include_snaps,
            exclude_members: Vec::new(),
            exclude_snaps: Vec::new(),
            no_snaps: c.no_snaps,
            bindings: c.bindings,
            min_mission_members: c.min_mission_members,
            band_id: arena_band_id,
            min_combo_bonus,
        },
        k,
        strategy: Strategy::default(),
        limits: Limits { time_limit_ms, max_candidates: None, cache_entries: Limits::default().cache_entries },
        network_confirmations,
        simulation: SimulationInput::default(),
        initial_decks: Vec::new(),
        song_rules,
    };
    Some(Parsed {
        kind,
        goal,
        metric: metric_echo,
        exclusions: Exclusions { members: c.exclude_members, snaps: c.exclude_snaps },
        k,
        search,
        custom_event_effects,
        manual_event,
        bonus_event_id,
        bonus_type,
        parking_active,
        parking_event_id,
        targets,
        multi_song_mode,
        arena_sections,
        just_window_constraint,
        luck_samples,
        play_options,
        raw_play_accuracy,
        raw_miss_every,
        range_ranks,
    })
}
