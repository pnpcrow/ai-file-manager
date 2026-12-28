# 변경 기록 — v1 → v1.1 (2026-12-07)

v1 폴더(`../ai-file-manager-v1/`)와 `work-afm1/`은 건드리지 않았다. 스크립트는 `work-afm1.1/`로 복사해 고쳤다.

## 1. 엘렉트로 결정 반영: Del도 매번 확인
| 항목 | v1 | v1.1 |
|---|---|---|
| Del / F8 | 확인 없이 휴지통 + InfoBar [실행 취소] | 「휴지통으로 보낼까요?」 확인 대화상자 |
| Shift+Del | 「파일을 영구 삭제할까요?」 | 「영구 삭제할까요?」 — 경고 아이콘, 위쪽 빨간 띠, "되돌릴 수 없습니다" 배너, 채운 빨간 버튼 |
| 여러 개 선택 | 없음 | 두 대화상자 모두 "5개 항목 · 합계 8.8MB", 이름 3줄, "외 2개" (`*-multi`) |
| 빈 폴더 화면 | 위쪽 InfoBar "파일 3개를 휴지통으로 옮겼습니다 [실행 취소]" | InfoBar 삭제. 상태 막대에 한 줄만("… Ctrl+Z로 되돌리기") |
| 버튼 | 영구 삭제만 있었고 외곽선 빨강 | 휴지통 = accent 채움(기본), 영구 = `danger-fill` 채움(기본 없음) |
| spec.md | 2절 5번, 3.4, 3.6, 4절 4번 | 위 내용으로 고침 (`spec.md` 그 부분과 8절) |
- 화면: `windows-delete-trash`, `windows-delete-permanent`, `windows-delete-trash-multi`, `windows-delete-permanent-multi` (각 Light·Dark). 요청은 "여러 개 하나"였지만 위험한 쪽(영구)도 같은 코드라 둘 다 그렸다.
- GNOME·KDE 삭제 대화상자도 추가: `gnome-delete-{trash,permanent}-{light,dark}`, `kde-delete-…`.
- v1의 `windows-delete-*`(영구 삭제 하나)는 이 폴더에 없다. 필요하면 v1 폴더에 있다.
- 아직 남은 InfoBar: AI 정리 결과 알림(spec 4절 3번). 삭제와 무관하다고 보고 그대로 두었다 — 같이 뺄지는 결정이 필요하다.

## 2. v1에서 남은 것
| 항목 | 결과 |
|---|---|
| Dark 선택 행 | 면 `#262A45` → `#2D3254`(바탕과 1.27 → 1.43:1, 사이드바 위 1.49). 파일 목록·검색 결과 선택 행에 3px accent 막대 추가(Light·Dark 공통). 막대: Dark accent / 바탕 4.49:1, / 선택 면 3.13:1, Light 4.70 / 3.90:1. 그 위 글자: text 10.01, text-2 4.95, accent-text 5.91 (기준 4.5 통과). 면만으로 3:1을 만들면 text-2가 4.5 아래로 내려가 면 + 막대로 나눴다 |
| 16px 앱 아이콘 | 16·20·24px 전용 단순화판. 16: 폴더 + 카드 줄 하나 + 큰 별빛 점. `app-icon-small-compare.png`. `app_icon.ico` 갱신(16·20·24·32·48·64·128·256) |
| 검색 결과 없음 | `windows-search-empty-light/dark` |
| GNOME·KDE 메인 Dark | `gnome-main-dark`, `kde-main-dark` |
| KDE 기본 버튼 | 휴지통 = [휴지통으로 이동], 영구 삭제 = [취소]. 근거·출처 `spec.md` 8절 |
| v1 문구 정정 | v1 spec은 smoke를 "불투명 토큰"이라 썼으나 `backdrop`은 검정 반투명이다. 정정 |

## 3. 토큰
- 바뀜: `bg-selected` Dark. 새로 생김: `danger-fill` (L `#C0292E` 흰 글자 5.84 / D `#C73A3F` 5.12).
- 점검: `contrast-report.tsv` FAILS 0, pixcheck fractional 0, missingFonts `[]`.

## v1.2 (2026-12-08) — 엘렉트로 결정 3가지 반영
v1.1 폴더를 통째로 복사해 만들었다. v1.1·v1 폴더와 `work-afm1.1/`은 건드리지 않았다. 스크립트는 `work-afm1.2/`.
| # | 결정 | 반영 |
|---|---|---|
| 1 | 삭제 뒤 InfoBar 없음. 상태 막대 한 줄 「n개를 휴지통으로 보냈습니다 · Ctrl+Z로 되돌리기」(휴지통만) | 빈 폴더 상태 막대에서 "· 항목 0개 ·"를 빼 문구를 맞춤. 삭제 뒤 화면을 Windows·GNOME·KDE × 휴지통·영구 × Light·Dark = 12장 새로 그림(`*-after-*`) |
| 1 | 영구 삭제 뒤 문구는 시엘이 정함 | 「n개를 영구 삭제했습니다」. 되돌리기 안내 없음. **시엘 판단**으로 `spec.md` 4절 5번에 표시 |
| 2 | AI 정리 결과 InfoBar는 그대로 | 바꾸지 않음 |
| 3 | KDE 영구 삭제 확인은 [취소] 기본 유지 | 그림 변경 없음(`kde-delete-permanent-*`는 v1.1과 픽셀 차이 없음). `spec.md` 8절에 Dolphin/KIO 관례(Continue 기본)와 다르다는 점과 이유를 적음 |

