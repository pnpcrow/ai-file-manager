# eframe 0.29.1 glow 자식 창 AccessKit 패치

crates.io의 eframe 0.29.1을 그대로 복사한 뒤, glow 백엔드만 고쳤다.
버전은 0.29.1이다. wgpu 파일은 원본과 같다. 이 앱은 glow만 켠다.

원본은 레지스트리 크레이트 `eframe-0.29.1`이고, `.cargo_vcs_info.json`의
커밋은 `fe368bacc4a15697e347607e73a56c0299b3d42d`이다.

## 왜

`accesskit_winit` 0.22.4 `Adapter`는 창이 처음 보이기 전에 만들어야 한다.
문서가 그렇게 적혀 있다. 숨긴 채 만들고, 어댑터를 붙이고, 그다음 보이게 한다.
Windows에서는 첫 show 이전에 서브클래스가 걸려 있어야 스크린리더가 그 창을 본다.

eframe 0.29.1 glow는 루트만 그렇게 한다. `init_run_state`가
`ViewportId::ROOT`에 `init_accesskit`을 한 번 부른다. 루트는 이미
`with_visible(false)`로 만들어져 있고, 첫 프레임 뒤에 `post_rendering`이
보이게 한다. 자식 창은 `initialize_window`가 `visible.unwrap_or(true)`로
바로 만들고, `egui_winit::State`의 어댑터는 `None`인 채로 남는다.
`handle_platform_output`은 어댑터가 있을 때만 트리를 넘기므로 자식 창의
트리는 버려진다.

0.31.1, 0.32.0, 0.33.2, 0.37.0 glow도 `init_accesskit`은 루트뿐이다.
버전을 올려도 이 구멍이 메워지지 않고, 0.34부터는 뷰포트 콜백 시그니처가 바뀐다.

## 무엇을 바꿨나

파일은 `src/native/glow_integration.rs` 하나다.

| 함수 | 차이 |
|---|---|
| `GlutinWindowContext` | `accesskit_proxy` 필드를 더했다. `initialize_window`는 `GlowWinitApp::repaint_proxy`를 볼 수 없다. |
| `GlutinWindowContext::new` | 그 필드를 `None`으로 둔다. |
| `GlowWinitApp::init_run_state` | 루트 `init_accesskit` 직전에 프록시를 필드에 넣는다. 루트 호출 자체는 원본과 같다. |
| `GlutinWindowContext::initialize_window` | 창을 새로 만드는 갈래에서만, 자식이고 프록시가 있으면 `with_visible(false)`로 만든 뒤 `State`가 생긴 다음 `init_accesskit`을 한 번 부르고, 빌더가 보이기를 원했을 때만 `set_visible(true)` 한다. |
| `child_viewport_show_after_accesskit` | 그 판단. 루트이거나 프록시가 없으면 `None`. 아니면 빌더의 visible. |

루트는 `GlutinWindowContext::new`가 창을 미리 만들기 때문에 `initialize_window(ROOT)`는
창이 이미 있는 갈래로 들어간다. 그래서 이 패치의 show는 루트에 적용되지 않고,
루트는 여전히 첫 프레임의 `post_rendering`이 보이게 한다.

이미 있는 창에 대한 나중 `initialize_window` 호출은 `set_visible`을 부르지 않는다.
`ViewportCommand::Visible(false)`로 숨긴 자식이 다음 프레임에 다시 나타나지 않게
하려는 것이다. 창을 다시 만드는 경우(빌더가 recreate를 요구하거나, Android에서
창을 떨어뜨린 뒤)에는 새 창마다 어댑터를 한 번 붙인다.

`State::new`는 원본처럼 `get_or_insert_with` 안에 그대로 있다. 루트의 `State`를
빼먹지 않으려고다.

설계 문서 `docs/design/multi-window.md` 4절이 말하는 리더 집합
(뷰포트 id로 `enable_accesskit` / `disable_accesskit`을 세는 것)은 이번 패치에
없다. 승인은 숨긴 채 만들고 `init_accesskit`을 한 번 부른 뒤 보이게 하는
최소 패치였다.

## 시험

`egui_winit::State`의 어댑터 필드는 비공개다. `cargo test`는 테스트를 메인
스레드가 아닌 곳에서 돌리고, winit 0.30은 그 스레드에서 이벤트 루프를 만들면
패닉한다. 그래서 어댑터 유무를 창을 열어 단정할 수 없다. 패치된 eframe은
워크스페이스 멤버가 아니라 `cargo test -p eframe`도 거절한다
("requires dev-dependencies and is not a member of the workspace").

