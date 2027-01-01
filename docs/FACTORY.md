# 소프트웨어 팩토리 분석

2027-01-01 기준. Jihwi의 팩토리를 만들기 전에 참고한 오픈소스가 일을 어떻게 처리하고, 제어하고, 감시하는지 코드로 확인해 적었다. 끝에는 Jihwi와의 차이와 만들 순서를 적었다.

## 무엇을 어떻게 봤나

- 대상: [`ski043/marshal-factory-v2`](https://github.com/ski043/marshal-factory-v2)의 `641b310`(2026-12-17, MIT). TypeScript이고 Render의 Workflows, Sandbox, Postgres 위에서 돈다.
- 패키지 안의 호출 관계는 언어 서버(LSP)의 심볼, 호출, 참조 기능으로 봤다. 의존성을 설치하지 않아 `@factory/*` 패키지를 넘는 호출은 LSP가 잇지 못했다. 이 부분은 import와 검색으로 잇고 코드를 읽어 확인했다.
- 코드를 읽기만 했고 실행하지 않았다. 아래의 "한다"는 코드에 그렇게 적혀 있다는 뜻이다.
- 깊이 보지 않은 것: 웹 화면의 구성, Slack과 Linear 연동, 로그인과 키 보관, 스냅샷 만들기, 비용 집계.

## 지도

```mermaid
flowchart TD
  hook["GitHub 웹훅"] --> ingest["ingest: 라벨과 권한 확인"]
  poll["5분마다 pollSources"] --> ingest
  ingest --> intake["intake: 작업 등록"]
  person["사람: 대시보드, 이슈 댓글"] --> intent["submitIntent: 의도만 기록"]
  intake --> wake[("job_wakes: 깨울 시각")]
  intent --> wake
  hook --> wake
  cron["1분마다 cron → reconcile"] --> wake
  wake --> advance["advanceJob"]
  advance --> next["nextJobStep: 다음 할 일 하나"]
  next --> perform["performJobStep: 실행"]
  perform --> log[("events: 추가만 하는 기록")]
  log --> next
  perform --> turn["runTurn: 에이전트 한 차례"]
  turn --> driver["샌드박스 안의 driver"]
  driver --> log
  turn --> pr["openPr"]
  perform --> checks["runChecks: 새 샌드박스에서 검사"]
  perform --> effect["performEffect: 합치기, 되돌리기, 댓글"]
  pr --> wake
  turn --> wake
```

핵심은 `advanceJob`의 반복 하나다. 지금까지의 기록을 읽고, 할 일을 하나 정하고, 실행하고, 결과를 적는다.

| 하는 일 | 코드 |
| --- | --- |
| 이슈 받기, 중지, 답 받기 | `packages/sources/src/ingest.ts:59` `ingest` |
| 사람의 의도 기록 | `packages/db/src/intents.ts:416` `submitIntent` |
| 작업 깨우기 | `packages/db/src/wakes.ts:66` `kickJob` |
| 한 작업을 진행하는 반복 | `apps/workflows/src/job/advance-job.ts:49` `advance` |
| 다음 할 일 정하기(입출력 없음) | `packages/core/src/job-steps.ts:1169` `nextJobStep` |
| 정한 일을 실행 | `apps/workflows/src/job/perform.ts:26` `performJobStep` |
| 에이전트 한 차례 | `apps/workflows/src/turn/run-turn.ts:20` `runTurn` |
| 에이전트의 출력 따라가기 | `apps/workflows/src/turn/stream-turn.ts:20` `streamTurn` |
| PR 만들기와 갱신 | `apps/workflows/src/pr/open-pr.ts:33` `openPr` |
| 깨끗한 환경에서 검사 | `apps/workflows/src/checks/run-checks.ts:53` `runChecks` |
| 밖에 쓰는 일 | `apps/workflows/src/job/effects.ts:247` `performEffect` |
| 1분마다 전체 살피기 | `apps/workflows/src/reconcile/reconcile.ts:170` `reconcile` |
| 모든 기록이 지나는 곳 | `packages/db/src/store.ts:161` `insertEvents` |

## 처리 과정

### 작업의 상태

`packages/core/src/stages.ts:4`에 상태가, 35줄부터 허용된 이동이 표로 있다. 표에 없는 이동은 거절하고 그 사실을 남긴다.

```text
queued → triage → investigating → implementing → verifying → pr → merged
                                      ↑                        │
                                      └─ CI 실패, 충돌, 리뷰 ───┘
어디서든 → waiting (사람의 답을 기다림) → queued
어디서든 → failed → (사람이 다시 시도) → queued
```

에이전트는 `report_stage`로 자기 단계를 알릴 뿐이다. `merged`는 에이전트가 알릴 수 있는 단계에 없다.

### 다음 할 일 정하기

`nextJobStep`은 판단 함수 16개를 정해진 순서로 묻는다(`packages/core/src/job-steps.ts:1150`). 먼저 답한 쪽이 이긴다. 모두 기다리라고 하면 가장 이른 시각에 다시 깨어난다.

1. 중지 → 2. 샌드박스 정리 → 3. 사람의 메시지와 끼어들기 → 4. 에이전트 생존 확인 → 5~6. PR 만들기와 재시도 → 7. PR 상태 읽기 → 8. 검사 → 9. 새 시도 → 10. 답 받은 질문 → 11. 시작 → 12. 사람이 시킨 명령 → 13. CI, 충돌, 리뷰와 합치기 판정 → 14. 밖에 쓰기 → 15. 이슈에 알리기 → 16. 합친 뒤 지켜보기

중지가 맨 앞이라 어떤 상태에서도 먼저 처리된다. 이 함수는 입출력이 없어 시험이 쉽다. LSP로 본 참조 192곳은 모두 정의와 테스트 쪽이었고, 실제로 부르는 곳은 `advance` 하나다.

### 에이전트 한 차례

`nextTurnStep`(`packages/core/src/turns.ts:175`)이 순서를 정한다.

샌드박스 예약 → 연결 → 코드 받기 → 저장소 준비 명령 → 에이전트 시작 → 출력 따라가기 → 끝맺기 → PR

- 출력은 번호가 붙은 줄로 샌드박스의 파일에 먼저 적힌다. 밖에서는 마지막으로 저장한 번호 다음부터 읽는다. 연결이 끊겨도 이어 읽고, 번호가 빠지면 잘못된 것으로 보고 멈춘다.
- 에이전트는 요구가 모호하면 질문 하나와 선택지 2~3개를 남기고 차례를 끝낸다. 무엇이 모호한 것인지는 에이전트에 주는 스킬(`packages/driver/src/bin/skills/factory/SKILL.md`)에 예시와 함께 적혀 있다.

### PR을 올린 뒤

`decideLoops`(`packages/core/src/job-steps.ts:652`)가 아래 순서로 본다. 모두 같은 세션을 이어 쓰고, 실패 기록이나 리뷰의 글을 함께 준다.

| 일 | 다시 시키는 상한 | 같은 일 막기 |
| --- | --- | --- |
| 충돌 | 3번 | 커밋마다 한 번 |
| CI 실패 | 3번 | 커밋마다 한 번 |
| 사람의 리뷰 | 5번 | 리뷰마다 한 번 |
| 한 시도의 모든 차례 | 15번 | |

공장이 올린 커밋이 아니면 이 반복을 돌리지 않는다.

### 합치기

`decideMerge`(`packages/core/src/merge-decision.ts:141`)는 이유를 둘로 나눈다.

- **누구도 합칠 수 없는 까닭:** CI 실패, 충돌, 변경을 요구한 리뷰, 공장이 만들지 않은 커밋, `.github`이나 검사 설정을 고침.
- **공장이 스스로 합치지 않는 까닭:** CI가 없음, 에이전트가 확신하지 못함, `package.json`을 고침, 반복 상한에 닿음, 자율도가 꺼짐.

자율도는 `off`, `trial`(합쳤을 것이라고만 적음), `auto`다. 합치기 직전에 같은 조건을 한 번 더 보고(`mergeGate`), 판정한 커밋이 그대로일 때만 합친다.

별도 샌드박스의 `runChecks` 결과는 `MergeInput`에 들어 있지 않다. 합치기를 막는 것은 GitHub의 CI이고, `runChecks`는 사람이 보는 증거다.

### 합친 뒤

60분 동안 `main`의 CI를 본다(`packages/core/src/watch.ts:61`). 합치기 직전 커밋의 결과와 견줘, 이번 합치기로 새로 깨진 것이 분명할 때만 되돌린다. 전부터 깨져 있었거나 견줄 결과가 없으면 되돌리지 않고 그 까닭을 적는다.

## 제어

대시보드는 작업의 상태를 직접 바꾸지 않는다. 의도를 기록하고 작업을 깨우면, `advanceJob`이 읽고 처리한다.

| 사람이 하는 일 | 처리 |
| --- | --- |
| 중지 | 실행 취소 → 샌드박스에 중지 파일 → 30초 뒤 에이전트 강제 종료. 5분이 지나도 끝나지 않으면 포기하고 끝낸다. 전달조차 못 했으면 샌드박스까지 없앤다(`job-steps.ts:507`) |
| 메시지 | 도는 차례에 전한다. 적용되지 않았으면 다음 차례를 새로 만들어 반드시 전한다(`job-steps.ts:553`) |
| 끼어들기 | 지금 차례만 멈춘다. 작업은 실패가 되지 않는다 |
| 답하기 | 질문 번호에 묶인다. 질문 전에 쓴 댓글은 답으로 보지 않는다 |
| 직접 맡기 | 맡은 동안 공장이 시작하는 일(CI 고치기, 자동 합치기)을 멈춘다. 상태 읽기와 중지는 계속한다(`packages/core/src/takeover.ts:67`) |
| 다시 시도 | 새 브랜치에서 시작하고 앞 시도가 실패한 까닭을 준다. 처음까지 합쳐 다섯 번이다. 앞 PR은 닫는다 |
| 합치기 승인 | 화면에서 본 커밋에만 유효하다 |
| 이슈의 라벨 떼기 | 작업을 중지한다. 실제로 떼어졌는지 다시 읽고 나서 한다 |

동시에 도는 작업은 기본 3개다. 한 차례는 3시간까지다. 금액이나 토큰의 상한은 확인한 코드에서 찾지 못했다. 횟수와 시간으로만 막는다.

## 감시

| 보는 것 | 기준 | 하는 일 |
| --- | --- | --- |
| 때가 된 작업 | 1분마다 | 깨운다. 한 번에 38개까지, 오래 기다린 것부터 |
| 에이전트의 침묵 | 2분 동안 새 기록 없음 | 실행이 살아 있는지 묻는다. 죽었으면 이어서 시작하고, 다섯 번째 실행까지 죽으면 실패(`job-steps.ts:358`) |
| 샌드박스 안의 실행기 | PID와 시작 시각, 부팅 ID | PID가 재사용돼도 다른 프로세스로 안다(`packages/driver/src/bin/claim.ts:71`) |
| 주인 없는 샌드박스 | 10분마다 | 없앤다 |
| PR과 CI | 웹훅. 평소 60분, 웹훅이 2시간 조용하면 5분마다 직접 읽음 | 상태 기록 |
| 놓친 이슈 | 5분마다 | 다시 읽는다 |
| 감시자 자신 | 마지막 실행 3분 넘음 경고, 15분 넘음 오류 | 상태 화면에 표시(`packages/core/src/health.ts:222`) |
| 되풀이되는 내부 오류 | 1분부터 두 배씩, 최대 60분 | 세 번 이어지면 사람의 할 일에 올린다 |

사람이 볼 것은 할 일 목록 하나로 모인다(`packages/core/src/inbox.ts`): 질문, 막힘, 되돌리기 실패 → 검토할 PR, 놀고 있는 작업 → 실패한 작업.

## 중간에 죽어도 이어지는 까닭

- 상태를 따로 고치지 않고, 추가만 하는 기록에서 계산한다.
- 기록마다 겹치지 않는 열쇠가 있다. 같은 일을 두 번 적어도 한 번만 남는다.
- 읽은 뒤에 기록이 늘었으면 쓰기를 거절하고 다시 판단한다.
- 밖에 쓰는 일은 시작을 먼저 적는다. 결과를 모르면 GitHub을 읽어 이미 됐는지 보고 다시 한다. 6번까지다.
- 일부러 죽이는 지점을 코드에 두고 이어지는지 시험한다(`apps/workflows/src/crash-suite.test.ts`).

## Jihwi와의 차이

| | 참고한 공장 | Jihwi |
| --- | --- | --- |
| 도는 곳 | 클라우드. 늘 켜짐 | 사용자의 맥. 앱이 켜져 있을 때 |
| 격리 | 샌드박스 | git worktree와 권한 확인 |
| 이슈 읽기 | 웹훅과 5분마다 읽기 | 60초마다 읽기 |
| 요구가 모호할 때 | 질문을 이슈에도 올리고 답을 기다림 | `ask` 단계에서 앱 안에서 사람을 기다림 |
| 완료 확인 | CI와 별도 샌드박스의 검사 | 완료 명령, 변경 감사, 다른 구독의 교차 검토 |
| 같은 실패 | 커밋마다 한 번, 횟수 상한 | 결과가 같으면 멈춤, 3번 |
| PR을 올린 뒤 | CI, 충돌, 리뷰를 돌려보내고 합칠 때까지 지켜봄 | 60초마다 읽고 돌려보냄. 고친 것을 올릴 때는 사람에게 물음. 합치기는 사람이 GitHub에서 |
| 이슈에 알리기 | 시작, 질문, PR, 실패를 댓글로 | 없음(PR 본문의 `Closes #번호`만) |
| 라벨을 떼면 | 중지 | 다시 읽어 확인한 뒤 멈추고, 이어 할지 버릴지 사람에게 물음 |
| 합친 뒤 실패 | 원인이 분명할 때 스스로 되돌림 | 완료 명령을 다시 실행하고 사람에게 물음 |

처음 견줄 때 가장 큰 차이는 PR 이후였다. 그때 Jihwi는 PR을 만들면 실행을 잊어 CI가 실패해도 알지 못했다. 지금은 지켜본다([DECISIONS.md](DECISIONS.md) 50번).

교차 검토, 변경 감사, PR을 사람이 올리는 규칙은 Jihwi에만 있거나 더 엄격하다. 그대로 둔다.

## Jihwi에 만든 것

가져오지 않은 것: 클라우드 샌드박스, Postgres 기록, 웹훅, 여러 사람의 권한. 혼자 쓰는 맥 앱에는 필요하지 않다.

1. **PR 지켜보기.** 올린 PR을 `runs.sqlite`에 남기고 60초마다 `gh`로 상태, CI, 충돌, 리뷰를 읽는다. 앱을 껐다 켜도 이어진다. worktree는 지우고 기록만 남긴다.
2. **돌려보내기.** CI 실패와 충돌은 3번, 리뷰는 5번까지. 커밋이나 리뷰 하나에 한 번만 한다. 고친 것은 전처럼 완료 명령과 검토를 거친다. 기준 브랜치에서도 실패하는 검사와 기록을 읽을 수 없는 밖의 검사는 사람에게 넘긴다.
3. **다시 올리기는 사람이.** 고친 커밋을 올리기 전에 `승인`에서 묻는다.
4. **제어.** 라벨을 떼거나 이슈를 닫으면 도는 작업을 멈춘다. PR마다 `내가 맡기`로 돌려보내기를 끈다.
5. **감시.** 마지막으로 읽은 시각과 남은 횟수를 워크플로우 화면에 보인다. 세 번 이어서 읽지 못하면 `승인`에 올린다.
6. **순서.** 고칠 차례를 기다리는 PR이 있으면 새 이슈를 맡지 않는다.

이슈에 댓글 달기는 사용자의 이름으로 공개되는 글이라 따로 정한다.

이 저장소의 `jihwi` 라벨이 붙은 이슈로 시험한다. 창 없이 돌릴 때는 `cargo run -p jihwi-app --example operate -- <자료 폴더>`를 쓴다.
