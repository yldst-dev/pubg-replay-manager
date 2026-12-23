use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::v_virtual_list;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use replay_core::{
    PatchCompatibility, map_display_name, mode_display_name, model::format_duration_mm_ss,
};
use replay_daemon::DaemonCommand;

use crate::app_store::{CenterQuickTab, SidebarFilter};
use crate::theme::{palette, ui_icon, ui_spinner};
use crate::views::MainAppView;

pub fn render_match_table(
    view: &mut MainAppView,
    cx: &mut Context<MainAppView>,
) -> impl IntoElement {
    let p = palette();
    let store = view.store.read(cx);
    let rows_count = store.filtered_replays().len();
    let quick_tab = store.center_quick_tab;
    let filter_bar_open = store.filter_bar_open;
    let selected_ids: Vec<String> = store.selected_match_ids.iter().cloned().collect();
    let selected_count = selected_ids.len();
    let focused_id = store.focused_match_id.clone();
    let recovery_count = store
        .recovery_report
        .as_ref()
        .map(|r| r.candidates.len())
        .unwrap_or(0);
    let zero_kill_count = store.deletable_zero_kill_replays().len();
    let zero_kill_deleting = store.zero_kill_deleting;
    let batch_deleting = store.batch_deleting;

    // Primary toolbar actions target checked items, or fall back to focused match
    let target_ids: Vec<String> = if !selected_ids.is_empty() {
        selected_ids.clone()
    } else if let Some(fid) = &focused_id {
        vec![fid.clone()]
    } else {
        Vec::new()
    };
    let has_target = !target_ids.is_empty();
    let evictable_folders: Vec<String> = store
        .snapshot
        .replays
        .iter()
        .filter(|r| r.is_in_active_demos && target_ids.contains(&r.match_id))
        .map(|r| r.folder_name.clone())
        .collect();
    let has_evictable = !evictable_folders.is_empty();

    let mut container = div()
        .id("match-table-container")
        .test_support()
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .bg(p.bg_deep)
        .overflow_hidden();

    // 32px Panel Tab Strip (`경기 목록` | `삭제 복구`)
    let tab_strip = div()
        .flex()
        .items_center()
        .h(px(32.0))
        .px_3()
        .gap_5()
        .bg(p.bg_panel)
        .border_b_1()
        .border_color(p.border_subtle)
        .child(
            div()
                .relative()
                .flex()
                .items_center()
                .h_full()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .child("경기 목록")
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.0))
                        .bg(p.accent_blue),
                ),
        )
        .child(
            div()
                .id("tab-switch-recovery")
                .test_support()
                .flex()
                .items_center()
                .gap_1p5()
                .h_full()
                .text_xs()
                .text_color(p.text_muted)
                .cursor_pointer()
                .hover(|s| s.text_color(p.text_secondary))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.set_sidebar_filter(SidebarFilter::DeletedRecovery);
                        cx.notify();
                    });
                }))
                .child("삭제 복구")
                .when(recovery_count > 0, |el| {
                    el.child(
                        div()
                            .px_1p5()
                            .bg(p.accent_blue_soft)
                            .text_xs()
                            .text_color(p.accent_blue_text)
                            .child(recovery_count.to_string()),
                    )
                }),
        );
    container = container.child(tab_strip);

    // Action-First Toolbar: Always-visible core buttons + quick filter tabs
    let load_ids = target_ids.clone();
    let export_ids = target_ids.clone();
    let delete_ids = target_ids.clone();
    let evict_folders_click = evictable_folders;
    let load_label = if selected_count > 0 {
        format!("인게임 적재 ({selected_count})")
    } else {
        "인게임 적재".to_string()
    };
    let delete_label = if batch_deleting {
        "삭제 중...".to_string()
    } else if selected_count > 0 {
        format!("삭제 ({selected_count})")
    } else {
        "삭제".to_string()
    };

    let toolbar = div()
        .flex()
        .items_center()
        .justify_between()
        .px_3()
        .py_2()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    // Sharp Segmented Control
                    div()
                        .flex()
                        .items_center()
                        .bg(p.bg_panel)
                        .border_1()
                        .border_color(p.border_strong)
                        .child(seg_pill(
                            "seg-all",
                            "전체",
                            quick_tab == CenterQuickTab::All,
                            cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.center_quick_tab = CenterQuickTab::All;
                                    cx.notify();
                                });
                            }),
                        ))
                        .child(seg_pill(
                            "seg-ingame",
                            "인게임",
                            quick_tab == CenterQuickTab::InGame,
                            cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.center_quick_tab = CenterQuickTab::InGame;
                                    cx.notify();
                                });
                            }),
                        ))
                        .child(seg_pill(
                            "seg-favorites",
                            "즐겨찾기",
                            quick_tab == CenterQuickTab::Favorites,
                            cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.center_quick_tab = CenterQuickTab::Favorites;
                                    cx.notify();
                                });
                            }),
                        )),
                )
                .child(div().h(px(16.0)).w(px(1.0)).bg(p.border_subtle))
                // Primary always-visible action buttons
                .child(
                    div()
                        .id("btn-open-swap")
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .h(px(28.0))
                        .px_2p5()
                        .bg(if has_target {
                            p.accent_blue
                        } else {
                            p.bg_elevated
                        })
                        .border_1()
                        .border_color(if has_target {
                            p.accent_blue
                        } else {
                            p.border_strong
                        })
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if has_target {
                            Hsla::from(rgb(0xFFFFFF))
                        } else {
                            p.text_muted
                        })
                        .when(has_target, |el| {
                            el.cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let ids = load_ids.clone();
                                    this.store.update(cx, |s, cx| {
                                        s.open_swap_drawer_for(ids);
                                        cx.notify();
                                    });
                                }))
                        })
                        .child(ui_icon(
                            IconName::Gamepad2,
                            13.0,
                            if has_target {
                                rgb(0xFFFFFF).into()
                            } else {
                                p.text_muted
                            },
                        ))
                        .child(load_label),
                )
                .child(
                    div()
                        .id("btn-batch-evict")
                        .flex()
                        .items_center()
                        .h(px(28.0))
                        .px_2p5()
                        .bg(p.bg_elevated)
                        .border_1()
                        .border_color(p.border_strong)
                        .text_xs()
                        .text_color(if has_evictable {
                            p.text_primary
                        } else {
                            p.text_muted
                        })
                        .when(has_evictable, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(p.bg_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let folders = evict_folders_click.clone();
                                    this.store.update(cx, |s, cx| {
                                        s.send_cmd(DaemonCommand::EvictFromDemos {
                                            folder_names: folders,
                                        });
                                        cx.notify();
                                    });
                                }))
                        })
                        .child("슬롯 비우기"),
                )
                .child(
                    div()
                        .id("btn-batch-export")
                        .flex()
                        .items_center()
                        .gap_1()
                        .h(px(28.0))
                        .px_2p5()
                        .bg(p.bg_elevated)
                        .border_1()
                        .border_color(p.border_strong)
                        .text_xs()
                        .text_color(if has_target {
                            p.text_primary
                        } else {
                            p.text_muted
                        })
                        .when(has_target, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(p.bg_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let ids = export_ids.clone();
                                    this.store.update(cx, |s, cx| {
                                        s.export_matches_default_location(ids);
                                        cx.notify();
                                    });
                                }))
                        })
                        .child(ui_icon(
                            IconName::Share2,
                            12.0,
                            if has_target {
                                p.text_secondary
                            } else {
                                p.text_muted
                            },
                        ))
                        .child("공유"),
                )
                .child(
                    div()
                        .id("btn-batch-delete")
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_1()
                        .h(px(28.0))
                        .px_2p5()
                        .bg(if batch_deleting {
                            rgb(0x361618).into()
                        } else {
                            p.bg_elevated
                        })
                        .border_1()
                        .border_color(if batch_deleting {
                            p.status_red
                        } else {
                            p.border_strong
                        })
                        .text_xs()
                        .text_color(if batch_deleting {
                            Hsla::from(rgb(0xFCA5A5))
                        } else if has_target {
                            p.text_primary
                        } else {
                            p.text_muted
                        })
                        .when(has_target && !batch_deleting, |el| {
                            el.cursor_pointer()
                                .hover(|s| {
                                    s.bg(rgb(0x361618))
                                        .border_color(p.status_red)
                                        .text_color(rgb(0xFCA5A5))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let ids = delete_ids.clone();
                                    this.store.update(cx, |s, cx| {
                                        s.request_delete_matches(ids);
                                        cx.notify();
                                    });
                                }))
                        })
                        .child(if batch_deleting {
                            ui_spinner(12.0, rgb(0xFCA5A5).into()).into_any_element()
                        } else {
                            ui_icon(
                                IconName::Trash,
                                12.0,
                                if has_target {
                                    p.status_red
                                } else {
                                    p.text_muted
                                },
                            )
                            .into_any_element()
                        })
                        .child(delete_label),
                )
                .child(
                    div()
                        .id("btn-delete-zero-kill")
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_1()
                        .h(px(28.0))
                        .px_2p5()
                        .bg(if zero_kill_deleting {
                            rgb(0x361618).into()
                        } else {
                            p.bg_elevated
                        })
                        .border_1()
                        .border_color(if zero_kill_deleting {
                            p.status_red
                        } else {
                            p.border_strong
                        })
                        .text_xs()
                        .text_color(if zero_kill_deleting {
                            Hsla::from(rgb(0xFCA5A5))
                        } else if zero_kill_count > 0 {
                            p.text_primary
                        } else {
                            p.text_muted
                        })
                        .when(zero_kill_count > 0 && !zero_kill_deleting, |el| {
                            el.cursor_pointer()
                                .hover(|s| {
                                    s.bg(rgb(0x361618))
                                        .border_color(p.status_red)
                                        .text_color(rgb(0xFCA5A5))
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.zero_kill_confirm_open = true;
                                        cx.notify();
                                    });
                                }))
                        })
                        .child(if zero_kill_deleting {
                            ui_spinner(12.0, rgb(0xFCA5A5).into()).into_any_element()
                        } else {
                            ui_icon(
                                IconName::Trash,
                                12.0,
                                if zero_kill_count > 0 {
                                    p.status_red
                                } else {
                                    p.text_muted
                                },
                            )
                            .into_any_element()
                        })
                        .child(if zero_kill_deleting {
                            "삭제 중...".to_string()
                        } else if zero_kill_count > 0 {
                            format!("0킬 삭제 ({zero_kill_count})")
                        } else {
                            "0킬 삭제".to_string()
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .id("btn-toggle-filter-bar")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(28.0))
                        .bg(if filter_bar_open {
                            p.bg_selected
                        } else {
                            p.bg_panel
                        })
                        .border_1()
                        .border_color(if filter_bar_open {
                            p.accent_blue
                        } else {
                            p.border_strong
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(p.bg_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.filter_bar_open = !s.filter_bar_open;
                                cx.notify();
                            });
                        }))
                        .child(ui_icon(
                            IconName::Funnel,
                            13.0,
                            if filter_bar_open {
                                p.accent_blue_text
                            } else {
                                p.text_secondary
                            },
                        )),
                )
                .child(
                    div()
                        .id("btn-select-all")
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .h(px(28.0))
                        .px_2p5()
                        .bg(p.bg_panel)
                        .border_1()
                        .border_color(p.border_strong)
                        .text_xs()
                        .text_color(p.text_primary)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.bg_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.toggle_select_all_filtered();
                                cx.notify();
                            });
                        }))
                        .child(ui_icon(IconName::CircleCheck, 13.0, p.text_secondary))
                        .child(if selected_count > 0 && selected_count == rows_count {
                            "선택 해제"
                        } else {
                            "전체 선택"
                        }),
                ),
        );
    container = container.child(toolbar);

    // Quick map/mode filter chips when funnel icon is toggled
    if filter_bar_open {
        let mut fbar = div().flex().items_center().gap_1().px_3().pb_2().text_xs();
        for (idx, (label, term)) in [
            ("전체", ""),
            ("에란겔", "에란겔"),
            ("사녹", "사녹"),
            ("태이고", "태이고"),
            ("론도", "론도"),
            ("미라마", "미라마"),
            ("카라킨", "카라킨"),
            ("듀오", "duo"),
            ("스쿼드", "squad"),
        ]
        .into_iter()
        .enumerate()
        {
            let active = view.store.read(cx).search_query.eq_ignore_ascii_case(term);
            fbar = fbar.child(
                div()
                    .id(("qfilter", idx))
                    .px_2()
                    .py_0p5()
                    .bg(if active { p.accent_blue } else { p.bg_elevated })
                    .border_1()
                    .border_color(if active {
                        p.accent_blue
                    } else {
                        p.border_subtle
                    })
                    .text_color(if active {
                        Hsla::from(rgb(0xFFFFFF))
                    } else {
                        p.text_secondary
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.store.update(cx, |s, cx| {
                            s.search_query = term.to_string();
                            cx.notify();
                        });
                        this.search_input
                            .update(cx, |inp, cx| inp.set_value(term, window, cx));
                    }))
                    .child(label),
            );
        }
        container = container.child(fbar);
    }

    // Sharp Right-Angled Data Table Card
    let mut table_card = div()
        .flex()
        .flex_col()
        .flex_1()
        .mx_3()
        .mb_2p5()
        .bg(p.bg_panel)
        .border_1()
        .border_color(p.border_subtle)
        .overflow_hidden();

    let header_row = div()
        .flex()
        .items_center()
        .h(px(34.0))
        .px_3()
        .bg(p.bg_panel)
        .border_b_1()
        .border_color(p.border_subtle)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text_muted)
        .child(
            div()
                .id("hdr-check-all")
                .w(px(34.0))
                .flex()
                .items_center()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.toggle_select_all_filtered();
                        cx.notify();
                    });
                }))
                .child(render_checkbox(
                    selected_count > 0 && selected_count == rows_count,
                )),
        )
        .child(div().w(px(64.0)).child("순위"))
        .child(div().flex_1().child("맵 · 모드"))
        .child(div().w(px(96.0)).child("킬 / 딜"))
        .child(div().w(px(64.0)).child("시간"))
        .child(div().w(px(108.0)).child("일시"))
        .child(div().w(px(68.0)).child("작업"));
    table_card = table_card.child(header_row);

    if rows_count == 0 {
        table_card = table_card.child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(p.text_muted)
                .child("경기 없음"),
        );
        return container.child(table_card);
    }

    let item_sizes = Rc::new(vec![size(px(0.0), px(42.0)); rows_count]);
    let list = v_virtual_list(
        cx.entity(),
        "match-virtual-list",
        item_sizes,
        |this, range, _window, cx| {
            let p = palette();
            let store = this.store.read(cx);
            let overrides = store.snapshot.config.map_name_overrides.clone();
            let filtered: Vec<_> = store.filtered_replays().into_iter().cloned().collect();
            let focused_id = store.focused_match_id.clone();
            let selected_set = store.selected_match_ids.clone();

            range
                .filter_map(|ix| {
                    let rec = filtered.get(ix)?;
                    let is_focused = focused_id.as_deref() == Some(rec.match_id.as_str());
                    let is_checked = selected_set.contains(&rec.match_id);
                    let compat = store.compatibility_of(rec);
                    let is_major_mismatch = compat == PatchCompatibility::MajorMismatch;

                    let map_ko = map_display_name(&rec.map_code, &overrides);
                    let mode_ko = mode_display_name(&rec.game_mode);
                    let map_mode = format!("{map_ko} · {mode_ko}");
                    let subtitle = if !rec.user_title.is_empty() {
                        Some(rec.user_title.clone())
                    } else {
                        None
                    };

                    let (rank_text, is_top_rank) = match rec.rank {
                        Some(r) => (format!("#{r}"), r <= 10),
                        None if rec.all_dead_or_win => ("완료".to_string(), false),
                        None => ("조기".to_string(), false),
                    };

                    let kd_str = match (rec.kills, rec.damage) {
                        (Some(k), Some(d)) => format!("{k}K · {:.0}", d),
                        (Some(k), None) => format!("{k}K · 0"),
                        _ => "-".to_string(),
                    };
                    let dur_str = format_duration_mm_ss(rec.duration_ms);
                    let date_str = rec.recorded_at.format("%m-%d %H:%M").to_string();

                    let mid_check = rec.match_id.clone();
                    let mid_focus = rec.match_id.clone();
                    let mid_rclick = rec.match_id.clone();
                    let mid_quick = rec.match_id.clone();
                    let folder_quick = rec.folder_name.clone();
                    let in_demos = rec.is_in_active_demos;

                    Some(
                        div()
                            .id(("match-row", ix))
                            .test_support()
                            .relative()
                            .flex()
                            .items_center()
                            .w_full()
                            .h(px(42.0))
                            .px_3()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .bg(if is_checked {
                                p.bg_selected
                            } else if is_focused {
                                p.bg_elevated
                            } else {
                                p.bg_panel
                            })
                            .hover(|s| {
                                if is_checked {
                                    s.bg(p.bg_selected)
                                } else {
                                    s.bg(p.bg_elevated)
                                }
                            })
                            .text_xs()
                            // Right-click anywhere on row opens floating context menu (respecting multi-selection)
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                    let id = mid_rclick.clone();
                                    let x: f32 = ev.position.x.into();
                                    let y: f32 = ev.position.y.into();
                                    let single_focus = this.store.update(cx, |s, cx| {
                                        s.open_match_context_menu(&id, x, y);
                                        cx.notify();
                                        s.context_menu
                                            .as_ref()
                                            .is_some_and(|m| m.target_match_ids.len() == 1)
                                    });
                                    if single_focus {
                                        this.focus_and_sync_inputs(Some(id), window, cx);
                                    }
                                    cx.stop_propagation();
                                }),
                            )
                            .when(is_checked, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top_0()
                                        .bottom_0()
                                        .w(px(3.0))
                                        .bg(p.accent_blue),
                                )
                            })
                            .child(
                                div()
                                    .id(("match-check", ix))
                                    .test_support()
                                    .w(px(34.0))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                                        let id = mid_check.clone();
                                        let shift = ev.modifiers().shift;
                                        this.store.update(cx, |s, cx| {
                                            s.handle_match_checkbox_click(&id, shift);
                                            cx.notify();
                                        });
                                    }))
                                    .child(render_checkbox(is_checked)),
                            )
                            .child(
                                div()
                                    .id(("match-focus", ix))
                                    .test_support()
                                    .flex()
                                    .items_center()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .cursor_pointer()
                                    .on_click(cx.listener(
                                        move |this, ev: &ClickEvent, window, cx| {
                                            let id = mid_focus.clone();
                                            let mods = ev.modifiers();
                                            let shift = mods.shift;
                                            let ctrl = mods.control || mods.platform;
                                            this.store.update(cx, |s, _| {
                                                s.handle_match_row_click(&id, shift, ctrl);
                                            });
                                            this.focus_and_sync_inputs(Some(id), window, cx);
                                        },
                                    ))
                                    .child(
                                        // Sharp rectangular Rank badge
                                        div().w(px(64.0)).flex().items_center().child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .bg(if is_top_rank {
                                                    p.accent_amber_soft
                                                } else {
                                                    p.bg_elevated
                                                })
                                                .border_1()
                                                .border_color(if is_top_rank {
                                                    p.accent_amber_border
                                                } else {
                                                    p.border_strong
                                                })
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if is_top_rank {
                                                    p.accent_amber
                                                } else {
                                                    p.text_secondary
                                                })
                                                .child(rank_text),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(p.text_primary)
                                                    .child(map_mode),
                                            )
                                            .when_some(subtitle, |el, t| {
                                                el.child(
                                                    div()
                                                        .text_color(p.text_muted)
                                                        .overflow_hidden()
                                                        .child(t),
                                                )
                                            })
                                            .when(rec.is_pinned, |el| {
                                                el.child(ui_icon(
                                                    IconName::Star,
                                                    11.0,
                                                    p.accent_amber,
                                                ))
                                            })
                                            .when(rec.needs_video_capture, |el| {
                                                el.child(ui_icon(
                                                    IconName::Video,
                                                    11.0,
                                                    p.accent_blue_text,
                                                ))
                                            }),
                                    )
                                    .child(
                                        div().w(px(96.0)).text_color(p.text_primary).child(kd_str),
                                    )
                                    .child(
                                        div()
                                            .w(px(64.0))
                                            .text_color(p.text_secondary)
                                            .child(dur_str),
                                    )
                                    .child(
                                        div()
                                            .w(px(108.0))
                                            .text_color(p.text_secondary)
                                            .child(date_str),
                                    ),
                            )
                            .child(
                                // Clean 1-click Load/Evict button (extra actions live on right-click!)
                                div().w(px(68.0)).flex().items_center().justify_end().child(
                                    div()
                                        .id(("row-quick-act", ix))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .h(px(24.0))
                                        .px_2p5()
                                        .bg(if in_demos {
                                            p.bg_elevated
                                        } else if is_major_mismatch {
                                            p.accent_amber_soft
                                        } else {
                                            p.accent_blue_soft
                                        })
                                        .border_1()
                                        .border_color(if in_demos {
                                            p.border_strong
                                        } else if is_major_mismatch {
                                            p.accent_amber_border
                                        } else {
                                            p.accent_blue
                                        })
                                        .text_color(if in_demos {
                                            p.text_secondary
                                        } else if is_major_mismatch {
                                            p.accent_amber
                                        } else {
                                            p.accent_blue_text
                                        })
                                        .cursor_pointer()
                                        .hover(|s| s.bg(p.bg_hover).text_color(p.text_primary))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if in_demos {
                                                let folder = folder_quick.clone();
                                                this.store.update(cx, |s, cx| {
                                                    s.send_cmd(DaemonCommand::EvictFromDemos {
                                                        folder_names: vec![folder],
                                                    });
                                                    cx.notify();
                                                });
                                            } else if is_major_mismatch {
                                                let id = mid_quick.clone();
                                                this.store.update(cx, |s, cx| {
                                                    s.experimental_confirm_match_id = Some(id);
                                                    cx.notify();
                                                });
                                            } else {
                                                let id = mid_quick.clone();
                                                this.store.update(cx, |s, cx| {
                                                    s.open_swap_drawer_for(vec![id]);
                                                    cx.notify();
                                                });
                                            }
                                        }))
                                        .child(if in_demos {
                                            "비우기"
                                        } else if is_major_mismatch {
                                            "실험"
                                        } else {
                                            "적재"
                                        }),
                                ),
                            ),
                    )
                })
                .collect()
        },
    )
    .track_scroll(&view.list_scroll_handle)
    .h_full()
    .w_full();

    table_card = table_card.child(div().flex_1().h_full().overflow_hidden().child(list));
    container.child(table_card)
}

fn seg_pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = palette();
    div()
        .id(id)
        .test_support()
        .flex()
        .items_center()
        .h(px(26.0))
        .px_3()
        .text_xs()
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .bg(if active {
            p.accent_blue
        } else {
            gpui_kit::transparent_black()
        })
        .text_color(if active {
            Hsla::from(rgb(0xFFFFFF))
        } else {
            p.text_secondary
        })
        .cursor_pointer()
        .hover(|s| {
            if active {
                s.bg(p.accent_blue)
            } else {
                s.bg(p.bg_hover).text_color(p.text_primary)
            }
        })
        .on_click(on_click)
        .child(label)
}

fn render_checkbox(checked: bool) -> impl IntoElement {
    let p = palette();
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(15.0))
        .bg(if checked { p.accent_blue } else { p.bg_deep })
        .border_1()
        .border_color(if checked {
            p.accent_blue
        } else {
            p.border_strong
        })
        .when(checked, |el| {
            el.child(ui_icon(IconName::Check, 11.0, rgb(0xFFFFFF).into()))
        })
}
