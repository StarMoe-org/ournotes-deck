//! Page-protocol benchmark transport. It never translates account/1 to an OwnedSnapshot.
use ournotes_search::engine::{AnswerProgress, recommend_account_with_seed};
use ournotes_sim::data::DeckData;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    time::{Duration, Instant},
};

fn summary(answer: &Value) -> Value {
    let result = &answer["result"];
    let team = &result["teams"][0];
    let score = [&team["value"]["payoff"]["score"], &team["value"]["score"], &team["power"]]
        .into_iter()
        .find(|value| value.is_number())
        .cloned()
        .unwrap_or(Value::Null);
    json!({"status": answer["status"], "score": score,
        "exact": team["value"]["payoff"]["exact"].as_object().map(|_| team["value"]["payoff"]["exact"].clone())
            .unwrap_or_else(|| team["value"]["exact"].clone()),
        "power": team["power"], "proven": result["optimality"]["proven"].as_bool().unwrap_or(false),
        "exitReason": result["exitReason"], "engineElapsedMs": result["elapsedMs"], "teams": result["teams"].as_array().map_or(0, Vec::len)})
}
fn emit(value: Value) -> io::Result<()> {
    println!("{value}");
    io::stdout().flush()
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    if !(4..=6).contains(&args.len()) {
        return Err("benchmark_page DATA ACCOUNT REQUEST OUTPUT [SEED|-] [PROGRESS_INTERVAL_MS=10]".into());
    }
    let setup = Instant::now();
    let data = DeckData::from_path(&args[0])?;
    let account = fs::read_to_string(&args[1])?;
    let request = fs::read_to_string(&args[2])?;
    let seed = match args.get(4).map(String::as_str) {
        None | Some("-") => None,
        Some(path) => Some(fs::read_to_string(path)?),
    };
    let interval = args.get(5).map(|s| s.parse::<u64>()).transpose()?.unwrap_or(10);
    emit(json!({"type":"ready","setupMs":setup.elapsed().as_secs_f64()*1000.,"datasetId":data.sha256,
        "arch":env::consts::ARCH,"transport":"account/1+recommendation-request/2","seeded":seed.is_some()}))?;
    let started = Instant::now();
    let mut report = |answer: &ournotes_search::engine::Answer| {
        let at_ms = started.elapsed().as_secs_f64() * 1000.;
        if let Ok(value) = serde_json::to_value(answer) {
            let _ = emit(json!({"type":"progress","atMs":at_ms,"summary":summary(&value)}));
        }
    };
    let answer = recommend_account_with_seed(
        &data,
        &account,
        &request,
        Some(AnswerProgress { interval: Duration::from_millis(interval), report: &mut report }),
        seed.as_deref(),
    );
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
    let value = serde_json::to_value(&answer)?;
    fs::write(&args[3], serde_json::to_vec(&value)?)?;
    emit(json!({"type":"done","elapsedMs":elapsed_ms,"summary":summary(&value)}))?;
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
    fn progress_never_promotes_an_unproved_incumbent() {
        let value = serde_json::json!({"status":"ok", "result":{"optimality":{"proven":false},
            "exitReason":"timeLimit", "teams":[{"power":123,"value":{"score":987,"exact":{"numerator":"1975","denominator":"2"}}}]}});
        let out = summary(&value);
        assert_eq!(out["proven"], false);
        assert_eq!(out["score"], 987);
        assert_eq!(out["exact"]["numerator"], "1975");
    }
    #[test]
    fn invalid_answer_has_no_score_or_proof() {
        let out = summary(&serde_json::json!({"status":"invalid","result":null}));
        assert_eq!(out["status"], "invalid");
        assert_eq!(out["score"], serde_json::Value::Null);
        assert_eq!(out["proven"], false);
    }
}
