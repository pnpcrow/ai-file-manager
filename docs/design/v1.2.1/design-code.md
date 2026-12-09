# 디자인 코드: ai-file-manager v1.2 (v1 + 삭제 확인·선택 행 보강)

기준은 프로젝트에 이미 있는 디자인 코드다(`src/ui_kit.rs`의 `LIGHT`·`DARK` 팔레트, 근거 문서 `/workspace/ai-file-manager-design/design-notes.md`, 2026-10-28 U1 시안). Bear 기본값(스킬 부록 A)은 프로젝트 값이 없는 항목(구조 인상: 넓은 여백, 단일 강조색, 중립 버튼)에만 쓴다.

| 바꾼 점 | 이전(main) | v1 | 이유 |
|---|---|---|---|
| text-3 | L `#8B9099` / D `#767B84` | L `#666B74` / D `#878C95` | 흰 바탕 3.3:1, 다크 4.2:1로 본문 기준(4.5) 미달. 열 이름·메타 글자도 읽혀야 함 |
| accent-fill(버튼 채움) | accent 그대로 | L `#5E6AD2` / D `#5A64D8` | 다크 accent `#6C76E0` 위 흰 글자 4.0:1 → 버튼 채움만 한 단계 어둡게 |
| success/warning/danger 글자 | 신호색을 글자에도 씀 | `*-text` 파생색 추가 | 흰 바탕에서 success 4.1, warning 3.3으로 미달 |
| 반투명 색 | backdrop만 반투명 | 선택·호버·칩 모두 **불투명 값** | egui는 감마 공간에서 섞어 디자인 도구와 결과 색이 달라짐 |
| 파일 종류 색 k-image(Light) | 새 역할 | `#24887B` | 흰 바탕·선택 면 위 그래픽 3:1 확보(처음 값은 미달) |
| 굵기 | 400·600 | 400·600만 | 앱에 Pretendard Regular·SemiBold 파일만 들어 있음(egui는 한 파일에서 굵기를 못 고름) |

## v1.2.1에서 바꾼 점
| 바꾼 점 | v1.2 | v1.2.1 | 이유 |
|---|---|---|---|
| 색·크기 토큰 | — | **바뀐 것 없음** | 사이드바 개수 전용 토큰이 원래 없었음 |
| 사이드바 항목 개수 | "다운로드" 옆 `16` | 뺌(모든 플랫폼·Light·Dark) | 파일 관리자 폴더에는 이메일·뉴스 피드의 안 읽음 같은 명확한 세는 기준이 없어 숫자가 역할이 없음(2026-12-08 엘렉트로). 다시 넣으려면 세는 기준부터 정한다. |

## v1.2에서 바꾼 점
| 바꾼 점 | v1.1 | v1.2 | 이유 |
|---|---|---|---|
| 색·크기 토큰 | — | **바뀐 것 없음** | 삭제 뒤 상태 막대는 기존 `text-2` / `bg-sidebar` 글자·바탕을 그대로 씀(대비 통과) |
| 상태 막대 왼쪽 문구 | 빈 폴더: 「3개를 휴지통으로 보냈습니다 · 항목 0개 · Ctrl+Z로 되돌리기」 | 「3개를 휴지통으로 보냈습니다 · Ctrl+Z로 되돌리기」(휴지통) / 「3개를 영구 삭제했습니다」(영구, 시엘 판단) | 엘렉트로 결정 문구에 맞춤. 한 줄만 |

## v1.1에서 바꾼 점 (v1 표 아래에 이어서 읽음)
| 바꾼 점 | v1 | v1.1 | 이유 |
|---|---|---|---|
| bg-selected(Dark) | `#262A45` | `#2D3254` | 선택 행 면이 바탕과 1.27:1이라 흐렸음 → 1.43:1(sidebar 위 1.49). 그 위 본문 text 10.0, text-2 4.95로 4.5 유지 |
| 선택 행 앞쪽 막대 | 사이드바만 | 파일 목록·검색 결과에도 3px accent 막대(Light·Dark 공통) | 면 대비를 3:1까지 올리면 글자 대비가 무너져, 면 + 막대(accent 4.49:1 / Light 4.70:1)로 함께 구분 |
| danger-fill(새) | 없음 | L `#C0292E` / D `#C73A3F` | 영구 삭제 버튼을 채운 위험색으로. 흰 글자 5.84 / 5.12:1 |

