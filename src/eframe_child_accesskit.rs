//! Locks the vendored eframe glow patch: a child viewport is created hidden,
//! `init_accesskit` runs once, then the window is shown.
//!
//! The adapter itself sits in a private field of `egui_winit::State`. Building
//! it needs a real winit window, and on Windows the subclass has to be in
//! place before the first show. `cargo test` does not open that window, so
//! this test locks the call order in the patched source. The decision table
//! (root left alone, hidden child stays hidden) is `child_viewport_show_after_accesskit`
//! in the same file.

#[test]
fn glow_child_windows_init_accesskit_while_hidden() {
    let src = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/vendor/eframe-0.29.1-patched/src/native/glow_integration.rs"
    ));
    let start = src
        .find("pub(crate) fn initialize_window")
        .expect("initialize_window");
    let end = start
        + src[start..]
            .find("\n    fn on_suspend")
            .expect("initialize_window ends at on_suspend");
    let body = &src[start..end];

    let hidden = body
        .find("with_visible(false)")
        .expect("child window is created hidden");
    let init = body
        .find("init_accesskit")
        .expect("init_accesskit is called for the new child window");
    let show = body
        .find("set_visible")
        .expect("the child is shown after the adapter exists");
    assert!(
        hidden < init && init < show,
        "order is hidden, then init_accesskit, then set_visible"
    );
    assert!(
        body.contains("child_viewport_show_after_accesskit"),
        "visibility after the adapter comes from the child-only decision"
    );

    let decision = src
        .find("fn child_viewport_show_after_accesskit")
        .expect("decision function");
    let decision = &src[decision..];
    assert!(
        decision.contains("viewport_id == ViewportId::ROOT || !proxy_ready"),
        "root windows and a missing proxy do not take the child path"
    );
    assert!(
        decision.contains("Some(intended_visible)"),
        "a child keeps the visibility the builder asked for, after the adapter"
    );

    let root = src
        .find("glutin.accesskit_proxy = Some(event_loop_proxy.clone())")
        .expect("the proxy is stored before child windows exist");
    assert!(
        src[root..].contains("egui_winit.init_accesskit(window, event_loop_proxy)"),
        "the root still gets its adapter while it is hidden"
    );
}
