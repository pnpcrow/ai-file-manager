# 제목 후보

1. 미리보기는 이름 대리가 있을 때만 거절하고, 열기 실패 이유는 본문에 적는다
2. 링크가 아닌 열기 오류로 미리보기 본문을 비우지 않는다

# 본문

## 요약

사진·그림·압축 미리보기가, 정션이나 심볼릭이 아닌 경로에서도 본문에 `미리보기를 사용할 수 없습니다.`만 남길 수 있던 경로를 좁힌다.

- 이름 대리(심볼릭, 정션, `IO_REPARSE_TAG_MOUNT_POINT` 같은 name-surrogate 재분석점)가 있을 때만 링크 거절이다.
- 열기에서 난 I/O 오류는 링크 거절로 보지 않고, 그 이유로 본문을 비우지 않는다.
- 거절이든 실패든 이유는 제목줄만이 아니라 미리보기 본문에 보인다. 제목줄 초록 글씨는 이름이 길면 잘릴 수 있다.
- zip·7z를 포함한 압축은 같은 열기 실패면 사진과 같은 문구를 쓴다. 파일 자체가 안 열리는 경우만 따로 안내한다.

탐색기 끌어다 놓기(`ole_drag` / `file_drag` / 앱에서 탐색기로 시작하는 경로)는 넣지 않았다.

## 이번 변경이 가정하는 것

이 증상은 실기기 Windows 테스트 빌드에서, 약 4주 전 같은 폴더에서는 미리보기가 되던 파일이 지금은 안 된다는 보고에서 왔다. 일반 파일은 헥스만 보이고, 사진·그림·zip·7z는 본문이 `미리보기를 사용할 수 없습니다.`만 나왔으며, 확인 안내의 정션이 아니라 일반 폴더이고 링크 거절 배너는 보이지 않았다고 한다.

코드상 `contains_link`는 `Probe::Link | Probe::Io(_)`이다. 사진 미리보기는 이 값이 참이면 링크 거절 배너만 제목줄에 두고 본문을 `PreviewContent::None`으로 비운다. 압축은 `archive_list::list_path`가 `nofollow::read` 실패를 한 문자열로 뭉개고, 역시 본문은 같은 빈 안내만 보여 준다. 제목줄이 잘리면 거절이나 실패 이유는 화면에 남지 않는다.

Windows에서 정션이 없는 폴더의 NT 걷기만으로 I/O 오류가 나는지는 이번 환경에서 확인하지 못했다. 원인은 그 가능성을 포함한 이 분기라고 보고, 확정이라고 쓰지 않는다. `8b7b274`에서 `3cafec8` 사이의 `nofollow`와 사진·SVG·텍스트·미디어 로딩이 같다는 점도, 최근 차이만으로는 증상이 설명되지 않는다는 보고와 맞다.

## 동작

- `nofollow::read`가 `OpenError::Link`이면 대상은 열지 않는다. 문구는 기존 `preview_refused_link`이다.
- `OpenError::Io`이면 링크 문구를 쓰지 않는다. 사진·SVG·`.md`·압축이 같은 `preview_file_unopenable`을 본문에 보여 준다. `{}`에는 OS 오류가 들어간다.
- 바이트는 읽혔는데 압축 형식이 깨졌거나 디코더가 없으면, 그 실패 이유를 본문에 보여 준다. "파일을 열 수 없습니다"는 쓰지 않는다.
- 쓰기 쪽 `contains_link`는 그대로다. 조상을 열 수 없어 링크인지 확신할 수 없으면 덮어쓰기는 여전히 거부한다. 미리보기만 그 오류를 링크 거절로 쓰지 않는다.

이름 대리를 따라가서 여는 동작으로 되돌리지 않았다. `File::open` / `fs::read` / `canonicalize` / `read_link`로 대상을 열지 않는다.

## 이번 범위 밖에 둔 기존 구멍

텍스트·헥스·PDF는 아직 링크를 따라 열 수 있다. 이번 범위가 아니라 고치지 않았다.

- 텍스트·코드·문서(`load_text_or_doc_preview`): `src/preview.rs` 1583 `fs::File::open`. `.md`는 `nofollow::read`이다.
- 헥스(`load_hex_preview`): `src/preview.rs` 1841 `fs::File::open`. 실행 파일·바이너리의 기본 경로이고, nofollow로 읽은 뒤 그림으로 풀리지 않은 사진의 폴백도 이 함수를 탄다.
- PDF(`load_pdf_preview`): `src/preview.rs` 1611 `lopdf::Document::load`.
- PDF 폴백(`extract_fallback_pdf_strings`): `src/preview.rs` 1665 `fs::read`.

