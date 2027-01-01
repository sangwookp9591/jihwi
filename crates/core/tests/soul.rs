//! 봇의 성격과 아바타를 파일로 두고 일할 때 함께 보낸다.

use std::{path::PathBuf, process::Command};

use jihwi_core::{
    keeper::{self, Scene},
    soul::{self, SOUL_LIMIT},
    workflow::{Bot, Library},
};

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("jihwi-soul-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn library(&self) -> Library {
        let library = Library::new(self.0.join("home"));
        let bot = Bot {
            id: "qa".into(),
            name: "QA 봇".into(),
            role: "직접 써 봅니다.".into(),
            ..Bot::default()
        };
        library.save_bot(&bot).unwrap();
        library
    }

    /// 옆으로 긴 그림
    fn picture(&self) -> PathBuf {
        let icon = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/Jihwi.icns");
        let made = self.0.join("wide.jpg");
        let done = Command::new("/usr/bin/sips")
            .args(["-s", "format", "jpeg", "-z", "100", "300", icon, "--out"])
            .arg(&made)
            .output()
            .unwrap();
        assert!(done.status.success());
        made
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn only(library: &Library) -> Bot {
    let (mut bots, broken) = library.bots();
    assert!(broken.is_empty(), "{broken:?}");
    bots.remove(0)
}

#[test]
fn a_soul_is_a_file_and_goes_with_every_job() {
    let home = Home::new("file");
    let library = home.library();
    let plain = only(&library);
    assert!(!keeper::job(&plain, "", "써 보기", "").contains("당신의 성격"));

    library
        .save_soul("qa", "# 성격\n- **의심 많은** 첫 손님\n")
        .unwrap();
    let bot = only(&library);
    assert_eq!(soul::tagline(&bot).as_deref(), Some("의심 많은 첫 손님"));
    for prompt in [
        keeper::job(&bot, "", "써 보기", ""),
        keeper::prompt(&bot, "", &Scene::default()),
        keeper::role(&bot, ""),
    ] {
        assert!(prompt.contains("의심 많은"), "{prompt}");
        assert!(prompt.contains("완료 기준, 권한"), "{prompt}");
    }

    // 이름만 바꿔 저장해도 편집기로 고친 성격을 덮지 않는다.
    let before = library.stamp();
    std::fs::write(library.soul_file("qa"), "느긋한 손님\n").unwrap();
    assert_ne!(library.stamp(), before);
    library.save_bot(&bot).unwrap();
    assert_eq!(only(&library).soul, "느긋한 손님");

    assert!(
        library
            .save_soul("qa", &"가".repeat(SOUL_LIMIT + 1))
            .is_err()
    );
    assert!(library.save_soul("../qa", "밖").is_err());
    library.save_soul("qa", " ").unwrap();
    assert_eq!(only(&library), plain);
}

#[test]
fn a_picture_is_cut_to_a_square_and_replaced() {
    let home = Home::new("picture");
    let library = home.library();
    let picture = home.picture();
    library.set_avatar("qa", &picture).unwrap();
    let first = only(&library).avatar.unwrap();
    let size = Command::new("/usr/bin/sips")
        .args(["-g", "pixelWidth", "-g", "pixelHeight"])
        .arg(&first)
        .output()
        .unwrap();
    let size = String::from_utf8(size.stdout).unwrap();
    assert_eq!(size.matches(": 256").count(), 2, "{size}");

    // 그림이 아닌 파일을 고르면 쓰던 것을 그대로 둔다.
    let text = home.0.join("note.txt");
    std::fs::write(&text, "그림 아님").unwrap();
    assert!(library.set_avatar("qa", &text).is_err());
    assert_eq!(only(&library).avatar.as_ref(), Some(&first));

    library.set_avatar("qa", &picture).unwrap();
    let second = only(&library).avatar.unwrap();
    assert_ne!(first, second, "이름이 같으면 화면이 옛 그림을 보여 준다");
    assert!(!first.exists());

    library.remove_bot("qa").unwrap();
    assert!(!second.exists() && !second.parent().unwrap().exists());
    assert!(picture.exists());
}