돌아가는 시험은 앱의 `glow_child_windows_init_accesskit_while_hidden`이다.
`initialize_window` 안에서 `with_visible(false)`, `init_accesskit`,
`set_visible` 순서를 잠그고, 루트는 기존 호출이 남는지도 본다.
같은 파일의 `child_accesskit_tests`는 판단 함수의 네 경우를 잠그지만,
위의 이유로 `cargo test`가 컴파일하지 않는다.

로컬에서 예시 바이너리로 자식 뷰포트를 세 프레임 열고 닫아 보았다.
`init_accesskit`이 자식 id에 한 번 찍힌 뒤 프로세스가 정상 종료했다.
그 예시는 저장소에 넣지 않았다. 메인 스레드가 필요하고, 어댑터 필드 자체는
여전히 읽지 못한다.

## 나중에 eframe을 올릴 때

1. 올릴 버전의 `src/native/glow_integration.rs`에서 `init_accesskit`을 찾는다.
2. 자식 뷰포트(루트가 아닌 id)를 처음 보이기 전에 `init_accesskit`을 부르고 있으면, `Cargo.toml`의 `[patch.crates-io]`와 `vendor/eframe-0.29.1-patched`를 지운다. `Cargo.lock`의 eframe은 다시 레지스트리 `source`와 `checksum`을 갖는다.
3. 아직 루트만 초기화하면, 새 버전의 같은 함수에 이 diffs를 다시 얹고 벤더 디렉터리를 그 버전으로 바꾼다. 루트 경로는 건드리지 않는다. `State::new`는 `get_or_insert_with` 밖에 빼지 않는다. 창이 이미 있을 때는 `set_visible`을 부르지 않는다.
4. 0.34 이상은 뷰포트 콜백이 `Context` 대신 `&mut Ui`를 받는다. 패치를 옮기는 일과 앱의 뷰포트 호출을 고치는 일은 따로다.
5. wgpu 백엔드는 이 저장소에서 컴파일하지 않는다. 올릴 때도 glow만 고친다.

## 라이선스

MIT OR Apache-2.0. 파일은 업스트림 커밋 `fe368bac`의 `LICENSE-MIT`,
`LICENSE-APACHE`다. crates.io에 풀린 디렉터리에는 없다. `Cargo.toml`의
`include`가 크레이트 부모의 `../LICENSE-MIT`, `../LICENSE-APACHE`를 가리키기
때문이다. 벤더 폴더 안에 그 두 파일을 두었다.

## Cargo.lock

`[patch]`로 바꾼 eframe은 락에서 레지스트리 `source`와 `checksum` 두 줄이
빠진다. 경로 문자열은 락에 안 들어간다. `cargo update -p eframe`는 그 밖에
`windows-sys`를 가리키는 다른 패키지 줄도 바꿨다(arboard, errno, rustix,
tempfile, uds_windows, winapi-util). 그 줄은 되돌렸다. 남은 diff는 아래뿐이다.

```diff
 [[package]]
 name = "eframe"
 version = "0.29.1"
-source = "registry+https://github.com/rust-lang/crates.io-index"
-checksum = "8ac2645a9bf4826eb4e91488b1f17b8eaddeef09396706b2f14066461338e24f"
 dependencies = [
```

`cargo check --locked`는 이 상태로 통과한다.

## 원본과의 diff

