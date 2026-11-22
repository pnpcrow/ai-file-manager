# PR B 본문 초안

시작점 `ed05831bc10855e50d984faa5e635542be7332a3`(PR #91 머지). `cursor/pr-b-mixed-menu-cleanup`에 `cursor/pr-b-small-fixes`를 일반 머지 커밋으로 합쳤다. 충돌은 없었다.

## 요약

행 우클릭 메뉴를 포인터 아래 줄이 아니라 선택 전체 기준으로 보게 해서, 파일과 폴더가 섞이면 어느 줄을 눌러도 같은 파일 전용 명령이 빠지게 했다. 같은 머지에 작은 수정 네 가지가 들어 있다. 버려진 터치 상한 뒤 주 버튼을 누른 채 우클릭하면 행 메뉴가 열린다. 한 창의 F6과 기능키 잘라내기는 다른 창 복사로 세지 않는다. `build.rs`의 포맷 인자 경고를 하나 줄였다. 복원 중 이름이 바뀌면(`RestoreOver::Changed`) 영구 삭제 질문을 거두고 새 파일은 지우지 않는다.

## 섞인 선택 메뉴

이미 선택된 줄을 우클릭하면 그 선택이 유지되고, 선택 밖 줄을 우클릭하면 그 줄만 선택이 된다(`prepare_context_row`). 한 창 기준이다. 아래 표는 고치기 전이다. 지금 동작은 이 절의 「맞춘 것」만 본다.

고치기 전

| 항목 | 파일만 | 폴더만 | 섞임, 파일을 우클릭 | 섞임, 폴더를 우클릭 |
| --- | --- | --- | --- | --- |
| 미리보기 | 항상 | 항상 | 항상 | 항상 |
| F4 편집 | 그 파일이 텍스트·코드·문서일 때 | 없음 | 클릭한 파일이 텍스트·코드·문서이면 있음 | 없음 |
| 이미지 간편 편집 | 그 파일이 이미지일 때 | 없음 | 클릭한 파일이 이미지이면 있음 | 없음 |
| 복사, 잘라내기 | 선택이 있을 때 | 선택이 있을 때 | 있음 | 있음 |
| 붙여넣기 | 항상 | 항상 | 항상 | 항상 |
| 이름 바꾸기 | 선택이 하나일 때 | 선택이 하나일 때 | 없음 (둘 이상) | 없음 |
| 삭제 (F8 휴지통) | 선택이 있을 때 | 선택이 있을 때 | 있음 | 있음 |
| 터미널 | 목록의 현재 폴더 | 클릭한 폴더 | 현재 폴더 | 클릭한 폴더 |
| ZIP으로 압축 | 있음 | 있음 | 있음 | 있음 |
| ZIP 풀기 | 선택이 그 zip 하나일 때 | 없음 | 없음 | 없음 |
| 체크섬 | 파일을 클릭하면, 폴더가 섞여 있어도 | 없음 | 있음 | 없음 |
| 파일 분할 | 선택이 그 파일 하나일 때 | 없음 | 없음 | 없음 |
| 분할 합치기 | 선택이 그 `.001` 하나일 때 | 없음 | 없음 | 없음 |
| 열기, 연결 프로그램, 속성 | 항목 없음 | 항목 없음 | 항목 없음 | 항목 없음 |

옆 탭으로 복사·이동은 패널이 둘일 때만 나온다. 같은 섞인 선택이라도 파일을 누르냐 폴더를 누르냐에 따라 편집, 이미지 편집, 체크섬이 생겼다 없어졌다.

셸 폴더는 여러 항목에 객체 하나를 만들 수 있을 때만 성공한다(문서). `IShellFolder::GetUIObjectOf`는 `IContextMenu`를 항목이 여러 개여도 요청할 수 있다.

https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ishellfolder-getuiobjectof

여러 항목의 특성은 교집합이다. `GetAttributesOf`는 요청한 특성 중 모든 항목에 공통인 것만 돌려준다.

https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ishellfolder-getattributesof

`SFGAO_FOLDER`는 지정한 항목이 폴더일 때다. 파일과 폴더가 섞이면 공통이 아니므로 폴더 전용으로 남지 않는다. `SFGAO_CANCOPY`, `SFGAO_CANMOVE`, `SFGAO_CANDELETE`는 파일과 폴더가 모두 가질 수 있는 능력이다. `SFGAO_HASPROPSHEET`는 속성 시트가 있다는 뜻이다.

https://learn.microsoft.com/en-us/windows/win32/shell/sfgao

Windows 11 파일 탐색기의 줄어든 메뉴에서 흔한 동작은 위쪽의 잘라내기, 복사, 붙여넣기, 이름 바꾸기, 공유, 삭제다. Windows 10 메뉴의 나머지 명령은 더 많은 옵션 표시에 있다. 이 페이지는 파일 하나를 우클릭한 경우를 설명한다.

https://support.microsoft.com/en-us/windows/experience/fileexplorer/file-explorer-in-windows

열기, 인쇄, 편집은 항목을 15개보다 많이 고르면 메뉴에서 빠진다. 레지스트리 `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\MultipleInvokePromptMinimum` 기본값은 15다. 적용 대상으로 적힌 것은 Windows 10 전 에디션이다.

https://learn.microsoft.com/en-us/troubleshoot/windows-client/shell-experience/context-menus-shortened-select-over-15-files

연결 프로그램은 폴더에는 나오지 않는다. 확장자가 다른 파일을 함께 고르면 열기와 연결 프로그램이 둘 다 나오지 않는다. 확장자가 같은 파일을 여러 개 고르면 열기만 나오고, 연결 프로그램은 파일이 하나일 때만 나온다. Microsoft Answers 지원 엔지니어 Chethan Kumar, 2010-03-26.

https://learn.microsoft.com/en-us/answers/questions/2433750/how-do-i-use-open-and-open-with-for-multiple-files

표준 동사에서 `open`은 파일이나 폴더를 열고, `properties`는 속성 시트를 연다. `edit`는 이 표준 동사 목록에 없다. 편집은 문서 형식에 붙는 동사고, 위 KB에서 열기·인쇄와 같이 여러 항목 제한을 받는다.

https://learn.microsoft.com/en-us/windows/win32/shell/context-menu-handlers

동사의 `MultiSelectModel`이 선택 개수와 맞지 않거나 위 한도를 넘으면 그 동사는 메뉴에 나오지 않는다. `Single`은 하나일 때만, `Document`는 항목마다 창을 여는 동사로 기본 한도가 15개다.

https://learn.microsoft.com/en-us/windows/win32/shell/how-to-employ-the-verb-selection-model

기본 폴더 메뉴가 받는 명령에는 삭제, 잘라내기(`DFM_CMD_MOVE`), 복사, 속성(`DFM_CMD_PROPERTIES`), 붙여넣기, 이름 바꾸기(`DFM_CMD_RENAME`)가 있다. 이 페이지는 명령이 있다는 설명이다.

https://learn.microsoft.com/en-us/windows/win32/shell/dfm-invokecommandex

맞춘 것:

- F4 편집은 클릭한 줄이 텍스트·코드·문서이고, 선택에 폴더가 없고, 선택이 1개 이상 15개 이하일 때만 나온다. 섞인 선택에서는 빠진다. 16개 이상의 텍스트 파일만 골라도 빠진다.
- 이미지 간편 편집, 체크섬, 그 아래의 분할·합치기는 선택에 폴더가 있으면 빠진다. 분할·합치기는 원래 선택이 그 파일 하나일 때만이라, 섞인 선택에서는 원래도 없었다. 체크섬은 파일을 우클릭하면 폴더가 섞여 있어도 나왔는데, 이제 빠진다.
- 복사, 잘라내기, 삭제는 `SFGAO_CANCOPY` / `CANMOVE` / `CANDELETE`가 파일과 폴더 모두에 있어 섞인 선택에서도 활성이다.
- 열기, 연결 프로그램은 앱에 없는 항목이다. 새로 넣지 않았다.

시험 `row_menu_items_follow_files_folders_and_a_mix`는 파일만, 폴더만, 섞임(파일 클릭과 폴더 클릭)의 버튼 집합을 본다. `edit_leaves_the_row_menu_after_fifteen_files`는 텍스트 파일 15개에는 편집이 있고 16개에는 없다. `a_mixed_selection_offers_the_same_other_tab_buttons_on_either_row`는 두 창에서 같은 섞인 선택을 파일 줄과 폴더 줄로 우클릭했을 때 옆 탭 복사·이동 버튼이 각각 1개로 같다. `a_right_click_outside_a_mix_uses_that_row_for_edit_and_checksums`는 섞인 선택 상태에서 선택 밖 텍스트 파일을 우클릭하면 선택이 그 파일로 바뀌고 편집과 체크섬이 돌아온다. `explorer_ui`의 `edit_stays_for_a_few_text_files_and_leaves_a_mix_or_a_long_selection`, `a_folder_in_the_selection_drops_a_file_only_verb`도 통과했다.

## #88 잔여 우클릭

길게 누르기 상한(버려진 터치 2초)이 지난 뒤에도 주 버튼이 같은 행에 내려가 있으면, 그 다음 프레임이 egui의 긴 터치가 된다. 그 프레임은 `context_menu`를 등록했다가 `dismiss_leftover_long_touch`로 곧바로 닫았다. 팝업 위젯은 그 프레임에 이미 만들어져 있고, egui는 이전 프레임의 위젯으로 히트 테스트를 한다. 그래서 바로 다음 프레임의 우클릭은 행이 아니라 그 팝업에 닿고, `button_clicked(Secondary)`는 참이어도 행 메뉴는 열리지 않았다.

긴 터치 프레임에는 메뉴를 등록하지 않는다. `leftover_long_touch_without_click`이 참이면 탭 메뉴와 행 메뉴 모두 `context_menu`를 호출하지 않는다. 같은 프레임의 실제 우클릭은 `clicked_by(Secondary)`와 `pointer.button_clicked(Secondary)` 둘 다로 알아본다. 라이브 손가락의 2초 메뉴, 드래그 중의 메뉴 차단은 그대로다. 행 메뉴 안쪽의 섞인 선택 정책(`show_edit_verb`, `show_file_only_verb`)도 그대로다.

시험 `a_right_click_while_primary_is_held_after_the_abandoned_limit_opens_the_row_menu`는 상한 프레임과 그 다음 긴 터치 프레임에서 메뉴가 닫혀 있고 선택이 비어 있음을 확인한 뒤, 주 버튼을 누른 채로 같은 행을 우클릭한다. 행 메뉴가 열리고 `0001.txt`가 선택되며, 다음 프레임에도 메뉴가 남는다.

`drag_selection_tests` 51개가 통과했다. 0.8초 전에 움직이면 스크롤, 0.8초 뒤에 움직이면 드래그, 2초 동안 움직이지 않으면 메뉴, 드래그가 시작된 뒤에는 메뉴가 없다.

## 한 창 잘라내기 개수 시험

`one_pane_does_not_count_cut`이 두 곳을 고정한다.

- F6(잘라내기)는 `copy_or_move_calls`를 올리지 않고, 다른 창 복사/이동을 요청하지 않는다. 파일도 그대로다.
- 기능키 막대를 켜도 한 창에서는 `fn_f6_cut` 버튼이 0개다. 두 창에서는 1개라서, 트리가 비어서 통과하는 경우는 아니다.

## build.rs clippy

`println!("cargo:warning=Failed to embed Windows icon resource: {e}");`

`uninlined_format_args` 경고가 양쪽에서 하나 줄었다. `build.rs` 경고는 Linux와 `x86_64-pc-windows-gnu` 모두 0이다. lib test 쪽에 나오던 `same_file_reads`, `ForceSizeMismatch` dead_code 경고는 이번 변경 전이었다.

## 복원 Changed 뒤 확인창

`RestoreOver::Changed`이면 그 파일을 지우지 않는다. `ask_permanent`를 거짓으로 두고 `occupant`를 `None`으로 비운다. 새 파일을 다시 찍지 않는다. 찍으면 다음 확인이 그 파일과 맞아 지울 수 있다. 항목은 대기열 앞에 그대로 두어, 창은 바꾸기/건너뛰기/취소로 다시 쓸 수 있다. 기존 `a_replace_after_the_restore_name_is_replaced_does_not_trash_the_new_one`이 요구하는 `TrashRestore { ask_permanent: false }`도 유지된다.

시험 `a_changed_restore_name_drops_the_permanent_question`은 휴지통이 없는 영구 삭제 질문에서 이름을 폴더로 바꾼 뒤 예를 누른다. `keep.txt`와 휴지통 복사본이 남고, `ask_permanent`는 거짓, `occupant`는 없다. 다시 바꾸기를 눌러도 폴더는 남고 같은 상태다.

시험 `a_changed_name_stays_when_the_queue_skips_or_cancels`는 대기열에 이름을 둘 두고 첫 이름을 폴더로 바꾼 뒤 바꾸기를 누른다. 건너뛰기는 그 폴더와 휴지통 복사본을 남기고 다음 이름으로 넘어가며, 다음 바꾸기는 그 다음 이름만 되돌리고 바뀐 자리는 그대로다. 취소는 질문을 닫고, 바뀐 자리와 휴지통 복사본과 다음 이름의 현재 파일을 그대로 둔다.

## 변이

변이는 확인만 하고 커밋하지 않았다.

- `PaneAction::Cut`이 `perform_copy_or_move`를 호출하게 하면 `one_pane_does_not_count_cut`이 `F6 cut was counted as an other-pane copy or move`로 실패했다. 기존 `one_pane_f5_and_f6_do_not_move_a_file`은 파일이 그대로라서 통과했다.
- `render_bottom_bars`가 `show_function_key_bar`만 보고 한 창 여부를 빼면 새 시험이 `one pane counted the cut key`로 실패했다. `explorer_ui`의 `the_function_key_bar_is_only_for_commander`는 함수 본문만 보므로 통과했다.
- Changed에서 `ask_permanent = false`와 `occupant = None` 두 대입을 빼면 `a_changed_restore_name_drops_the_permanent_question`이 `the permanent question stayed after the name changed`로 실패했다. 기존 `a_yes_after_the_restore_name_is_replaced_does_not_delete_the_new_one`과 `a_replace_after_the_restore_name_is_replaced_does_not_trash_the_new_one`은 통과했다.
- 안쪽 `dismiss_leftover_long_touch`를 지운 뒤, 행 메뉴의 바깥 `leftover_long_touch_without_click` 가드를 빼면 `a_right_click_while_primary_is_held_after_the_abandoned_limit_opens_the_row_menu`가 `the frame after the abandoned-touch limit opened the menu`로 실패했다.
- 건너뛰기가 다음 항목의 `occupant`를 다시 찍지 않으면 `a_changed_name_stays_when_the_queue_skips_or_cancels`가 `the next replace did not put the second name back`으로 실패했다. 취소가 바뀐 자리의 디렉터리를 지우면 같은 시험이 `keep.txt`를 읽지 못해 실패했다.
- 옆 탭 복사·이동을 클릭한 줄이 파일일 때만 내면 `a_mixed_selection_offers_the_same_other_tab_buttons_on_either_row`가 파일 `(1, 1)`, 폴더 `(0, 0)`으로 실패했다.
- `prepare_context_row`를 빼면 `a_right_click_outside_a_mix_uses_that_row_for_edit_and_checksums`가 선택을 `b.txt`로 바꾸지 못하고 `["sub", "a.txt"]`에 머물러 실패했다.

## 사전 점검 반영

- 필수 1: 「맞춘 것」과 「탐색기와 다르게 둔 점」에서 섞인 선택이면 탐색기도 열기·연결 프로그램을 뺀다는 문장을 뺐다. 앱에 그 항목이 없다는 사실만 남겼다. 탐색기가 섞인 선택에서 그 둘을 빼는지는 「확인 못 함」에만 둔다. 2010 Answers 글은 확장자가 다른 파일 이야기라 근거로 쓰지 않는다.
- 권장 1: 메뉴 표 제목을 「고치기 전」으로 달았다. 지금 동작은 「맞춘 것」만 본다.
- 권장 2: `GetUIObjectOf`는 셸 폴더가 여러 항목에 객체 하나를 만들 수 있을 때만 성공한다는 문서 범위로 낮췄다. 실기로 못 본 메뉴 모습은 「확인 못 함」에 있다.
- 권장 3: 바깥 가드 때문에 도달하지 않던 `dismiss_leftover_long_touch` 호출과 그 함수를 지웠다. 클로저 바로 위에 바깥 가드가 메뉴 등록을 막는다는 주석을 남겼다. 가드를 빼는 변이는 위와 같이 새 우클릭 시험을 실패시킨다.
- 권장 4: Changed 대기열 둘에서 건너뛰기·취소, 두 창 섞인 선택의 옆 탭 버튼 개수, 선택 밖 우클릭이 편집·체크섬을 한 항목으로 되돌리는 시험을 넣었다. 변이는 위와 같이 실패하고 되돌렸다.

## 시험 숫자

r2 반영 뒤 `cargo +1.88.0 test --all-targets`는 1777 passed, 0 failed, 8 ignored.

- lib 1485 passed, 5 ignored
- agent_local 12
- ai_connection 27
- classify 30
- config_files 8
- config_migration 43
- default_runtime_paths 1
- emergency_mode 1
- installer 41 passed, 1 ignored
- installer_process 3 passed, 1 ignored
- instance_process 6
- integration_tests 29
- organize_off 1
- runtime_process 80 passed, 1 ignored
- vision_local 10

이름까지 확인한 시험: `drag_selection_tests` 54 passed, `row_menu_items_follow_files_folders_and_a_mix`, `edit_leaves_the_row_menu_after_fifteen_files`, `a_mixed_selection_offers_the_same_other_tab_buttons_on_either_row`, `a_right_click_outside_a_mix_uses_that_row_for_edit_and_checksums`, `one_pane_does_not_count_cut`, `a_changed_restore_name_drops_the_permanent_question`, `a_changed_name_stays_when_the_queue_skips_or_cancels`, `a_right_click_while_primary_is_held_after_the_abandoned_limit_opens_the_row_menu`, `a_move_after_the_abandoned_menu_does_not_start_a_drag`, `a_release_after_the_abandoned_menu_keeps_the_selection`, `a_secondary_click_on_another_row_does_not_use_this_rows_exception`.

clippy는 `cargo +1.88.0 clippy --all-targets --message-format=short`의 `generated N warning` 합이다. Linux 730(상한 731), `x86_64-pc-windows-gnu` 719(상한 720). `cargo +1.88.0 check --all-targets --target x86_64-pc-windows-gnu`는 통과했다.

## 탐색기와 다르게 둔 점

- 속성은 표준 동사 `properties`이고, 파일과 폴더 모두 `SFGAO_HASPROPSHEET`를 가질 수 있어 섞인 선택의 공통 특성으로 남는다. 기본 메뉴 명령 `DFM_CMD_PROPERTIES`도 있다. 앱에는 속성 시트가 없다. 속성 창을 새로 만드는 것은 이 덩어리의 범위를 넘어서, 메뉴 항목은 넣지 않았다.
- 열기와 연결 프로그램은 앱에 없다. 파일의 기본 동작은 미리보기다. 고르는 프로그램 창은 만들지 않았다.
- 이름 바꾸기는 선택이 하나보다 많으면 메뉴에서 빠진다. 탐색기가 그때 항목을 회색으로 남기는지, Windows 11이 여러 항목 이름 바꾸기를 켜 두는지는 확인하지 못했다.
- F4 편집을 텍스트 파일 여러 개(15개 이하)에서 고르면 메뉴에는 나온다. 누르면 선택 전체가 아니라 클릭한 파일만 편집으로 연다. 탐색기의 편집 동사는 고른 문서마다 동작하는 쪽에 가깝다. 동작을 여러 파일로 넓히지는 않았다.
- 체크박스, 선택 강조, 펜·터치·마우스(0.8초, 2초, 드래그 뒤 메뉴 없음)는 건드리지 않았다.

## 확인 못 함

- 이름 바꾸기를 섞인 선택에서 빼는지, 비활성으로 두는지, 여러 항목 이름 바꾸기로 켜 두는지는 문서를 못 찾았다. `SFGAO_CANRENAME`은 항목을 바꿀 수 있다는 공통 특성일 뿐, 메뉴 명령이 둘 이상에서 활성인지는 아니다. `DFM_CMD_RENAME`도 명령 이름만 있다. Windows 11 지원 페이지의 아이콘 줄에 이름 바꾸기가 있지만, 섞인 선택에서 회색인지는 없다. 지금도 선택이 하나일 때만 나오고, 섞이면 빠진다.
- 붙여넣기를 섞인 선택에서 빼는지는 못 찾았다. Windows 11 지원 페이지는 파일 우클릭의 흔한 동작에 붙여넣기를 넣는다. 클립보드가 비었을 때 빠지는지도 없다. 행 메뉴에는 계속 나온다.
- 미리보기, 옆 탭으로 복사·이동, ZIP 압축, ZIP 풀기는 탐색기 표준 동사가 아니다. ZIP은 파일만, 폴더만, 섞임 모두에서 계속 나온다.
- 섞인 선택에서 탐색기가 열기와 연결 프로그램을 빼는지, 비활성으로 두는지는 확인하지 못했다. 2010 Answers 글은 확장자가 다른 파일 이야기라, 파일과 폴더가 섞인 선택의 근거가 아니다.
- `GetUIObjectOf` 문서는 여러 항목에 객체 하나를 만들 수 있을 때만 성공한다고 할 뿐, 그 메뉴에 어떤 항목이 보이는지는 실기로 확인하지 못했다.
- 이미지 간편 편집을 폴더 없이 이미지와 다른 파일을 함께 골랐을 때 빼는지는 못 찾았다. 폴더가 없을 때 이미지를 우클릭하면 예전처럼 나온다. `MultiSelectModel = Single`은 셸 동사 한도라, 이 앱 명령에 개수 1을 강제하지 않았다.
- 체크섬을 폴더 없이 파일을 여러 개 골랐을 때 빼는지는 못 찾았다. 폴더가 없으면 예전처럼 나온다.
- 확장자가 다른 문서(예를 들면 `.txt`와 `.doc`)만 골랐을 때 편집을 빼는지는 못 찾았다. 지원 엔지니어 글은 그때 열기와 연결 프로그램이 빠진다고 했고, 편집은 말하지 않았다. 둘 다 편집할 수 있는 종류이고 15개 이하이며 폴더가 없으면 편집은 남는다.
- Windows 11 기본 메뉴가 섞인 선택에서 열기·연결 프로그램·이름 바꾸기·속성·공유를 빼는지 비활성인지는, 위의 지원 페이지가 파일 하나 기준이라 확인하지 못했다. 15개 한도 KB의 적용 대상도 Windows 10이다. 더 많은 옵션의 클래식 메뉴가 그 셸을 쓰므로 편집 한도는 그 메뉴 기준으로 맞췄다.
- 공유, 바로 가기 만들기, 빠른 실행에 고정, 새 탭에서 열기, 새 창에서 열기는 이 앱 행 메뉴에 없고, 섞인 선택에서 탐색기가 빼는지 비활성인지는 문서에서 확인하지 못했다.

## 스스로 정한 것

- 터미널은 섞인 선택에서도 클릭한 줄 기준이다. 폴더 줄은 그 폴더, 파일 줄은 현재 폴더를 연다. 항목 집합만 선택 전체 기준이다.
- 키보드 메뉴 키와 Shift+F10으로 행 메뉴를 여는 기능은 앱에 없다. 이번 범위 밖이고, 다음 작업 후보다.
- F4 키와 하단 F4는 이번에 바꾸지 않았다. 초점 항목을 편집으로 연다. 편집 경계(폴더가 섞임, 16개)는 행 메뉴에만 적용한다. 키와 하단 버튼은 다음 작업 후보다.

## 남는 틈

- 우클릭이 긴 터치와 같은 프레임에 들어오면 egui가 누름 시각을 다시 잡아 긴 터치가 꺼지고, 클릭으로 메뉴가 열린다. 그 둘은 같은 프레임에 같이 참이 되지 않아, 그 겹침을 시험이 직접 재현하지는 않는다. `button_clicked(Secondary)`는 포인터가 그 행 안에 있을 때만 이 행의 우클릭이다.
- 주 버튼이 내려가 있는 동안 egui 메뉴는 `hovered && primary_down`이면 다음 프레임에 닫는다. 이번 재현에서는 우클릭 직후 행이 hovered가 아니어서 메뉴가 유지됐다. 포인터가 행 위에 남고 행이 hovered로 잡히는 배치에서는 한 프레임 뒤에 닫힐 수 있다.
- 한 창 행 메뉴의 `menu_cut`이 1개여야 하는 쪽은 이번에 세지 않았다. 편집 메뉴 시험이 그 항목을 보고, 행 메뉴 시험은 복사/붙여넣기와 다른 탭 항목만 센다. 이번에 잠근 것은 세면 안 되는 쪽(F6 호출 횟수, 한 창 기능키 버튼)이다.
- Changed는 창을 닫지 않고 질문을 보통 바꾸기 질문으로 되돌린다. 한 항목이면 사용자가 건너뛰기나 취소를 눌러야 창이 닫힌다.

이 파일 `artifacts/pr-b-body-draft.md`는 PR을 머지하기 전에 지울 예정이다. 이번 r2에서는 본문만 고쳤고, 지우기는 본문을 PR로 옮긴 뒤에 한다.

## r2 (히나타 r1 권장 4건)

- 버려진 터치 뒤에 우클릭으로 행 메뉴가 열리면, 그 누름의 `list_press`를 그 프레임에 끝낸다. 메뉴가 열린 누름이 목록 드래그나 `click_row`로 이어지지 않는다. 손가락을 2초 누르고 움직이는 경우는 우클릭이 아니라 긴 터치라 `list_press`를 지우지 않는다. 그 시험은 그대로 통과했다.
- `secondary_click_this_frame`은 포인터가 그 행 `Response` 안에 있을 때만 참이다. 밖에 있으면 프레임 전체의 `button_clicked(Secondary)`로 이 행의 예외가 되지 않고, 이 행은 메뉴를 등록하지 않는다.
- 영어 주석 두 곳(툴바 메뉴를 막는 곳, `sync_touch_menu_delay` 설명)은 지운 안쪽 dismiss를 말하지 않는다. 그 프레임에는 메뉴를 등록하지 않는다고 적었다.
- 변이 목록의 옛 항목(메뉴가 닫힌 채로 실패)은 지웠다. 가드를 빼면 `the frame after the abandoned-touch limit opened the menu`로 실패한다는 항목만 남겼다.

시험 세 개. 변이는 확인만 하고 되돌렸다.

- `a_move_after_the_abandoned_menu_does_not_start_a_drag`: 메뉴가 열린 뒤 8px을 움직여도 메뉴가 유지되고 드래그가 시작되지 않는다. 다음 프레임도 메뉴가 열려 있다. `list_press = None`을 빼면 `the move past 6px started a list drag`로 실패했다.
- `a_release_after_the_abandoned_menu_keeps_the_selection`: 6px 안에서 떼도 선택이 `0000.txt`와 `0001.txt`로 남는다. 우클릭 직후 프레임의 떼기는 egui가 `primary_clicked`로 봐서 `click_row`에 닿지 않는다. 시험은 클릭 시간(0.8초)이 지난 프레임에 주 버튼을 떼어, `click_row`에 닿는 떼기를 잠근다. 긴 터치가 먼저 오지 않게, 새 누름으로 시간을 다시 잡고 그 시간이 끝나는 프레임에 떼었다. `list_press = None`을 빼면 선택이 `["0001.txt"]`로 줄며 실패했다.
- `a_secondary_click_on_another_row_does_not_use_this_rows_exception`: 누름은 `0001.txt` 맨 위 1px, 우클릭은 6px 위라 윗줄 위이고 클릭 거리 안이다. 이 행은 메뉴를 열지 않고 선택도 비어 있다. 포인터가 행 안에 있는지를 보지 않으면 `this row opened its menu for a secondary click on the row above`로 실패했다.

`cargo +1.88.0 test --all-targets`는 1777 passed, 0 failed, 8 ignored. lib 1485 passed, 5 ignored. clippy `generated N warning` 합은 Linux 730, `x86_64-pc-windows-gnu` 719. 둘 다 늘지 않았다.
