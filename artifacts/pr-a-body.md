## 요약

Quick Look이 GIF·APNG를 프레임마다 재생하고, 마크다운과 SVG(SMIL 포함)를 그려 보여 주며, zip 외에 tar·gzip 묶음도 목록으로 보여 줍니다. 창 안에서는 폴더와 탭에 끌어다 놓을 수 있고, 수정 키는 Windows 파일 탐색기와 같습니다. Linux에서는 `text/uri-list`와 `x-special/gnome-copied-files`를 X11과 Wayland에 올리고, 창 밖으로 끌어내면 X11 XDND로 넘깁니다. 행 메뉴와 배경 메뉴에 **기본 탐색기에서 열기**를 넣었습니다.

`docs/` 아래에는 P07·M1~M7·X6~X11의 정의가 없었습니다. 아래 표의 번호는 요청 문장에 맞춰 스스로 붙인 것이고, 그 대응은 맨 아래 ‘스스로 정한 것’에 적었습니다. `Cargo.toml`과 `Cargo.lock`은 바꾸지 않았습니다. 새 디코더가 필요한 형식은 정지 화면이나 빈 목록으로 꾸미지 않고, 재생은 운영체제에 맡기거나 ‘디코더가 연결되지 않았다’고 알립니다.

경로는 `canonicalize`로 풀지 않습니다. 구성 요소마다 `openat`의 `O_NOFOLLOW`(Windows는 `FILE_FLAG_OPEN_REPARSE_POINT`)로만 열고, 경로에 링크가 있으면 덮어쓰기를 거절한 뒤 stderr에 남깁니다.

## 항목

