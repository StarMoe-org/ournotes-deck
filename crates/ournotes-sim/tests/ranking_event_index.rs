//! Composite Gekisou event ranking lookup preserves native first-row selection.
use ournotes_sim::event::{gekisou_ranking_event_point, gekisou_ranking_event_point_value};
use ournotes_sim::master::Master;
use serde_json::json;

fn master(rows: serde_json::Value) -> Result<Master, ournotes_sim::Error> {
    let ranks = json!({"_allData": rows}).to_string();
    let events = json!({"_allData": [{"_id": 7, "_gekisouLiveRankingEventPointGroup": 9}]}).to_string();
    Master::from_json_tables(|name| match name {
        "MasterGekisouLiveRankingEventPoint" => Some(ranks.as_str()),
        "MasterEvent" => Some(events.as_str()),
        _ => None,
    })
}

#[test]
fn composite_index_preserves_first_duplicate_key_and_reindexes_master_order() {
    let mut m = master(json!([
        {"_id": 1, "_eventGroup": 9, "_ranking": 1, "_value": 500},
        {"_id": 2, "_eventGroup": 8, "_ranking": 1, "_value": 700},
        {"_id": 3, "_eventGroup": 9, "_ranking": 2, "_value": 300},
        {"_id": 4, "_eventGroup": 9, "_ranking": 1, "_value": 999}
    ]))
    .unwrap();
    assert_eq!(m.gekisou_ranking_event_point(9, 1).unwrap().id, 1);
    assert_eq!(m.gekisou_ranking_event_point(8, 1).unwrap().value, 700);
    assert_eq!(m.gekisou_ranking_event_point(9, 2).unwrap().value, 300);
    assert!(m.gekisou_ranking_event_point(8, 2).is_none());
    assert_eq!(gekisou_ranking_event_point_value(&m, 9, 1), Some(500));
    assert_eq!(gekisou_ranking_event_point(&m, 7, 1, 0, 1).unwrap(), 500);
    for ranking in [-1, 0, 3] {
        assert_eq!(gekisou_ranking_event_point_value(&m, 9, ranking), None);
    }
    m.gekisou_live_ranking_event_points.swap(0, 3);
    m.reindex().unwrap();
    assert_eq!(m.gekisou_ranking_event_point(9, 1).unwrap().id, 4);
    assert_eq!(gekisou_ranking_event_point_value(&m, 9, 1), Some(999));
}

#[test]
fn duplicate_row_ids_remain_invalid_even_with_different_composite_keys() {
    let error = master(json!([
        {"_id": 1, "_eventGroup": 9, "_ranking": 1, "_value": 500},
        {"_id": 1, "_eventGroup": 8, "_ranking": 2, "_value": 700}
    ]))
    .unwrap_err();
    assert!(error.to_string().contains("MasterGekisouLiveRankingEventPoint: duplicate _id 1"));
}
