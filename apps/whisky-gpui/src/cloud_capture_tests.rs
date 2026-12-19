//! Uses the real GPUI app and real offscreen renderer. All account / download
//! data is in-memory. No helper process, live accounts, archive, or network.
use crate::{
    i18n::{self, LanguageMode},
    model::demo_data,
    state::{PreviewPage, SidebarMode, WhiskyApp},
    theme::{self, AppearanceMode},
};
use gpui_kit::{
    AnyWindowHandle, AppContext, HeadlessAppContext, WindowAppearance, assets::AllAssets, point,
    px, size, test::TestWindowExt,
};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::PathBuf, sync::Arc, time::Duration};

#[derive(Clone, Copy)]
enum Scene {
    Accounts(bool),
    Detail(u8),
    Sidebar(SidebarMode, bool, bool),
    UnverifiedDownloads,
}

fn settle(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, frames: usize) {
    for _ in 0..frames {
        cx.run_until_parked();
        cx.advance_clock(Duration::from_millis(50));
        cx.update_window(handle, |_, window, app| window.render_frame(app))
            .expect("settle native frame");
    }
}

#[test]
#[ignore = "needs GPUI's native offscreen renderer; set WHISKY_CAPTURE_OUTPUT"]
fn cloud_panels_render_in_native_gpui() {
    let output = PathBuf::from(
        std::env::var_os("WHISKY_CAPTURE_OUTPUT").expect("set WHISKY_CAPTURE_OUTPUT"),
    );
    assert!(
        output.is_absolute(),
        "use an isolated absolute output directory"
    );
    std::fs::create_dir_all(&output).unwrap();

    let text_system = gpui_kit::platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(
        text_system,
        Arc::new(AllAssets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|app| {
        gpui_kit::init(app);
        i18n::init(LanguageMode::ZhHans);
        crate::bind_shortcuts(app);
        app.set_window_appearance(Some(WindowAppearance::Dark));
        theme::sync_theme(AppearanceMode::Dark, None, app);
    });
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let (_bridge_sender, bridge_events) = smol::channel::unbounded();
    let handle = cx
        .open_window(size(px(1440.), px(1000.)), |window, app| {
            app.new(|cx| WhiskyApp::new_with_bridge(window, cx, bridge, bridge_events, true))
        })
        .expect("open native GPUI test window");
    let window_handle: AnyWindowHandle = handle.into();

    let scenes = [
        ("cloud-settings-disconnected", Scene::Accounts(false)),
        ("cloud-settings-mixed", Scene::Accounts(true)),
        ("cloud-detail-bind-source", Scene::Detail(0)),
        ("cloud-detail-download-install", Scene::Detail(1)),
        ("cloud-detail-downloading", Scene::Detail(2)),
        (
            "cloud-sidebar-expanded",
            Scene::Sidebar(SidebarMode::Expanded, true, false),
        ),
        (
            "cloud-sidebar-rail",
            Scene::Sidebar(SidebarMode::Icons, false, true),
        ),
        (
            "cloud-sidebar-parallel-expanded",
            Scene::Sidebar(SidebarMode::Expanded, true, true),
        ),
        (
            "cloud-sidebar-rail-expanded",
            Scene::Sidebar(SidebarMode::Icons, true, true),
        ),
        ("cloud-sidebar-unverified", Scene::UnverifiedDownloads),
        (
            "cloud-sidebar-hidden",
            Scene::Sidebar(SidebarMode::Hidden, false, true),
        ),
    ];

    let mut fingerprints = HashSet::new();
    for (name, scene) in scenes {
        handle
            .update(&mut cx, |app, window, cx| {
                app.settings = false;
                app.motion = false;
                app.appearance = AppearanceMode::Dark;
                theme::sync_theme(app.appearance, Some(window), cx);
                app.preview.page = PreviewPage::Library;
                app.preview.sheet = None;
                app.onboarding = None;
                app.clear_capture_cloud_detail();
                app.clear_capture_cloud_transfer_fixture();
                app.cloud_archive_view = None;
                app.collapse_archive_download_details();
                app.sidebar = SidebarMode::Expanded;
                match scene {
                    Scene::Accounts(connected) => app.capture_cloud_accounts_fixture(connected),
                    Scene::Detail(stage) => app.capture_cloud_detail(stage, cx),
                    Scene::UnverifiedDownloads => {
                        app.capture_cloud_unverified_transfers_fixture(
                            demo_data()[0].title.clone(),
                        );
                        app.toggle_archive_download_details(cx);
                        assert!(app.archive_download_widget(212., 320., 1000., cx).is_some());
                    }
                    Scene::Sidebar(mode, expanded, multiple) => {
                        app.capture_cloud_transfer_fixture(demo_data()[0].title.clone(), multiple);
                        if mode != SidebarMode::Expanded {
                            app.set_sidebar(mode, cx);
                        }
                        if expanded {
                            app.toggle_archive_download_details(cx);
                        }
                        assert_eq!(
                            app.archive_download_widget(212., 320., 1000., cx).is_some(),
                            expanded,
                        );
                    }
                }
                cx.notify();
            })
            .expect("configure in-memory capture scene");
        // Give GPUI's actual layout, focus, and asynchronous artwork decoder a
        // few frames to settle rather than painting a manually reconstructed UI.
        settle(&mut cx, window_handle, 8);
        if let Scene::Accounts(connected) = scene {
            // Linux Settings presents a single scrollable form. Its Cloud
            // cards follow the desktop and runtime preferences, so open the
            // actual Cloud region rather than capturing the untouched top.
            handle
                .update(&mut cx, |app, _, cx| {
                    let scroll = app.preview.form_scroll_handle("app-settings-scroll");
                    let bottom = scroll.max_offset().y;
                    assert!(bottom > px(0.), "inline settings should overflow");
                    scroll.set_offset(point(px(0.), -bottom));
                    cx.notify();
                })
                .expect("scroll to the native cloud settings");
            settle(&mut cx, window_handle, 4);
            cx.update_window(window_handle, |_, window, _| {
                assert!(
                    window.find("reload-cloud-accounts").visible(),
                    "the Cloud options must be in the native viewport"
                );
                let last = if connected {
                    "disconnect-cloud"
                } else {
                    "connect-cloud"
                };
                assert!(
                    window.find((last, 3usize)).visible(),
                    "the final fictional account row must be in the native viewport"
                );
            })
            .expect("inspect visible native settings controls");
        }
        let image = cx
            .capture_screenshot(window_handle)
            .expect("GPUI must render real pixels, not a fallback image");
        // The fixture opens a logical-size window. GPUI's test display may
        // render its physical backing buffer at 1× or at 2×.
        assert!(
            matches!(image.dimensions(), (1440, 1000) | (2880, 2000)),
            "unexpected physical frame for {name}: {:?}",
            image.dimensions()
        );
        let colors = image
            .pixels()
            .step_by(241)
            .map(|pixel| pixel.0)
            .collect::<HashSet<_>>();
        assert!(
            colors.len() > 32,
            "empty or unexpectedly flat scene: {name}"
        );
        assert!(
            fingerprints.insert(Sha256::digest(image.as_raw())),
            "duplicate scene: {name}"
        );
        image
            .save(output.join(format!("{name}.png")))
            .expect("write native screenshot");
    }
}
