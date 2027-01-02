# 인계 문서

2027-01-02 기준. 새 세션이 이 문서만 읽고 이어서 작업할 수 있게 적었다. 코드와 어긋나면 코드가 맞다.

## 지금 상태

- **코드:** 49~54번과 이슈 #3을 고친 PR #4까지 모두 `main`에 푸시되어 있다.
- **검사:** 로컬에서 `cargo fmt --check`, clippy(`-D warnings`), 테스트 **548개**를 통과했다(`b657c06`).
- **설치된 앱:** `/Applications/Jihwi.app`은 `b657c06`의 릴리스 빌드다. 49~54번 기능과 PR #2, PR #4가 들어 있다.
- **이번에 한 일(까닭은 [DECISIONS.md](DECISIONS.md) 49~53번, 팩토리의 전체 그림은 [FACTORY.md](FACTORY.md)):**

| 기능 | 확인한 것 | 확인하지 못한 것 |
| --- | --- | --- |
| 봇 목록을 카드로, 봇마다 얼굴과 아바타 | GPUI 테스트, 견본 그림(카드, 설정), 실제 `sips`와 `qlmanage` | 실제 앱 창에서 그림 고르기, 승인·워크플로우에 나오는 얼굴 |
| 봇의 성격(`SOUL.md`) | 단위 테스트, 실제 claude(sonnet, haiku)의 판단이 그대로인 것 | codex, agy, 직접 하는 긴 일 |
| 올린 PR을 지켜보고 CI 실패·충돌·리뷰를 돌려보내기 | 단위·GPUI 테스트(가짜 `gh`), 견본 그림, 이 저장소의 PR #2(올리기, CI가 도는 것과 끝난 것 읽기)와 PR #4(CI 실패를 돌려보내 통과시키기, 창 없이) | 진짜 PR의 충돌·리뷰를 돌려보내기, 실제 앱 창 |
| 세션과 하위 세션의 명령·보고 횟수 | 단위·GPUI 테스트, 견본 그림, 이 컴퓨터의 실제 claude와 codex 기록(`cargo run -p jihwi-core --example talk`), 실제 앱 창의 세션 지도 카드(Orca 작업 묶음을 거느린 세션) | 실제 앱 창의 세션 상세, agy의 살아 있는 하위 세션 |
| 봇의 `활동` 탭과 카드의 마지막 활동 | 단위·GPUI 테스트, 견본 그림 | 실제 앱 창 |
| 읽기만 하는 명령과 정해 둔 완료 명령은 다시 묻지 않기 | 단위 테스트, 실제 codex가 보낸 명령의 꼴 | — |
| 검토 단계가 찾은 문제를 고친 단계로 돌려보내기, 사람의 말을 붙여 `다시 고치기` | 단위·GPUI 테스트, 실제 codex와 claude로 이 저장소의 이슈 #1을 처리 | 실제 앱 창 |
| 고른 승인 카드에서 긴 명령을 끝까지 보이기, 동시에 변경을 읽어도 임시 인덱스가 겹치지 않기, 샌드박스에 막히면 우회하지 말라는 지시 | 단위·GPUI 테스트 | 실제 앱 창 |
| 승인 화면에서 새로 온 요청에 `⌘Y` 한 번으로 답하기, 어느 화면에서나 `⌘P` | GPUI 테스트 | 실제 앱 창 |

- **54번으로 한 일(까닭은 [DECISIONS.md](DECISIONS.md) 54번):** 로컬에서 clippy, fmt, 테스트 **544개**를 통과했다.

| 기능 | 확인한 것 | 확인하지 못한 것 |
| --- | --- | --- |
| PC 화면의 `빌드 결과`(보기, 지우기) | 단위·GPUI 테스트(지우기는 임시 폴더에서), 견본 그림, 이 컴퓨터의 실제 빌드 폴더 찾기(2.5초), 실제 앱 창에서 찾아 보이기 | 실제 프로젝트의 빌드 폴더 지우기 |
| 봇이 안 쓰는 빌드 결과를 주기적으로 지우거나 묻기, 날 수(1~365) 정하기 | GPUI 테스트(가짜 찾기와 지우기), 견본 그림, 실제 앱 창에서 날 수 정하기(화살표, 직접 적기, 틀린 값, 끄기) | 실제 앱에서 6시간마다 도는 것 |
| 세션 지도 카드의 소통 횟수가 잘리지 않음 | 견본 그림, 실제 앱 창 | — |

- **47~48번으로 한 일(까닭은 [DECISIONS.md](DECISIONS.md) 47~48번):** 설치된 앱에 들어 있다.

| 기능 | 확인한 것 | 확인하지 못한 것 |
| --- | --- | --- |
| 완료 명령이 부르는 `package.json` 스크립트를 고치면 `확인 필요` | 단위 테스트, 실제 git worktree를 쓴 테스트 | 실제 앱 창, 실제 CLI가 스크립트를 고친 경우 |
| 통과한 QA의 확인 방법을 승인받아 안내에 더하기 | GPUI 테스트, 견본 그림, 실제 claude(sonnet, opus)가 정한 꼴로 답함 | 실제 앱 창, codex |

- **푸시한 일(`e9e4c03`, 까닭은 [DECISIONS.md](DECISIONS.md) 44~46번):** 아래 여섯 가지다.

