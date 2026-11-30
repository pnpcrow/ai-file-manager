//! Locks the vendored eframe glow patch: a child viewport is created hidden,
//! `init_accesskit` runs once, then the window is shown only when the builder
//! asked for a visible window.
//!
//! The adapter itself sits in a private field of `egui_winit::State`. Building
//! it needs a real winit window, and on Windows the subclass has to be in
//! place before the first show. `cargo test` does not open that window, so
//! this test locks the call order in the patched source. The decision table
//! runs against the function the patch exports. The vendor crate is not a
//! workspace member, so a `#[cfg(test)]` module there is never compiled.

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
    let after_init = &body[init..];
    let guard = after_init
        .find("if show {")
        .expect("set_visible stays inside if show");
    assert!(
        after_init[guard..].contains("set_visible"),
        "the child is shown after the adapter exists"
    );
    assert!(
        !after_init[..guard].contains("set_visible"),
        "set_visible must not run unless the builder asked for a visible window"
    );
    assert!(
        hidden < init,
        "order is hidden, then init_accesskit, then if show {{ set_visible }}"
    );
    assert!(
        body.contains("child_viewport_show_after_accesskit"),
        "visibility after the adapter comes from the child-only decision"
    );

    let decision_src = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/vendor/eframe-0.29.1-patched/src/native/child_accesskit.rs"
    ));
    let decision = decision_src
        .find("fn child_viewport_show_after_accesskit")
        .expect("decision function");
    let decision = &decision_src[decision..];
    assert!(
        decision_src.contains("pub(crate) fn child_viewport_show_after_accesskit"),
        "the decision stays crate-visible"
    );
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

/// The four cases the vendor test used to lock, called on the real function.
/// Dropping `if show` in `initialize_window` fails the source test above.
#[test]
fn child_accesskit_follows_the_builder_and_leaves_the_root_alone() {
    let child = egui::ViewportId::from_hash_of("child");
    let decide = crate::eframe_child_decision::child_viewport_show_after_accesskit;
    assert_eq!(decide(child, true, true), Some(true));
    assert_eq!(decide(child, false, true), Some(false));
    assert_eq!(decide(child, true, false), None);
    assert_eq!(decide(egui::ViewportId::ROOT, true, true), None);
}
