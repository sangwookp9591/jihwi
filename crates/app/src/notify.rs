//! 다른 일을 하는 사람에게 macOS 알림으로 알린다.
//!
//! 앱 묶음으로 켰을 때만 뜬다. 처음 알릴 때 macOS가 허락할지 한 번 묻는다.

use std::collections::HashSet;

use gpui::{App, Context, SystemNotification};
use jihwi_core::{flowlog::outcome, run::Run};

use crate::view::Jihwi;

/// 이미 알린 실행과 그 상태. 앱을 켰을 때 있던 것은 알리지 않으므로 처음에는 비어 있지 않고 없다.
#[derive(Default)]
pub(crate) struct Told(Option<HashSet<(String, String)>>);

/// 사람이 볼 것이 생겼으면 그 내용
fn news(run: &Run) -> Option<String> {
    let (state, attention) = outcome(run);
    if attention {
        Some(state)
    } else if let Some(watch) = run.watch.as_ref().filter(|_| run.resting()) {
        let ready = watch.ready.then(|| watch.status());
        ready.map(|status| format!("{status}. GitHub에서 확인하세요"))
    } else if run.done() && run.changed() {
        Some("모두 끝남. 바꾼 파일을 확인하고 합치세요".into())
    } else {
        None
    }
}

fn show(tag: &str, title: String, body: String, cx: &App) {
    cx.show_system_notification(SystemNotification {
        tag: tag.to_owned().into(),
        title: title.into(),
        body: body.into(),
        actions: Vec::new(),
    });
}

impl Jihwi {
    /// 워크플로우 화면을 보고 있으면 화면에 나오므로 알리지 않는다.
    pub(crate) fn tell_person(&self, tag: &str, title: String, body: String, cx: &App) {
        if cx.active_window().is_none() || !self.in_flows() {
            show(tag, title, body, cx);
        }
    }

    /// 사람을 기다리거나 끝난 실행을 상태마다 한 번만 알린다.
    pub(crate) fn tell_runs(&mut self, cx: &mut Context<Self>) {
        let found: Vec<_> = self
            .all_runs()
            .filter_map(|r| {
                let origin = r.origin.as_ref()?;
                let title = format!("{} #{}", origin.name, origin.number);
                Some((r.id.clone(), title, news(r)?))
            })
            .collect();
        let now = found.iter().map(|(id, _, news)| (id.clone(), news.clone()));
        let before = self.flows.told.0.replace(now.collect());
        let Some(before) = before else {
            return;
        };
        for (id, title, news) in found {
            if !before.contains(&(id.clone(), news.clone())) {
                self.tell_person(&id, title, news, cx);
            }
        }
    }
}
