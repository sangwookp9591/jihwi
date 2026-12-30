# 인계 문서

2026-12-29 기준. 새 세션이 이 문서만 읽고 이어서 작업할 수 있게 적었다. 코드와 어긋나면 코드가 맞다.

## 지금 상태

- [PLAN.md](PLAN.md)의 M1~M5, 리뷰 문제 7건, `.app` 묶음, GitHub Actions, 여러 작업 동시 실행, 충돌 풀기를 끝냈다.
- 모두 `main`에 올렸다. 커밋하지 않고 남긴 변경은 없다.
- 테스트 198개, `cargo fmt --check`, clippy(`-D warnings`)를 통과했다.
- 실제 CLI로 확인한 것: 분담(claude, codex, agy, `mixed`), 작업판(codex), 토론(세 구독), 같은 저장소의 두 작업과 충돌 풀기(claude와 codex)
- `/Applications/Jihwi.app`은 `.app` 묶음을 만들 때의 버전이다. 여러 작업과 충돌 풀기가 들어 있지 않다. 앱을 끈 뒤 `scripts/bundle.sh --install`로 바꾼다. 사용자가 쓰는 중일 수 있으니 묻고 끈다.
- 정해진 다음 단계는 없다. 아래 "남은 일"에서 사용자가 고른다.

## 먼저 읽을 것

