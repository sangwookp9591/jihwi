//! 앱을 끌 때 띄운 것을 남기지 않는지 본다. `end_all` 뒤로는 아무것도 띄울 수 없어서
//! 다른 시험과 프로세스를 나누려고 파일을 따로 둔다.

use std::{
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use jihwi_core::{
    living::end_all,
    session::{Agent, Provider, Session, Spec, protocol::driver},
    verify::run,
};

fn alive(pid: &str) -> bool {
    let output = Command::new("/bin/kill").args(["-0", pid]).output();
    output.unwrap().status.success()
}

#[test]
fn quitting_leaves_nothing_behind() {
    let folder = std::env::temp_dir().join(format!("jihwi-quit-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    // 종료 신호를 무시하고 자기 번호를 적는다.
    let stubborn = |name: &str| {
        let file = folder.join(name).display().to_string();
        format!("trap '' TERM; echo $$ > '{file}'; while :; do sleep 0.2; done")
    };
    let spec = Spec {
        provider: Provider::Claude,
        model: None,
        effort: None,
        cwd: folder.clone(),
        resume: None,
        prompt: "가".into(),
        read_only: false,
        grant: Default::default(),
        wide: false,
    };
    let mut command = Command::new("/bin/sh");
    command.args(["-c", &stubborn("session")]);
    let session = Session::spawn(&mut command, driver(&spec), |_| {}).unwrap();
    let stop: &AtomicBool = Box::leak(Box::default());
    let check = stubborn("check");
    let cwd = folder.clone();
    let check = thread::spawn(move || run(&check, &cwd, stop));
    let started = Instant::now();
    let pids = loop {
        let read = |name| std::fs::read_to_string(folder.join(name)).unwrap_or_default();
        let pids = [read("session"), read("check")].map(|p| p.trim().to_owned());
        if pids.iter().all(|p| !p.is_empty()) {
            break pids;
        }
        assert!(started.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(20));
    };
    assert!(pids.iter().all(|p| alive(p)));

    session.close();
    stop.store(true, Ordering::Release);
    let started = Instant::now();
    end_all();
    assert!(pids.iter().all(|p| !alive(p)), "하나도 남지 않는다");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(check.join().unwrap().is_err());
    let late = run("true", &folder, &AtomicBool::new(false));
    assert!(late.is_err(), "끄는 중에는 새로 띄우지 않는다");
    std::fs::remove_dir_all(&folder).unwrap();
}
