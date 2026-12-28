# AI File Manager (`ai-file-manager`)

**AI File Manager**는 고전 Commander 스타일의 강력한 파일 관리 기능과 현대적인 파일 탐색기(File Explorer) UI, 실시간 내장 터미널(TTY), macOS Finder 스타일 미리보기(Quick Look), **규칙 기반 파일 정리 도구**, 그리고 외부 AI 연결과 스크립트 보안 검토 게이트를 하나로 결합한 Rust 기반 데스크톱 파일 매니저입니다. 앱에 AI 모델은 들어 있지 않습니다. 기능을 켤 때 그 기능에 필요한 모델과 llama.cpp `llama-server`를 받아, 이 컴퓨터 안에서만 실행합니다.

---

## 주요 기능 (Key Features)

### 1. 일반 탐색기 UI & Commander 파워 기능의 조화
- **단일/듀얼 패널 지원**: 일반 탐색기 같은 1패널 모드와 Commander 스타일 2패널 모드를 전환할 수 있습니다. 폴더를 더 나란히 보려면 창을 더 엽니다.
- **멀티 탭 & 멀티 윈도우**: 각 패널마다 다중 탭을 열 수 있으며, 탭 우클릭 메뉴를 통해 **패널 간 탭 이동**, **다른 윈도우로 탭 이동**, **탭을 새 네이티브 윈도우로 분리(Detach)**할 수 있습니다.
- **Commander 핵심 도구 내장**:
  - 복사(`F5`), 잘라내기(`F6`, 탐색기의 잘라내기와 같음. 옆 탭으로 옮기기는 `Ctrl+F6`), 새 폴더(`F7`), 새 파일(`Shift+F4`), 삭제(`F8`/`Del`)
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

### 3. 파일 정리 도구와 AI 연결
#### 로컬 정리 도구: 규칙 기반 ([`src/ai_needle3.rs`](src/ai_needle3.rs), [`src/ai_runtime.rs`](src/ai_runtime.rs))
기본 동작은 규칙 기반 분류입니다. 앱에 내장된 AI 모델은 없고, 파일 분류는 템플릿 규칙(이름 키워드·파일 종류)과 확장자 규칙으로 동작합니다. 결과마다 어떤 규칙이 맞았는지 표시합니다.
- **자동 폴더 분류**: 템플릿 규칙 분류, 파일 종류별, 수정 연월별(YYYY-MM), 파일명 첫 단어별 분류를 지원하고, 표준·업무/재무·사진/미디어·다운로드 정리·개발자용 **5종의 템플릿**과 실행 취소(Undo)를 제공합니다.
- **파일 이름 일괄 정리**: 노이즈 토큰 제거, 날짜 접두어, 키워드 규칙 태그(`[Finance]_이름` 등), 날짜 + 태그, `snake_case`, 일련번호 등 **6종의 템플릿**과 실행 취소를 제공합니다. 태그는 파일 이름 키워드와 파일 종류 규칙으로 정합니다.
- **파일 충돌 해결**: SHA-256 해시, 파일 크기, 수정 시각, 이미지 평균 해시(aHash), 텍스트 단어 유사도(Jaccard)를 고정된 규칙으로 비교해 동일/유사 파일 여부를 판별하고 **4종의 충돌 해결 정책 템플릿**을 제공합니다.
- **모델 설치와 로컬 실행**: 설정 → 로컬 AI 모델에서 기능을 켜면, 커밋이 고정된 주소의 모델 파일과 llama.cpp 런타임을 받습니다. 받기 전에 크기와 라이선스를 보여 주고 동의를 묻습니다. 받은 파일은 크기와 SHA-256을 확인한 뒤에만 설치로 기록합니다. 설치한 모델은 쓸 때 `llama-server`를 자식 프로세스로 띄워 `127.0.0.1`에서만 실행하고, 한 번에 하나만 올려 두며, 15분 동안 쓰지 않으면 내립니다. 파일 분류 화면은 아직 규칙으로 동작하고, 설치한 모델과의 기능 연결은 다음 버전입니다.

