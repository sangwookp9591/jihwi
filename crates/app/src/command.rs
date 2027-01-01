//! 모든 조작의 목록. 키 연결, `⌘K` 목록, 하단 안내를 이 표 하나에서 만든다.

use gpui::{Action, App, KeyBinding, actions};

use crate::view::Jihwi;

pub struct Command {
    pub label: &'static str,
    pub key: &'static str,
    pub action: fn() -> Box<dyn Action>,
    /// 지금 쓸 수 있는 조작인지
    pub when: fn(&Jihwi) -> bool,
}

macro_rules! commands {
    ($($action:ident $key:literal $label:literal $when:expr;)*) => {
        actions!(jihwi, [$($action),*]);

        pub const COMMANDS: &[Command] = &[$(Command {
            label: $label,
            key: $key,
            action: || Box::new($action),
            when: $when,
        }),*];

        fn bindings() -> Vec<KeyBinding> {
            vec![$(KeyBinding::new($key, $action, Some("Jihwi"))),*]
        }
    };
}

commands! {
    Open "enter" "자세히" Jihwi::can_open;
    NewWork "cmd-n" "새 작업" Jihwi::browsing;
    PickFolder "cmd-o" "폴더·파일 열기" Jihwi::can_pick_path;
    PickModel "cmd-m" "모델 바꾸기" Jihwi::can_tune;
    PickBranch "cmd-g" "브랜치·워크트리" Jihwi::in_draft;
    PickSite "cmd-shift-g" "실행 위치" Jihwi::in_draft;
    PickMethod "cmd-shift-m" "처리 방식" Jihwi::in_draft;
    MoreOptions "cmd-shift-o" "선택 항목 모두 보기" Jihwi::in_draft;
    PickGrant "cmd-shift-p" "세션 권한 바꾸기" Jihwi::can_tune;
    ToggleChatWide "cmd-shift-f" "채팅 넓게 보기" Jihwi::can_toggle_chat_wide;
    HistoryPrev "alt-up" "이전 보낸 메시지" Jihwi::can_browse_history;
    HistoryNext "alt-down" "다음 보낸 메시지" Jihwi::can_browse_history;
    PlanWork "cmd-p" "작업 단계" Jihwi::can_plan;
    Approve "cmd-y" "허용" Jihwi::can_answer;
    Deny "cmd-shift-y" "거부" Jihwi::can_answer;
    Inbox "cmd-i" "승인" Jihwi::can_open_inbox;
    Proofs "cmd-j" "확인 기록" Jihwi::can_open_proofs;
    Processes "cmd-u" "PC 프로세스" Jihwi::can_open_processes;
    Flows "cmd-r" "워크플로우" Jihwi::can_open_flows;
    Skill "cmd-s" "스킬로 내보내기" Jihwi::can_export_skill;
    Undo "cmd-z" "되돌리기" Jihwi::can_undo;
    Agents "cmd-shift-s" "CLI에서 고치게 연결/해제" Jihwi::can_wire;
    Bot "cmd-b" "전체에 묻기" Jihwi::can_open_bot;
    Crew "cmd-shift-b" "봇 만들기와 관리" Jihwi::can_open_crew;
    Interrupt "cmd-." "하던 일 멈추기" Jihwi::can_interrupt;
    Verify "cmd-t" "완료 확인" Jihwi::can_verify;
    Connect "cmd-l" "결과를 넘길 세션 연결/해제" Jihwi::can_connect;
    TogglePick "cmd-d" "세션 선택/해제" Jihwi::can_toggle_pick;
    SwitchSession "cmd-shift-h" "새 세션으로 인계" Jihwi::can_switch_session;
    Snooze "cmd-shift-l" "나중에 보기" Jihwi::can_snooze;
    Finish "cmd-e" "세션 끝내기" Jihwi::can_finish;
    CleanUp "cmd-shift-e" "끝난 세션 모두 정리" Jihwi::can_clean_up;
    Delete "cmd-backspace" "대화 기록까지 지우기" Jihwi::can_delete;
    NextAttention "tab" "답을 기다리는 세션으로" Jihwi::has_attention;
    Dismiss "escape" "닫기" Jihwi::can_dismiss;
    MoveUp "up" "위로" Jihwi::has_nodes;
    MoveDown "down" "아래로" Jihwi::has_nodes;
    MoveLeft "left" "띄운 쪽으로" Jihwi::can_move_sideways;
    MoveRight "right" "띄운 세션으로" Jihwi::can_move_sideways;
    ZoomIn "cmd-=" "지도 확대" Jihwi::can_zoom_graph;
    ZoomOut "cmd--" "지도 축소" Jihwi::can_zoom_graph;
    ZoomReset "cmd-0" "지도 원래 크기" Jihwi::can_zoom_graph;
    OpenSettings "cmd-," "설정" Jihwi::browsing;
    ShowCommands "cmd-k" "모든 명령" Jihwi::can_show_commands;
    Quit "cmd-q" "Jihwi 끝내기" |_| true;
}

pub fn bind(cx: &mut App) {
    cx.bind_keys(bindings());
    crate::input::bind(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
}

pub fn key_label(key: &str) -> String {
    key.replace("cmd-", "⌘")
        .replace("up", "↑")
        .replace("down", "↓")
        .replace("left", "←")
        .replace("right", "→")
        .replace("enter", "↩")
        .replace("escape", "esc")
        .replace("shift-", "⇧")
        .replace("backspace", "⌫")
        .chars()
        .map(|c| {
            if key.starts_with("cmd-") {
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect()
}
