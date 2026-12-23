use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use replay_daemon::GovernorMode;

use crate::theme::{palette, ui_icon, ui_spinner};
use crate::views::MainAppView;

pub fn render_swap_drawer(
    view: &mut MainAppView,
    cx: &mut Context<MainAppView>,
) -> Option<impl IntoElement> {
    let p = palette();
    let store = view.store.read(cx);
    if !store.swap_drawer_open {
        return None;
    }

    let plan = store.swap_preview.clone();
    let plan_err = store.swap_preview_error.clone();
    let allow_20 = store.swap_allow_full_20;
    let in_match = store.snapshot.governor.mode == GovernorMode::InMatchQuiet;
    let req_count = store.swap_requested_ids.len();

    let mut drawer_body = div()
        .id("swap-drawer")
        .test_support()
        .occlude()
        .flex()
        .flex_col()
        .w(px(480.0))
        .max_h(px(600.0))
        .bg(p.bg_panel)
        .border_1()
        .border_color(p.border_strong)
        .p_4()
        .gap_3()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child(ui_icon(IconName::Gamepad2, 15.0, p.accent_blue_text))
                        .child(format!("인게임 슬롯 교체 ({req_count}경기)")),
                )
                .child(
                    div()
                        .id("btn-close-swap-drawer")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(24.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(p.bg_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.swap_drawer_open = false;
                                cx.notify();
                            });
                        }))
                        .child(ui_icon(IconName::X, 14.0, p.text_muted)),
                ),
        )
        .child(
            div()
                .id("btn-toggle-20-cap")
                .test_support()
                .flex()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .bg(p.bg_elevated)
                .border_1()
                .border_color(if allow_20 {
                    p.accent_amber_border
                } else {
                    p.border_subtle
                })
                .cursor_pointer()
                .hover(|s| s.bg(p.bg_hover))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.toggle_swap_full_20();
                        cx.notify();
                    });
                }))
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_primary)
                        .child(if allow_20 {
                            "상한: 20칸 가득 채움"
                        } else {
                            "상한: 19칸 유지 (녹화 1칸 확보)"
                        }),
                )
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .bg(if allow_20 {
                            p.accent_amber_soft
                        } else {
                            p.accent_blue_soft
                        })
                        .text_xs()
                        .text_color(if allow_20 {
                            p.accent_amber
                        } else {
                            p.accent_blue_text
                        })
                        .child("전환"),
                ),
        );

    if let Some(err) = plan_err {
        drawer_body = drawer_body.child(
            div()
                .p_3()
                .bg(rgb(0x361618))
                .border_1()
                .border_color(p.status_red)
                .text_xs()
                .text_color(rgb(0xFCA5A5))
                .child(format!("스왑 불가: {err}")),
        );
    } else if let Some(plan) = plan {
        drawer_body = drawer_body
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(stat_tile(
                        "선행 백업",
                        plan.to_backup_first.len(),
                        p.accent_blue_text,
                    ))
                    .child(stat_tile(
                        "적재",
                        plan.to_restore_into_demos.len(),
                        p.status_green,
                    ))
                    .child(stat_tile(
                        "비우기",
                        plan.to_evict_from_demos.len(),
                        p.accent_amber,
                    ))
                    .child(stat_tile("여유", plan.free_recording_slots, p.text_primary)),
            )
            .child(list_section(
                "적재 대상",
                &plan.to_restore_into_demos,
                p.status_green,
            ))
            .child(list_section(
                "슬롯 비우기 (보관소 유지)",
                &plan.to_evict_from_demos,
                p.accent_amber,
            ));
    }

    let store_ref = view.store.read(cx);
    let can_execute = store_ref.swap_preview.is_some() && !store_ref.swap_in_progress;
    let swap_busy = store_ref.swap_in_progress;
    drawer_body = drawer_body.child(
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(p.border_subtle)
            .child(
                div()
                    .id("btn-cancel-swap")
                    .px_3()
                    .py_1p5()
                    .bg(p.bg_elevated)
                    .border_1()
                    .border_color(p.border_strong)
                    .text_xs()
                    .text_color(p.text_primary)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.bg_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.swap_drawer_open = false;
                            cx.notify();
                        });
                    }))
                    .child("취소"),
            )
            .child(
                div()
                    .id("btn-confirm-swap")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_4()
                    .py_1p5()
                    .bg(if can_execute || swap_busy {
                        p.accent_blue
                    } else {
                        p.bg_elevated
                    })
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if can_execute || swap_busy {
                        Hsla::from(rgb(0xFFFFFF))
                    } else {
                        p.text_muted
                    })
                    .when(can_execute, |el| {
                        el.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.confirm_swap_execution();
                                cx.notify();
                            });
                        }))
                    })
                    .when(swap_busy, |el| {
                        el.child(ui_spinner(13.0, rgb(0xFFFFFF).into()))
                    })
                    .child(if swap_busy {
                        "교체 중..."
                    } else if in_match {
                        "종료 후 예약"
                    } else {
                        "교체 실행"
                    }),
            ),
    );

    Some(
        div()
            .id("swap-drawer-backdrop")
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
            .child(drawer_body),
    )
}

fn stat_tile(label: &'static str, count: usize, color: Hsla) -> impl IntoElement {
    let p = palette();
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .p_2()
        .bg(p.bg_deep)
        .border_1()
        .border_color(p.border_subtle)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::BOLD)
                .text_color(color)
                .child(format!("{count}")),
        )
        .child(div().text_xs().text_color(p.text_muted).child(label))
}

fn list_section(title: &'static str, items: &[String], accent: Hsla) -> impl IntoElement {
    let p = palette();
    let mut box_el = div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2p5()
        .bg(p.bg_deep)
        .border_1()
        .border_color(p.border_subtle)
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(accent)
                .child(title),
        );

    if items.is_empty() {
        box_el = box_el.child(div().text_xs().text_color(p.text_muted).child("없음"));
    } else {
        for name in items.iter().take(5) {
            box_el = box_el.child(
                div()
                    .text_xs()
                    .text_color(p.text_secondary)
                    .overflow_hidden()
                    .child(name.clone()),
            );
        }
        if items.len() > 5 {
            box_el = box_el.child(
                div()
                    .text_xs()
                    .text_color(p.text_muted)
                    .child(format!("외 {}건", items.len() - 5)),
            );
        }
    }
    box_el
}