| 기능 | 확인한 것 | 확인하지 못한 것 |
| --- | --- | --- |
| 인앱 코드 Diff 엔진과 뷰어(합치기·PR 확인창, 승인 인라인, 채팅 `변경 보기`, `모두 접기/펼치기`) | 단위·GPUI 테스트(대용량 12파일 레이아웃 회귀 포함), 릴리스 견본 그림, 실제 앱 창(채팅 `변경 보기` 모달에서 다수 파일 실 Diff 로드·`모두 접기/펼치기`·줄 번호/색상 표시 확인) | 실제 앱 창에서 합치기·PR 확인창 및 승인 인라인 Diff(해당 대기 항목이 있을 때) |
| 외부 에디터·터미널·Finder 핸드오프(`열기 ▾`, 세션 메뉴 `바깥에서 열기`, Diff 모달 빠른 열기) | 단위·GPUI 테스트, 릴리스 견본 그림, 실제 앱 창(`열기 ▾` 팝오버·세션 메뉴·Diff 모달에 설치된 외부 앱 감지 표시 확인) | 실제 앱 창에서 외부 앱 실행 클릭(외부 앱 창은 띄우지 않음) |
| 코드 문법 강조(`prose.rs`), 채팅·모달 클리핑 및 빈 입력 카드 배경 제거 | 단위 테스트, 릴리스 견본 그림, 실제 앱 창(채팅 머리말 구분선, `⌘K`·`변경 보기` 모달 뒤 빈 입력 카드 제거 확인) | — |
| 승인 화면 긴급도 탭(`전체`/`긴급`/`합치기 · PR`/`봇 · 제안`), 버튼 순서 통일, 0.4초 잠금 시각화 | GPUI 테스트, 릴리스 견본 그림, 실제 앱 창(긴급도 탭 전환·빈 탭 `전체 보기`, `승인`/`봇` 버튼 순서 일치와 안전한 기본 포커스, 0.4초 잠금 표시 후 자동 해제 확인) | — |
| 세션 지도 줌·맞추기·드래그 패닝, 워크플로우 편집 어포던스, 워크트리 폴더명 `0` 수정 | GPUI 테스트, 릴리스 견본 그림, 실제 앱 창(지도 축소·확대·맞추기 플로팅 툴바, 워크플로우 단계 편집 필드 테두리·`고치기`/`▾` 확인) | 실제 앱 창에서 새 워크트리 작업의 폴더명 표시(GPUI 테스트로 확인) |
| 새 작업 `글 고치기`·칩 테두리, 입력 카드 모드 배지, 세션 메뉴 위치, `작업 중` 용어 통일 | GPUI 테스트, 릴리스 견본 그림, 실제 앱 창(입력 카드 모드 배지, `세션 설정`/`열기 ▾` 하단 팝오버 위치, `작업 중` 문구, 풀폭 채팅 안내 정리 확인) | 실제 앱 창에서 새 작업 2단계(`글 고치기`) 입력(GPUI 테스트·견본 그림으로 확인) |

- **직전에 푸시한 일(`c3248d2`):** 아래 네 가지다. 까닭은 [DECISIONS.md](DECISIONS.md) 41~43번에 있다.

| 기능 | 확인한 것 | 확인하지 못한 것 |
| --- | --- | --- |
| 합친 뒤 완료 명령이 실패하면 되돌리기 | 테스트, 견본 그림 | 실제 앱 창 |
| 끝낸 세션의 합치지 않은 작업 보이기 | 테스트, 견본 그림 | 실제 앱 창 |
| 세션의 물음에 골라서 답하기 | 테스트, 견본 그림, 실제 claude와 codex | 실제 앱 창(새 버전으로 띄운 세션부터 확인) |
| GitHub 이슈로 시작해 PR 만들기 | 테스트, 견본 그림, 실제 `gh`로 공개 저장소의 이슈 읽기 | 실제 앱 창, 진짜 저장소에 올리고 PR 만들기(가짜 `gh`와 로컬 원격으로만 시험함) |

## 다음에 할 일

### A. 사용자의 답을 기다리는 것 (먼저 묻고 진행)

1. **다음에 이 앱으로 처리할 이슈.** 이 저장소의 이슈 #1은 앱의 워크플로우로 고쳐 PR #2로, 이슈 #3은 PR #4로 올렸고, 둘 다 사용자가 허락해 합쳤다. 다음 PR도 합치는 것은 사용자가 정한다. 다른 저장소에는 시험용 이슈, 브랜치, PR을 만들지 않는다.

### B. 다음 세션에서 바로 이어 갈 수 있는 작업 후보

사용자가 고르는 순서대로 진행한다.

1. **실제 앱 창에서 직전 기능(`c3248d2`) 실전 확인:** `/Applications/Jihwi.app`(`e9e4c03`)에서 새로 띄운 세션으로 ① 합친 뒤 실패 시 되돌리기, ② 끝낸 워크트리 합치기와 승인 인라인 Diff 펼치기, ③ 실제 `claude`/`codex` 선택지 물음에 답하기를 직접 눌러 확인한다.
2. **인앱 Diff & 외부 에디터 연동 심화:** Diff 뷰어에서 특정 파일·줄 번호로 에디터 바로 열기(`code -g`/`cursor -g`/`zed`), Diff 줄 단위 피드백을 세션 채팅 입력창으로 보내기, 설정에서 선호 외부 에디터·터미널 고정.
3. **세션 지도 대형 환경 대응:** 세션이 많아질 때를 위한 폴더/프로젝트별 그룹 접기·필터링, `⌘+스크롤` 줌 또는 미니맵.
4. **미검증 실전 항목 정리:** 아래 "남은 일 → 1. 아직 확인하지 못한 것" 항목(워크플로우 마우스 드래그 연결, `agy` MCP 도구 호출, 물리 한글 키보드 멀티라인 조합, 도는 세션이 있는 상태에서 Dock `종료` 확인 등).

5. **`marshal-factory-v2`에서 더 가져올 것:** QA 화면 캡처를 확인 기록에 남기기, 합친 뒤 실패가 합치기 전부터 있던 것인지 구분하기.

### 앱을 바꾸는 방법

사용자가 쓰는 중일 수 있으니 먼저 묻는다.

1. `scripts/bundle.sh`로 묶음을 만든다.
2. 도는 세션(`~/.jihwi/hosts`)과 입력칸에 적던 글이 있는지 본다.
3. `osascript -e 'tell application id "io.github.sangwookp9591.jihwi" to quit'`로 끄고, 프로세스가 사라졌는지 본다. `pkill`은 쓰지 않는다.
4. `scripts/bundle.sh --install`로 바꾸고 `open -g /Applications/Jihwi.app`으로 켠다.

주의할 점:

- 앞 버전에서 시작한 세션은 앞 버전의 `jihwi host`가 계속 붙들고 있다. 그 세션에서는 선택지 물음이 나오지 않는다. 새로 시작한 세션부터 된다.
- `kind = "issue"`나 `merge = "trial"`을 적은 워크플로우 파일은 그 기능이 없는 앞 버전이 읽지 못한다. 앞 버전으로 되돌릴 때 확인한다.

