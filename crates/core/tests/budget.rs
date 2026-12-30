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
fn state_depends_on_lasting_until_the_reset() {
    assert_eq!(state(vec![window(50.0, 0.9)]), Ample);
    assert_eq!(state(vec![window(49.0, 0.6)]), Normal);
    assert_eq!(state(vec![window(20.0, 0.1)]), Normal); // 적게 썼지만 속도가 빠르다
    assert_eq!(state(vec![window(30.0, 0.1)]), Low);
    assert_eq!(
        state(vec![window(85.0, 0.9)]),
        Normal,
        "곧 초기화되면 버틴다"
    );
    assert_eq!(
        state(vec![window(85.0, 0.5)]),
        Low,
        "초기화가 멀면 모자란다"
    );
    assert_eq!(state(vec![window(100.0, 0.9)]), Exhausted);
}

#[test]
fn worst_window_wins_and_missing_limits_are_unknown() {
    assert_eq!(state(vec![window(5.0, 0.5), window(85.0, 0.7)]), Low);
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
        budgets[0].windows,
        [Window {
            used_percent: 75.0,
            minutes: WEEK,
            resets_at: Some(NOW)
        }]
    );
    assert_eq!(budgets[0].tightest(NOW), Some(&budgets[0].windows[0]));
    assert!(agy::parse_budgets(&json!({"status": "ERROR"})).is_err());
}

#[test]
fn agy_tracks_weekly_reset_unless_five_hour_is_exhausted() {
    let at = |t: &str| t.parse::<jiff::Timestamp>().unwrap().as_second();
    let now = at("2027-01-10T08:00:00Z");

    // 5시간 창이 더 빠르고 사용량이 많아도 소진 전에는 주간 창을 기준으로 본다.
    let budgets = agy::parse_budgets(&json!({"command": {"data": {"groups": [
        {"name": "Other Models", "buckets": [
            {"window": "weekly", "remaining_fraction": 1.0, "reset_time": "1970-01-01T00:00:00Z"}
        ]},
        {"name": "Gemini Models", "buckets": [
            {"window": "weekly", "remaining_fraction": 0.8, "reset_time": "2027-01-15T08:00:00Z"},
            {"window": "5h", "remaining_fraction": 0.1, "reset_time": "2027-01-10T12:00:00Z"},
            {"window": "weekly", "remaining_fraction": 0.0, "disabled": true, "reset_time": "2027-01-12T08:00:00Z"}
        ]}
    ]}}}))
    .unwrap();
    assert_eq!(budgets[0].group, "Gemini Models");
    assert_eq!(budgets[1].windows[0].resets_at, None);
    assert_eq!(budgets[0].windows.len(), 1);
    assert_eq!(budgets[0].tightest(now).unwrap().minutes, WEEK);
    assert_eq!(
        budgets[0].tightest(now).unwrap().resets_at,
        Some(at("2027-01-15T08:00:00Z"))
    );

    // 5시간 창만 100% 소진됐을 때는 Exhausted를 알린다.
    let exhausted_5h = agy::parse_budgets(&json!({"command": {"data": {"groups": [
        {"name": "Gemini Models", "buckets": [
            {"window": "weekly", "remaining_fraction": 0.8, "reset_time": "2027-01-15T08:00:00Z"},
            {"window": "5h", "remaining_fraction": 0.0, "reset_time": "2027-01-10T12:00:00Z"}
        ]}
    ]}}}))
    .unwrap();
    assert_eq!(exhausted_5h[0].state(now), Exhausted);
    assert_eq!(exhausted_5h[0].tightest(now).unwrap().minutes, 300);

    // 둘 다 100% 소진됐을 때는 리셋이 더 먼 주간 창을 보여준다.
    let both_exhausted = agy::parse_budgets(&json!({"command": {"data": {"groups": [
        {"name": "Gemini Models", "buckets": [
            {"window": "weekly", "remaining_fraction": 0.0, "reset_time": "2027-01-15T08:00:00Z"},
            {"window": "5h", "remaining_fraction": 0.0, "reset_time": "2027-01-10T12:00:00Z"}
        ]}
    ]}}}))
    .unwrap();
    assert_eq!(both_exhausted[0].state(now), Exhausted);
    assert_eq!(both_exhausted[0].tightest(now).unwrap().minutes, WEEK);

    // 주간 창이 아예 없으면 5시간 창을 그대로 쓴다.
    let only_5h = agy::parse_budgets(&json!({"command": {"data": {"groups": [
        {"name": "Gemini Models", "buckets": [
            {"window": "5h", "remaining_fraction": 0.5, "reset_time": "2027-01-10T12:00:00Z"}
        ]}
    ]}}}))
    .unwrap();
    assert_eq!(only_5h[0].tightest(now).unwrap().minutes, 300);
}

#[test]
fn tightest_prefers_longer_window_on_tie() {
    let budget = Budget {
        windows: vec![
            Window {
                used_percent: 0.0,
                minutes: WEEK,
                resets_at: Some(NOW + 86_400),
            },
            Window {
                used_percent: 0.0,
                minutes: 300,
                resets_at: Some(NOW + 3_600),
            },
        ],
        ..Budget::unknown("p", "g")
    };
    assert_eq!(budget.tightest(NOW).unwrap().minutes, WEEK);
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

#[test]
fn a_claude_reset_may_carry_its_year() {
    let budgets = claude::parse_budgets(
        "Current session: 14% used · 3h 2m of 5h · resets Dec 30 at 9:30pm (Asia/Seoul)\n\
         Current week (all models): 4% used · day 1 of 7 · resets Jan 6, 2027 at 4pm (Asia/Seoul)\n\
         Current week (Fable): 0% used · resets Jan 6, 2027 at 4:30pm (Asia/Seoul)\n",
        "2026-12-30T10:32:00Z".parse().unwrap(),
    )
    .unwrap();
    let at = |t: &str| Some(t.parse::<jiff::Timestamp>().unwrap().as_second());
    let resets: Vec<_> = budgets
        .iter()
        .flat_map(|b| &b.windows)
        .map(|w| w.resets_at)
        .collect();
    assert_eq!(
        resets,
        [
            at("2026-12-30T12:30:00Z"),
            at("2027-01-06T07:00:00Z"),
            at("2027-01-06T07:30:00Z")
        ]
    );
}

#[test]
fn time_left_until_reset_is_written_out() {
    let at = |t: &str| t.parse::<jiff::Timestamp>().unwrap().as_second();
    let window = Window {
        used_percent: 64.6,
        minutes: WEEK,
        resets_at: Some(at("2027-01-02T07:00:00Z")),
    };
    let text = window.describe(at("2026-12-31T03:00:00Z"));
    assert_eq!(text, "주간 65% 씀, 초기화까지 2일 남음");
    let text = window.describe(at("2027-01-02T01:00:00Z"));
    assert_eq!(text, "주간 65% 씀, 초기화까지 6시간 남음");
    let text = window.describe(at("2027-01-02T06:40:00Z"));
    assert_eq!(text, "주간 65% 씀, 초기화까지 20분 남음");
    let text = window.describe(at("2027-01-02T07:00:00Z"));
    assert_eq!(text, "주간 65% 씀, 곧 초기화");
}
