use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::*;
use replay_daemon::steam_probe::SteamUpdateStatus;

use crate::theme::{palette, ui_icon, ui_spinner};
use crate::views::MainAppView;

pub fn render_header_bar(
    view: &mut MainAppView,
    cx: &mut Context<MainAppView>,
) -> impl IntoElement {
    let p = palette();
    let store = view.store.read(cx);
    let snap = &store.snapshot;

    let account_label = store.active_account_label();
    let account_menu_open = store.account_menu_open;
    let scanning = store.scan_in_progress;

    let replay_disabled = snap.game_settings.is_replay_explicitly_disabled();
    let onedrive_warn = snap.onedrive_warning;
    let spool_count = snap.spool_pending_count;
    let vault_accessible = snap.vault_accessible;
    let steam_update = snap.steam_update_status.clone();
    let needs_video = snap.needs_video_capture_count;

    let mut root = div()
        .id("header-bar")
        .test_support()
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .bg(p.bg_panel)
        .border_b_1()
        .border_color(p.border_subtle);

    // Compact 40px single-row functional toolbar (NO duplicate app title/logo — title lives solely in TitleBar)
    let top_row = div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(40.0))
        .px_3()
        .gap_3()
        .child(
            // Left: Sunken sharp-edged search box (Ctrl+K)
            div()
                .flex()
                .items_center()
                .w(px(360.0))
                .h(px(28.0))
                .px_2p5()
                .gap_2()
                .bg(p.bg_deep)
                .border_1()
                .border_color(p.border_strong)
                .child(ui_icon(IconName::Search, 13.0, p.text_muted))
                .child(
                    div().flex_1().child(
                        Input::new(&view.search_input)
                            .appearance(false)
                            .cleanable(true),
                    ),
                ),
        )
        .child(
            // Right: [스캔] + [계정] + [설정]
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .id("btn-scan-now")
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .h(px(28.0))
                        .px_3()
                        .bg(if scanning {
                            p.bg_selected
                        } else {
                            p.bg_elevated
                        })
                        .border_1()
                        .border_color(if scanning {
                            p.accent_blue
                        } else {
                            p.border_strong
                        })
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if scanning {
                            p.accent_blue_text
                        } else {
                            p.text_primary
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(p.bg_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.trigger_scan_now();
                                cx.notify();
                            });
                        }))
                        .child(if scanning {
                            ui_spinner(13.0, p.accent_blue_text).into_any_element()
                        } else {
                            ui_icon(IconName::RefreshCw, 13.0, p.text_secondary).into_any_element()
                        })
                        .child(if scanning { "스캔 중..." } else { "스캔" }),
                )
                .child(
                    div()
                        .id("btn-account-dropdown")
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(28.0))
                        .px_3()
                        .bg(p.bg_elevated)
                        .border_1()
                        .border_color(if account_menu_open {
                            p.accent_blue
                        } else {
                            p.border_strong
                        })
                        .text_xs()
                        .text_color(p.text_primary)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.bg_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.account_menu_open = !s.account_menu_open;
                                cx.notify();
                            });
                        }))
                        .child(ui_icon(IconName::User, 13.0, p.text_secondary))
                        .child(account_label)
                        .child(ui_icon(
                            if account_menu_open {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            },
                            13.0,
                            if account_menu_open {
                                p.accent_blue_text
                            } else {
                                p.text_muted
                            },
                        )),
                )
                .child(
                    div()
                        .id("btn-open-settings")
                        .test_support()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(28.0))
                        .bg(p.bg_elevated)
                        .border_1()
                        .border_color(p.border_strong)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.bg_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.account_menu_open = false;
                                s.settings_modal_open = !s.settings_modal_open;
                                cx.notify();
                            });
                        }))
                        .child(ui_icon(IconName::Settings, 14.0, p.text_secondary)),
                ),
        );

    root = root.child(top_row);

    // Concise 1-line warning strips (only when triggered)
    if replay_disabled {
        root = root.child(
            div()
                .id("warning-replay-disabled")
                .test_support()
                .px_3()
                .py_1()
                .bg(rgb(0x361618))
                .border_t_1()
                .border_color(p.status_red)
                .text_xs()
                .text_color(rgb(0xFCA5A5))
                .child("경고: 인게임 다시 보기 녹화(bUseClientReplay) 꺼짐"),
        );
    }

    if let SteamUpdateStatus::NewClientUpdateDetected {
        previous_build_id,
        new_build_id,
    } = steam_update
    {
        let prev = previous_build_id.unwrap_or_else(|| "-".into());
        root = root.child(
            div()
                .id("warning-steam-update")
                .test_support()
                .px_3()
                .py_1()
                .bg(p.accent_amber_soft)
                .border_t_1()
                .border_color(p.accent_amber_border)
                .text_xs()
                .text_color(p.text_primary)
                .child(format!(
                    "PUBG 업데이트 감지 ({prev} → {new_build_id}) · 녹화 대기 {needs_video}건"
                )),
        );
    }

    if spool_count > 0 || !vault_accessible {
        root = root.child(
            div()
                .id("warning-spool")
                .test_support()
                .px_3()
                .py_1()
                .bg(p.accent_amber_soft)
                .border_t_1()
                .border_color(p.accent_amber_border)
                .text_xs()
                .text_color(p.text_primary)
                .child(format!("비상 스풀 임시 보관 중 ({spool_count}경기)")),
        );
    }

    if onedrive_warn {
        root = root.child(
            div()
                .id("warning-onedrive")
                .test_support()
                .px_3()
                .py_1()
                .bg(p.accent_amber_soft)
                .border_t_1()
                .border_color(p.accent_amber_border)
                .text_xs()
                .text_color(rgb(0xFDE68A))
                .child("주의: OneDrive 경로 감지됨 · 로컬/외장 드라이브 권장"),
        );
    }

    root
}