| 번호 | 한 일 | 근거 |
|---|---|---|
| P07 | `.md` / `.markdown`을 제목·목록·코드·인용·가로줄로 그려 보여 줍니다. 저장하는 본문은 원문입니다. | `src/markdown_view.rs`, `src/preview.rs:571` |
| M1 | GIF를 프레임으로 디코드하고, 두 장 이상이면 미리보기가 다음 프레임으로 넘어갑니다. 썸네일도 같은 시계를 씁니다. | `src/picture_frames.rs:92`, `src/preview.rs:518`, `src/explorer_ui.rs:747` |
| M2 | 지연이 0인 GIF 프레임은 100ms로 보여 줍니다. | `src/picture_frames.rs:64` |
| M3 | 프레임 지연의 합으로 나눈 나머지로 순환합니다. 일시정지는 시간을 더하지 않습니다. | `src/picture_frames.rs:74`, `src/preview.rs:519` |
| M4 | APNG(`acTL`)를 프레임으로 디코드합니다. 일반 PNG는 한 장입니다. | `src/picture_frames.rs:45` |
| M5 | APNG의 dispose·blend와 프레임 지연을 캔버스에 반영합니다. | `src/picture_frames.rs`의 APNG 합성 |
| M6 | VP8X 애니메이션 비트가 켜진 WebP는 첫 프레임을 텍스처로 올리지 않습니다. | `src/picture_frames.rs:119`, `src/preview.rs:401` |
| M7 | 재생 중에만 시계가 가고, 일시정지는 보이던 프레임과 시계를 그대로 둡니다. | `src/preview.rs:518` |
| 동영상 | 창 안에서 그림을 만들지 않습니다. 길이를 비트레이트로 짐작하지 않고, 재생 단추는 운영체제 기본 프로그램을 엽니다. | `src/preview.rs:1219` (`open_with_system_default`는 이미 있음) |
| 소리 | WAV PCM은 샘플 수로 길이를 정합니다. Linux는 `libpulse-simple.so.0`을 실행 중에 열고, Windows는 `winmm`의 `PlaySoundA`를 실행 중에 엽니다. MP3·FLAC은 창 안에서 디코드하지 않습니다. | `src/wav_play.rs:36` |
| SVG | 채운 사각형·원·타원과 SMIL `animate` / `animateTransform`(이동)을 래스터로 재생합니다. | `src/svg_draw.rs:18`, `src/preview.rs:429` |
| 압축 (zip) | 이미 있음. `inspect_zip_archive`가 zip 항목을 나열합니다. 미리보기 경로는 그 함수 대신 링크를 따라가지 않는 `archive_list`를 씁니다. | 이미 있음: `src/fs_engine.rs:5437`. 미리보기: `src/archive_list.rs:62`, `src/preview.rs:590` |
| 압축 (그 외) | tar, tar.gz, tgz, gzip 한 멤버를 목록으로 보여 줍니다. 7z·rar·xz·bz2·zst·cab·iso는 빈 목록이 아니라 ‘디코더가 연결되지 않았다’고 표시합니다. | `src/archive_list.rs:51` |
| X6 | Linux에서 복사·잘라내기를 `text/uri-list`와 `x-special/gnome-copied-files`로 올립니다. `WAYLAND_DISPLAY`가 있으면 Wayland, 아니면 X11입니다. Windows의 `CF_HDROP`와 Preferred DropEffect는 그대로입니다. | `src/os_clipboard.rs:1`, `src/file_clipboard.rs:512`. 이미 있음: `src/file_clipboard.rs:12` |
| X7 | 이름 끌기를 폴더 행(상위 `..` 포함)이나 다른 탭에 놓으면 옮기거나 복사합니다. 빈 곳에 놓으면 파일이 움직이지 않습니다. | `src/app.rs:1771`. 고리 선택 자체는 이미 있음: `src/app.rs:7632` |
| X8 | 다른 프로그램이 떨어뜨린 경로는 egui의 dropped files로 받아 같은 계획으로 처리합니다. | `src/app.rs:1833` |
| X9 | 포인터가 창을 벗어나면 X11 XDND로 `text/uri-list`와 gnome 형식을 제공합니다. | `src/os_drag.rs`, `src/app.rs:1791` |
| X10 | 수정 키는 탐색기와 같습니다. 없음·같은 볼륨은 이동, Ctrl은 복사, Shift는 이동, Alt 또는 Ctrl+Shift는 `.lnk` 바로 가기입니다. | `src/file_drag.rs:29` |
| X11 | 같은 볼륨은 Unix 장치 번호(no-follow) 또는 Windows 경로에 적힌 드라이브·UNC입니다. 장치 번호를 모르면 창 안 기본은 복사입니다. | `src/file_drag.rs:43`, `src/nofollow.rs` |
| 메뉴 | 행 메뉴와 빈 곳 메뉴에 **기본 탐색기에서 열기**를 넣었습니다. 파일은 부모에서 선택하고, 폴더는 그 폴더를 엽니다. | `src/i18n.rs:209`, `src/app.rs:2158`, `src/reveal_os.rs:26` |
| 문서 | 플랫폼별 미리보기·클립보드·끌어다 놓기·탐색기 열기의 범위와 한계를 표로 적었습니다. | `docs/design/multi-window.md:1199` |

## 플랫폼별 한계

- **애니메이션 WebP, 창 안 동영상, MP3·FLAC.** 디코더 crate를 승인 없이 넣지 않았습니다. WebP 애니메이션은 정지 화면으로 대체하지 않고, 동영상과 압축 소리는 재생 단추가 운영체제 프로그램을 엽니다.
- **SVG.** CSS 애니메이션과 일반적인 패스·텍스트·그라데이션은 그리지 않습니다. SMIL로 움직이는 채운 사각형·원·타원만 재생합니다.
- **압축.** 7z, rar, xz, bz2, zst, cab, iso는 목록을 만들지 않습니다.
- **Linux 클립보드.** Wayland 직렬은 0입니다. 실제 키보드 직렬을 요구하는 컴포지터는 이 제공을 무시할 수 있습니다. X11 INCR(큰 선택)은 없습니다.
- **끌어내기.** Wayland는 이 프로세스가 연 두 번째 연결로 창의 `wl_surface`를 쓸 수 없어 제공하지 않습니다. Windows `DoDragDrop`은 COM 바인딩이 없어 제공하지 않습니다. macOS도 제공하지 않습니다. X11에서 수정 키 없이 나갈 때의 제안은 Move입니다. 도착 경로를 상대 프로그램이 답하기 전에는 알 수 없기 때문입니다.
- **끌어오기.** egui가 넘겨 준 경로만 받습니다. 오른쪽 단추 끌기 메뉴는 없고, 왼쪽 단추와 수정 키만 있습니다.
- **macOS.** 클립보드는 프로세스 안 목록이고, 탐색기에서 열기와 끌어내기는 연결하지 않았습니다. WAV도 프로세스 안에서 재생하지 않습니다.
- **링크.** 링크를 따라 열거나 덮어쓰지 않습니다. 바로 가기는 심볼릭 링크가 아니라 Shell Link(`.lnk`)입니다.