- 토큰: 바뀐 것 없음(`design-code.md`에 v1.2 줄만 추가).
- 새로 생긴 파일: `ai-file-manager-v1.2.figcraft`, `screens/*-after-*`, `compare-v1.1-v1.2.png`. 복사해 온 `ai-file-manager-v1.1.figcraft`와 v1↔v1.1 비교 시트는 지우지 않고 그대로 두었다(v1.1 원본 사본).
- 비고: GNOME 그림에는 v1부터 창 아래 상태 막대가 있는데 spec 5절은 "상태 막대 없음"이라 적혀 있었다. 비고로 남기고 그림을 유지했다.
- 점검: 대비 FAILS 0, pixcheck fractional 0, missingFonts `[]`.

- 사고 기록: 04:21 KST에 `gen.py`를 v1.2로 고치기 전, 복사만 된 옛 경로로 `pipeline.sh r0`이 한 번 돌면서 `work-afm1.1/script-r0.json`(v1.1 내용)을 새로 만들었다. 확인 뒤 그 파일만 지웠고, `work-afm1.1/`의 기존 파일과 v1.1 결과물은 바뀌지 않았다.

## v1.2.1 (2026-12-08) — 엘렉트로 결정 2가지, v1.2 폴더 안에서 수정
v1·v1.1 폴더는 건드리지 않았다. 바꾸기 전 화면 96장은 `work-afm1.2/backup-screens-v1.2-before-v1.2.1/`에 백업했다.
| # | 결정 | 반영 |
|---|---|---|
| 1 | GNOME도 아래 상태 막대를 둔다. 지금 그림이 맞다 | `spec.md` 3.1 규칙표 블록 GNOME 칸을 "있음"으로, 5절 GNOME 문장과 끝의 비고를 결정에 맞게 고침. Nautilus 관례(상태 막대 없음, 아래쪽 가운데 토스트)와 다르다는 점과 이유를 적음. 그림은 바꾸지 않음. platform-ux-conventions 스킬 파일은 고치지 않음(제안 문구는 보고에) |
| 2 | 사이드바 항목 옆 폴더 개수("다운로드 16") 제거 | `gen.py`의 NAV에서 개수를 뺌. Windows·GNOME·KDE, Light·Dark 모두 반영. 설정 화면의 설정 탐색에는 원래 개수가 없어 변화 없음 |
- 개수를 뺀 이유(spec.md에 그대로 적음): '파일 관리자 폴더에는 이메일·뉴스 피드의 안 읽음 같은 명확한 세는 기준이 없어 숫자가 역할이 없음(2026-12-08 엘렉트로). 다시 넣으려면 세는 기준부터 정한다.'
- 토큰: 사이드바 개수 전용 토큰은 원래 없었다(`design-code.md`, `tokens/`). 지울 항목이 없어 바뀐 것 없음.
- 비교 시트: `compare-v1.2-v1.2.1-sidebar.png`

## 릴리즈 전 마감 (2026-12-28)
- 계획 카드 행을 아이콘 + 원본 + "동작 → 대상"으로 바꿨다. 행 클릭 미리보기, 선택 표시, 하위 폴더 이동, Ctrl+J, 배너 초기화는 그대로다.
- 모델 받기 진행률, 남은 시간, 일시 정지·이어 받기를 각 모델 행 안에 둔다. 상태 막대의 "받는 중" 비율은 그대로다.
- `.xz`·`.tar.xz` 미리보기를 Windows에서도 연다. 디코더는 pure-Rust `lzma-rust2`이고, 크기·시간·취소·사전 상한은 같다.
- X11 `text/uri-list` 보내기는 큰 목록을 INCR로 나눈다. 16 MiB를 넘으면 일부를 빼지 않고 거절하며 상태 줄에 알린다. 앱 창(winit)으로 받는 큰 드롭은 여전히 빠질 수 있다. winit은 고치지 않는다.
- 로컬 `llama-server`는 역할이 바뀔 때 돌고 있는 요청을 최대 120초 기다리고, 짧은 연결 실패는 다시 보낸다.
- Wayland 활성화 토큰은 검사해 넘긴다. eframe 0.29가 `xdg-activation-v1`을 열어 주지 않아 창에 적용하지는 못한다.
- 사용자가 지정한 GGUF는 정규 파일, `GGUF` 매직, 버전 2 또는 3, 잘리지 않은 헤더인지 본다. 고정 목록 모델은 이전처럼 크기와 SHA-256으로 확인한다.
- 설정 저장은 옛 `large_ai_provider`·`endpoint_url`·`model_name`을 다시 쓰지 않는다. 그 필드가 있는 옛 파일은 그대로 읽는다.
- `Cargo.toml` 버전은 `0.1.0`이다.