1. [ARCHITECTURE.md](ARCHITECTURE.md): 구조, 협업 패턴, 작업 상태, 감시
2. [DECISIONS.md](DECISIONS.md): 그렇게 정한 이유. 바꾸기 전에 확인한다
3. [PLAN.md](PLAN.md): 단계별 완료 조건과 남은 한계
4. [DESIGN.md](DESIGN.md): 키, 상태 표시, 움직임. [SPEC.md](SPEC.md)는 처음 정한 요구사항
5. [RULES.md](RULES.md): SQLite `rules` 테이블과 동기화되는 현재 적용 규칙 및 작업 기록 기준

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
| 여러 작업, 세션 자리, 합치기와 충돌 | `crates/app/src/run.rs`의 `Runs`와 `Live`. 저장소 쪽은 `crates/core/src/worktree.rs`의 `merge`, 단계는 `core/src/run.rs`의 `resolve` |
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
| `⌘K`가 적던 글을 지움 | 새 작업, 찾기(새 작업 글), 세션 메시지, 승인 답변, 완료 명령 입력·편집, 확인창 등에서는 `⌘K`와 오른쪽 클릭을 막아 글을 지킨다. 입력이 비어 있거나 기존 세션을 찾는 중에는 열린다 |
| 시작하지 못한 세션에 미리 적은 지시가 조용히 사라짐 | 준비 전 지시를 쌓아도 `State::Starting`을 유지해 순서를 지키고, 시작 실패(`State::Failed`) 시 끝난 프로세스에 보내지 않고 경고와 오류 줄을 남긴다 |
| 푼 충돌을 합치기 전에 세션의 답이 확인창에 나오지 않음 | 합치기 확인창(`Confirm.note`)에 `충돌 풀기` 단계의 `result`를 줄바꿈·스크롤 가능한 영역으로 보여준다 |
| 실행 중 완료 명령을 고칠 수 없음 | 작업 화면에서 아직 돌거나 끝나지 않은 단계에 `⌘T`로 사람만 완료 명령을 고칠 수 있다. 바꾼 사실은 `완료 명령 변경` 확인 기록에 남고, 옛 실패 증거는 비운다 |
| 끝난 세션 정리가 완료되지 않은 세션을 정리함 | 정리창은 항상 완료 확인된 세션 범위로 열고 완료 확인된 세션이 없으면 `tab`으로 넓히기 전에는 아무것도 끝내지 않는다. 끝맺지 않은 작업 소속(`Passed` 뒤 포함), 일하는 세션의 `Relays` 대상, `Asks` 양 끝, 감시 이상, 실패한 자식의 부모, `active`/`running`/`canceling` 상태, 이벤트 없는 작은 Codex 기록, 확인창 도중 새로 쉬는 중이 된 다른 앱 세션은 보호한다 |
| `agy` 구독 사용량 만료 체크가 7일 대신 5시간 리셋을 봄 | 주간(7일) 창을 기준으로 속도와 초기화 시각을 보고, 5시간 단기 창은 100% 소진됐을 때만 경고로 쓴다. 둘 다 소진됐으면 리셋이 더 먼 창을 보여주고, 비활성 버킷과 `1970-01-01T00:00:00Z` 자리표시자를 버리며, Gemini 묶음을 첫 번째에 둔다 |
| Dock 메뉴의 `종료`가 도는 세션이 있어도 묻지 않음 | `crates/app/src/macos.rs`에서 `GPUIApplicationDelegate`에 `applicationShouldTerminate:`를 붙여 `may_quit` 확인을 거치게 했다 |
| 새 작업 폴더 화면의 모델 추천 이유가 잘림 | 추천 이유를 별도 줄로 내려 줄바꿈되게 했다 |
| PC·세션 CPU·메모리·활성 시간 확인과 수동 원인 요약 | 단일 `sysinfo::System`(`OnlyIfNotSet`)을 재사용해 상단에 PC 전체 CPU·메모리·프로세스 수를, 각 노드·상세 패널·채팅 헤더에 세션별 CPU·메모리와 시작 시각·활성 시간을 표시한다. 상단 PC 영역 클릭(또는 `⌘U`)으로 프로세스 목록(활성 시간 열 포함)을 지연 수집해 열고(닫을 때 `clear` + `shrink_to_fit`), 85% 이상일 때는 자동 호출 없이 주황 경고만 띄우며 팝업에서 `원인 요약`을 직접 누를 때만 기본 구독 AI(`planner::ask`)를 호출한다 |
| 감독 봇과 `@세션` 직접 전달 | `⌘B`(또는 상단 `감독 봇`)로 오른쪽 감독 봇 패널을 연다. 평소 감시는 Rust 코드가 0비용으로 하고, 사용자가 직접 질문할 때만 기본 구독 AI를 호출한다. `@` 자동완성이나 그래프 노드 클릭으로 `@세션명 메시지`를 입력하고 `Enter`를 누르면 봇을 거치지 않고 해당 세션에 바로 전달(외부 CLI 세션은 이어받기 확인)하며 끝의 선택적 `@end`는 떼어낸다 |
| `⌘K`·`⌘,` 접근성 텍스트 누락 및 읽기 전용 커서 겹침 | 명령·설정 항목에 `aria_label`을 넣고, 글을 받지 않는 화면에서는 `TextInput::set_show_cursor(false)`로 커서를 숨긴다 |
| worktree에 `.env`·의존성 누락 및 합치기 diff 미리보기 부재 | `Repo::prepare`가 `.gitignore`에 든 `.env*`(예시 파일 제외), `node_modules`, `.venv`, `venv`만 심볼릭 링크로 잇는다. 합치기 확인창에는 `Repo::diff_stat` 파일 증감 요약을 함께 보여준다 |
| 폴더별 완료 명령과 `⌘P` 계획 초안 유실 | `Settings::folder_checks`에 폴더별 완료 명령을 저장해 다음 `⌘T`에 미리 채우고, `Mode::Plan`을 `esc`로 닫으면 `saved_plan`에 남겨 `⌘P`로 다시 연다 |
| `⌘N` 새 작업 화면의 모델 검색·Finder·새 폴더·원격 브랜치 부재 및 상단 잘림 | `render_draft`를 고정 헤더(프롬프트 + 폴더/Finder/실행 위치/브랜치/모델 칩 바 + 추천 이유)와 스크롤 본문(`max_h(260)`)으로 분리했다. 최근 폴더 기억(`Settings::recent_folders`), Finder 선택기(`⌘O`), 없는 경로의 `+ 새 폴더 만들기`, 검색 가능한 모델 피커(`⌘M`), `현재 폴더`/`새 워크트리` 토글 및 로컬·원격(`origin/*`) 브랜치 피커(`⌘G`, `tab`으로 `git fetch`)를 추가했다 |
| 긴 세션 채팅 전달로 인한 압축 누락·연쇄 할루시네이션, 인계 시 목표 변질, 공유 원장·규칙 기록 부재 | `crates/core/src/ledger.rs`를 추가해 ① 1,000자 초과 릴레이·단계 지시·`@세션` 지시를 `~/.jihwi/packets/*.md`와 SQLite `packets`에 저장하고 채팅엔 짧은 포인터만 전달, ② 인계와 수동 교체(`⌘⇧H`, 0 AI 비용)를 3계층 체크포인트(불변 목표 원문 + Rust 자동 수집 git/검증/작업 상태 + 맥락 메모)로 `~/.jihwi/handoffs/*.md`와 SQLite `handoffs`에 저장, ③ `runs.sqlite`에 `rules`·`packets`·`handoffs`·`work_events` 테이블과 `~/.jihwi/ledger.md` 스냅샷을 추가해 감독 봇(`⌘B`)에 연동하고 [RULES.md](RULES.md)로 문서화했다 |
| PC 자원·구독 부하를 무시한 정적 세션 상한·모델 배치 | `HostMetrics::pressure()`와 `effective_session_limit`으로 PC CPU·메모리 압박도에 따라 동시 실행 세션 수를 조절(완화 시 대기 단계 자동 재개)하고, `Rules::route_with_resources`·`Run::rebalance_waiting`으로 가벼운 작업을 유휴 프로바이더로 분산 및 `High` 압박 시 `effort`를 낮춘다(AI 비용 0) |
| 완료되어 할 일이 없는 세션 카드 미구분 및 특정 세션 선택 삭제 부재 | `Theme::done` 배경·은은한 녹색 테두리로 완료 확인 통과(`finished(Scope::Passed)`) 카드를 구분하고, `⌘D` / `⌘+클릭` 다중 선택(`picked`) 후 `⌘E` 일괄 끝내기 · `⌘⌫` 일괄 삭제(`삭제` 확인어 필수) · `esc` 선택 해제를 지원한다 |
| `Antigravity.app` 데스크톱 세션 미감지 | `process::extract_procs`가 `Antigravity.app`의 공유 `language_server`도 식별해 `agy::sessions`가 `.gemini/antigravity` 대화·요약을 함께 읽고, `pid: None` + `control::in_app`으로 앱 전체 종료를 막는다. `transcript.rs`도 앱 대화 기록 경로를 함께 찾는다 |
| 채팅 입력·보기·파일 첨부 불편 | `TextInput`을 멀티라인(`⇧↩` 줄바꿈, 여러 줄 붙여넣기, 최대 6줄 자동 확장)으로 고치고, 채팅 내 코드블록 구분·메시지/코드 `복사`·연속 명령 `▸/▾` 펼치기·채팅 넓게 보기(`⌘⇧F`)·세션별 초안 보존·전송 히스토리(`⌥↑`/`⌥↓`)·`@파일` 자동완성·`⌘O` 파일 첨부를 추가했다 |

