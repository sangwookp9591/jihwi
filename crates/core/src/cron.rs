//! 다섯 칸 cron. 이 컴퓨터의 시간대로 읽는다.

use anyhow::{Context, Result, bail, ensure};
use jiff::{Zoned, civil::Date};

/// 이 날수 안에 때가 오지 않으면 오지 않는 것으로 본다. 2월 29일은 8년까지 벌어진다.
const FAR: usize = 366 * 9;
const DAYS: [&str; 7] = ["일", "월", "화", "수", "목", "금", "토"];

/// 칸마다 맞는 값의 비트
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minute: u64,
    hour: u64,
    day: u64,
    month: u64,
    weekday: u64,
    any_day: bool,
    any_weekday: bool,
}

impl Cron {
    pub fn parse(text: &str) -> Result<Self> {
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            bail!("cron은 `분 시 일 월 요일` 다섯 칸이어야 함: {text}");
        };
        let mut week = field(weekday, 0, 7).context("요일")?;
        // 7도 일요일이다.
        if week & (1 << 7) != 0 {
            week = week & !(1 << 7) | 1;
        }
        let cron = Self {
            minute: field(minute, 0, 59).context("분")?,
            hour: field(hour, 0, 23).context("시")?,
            day: field(day, 1, 31).context("일")?,
            month: field(month, 1, 12).context("월")?,
            weekday: week,
            any_day: day.starts_with('*'),
            any_weekday: weekday.starts_with('*'),
        };
        let start = Date::constant(2024, 1, 1);
        ensure!(
            cron.days(start).next().is_some(),
            "오지 않는 날짜임: {text}"
        );
        Ok(cron)
    }

    fn days(&self, from: Date) -> impl Iterator<Item = Date> {
        let days = std::iter::successors(Some(from), |d| d.tomorrow().ok());
        days.take(FAR).filter(|d| self.on(*d))
    }

    fn on(&self, date: Date) -> bool {
        let has = |bits: u64, value: i8| bits & (1 << value) != 0;
        let day = has(self.day, date.day());
        let weekday = has(self.weekday, date.weekday().to_sunday_zero_offset());
        // 날짜와 요일을 둘 다 정하면 하나만 맞아도 된다. cron의 오랜 규칙이다.
        let right = if self.any_day || self.any_weekday {
            day && weekday
        } else {
            day || weekday
        };
        has(self.month, date.month()) && right
    }

    /// `after`보다 뒤에 처음 오는 때
    pub fn next(&self, after: &Zoned) -> Option<Zoned> {
        for day in self.days(after.date()) {
            // 오늘 이미 지난 시각은 건너뛴다. 서머타임으로 되돌아가는 시간만큼 여유를 둔다.
            let from = if day == after.date() {
                after.hour() - 3
            } else {
                0
            };
            for hour in (from.max(0)..24).filter(|h| self.hour & (1 << h) != 0) {
                for minute in (0..60).filter(|m| self.minute & (1 << m) != 0) {
                    let at = day.at(hour, minute, 0, 0);
                    let at = at.to_zoned(after.time_zone().clone()).ok()?;
                    if at > *after {
                        return Some(at);
                    }
                }
            }
        }
        None
    }

    /// 자주 쓰는 모양은 우리말로, 나머지는 원래 글로
    pub fn describe(text: &str) -> String {
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return text.to_owned();
        };
        if let (Some(every), "*", "*", "*", "*") =
            (minute.strip_prefix("*/"), hour, day, month, weekday)
        {
            return format!("{every}분마다");
        }
        let (Ok(m), "*") = (minute.parse::<u8>(), month) else {
            return text.to_owned();
        };
        if (hour, day, weekday) == ("*", "*", "*") {
            return format!("매시 {m}분");
        }
        let Ok(h) = hour.parse::<u8>() else {
            return text.to_owned();
        };
        let half = if h < 12 { "오전" } else { "오후" };
        let clock = format!("{half} {}:{m:02}", if h % 12 == 0 { 12 } else { h % 12 });
        match (day, weekday) {
            ("*", "*") => format!("매일 {clock}"),
            ("*", "1-5") => format!("평일 {clock}"),
            ("*", days) => {
                let names: Option<Vec<&str>> = days
                    .split(',')
                    .map(|d| Some(DAYS[d.parse::<usize>().ok()? % 7]))
                    .collect();
                match names {
                    Some(names) => format!("매주 {}요일 {clock}", names.join("·")),
                    None => text.to_owned(),
                }
            }
            (day, "*") if day.parse::<u8>().is_ok() => format!("매월 {day}일 {clock}"),
            _ => text.to_owned(),
        }
    }
}

/// 화면에서 눌러 고칠 수 있는 일정. 더 복잡한 cron은 여기로 읽지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Often {
    /// 몇 분마다
    Every(u8),
    /// 고른 요일의 정한 시각. 일요일이 0이다.
    Days {
        days: [bool; 7],
        hour: u8,
        minute: u8,
    },
}