#### 외부 AI 연결 & 보안 스크립트 검토 게이트 ([`src/ai_agent.rs`](src/ai_agent.rs))
- **AI 연결** ([`src/ai_connection.rs`](src/ai_connection.rs), 메뉴 `AI 연결 설정...`): 기본값은 모델 없이 동작하는 규칙 템플릿 스크립트 생성기입니다. 외부 AI는 OpenAI 호환 연결 하나로 씁니다. OpenAI 호환 서버라면 어디든(예: Ollama, LM Studio, llama-server, OpenAI, Gemini, Anthropic) 연결할 수 있고, 프리셋은 주소와 기본값만 채웁니다.
  - **연결 시험**: 모델 목록, 짧은 대화, 이미지, 임베딩, `/systemone`을 차례로 시험해 서버가 지원하는 기능을 자동으로 표시합니다. 지원하지 않는 기능은 기능별 연결 선택에서 이유와 함께 흐리게 보입니다.
  - **보내기 전 동의**: 연결과 기능마다 처음 보내기 전에 무엇을 보내는지 보여 주고 동의를 받습니다(`보낼 내용 미리보기`). 동의는 설정에서 거둘 수 있습니다. 내 PC의 서버(localhost)와 외부 전송은 따로 표시합니다.
  - **실패 처리**: 키 오류(401/403)는 다시 시도하지 않고 `키 확인`을 안내합니다. 429는 `Retry-After`만큼 한 번 기다려 다시 보내고, 연속 3번 실패하면 5분 동안 `끊김`으로 두며 `다시 연결`로 바로 풀 수 있습니다. 실패해도 규칙 템플릿으로 몰래 바꾸지 않습니다.
- **보안 스크립트 검토 게이트 (Security Script Review Gate)**: AI가 제안한 작업은 즉시 실행되지 않고 먼저 스크립트로 생성됩니다. 정적 보안 분석기가 위험도(`LowSafe`, `MediumCaution`, `HighWarning`, `CriticalDanger`)와 워크스페이스 외부 경로 접근 여부를 검사하며, 사용자가 스크립트를 직접 검토·수정한 뒤 승인해야만 실행됩니다.

#### 로컬 모델 (설치는 구현됨, 기능 연결은 다음 버전)
처음 설치하면 모델 기능은 꺼져 있고, 파일 분류는 규칙으로 동작합니다. 기능을 켜면 그 기능에 필요한 파일만 받습니다. 고정 목록은 `src/llm/manifest.rs`에 있습니다.
- 분류: `d1-2B` (`d1-2B-Q8_0.gguf`와 `mmproj-d1-2B-F16.gguf`)
- 이미지 이해: `LFM3-VL-2B` (`LFM3-VL-2B-QAD-Q4_0.gguf`와 `mmproj-LFM3-VL-2B-F16.gguf`)
- 스크립트 생성: `LFM3-1.7B` (`LFM3-1.7B-QAD-Q4_0.gguf`)
- 임베딩: `embeddinggemma-2` (`embeddinggemma-2-Q8_0.gguf`) 등 고정 목록의 임베딩 모델
- **llama-server 런타임**: 필요할 때 고정된 llama.cpp 릴리스를 받아 자식 프로세스로 실행합니다. 서버는 `127.0.0.1`에만 열리고, 요청마다 새 키를 씁니다.

아직 없는 것: 설치한 모델을 분류·이미지·스크립트 화면에 연결하는 일과, 결과 화면에 누가 판단했는지(규칙 / 로컬 모델) 표시하는 일입니다.

### 4. macOS Finder 스타일 빠른 미리보기 (`Space`) & 이미지 간편 편집기
- 탐색기에서 `Space` 키를 누르면 크롬리스(Chromeless) 미리보기 창([`src/preview.rs`](src/preview.rs))이 열리며, 방향키(`↑`/`↓`)나 마우스 클릭으로 다른 파일/폴더를 선택하면 미리보기 내용이 실시간으로 동기화됩니다.
- **지원 포맷**: 이미지(줌/팬, 해상도), 동영상/오디오(파형 시각화, 재생 컨트롤, OS 플레이어 연동), PDF(페이지 텍스트 추출 및 리더 뷰), 텍스트/코드(줄 번호 및 인라인 편집), ZIP·tar·gzip·xz(`.xz`, `.tar.xz`, `.txz`, Linux와 Windows) 압축 파일, 폴더 요약, 헥스(Hex) 뷰
- **이미지 빠른 편집 오버레이 & 우클릭 컨텍스트 메뉴 ([`src/image_editor.rs`](src/image_editor.rs))**: 90° 회전, 상하/좌우 반전, 비율/해상도 리사이즈, 그레이스케일, 밝기 조절, 포맷 변환(`PNG`/`JPG`/`WEBP`/`BMP`)을 미리보기 오버레이 바 및 파일 우클릭 메뉴에서 모두 지원합니다.

