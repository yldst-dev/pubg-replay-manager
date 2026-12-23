use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use replay_daemon::{DaemonCommand, GovernorMode};

use crate::app_store::SidebarFilter;
use crate::theme::{palette, ui_spinner};
use crate::views::MainAppView;

pub fn render_status_bar(
    view: &mut MainAppView,
    cx: &mut Context<MainAppView>,
) -> impl IntoElement {
    let p = palette();
    let store = view.store.read(cx);
    let snap = &store.snapshot;

    let (dot_color, status_text) = if !snap.vault_accessible {
        (p.accent_amber, "비상 스풀")
    } else if snap.game_settings.is_replay_explicitly_disabled() {
        (p.status_red, "녹화 꺼짐")
    } else if snap.governor.mode == GovernorMode::InMatchQuiet {
        (p.accent_blue, "매치 중")
    } else if snap.governor.tsl_game_running {
        (p.status_green, "로비 대기")
    } else {
        (p.status_green, "감시 중")
    };

    let version_text = snap
        .current_patch_era
        .as_ref()
        .and_then(|e| {
            e.game_version
                .as_ref()
                .map(|gv| format!("v{gv}"))
                .or_else(|| Some(format!("Net {}", e.network_version)))
        })
        .unwrap_or_else(|| "-".to_string());

    let pending_swaps = snap.pending_swaps_count;
    let has_undo = snap.has_undo_snapshot;
    let busy_label = store.busy_status_label();

    div()
        .id("bottom-status-bar")
        .test_support()
        .flex()
        .items_center()
        .justify_between()
        .h(px(26.0))
        .w_full()
        .px_3()
        .bg(p.bg_status_bar)
        .border_t_1()
        .border_color(p.border_subtle)
        .text_xs()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().size(px(7.0)).bg(dot_color))
                .child(
                    div()
                        .id("client-status-badge")
                        .test_support()
                        .text_color(p.text_secondary)
                        .child(format!("{status_text} · {version_text}")),
                )
                .when(pending_swaps > 0, |el| {
                    el.child(
                        div()
                            .text_color(p.accent_blue_text)
                            .child(format!("· 예약 {pending_swaps}건")),
                    )
                })
                .when_some(busy_label, |el, label| {
                    el.child(
                        div()
                            .id("status-busy-indicator")
                            .test_support()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .pl_2()
                            .text_color(p.accent_blue_text)
                            .child(ui_spinner(12.0, p.accent_blue_text))
                            .child(label),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("btn-status-recovery")
                        .test_support()
                        .cursor_pointer()
                        .text_color(p.text_secondary)
                        .hover(|s| s.text_color(p.text_primary))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.set_sidebar_filter(SidebarFilter::DeletedRecovery);
                                cx.notify();
                            });
                        }))
                        .child("삭제 복구"),
                )
                .child(div().h(px(10.0)).w(px(1.0)).bg(p.border_strong))
                .child(
                    div()
                        .id("btn-undo-swap")
                        .test_support()
                        .text_color(if has_undo {
                            p.text_secondary
                        } else {
                            p.text_muted
                        })
                        .when(has_undo, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.text_color(p.text_primary))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.send_cmd(DaemonCommand::UndoLastSwap);
                                        cx.notify();
                                    });
                                }))
                        })
                        .child("직전 원복"),
                ),
        )
}
