//! 구독 한도를 예산 상태로 바꾼다. 기준은 model-routing 스킬의 plans.md 4절을 따른다.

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
        self.windows
            .iter()
            .map(|w| w.state(now))
            .max()
            .unwrap_or(BudgetState::Unknown)
    }
}

impl Window {
    fn state(&self, now: i64) -> BudgetState {
        let used = self.used_percent;
        let pace = self.pace(now);
        if used >= 100.0 {
            BudgetState::Exhausted
        } else if used >= 80.0 || (used >= 30.0 && pace > 1.5) {
            BudgetState::Low
        } else if used >= 50.0 || pace > 1.0 {
            BudgetState::Normal
        } else {
            BudgetState::Ample
        }
    }

    /// 사용률을 창에서 지난 시간의 비율로 나눈 값. 1보다 크면 창이 끝나기 전에 바닥난다.
    fn pace(&self, now: i64) -> f64 {
        let Some(resets_at) = self.resets_at else {
            return 0.0;
        };
        let length = (self.minutes * 60) as f64;
        let elapsed = 1.0 - (resets_at - now) as f64 / length;
        if self.used_percent <= 0.0 {
            0.0
        } else {
            self.used_percent / 100.0 / elapsed.clamp(0.001, 1.0)
        }
    }
}