### 5. 내장 터미널 (Built-in TTY) ([`src/tty.rs`](src/tty.rs))
- 현재 활성화된 패널의 디렉토리 경로에서 즉시 다중 세션(`PowerShell`, `CMD`, `Bash`)을 열 수 있습니다.
- 비동기 워커 스레드와 UTF-8 스트리밍 파이프라인으로 콘솔 출력과 ANSI 컬러를 실시간으로 표시합니다.

### 6. 다국어(i18n) 및 테마/레이아웃 라이브 스튜디오
- **6개 국어 지원**: 한국어(`KO`), 영어(`EN`), 일본어(`JA`), 중국어(`ZH`), 스페인어(`ES`), 독일어(`DE`) 즉시 전환
- **테마 & 레이아웃 편집기**: 5종의 머티리얼 다크/라이트 테마 프리셋, 색상 피커, 폰트 크기, 행 높이, 모서리 곡률 조절 및 JSON 설정 내보내기/가져오기를 지원합니다.

---

## 메뉴 키 (Menu key)

키보드의 메뉴 키(Apps)는 Shift+F10과 같습니다. 선택이 있으면 그 행의 메뉴가 열리고, 선택이 없으면 현재 폴더의 배경 메뉴가 열립니다. Windows에서는 창 서브클래스로 `VK_APPS`를 읽고, Linux X11에서는 앱이 이미 쓰는 `x11rb`로 별도의 X 연결을 열어 Menu 키심을 읽습니다. 그 연결은 winit의 소켓을 읽지 않습니다. Wayland에서는 이 키를 받지 않습니다. 앱은 오류 없이 그대로 동작하고, Shift+F10은 그대로 쓸 수 있습니다.

The keyboard Menu (Apps) key does the same thing as Shift+F10: the highlighted row's menu when something is selected, otherwise the current folder's background menu. Windows reads `VK_APPS` by subclassing the window. On Linux X11 the app reads the Menu keysym with `x11rb`, which it already uses, on a separate X connection that does not read winit's socket. Wayland does not deliver this key. The app keeps running, and Shift+F10 still works.

## 동영상 미리보기와 FFmpeg

동영상 미리보기는 FFmpeg 실행 파일이 필요합니다. 앱은 PATH에서 찾지 않습니다. 찾는 순서는 다음입니다.

1. 이 프로그램 실행 파일 옆의 `ffmpeg`(Windows에서는 `ffmpeg.exe`)
2. 앱 데이터 폴더(모델을 저장하는 곳과 같은 기준)의 같은 이름

없는 상태에서 동영상을 미리 보면, 받기 전에 받을 크기, 설치에 필요한 공간, 대상 디스크의 남은 공간을 보여 주고 물어볼 수 있습니다. 공간이 부족하면 받기를 시작하지 않습니다. 받는 파일은 고정된 LGPL-3.0-or-later 정적 빌드이며, SHA-256이 맞지 않으면 설치하지 않고 지웁니다. 고지와 출처는 받기 창과 `assets/licenses/ffmpeg/LICENSE.txt`, `assets/licenses/ffmpeg/NOTICE`에 있습니다.

직접 두려면 그 실행 파일만 프로그램 옆에 두면 됩니다. 링크는 따르지 않습니다.

## 알려진 한계

