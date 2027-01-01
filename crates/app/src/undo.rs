//! 합친 뒤 원래 폴더에서 한 번 더 확인하고, 실패하면 되돌릴지 묻는다.
//! 세션을 끝냈지만 합치지 않은 작업도 여기서 잇거나 지운다.

use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use gpui::{Context, Window, prelude::*};
use jihwi_core::{
    graph::Node,
    run::Proof,
    session::State,
    settings::Landed,
    worktree::{Joined, Repo},
};

use crate::{
    alert::Alert,
    flow_edit::Act,
    flows::Gone,
    ground::Land,
    view::Jihwi,
    work::{Confirm, Mode},
};

/// 합치고, 합친 커밋이 생겼으면 함께 돌려준다.
pub(crate) fn joining<T>(repo: &Repo, merge: impl FnOnce() -> T) -> (T, Option<Joined>) {
    let before = repo.head();
    let merged = merge();
    let joined = before.ok().and_then(|before| repo.joined(&before));
    (merged, joined)
}

impl Jihwi {
    /// 합친 결과를 원래 폴더에서 확인할 것으로 적어 둔다. 앱이 꺼져도 다시 켜면 이어서 확인한다.
    pub(crate) fn keep_landed(
        &mut self,
        joined: Option<Joined>,
        title: String,
        command: Option<String>,
        folder: Option<PathBuf>,
    ) {
        let (Some(joined), Some(command)) = (joined, command) else {
            return;
        };
        let mut settings = self.works.settings.clone();
        settings.landed.push(Landed {
            joined,
            title,
            command,
            folder,
            why: None,
        });
        self.store(settings);
    }

    fn change_landed(&mut self, change: impl FnOnce(&mut Vec<Landed>)) {
        let mut settings = self.works.settings.clone();
        change(&mut settings.landed);
        self.store(settings);
    }

    pub(crate) fn landed_at(&self, commit: &str) -> Option<&Landed> {
        let mut landed = self.works.settings.landed.iter();
        landed.find(|l| l.joined.commit == commit)
    }

    /// 되돌릴지 사람이 정할 것
    pub(crate) fn waiting_undos(&self) -> Vec<String> {
        let landed = self.works.settings.landed.iter();
        let failed = landed.filter(|l| l.why.is_some());
        failed.map(|l| l.joined.commit.clone()).collect()
    }

    /// 이 저장소에서 합친 결과를 확인하거나 되돌리는 중인지
    pub(crate) fn settling(&self, top: &Path) -> bool {
        self.grounds.settling.as_deref() == Some(top)
    }

    /// 합친 뒤 아직 통과하지 못한 저장소인지. 앱은 여기에 더 합치지 않는다.
    pub(crate) fn unsettled(&self, top: &Path) -> bool {
        let mut landed = self.works.settings.landed.iter();
        landed.any(|l| l.joined.top == top)
    }

