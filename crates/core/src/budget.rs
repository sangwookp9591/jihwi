//! 구독 한도를 예산 상태로 바꾼다. 지금 속도로 쓰면 초기화될 때까지 버티는지로 정한다.

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub used_percent: f64,
    pub minutes: i64,
    /// 다시 채워지는 시각(Unix 초). 아직 쓰지 않은 창에는 없다.
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Budget {
    pub provider: String,
    /// 한도를 함께 쓰는 모델 묶음
    pub group: String,
    pub windows: Vec<Window>,
    pub reached: bool,
}

/// 뒤로 갈수록 나쁜 상태다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BudgetState {
    Ample,
    Normal,
    Low,
    Exhausted,
    Unknown,
}

impl Budget {
    pub fn unknown(provider: &str, group: &str) -> Self {
        Self {
            provider: provider.into(),
            group: group.into(),
            windows: Vec::new(),
            reached: false,
        }
    }

    /// 여러 창 가운데 가장 나쁜 상태를 따른다.
    pub fn state(&self, now: i64) -> BudgetState {
        if self.reached {
            return BudgetState::Exhausted;
        }
        self.tightest(now)
            .map_or(BudgetState::Unknown, |w| w.state(now))
    }

    /// 상태를 정한 창
    pub fn tightest(&self, now: i64) -> Option<&Window> {
        self.windows.iter().max_by(|a, b| {
            let (sa, sb) = (a.state(now), b.state(now));
            sa.cmp(&sb).then_with(|| {
                if sa == BudgetState::Exhausted {
                    // 둘 다 소진됐으면 리셋이 더 먼 창(주간 리셋)을 기준으로 보여준다.
                    a.resets_at
                        .unwrap_or(0)
                        .cmp(&b.resets_at.unwrap_or(0))
                        .then_with(|| a.minutes.cmp(&b.minutes))
                } else {
                    a.pace(now)
                        .unwrap_or_default()
                        .total_cmp(&b.pace(now).unwrap_or_default())
                        .then_with(|| a.minutes.cmp(&b.minutes))
                }
            })
        })
    }
}

impl Window {
    fn state(&self, now: i64) -> BudgetState {
        let used = self.used_percent;
        if used >= 100.0 {
            return BudgetState::Exhausted;
        }
        match self.pace(now) {
            // 창이 막 열렸을 때는 조금만 써도 빨라 보이므로 30%를 쓰기 전에는 부족으로 보지 않는다.
            Some(pace) if pace > 1.0 && used >= 30.0 => BudgetState::Low,
            Some(pace) if pace > 0.8 => BudgetState::Normal,
            Some(_) => BudgetState::Ample,
            None if used >= 80.0 => BudgetState::Low,
            None if used >= 50.0 => BudgetState::Normal,
            None => BudgetState::Ample,
        }
    }

    /// 사용률을 창에서 지난 시간의 비율로 나눈 값. 1보다 크면 초기화 전에 바닥난다.
    fn pace(&self, now: i64) -> Option<f64> {
        let length = (self.minutes * 60) as f64;
        let elapsed = 1.0 - (self.resets_at? - now) as f64 / length;
        Some(self.used_percent / 100.0 / elapsed.clamp(0.001, 1.0))
    }

    /// `주간 65% 씀, 초기화까지 2일 남음`. 하루가 안 남으면 시간이나 분으로 적는다.
    pub fn describe(&self, now: i64) -> String {
        let name = match self.minutes {
            10_080 => "주간".to_owned(),
            minutes => format!("{}시간", minutes / 60),
        };
        let used = format!("{name} {:.0}% 씀", self.used_percent);
        let Some(left) = self.resets_at.map(|reset| reset - now) else {
            return used;
        };
        let left = match left {
            ..60 => return format!("{used}, 곧 초기화"),
            60..3_600 => format!("{}분", left / 60),
            3_600..86_400 => format!("{}시간", left / 3_600),
            _ => format!("{}일", left / 86_400),
        };
        format!("{used}, 초기화까지 {left} 남음")
    }
}
