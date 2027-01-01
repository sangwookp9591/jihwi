//! 이 컴퓨터의 빌드 결과를 찾아 크기만 적는다. 지우지 않는다.
//!
//! cargo run -p jihwi-core --example builds -- <폴더>...

use std::{path::PathBuf, time::Instant};

use jihwi_core::{builds, metrics::format_bytes, model::ago_at};

fn main() {
    let home = std::env::home_dir().unwrap_or_default();
    let known: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    let roots = builds::roots(&known, &home);
    println!("훑는 곳: {roots:?}");
    let start = Instant::now();
    for b in builds::find(&roots) {
        println!(
            "{:>8}  {}  {}{}",
            format_bytes(b.bytes),
            ago_at(b.used_at),
            b.folder.display(),
            if b.building { "  빌드하는 중" } else { "" }
        );
    }
    println!("{:.1}초", start.elapsed().as_secs_f32());
    if let Some((free, all)) = builds::disk(&home) {
        println!(
            "디스크 {} 중 {} 남음",
            format_bytes(all),
            format_bytes(free)
        );
    }
}
