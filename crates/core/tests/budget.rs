use jihwi_core::{
    budget::{Budget, BudgetState::*, Window},
    provider::{agy, claude, codex},
};
use serde_json::json;

const WEEK: i64 = 7 * 24 * 60;
const NOW: i64 = 1_800_000_000;

/// `elapsed`는 창에서 지난 시간의 비율이다.
fn window(used_percent: f64, elapsed: f64) -> Window {
    Window {
        used_percent,
        minutes: WEEK,
        resets_at: Some(NOW + ((1.0 - elapsed) * (WEEK * 60) as f64) as i64),
    }
}

fn state(windows: Vec<Window>) -> jihwi_core::budget::BudgetState {
    Budget {
        windows,
        ..Budget::unknown("p", "g")
    }
    .state(NOW)
}

#[test]
fn thresholds_follow_the_routing_rules() {
    assert_eq!(state(vec![window(49.0, 0.6)]), Ample);
    assert_eq!(state(vec![window(50.0, 0.9)]), Normal);
    assert_eq!(state(vec![window(20.0, 0.1)]), Normal); // 적게 썼지만 속도가 빠르다
    assert_eq!(state(vec![window(30.0, 0.1)]), Low);
    assert_eq!(state(vec![window(80.0, 0.9)]), Low);
    assert_eq!(state(vec![window(100.0, 0.9)]), Exhausted);
}

#[test]
fn worst_window_wins_and_missing_limits_are_unknown() {
    assert_eq!(state(vec![window(5.0, 0.5), window(85.0, 0.9)]), Low);
    assert_eq!(state(vec![]), Unknown);
    assert_eq!(
        Budget {
            reached: true,
            ..Budget::unknown("p", "g")
        }
        .state(NOW),
        Exhausted
    );
}

#[test]
fn unused_window_without_reset_time_is_ample() {
    assert_eq!(
        state(vec![Window {
            used_percent: 0.0,
            minutes: 300,
            resets_at: None
        }]),
        Ample
    );
}

#[test]
fn codex_limits_are_parsed() {
    let budget = codex::parse_budget(&json!({"rateLimits": {
        "primary": {"usedPercent": 1, "windowDurationMins": WEEK, "resetsAt": NOW},
        "secondary": null, "rateLimitReachedType": null, "spendControlReached": false}}));
    assert_eq!(
        budget.windows,
        [Window {
            used_percent: 1.0,
            minutes: WEEK,
            resets_at: Some(NOW)
        }]
    );
    assert!(!budget.reached);
}

#[test]
fn agy_limits_are_parsed_per_group() {
    let budgets = agy::parse_budgets(&json!({"command": {"data": {"groups": [
        {"name": "Gemini Models", "buckets": [
            {"window": "weekly", "remaining_fraction": 0.25, "reset_time": "2027-01-15T08:00:00Z"},
            {"window": "5h", "remaining_fraction": 1}]}]}}}))
    .unwrap();
    assert_eq!(
        budgets[0].windows[0],
        Window {
            used_percent: 75.0,
            minutes: WEEK,
            resets_at: Some(NOW)
        }
    );
    assert_eq!(budgets[0].windows[1].resets_at, None);
    assert!(agy::parse_budgets(&json!({"status": "ERROR"})).is_err());
}

#[test]
fn claude_limits_are_parsed_across_the_new_year() {
    let now = "2026-12-31T03:00:00Z".parse().unwrap();
    let budgets = claude::parse_budgets(
        "You are using your subscription\n\n\
         Current session: 15% used · 41m of 5h · resets Dec 31 at 4:30pm (Asia/Seoul)\n\
         Current week (all models): 64% used · day 5 of 7 · resets Jan 2 at 4pm (Asia/Seoul)\n\
         Current week (Fable): 0% used\n",
        now,
    )
    .unwrap();
    let at = |t: &str| Some(t.parse::<jiff::Timestamp>().unwrap().as_second());
    assert_eq!(budgets.len(), 2);
    assert_eq!(
        budgets[0].windows[0],
        Window {
            used_percent: 15.0,
            minutes: 300,
            resets_at: at("2026-12-31T07:30:00Z")
        }
    );
    assert_eq!(
        budgets[0].windows[1],
        Window {
            used_percent: 64.0,
            minutes: WEEK,
            resets_at: at("2027-01-02T07:00:00Z")
        }
    );
    assert_eq!(
        (budgets[1].group.as_str(), budgets[1].windows[0].resets_at),
        ("Fable", None)
    );
    assert!(claude::parse_budgets("형식이 바뀐 글", now).is_err());
}
