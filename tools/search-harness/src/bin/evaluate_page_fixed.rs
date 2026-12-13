//! Batch exact page evaluation of fixed proposals, with no alternative team admitted.
use ournotes_search::engine::recommend_account_with_seed;
use ournotes_sim::data::DeckData;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{env, fs, time::Instant};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Team {
    members: [i64; 5],
    snaps: [Option<i64>; 5],
}
fn fixed_request(request: &Value, team: &Team) -> Result<Value, String> {
    let c = &request["constraints"];
    for key in ["includeMembers", "includeSnaps", "excludeMembers", "excludeSnaps", "bindings"] {
        if c[key].as_array().is_some_and(|a| !a.is_empty()) {
            return Err(format!("pre-existing constraints.{key} require explicit domain validation"));
        }
    }
    if !c["leader"].is_null()
        || c["noSnaps"].as_bool() == Some(true)
        || c["minMissionMembers"].as_array().is_some_and(|a| a.iter().any(|v| v.as_u64() != Some(0)))
    {
        return Err("pre-existing leader/noSnaps/mission constraints require explicit domain validation".into());
    }
    let mut out = request.clone();
    out["constraints"] = json!({"leader":team.members[2], "includeMembers":team.members,
        "bindings":team.members.iter().zip(team.snaps.iter()).map(|(m,s)| json!([m,s])).collect::<Vec<_>>(),
        "excludeMembers":[], "excludeSnaps":[], "noSnaps":false});
    out["k"] = json!(1);
    out["limits"] = json!({"timeLimitMs":null});
    Ok(out)
}
fn same_physical_team(returned: &Value, team: &Team) -> bool {
    let Ok(layout) = serde_json::from_value::<Team>(returned["layout"].clone()) else {
        return false;
    };
    let pairs = |team: &Team| {
        let mut pairs: Vec<_> = team.members.iter().copied().zip(team.snaps).collect();
        pairs.sort_unstable();
        pairs
    };
    layout.members[2] == team.members[2]
        && returned["leader"] == json!({"member":team.members[2],"snap":team.snaps[2]})
        && pairs(&layout) == pairs(team)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() != 5 {
        return Err("evaluate_page_fixed DATA ACCOUNT PAGE_REQUEST TEAMS OUTPUT".into());
    }
    let total = Instant::now();
    let setup = Instant::now();
    let data = DeckData::from_path(&args[0])?;
    let account = fs::read_to_string(&args[1])?;
    let request: Value = serde_json::from_str(&fs::read_to_string(&args[2])?)?;
    let teams: Vec<Team> = serde_json::from_str(&fs::read_to_string(&args[3])?)?;
    let setup_ms = setup.elapsed().as_secs_f64() * 1000.;
    let mut rows = Vec::new();
    for (index, team) in teams.iter().enumerate() {
        let fixed = fixed_request(&request, team)?;
        let started = Instant::now();
        let answer = recommend_account_with_seed(&data, &account, &fixed.to_string(), None, None);
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
        let answer = serde_json::to_value(answer)?;
        let returned = &answer["result"]["teams"];
        if answer["status"] != "ok"
            || returned.as_array().map(Vec::len) != Some(1)
            || answer["result"]["optimality"]["proven"] != true
        {
            return Err(
                format!("candidate {index} did not receive one complete fixed-domain evaluation: {answer}").into()
            );
        }
        let returned = &returned[0];
        if !same_physical_team(returned, team) {
            return Err(format!("candidate {index}: engine substituted a different leader or member–Snap pair").into());
        }
        let exact = if returned["value"]["payoff"]["exact"].is_object() {
            returned["value"]["payoff"]["exact"].clone()
        } else {
            returned["value"]["exact"].clone()
        };
        if !exact.is_object() {
            return Err(format!("candidate {index} has no exact fraction; refusing a rounded rescore").into());
        }
        rows.push(json!({"index":index,"members":team.members,"snaps":team.snaps,"exact":exact,
            "leader":returned["leader"],"returnedLayout":returned["layout"],"samePhysicalTeam":true,
            "power":returned["power"],"elapsedMs":elapsed_ms,"fixedDomainComplete":true,"globalOptimalityProven":false,
            "value":returned["value"]}));
    }
    let report = json!({"format":"ournotes-search-harness.fixed-labels/1","datasetId":data.sha256,
        "setupMs":setup_ms,"totalMs":total.elapsed().as_secs_f64()*1000.,"rows":rows,
        "scope":"Exact new-engine fixed-team evaluation via five required members, leader slot 2, all five explicit Snap bindings. Global search proof is not implied."});
    fs::write(&args[4], serde_json::to_vec(&report)?)?;
    println!("{}", json!({"output":args[4],"candidates":teams.len(),"setupMs":setup_ms,"totalMs":report["totalMs"]}));
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_request_keeps_goal_and_binds_every_slot_including_empty_snap() {
        let request = serde_json::json!({"format":"ournotes-deck.recommendation-request/2", "goal":{"kind":"battleLive","musicId":100119},
            "constraints":{"noSnaps":false},"k":5,"limits":{"timeLimitMs":1000}});
        let team = Team { members: [1, 2, 3, 4, 5], snaps: [Some(1), None, Some(2), None, None] };
        let fixed = fixed_request(&request, &team).unwrap();
        assert_eq!(fixed["goal"], request["goal"]);
        assert_eq!(fixed["constraints"]["leader"], 3);
        assert_eq!(fixed["constraints"]["bindings"].as_array().unwrap().len(), 5);
        assert_eq!(fixed["constraints"]["bindings"][1], serde_json::json!([2, null]));
        assert_eq!(fixed["limits"]["timeLimitMs"], serde_json::Value::Null);
    }
    #[test]
    fn canonical_layout_reorders_only_whole_member_snap_pairs() {
        let team = Team { members: [84, 87, 83, 62, 61], snaps: [Some(41), Some(88), Some(87), Some(56), Some(62)] };
        let exact_reordered = serde_json::json!({"leader":{"member":83,"snap":87},"layout":{"members":[61,62,83,84,87],"snaps":[62,56,87,41,88]}});
        assert!(same_physical_team(&exact_reordered, &team));
        let snap_changed = serde_json::json!({"leader":{"member":83,"snap":87},"layout":{"members":[61,62,83,84,87],"snaps":[62,56,87,41,89]}});
        assert!(!same_physical_team(&snap_changed, &team));
        let mut pairs_changed = exact_reordered.clone();
        pairs_changed["layout"]["snaps"] = serde_json::json!([56, 62, 87, 41, 88]);
        assert!(!same_physical_team(&pairs_changed, &team));
        let mut leader_changed = exact_reordered.clone();
        leader_changed["leader"] = serde_json::json!({"member":61,"snap":62});
        assert!(!same_physical_team(&leader_changed, &team));
    }
    #[test]
    fn rejects_pre_existing_leader() {
        let request = serde_json::json!({"constraints":{"leader":99}});
        let team = Team { members: [1, 2, 3, 4, 5], snaps: [None; 5] };
        assert!(fixed_request(&request, &team).is_err());
    }
}
