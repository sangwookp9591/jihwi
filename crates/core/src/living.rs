//! 앱이 띄운 프로세스 묶음의 명단. 앱이 꺼질 때 하나도 남기지 않으려고 둔다.
//!
//! 세션과 확인 명령은 저마다 스레드에서 끝내는데, 앱이 먼저 꺼지면 그 스레드도 사라진다.

use std::{
    collections::BTreeSet,
    os::unix::process::CommandExt,
    process::{Child, Command},
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use anyhow::{Result, ensure};

use crate::session::signal;

/// 이미 멈추라고 한 것이 스스로 끝나기를 기다리는 시간
const GRACE: Duration = Duration::from_secs(1);
const TERM_LIMIT: Duration = Duration::from_secs(2);
const KILL_LIMIT: Duration = Duration::from_secs(1);

struct Live {
    groups: BTreeSet<u32>,
    closing: bool,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    groups: BTreeSet::new(),
    closing: false,
});
static LEFT: Condvar = Condvar::new();

fn lock() -> MutexGuard<'static, Live> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 버리면 명단에서 빠진다. 프로세스가 끝난 것을 확인한 뒤에 버린다.
pub(crate) struct Living(u32);

impl Drop for Living {
    fn drop(&mut self) {
        lock().groups.remove(&self.0);
        LEFT.notify_all();
    }
}

/// 새 프로세스 묶음으로 띄우고 명단에 넣는다. 앱이 꺼지는 중이면 띄우지 않는다.
pub(crate) fn spawn(command: &mut Command) -> Result<(Child, Living)> {
    // 띄우는 사이에 `end_all`이 명단을 읽으면 빠지므로 잠근 채로 띄운다.
    let mut live = lock();
    ensure!(!live.closing, "앱을 끝내는 중");
    let child = command.process_group(0).spawn()?;
    let group = child.id();
    live.groups.insert(group);
    Ok((child, Living(group)))
}

/// 남은 프로세스가 모두 끝날 때까지 기다린다. 신호를 무시하면 강제로 끝낸다.
/// 앱을 끌 때만 부른다. 그 뒤로는 아무것도 띄우지 못한다.
pub fn end_all() {
    lock().closing = true;
    if wait(GRACE) {
        return;
    }
    for (name, limit) in [("-TERM", TERM_LIMIT), ("-KILL", KILL_LIMIT)] {
        let groups = lock().groups.clone();
        for group in groups {
            signal(group, name);
        }
        if wait(limit) {
            return;
        }
    }
}

/// 시간 안에 명단이 비었는지
fn wait(limit: Duration) -> bool {
    let (live, _) = LEFT
        .wait_timeout_while(lock(), limit, |live| !live.groups.is_empty())
        .unwrap_or_else(PoisonError::into_inner);
    live.groups.is_empty()
}