## 먼저 읽을 것

1. [ARCHITECTURE.md](ARCHITECTURE.md): 구조, 협업 패턴, 작업 상태, 감시
2. [DECISIONS.md](DECISIONS.md): 그렇게 정한 이유. 바꾸기 전에 확인한다
3. [PLAN.md](PLAN.md): 단계별 완료 조건과 남은 한계
4. [DESIGN.md](DESIGN.md): 키, 상태 표시, 움직임. [SPEC.md](SPEC.md)는 처음 정한 요구사항
5. [FACTORY.md](FACTORY.md): 참고한 소프트웨어 팩토리의 처리, 제어, 감시와, 거기서 가져와 만든 것
6. [RULES.md](RULES.md): SQLite `rules` 테이블과 동기화되는 현재 적용 규칙 및 작업 기록 기준

## 사용자가 정한 것

- 답변과 문서는 한국어로 쓴다.
- 화면은 T3 Code처럼 왼쪽 메뉴, 가운데 입력 카드, 카드와 스위치로 된 설정을 쓴다. 전에는 버튼을 만들지 않기로 했으나 2026-12-30에 바꿨다. 버튼은 흔한 조작 요소로만 두고 모든 동작은 키로도 되게 한다([DECISIONS.md](DECISIONS.md) 30번).
- 키로만 되는 조작을 만들지 않는다. 눌러서도 되게 한다. 설정을 아래 채팅 입력줄에 적게 하지 않고 그 자리에서 고치게 한다.
- 승인할 것은 승인 화면 한 곳에 모은다. 누가 무엇을 물었는지 보이고 그 자리에서 답하게 한다. 같은 내용을 두 화면에 두지 않는다.
- 단추 이름은 처음 보는 사람도 뜻을 알 수 있게 쓴다. 화면을 바꾸면 부분마다 그림을 떠서 본다.
- 추측으로 판단하지 않고 실제로 돌려서 확인한다.
- 봇은 승인 요청에 대신 답하지 않는다. `Enter`로는 명령을 허용하지 않는다. 앱이 세션을 더 띄울 때 원래 세션보다 높은 권한을 주지 않는다.
- 세션과 연결의 생성, 중지, 해제, 삭제는 모두 앱 안에서 할 수 있어야 한다.
- 라이브러리와 CLI 규격은 작업할 때마다 Context7 MCP로 최신 문서를 확인한다.
- 화면을 바꿀 때는 `ui-ux-pro-max`, `openui`, `transitions-dev` 스킬을 쓴다.
- 작업 중 표시는 시선을 뺏지 않게 천천히 밝아졌다 어두워진다. 한도는 초기화까지 남은 날로 적는다.
- 에이전트가 끝났다고 말한 것과 앱이 확인한 것을 구별한다.
- 작업이 끝나면 시험 자료와 캡처 이미지를 지운다. 빌드 결과(`cargo clean`)는 하루 작업이 끝날 때 지운다. 다른 프로젝트의 것은 앱이 주기적으로 찾아 지운다(54번). 직접 만들지 않은 것은 내용을 먼저 본다.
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
| 새 작업의 처리 방식과 권한 | `crates/app/src/manner.rs`. 권한이 CLI 옵션이 되는 곳은 `crates/core/src/session/mod.rs`의 `Grant` |
| 앱을 꺼도 도는 세션 | `crates/core/src/host.rs`. 다시 붙기, 저장, 세션의 권한·모델 바꾸기는 `crates/app/src/stay.rs` |
| 미루기, 잠들지 않기 | `crates/app/src/snooze.rs`, `crates/core/src/awake.rs` |
| 오른쪽 클릭 메뉴 | `crates/app/src/menu.rs` |
| 끝나면 리뷰와 돌려보내기 | `crates/app/src/after.rs`. 변경 읽기는 `worktree.rs`의 `changes`, 글과 판정은 `core/src/review.rs` |
| 끝나면 QA | 도구와 글은 `crates/core/src/qa.rs`, 띄우기와 판정은 `after.rs`. 실제 CLI로는 `cargo run -p jihwi-core --example qa`. 안내에 더할 것은 `qa::Tip`, 묻는 곳은 `inbox.rs`의 `Wait::Tip` |
| 봇 화면, 세션 돌보기, 직접 일하기 | `crates/app/src/crew.rs`. 판단의 글과 답, 본보기는 `crates/core/src/keeper.rs`, 성격과 아바타는 `soul.rs`와 `app/src/face.rs`, 봇의 저장은 `workflow.rs`의 `Library` |
| 봇이 맡은 일의 장부와 완료 판정 | 규칙과 글은 `crates/core/src/errand.rs`, 세션과 잇기는 `crates/app/src/errand.rs`. 실제 CLI로는 `cargo run -p jihwi-core --example errand` |
| 승인 화면(`⌘I`) | `crates/app/src/inbox.rs`. 무엇이 사람을 기다리는지는 `waits` |
| 확인창과 승인 단추 | `crates/app/src/dialog.rs` |
| 합친 뒤 확인과 되돌리기 | `crates/app/src/undo.rs`. git 쪽은 `worktree.rs`의 `Joined` |
| 인앱 코드 Diff 파서와 뷰어 | `crates/core/src/diff.rs`, `crates/app/src/diff.rs` |
| 외부 에디터·터미널·Finder 열기 | `crates/core/src/external.rs`, 메뉴는 `crates/app/src/menu.rs`의 `Page::External` |
| 세션이 선택지로 묻는 것 | `crates/app/src/choose.rs`. CLI별 모양은 `session/protocol.rs` |
| GitHub 이슈와 PR | `crates/core/src/github.rs`, `crates/app/src/issues.rs`. 올리기는 `worktree.rs`의 `offer` |
| 세션 지도의 봇 | `crates/app/src/crew_map.rs`. 자리 정하기는 `core/src/layout.rs` |
| 명령·보고 횟수와 봇의 활동 | `crates/core/src/talk.rs`, `crates/core/src/deed.rs`. 화면과 적는 곳은 `crates/app/src/trace.rs` |
| 다시 묻지 않는 읽기 명령 | `crates/core/src/session/reads.rs` |
| 창 없이 진짜 앱 돌리기 | `crates/app/examples/operate.rs`. 쓰는 법은 파일 맨 위 |
| 봇의 기억 | `crates/core/src/memory.rs`. 장부와 기억 화면은 `crates/app/src/desk.rs` |
| 노드에 보이는 상태 | `crates/app/src/progress.rs` |
| 왼쪽 메뉴, 머리말, 입력 카드, 아이콘 | `crates/app/src/frame.rs` |
| 그래프, 상세 패널, 키 안내 | `crates/app/src/view.rs`. 명령과 키는 `command.rs` |
| 워크플로우 정의, 봇, 우리말로 그리기, 스킬 글 | `crates/core/src/workflow.rs`. 일정은 `cron.rs`, 웹훅 서버는 `hook.rs`, 실행 기록은 `flowlog.rs` |
| 발동, 자동 끝맺음, 워크플로우 조작 | `crates/app/src/flows.rs`. 직접 고치기는 `flow_edit.rs`, 설정과 시작하는 때를 눌러 고르기는 `flow_tune.rs`, 그리기는 `flow_view.rs` |
| 그래프 편집 규칙, MCP 서버, CLI 연결 | `crates/core/src/edit.rs`, `mcp.rs`, `connect.rs` |
| 확인 기록 화면 | `crates/app/src/proofs.rs` |
| PC·세션 CPU/메모리/활성 시간과 압박도 | `crates/core/src/metrics.rs`, 프로세스 목록 창 `crates/app/src/processes.rs` |
| 안 쓰는 빌드 결과 찾기와 지우기 | `crates/core/src/builds.rs`, 화면과 봇의 주기는 `crates/app/src/builds.rs`. 이 컴퓨터에서 찾기만 해 보려면 `cargo run -p jihwi-core --example builds -- <폴더>` |
| 전체에 묻기와 `@세션` 직접 전달 | `crates/core/src/supervisor.rs`, `crates/app/src/bot.rs` |
| 파일 패킷·3계층 체크포인트 인계·SQLite 공유 원장 | `crates/core/src/ledger.rs` |
| Dock 종료 가드 | `crates/app/src/macos.rs` |
| 멀티라인·IME 입력줄 | `crates/app/src/input.rs` |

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
cargo run -p jihwi-app --example preview -- <저장할 폴더> flows  # 워크플로우 화면만
```

CLI를 부르는 부분을 바꿨으면 실제 CLI로 돌린다. 구독 사용량이 조금 든다. 폴더는 저장소 밖의 빈 폴더를 쓴다.

```sh
cargo run -p jihwi-app --example run -- <claude|codex|agy|mixed|all> <빈 폴더> [split|board|debate]
cargo run -p jihwi-app --example pair -- <빈 폴더>
cargo run -p jihwi-app --example flow -- <빈 폴더>
cargo run -p jihwi-core --example grant -- <claude|codex|agy> <ask|edits|commands|full> <빈 폴더>
cargo run -p jihwi-core --example review -- <claude|codex|agy> <모델> <빈 폴더>
```

`main`에 올리거나 PR을 열면 GitHub Actions(`.github/workflows/test.yml`)가 macOS 26에서 형식, clippy, 테스트를 돌린다. 실제 CLI와 화면 그림은 거기서 확인하지 않는다. 결과는 `gh run list`로 본다.

주의할 점:

- 전체 견본 그림은 오래 걸린다. 바꾼 화면만 그리려면 폴더 뒤에 `graph`, `works`, `trust`, `ground`, `issues`, `flows`, `frames` 가운데 하나와 `dark`나 `light`를 적는다. 갈래와 밝기가 다르면 동시에 돌려도 된다.
- 승인 화면의 카드는 그려진 뒤 0.4초 동안 누름을 받지 않는다. 고르던 요청이 사라진 뒤의 첫 `⌘Y`는 새 카드를 고르기만 한다. 테스트와 견본에서 눌러도 반응이 없으면 이것부터 본다.
- GPUI에서 `.overflow_y_scroll().max_h(...)` 컨테이너에 `.flex().flex_col()`을 직접 붙이면 자식이 많을 때 taffy가 자식 카드를 세로로 압축한다. 스크롤 컨테이너는 블록 뷰포트로 두고 안에 `.w_full().flex().flex_col()` 래퍼와 각 자식 `.flex_none()`을 둔다(`crates/app/src/diff.rs` 참고).
- 모달(`diff-modal`, `palette`, `in_dialog()`) 뒤에 하단 빈 입력 카드를 숨길 때도 `Esc` 키를 받으려면 모달 안에 0px 숨김 `self.input`을 마운트해야 한다.
- 실제 `/Applications/Jihwi.app` 창을 백그라운드에서 점검할 때는 `orca computer`를 쓰되 `--restore-window`는 넘기지 않는다. 종료가 필요하면 `pkill` 대신 `osascript`를 쓴다.
- macOS의 임시 폴더는 `/var`와 `/private/var` 두 이름을 쓴다. 경로를 비교하는 시험은 `canonicalize()`한 경로를 쓴다.
- `preview`가 끝에 찍는 프레임 시간은 컴퓨터가 바쁘면 몇 배로 늘어난다. 한가할 때 중앙값은 4.86ms였다. 느려진 것 같으면 이전 빌드와 번갈아 잰다.
- 앱 테스트에서 합치기는 `enter`를 두 번에 나눠 누른다. 한 번에 보내면 확인창이 뜨기 전에 눌려 가끔 실패한다.
- 옛 소스와 견줄 때는 `target`을 따로 쓴다. 같은 폴더를 쓰면 옛 코드로 빌드된 결과가 남는다.
- 앱 테스트에서 시계를 오래 돌릴 때는 `set_reduce_motion(true)`를 켠다. 켜지 않으면 작업 중 불빛의 타이머 때문에 수십 초가 걸린다.
- 앱을 꺼도 앱이 띄운 세션은 `jihwi host` 프로세스에 남는다. `9c7ae41`까지의 버전은 끄면 세션도 끝나므로, 그 버전을 바꿀 때는 도는 세션이 없는지 먼저 본다.
- host와 주고받는 말을 바꾸면 `host.rs`의 `VERSION`을 올린다. 버전이 다르면 도는 세션에 붙지 못하므로 되도록 바꾸지 않는다.

앱의 자료는 `~/Library/Application Support/jihwi`에 있다. `events.sqlite`는 관측 기록, `runs.sqlite`는 나눈 작업과 확인 기록, `settings.json`은 설정이다. 도는 세션의 소켓과 목록은 `~/.jihwi/hosts`에 있다. 작업용 폴더는 `~/.jihwi/worktrees`다.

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
| `⌘K`가 적던 글을 지움 | 새 작업, 찾기(새 작업 글), 세션 메시지, 승인 답변, 완료 명령 입력·편집, 확인창 등에서는 `⌘K`를 막아 글을 지킨다. 입력이 비어 있거나 기존 세션을 찾는 중에는 열린다. 오른쪽 클릭 메뉴는 채팅에 적던 글을 그대로 두고, 새 작업에 적던 글은 `⌘N`에서 되살린다. |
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
| worktree에 `.env`·의존성 누락 및 합치기 diff 미리보기 부재 | `Repo::prepare`가 `.gitignore`에 든 `.env*`(예시 파일 제외), `node_modules`, `.venv`, `venv`만 심볼릭 링크로 잇는다(`node_modules`는 뒤에 복제로 바꿈). 합치기 확인창에는 `Repo::diff_stat` 파일 증감 요약을 함께 보여준다 |
| 폴더별 완료 명령과 `⌘P` 계획 초안 유실 | `Settings::folder_checks`에 폴더별 완료 명령을 저장해 다음 `⌘T`에 미리 채우고, `Mode::Plan`을 `esc`로 닫으면 `saved_plan`에 남겨 `⌘P`로 다시 연다 |
| `⌘N` 새 작업 화면의 모델 검색·Finder·새 폴더·원격 브랜치 부재 및 상단 잘림 | `render_draft`를 고정 헤더(프롬프트 + 폴더/Finder/실행 위치/브랜치/모델 칩 바 + 추천 이유)와 스크롤 본문(`max_h(260)`)으로 분리했다. 최근 폴더 기억(`Settings::recent_folders`), Finder 선택기(`⌘O`), 없는 경로의 `+ 새 폴더 만들기`, 검색 가능한 모델 피커(`⌘M`), `현재 폴더`/`새 워크트리` 토글 및 로컬·원격(`origin/*`) 브랜치 피커(`⌘G`, `tab`으로 `git fetch`)를 추가했다 |
| 긴 세션 채팅 전달로 인한 압축 누락·연쇄 할루시네이션, 인계 시 목표 변질, 공유 원장·규칙 기록 부재 | `crates/core/src/ledger.rs`를 추가해 ① 1,000자 초과 릴레이·단계 지시·`@세션` 지시를 `~/.jihwi/packets/*.md`와 SQLite `packets`에 저장하고 채팅엔 짧은 포인터만 전달, ② 인계와 수동 교체(`⌘⇧H`, 0 AI 비용)를 3계층 체크포인트(불변 목표 원문 + Rust 자동 수집 git/검증/작업 상태 + 맥락 메모)로 `~/.jihwi/handoffs/*.md`와 SQLite `handoffs`에 저장, ③ `runs.sqlite`에 `rules`·`packets`·`handoffs`·`work_events` 테이블과 `~/.jihwi/ledger.md` 스냅샷을 추가해 감독 봇(`⌘B`)에 연동하고 [RULES.md](RULES.md)로 문서화했다 |
| PC 자원·구독 부하를 무시한 정적 세션 상한·모델 배치 | `HostMetrics::pressure()`와 `effective_session_limit`으로 PC CPU·메모리 압박도에 따라 동시 실행 세션 수를 조절(완화 시 대기 단계 자동 재개)하고, `Rules::route_with_resources`·`Run::rebalance_waiting`으로 가벼운 작업을 유휴 프로바이더로 분산 및 `High` 압박 시 `effort`를 낮춘다(AI 비용 0) |
| 완료되어 할 일이 없는 세션 카드 미구분 및 특정 세션 선택 삭제 부재 | `Theme::done` 배경·은은한 녹색 테두리로 완료 확인 통과(`finished(Scope::Passed)`) 카드를 구분하고, `⌘D` / `⌘+클릭` 다중 선택(`picked`) 후 `⌘E` 일괄 끝내기 · `⌘⌫` 일괄 삭제(`삭제` 확인어 필수) · `esc` 선택 해제를 지원한다 |
| `Antigravity.app` 데스크톱 세션 미감지 | `process::extract_procs`가 `Antigravity.app`의 공유 `language_server`도 식별해 `agy::sessions`가 `.gemini/antigravity` 대화·요약을 함께 읽고, `pid: None` + `control::in_app`으로 앱 전체 종료를 막는다. `transcript.rs`도 앱 대화 기록 경로를 함께 찾는다 |
| 채팅 입력·보기·파일 첨부 불편 | `TextInput`을 멀티라인(`⇧↩` 줄바꿈, 여러 줄 붙여넣기, 최대 6줄 자동 확장)으로 고치고, 채팅 내 코드블록 구분·메시지/코드 `복사`·연속 명령 `▸/▾` 펼치기·채팅 넓게 보기(`⌘⇧F`)·세션별 초안 보존·전송 히스토리(`⌥↑`/`⌥↓`)·`@파일` 자동완성·`⌘O` 파일 첨부를 추가했다 |
| 앱 종료 시 백그라운드 `claude -p /usage` 등 고아 프로세스 잔류 | `crates/core/src/provider/command.rs`의 `execute()`·`json_lines()`가 `living::spawn` 대신 raw `.spawn()`을 쓰던 문제를 발견해 둘 다 `living::spawn`으로 전환하고 `child.wait()` 완료까지 핸들을 유지하도록 고쳤다 |
| 다수 파일 코드 Diff 모달에서 파일 카드가 세로로 압축(뭉개짐)됨 | `crates/app/src/diff.rs`의 스크롤 영역을 블록 뷰포트 + 내부 flex column + 각 카드/헤더/줄 `.flex_none()`으로 분리하고 `모두 접기/펼치기` 토글과 12파일 레이아웃 회귀 테스트를 추가해 실제 28파일 Diff에서 검증했다 |

## 남은 일

### 1. 아직 확인하지 못한 것

`c3248d2`에서 확인하지 못한 것은 맨 위 표에 있다.

- **워크플로우를 실제 앱 창에서 쓰기.** 화면은 `preview` 그림과 키 입력 테스트로만 봤다. 마우스로 끌어 잇기와 `⌘⇧S` 연결도 앱 창에서 해 보지 않았다. agy가 MCP 도구를 실제로 부르는 것도 확인하지 못했다. 터널을 거친 진짜 Sentry·GitHub 웹훅, `⌘S`로 만든 스킬을 Claude Code에서 부르기, 하루 넘게 켜 둔 일정도 확인하지 못했다.
- **codex의 `untrusted` 폐지.** 문서에서는 폐지됐고 app-server 0.180.0은 아직 받는다. codex를 올리면 `grant` 예제로 확인한다. 이유는 [ARCHITECTURE.md](ARCHITECTURE.md)에 있다.
- **사용자가 직접 띄운 작업 세션이 있는 상태에서 Dock `종료` 확인.** 빈 세션 상태에서 `tell application "Jihwi" to quit` 종료(2.06초)와 경고창 단위 테스트(`quitting_warns_about_running_work`), 그리고 `provider/command.rs` 고아 프로세스 수정·`/Applications/Jihwi.app` 재설치까지는 끝났다. 실제 도는 세션이 있을 때 경고·정리까지 한 번 직접 확인하면 된다.
- **충돌 풀기의 교차 검토 실전 확인.** 모의 테스트는 통과했다. 2026-12-30 `pair` 실행에서도 `검토를 맡길 다른 구독이 없음`으로 건너뛰었다(충돌 풀기와 재합치기는 정상 통과).
- **Orca의 답 없는 질문(`question_status`가 `pending`).** 2026-12-30 `orca orchestration inbox --limit 500 --full --json` 기준 500건 중 `question` 6건이 모두 `answered`이고 `pending`은 0건이었다.
- **실제 macOS 2벌식 한글 키보드로 멀티라인 조합 입력 체험.** `EntityInputHandler` 기반 멀티라인 한글 IME 단위 테스트(`multiline_korean_ime_composes_and_reports_line_bounds`)는 통과했으나, 물리 키보드로 앱 창에서 직접 조합하는 체감 확인은 남겨 두었다.

### 2. 정하지 않은 값

써 보고 고칠 시작값이다. 바꾸기 전에 사용자에게 묻는다.

- 전체 세션 상한 6개, 작업 하나의 최대 5개, 작업판의 세션 3개
- 단계를 맡기는 횟수 3번, 교차 검토 2번
- 워크플로우의 하루 상한 20번, 끝맺지 않은 실행 5개, 같은 웹훅을 묶는 시간 60분

## 지난 작업 기록

오래된 것부터 적었다. 그때의 사실이므로 지금 상태와 다를 수 있다.

- [PLAN.md](PLAN.md)의 M1~M5, 리뷰 문제 7건, `.app` 묶음, GitHub Actions, 여러 작업 동시 실행, 충돌 풀기, PC·세션 CPU/메모리/활성 시간 모니터링 및 프로세스 목록(`⌘U`), 감독 봇(`⌘B`) 및 `@세션` 직접 전달, `⌘N` 새 작업 재설계(최근 폴더·Finder·새 폴더·모델 검색·로컬/원격 브랜치·워크트리 `.env` 링크), 파일 패킷화·3계층 체크포인트 인계·SQLite 공유 원장(`ledger.rs`·`⌘⇧H`), 자원 압박 기반 동적 할당, 완료 카드 색상(`Theme::done`) 및 다중 선택 일괄 끝내기/삭제(`⌘D`·`⌘E`·`⌘⌫`), `Antigravity.app` 세션 감지, 채팅 멀티라인·코드블록·복사·명령 펼치기·넓게 보기(`⌘⇧F`)·초안/히스토리(`⌥↑`/`⌥↓`)·`@파일` 자동완성·`⌘O` 파일 첨부까지 끝냈다.
- **워크플로우와 봇(`⌘R`)을 만들었다.** 그래프 설계, 우리말로 만들고 고치기, 직접·일정·연쇄·웹훅·스킬 발동, 단계별 실행 기록과 "이 단계부터 다시", 봇의 역할·모델·기억을 지원한다. 구조는 [ARCHITECTURE.md](ARCHITECTURE.md#워크플로우), 이유는 [DECISIONS.md](DECISIONS.md) 26, 27번에 있다.
  - 화면에서 직접 그리고 고치기(단계 더하기, 칸 고치기, 끌어서 잇기, `⌘Z`), MCP(`jihwi mcp`)와 스킬로 제안하기, `⌘⇧S`로 CLI에 연결·해제를 지원한다. 밖에서 온 변경은 사람이 저장해야 적용된다(28번).
  - 사용자가 정한 것: 웹훅으로 시작한 실행의 명령은 사람이 승인하고, 하루 20번과 끝맺지 않은 실행 5개 상한을 유지한다. Orca 연동은 아직 쓰고 있어 그대로 둔다.
  - 실제 CLI로 확인한 것(2026-12-30): Claude Code와 Codex가 MCP로 워크플로우를 읽고 제안을 남겼고 원본은 바뀌지 않았다. 세 CLI의 연결·해제 명령은 임시 HOME에서 확인했다. `flow` 예제가 `curl` 웹훅 → 세 봇 조사(claude, agy) → 판정 → 수정 → QA → 자동 합치기를 74초, 5세션으로 끝냈다. 명령 하나는 사람 승인이 필요했다. 우리말로 그리기는 claude와 codex에서 한 번씩 성공했다.
  - 처음 실행에서 읽기 전용 agy 봇이 `git log`와 앞 결과 패킷을 읽지 못해 판정이 `사람`으로 끝났다. 읽기 명령 허용(`Ask::only_reads`)과 지시 원문 전달로 고쳤다.
- 워크플로우와 진행 표시는 `f92f1c1`까지 `main`에 푸시했다. 그 앞의 일도 모두 `main`에 올렸다(`f608e57` 이후 실전 검증 중 고친 `provider/command.rs` 고아 프로세스 수정, 멀티라인 한글 IME 단위 테스트, 이 문서 갱신 포함).
- **마지막에 더한 것(2026-12-30):** 워크플로우 직접 조립 고르기(`flow_make.rs`), 새 작업의 처리 방식·권한과 설정의 기본값(`manner.rs`), claude 자동 압축 설정, agy 파일 수정 요청 알아보기. 권한 단계는 세 CLI로 실제 확인했다.
- **화면을 새로 그렸다(2026-12-30).** 배치는 [DESIGN.md](DESIGN.md)에 있다. 그림은 `preview <폴더> <graph|works|trust|flows|guide|bots|frames> [dark|light]`로 나눠 동시에 만들 수 있다. 릴리스 빌드의 CPU 프레임 시간은 중앙값 5.8~7.2ms다.
- **T3 Code 설정에서 골라 넣은 것(2026-12-30):** 나중에 보기(`⌘⇧L`), 일하는 동안 잠들지 않기, 끊긴 세션 저절로 잇기, 사용량이 떨어지면 다른 모델, 새 워크트리에서 시작, 원격의 최신 커밋에서 시작, 다 쓴 워크트리 지우기. 모두 처음에는 꺼져 있다. CLI 새 버전 확인, 브랜치 이름 방식, 프로젝트별 기본값, PR 합치기 설정은 넣지 않았다.
- **세션 메뉴와 끝나면 리뷰(2026-12-30):** 세션을 오른쪽 클릭하거나 `세션 설정`을 눌러 권한, 모델, 리뷰, 결과 넘기기, 나누기를 바꾼다. 리뷰 프롬프트는 `claude`(haiku)와 `codex`(gpt-6-luna)로 한 번씩 불러 심어 둔 버그를 찾는 것을 봤다. 앱 창에서 끝까지 돌려 보지는 않았다.
- **끝나면 QA와 봇(2026-12-31):** 세션마다 QA와 도구를 정하고, `봇`(`⌘⇧B`) 화면에서 봇을 만들어 세션 묶음을 맡기거나 직접 시킨다. 앱이 판단해 세션을 더 띄우는 일은 봇의 `묻지 않고 시키기`로 정하며 처음에는 꺼져 있다. `qa` 예제로 확인한 것: claude(sonnet)가 `ego-browser`로 시험 페이지를 눌러 심어 둔 버그 2개를 찾았고, 봇의 판단도 한 번 맞았다. codex는 `명령까지 허용`에서 서버와 브라우저를 띄우지 못했다. 앱 창에서 끝까지 돌려 보지는 않았다. 앱을 끄면 돌던 QA와 세션을 돌보던 봇의 판단은 결과를 잃는다.
- **봇의 책임과 기억(2026-12-31):** 봇이 직접 하는 일을 장부에 남기고, 다른 모델이 완료 기준을 확인해야 끝낸다. 되풀이하는 일은 봇의 일정으로 시작한다. 기억은 사람이 승인한 것만 쓴다. 이유와 만들지 않은 것은 [DECISIONS.md](DECISIONS.md) 33번에 있다. `errand` 예제로 claude(sonnet), codex(gpt-6.2-sol), agy(gemini-helium-low)가 빠진 항목과 다 된 일을 맞게 가리는 것을 봤다. codex는 파일을 명령으로 읽으므로 프롬프트에서 명령을 모두 막으면 아무것도 확인하지 못한다. 앱 창에서 끝까지 돌려 보지는 않았다.
- **봇 화면의 입력칸과 지도의 봇(2026-12-31):** 봇을 만들고 고칠 때 아래 입력줄 대신 누른 줄에서 바로 적는다. 봇은 세션 지도에 노드로 나온다.
- **화면 다듬기(2026-12-31):** 승인과 확인을 카드와 가운데 창의 단추로 끝내고(`dialog.rs`), `감독 봇`을 봇 화면의 첫 탭 `전체에 묻기`로 합쳤다.
- **눌러서 고치기와 화면 정리(2026-12-31):** 워크플로우의 이름, 단계, 시작하는 때를 누른 자리에서 고친다(`flow_tune.rs`). 새 작업과 대화 머리는 자주 쓰는 것만 보이고, 설정의 값은 눌러서 편다. 계획, 진행, 확인 기록은 오른쪽 패널(`view.rs`의 `render_side`)에 있다. 입력줄 아래의 말은 급한 정도에 따라 색이 다르다(`alert.rs`). 견본 화면과 테스트로 확인했고 실제 앱 창에서는 아직 써 보지 않았다.
- **봇과 워크플로우 잇기, 봇 운영 문서 반영(2026-12-31, `a340abf` 뒤):** 승인 요청 화면을 없앴다가 아래에서 다시 만들었다. 봇이 이어 둔 워크플로우를 시작한다(`crew.rs`의 `start_handler`). 워크플로우 화면은 하는 일마다 색과 그림이 다르다. 미리 돌려 보기(`rehearse.rs`), 앞 버전, 놓친 일정, 모두 멈추기, API 키 막기를 넣었다. 문서 의견의 판정은 [DECISIONS.md](DECISIONS.md) 35번에 있다.
  - 실제 CLI로 확인한 것: 가짜 `ANTHROPIC_API_KEY`, `CODEX_API_KEY`를 둔 채 `flow` 예제가 구독으로 끝까지 갔다(79초, 5세션). `care` 예제에서 세 CLI가 문제에 맞는 워크플로우를 골랐다(6번 모두). codex는 처음에 맡긴 일과 별개라며 넘겨 프롬프트를 고쳤다.
  - 확인하지 못한 것: 실제 앱 창에서 봇이 워크플로우를 시작하고 결과를 다시 보는 전체 흐름. 테스트로만 봤다.
- **승인 화면과 봇 화면 다시 만들기(2026-12-31, `2ae9185` 뒤):** 요청을 한 목록에서 보고 그 자리에서 답한다(`inbox.rs`). 봇은 목록에서 골라 `일`, `기억`, `설정`으로 본다. 계획, 진행, 실행 기록, 워크플로우 제안에 단추를 두었고, 승인·봇·워크플로우 화면에서 다른 화면을 바로 연다. 이유는 [DECISIONS.md](DECISIONS.md) 38번에 있다.
- **완료 판정과 답 표시(2026-12-31, `e1b395b` 뒤):** 봇마다 `확인 명령`을 두고, 앱이 실행한 결과와 세션이 실행한 명령의 기록(`ran.rs`)을 판정하는 모델에 준다. 사람을 기다리는 일은 `다시 확인`할 수 있다. 채팅의 제목, 표, 목록을 꾸며서 그린다(`prose.rs`). 이유와 실제 모델로 확인한 것은 [DECISIONS.md](DECISIONS.md) 36, 37번에 있다.
  - 실제 봇이 만든 랜딩 사이트의 일을 창 없이 그린 앱 화면에서 `다시 확인`으로 눌러 `사람이 정해야 함`이 `끝냄`이 되는 것을 봤다(29초). 실제 앱 창에서도 `확인 명령`이 거절되고 저장되는 것과 `다시 확인`이 `끝냄`이 되는 것을 봤다.
  - `Bot.check`를 적은 봇 파일은 이 앞의 앱이 읽지 못한다.
- **충돌 방지(2027-01-01, `b1fc014` 뒤):** 한 폴더에서는 한 세션만 고친다(`ground.rs`). 겹치면 새 워크트리에서 시작하거나 기다리고, 끝난 결과는 승인 화면에서 합친다. 합친 상태에서 완료 명령을 실행하고, 두 세션이 같은 파일을 고치면 알린다. 규칙은 [ARCHITECTURE.md](ARCHITECTURE.md), 까닭은 [DECISIONS.md](DECISIONS.md) 39번에 있다.
- **빨리 멈추기(2027-01-01, `5573aa5` 뒤):** 같은 실패면 사람에게 넘기기, 비밀값 찾기(`leak.rs`), 검사 파일을 고치면 앱이 합치지 않기, 합치기 시험 운영, 명령 단계를 저장한 뒤 실행하기. 까닭은 [DECISIONS.md](DECISIONS.md) 40번에 있다. `merge = "trial"`을 적은 워크플로우 파일은 이 앞의 앱이 읽지 못한다.
- **되돌리기, 남은 작업, 물음, 이슈에서 PR까지(2027-01-01, `f6909ce` 뒤):** 합친 뒤 원래 폴더에서 다시 확인하고 실패하면 되돌릴지 묻는다(`undo.rs`). 끝낸 세션의 합치지 않은 작업을 승인 화면에 올린다. 세션이 선택지로 물으면 골라서 답한다(`choose.rs`). 라벨이 붙은 GitHub 이슈로 워크플로우를 시작하고, 사람이 눌러 PR을 만든다(`issues.rs`, `core/src/github.rs`). 까닭은 [DECISIONS.md](DECISIONS.md) 41~43번에 있다.
  - 실제로 확인한 것: claude와 codex가 묻고 답을 받아 이어서 일하는 것, `gh`로 공개 저장소의 이슈를 읽는 것.
  - 확인하지 못한 것: 진짜 GitHub 저장소에 브랜치를 올리고 PR을 만드는 것. 가짜 `gh`와 로컬 원격으로만 시험했다. 네 가지 모두 실제 앱 창에서는 눌러 보지 않았다.
  - `kind = "issue"`를 적은 워크플로우 파일은 이 앞의 앱이 읽지 못한다.
- **경쟁력·UX/UI 전면 개선 및 실앱 검증(2027-01-01, `c3248d2` → `e9e4c03`):** 인앱 코드 Diff 엔진·뷰어(`core/src/diff.rs`, `app/src/diff.rs`), 외부 에디터·터미널·Finder 핸드오프(`core/src/external.rs`, `menu.rs` `Page::External`), 코드 문법 강조(`prose.rs`), 승인 화면 긴급도 탭·버튼 순서 통일·0.4초 잠금 시각화(`inbox.rs`, `desk.rs`, `crew.rs`), 세션 지도 줌·맞추기·드래그 패닝(`view.rs`, `command.rs`), 워크플로우 편집 어포던스(`flow_view.rs`), 워크트리 폴더명 `0` 버그 수정(`ground.rs`), 새 작업 `글 고치기`·모드 배지·메뉴 배치·`작업 중` 용어 통일을 구현하고 테스트 490개와 GitHub Actions(`53110623397`)를 통과했다. `/Applications/Jihwi.app`을 교체 설치해 실제 창에서 검증하는 중 다수 파일 Diff 카드 압축 버그를 찾아 수정·재설치·재확인까지 마쳤다. 까닭은 [DECISIONS.md](DECISIONS.md) 44~46번에 있다.
- 실제 CLI 및 로컬 검증(2026-12-30)으로 확인한 것:
  - 분담(claude, codex, agy, `mixed`), 토론(세 구독) — 이전 확인
  - 작업판(codex 이전 확인 + **claude 43초/3세션, agy 49초/4세션 통과**; 두 쪽 모두 `packets/step-*.md` 파일 패킷 읽기 확인)
  - 같은 저장소의 두 작업과 충돌 풀기(`pair`, **75초+38초 통과**, 동시 3세션 제한 준수, `README.md` 충돌 해결 및 재합치기 확인)
  - `probe`(48.1초, 활성 세션 9개·`Antigravity.app` 포함·관계 84개/전체 2092개·3개 구독 예산 수집)
  - `preview` 릴리스 측정(CPU 프레임 시간 중앙값 10.28ms, 99% 80.64ms, 최대 812.99ms — 활성 세션 9개 동시 실행 환경 기준; 한가할 때 이전 기준은 4.86ms)
  - 실제 `/Applications/Jihwi.app` 종료(`osascript -e 'tell application "Jihwi" to quit'`, 2.06초 종료) 중 `claude -p /usage`가 PPID 1로 남는 버그를 발견해 `crates/core/src/provider/command.rs`를 수정했다.