앱 창에 파일을 끌어다 놓을 때, 목록이 아주 크면 X11(Xdnd)에서는 일부가 빠질 수 있습니다. 창은 winit이 만들고, 큰 목록을 여러 조각으로 받는 처리(INCR)는 그 창에 연결되어 있지 않습니다. 이번 판에서는 winit을 고치지 않습니다. 이 프로그램이 직접 연 창으로 받는 조각 전송은 시험으로 확인합니다.

A very large file list dropped onto the app window over X11 (Xdnd) can arrive incomplete. The window belongs to winit, and the piece-by-piece INCR receiver is not attached to that window. This version does not patch winit. INCR into a window this program opens itself is covered by tests.

의미 검색은 로컬 서버를 하나만 씁니다. 다른 역할이 서버를 필요로 하면, 돌고 있는 요청이 끝날 때까지 최대 `swap_wait`(기본 120초, 요청 제한과 같음) 동안 기다린 뒤에 바꿉니다. 연결 단계에서 잠깐 실패하면 같은 요청을 몇 번 다시 보냅니다. 요청을 보낸 뒤의 전송 오류는 다시 보내지 않습니다. 그 대기보다 오래 붙잡힌 요청은 여전히 끊길 수 있습니다.

Meaning search uses one local server. When another role needs the server, a request already running is given up to `swap_wait` (120 seconds by default, the same as the request timeout) to finish, and a short connection-phase failure is retried. A transport error after the request was sent is not retried. A request held longer than that wait can still be cut.

`.xz`와 `.tar.xz` 미리보기는 Linux와 Windows에서 pure-Rust 디코더(`lzma-rust2`)로 엽니다. 압축을 푼 크기, 시간, 취소 상한과 사전 크기 상한(64 MiB)은 그대로입니다.

`.xz` and `.tar.xz` previews use the pure-Rust `lzma-rust2` decoder on Linux and Windows. The uncompressed-size, time, and cancel caps, and the 64 MiB dictionary cap, stay the same.

X11에서 이 앱이 파일 목록을 보낼 때는, 한 요청에 들어가지 않는 목록을 INCR로 나눠 보냅니다. 16 MiB를 넘는 목록은 일부를 빼지 않고 보내지 않으며, 상태 줄에 그 이유를 적습니다. 앱 창으로 받는 쪽은 위의 한계가 남습니다.

When this app sends a file list over X11, a list that does not fit in one request is sent with INCR. A list over 16 MiB is refused rather than shortened, and the status line says why. Receiving onto the app window still has the limit above.

Wayland에서 두 번째 실행은 `XDG_ACTIVATION_TOKEN`을 검사해 넘깁니다. 창을 앞으로 올리는 `xdg-activation-v1` 호출은 eframe 0.29가 winit의 Wayland 연결을 열어 주지 않아 하지 못합니다. 이 판은 Wayland 클라이언트를 더하지 않고 `vendor/`도 고치지 않습니다. 창은 열리고, 앞으로 올리기는 `ViewportCommand::Focus`입니다.

On Wayland a second launch checks and forwards `XDG_ACTIVATION_TOKEN`. The `xdg-activation-v1` call that raises the window is not available: eframe 0.29 does not expose winit's Wayland connection. This release does not add a Wayland client or patch `vendor/`. The window still opens, and raising it uses `ViewportCommand::Focus`.

## 빌드 및 실행 방법 (Build & Run)

Linux에서 소리를 내는 빌드(`rodio` / `cpal` / ALSA)는 `libasound2-dev`가 필요합니다. 패키지가 없으면 링크 단계에서 `alsa`를 찾지 못합니다.

```bash
sudo apt-get install libasound2-dev
```

On Linux, a build that plays sound (`rodio` / `cpal` / ALSA) needs `libasound2-dev`. Without that package the link fails looking for `alsa`.

```powershell
# 디버그 실행
cargo run

# 통합 테스트 실행
cargo test

# 최적화된 릴리즈 바이너리 빌드
cargo build --release
```

빌드된 단일 실행 파일은 `target/release/ai-file-manager.exe` (및 `dist/ai-file-manager.exe`)에 생성됩니다.

## 화면 읽기와 접근성 (Accessibility)

