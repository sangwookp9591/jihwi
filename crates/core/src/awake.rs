//! 세션이 일하는 동안 Mac이 저절로 잠들지 않게 한다. 화면은 꺼질 수 있다.

use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result};

#[derive(Default)]
pub struct Awake(Option<Child>);

impl Awake {
    pub fn set(&mut self, on: bool) -> Result<()> {
        if !on {
            self.release();
            return Ok(());
        }
        // 밖에서 꺼졌으면 다시 띄운다.
        if let Some(child) = &mut self.0
            && matches!(child.try_wait(), Ok(None))
        {
            return Ok(());
        }
        // 앱이 갑자기 꺼져도 함께 끝나게 앱의 PID를 지켜보게 한다.
        let child = Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &std::process::id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("잠들지 않게 할 수 없음")?;
        self.0 = Some(child);
        Ok(())
    }

    pub fn pid(&self) -> Option<u32> {
        self.0.as_ref().map(Child::id)
    }

    fn release(&mut self) {
        if let Some(mut child) = self.0.take() {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn holding(pid: u32) -> bool {
        let list = Command::new("pmset")
            .args(["-g", "assertions"])
            .output()
            .unwrap();
        let list = String::from_utf8_lossy(&list.stdout).into_owned();
        list.lines()
            .any(|l| l.contains(&format!("pid {pid}(")) && l.contains("PreventUserIdleSystemSleep"))
    }

    #[test]
    fn holds_sleep_only_while_on() {
        let mut awake = Awake::default();
        awake.set(true).unwrap();
        let pid = awake.pid().unwrap();
        awake.set(true).unwrap();
        assert_eq!(awake.pid(), Some(pid), "하나만 띄운다");
        let held = (0..50).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            holding(pid)
        });
        assert!(held);
        awake.set(false).unwrap();
        assert_eq!(awake.pid(), None);
        assert!(!holding(pid));
    }
}
