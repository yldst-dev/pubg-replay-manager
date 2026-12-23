use gpui_kit::assets::IconName;
use gpui_kit::*;
use replay_daemon::DaemonCommand;
use replay_vault::{AppMode, InGameKeepPolicy};

use crate::theme::{format_bytes_human, palette, ui_icon};
use crate::views::MainAppView;

pub fn render_settings_modal(
    view: &mut MainAppView,
    cx: &mut Context<MainAppView>,
) -> Option<impl IntoElement> {
    let p = palette();
    let store = view.store.read(cx);
    if !store.settings_modal_open {
        return None;
    }

    let cfg = store.snapshot.config.clone();
    let mode = store.snapshot.app_mode;
    let total_vault_bytes: u64 = store.snapshot.replays.iter().map(|r| r.total_bytes).sum();

    let cfg_auto_compress = cfg.clone();
    let cfg_auto_evict = cfg.clone();
    let cfg_keep_policy = cfg.clone();
    let cfg_autostart = cfg.clone();

    let modal = div()
        .id("settings-modal")
        .test_support()
        .occlude()
        .flex()
        .flex_col()
        .w(px(500.0))
        .bg(p.bg_panel)
        .border_1()
        .border_color(p.border_strong)
        .p_4()
        .gap_2p5()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pb_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child(ui_icon(IconName::Settings, 15.0, p.accent_blue_text))
                        .child("설정"),
                )
                .child(
                    div()
                        .id("btn-close-settings")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(24.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(p.bg_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.settings_modal_open = false;
                                cx.notify();
                            });
                        }))
                        .child(ui_icon(IconName::X, 14.0, p.text_muted)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2p5()
                .bg(p.bg_deep)
                .border_1()
                .border_color(p.border_subtle)
                .text_xs()
                .child(div().text_color(p.text_secondary).child(format!(
                    "보관소 ({}): {}",
                    if mode == AppMode::Portable {
                        "USB"
                    } else {
                        "로컬"
                    },
                    cfg.vault_root.display()
                )))
                .child(
                    div()
                        .text_color(p.accent_blue_text)
                        .child(format!("사용량: {}", format_bytes_human(total_vault_bytes))),
                ),
        )
        .child(toggle_row(
            "opt-auto-compress",
            "이전 패치 자동 압축 (zstd)",
            cfg.auto_compress_old_patches,
            cx.listener(move |this, _, _, cx| {
                let mut next = cfg_auto_compress.clone();
                next.auto_compress_old_patches = !next.auto_compress_old_patches;
                this.store.update(cx, |s, cx| {
                    s.send_cmd(DaemonCommand::UpdateConfig(next));
                    cx.notify();
                });
            }),
        ))
        .child(toggle_row(
            "opt-auto-evict-short",
            "60초 미만 경기 자동 슬롯 비우기",
            cfg.auto_evict_short_sessions,
            cx.listener(move |this, _, _, cx| {
                let mut next = cfg_auto_evict.clone();
                next.auto_evict_short_sessions = !next.auto_evict_short_sessions;
                this.store.update(cx, |s, cx| {
                    s.send_cmd(DaemonCommand::UpdateConfig(next));
                    cx.notify();
                });
            }),
        ))
        .child(toggle_row(
            "opt-keep-policy",
            "복원 시 인게임 잠금 자동 해제",
            cfg.in_game_keep_policy == InGameKeepPolicy::ClearOnRestore,
            cx.listener(move |this, _, _, cx| {
                let mut next = cfg_keep_policy.clone();
                next.in_game_keep_policy = match next.in_game_keep_policy {
                    InGameKeepPolicy::ClearOnRestore => InGameKeepPolicy::PreserveOriginal,
                    InGameKeepPolicy::PreserveOriginal => InGameKeepPolicy::ClearOnRestore,
                };
                this.store.update(cx, |s, cx| {
                    s.send_cmd(DaemonCommand::UpdateConfig(next));
                    cx.notify();
                });
            }),
        ))
        .child(toggle_row(
            "opt-autostart",
            "Windows 시작 시 트레이 자동 실행",
            cfg.auto_start_on_login,
            cx.listener(move |this, _, _, cx| {
                let mut next = cfg_autostart.clone();
                next.auto_start_on_login = !next.auto_start_on_login;
                this.store.update(cx, |s, cx| {
                    s.send_cmd(DaemonCommand::UpdateConfig(next));
                    cx.notify();
                });
            }),
        ))
        .child(
            div()
                .flex()
                .gap_1p5()
                .pt_2()
                .border_t_1()
                .border_color(p.border_subtle)
                .child(maint_btn(
                    "패치 압축",
                    cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.send_cmd(DaemonCommand::CompressOldPatches);
                            cx.notify();
                        });
                    }),
                ))
                .child(maint_btn(
                    "쿼터 정리",
                    cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.send_cmd(DaemonCommand::RunQuotaGc);
                            cx.notify();
                        });
                    }),
                ))
                .child(maint_btn(
                    "DB 재구축",
                    cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.send_cmd(DaemonCommand::RebuildDbFromDisk);
                            cx.notify();
                        });
                    }),
                )),
        );

    Some(
        div()
            .id("settings-modal-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0.0, 0.0, 0.0, 0.68))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(modal),
    )
}

fn toggle_row(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = palette();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .px_3()
        .py_2()
        .bg(p.bg_elevated)
        .border_1()
        .border_color(p.border_subtle)
        .cursor_pointer()
        .hover(|s| s.bg(p.bg_hover))
        .on_click(on_click)
        .child(div().text_xs().text_color(p.text_primary).child(label))
        .child(
            div()
                .px_2p5()
                .py_0p5()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .bg(if enabled { p.accent_blue } else { p.bg_deep })
                .border_1()
                .border_color(if enabled {
                    p.accent_blue
                } else {
                    p.border_strong
                })
                .text_color(if enabled {
                    Hsla::from(rgb(0xFFFFFF))
                } else {
                    p.text_muted
                })
                .child(if enabled { "ON" } else { "OFF" }),
        )
}

fn maint_btn(
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = palette();
    div()
        .id(SharedString::from(format!("maint-{label}")))
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .h(px(28.0))
        .bg(p.bg_elevated)
        .border_1()
        .border_color(p.border_strong)
        .text_xs()
        .text_color(p.text_primary)
        .cursor_pointer()
        .hover(|s| s.bg(p.bg_hover))
        .on_click(on_click)
        .child(label)
}
