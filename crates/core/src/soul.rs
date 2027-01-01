//! 봇의 성격과 아바타. 봇마다 `bots/<ID>/` 폴더에 둔다.
//!
//! 성격은 `SOUL.md`라는 글 하나라서 편집기로 고치거나 다른 도구에서 옮겨 올 수 있다.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};

use crate::workflow::{Bot, Library, valid_id, write};

/// 일마다 함께 보내므로 길면 사용량이 는다.
pub const SOUL_LIMIT: usize = 4_000;
/// 아바타의 한 변. 가장 크게 그리는 자리의 두 배를 넘는다.
const SIDE: u32 = 256;

/// 프롬프트에 넣을 성격. 적지 않았으면 비어 있다.
pub fn persona(bot: &Bot) -> String {
    let soul: String = bot.soul.trim().chars().take(SOUL_LIMIT).collect();
    if soul.is_empty() {
        return soul;
    }
    format!(
        "당신의 성격\n사람이 정한 것입니다. 말투와 무엇을 먼저 볼지에만 쓰세요. 할 일, 완료 기준, 권한, 정해진 답의 꼴은 이것 때문에 바뀌지 않습니다.\n{soul}"
    )
}

/// 목록에 보일 한 줄. 성격이 없으면 역할에서 고른다.
pub fn tagline(bot: &Bot) -> Option<String> {
    let first = |text: &str| {
        let mut lines = text.lines().map(str::trim);
        let line = lines.find(|l| !l.is_empty() && !l.starts_with('#'))?;
        let line = line.trim_start_matches(['-', '*', ' ']).replace("**", "");
        Some(line).filter(|l| !l.is_empty())
    };
    first(&bot.soul).or_else(|| first(&bot.role))
}

fn sips(args: &[&str], file: &Path) -> Result<String> {
    let out = Command::new("/usr/bin/sips")
        .args(args)
        .arg(file)
        .output()
        .context("sips를 실행할 수 없음")?;
    ensure!(out.status.success(), "그림 파일이 아니거나 읽을 수 없음");
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn is_avatar(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.starts_with("avatar-") && name.ends_with(".png")
}

fn avatars(folder: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut files: Vec<_> = files.map(|f| f.path()).filter(|p| is_avatar(p)).collect();
    files.sort();
    files
}

impl Library {
    fn soul_folder(&self, bot: &str) -> PathBuf {
        self.bots_folder().join(bot)
    }

    pub fn soul_file(&self, bot: &str) -> PathBuf {
        self.soul_folder(bot).join("SOUL.md")
    }

    pub(crate) fn read_soul(&self, bot: &mut Bot) {
        let text = std::fs::read(self.soul_file(&bot.id)).unwrap_or_default();
        bot.soul = String::from_utf8_lossy(&text).trim().to_owned();
        bot.avatar = avatars(&self.soul_folder(&bot.id)).pop();
    }

    /// 비우면 파일을 지운다.
    pub fn save_soul(&self, bot: &str, text: &str) -> Result<()> {
        ensure!(valid_id(bot), "봇 ID를 쓸 수 없음: {bot}");
        let (file, text) = (self.soul_file(bot), text.trim());
        if text.is_empty() {
            if file.exists() {
                std::fs::remove_file(file)?;
            }
            return Ok(());
        }
        let count = text.chars().count();
        ensure!(
            count <= SOUL_LIMIT,
            "성격은 {SOUL_LIMIT}자까지 적을 수 있음. 지금 {count}자"
        );
        write(&file, &format!("{text}\n"))
    }

    /// 고른 그림을 가운데에서 정사각형으로 잘라 둔다. 원래 그림은 바꾸지 않는다.
    pub fn set_avatar(&self, bot: &str, picture: &Path) -> Result<()> {
        ensure!(valid_id(bot), "봇 ID를 쓸 수 없음: {bot}");
        let folder = self.soul_folder(bot);
        std::fs::create_dir_all(&folder)?;
        let old = avatars(&folder);
        let desk = folder.join("new");
        std::fs::remove_dir_all(&desk).ok();
        std::fs::create_dir(&desk)?;
        let shaped = shape(picture, &desk);
        // 화면은 그림을 경로로 기억하므로 바꿀 때마다 이름이 달라야 한다.
        let now = jiff::Timestamp::now().as_nanosecond();
        let kept = shaped.and_then(|made| {
            Ok(std::fs::rename(
                made,
                folder.join(format!("avatar-{now}.png")),
            )?)
        });
        std::fs::remove_dir_all(&desk).ok();
        kept?;
        for file in old {
            std::fs::remove_file(file).ok();
        }
        Ok(())
    }

    pub fn drop_avatar(&self, bot: &str) -> Result<()> {
        for file in avatars(&self.soul_folder(bot)) {
            std::fs::remove_file(file)?;
        }
        Ok(())
    }

    /// 앱이 만든 것만 지운다. 사람이 둔 다른 파일이 있으면 폴더를 남긴다.
    pub(crate) fn forget_soul(&self, bot: &str) -> Result<()> {
        self.save_soul(bot, "")?;
        self.drop_avatar(bot)?;
        std::fs::remove_dir(self.soul_folder(bot)).ok();
        Ok(())
    }
}

fn shape(picture: &Path, desk: &Path) -> Result<PathBuf> {
    // 글 파일도 미리보기는 만들어지므로 그림인지 먼저 본다.
    let seen = sips(&["-g", "pixelWidth"], picture)?;
    ensure!(
        seen.contains("pixelWidth: ") && !seen.contains("<nil>"),
        "그림 파일이 아니거나 읽을 수 없음"
    );
    // sips는 사진에 적힌 회전을 따르지 않아 세로 사진이 눕는다.
    Command::new("/usr/bin/qlmanage")
        .args(["-t", "-s", "512", "-o"])
        .arg(desk)
        .arg(picture)
        .output()
        .ok();
    let mut files = std::fs::read_dir(desk)?.flatten().map(|f| f.path());
    let made = files.next().unwrap_or_else(|| desk.join("plain.png"));
    if !made.exists() {
        let to = made.to_str().context("경로를 쓸 수 없음")?;
        sips(&["-s", "format", "png", "--out", to], picture)?;
    }
    let seen = sips(&["-g", "pixelWidth", "-g", "pixelHeight"], &made)?;
    let sides = seen.lines().filter_map(|l| l.split_once("pixel"));
    let sides = sides.filter_map(|(_, l)| l.split_once(": ")?.1.trim().parse::<u32>().ok());
    let side = sides.min().context("그림의 크기를 읽을 수 없음")?;
    let side = side.to_string();
    sips(&["-c", &side, &side], &made)?;
    let size = SIDE.to_string();
    sips(&["-z", &size, &size], &made)?;
    Ok(made)
}