## 남은 일

### 1. 코드를 읽다 본 문제

재현해 보지 않았다.

1. **Dock `종료`를 실제 도는 세션이 있을 때 확인하지 않음.** 세션이 없을 때 `NSRunningApplication.terminate()`로 정상 종료되는 것은 확인했다. `may_quit` 경고는 앱 테스트(`quitting_warns_about_running_work`)로 통과했다.

### 2. 아직 확인하지 못한 것

- 도는 세션이 있을 때 실제 앱을 끄기. 띄운 세션이 없을 때는 0.2~0.3초 안에 꺼지고 자식 프로세스를 남기지 않았다. 신호를 무시하는 세션은 가짜 프로세스로만 시험했다.
- 작업판을 claude와 agy로 돌리기. codex로만 돌렸다.
- 충돌 풀기의 교차 검토. 모의로는 통과했다. 실제 시험에서는 검토를 맡길 모델이 없어 건너뛰었다.
- Orca의 답 없는 질문(`question_status`가 `pending`). 실제 기록에서는 2026-12-28까지 0건이었다.
- macOS 한글 입력기로 직접 조합하며 입력하기

### 3. 정하지 않은 값

써 보고 고칠 시작값이다. 바꾸기 전에 사용자에게 묻는다.

- 전체 세션 상한 6개, 작업 하나의 최대 5개, 작업판의 세션 3개
- 단계를 맡기는 횟수 3번, 교차 검토 2번