impl Default for Often {
    fn default() -> Self {
        Self::Days {
            days: [true; 7],
            hour: 9,
            minute: 0,
        }
    }
}

impl Often {
    /// 60을 나누어 정각에서 끊기지 않는 간격
    pub const GAPS: [u8; 6] = [5, 10, 15, 20, 30, 60];

    pub fn read(text: &str) -> Option<Self> {
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, "*", "*", weekday] = fields[..] else {
            return None;
        };
        if (hour, weekday) == ("*", "*") {
            let gap = match minute {
                "0" => 60,
                _ => minute.strip_prefix("*/")?.parse().ok()?,
            };
            return Self::GAPS.contains(&gap).then_some(Self::Every(gap));
        }
        let week = Cron::parse(text).ok()?.weekday;
        Some(Self::Days {
            days: std::array::from_fn(|day| week & (1 << day) != 0),
            hour: hour.parse().ok()?,
            minute: minute.parse().ok()?,
        })
    }

    pub fn cron(&self) -> String {
        match self {
            Self::Every(60) => "0 * * * *".into(),
            Self::Every(gap) => format!("*/{gap} * * * *"),
            Self::Days { days, hour, minute } => {
                let on: Vec<String> = (0..7).filter(|d| days[*d]).map(|d| d.to_string()).collect();
                let days = match on.join(",").as_str() {
                    "0,1,2,3,4,5,6" | "" => "*".to_owned(),
                    "1,2,3,4,5" => "1-5".to_owned(),
                    some => some.to_owned(),
                };
                format!("{minute} {hour} * * {days}")
            }
        }
    }
}

fn field(text: &str, low: u32, high: u32) -> Result<u64> {
    let mut bits = 0;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse().context("간격이 숫자가 아님")?),
            None => (part, 1),
        };
        ensure!(step > 0, "간격은 1 이상이어야 함");
        let number = |t: &str| {
            let n: u32 = t.parse().with_context(|| format!("숫자가 아님: {t}"))?;
            ensure!((low..=high).contains(&n), "{low}~{high} 밖의 값: {n}");
            anyhow::Ok(n)
        };
        let (from, to) = match range.split_once('-') {
            _ if range == "*" => (low, high),
            Some((from, to)) => (number(from)?, number(to)?),
            None if part.contains('/') => (number(range)?, high),
            None => (number(range)?, number(range)?),
        };
        ensure!(from <= to, "범위가 거꾸로임: {range}");
        for n in (from..=to).step_by(step) {
            bits |= 1 << n;
        }
    }
    Ok(bits)
}

/// `매일 9:00`, `평일 18:30`, `매주 월,수 9:00`, `매월 1일 9:00`, `30분마다`, `매시`를 cron으로.
/// 다섯 칸 cron도 그대로 받는다.
pub fn from_words(text: &str) -> Option<String> {
    let text = text.trim();
    if Cron::parse(text).is_ok() {
        return Some(text.to_owned());
    }
    if text == "매시" || text == "매시간" {
        return Some("0 * * * *".into());
    }
    if let Some(minutes) = text.strip_suffix("분마다") {
        let n: u32 = minutes.trim().parse().ok()?;
        // 60을 나누지 못하는 간격은 정각에서 끊겨 말한 뜻과 달라진다.
        return (n > 0 && 60 % n == 0).then(|| match n {
            60 => "0 * * * *".into(),
            n => format!("*/{n} * * * *"),
        });
    }
    let (days, clock) = text.rsplit_once(' ')?;
    let (hour, minute) = clock.split_once(':')?;
    let (hour, minute): (u8, u8) = (hour.parse().ok()?, minute.parse().ok()?);
    let half = ["오전", "오후"].into_iter().zip([0, 12]);
    let mut half = half.filter_map(|(word, add)| Some((days.strip_suffix(word)?, add)));
    let (days, hour) = match half.next() {
        Some(_) if !(1..=12).contains(&hour) => return None,
        Some((days, add)) => (days, hour % 12 + add),
        None => (days, hour),
    };
    let days = days.trim();
    let (day, weekday) = match days {
        "매일" => ("*".to_owned(), "*".to_owned()),
        "평일" => ("*".to_owned(), "1-5".to_owned()),
        _ => {
            if let Some(names) = days.strip_prefix("매주") {
                let names = names.replace("요일", "");
                let found: Option<Vec<String>> = names
                    .split([',', '·', ' '])
                    .filter(|n| !n.is_empty())
                    .map(|n| Some(DAYS.iter().position(|d| *d == n)?.to_string()))
                    .collect();
                ("*".to_owned(), found.filter(|f| !f.is_empty())?.join(","))
            } else {
                let day = days.strip_prefix("매월")?.trim().strip_suffix('일')?;
                (day.trim().to_owned(), "*".to_owned())
            }
        }
    };
    let cron = format!("{minute} {hour} {day} * {weekday}");
    Cron::parse(&cron).ok().map(|_| cron)
}
