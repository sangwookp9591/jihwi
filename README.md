# Jihwi (지휘)

A native macOS orchestrator for the coding agents you already subscribe to. *Jihwi* is Korean for "conducting".

구독 중인 코딩 에이전트를 배치하고, 실행하고, 서로의 관계를 지켜보고, 결과를 검증하는 macOS 앱입니다.

> **초기 단계입니다.** 지금은 살아 있는 세션과 관계, 남은 구독 한도를 보여주기만 합니다. 배치, 실행, 검증 기능은 아직 없습니다. [명세](docs/SPEC.md), [아키텍처](docs/ARCHITECTURE.md), [디자인](docs/DESIGN.md), [구현 계획](docs/PLAN.md), [결정 기록](docs/DECISIONS.md)을 참고하세요.

![지어낸 세션으로 그린 화면](docs/images/preview.png)

## 실행

macOS와 [rustup](https://rustup.rs)이 필요합니다. Rust 버전은 `rust-toolchain.toml`을 따라 자동으로 설치됩니다.

```sh
cargo run --release --bin jihwi   # 화면
cargo run --bin probe             # 텍스트 출력
```

방향키로 이동하고 `Enter`로 자세히 봅니다. 글자를 입력하면 세션을 찾고, `⌘K`를 누르면 쓸 수 있는 명령이 모두 나옵니다.

Claude Code, Codex, Antigravity CLI(`agy`)의 세션과 남은 구독 한도를 읽습니다. [Orca](https://github.com/stablyai/orca)가 있으면 세션끼리 주고받은 메시지도 읽습니다. 설치되지 않은 도구는 실패로 표시하고 나머지를 계속 읽습니다.

## 개인정보

- Jihwi는 읽은 내용을 네트워크로 보내지 않습니다. 남은 한도를 조회할 때 각 CLI가 자기 서버에 접속합니다.
- 대화와 메시지 본문은 저장하지 않습니다. 세션 제목, 작업 폴더 경로, 메시지를 주고받은 상대와 시각은 `~/Library/Application Support/jihwi/events.sqlite`에 저장합니다.
- `probe` 출력에는 세션 제목과 폴더 이름이 나오므로 공유하기 전에 확인하세요.

## 라이선스

[MIT](LICENSE). 입력줄(`crates/app/src/input.rs`)은 GPUI 예제를 고친 것으로 [Apache-2.0](licenses/GPUI-LICENSE-APACHE)을 따릅니다.
