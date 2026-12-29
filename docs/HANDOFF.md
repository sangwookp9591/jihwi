# 인계 문서

2026-12-28, 리뷰 문제 7건을 고친 커밋 기준. 새 세션이 이 문서만 읽고 이어서 작업할 수 있게 적었다. 코드와 어긋나면 코드가 맞다.

## 지금 상태

- [PLAN.md](PLAN.md)의 M1~M5를 모두 끝냈고 `main`에 올렸다.
- 리뷰에서 나온 낮은 등급 문제 7건을 고쳤다. 바뀐 동작은 아래 "고친 문제"에 있다.
- 작업판(codex)과 토론(세 구독)도 실제 CLI로 끝까지 돌렸다. 토론에서 Codex가 파일을 읽지 못하던 문제를 찾아 고쳤다.
- `scripts/bundle.sh --install`로 `/Applications/Jihwi.app`을 만들어 Dock에서 켤 수 있다.
- 나눈 작업을 동시에 여러 개 실행할 수 있다. 전체 세션 상한은 설정에서 바꾼다. 실제 CLI로 같은 저장소의 두 작업과 충돌까지 확인했다.
- 테스트 183개, `cargo fmt --check`, clippy(`-D warnings`)를 통과했다.
- 실제 claude, codex, agy로 나눈 작업을 실행하고 합치는 것까지 확인했다. Claude가 만들고 agy가 검토하는 `mixed`도 한 번 통과했다.

## 먼저 읽을 것

1. [ARCHITECTURE.md](ARCHITECTURE.md): 구조, 협업 패턴, 작업 상태, 감시
2. [DECISIONS.md](DECISIONS.md): 그렇게 정한 이유. 바꾸기 전에 확인한다
3. [PLAN.md](PLAN.md): 단계별 완료 조건과 남은 한계
4. [DESIGN.md](DESIGN.md): 키, 상태 표시, 움직임. [SPEC.md](SPEC.md)는 처음 정한 요구사항

## 사용자가 정한 것

- 답변과 문서는 한국어로 쓴다.
- 버튼은 만들지 않는다. 입력줄, 화살표, `⌘K`, 누를 수 있는 키 안내로 조작한다.
- 세션과 연결의 생성, 중지, 해제, 삭제는 모두 앱 안에서 할 수 있어야 한다.
- 라이브러리와 CLI 규격은 작업할 때마다 Context7 MCP로 최신 문서를 확인한다.
- 화면을 바꿀 때는 `ui-ux-pro-max`, `openui`, `transitions-dev` 스킬을 쓴다.
- 작업 중 표시는 시선을 뺏지 않게 천천히 밝아졌다 어두워진다. 한도는 초기화까지 남은 날로 적는다.
- 에이전트가 끝났다고 말한 것과 앱이 확인한 것을 구별한다.
- 커밋과 푸시는 사용자가 요청할 때만 한다. `main`에 바로 올리고 메시지는 한국어로 쓴다.

## 공개 저장소에서 지킬 것

- 커밋 이메일은 저장소에 설정된 GitHub noreply 주소를 쓴다.
- 커밋하기 전에 개인 경로, 이메일, 다른 프로젝트와 세션의 이름이 있는지 diff를 검사한다.
- 실제 앱 화면에는 다른 프로젝트 이름이 나온다. 저장소에는 `preview` 예제가 지어낸 세션으로 그린 그림만 올린다.
- 로그인 정보와 토큰은 읽지 않는다. 로그인된 공식 CLI를 고치지 않고 실행한다.

## 코드에서 찾을 곳

| 하려는 일 | 파일 |
| --- | --- |
| 나눈 작업의 상태 변화 | `crates/core/src/run.rs`. 입출력이 없는 상태 기계이고 할 일을 `Action`으로 돌려준다 |
| `Action` 실행, 작업 화면 | `crates/app/src/run.rs` |
| 테스트를 약하게 한 변경 찾기 | `crates/core/src/audit.rs` |
| 교차 검토의 글과 답 | `crates/core/src/review.rs`. CLI는 `planner.rs`의 `ask`로 부른다 |
| 멈춤, 답 없음, 교착 | `crates/core/src/watch.rs` |
| 앱이 띄운 프로세스 명단, 끌 때 정리 | `crates/core/src/living.rs`. 묶음으로 띄우는 것은 모두 `living::spawn`을 거친다 |
| Dock에서 켰을 때의 PATH | `crates/core/src/shell.rs` |
| 앱 묶음과 아이콘 | `scripts/bundle.sh`, `scripts/icon.swift`, `assets/` |
| CLI별 규격 | `crates/core/src/session/protocol.rs`의 `Driver` |
| 모델 배치 규칙 | `crates/core/routing.toml`, `routing.rs` |
| 세션 만들기, 지시, 끝내기, 확인창 | `crates/app/src/work.rs` |
| 노드에 보이는 상태 | `crates/app/src/progress.rs` |
| 그래프, 상세 패널, 키 안내 | `crates/app/src/view.rs`. 명령과 키는 `command.rs` |
| 확인 기록 화면 | `crates/app/src/proofs.rs` |

상태를 새로 만들면 작업 화면과 그래프 노드를 둘 다 확인한다. M5에서 작업 화면은 `확인 필요`인데 노드는 `완료 확인됨`으로 나온 적이 있다.

## 확인하는 방법