    /// 합친 것을 하나씩 원래 폴더에서 확인한다.
    pub(crate) fn watch_landed(&mut self, cx: &mut Context<Self>) {
        if self.grounds.settling.is_some() || self.grounds.landing.is_some() || self.runs.busy {
            return;
        }
        let gone = |l: &Landed| !l.joined.top.is_dir();
        if self.works.settings.landed.iter().any(gone) {
            self.change_landed(|landed| landed.retain(|l| !gone(l)));
        }
        let mut waiting = self.works.settings.landed.iter();
        // 다른 세션이 고치는 중이면 그 탓에 실패할 수 있어 끝난 뒤에 본다.
        let next = waiting.find(|l| l.why.is_none() && self.busy_in(&l.joined.top).is_none());
        let Some(next) = next.cloned() else {
            return;
        };
        self.grounds.settling = Some(next.joined.top.clone());
        let (run, job) = (self.run.clone(), next.clone());
        cx.spawn(async move |this, cx| {
            let why = cx
                .background_spawn(async move {
                    let folder = job.joined.folder();
                    let why = match run(&job.command, &folder, &AtomicBool::new(false)) {
                        Ok(outcome) if outcome.passed() => return None,
                        Ok(outcome) => outcome.evidence(&job.command),
                        Err(e) => format!("명령을 실행하지 못함. {e:#}"),
                    };
                    let doubts = job.joined.doubts();
                    Some(match doubts.is_empty() {
                        true => why,
                        false => format!("다른 탓일 수 있음: {}\n\n{why}", doubts.join(", ")),
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                this.grounds.settling = None;
                this.checked(&next, why, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn checked(&mut self, landed: &Landed, why: Option<String>, cx: &mut Context<Self>) {
        let commit = &landed.joined.commit;
        let top = &landed.joined.top;
        let detail = why.clone();
        let detail = detail.unwrap_or_else(|| format!("$ {}\n통과", landed.command));
        let kind = "합친 폴더에서 완료 명령";
        let proof = Proof::now(&landed.title, "", kind, why.is_none(), detail);
        if let Err(e) = self.runs.prove(&proof) {
            let why = format!("확인 기록을 남기지 못함. {e:#}");
            self.works.warning = Some(Alert::failed(why));
        }
        let Some(why) = why else {
            // 지금 통과하면 그 전에 합친 것도 괜찮다.
            self.change_landed(|all| all.retain(|l| l.joined.top != *top));
            return;
        };
        let mut before = self.works.settings.landed.iter();
        if before.any(|l| l.joined.top == *top && l.joined.commit != *commit && l.why.is_some()) {
            // 이미 실패하던 폴더라 이 합치기 탓이라고 할 수 없다.
            self.change_landed(|all| all.retain(|l| l.joined.commit != *commit));
            self.works.warning = Some("합친 폴더가 앞에서부터 실패하고 있음".into());
            return;
        }
        self.change_landed(|all| {
            if let Some(kept) = all.iter_mut().find(|l| l.joined.commit == *commit) {
                kept.why = Some(why);
            }
        });
        let body = "합친 뒤 완료 명령이 실패함. 되돌릴지 정해 주세요";
        self.works.warning = Some(Alert::failed(format!("{}: {body}", landed.title)));
        self.tell_person(commit, landed.title.clone(), body.into(), cx);
    }

    pub(crate) fn leave_landed(&mut self, commit: &str) {
        self.change_landed(|all| all.retain(|l| l.joined.commit != commit));
    }

    pub(crate) fn recheck_landed(&mut self, commit: &str, cx: &mut Context<Self>) {
        self.change_landed(|all| {
            if let Some(kept) = all.iter_mut().find(|l| l.joined.commit == commit) {
                kept.why = None;
            }
        });
        self.works.warning = Some(Alert::info("합친 폴더에서 완료 명령을 다시 실행함"));
        self.watch_landed(cx);
    }

    /// 이 worktree에서 일하는 세션
    fn node_in(&self, folder: &Path) -> Option<&Node> {
        let mut nodes = self.layout.nodes.iter().map(|n| &n.node);
        nodes.find(|n| {
            n.cwd
                .as_ref()
                .is_some_and(|c| Path::new(c).starts_with(folder))
        })
    }

    /// 되돌린 뒤 고치게 할 수 있는 세션
    pub(crate) fn fixer(&self, landed: &Landed) -> Option<String> {
        let node = self.node_in(landed.folder.as_ref()?)?;
        let record = self.record(&node.address)?;
        (record.state == State::Idle).then(|| node.address.clone())
    }

    /// 합친 것을 되돌린다. `fix`면 작업한 세션에 실패한 결과를 보내 고치게 한다.
    pub(crate) fn undo_landed(&mut self, commit: &str, fix: bool, cx: &mut Context<Self>) {
        let Some(landed) = self.landed_at(commit).cloned() else {
            return;
        };
        let top = landed.joined.top.clone();
        if self.grounds.settling.is_some() || self.grounds.landing.is_some() || self.runs.busy {
            self.works.warning = Some("합치거나 확인하는 중. 끝난 뒤에 다시".into());
            return;
        }
        if let Some((_, name)) = self.busy_in(&top) {
            let why = format!("‘{name}’ 세션이 그 폴더에서 일하는 중. 끝난 뒤에 다시");
            self.works.warning = Some(why.into());
            return;
        }
        let fixer = fix.then(|| self.fixer(&landed)).flatten();
        // 일하는 중인 worktree는 건드리지 않는다.
        let resting = |folder: &PathBuf| {
            folder.is_dir() && self.node_in(folder).is_none_or(|n| self.rested(n))
        };
        let folder = landed.folder.clone().filter(resting);
        self.grounds.settling = Some(top);
        self.works.warning = Some(Alert::info("합친 것을 되돌리는 중"));
        let place = self.runs.grounds().join("landing").join("undo");
        let joined = landed.joined.clone();
        cx.spawn(async move |this, cx| {
            let undone = cx
                .background_spawn(async move {
                    let undo = joined.undo(&place)?;
                    let revived = folder.map(|f| joined.revive(&f, &undo));
                    anyhow::Ok((undo, revived.is_some_and(|r| r.is_ok())))
                })
                .await;
            this.update(cx, |this, cx| {
                this.grounds.settling = None;
                match undone {
                    Ok((undo, revived)) => {
                        this.leave_landed(&landed.joined.commit);
                        this.works.warning = Some(Alert::info(format!("되돌림: {}", landed.title)));
                        if let Some(address) = fixer {
                            let text = fix_text(&landed, &undo, revived);
                            this.send_back(&address, "합친 뒤 실패해 돌려보냄", &text, cx);
                        } else if landed.folder.is_some() && !revived {
                            let short: String = undo.chars().take(8).collect();
                            this.works.warning = Some(
                                format!(
                                    "되돌림. 작업 폴더에는 되살리지 못해, 다시 합치려면 그 폴더에서 {short} 커밋을 되돌려야 함"
                                )
                                .into(),
                            );
                        }
                    }
                    Err(e) => {
                        this.works.warning = Some(Alert::failed(format!("되돌리지 못함. {e:#}")));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // 세션을 끝냈지만 남은 작업

    /// 남은 worktree에서 새 세션으로 이어서 한다.
    pub(crate) fn carry_on(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(land) = self.land_at(folder) else {
            return;
        };
        let inside = folder.join(&land.home.prefix);
        let place = if inside.is_dir() {
            inside.components().collect()
        } else {
            folder.to_owned()
        };
        let text = clash_text(land).unwrap_or_default();
        self.works.mode = Mode::Compose;
        self.method_next = None;
        self.bot_next = None;
        self.place_next = Some(place);
        self.clear_input(window, cx);
        self.type_text(&text, window, cx);
        cx.notify();
    }

    pub(crate) fn ask_discard(
        &mut self,
        folder: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(land) = self.land_at(folder) else {
            return;
        };
        self.works.mode = Mode::Confirm(Confirm {
            title: format!("남은 작업 지우기: {}", self.land_name(land)),
            detail: vec![
                land.stat.clone(),
                "작업용 폴더와 브랜치, 합치지 않은 변경을 지웁니다. 되돌릴 수 없습니다.".into(),
                "원래 폴더와 대화 기록은 그대로입니다.".into(),
            ],
            word: Some("삭제"),
            act: Some(Act::Remove(Gone::Tree(folder.to_owned()))),
            ..Confirm::default()
        });
        self.clear_input(window, cx);
        cx.notify();
    }

    pub(crate) fn discard_tree(&mut self, folder: &Path, cx: &mut Context<Self>) {
        self.works.mode = Mode::Inbox;
        let Some(land) = self.land_at(folder) else {
            return;
        };
        // 확인하는 사이 그 폴더에서 세션을 시작했을 수 있다.
        if self.node_in(folder).is_some() || self.landing(folder) {
            self.works.warning = Some("이 폴더를 쓰는 세션이 있어 지우지 않음".into());
            return;
        }
        let (home, folder) = (land.home.clone(), folder.to_owned());
        self.grounds.lands.insert(folder.clone(), None);
        cx.spawn(async move |this, cx| {
            let at = folder.clone();
            let gone = cx.background_spawn(async move { home.discard(&at) }).await;
            this.update(cx, |this, cx| {
                this.works.warning = Some(match gone {
                    Ok(()) => Alert::info("남은 작업을 지움"),
                    Err(e) => {
                        // 다음에 다시 보이게 한다.
                        this.grounds.lands.remove(&folder);
                        Alert::failed(format!("지우지 못함. {e:#}"))
                    }
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// 되돌린 뒤 세션에 보낼 글
fn fix_text(landed: &Landed, undo: &str, revived: bool) -> String {
    let why = landed.why.as_deref().unwrap_or_default();
    let state = match revived {
        true => "이 폴더에는 작업이 그대로 살아 있습니다.".to_owned(),
        false => format!(
            "먼저 이 폴더에서 `git merge {undo}`를 실행한 뒤 `git revert {undo}`로 작업을 되살리세요. \
             되살리지 않으면 다시 합칠 때 앞에서 한 작업이 빠집니다."
        ),
    };
    format!(
        "이 작업을 합친 뒤 원래 폴더에서 완료 명령이 실패해 되돌렸습니다.\n{why}\n\n\
         {state} 원인을 찾아 고치고 커밋하세요. 원래 폴더({})에만 있는 설정이나 변경 때문이면 \
         고치지 말고 무엇 때문인지 답에 적으세요. 다른 폴더나 브랜치는 건드리지 마세요. \
         합치는 것은 앱이 다시 합니다.",
        landed.joined.top.display()
    )
}

/// 합치다 막혔을 때 고칠 세션에 보낼 글
pub(crate) fn clash_text(land: &Land) -> Option<String> {
    let clash = land.clash.as_ref()?;
    let onto = land.home.branch.clone().unwrap_or_default();
    let what = match &clash.why[..] {
        "" => format!("{onto}에 합치다 충돌했습니다. {}", clash.reason()),
        why => format!("{onto}에 합친 상태에서 완료 명령이 실패했습니다.\n{why}"),
    };
    Some(format!(
        "이 작업의 결과를 {what}\n\n\
         이 폴더에서 `git merge {}`를 실행해 그사이 들어온 변경을 합치고 고치세요. \
         `git log`와 `git show`로 양쪽이 무엇을 왜 바꿨는지 확인하고 두 변경이 모두 살아 있게 하세요. \
         한쪽을 버려야만 하면 무엇을 왜 버렸는지 답에 적으세요. 다 고치면 커밋하세요. \
         다른 폴더나 브랜치는 건드리지 마세요. 합치는 것은 앱이 다시 합니다.",
        clash.head
    ))
}