같은 데스크톱 세션의 다른 프로그램이 접근성으로 공개된 글을 읽을 수 있습니다. 예를 들어 파일 경로, 미리보기 내용, 검색 글, AI 패널의 글입니다. Linux에서는 데스크톱의 접근성 설정을 따라 AccessKit이 AT-SPI로 전달합니다. Windows에서는 UI Automation(UIA) 클라이언트가 연결되면 그 글을 읽을 수 있습니다. 앱의 **설정 → 오픈소스 고지**에도 같은 안내가 사용 중인 언어로 나옵니다.

Other programs in the same desktop session can read text this program exposes for accessibility, for example file paths, preview contents, search text and AI panel text. On Linux, AccessKit follows the desktop accessibility setting and exposes that text through AT-SPI. On Windows, any UI Automation (UIA) client that attaches can read it. The same notice is shown in the app language under **Settings → Open-source notices**.

同じデスクトップセッションの他のプログラムは、アクセシビリティとして公開された文字を読めます。たとえばファイルのパス、プレビューの内容、検索の文字、AIパネルの文字です。Linuxではデスクトップのアクセシビリティ設定に従い、AccessKitがAT-SPIで渡します。Windowsでは、UIAクライアントが接続するとその文字を読めます。同じ案内が、使用中の言語でアプリの **設定 → オープンソースに関する表示** にも表示されます。

同一桌面会话中的其他程序可以读取本程序为无障碍功能公开的文字，例如文件路径、预览内容、搜索文字和 AI 面板中的文字。在 Linux 上，AccessKit 跟随桌面的无障碍设置，通过 AT-SPI 提供这些文字。在 Windows 上，任何接入的 UIA 客户端都可以读取这些文字。同样的说明会以当前使用的语言显示在应用的 **设置 → 开源声明** 中。

Otros programas de la misma sesión de escritorio pueden leer el texto que este programa expone para la accesibilidad, por ejemplo las rutas de los archivos, el contenido de la vista previa, el texto de búsqueda y el texto del panel de IA. En Linux, AccessKit sigue el ajuste de accesibilidad del escritorio y lo expone por AT-SPI. En Windows, cualquier cliente de UIA que se conecte puede leerlo. El mismo aviso se muestra en el idioma de la aplicación en **Ajustes → Avisos de código abierto**.

Andere Programme derselben Desktop-Sitzung können Text lesen, den dieses Programm für die Barrierefreiheit bereitstellt, zum Beispiel Dateipfade, Vorschauinhalte, Suchtext und den Text im KI-Bereich. Unter Linux folgt AccessKit der Einstellung für Barrierefreiheit der Arbeitsumgebung und gibt den Text über AT-SPI weiter. Unter Windows kann jeder UIA-Client, der sich verbindet, ihn lesen. Derselbe Hinweis steht in der Sprache der App unter **Einstellungen → Open-Source-Hinweise**.

## 오픈소스 고지

프로그램에 포함된 글꼴(Pretendard, egui 기본 글꼴)과 아이콘(Lucide)의 라이선스는 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)에, 링크된 Rust 라이브러리 전체 목록과 라이선스 전문은 [`THIRD_PARTY_LICENSES_RUST.txt`](THIRD_PARTY_LICENSES_RUST.txt)에 있습니다. 둘 다 실행 파일에 들어 있어 앱의 **설정 → 오픈소스 고지** 메뉴에서도 볼 수 있습니다. 앱 아이콘은 이 프로젝트의 자체 디자인입니다(`assets/icon/`).

- `Cargo.lock`이 바뀌면 `python3 scripts/gen-rust-licenses.py`로 Rust 라이선스 파일을 다시 만드세요(`--check`는 최신인지 확인만 합니다). 파일이 낡으면 테스트가 실패합니다.
- zip이나 설치 파일로 배포할 때는 실행 파일과 함께 `THIRD_PARTY_NOTICES.md`, `THIRD_PARTY_LICENSES_RUST.txt`, `assets/fonts/OFL.txt`, `assets/icons/lucide/LICENSE`, `assets/licenses/`를 넣으세요. FFmpeg 고지인 `assets/licenses/ffmpeg/LICENSE.txt`와 `assets/licenses/ffmpeg/NOTICE`도 `assets/licenses/` 안에 있으므로 함께 들어갑니다.
