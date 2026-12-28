# Jihwi (지휘)

A native macOS orchestrator for the coding agents you already subscribe to. *Jihwi* is Korean for "conducting".

구독 중인 코딩 에이전트를 배치하고, 실행하고, 서로의 관계를 지켜보고, 결과를 검증하는 macOS 앱입니다.

> **초기 단계입니다.** 지금은 살아 있는 세션과 관계를 찾아 텍스트로 출력하는 `probe`만 동작합니다. 화면, 배치, 실행, 검증 기능은 아직 없습니다. 계획은 [docs/SPEC.md](docs/SPEC.md)에 있습니다.

## 실행

macOS와 [rustup](https://rustup.rs)이 필요합니다. Rust 버전은 `rust-toolchain.toml`을 따라 자동으로 설치됩니다.

```sh
cargo run --bin probe
```

Claude Code, Codex, [Orca](https://github.com/stablyai/orca)의 로컬 기록을 읽습니다. 설치되지 않은 도구는 실패로 표시하고 나머지를 계속 읽습니다.

## 개인정보

- 읽은 내용을 네트워크로 보내지 않습니다.
- 대화와 메시지 본문은 저장하지 않습니다. 세션 제목, 작업 폴더 경로, 메시지를 주고받은 상대와 시각은 `~/Library/Application Support/jihwi/events.sqlite`에 저장합니다.
- `probe` 출력에는 세션 제목과 폴더 이름이 나오므로 공유하기 전에 확인하세요.

## 라이선스

[MIT](LICENSE)
