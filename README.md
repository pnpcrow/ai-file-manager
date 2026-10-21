# AI File Manager (`ai-file-manager`)

**AI File Manager**는 고전 Commander 스타일의 강력한 파일 관리 기능과 현대적인 파일 탐색기(File Explorer) UI, 실시간 내장 터미널(TTY), macOS Finder 스타일 미리보기(Quick Look), 그리고 **2단계 하이브리드 AI 에이전트(내장 경량 Needle3 뉴럴 엔진 + 대형 LLM 보안 스크립트 에이전트)**를 하나로 결합한 Rust 기반 데스크톱 파일 매니저입니다.

---

## 주요 기능 (Key Features)

### 1. 일반 탐색기 UI & Commander 파워 기능의 조화
- **단일/듀얼/트리플 패널 지원**: 일반 탐색기 같은 1패널 모드와 Commander 스타일 2패널/3패널 모드를 원클릭으로 전환할 수 있습니다.
- **멀티 탭 & 멀티 윈도우**: 각 패널마다 다중 탭을 열 수 있으며, 탭 우클릭 메뉴를 통해 **패널 간 탭 이동**, **다른 윈도우로 탭 이동**, **탭을 새 네이티브 윈도우로 분리(Detach)**할 수 있습니다.
- **Commander 핵심 도구 내장**:
  - 복사(`F5`), 이동/이름 변경(`F6`), 새 폴더(`F7`), 새 파일(`Shift+F4`), 삭제(`F8`/`Del`)
  - 디렉토리 비교 및 동기화(Directory Sync), 두 파일 바이트/해시 비교(File Compare)
  - SHA-256 / MD5 체크섬 계산기, ZIP 아카이브 압축/해제/내부 탐색, 대용량 파일 분할 및 병합(Split/Combine)
  - 파일 이름 및 본문 재귀 검색(`Alt+F7`)

### 2. 메뉴바 & 툴바 사용자 지정 및 무테두리 벡터 아이콘 디자인
- **표준 파일 탐색기 메뉴 구성**: `파일(File)`, `편집(Edit)`, `보기(View)`, `도구(Tools)`, `AI`, `즐겨찾기(Bookmarks)`, `터미널(Terminal)`, `설정(Settings)`으로 직관화되어 있습니다.
- **메뉴바/툴바 커스터마이저 (`설정 ▸ 메뉴바 / 툴바 사용자 지정`)**:
  - 상단 메뉴 섹션 및 툴바 아이콘의 **표시/숨김**과 **순서 변경**을 실시간으로 편집할 수 있습니다.
  - 자주 쓰는 폴더 이동, 셸 명령 실행, 내장 기능을 **사용자 정의 메뉴/툴바 버튼**으로 직접 추가할 수 있습니다.
- **무테두리 플랫 벡터 아이콘 & 라벨 토글 + 상세 툴팁**:
  - 34종의 2D 기하학 벡터 아이콘([`src/ui_icons.rs`](src/ui_icons.rs))과 무테두리(Borderless) 버튼 디자인을 기본 제공합니다.
  - 아이콘 옆 텍스트 라벨을 숨기거나 표시하는 토글 옵션을 지원하며, 라벨이 숨겨진 상태에서도 마우스를 올리면 **기능 이름 + `[단축키]` + 상세 설명 툴팁**이 표시됩니다.

### 3. 2단계 하이브리드 AI 에이전트 아키텍처
#### Tier 1: 내장 경량 `Needle3` 뉴럴 의사결정 엔진 ([`src/ai_runtime.rs`](src/ai_runtime.rs), [`src/ai_needle3.rs`](src/ai_needle3.rs))
외부 서버나 인터넷 연결 없이 앱 바이너리에 직접 내장된 `Int8` 양자화 다층 퍼셉트론(`Needle3QuantizedModel`, `.n3m`) 및 로컬 `.gguf` 런타임을 통해 즉각적인 파일 판단을 수행합니다.
- **자동 폴더 분류 (Auto Folder Classification)**: 의미론적 분류, 용도별 분류, 촬영/수정 연-월 분류, 프로젝트 아키텍처 정리, 다운로드 폴더 클린업 등 **5종의 내장 템플릿** 제공 및 실행 취소(Undo) 지원
- **스마트 일괄 이름 정리 (Smart Batch Rename)**: 접두어 `[카테고리]_날짜_클린이름` 태깅, `snake_case`, `kebab-case`, 날짜 접두어, 일련번호 부여 등 **6종의 내장 템플릿** 제공 및 실행 취소 지원
- **빠른 파일 충돌 해결 (Fast Conflict Resolver)**: SHA-256 해시, 파일 크기, 수정 시각, 이미지 지각 해시(Perceptual Hash) 유사도를 분석하여 동일/유사 파일 여부를 즉시 판별하고 **4종의 충돌 해결 정책 템플릿**을 제공합니다.
- **AI 런타임 & 모델 다운로드 허브**: 내장 모델을 `.n3m` 파일로 내보내거나 경량 모델 팩(`Needle3 Core Int8`, `Needle3 Pro Semantic`, `Qwen2.5-0.5B-Instruct GGUF`, `SmolLM2-360M-Instruct GGUF`)을 언제든 다운로드·검증·핫스왑할 수 있습니다.

