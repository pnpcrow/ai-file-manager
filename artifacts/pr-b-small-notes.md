# PR B 두 번째 덩어리

시작점은 `ed05831bc10855e50d984faa5e635542be7332a3`(PR #91 머지본)이다. 브랜치는 `cursor/pr-b-small-fixes`. 일반 커밋만 올렸고, force-push, rebase, PR, 머지, 태그, 릴리스, Cargo 파일 변경은 없다.

## 1. 상한 뒤 주 버튼을 누른 채 우클릭

길게 누르기 상한(버려진 터치 2초)이 지난 뒤에도 주 버튼이 같은 행에 내려가 있으면, 그 다음 프레임이 egui의 긴 터치가 된다. 그 프레임은 `context_menu`를 등록했다가 `dismiss_leftover_long_touch`로 곧바로 닫았다. 팝업 위젯은 그 프레임에 이미 만들어져 있고, egui는 이전 프레임의 위젯으로 히트 테스트를 한다. 그래서 바로 다음 프레임의 우클릭은 행이 아니라 그 팝업에 닿고, `button_clicked(Secondary)`는 참이어도 행 메뉴는 열리지 않았다.

긴 터치 프레임에는 메뉴를 등록하지 않는다. `leftover_long_touch_without_click`이 참이면 탭 메뉴와 행 메뉴 모두 `context_menu`를 호출하지 않는다. 같은 프레임의 실제 우클릭은 `clicked_by(Secondary)`와 `pointer.button_clicked(Secondary)` 둘 다로 알아본다. 라이브 손가락의 2초 메뉴, 드래그 중의 메뉴 차단은 그대로다.

시험 `a_right_click_while_primary_is_held_after_the_abandoned_limit_opens_the_row_menu`는 상한 프레임과 그 다음 긴 터치 프레임에서 메뉴가 닫혀 있고 선택이 비어 있음을 확인한 뒤, 주 버튼을 누른 채로 같은 행을 우클릭한다. 행 메뉴가 열리고 `0001.txt`가 선택되며, 다음 프레임에도 메뉴가 남는다.

터치 규칙은 기존 `drag_selection_tests` 51개가 그대로 통과했다. 0.8초 전에 움직이면 스크롤, 0.8초 뒤에 움직이면 드래그, 2초 동안 움직이지 않으면 메뉴, 드래그가 시작된 뒤에는 메뉴가 없다.

변이: `leftover_long_touch_without_click`이 항상 거짓이 되게 하면 새 시험이 행 메뉴가 닫힌 채로 실패했다. 변이는 커밋하지 않았다.

## 2. 한 창에서 잘라내기를 세지 않는 쪽

`one_pane_does_not_count_cut`이 두 곳을 고정한다.

- F6(잘라내기)는 `copy_or_move_calls`를 올리지 않고, 다른 창 복사/이동을 요청하지 않는다. 파일도 그대로다.
- 기능키 막대를 켜도 한 창에서는 `fn_f6_cut` 버튼이 0개다. 두 창에서는 1개라서, 트리가 비어서 통과하는 경우는 아니다.

변이 두 번, 모두 되돌렸다.

- `PaneAction::Cut`이 `perform_copy_or_move`를 호출하게 하면 새 시험이 `F6 cut was counted as an other-pane copy or move`로 실패했다. 기존 `one_pane_f5_and_f6_do_not_move_a_file`은 파일이 그대로라서 통과했다.
- `render_bottom_bars`가 `show_function_key_bar`만 보고 한 창 여부를 빼면 새 시험이 `one pane counted the cut key`로 실패했다. `explorer_ui`의 `the_function_key_bar_is_only_for_commander`는 함수 본문만 보므로 통과했다.

## 3. build.rs `uninlined_format_args`

`println!("cargo:warning=Failed to embed Windows icon resource: {e}");`

clippy는 `cargo +1.88.0 clippy --all-targets --message-format=json`에서 `reason == compiler-message`이고 `message.level == warning`인 줄의 개수다.

- Linux: 730. 상한 731보다 1 줄었다.
- `x86_64-pc-windows-gnu`: 719. 상한 720보다 1 줄었다.
- `build.rs` 경고는 양쪽 모두 0이다.

`cargo +1.88.0 check --all-targets --target x86_64-pc-windows-gnu`는 통과했다. lib test 쪽에 나오던 `same_file_reads`, `ForceSizeMismatch` dead_code 경고는 이번 변경 전이었다.

## 4. 영구 삭제 확인에서 Changed

`RestoreOver::Changed`이면 그 파일을 지우지 않는다. `ask_permanent`를 거짓으로 두고 `occupant`를 `None`으로 비운다. 새 파일을 다시 찍지 않는다. 찍으면 다음 확인이 그 파일과 맞아 지울 수 있다. 항목은 대기열 앞에 그대로 두어, 창은 바꾸기/건너뛰기/취소로 다시 쓸 수 있다. 기존 `a_replace_after_the_restore_name_is_replaced_does_not_trash_the_new_one`이 요구하는 `TrashRestore { ask_permanent: false }`도 유지된다.

시험 `a_changed_restore_name_drops_the_permanent_question`은 휴지통이 없는 영구 삭제 질문에서 이름을 폴더로 바꾼 뒤 예를 누른다. `keep.txt`와 휴지통 복사본이 남고, `ask_permanent`는 거짓, `occupant`는 없다. 다시 바꾸기를 눌러도 폴더는 남고 같은 상태다.

변이: 두 대입을 빼면 새 시험이 `the permanent question stayed after the name changed`로 실패했다. 기존 `a_yes_after_the_restore_name_is_replaced_does_not_delete_the_new_one`과 `a_replace_...`는 통과했다. 변이는 커밋하지 않았다.

## 돌린 것

`cargo +1.88.0 test --all-targets` 통과. lib 1475 passed, 5 ignored. 통합 시험 실패 0 (agent_local 12, ai_connection 27, classify 30, config_files 8, config_migration 43, default_runtime_paths 1, emergency_mode 1, installer 41 passed / 1 ignored, installer_process 3 passed / 1 ignored, instance_process 6, integration_tests 29, organize_off 1, runtime_process 80 passed / 1 ignored, vision_local 10).

서식만 맞춘 뒤 새 시험 세 개를 다시 돌렸고 통과했다.

## 남는 틈

- 우클릭이 긴 터치와 같은 프레임에 들어오면 egui가 누름 시각을 다시 잡아 긴 터치가 꺼지고, 클릭으로 메뉴가 열린다. 그 겹침을 시험이 직접 재현하지는 않는다. `button_clicked(Secondary)`는 그 프레임을 우클릭으로 남기기 위한 가드다.
- 주 버튼이 내려가 있는 동안 egui 메뉴는 `hovered && primary_down`이면 다음 프레임에 닫는다. 이번 재현에서는 우클릭 직후 행이 hovered가 아니어서 메뉴가 유지됐다. 포인터가 행 위에 남고 행이 hovered로 잡히는 배치에서는 한 프레임 뒤에 닫힐 수 있다.
- 한 창 행 메뉴의 `menu_cut`이 1개여야 하는 쪽은 이번에 세지 않았다. 편집 메뉴 시험이 그 항목을 보고, 행 메뉴 시험은 복사/붙여넣기와 다른 탭 항목만 센다. 이번에 잠근 것은 세면 안 되는 쪽(F6 호출 횟수, 한 창 기능키 버튼)이다.
- Changed는 창을 닫지 않고 질문을 보통 바꾸기 질문으로 되돌린다. 한 항목이면 사용자가 건너뛰기나 취소를 눌러야 창이 닫힌다.
