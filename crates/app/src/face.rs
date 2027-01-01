//! 봇의 얼굴. 그림을 고르지 않은 봇은 ID로 정한 얼굴과 색을 쓴다.

use gpui::{AnyElement, Context, ObjectFit, PathPromptOptions, div, img, prelude::*, px};
use jihwi_core::graph::Node;

use crate::{
    alert::Alert,
    crew_map::bot_id,
    frame::drawing,
    theme::{Theme, color},
    view::Jihwi,
};

const FACES: [&str; 6] = [
    // 웃는 얼굴
    "M8.5 9.5v1.5M15.5 9.5v1.5M7.5 14.5c1.2 1.8 2.7 2.6 4.5 2.6s3.3-.8 4.5-2.6",
    // 안테나
    "M5 9h14v10H5zM12 9V5M9 13v2M15 13v2M11 4.5h2",
    // 안경
    "M7.7 8.5a2.7 2.7 0 1 0 0 5.4a2.7 2.7 0 0 0 0-5.4M16.3 8.5a2.7 2.7 0 1 0 0 5.4a2.7 2.7 0 0 0 0-5.4M10.4 11.2h3.2M10 17.3h4",
    // 윙크
    "M6.8 10.5h3.2M15.5 9.5v1.8M8.5 15.2c2 1.9 5 1.9 7 0",
    // 고양이
    "M5 10.5V4.5l4 3h6l4-3v6c0 5.2-3 8.5-7 8.5s-7-3.3-7-8.5M9.5 11.5v1M14.5 11.5v1M10.8 15.3l1.2.9 1.2-.9",
    // 헬멧
    "M5.5 15v-3a6.5 6.5 0 0 1 13 0v3zM9 12h6M12 5.5V3.5M9 18.5h6",
];

/// 앱을 다시 켜도 같아야 하므로 표준 해시를 쓰지 않는다.
fn pick(id: &str) -> usize {
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    (hash >> 32) as usize
}

impl Jihwi {
    pub(crate) fn render_avatar(&self, id: &str, size: f32, theme: Theme) -> AnyElement {
        let bot = self.flows.bots.iter().find(|b| b.id == id);
        if let Some(path) = bot.and_then(|b| b.avatar.clone()) {
            return img(path)
                .flex_none()
                .size(px(size))
                .rounded_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element();
        }
        let pick = pick(id);
        // 주황과 빨강은 사람을 기다리거나 실패했다는 뜻이라 쓰지 않는다.
        let hues = [
            theme.message,
            theme.find,
            theme.choose,
            theme.command,
            theme.active,
        ];
        let hue = hues[pick / FACES.len() % hues.len()];
        div()
            .flex_none()
            .size(px(size))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(color(hue).opacity(0.16))
            .child(drawing(FACES[pick % FACES.len()], size * 0.72, hue))
            .into_any_element()
    }

    /// 지도와 목록에서 쓰는 그림. 봇이면 그 봇의 얼굴이다.
    pub(crate) fn render_node_icon(&self, node: &Node, size: f32, theme: Theme) -> AnyElement {
        match bot_id(&node.address) {
            Some(id) => self.render_avatar(id, size, theme),
            None => self.render_icon(&node.agent, size, theme),
        }
    }

    pub(crate) fn find_avatar(&mut self, cx: &mut Context<Self>) {
        let (Some(id), Ok(library)) = (self.crew_bot(), self.flows.library()) else {
            return;
        };
        let library = library.clone();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("아바타로 쓸 그림 선택".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let made = cx.background_spawn(async move { library.set_avatar(&id, &path) });
            let made = made.await;
            this.update(cx, |this, cx| {
                this.works.warning = made
                    .err()
                    .map(|e| Alert::failed(format!("아바타를 바꾸지 못함. {e:#}")));
                this.reload_flows();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn reset_avatar(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.crew_bot() else {
            return;
        };
        if let Err(e) = self.flows.library().and_then(|l| l.drop_avatar(&id)) {
            self.works.warning = Some(Alert::failed(format!("아바타를 지우지 못함. {e:#}")));
        }
        self.reload_flows();
        cx.notify();
    }
}