```diff
--- a/src/native/glow_integration.rs
+++ b/src/native/glow_integration.rs
@@ -99,6 +99,12 @@
     window_from_viewport: ViewportIdMap<WindowId>,
 
     focused_viewport: Option<ViewportId>,
+
+    /// Event-loop proxy for a child window's AccessKit adapter.
+    /// Set once the root context exists. The root window still uses the
+    /// proxy directly in `init_run_state`.
+    #[cfg(feature = "accesskit")]
+    accesskit_proxy: Option<EventLoopProxy<UserEvent>>,
 }
 
 struct Viewport {
@@ -266,6 +272,9 @@
         #[cfg(feature = "accesskit")]
         {
             let event_loop_proxy = self.repaint_proxy.lock().clone();
+            // Child windows are created later, inside `initialize_window`,
+            // which has no other way to see this proxy.
+            glutin.accesskit_proxy = Some(event_loop_proxy.clone());
             let viewport = glutin.viewports.get_mut(&ViewportId::ROOT).unwrap(); // we always have a root
             if let Viewport {
                 window: Some(window),
@@ -1056,6 +1065,8 @@
             max_texture_side: None,
             window_from_viewport,
             focused_viewport: Some(ViewportId::ROOT),
+            #[cfg(feature = "accesskit")]
+            accesskit_proxy: None,
         };
 
         slf.initialize_window(ViewportId::ROOT, event_loop)?;
@@ -1092,15 +1103,34 @@
             .get_mut(&viewport_id)
             .expect("viewport doesn't exist");
 
+        // `Some(show)` only when this call creates a child window and the
+        // AccessKit proxy is ready. The window is created hidden, the
+        // adapter is attached once, then the window is shown if `show`.
+        // Later calls (the window already exists) leave visibility alone.
+        #[cfg(feature = "accesskit")]
+        let mut show_after_accesskit = None;
         let window = if let Some(window) = &mut viewport.window {
             window
         } else {
             log::debug!("Creating a window for viewport {viewport_id:?}");
-            let window_attributes = egui_winit::create_winit_window_attributes(
+            let mut window_attributes = egui_winit::create_winit_window_attributes(
                 &self.egui_ctx,
                 event_loop,
                 viewport.builder.clone(),
             );
+            #[cfg(feature = "accesskit")]
+            {
+                show_after_accesskit = child_viewport_show_after_accesskit(
+                    viewport_id,
+                    viewport.builder.visible.unwrap_or(true),
+                    self.accesskit_proxy.is_some(),
+                );
+                if show_after_accesskit.is_some() {
+                    // accesskit_winit: the adapter must be created before the
+                    // first show. Child builders default to visible.
+                    window_attributes = window_attributes.with_visible(false);
+                }
+            }
             if window_attributes.transparent()
                 && self.gl_config.supports_transparency() == Some(false)
             {
@@ -1130,6 +1160,23 @@
             )
         });
 
+        #[cfg(feature = "accesskit")]
+        if let Some(show) = show_after_accesskit {
+            let proxy = self
+                .accesskit_proxy
+                .clone()
+                .expect("child AccessKit proxy was checked before the window was created");
+            if let Some(egui_winit) = viewport.egui_winit.as_mut() {
+                egui_winit.init_accesskit(window, proxy);
+                log::debug!(
+                    "AccessKit adapter attached for child viewport {viewport_id:?} before show"
+                );
+            }
+            if show {
+                window.set_visible(true);
+            }
+        }
+
         if viewport.gl_surface.is_none() {
             log::debug!("Creating a gl_surface for viewport {viewport_id:?}");
 
@@ -1552,3 +1599,54 @@
     #[allow(clippy::exit)]
     std::process::exit(0);
 }
+
+/// Whether a viewport that this call is about to create should get an
+/// AccessKit adapter before it is shown.
+///
+/// `None`: the root (its adapter is attached in `init_run_state`, while the
+/// window is still hidden), or the event-loop proxy is not ready yet.
+/// `Some(visible)`: create the window hidden, call `init_accesskit` once,
+/// then `set_visible(true)` only when the builder asked for a visible window.
+#[cfg(feature = "accesskit")]
+fn child_viewport_show_after_accesskit(
+    viewport_id: ViewportId,
+    intended_visible: bool,
+    proxy_ready: bool,
+) -> Option<bool> {
+    if viewport_id == ViewportId::ROOT || !proxy_ready {
+        None
+    } else {
+        Some(intended_visible)
+    }
+}
+
+#[cfg(all(test, feature = "accesskit"))]
+mod child_accesskit_tests {
+    use super::child_viewport_show_after_accesskit;
+    use egui::ViewportId;
+
+    #[test]
+    fn a_child_window_is_hidden_until_accesskit_and_the_root_is_left_alone() {
+        let child = ViewportId::from_hash_of("child");
+        assert_eq!(
+            child_viewport_show_after_accesskit(child, true, true),
+            Some(true),
+            "a visible child is shown only after init_accesskit"
+        );
+        assert_eq!(
+            child_viewport_show_after_accesskit(child, false, true),
+            Some(false),
+            "a child the builder hid stays hidden after the adapter is attached"
+        );
+        assert_eq!(
+            child_viewport_show_after_accesskit(child, true, false),
+            None,
+            "without the event-loop proxy there is nothing to attach"
+        );
+        assert_eq!(
+            child_viewport_show_after_accesskit(ViewportId::ROOT, true, true),
+            None,
+            "the root keeps the original hidden-then-init path"
+        );
+    }
+}
```