#### Tier 2: 대형 AI 에이전트 & 보안 스크립트 검토 게이트 ([`src/ai_agent.rs`](src/ai_agent.rs))
- **로컬 LLM & 클라우드 API 연동**: Ollama, LM Studio, `llama.cpp` 등 로컬 서버와 OpenAI, Anthropic Claude, Google Gemini API 및 내장 오프라인 스크립트 생성기를 선택적으로 사용할 수 있습니다.
- **보안 스크립트 검토 게이트 (Security Script Review Gate)**: AI가 제안한 작업은 즉시 실행되지 않고 먼저 스크립트로 생성됩니다. 정적 보안 분석기가 위험도(`LowSafe`, `MediumCaution`, `HighWarning`, `CriticalDanger`)와 워크스페이스 외부 경로 접근 여부를 검사하며, 사용자가 스크립트를 직접 검토·수정한 뒤 승인해야만 실행됩니다.

### 4. macOS Finder 스타일 빠른 미리보기 (`Space`) & 이미지 간편 편집기
- 탐색기에서 `Space` 키를 누르면 크롬리스(Chromeless) 미리보기 창([`src/preview.rs`](src/preview.rs))이 열리며, 방향키(`↑`/`↓`)나 마우스 클릭으로 다른 파일/폴더를 선택하면 미리보기 내용이 실시간으로 동기화됩니다.
- **지원 포맷**: 이미지(줌/팬, 해상도), 동영상/오디오(파형 시각화, 재생 컨트롤, OS 플레이어 연동), PDF(페이지 텍스트 추출 및 리더 뷰), 텍스트/코드(줄 번호 및 인라인 편집), ZIP 압축 파일, 폴더 요약, 헥스(Hex) 뷰
- **이미지 빠른 편집 오버레이 & 우클릭 컨텍스트 메뉴 ([`src/image_editor.rs`](src/image_editor.rs))**: 90° 회전, 상하/좌우 반전, 비율/해상도 리사이즈, 그레이스케일, 밝기 조절, 포맷 변환(`PNG`/`JPG`/`WEBP`/`BMP`)을 미리보기 오버레이 바 및 파일 우클릭 메뉴에서 모두 지원합니다.

### 5. 초저지연 내장 터미널 (Built-in TTY) ([`src/tty.rs`](src/tty.rs))
- 현재 활성화된 패널의 디렉토리 경로에서 즉시 다중 세션(`PowerShell`, `CMD`, `Bash`)을 열 수 있습니다.
- 비동기 워커 스레드와 UTF-8 스트리밍 파이프라인을 통해 한글 깨짐이나 지연 없이 실시간 콘솔 출력 및 ANSI 컬러 렌더링을 제공합니다.

### 6. 다국어(i18n) 및 테마/레이아웃 라이브 스튜디오
- **6개 국어 지원**: 한국어(`KO`), 영어(`EN`), 일본어(`JA`), 중국어(`ZH`), 스페인어(`ES`), 독일어(`DE`) 즉시 전환
- **테마 & 레이아웃 편집기**: 5종의 머티리얼 다크/라이트 테마 프리셋, 색상 피커, 폰트 크기, 행 높이, 모서리 곡률 조절 및 JSON 설정 내보내기/가져오기를 지원합니다.

---

## 빌드 및 실행 방법 (Build & Run)

```powershell
# 디버그 실행
cargo run

# 통합 테스트 실행
cargo test

# 최적화된 릴리즈 바이너리 빌드
cargo build --release
```

빌드된 단일 실행 파일은 `target/release/ai-file-manager.exe` (및 `dist/ai-file-manager.exe`)에 생성됩니다.
