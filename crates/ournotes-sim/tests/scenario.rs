use ournotes_sim::cards::SongView;
use ournotes_sim::master::Master;
use ournotes_sim::scenario::Scenario;
use serde_json::json;

fn master() -> Master {
    let tables = json!({
        "MasterLiveMusic": [{"_id": 10, "_musicType": 2, "_bestMusicTagIDs": [7, 9],
            "_gekisouMission1": 1, "_gekisouMission2": 2, "_gekisouMission3": 3}],
        "MasterChallengeMusic": [
            {"_id": 20, "_liveMusicId": 10, "_musicType": 4,
             "_gekisouMission1": 3, "_gekisouMission2": 3, "_gekisouMission3": 3},
            {"_id": 21, "_liveMusicId": 10}, {"_id": 22, "_liveMusicId": 999}],
        "MasterArenaLeagueRegulation": [
            {"_id": 30, "_leagueId": 1, "_liveMusicType": 5,
             "_gekisouMission1": 3, "_gekisouMission2": 0, "_gekisouMission3": 1},
            {"_id": 31, "_leagueId": 1, "_liveMusicType": 99,
             "_gekisouMission1": 0, "_gekisouMission2": 0, "_gekisouMission3": 0}],
        "MasterTryMusic": [
            {"_id": 40, "_eventId": 8, "_liveMusicId": 10, "_liveMusicType": 99},
            {"_id": 41, "_eventId": 8, "_liveMusicId": 10, "_liveMusicType": 0},
            {"_id": 42, "_eventId": 8, "_liveMusicId": 999, "_liveMusicType": 1}]
    });
    let texts: Vec<_> =
        tables.as_object().unwrap().iter().map(|(k, v)| (k.clone(), json!({"_allData": v}).to_string())).collect();
    Master::from_json_tables(|n| texts.iter().find(|(k, _)| k == n).map(|(_, t)| t.as_str())).unwrap()
}

#[test]
fn ordinary_modes_use_base_music_without_event_parameters() {
    let m = master();
    for mode in [Scenario::Free(10), Scenario::Mission(10), Scenario::Battle(10)] {
        let s = mode.resolve(&m).unwrap();
        assert_eq!(s.live_music_id, 10);
        assert_eq!(s.power_music.music_type, 2);
        assert_eq!(s.skill_target_music_type, 2);
        assert_eq!(s.gekisou_missions, [1, 2, 3]);
        assert!(!s.calc_event_parameter);
    }
}

#[test]
fn challenge_overrides_power_music_type_but_not_skill_music_type_or_missions() {
    let m = master();
    for (id, power_ty, skill_ty) in [(20, 4, 2), (21, 2, 2)] {
        let s = Scenario::Challenge(id).resolve(&m).unwrap();
        assert_eq!(s.live_music_id, 10);
        assert_eq!(s.power_music.id, 10);
        assert_eq!(s.power_music.music_type, power_ty);
        assert_eq!(s.skill_target_music_type, skill_ty);
        assert_eq!(s.power_music.best_music_tag_ids.as_deref(), Some(&[7, 9][..]));
        assert_eq!(s.gekisou_missions, [1, 2, 3]);
        assert!(s.calc_event_parameter);
    }
}

#[test]
fn skill_target_music_type_keeps_base_except_for_arena_live() {
    let m = master();
    for (sc, want_power) in [(Scenario::Challenge(20), 4), (Scenario::Try(40), 99)] {
        let s = sc.resolve(&m).unwrap();
        assert_eq!(s.power_music.music_type, want_power);
        assert_eq!(s.skill_target_music_type, 2, "in-live MusicType uses base MasterLiveMusic, not ParamMusicType");
    }
    assert_eq!(Scenario::Challenge(21).resolve(&m).unwrap().skill_target_music_type, 2);
    assert_eq!(Scenario::Try(41).resolve(&m).unwrap().skill_target_music_type, 2);
    assert_eq!(
        Scenario::Arena { live_music_id: 10, regulation_id: 31 }.resolve(&m).unwrap().skill_target_music_type,
        99
    );
}

#[test]
fn arena_overrides_missions_and_music_type_from_regulation() {
    let m = master();
    let s = Scenario::Arena { live_music_id: 10, regulation_id: 30 }.resolve(&m).unwrap();
    assert_eq!(s.live_music_id, 10);
    assert_eq!(s.gekisou_missions, [3, 2, 1]);
    assert_eq!(s.power_music.music_type, 5);
    assert_eq!(s.skill_target_music_type, 5);
    assert!(!s.calc_event_parameter);
    let setup = s.gekisou_setup(&[(100, 200), (300, 400)]);
    assert_eq!(setup.fevers, [(100, 200), (300, 400)]);
    assert_eq!(setup.missions, [3, 2, 1]);

    // Regulation with All (99) overrides music_type to 99 while zero missions fall back to base.
    let all = Scenario::Arena { live_music_id: 10, regulation_id: 31 }.resolve(&m).unwrap();
    assert_eq!(all.gekisou_missions, [1, 2, 3]);
    assert_eq!(all.power_music.music_type, 99);
    assert_eq!(all.skill_target_music_type, 99);
}

#[test]
fn try_overrides_power_music_type_and_keeps_skill_target_music_type() {
    let m = master();
    let s = Scenario::Try(40).resolve(&m).unwrap();
    assert_eq!(s.live_music_id, 10);
    assert_eq!(s.power_music.music_type, 99);
    assert_eq!(s.skill_target_music_type, 2);
    assert_eq!(s.gekisou_missions, [1, 2, 3]);
    assert!(s.calc_event_parameter);

    // Unset Try music_type (0) falls back to base music_type.
    let fallback = Scenario::Try(41).resolve(&m).unwrap();
    assert_eq!(fallback.power_music.music_type, 2);
    assert_eq!(fallback.skill_target_music_type, 2);
    assert_eq!(SongView::from_try_row(&m, m.try_music(40).unwrap()).unwrap().music_type, 99);
}

#[test]
fn absent_music_and_broken_references_are_errors() {
    let m = master();
    for s in [
        Scenario::Free(999),
        Scenario::Mission(999),
        Scenario::Battle(999),
        Scenario::Challenge(999),
        Scenario::Challenge(22),
        Scenario::Arena { live_music_id: 999, regulation_id: 30 },
        Scenario::Arena { live_music_id: 10, regulation_id: 999 },
        Scenario::Try(999),
        Scenario::Try(42),
    ] {
        assert!(s.resolve(&m).is_err());
    }
    let empty = Master::from_json_tables(|_| None).unwrap();
    assert!(Scenario::Challenge(20).resolve(&empty).is_err());
    assert!(Scenario::Arena { live_music_id: 10, regulation_id: 30 }.resolve(&empty).is_err());
    assert!(Scenario::Try(40).resolve(&empty).is_err());
}

#[test]
fn special_music_indexes_reject_duplicate_ids() {
    let mut m = master();
    m.arena_league_regulations.push(m.arena_league_regulations[0].clone());
    assert!(m.reindex().is_err());
    let mut m = master();
    m.challenge_musics.push(m.challenge_musics[0].clone());
    assert!(m.reindex().is_err());
    let mut m = master();
    m.try_musics.push(m.try_musics[0].clone());
    assert!(m.reindex().is_err());
}