core와 app 테스트는 서로 기다릴 필요가 없어 동시에 돌려도 된다.

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p jihwi-core
cargo test -p jihwi-app
```

화면을 바꿨으면 그림을 만들어 직접 본다. 어두운 화면과 밝은 화면이 함께 나온다.

```sh
cargo run --release -p jihwi-app --example preview -- <저장할 폴더>
```

CLI를 부르는 부분을 바꿨으면 실제 CLI로 돌린다. 구독 사용량이 조금 든다. 폴더는 저장소 밖의 빈 폴더를 쓴다.

```sh
cargo run -p jihwi-app --example run -- <claude|codex|agy|mixed|all> <빈 폴더> [split|board|debate]
cargo run -p jihwi-app --example pair -- <빈 폴더>
cargo run -p jihwi-core --example review -- <claude|codex|agy> <모델> <빈 폴더>
```

`main`에 올리거나 PR을 열면 GitHub Actions(`.github/workflows/test.yml`)가 macOS 26에서 형식, clippy, 테스트를 돌린다. 실제 CLI와 화면 그림은 거기서 확인하지 않는다. 결과는 `gh run list`로 본다.

주의할 점:

- `preview`가 끝에 찍는 프레임 시간은 컴퓨터가 바쁘면 몇 배로 늘어난다. 한가할 때 중앙값은 4.86ms였다. 느려진 것 같으면 이전 빌드와 번갈아 잰다.
- 앱 테스트에서 합치기는 `enter`를 두 번에 나눠 누른다. 한 번에 보내면 확인창이 뜨기 전에 눌려 가끔 실패한다.
- 옛 소스와 견줄 때는 `target`을 따로 쓴다. 같은 폴더를 쓰면 옛 코드로 빌드된 결과가 남는다.
- 앱 테스트에서 시계를 오래 돌릴 때는 `set_reduce_motion(true)`를 켠다. 켜지 않으면 작업 중 불빛의 타이머 때문에 수십 초가 걸린다.
- 앱을 끄면 앱이 띄운 세션도 끝난다. 다시 켜기 전에 도는 세션이 있는지 본다.

앱의 자료는 `~/Library/Application Support/jihwi`에 있다. `events.sqlite`는 관측 기록, `runs.sqlite`는 나눈 작업과 확인 기록, `settings.json`은 설정이다. 작업용 폴더는 `~/.jihwi/worktrees`다.

## 고친 문제

| 문제 | 지금 동작 |
| --- | --- |
| 깨진 `settings.json`을 덮어씀 | 처음 저장할 때 `settings.broken.json`으로 옮기고 알린다. 옮기지 못하면 저장하지 않는다 |
| 인계 메모를 쓰다 세션이 끝나면 메시지가 사라짐 | 경고하고 대화에 남긴다. 다시 보내지는 않는다 |
| 폴더를 고르다 새 작업의 글이 사라짐 | `esc`는 글을 고치는 화면으로 돌아가고 `⌘K`는 열리지 않는다 |
| 쓰면 안 되는 모델을 고름 | 제외했거나 한도를 다 쓴 모델은 고르지 않는다. 남는 모델이 없으면 사람이 `←→`로 골라야 시작한다 |
| 밖에서 시작한 세션의 `완료 확인됨`이 낡음 | 마지막 답의 ID가 바뀌면 다시 확인한다. 다음 관측까지 2초 남짓은 전 결과가 보인다 |
| 앱을 꺼도 프로세스가 남음 | 끝날 때까지 기다린다. 신호를 무시하면 3초 뒤 강제로 끝내므로 그동안 창이 멈춰 보일 수 있다 |
| 토론에서 Codex가 파일을 읽지 못함 | 토론 세션을 읽기 전용 샌드박스로 띄운다. 결론이 나온 뒤에는 그 세션을 다른 단계에 다시 쓰지 않는다 |
| 대화 500줄 제한을 건너뜀 | 모두 `Record::push`를 거친다 |

## 남은 일

### 1. 아직 확인하지 못한 것

- 앱을 켜고 세션이 나오기까지 부하 44에서 2.4~2.7초였다. 25초가 넘은 것은 부하 130일 때 한 번이고 다시 나오지 않았다.
- Orca의 답 없는 질문(`question_status`가 `pending`)은 Orca 코드와 모의 자료로만 확인했다. 실제 기록에서는 본 적이 없다. 2026-12-28에 다시 읽었을 때도 0건이었다.
- 작업판은 codex로만 돌렸다. 토론에서 claude와 agy가 셸 명령을 쓰려 하면 앱이 거부한다. 두 CLI는 읽기 도구가 따로 있어 파일은 읽는다.
- 실제 앱은 0.2~0.3초 안에 꺼지고 자식 프로세스를 남기지 않았다. 다만 띄운 세션이 없을 때였다. 신호를 무시하는 세션은 가짜 프로세스로만 시험했다.
- Dock 메뉴의 `종료`는 도는 세션이 있어도 묻지 않는 것으로 보인다. GPUI에 종료를 막는 자리가 없다. `⌘Q`와 창 닫기는 묻는다.

### 2. 제안만 한 것

사용자가 하기로 정하지 않았다. 시작하기 전에 묻는다.

- 합치다 충돌한 작업을 새 세션에 맡겨 풀기. 작업을 여럿 돌리면 충돌이 더 자주 난다
