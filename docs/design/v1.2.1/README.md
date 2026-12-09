# ai-file-manager 디자인 v1.2.1 자료 (PR 2 구현용)

이 폴더는 디자인 시안 v1.2.1(원본: 박스 `/workspace/figcraft-trial/out/ai-file-manager-v1.2/`, 클라우드에서는 볼 수 없음)에서 구현에 필요한 것만 옮긴 것이다. 여기 있는 파일은 참고 자료이고 앱 빌드에는 들어가지 않는다.

## 무엇이 들어 있나
| 경로 | 내용 |
|---|---|
| `spec.md` | 화면 명세. 2절 핵심, 3절 화면별 규칙표, 4절 UX 흐름(4번 삭제, 5번 삭제 뒤 상태 막대), 5절 Linux 차이, 6절 egui 0.29 제약, 8절 KDE 기본 버튼·GNOME 상태 막대 결정 |
| `design-code.md` | 색·크기 토큰과 바꾼 이유(v1 → v1.1 → v1.2 → v1.2.1). 끝의 JSON이 토큰 전체 |
| `changelog.md` | 버전별 변경 기록. v1.2·v1.2.1 엘렉트로 결정 표 |
| `tokens/tokens.css`, `tokens/tokens.light.dtcg.json`, `tokens/tokens.dark.dtcg.json` | 같은 토큰의 CSS·DTCG 사본 |
| `screens/*.png` | 최종 v1.2.1 화면 48장(1x, 1280×800). Windows 11종, GNOME·KDE 메인, 삭제 대화상자, 삭제 뒤 화면, 각각 Light·Dark |
| `compare/compare-v1.2-v1.2.1-sidebar.png` | v1.2 → v1.2.1 사이드바 개수 제거 비교 |
| `compare/delete-dialogs-overview.png` | 휴지통·영구 삭제 대화상자 두 종류 한눈에 보기 |
| `icons-sheet-light@2x.png`, `icons-sheet-dark@2x.png` | 디자인 아이콘 모음(Light·Dark) |
| `app-icon/` | 디자인의 새 앱 아이콘(16·20·24px 단순화판 포함, `app_icon.ico`). 같은 그림을 `assets/icon/`·`assets/app_icon.png`·`assets/app_icon.ico`에 넣었다 |

## 뺀 것
- 중간 라운드 `rounds/`(r0·r1), `.figcraft` 원본, v1↔v1.1·v1.1↔v1.2 비교 시트, `@2x` 화면(12MB)
- 디자인 쪽 아이콘 파일(`resources/icons/`): 16px로 줄이고 색을 박아 넣은 변환본이다. 저장소는 `assets/icons/lucide/`의 원본 Lucide SVG(Lucide 1.66.0, ISC)를 `src/lucide.rs`로 그리고 색은 그릴 때 입힌다. 라이선스 고지는 `THIRD_PARTY_NOTICES.md`와 `assets/icons/lucide/LICENSE`에 이미 있다.
- 디자인 아이콘 52개 중 저장소에 없는 Lucide 원본 12개: `arrow-down`, `circle-alert`, `clipboard-paste`, `file-spreadsheet`, `globe`, `keyboard`, `menu`, `pause`, `rotate-cw`, `search-x`, `send`, `shield-check`. 필요하면 Lucide 1.66.0 원본을 그대로 `assets/icons/lucide/`에 넣고 `src/lucide.rs`에 등록한다(고지의 "81 SVG icons" 숫자도 같이 고친다).

## 화면 이름 읽는 법
`{플랫폼}-{화면}[-multi]-{light|dark}.png`
- 플랫폼: `windows`, `gnome`, `kde`
- 화면: `main`, `delete-trash`(Del 휴지통 확인), `delete-permanent`(Shift+Del 영구 삭제 확인), `after-trash`·`after-permanent`(삭제 뒤 상태 막대), `empty-folder`, `search`, `search-empty`, `ai`, `ai-setup`, `conflict`, `settings-models`
- `multi`: 여러 개 선택
