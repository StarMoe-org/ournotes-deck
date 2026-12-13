//! Parking projections use the same native ranking PT and each option's own boost rate.
use ournotes_search::parking::{ParkingQuery, compute_team_parking};
use ournotes_sim::event::{boost_bonus, compute_event_point_gain, gekisou_ranking_event_point};
use ournotes_sim::master::Master;
use serde_json::json;

fn master() -> Master {
    let tables = [
        ("MasterEvent", json!([{"_id":7,"_liveEventPointGroup":1,"_gekisouLiveRankingEventPointGroup":9}])),
        (
            "MasterGekisouLiveRankingEventPoint",
            json!([
                {"_id":1,"_eventGroup":9,"_ranking":1,"_value":500},
                {"_id":2,"_eventGroup":9,"_ranking":2,"_value":50000}
            ]),
        ),
        ("MasterLiveMusic", json!([{"_id":10,"_liveScoreRankGroup":1}])),
        ("MasterLiveScoreRank", json!([{"_id":1,"_group":1,"_liveScoreRank":2,"_requiredScore":0}])),
        ("MasterLiveEventPoint", json!([{"_id":1,"_group":1,"_scoreRank":2,"_value":100}])),
        (
            "MasterLiveMusicBoostBonus",
            json!([
                {"_id":1,"_consumedLiveBoostCount":1,"_eventPointRate":5},
                {"_id":2,"_consumedLiveBoostCount":2,"_eventPointRate":7}
            ]),
        ),
    ]
    .map(|(name, rows)| (name, json!({"_allData":rows}).to_string()));
    Master::from_json_tables(|name| tables.iter().find(|(key, _)| *key == name).map(|(_, text)| text.as_str())).unwrap()
}

#[test]
fn every_boost_option_matches_native_final_ranking_settlement() {
    let master = master();
    for ranking in [None, Some(1), Some(2), Some(0), Some(-1), Some(99)] {
        let query = ParkingQuery {
            event_id: 7,
            live_music_id: 10,
            is_skip: false,
            is_challenge: false,
            consumption: 1,
            bonus_10000: 10000,
            score_min: 100,
            score_max: 100,
            multiplayer: None,
            skip_score_rank: None,
            extra_event_point: 17,
            gekisou_ranking: ranking,
        };
        let parking = compute_team_parking(&master, &query).unwrap();
        for play in parking.plays.iter().chain(parking.all_boost_plays.iter().flatten()) {
            let rate = boost_bonus(&master, play.boosts).unwrap()[4];
            let reward = ranking
                .map(|rank| gekisou_ranking_event_point(&master, 7, rank, 10000, rate as i32).unwrap())
                .unwrap_or(0);
            assert_eq!(
                play.points,
                compute_event_point_gain(100, 10000, rate, reward, 17),
                "{ranking:?} boost {}",
                play.boosts
            );
        }
        if ranking == Some(1) {
            assert_eq!(parking.plays[0].points, 6017);
            let alternatives = parking.all_boost_plays.as_ref().unwrap();
            assert!(alternatives.iter().any(|p| p.boosts == 0 && p.points == 1217));
            assert!(alternatives.iter().any(|p| p.boosts == 2 && p.points == 8417));
        }
    }
}