```json
{"name":"ai-file-manager-v1.1","label":"AI File Manager v1.1",
 "fonts":{"body":{"family":"Pretendard","files":["fonts/Pretendard/Pretendard-Regular.otf","fonts/Pretendard/Pretendard-SemiBold.otf"]}},
 "colors":{
  "color/bg-app":["#F7F7F8","#0F1011"],
  "color/bg-sidebar":["#F1F1F3","#131416"],
  "color/bg-surface":["#FFFFFF","#17181A"],
  "color/bg-elevated":["#FFFFFF","#1F2023"],
  "color/bg-subtle":["#F4F4F6","#1B1C1F"],
  "color/bg-hover":["#EBEBEE","#222327"],
  "color/bg-selected":["#E7E9FB","#2D3254"],
  "color/border":["#E3E4E8","#26282C"],
  "color/border-strong":["#D2D4DA","#34363C"],
  "color/text":["#1B1C1F","#E6E7E9"],
  "color/text-2":["#5D616A","#A0A4AC"],
  "color/text-3":["#666B74","#878C95"],
  "color/accent":["#5E6AD2","#6C76E0"],
  "color/accent-fill":["#5E6AD2","#5A64D8"],
  "color/accent-soft":["#ECEEFC","#23264A"],
  "color/accent-text":["#4450B8","#A7AEF5"],
  "color/on-accent":["#FFFFFF","#FFFFFF"],
  "color/success":["#2E8F5E","#4CB782"],
  "color/success-soft":["#E5F4EC","#16291F"],
  "color/success-text":["#227A4D","#6FCB9C"],
  "color/warning":["#B7791F","#E2A33B"],
  "color/warning-soft":["#FBF1DF","#2C2314"],
  "color/warning-text":["#8A5A12","#E9B35A"],
  "color/danger":["#CD3B3F","#E5484D"],
  "color/danger-fill":["#C0292E","#C73A3F"],
  "color/danger-soft":["#FBE9E9","#2D1718"],
  "color/danger-text":["#B42F33","#FF8A8D"],
  "color/highlight":["#FFF1B8","#4A3D12"],
  "color/backdrop":["#00000052","#0000008C"],
  "color/caption":["#1B1C1F","#E6E7E9"],
  "color/k-folder":["#6E78D9","#8F97F2"],
  "color/k-pdf":["#D0494D","#EC6A6E"],
  "color/k-image":["#24887B","#4CC0B0"],
  "color/k-archive":["#B7791F","#E2A33B"],
  "color/k-code":["#3B8F4F","#5FC277"],
  "color/k-doc":["#3B74D1","#6C9CF0"],
  "color/k-sheet":["#2E8F5E","#4CB782"],
  "color/k-other":["#7C818A","#8A8F98"]},
 "scale":{"space/1":4,"space/2":8,"space/3":12,"space/4":16,"space/6":24,"radius/row":6,"radius/control":7,"radius/card":8,"radius/panel":10,"radius/modal":12,"radius/chip":10,"radius/pill":999,
   "size/titlebar":40,"size/tabs":36,"size/toolbar":48,"size/status":28,"size/sidebar":232,"size/preview":340,"size/ai-panel":360,"size/row":32,
   "type/meta":12,"type/body":13,"type/strong":13,"type/title":16,"type/page-title":20},
 "checks":[
  ["본문","text","bg-surface",4.5],["본문","text","bg-sidebar",4.5],["본문","text","bg-selected",4.5],["본문","text","bg-hover",4.5],
  ["본문","text-2","bg-surface",4.5],["본문","text-2","bg-sidebar",4.5],["본문","text-2","bg-selected",4.5],["본문","text-2","bg-elevated",4.5],
  ["본문","text-3","bg-surface",4.5],["본문","text-3","bg-sidebar",4.5],["본문","text-3","bg-app",4.5],["본문","text-3","bg-elevated",4.5],["본문","text-3","bg-subtle",4.5],
  ["본문","accent-text","bg-surface",4.5],["본문","accent-text","accent-soft",4.5],["본문","accent-text","bg-selected",4.5],["본문","accent-text","bg-elevated",4.5],
  ["본문","on-accent","accent-fill",4.5],["본문","on-accent","danger-fill",4.5],["그래픽","danger-fill","bg-elevated",3],["그래픽","danger","bg-elevated",3],["그래픽","accent","bg-elevated",3],["본문","danger-text","bg-selected",4.5],["본문","text-3","bg-selected",3],["본문","k-pdf","bg-selected",3],
  ["선택 구분","bg-selected","bg-surface",null],["선택 구분","bg-selected","bg-sidebar",null],["선택 구분","bg-selected","bg-elevated",null],["선택 구분","bg-selected","bg-hover",null],["선택 구분","bg-hover","bg-surface",null],
  ["본문","success-text","success-soft",4.5],["본문","success-text","bg-surface",4.5],["본문","warning-text","warning-soft",4.5],["본문","warning-text","bg-elevated",4.5],
  ["본문","danger-text","danger-soft",4.5],["본문","danger-text","bg-subtle",4.5],["본문","danger-text","bg-elevated",4.5],
  ["본문","text","highlight",4.5],["본문","text","bg-subtle",4.5],["본문","text","bg-elevated>backdrop>bg-surface",4.5],
  ["그래픽","accent","bg-surface",3],["그래픽","accent","bg-selected",3],["그래픽","accent","bg-sidebar",3],["그래픽","text-2","bg-surface",3],["그래픽","border-strong","bg-surface",null],["그래픽","border","bg-surface",null],
  ["그래픽","k-folder","bg-surface",3],["그래픽","k-pdf","bg-surface",3],["그래픽","k-image","bg-surface",3],["그래픽","k-archive","bg-surface",3],["그래픽","k-code","bg-surface",3],["그래픽","k-doc","bg-surface",3],["그래픽","k-sheet","bg-surface",3],["그래픽","k-other","bg-surface",3],
  ["그래픽","k-folder","bg-selected",3],["그래픽","k-image","bg-selected",3],
  ["테두리","bg-elevated","backdrop>bg-surface",null]]}
```