## 시험 결과

`cargo +1.88.0 --locked test` 종료 코드 0.

- 라이브러리: 1659 통과, 5 무시
- 통합: agent_local 12, ai_connection 27, classify 30, config_files 8, config_migration 43, default_runtime_paths 1, emergency_mode 1, installer 41(1 무시), installer_process 3(1 무시), instance_process 6, integration_tests 29, organize_off 1, runtime_process 80(1 무시), vision_local 10
- 합계: 1951 통과, 8 무시, 실패 0

새 동작은 구현을 지우면 깨지도록 걸었습니다. GIF 두 프레임과 지연 0, APNG 두 번째 색, WebP는 텍스처를 만들지 않음, 마크다운 표식 제거, tar 목록과 7z는 목록으로 가장하지 않음, WAV 길이는 샘플 수이고 mp4 길이는 0, SVG 픽셀이 시간에 따라 달라지고 일시정지는 시계를 멈춤, 심볼릭 링크 읽기·쓰기 거절, 수정 키와 `.lnk` 왕복, 폴더·탭에 놓기, 링크된 폴더에는 쓰지 않음, gnome/uri-list 왕복, Wayland 가짜 컴포지터와 X11 CLIPBOARD, XdndPosition 전달, Shift+F10 배경 메뉴의 탐색기 열기.

clippy `--all-targets`의 `compiler-message` 경고 개수(라이브러리와 시험이 같은 경고를 두 번 세는 원시 개수)는 Linux 726, `x86_64-pc-windows-gnu` 717입니다. 기준(main: Linux 726 / win-gnu 717)과 같습니다. 이번 파일에서만 새로 나온 경고 이름은 고쳤습니다.

## 스스로 정한 것

- `docs/`에 P07·M1~M7·X6~X11 정의가 없어, 요청 문장으로 번호를 대응했습니다. M1 GIF 프레임, M2 지연 0을 100ms, M3 순환, M4 APNG 프레임, M5 APNG dispose·blend와 지연, M6 애니메이션 WebP는 정지 화면으로 보이지 않음, M7 재생 중에만 시계가 가고 일시정지는 프레임을 유지. X6 Linux 클립보드, X7 창 안 폴더·탭, X8 끌어오기, X9 끌어내기, X10 수정 키, X11 같은 볼륨이면 이동.
- 마크다운은 원문 덤프가 아니라 그려 보여 주고, 편집이 저장하는 것은 원문입니다.
- 바로 가기는 심볼릭 링크가 아니라 Windows Shell Link이고, 이름은 `파일명.lnk`입니다.
- 탐색기에서 열기는 파일이면 부모에서 그 파일을 선택하고, 폴더와 배경이면 그 폴더를 엽니다. 링크는 풀지 않습니다.
- 오른쪽 단추 끌기 메뉴는 만들지 않았습니다. 왼쪽 단추와 수정 키만 탐색기와 맞춥니다.
- 장치 번호를 모르면 창 안 기본 동작은 복사입니다. 같은 자리에 놓는 것은 기존 붙여넣기 계획이 아무 일도 하지 않게 둡니다.
- X11으로 나갈 때 수정 키가 없고 출발 장치의 번호를 알면 제안 동작은 Move입니다.
- `WAYLAND_DISPLAY`와 `DISPLAY`가 둘 다 있으면 Wayland를 씁니다. 둘 다 없으면 프로세스 안 목록입니다.
- 애니메이션 WebP, CSS SVG, 동영상, 압축 소리, 7z 이하 압축, Wayland·Windows·macOS 끌어내기는 crate를 추가해야 해서 이번 변경에 넣지 않았습니다.