## 화면에 나오는 문구

거절은 기존 6개 언어 문구를 그대로 쓴다. `{}`는 경로이다.

- 한국어: `링크를 거부했습니다: {}`
- English: `refused a link: {}`
- 日本語: `リンクを拒否しました: {}`
- 简体中文: `已拒绝链接：{}`
- Español: `se rechazó un enlace: {}`
- Deutsch: `Link abgelehnt: {}`

파일 자체가 안 열릴 때만 쓰는 새 문구다. `{}`는 열기 오류이다. 압축의 같은 실패도 이 문구를 사진과 같이 쓴다.

- 한국어: `파일을 열 수 없습니다: {}`
- English: `Could not open the file: {}`
- 日本語: `ファイルを開けません: {}`
- 简体中文: `无法打开文件：{}`
- Español: `No se pudo abrir el archivo: {}`
- Deutsch: `Die Datei konnte nicht geöffnet werden: {}`

깨진 압축, xz 디코더 없음, 움직이는 WebP처럼 이미 있던 실패 문구는 유지하고, 이제 본문에도 보인다. 이유가 없으면 본문은 여전히 `미리보기를 사용할 수 없습니다.`이다.

## 시험

고치기 전 로더에서 `an_open_error_on_a_plain_file_is_not_a_link_refusal`는 실패했다. 검색할 수 없는 일반 디렉터리 안의 gif가 `링크를 거부했습니다: ...`로 보고되었다.

추가하거나 보강한 시험:

- 이름 대리가 실제로 있을 때만 거절한다. Linux 심볼릭은 `is_name_surrogate`이고 읽지 않는다. 조상 디렉터리를 열 수 없는 일반 파일은 이름 대리가 아니고 `OpenError::Io`이다. 쓰기용 `contains_link`는 그 경우에도 참이다.
- Windows 재분석점 태그는 Linux 심볼릭과 따로 본다. `IO_REPARSE_TAG_SYMLINK`(0xA000000C), `IO_REPARSE_TAG_MOUNT_POINT`(0xA0000003), `IO_REPARSE_TAG_LX_SYMLINK`(0xA000001D)는 이름 대리이다. `IO_REPARSE_TAG_CLOUD`, `DEDUP`, `NFS`, `APPEXECLINK`와 0은 아니다. 재분석점을 실제로 만드는 Windows 실행은 하지 못했다.
- 열기 I/O만 난 일반 파일은 링크 거절로 본문을 비우지 않는다.
- 거절·실패 이유는 `preview_none_body`가 본문 문자로 고르고, 그 문자를 본문 라벨이 그린다.
- 같은 열기 실패(조상을 열 수 없음, 파일 모드 0, 없는 파일)에서 사진과 zip의 본문 문구가 같다.
- 심볼릭과, 열리지만 깨진 7z는 "파일을 열 수 없습니다"가 아니다. 없는 파일과 열리지 않는 파일만 그 안내이다.
- 심볼릭 `.md`와 gif는 대상 내용을 보여 주지 않는다.

`DISPLAY=:99`에서 `cargo +1.88.0 test --locked --all-targets`는 실패 0이다.

- lib `src/lib.rs`: 1741 passed, 0 failed, 5 ignored (1746)
- `src/main.rs`: 0
- 통합 시험 합계: 292 passed, 0 failed, 3 ignored
  - agent_local 12, ai_connection 27, classify 30, config_files 8, config_migration 43, default_runtime_paths 1, emergency_mode 1, installer 41 (+1 ignored), installer_process 3 (+1 ignored), instance_process 6, integration_tests 29, organize_off 1, runtime_process 80 (+1 ignored), vision_local 10

clippy `-D warnings`:

- Linux `cargo +1.88.0 clippy --locked --all-targets`: 경고 없이 종료
- `x86_64-pc-windows-gnu` `cargo +1.88.0 clippy --locked --all-targets --target x86_64-pc-windows-gnu`: 경고 없이 종료

`cargo +1.88.0 check --locked --target x86_64-pc-windows-gnu`도 통과했다.

## 확인하지 못한 것

- Windows 실기기에서 정션 없는 폴더의 NT 걷기가 I/O 오류를 내는지는 재현하지 못했다. Wine으로 재분석점을 만들어 열지도 못했다. 태그 판별과 Linux 심볼릭·권한 오류만 시험했다.
- 그래서 이 변경이 보고된 폴더의 사진 바이트를 다시 보여 주는지는 여기서 확인하지 못했다. nofollow가 그 파일을 열지 못하면, 링크를 따라 여는 대신 `파일을 열 수 없습니다: {오류}`가 본문에 남는다.
