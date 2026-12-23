use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use replay_core::{
    CombatEvent, CombatEventKind, IntegrityStatus, PatchCompatibility, TimelineBookmark,
    map_display_name, mode_display_name, model::format_duration_mm_ss,
};
use replay_daemon::DaemonCommand;

use crate::app_store::{InspectorTab, parse_tags_csv};
use crate::theme::{format_bytes_human, palette, ui_icon};
use crate::views::MainAppView;

pub fn render_inspector_panel(
    view: &mut MainAppView,
    cx: &mut Context<MainAppView>,
) -> impl IntoElement {
    let p = palette();
    let store = view.store.read(cx);
    let active_tab = store.inspector_tab;
    let custom_tag_open = store.custom_tag_input_open;
    let playhead_ms = store.playhead_ms;

    let selected_replays: Vec<_> = store
        .selected_replays_ordered()
        .into_iter()
        .cloned()
        .collect();

    // Multi-selection batch mode: right `작업` panel operates on ALL selected matches!
    if selected_replays.len() > 1 {
        let count = selected_replays.len();
        let selected_ids: Vec<String> = selected_replays
            .iter()
            .map(|r| r.match_id.clone())
            .collect();
        let compatible_ids: Vec<String> = selected_replays
            .iter()
            .filter(|r| store.compatibility_of(r) != PatchCompatibility::MajorMismatch)
            .map(|r| r.match_id.clone())
            .collect();
        let evict_folders: Vec<String> = selected_replays
            .iter()
            .filter(|r| r.is_in_active_demos)
            .map(|r| r.folder_name.clone())
            .collect();
        let in_demos_count = evict_folders.len();
        let vault_only_count = count.saturating_sub(in_demos_count);
        let total_bytes: u64 = selected_replays.iter().map(|r| r.total_bytes).sum();
        let all_pinned = selected_replays.iter().all(|r| r.is_pinned);
        let all_video = selected_replays.iter().all(|r| r.needs_video_capture);

        let ids_load = compatible_ids.clone();
        let ids_pin = selected_ids.clone();
        let ids_video = selected_ids.clone();
        let ids_export = selected_ids.clone();
        let ids_delete = selected_ids.clone();
        let folders_evict = evict_folders.clone();

        let mut tag_row = div().flex().flex_wrap().items_center().gap_1();
        for (idx, tag_label) in ["치킨", "스나", "클러치"].into_iter().enumerate() {
            let all_have_tag = selected_replays
                .iter()
                .all(|r| r.tags.iter().any(|t| t == tag_label));
            let ids_tag = selected_ids.clone();
            tag_row = tag_row.child(
                div()
                    .id(("multi-tag-chip", idx))
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .cursor_pointer()
                    .bg(if all_have_tag {
                        p.accent_blue_soft
                    } else {
                        p.bg_elevated
                    })
                    .border_1()
                    .border_color(if all_have_tag {
                        p.accent_blue
                    } else {
                        p.border_strong
                    })
                    .text_color(if all_have_tag {
                        p.accent_blue_text
                    } else {
                        p.text_secondary
                    })
                    .hover(|s| s.bg(p.bg_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ids = ids_tag.clone();
                        this.store.update(cx, |s, cx| {
                            s.batch_toggle_tag(&ids, tag_label);
                            cx.notify();
                        });
                    }))
                    .child(tag_label),
            );
        }

        return div()
            .id("inspector-panel")
            .test_support()
            .flex()
            .flex_col()
            .w(px(296.0))
            .h_full()
            .bg(p.bg_panel)
            .border_l_1()
            .border_color(p.border_subtle)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(32.0))
                    .px_3()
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
                            .child("일괄 작업")
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .bottom_0()
                                    .h(px(2.0))
                                    .bg(p.accent_blue),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_3()
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(p.text_primary)
                                    .child(format!("선택된 {count}경기")),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .bg(p.accent_blue_soft)
                                    .border_1()
                                    .border_color(p.accent_blue)
                                    .text_xs()
                                    .text_color(p.accent_blue_text)
                                    .child("다중 선택"),
                            ),
                    )
                    .child(div().text_xs().text_color(p.text_muted).child(format!(
                        "인게임 {in_demos_count} · 보관소 {vault_only_count} · {}",
                        format_bytes_human(total_bytes)
                    ))),
            )
            .child(
                div()
                    .id("inspector-multi-actions")
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .when(!compatible_ids.is_empty(), |el| {
                        el.child(
                            div()
                                .id("btn-inspector-load")
                                .test_support()
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .h(px(34.0))
                                .w_full()
                                .bg(p.accent_blue)
                                .border_1()
                                .border_color(p.accent_blue)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xFFFFFF))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let ids = ids_load.clone();
                                    this.store.update(cx, |s, cx| {
                                        s.open_swap_drawer_for(ids);
                                        cx.notify();
                                    });
                                }))
                                .child(ui_icon(IconName::Gamepad2, 14.0, rgb(0xFFFFFF).into()))
                                .child(format!("인게임 슬롯에 적재 ({})", compatible_ids.len())),
                        )
                    })
                    .when(in_demos_count > 0, |el| {
                        el.child(
                            div()
                                .id("btn-inspector-evict")
                                .test_support()
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .h(px(32.0))
                                .w_full()
                                .bg(p.bg_elevated)
                                .border_1()
                                .border_color(p.border_strong)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text_primary)
                                .cursor_pointer()
                                .hover(|s| s.bg(p.bg_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let folders = folders_evict.clone();
                                    this.store.update(cx, |s, cx| {
                                        s.send_cmd(DaemonCommand::EvictFromDemos {
                                            folder_names: folders,
                                        });
                                        cx.notify();
                                    });
                                }))
                                .child(ui_icon(IconName::Archive, 13.0, p.text_secondary))
                                .child(format!("인게임 슬롯에서 비우기 ({in_demos_count})")),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .id("btn-toggle-pin")
                                    .test_support()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_1p5()
                                    .h(px(30.0))
                                    .bg(if all_pinned {
                                        p.accent_amber_soft
                                    } else {
                                        p.bg_elevated
                                    })
                                    .border_1()
                                    .border_color(if all_pinned {
                                        p.accent_amber_border
                                    } else {
                                        p.border_strong
                                    })
                                    .text_xs()
                                    .text_color(if all_pinned {
                                        p.accent_amber
                                    } else {
                                        p.text_primary
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.bg_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let ids = ids_pin.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.batch_set_pin(&ids, !all_pinned);
                                            cx.notify();
                                        });
                                    }))
                                    .child(ui_icon(
                                        IconName::Star,
                                        13.0,
                                        if all_pinned {
                                            p.accent_amber
                                        } else {
                                            p.text_secondary
                                        },
                                    ))
                                    .child("즐겨찾기"),
                            )
                            .child(
                                div()
                                    .id("btn-toggle-video")
                                    .test_support()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_1p5()
                                    .h(px(30.0))
                                    .bg(if all_video {
                                        p.accent_blue_soft
                                    } else {
                                        p.bg_elevated
                                    })
                                    .border_1()
                                    .border_color(if all_video {
                                        p.accent_blue
                                    } else {
                                        p.border_strong
                                    })
                                    .text_xs()
                                    .text_color(if all_video {
                                        p.accent_blue_text
                                    } else {
                                        p.text_primary
                                    })
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.bg_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let ids = ids_video.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.batch_set_video_capture(&ids, !all_video);
                                            cx.notify();
                                        });
                                    }))
                                    .child(ui_icon(
                                        IconName::Video,
                                        13.0,
                                        if all_video {
                                            p.accent_blue_text
                                        } else {
                                            p.text_secondary
                                        },
                                    ))
                                    .child("녹화 대기"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .child(
                                div()
                                    .id("btn-inspector-export")
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_1p5()
                                    .h(px(30.0))
                                    .bg(p.bg_elevated)
                                    .border_1()
                                    .border_color(p.border_strong)
                                    .text_xs()
                                    .text_color(p.text_primary)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.bg_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let ids = ids_export.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.export_matches_default_location(ids);
                                            cx.notify();
                                        });
                                    }))
                                    .child(ui_icon(IconName::Share2, 13.0, p.text_secondary))
                                    .child("공유 파일"),
                            )
                            .child(
                                div()
                                    .id("btn-inspector-clear-selection")
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_1p5()
                                    .h(px(30.0))
                                    .bg(p.bg_elevated)
                                    .border_1()
                                    .border_color(p.border_strong)
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.bg_hover).text_color(p.text_primary))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.store.update(cx, |s, cx| {
                                            s.selected_match_ids.clear();
                                            cx.notify();
                                        });
                                    }))
                                    .child(ui_icon(IconName::X, 13.0, p.text_muted))
                                    .child("선택 해제"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .child(div().text_xs().text_color(p.text_muted).child("일괄 태그"))
                    .child(tag_row),
            )
            .child(
                div().p_3().child(
                    div()
                        .id("btn-inspector-delete")
                        .test_support()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_1p5()
                        .h(px(32.0))
                        .w_full()
                        .bg(rgb(0x361618))
                        .border_1()
                        .border_color(p.status_red)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xFCA5A5))
                        .cursor_pointer()
                        .hover(|s| s.bg(p.status_red).text_color(rgb(0xFFFFFF)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let ids = ids_delete.clone();
                            this.store.update(cx, |s, cx| {
                                s.request_delete_matches(ids);
                                cx.notify();
                            });
                        }))
                        .child(ui_icon(IconName::Trash, 13.0, p.status_red))
                        .child(format!("선택 {count}경기 삭제")),
                ),
            );
    }

    let Some(rec) = selected_replays
        .into_iter()
        .next()
        .or_else(|| store.focused_replay().cloned())
    else {
        return div()
            .id("inspector-panel")
            .test_support()
            .flex()
            .flex_col()
            .w(px(296.0))
            .h_full()
            .bg(p.bg_panel)
            .border_l_1()
            .border_color(p.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(32.0))
                    .px_3()
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .text_xs()
                    .text_color(p.text_muted)
                    .child("작업"),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(p.text_muted)
                    .child("경기를 선택하세요"),
            );
    };

    let bookmarks = store.focused_bookmarks();
    let total_timeline_items = rec.combat_events.len() + bookmarks.len();
    let map_ko = map_display_name(&rec.map_code, &store.snapshot.config.map_name_overrides);
    let mode_ko = mode_display_name(&rec.game_mode);
    let duration_ms = rec.duration_ms.max(1);
    let duration_str = format_duration_mm_ss(rec.duration_ms);
    let size_str = format_bytes_human(rec.total_bytes);
    let rank_str = rec
        .rank
        .map(|r| format!("#{r}"))
        .unwrap_or_else(|| "-".into());
    let kd_str = match (rec.kills, rec.damage) {
        (Some(k), Some(d)) => format!("{k}K · {:.0}", d),
        (Some(k), None) => format!("{k}K"),
        _ => "-".into(),
    };
    let vault_dir = store.snapshot.config.vault_root.join(&rec.vault_rel_path);
    let current_tags = parse_tags_csv(&store.inspector_tags_draft);
    let compat = store.compatibility_of(&rec);
    let is_major_mismatch = compat == PatchCompatibility::MajorMismatch;

    let mid_swap = rec.match_id.clone();
    let mid_exp = rec.match_id.clone();
    let folder_evict = rec.folder_name.clone();
    let mid_export = rec.match_id.clone();
    let mid_repair = rec.match_id.clone();
    let mid_delete = rec.match_id.clone();

    let mut panel = div()
        .id("inspector-panel")
        .test_support()
        .flex()
        .flex_col()
        .w(px(296.0))
        .h_full()
        .bg(p.bg_panel)
        .border_l_1()
        .border_color(p.border_subtle)
        .overflow_hidden();

    // 1. 32px Tab Strip: `작업` (Action-first default) | `타임라인 (N)` (Optional detailed view)
    let tab_bar = div()
        .flex()
        .items_center()
        .h(px(32.0))
        .px_3()
        .gap_5()
        .border_b_1()
        .border_color(p.border_subtle)
        .child(inspector_tab_item(
            "inspector-tab-props",
            "작업".to_string(),
            active_tab == InspectorTab::Properties,
            cx.listener(|this, _, _, cx| {
                this.store.update(cx, |s, cx| {
                    s.inspector_tab = InspectorTab::Properties;
                    cx.notify();
                });
            }),
        ))
        .child(inspector_tab_item(
            "inspector-tab-timeline",
            format!("타임라인 ({total_timeline_items})"),
            active_tab == InspectorTab::Timeline,
            cx.listener(|this, _, _, cx| {
                this.store.update(cx, |s, cx| {
                    s.inspector_tab = InspectorTab::Timeline;
                    cx.notify();
                });
            }),
        ));
    panel = panel.child(tab_bar);

    // 2. Concise Match Header (zero TMI)
    let match_header = div()
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .py_3()
        .border_b_1()
        .border_color(p.border_subtle)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_primary)
                        .child(format!("{map_ko} · {mode_ko}")),
                )
                .child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .bg(if rec.is_in_active_demos {
                            p.accent_blue_soft
                        } else {
                            p.bg_elevated
                        })
                        .border_1()
                        .border_color(if rec.is_in_active_demos {
                            p.accent_blue
                        } else {
                            p.border_strong
                        })
                        .text_xs()
                        .text_color(if rec.is_in_active_demos {
                            p.accent_blue_text
                        } else {
                            p.text_secondary
                        })
                        .child(if rec.is_in_active_demos {
                            "인게임"
                        } else {
                            "보관소"
                        }),
                ),
        )
        .child(div().text_xs().text_color(p.text_muted).child(format!(
            "{rank_str} · {kd_str} · {duration_str} · {size_str}"
        )));
    panel = panel.child(match_header);

    // 3. Scrollable Tab Body
    let mut scroll_body = div()
        .id("inspector-scroll-body")
        .flex()
        .flex_col()
        .flex_1()
        .overflow_y_scroll();

    if active_tab == InspectorTab::Properties {
        // A. Primary Action Controls (Direct, Labeled, Sharp Rectangular Buttons!)
        let primary_slot_btn = if rec.is_in_active_demos {
            div()
                .id("btn-inspector-evict")
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .h(px(34.0))
                .w_full()
                .bg(p.bg_elevated)
                .border_1()
                .border_color(p.border_strong)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .cursor_pointer()
                .hover(|s| s.bg(p.bg_hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let folder = folder_evict.clone();
                    this.store.update(cx, |s, cx| {
                        s.send_cmd(DaemonCommand::EvictFromDemos {
                            folder_names: vec![folder],
                        });
                        cx.notify();
                    });
                }))
                .child(ui_icon(IconName::Gamepad2, 14.0, p.text_secondary))
                .child("인게임 슬롯에서 비우기")
        } else if is_major_mismatch {
            div()
                .id("btn-inspector-experimental")
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .h(px(34.0))
                .w_full()
                .bg(p.accent_amber_soft)
                .border_1()
                .border_color(p.accent_amber_border)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.accent_amber)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let id = mid_exp.clone();
                    this.store.update(cx, |s, cx| {
                        s.experimental_confirm_match_id = Some(id);
                        cx.notify();
                    });
                }))
                .child(ui_icon(IconName::Gamepad2, 14.0, p.accent_amber))
                .child("격리 실험 적재")
        } else {
            div()
                .id("btn-inspector-load")
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .h(px(34.0))
                .w_full()
                .bg(p.accent_blue)
                .border_1()
                .border_color(p.accent_blue)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(0xFFFFFF))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let id = mid_swap.clone();
                    this.store.update(cx, |s, cx| {
                        s.open_swap_drawer_for(vec![id]);
                        cx.notify();
                    });
                }))
                .child(ui_icon(IconName::Gamepad2, 14.0, rgb(0xFFFFFF).into()))
                .child("인게임 슬롯에 적재")
        };

        let actions_sec = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(p.border_subtle)
            .child(primary_slot_btn)
            .child(
                // 2-column labeled toggle buttons: 즐겨찾기 | 녹화 대기
                div()
                    .flex()
                    .gap_1p5()
                    .child(
                        div()
                            .id("btn-toggle-pin")
                            .test_support()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_1p5()
                            .h(px(30.0))
                            .bg(if rec.is_pinned {
                                p.accent_amber_soft
                            } else {
                                p.bg_elevated
                            })
                            .border_1()
                            .border_color(if rec.is_pinned {
                                p.accent_amber_border
                            } else {
                                p.border_strong
                            })
                            .text_xs()
                            .text_color(if rec.is_pinned {
                                p.accent_amber
                            } else {
                                p.text_primary
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(p.bg_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.toggle_pin_focused();
                                    cx.notify();
                                });
                            }))
                            .child(ui_icon(
                                IconName::Star,
                                13.0,
                                if rec.is_pinned {
                                    p.accent_amber
                                } else {
                                    p.text_secondary
                                },
                            ))
                            .child("즐겨찾기"),
                    )
                    .child(
                        div()
                            .id("btn-toggle-video")
                            .test_support()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_1p5()
                            .h(px(30.0))
                            .bg(if rec.needs_video_capture {
                                p.accent_blue_soft
                            } else {
                                p.bg_elevated
                            })
                            .border_1()
                            .border_color(if rec.needs_video_capture {
                                p.accent_blue
                            } else {
                                p.border_strong
                            })
                            .text_xs()
                            .text_color(if rec.needs_video_capture {
                                p.accent_blue_text
                            } else {
                                p.text_primary
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(p.bg_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.toggle_video_capture_focused();
                                    cx.notify();
                                });
                            }))
                            .child(ui_icon(
                                IconName::Video,
                                13.0,
                                if rec.needs_video_capture {
                                    p.accent_blue_text
                                } else {
                                    p.text_secondary
                                },
                            ))
                            .child("녹화 대기"),
                    ),
            )
            .child(
                // 2-column utility buttons: 공유 내보내기 | 폴더 열기
                div()
                    .flex()
                    .gap_1p5()
                    .child(
                        div()
                            .id("btn-inspector-export")
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_1p5()
                            .h(px(30.0))
                            .bg(p.bg_elevated)
                            .border_1()
                            .border_color(p.border_strong)
                            .text_xs()
                            .text_color(p.text_primary)
                            .cursor_pointer()
                            .hover(|s| s.bg(p.bg_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let id = mid_export.clone();
                                this.store.update(cx, |s, cx| {
                                    s.export_matches_default_location(vec![id]);
                                    cx.notify();
                                });
                            }))
                            .child(ui_icon(IconName::Share2, 13.0, p.text_secondary))
                            .child("공유 파일"),
                    )
                    .child(
                        div()
                            .id("btn-inspector-open-folder")
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_1p5()
                            .h(px(30.0))
                            .bg(p.bg_elevated)
                            .border_1()
                            .border_color(p.border_strong)
                            .text_xs()
                            .text_color(p.text_primary)
                            .cursor_pointer()
                            .hover(|s| s.bg(p.bg_hover))
                            .on_click(cx.listener(move |_, _, _, _| {
                                let target = if vault_dir.is_file() {
                                    vault_dir.parent().unwrap_or(&vault_dir).to_path_buf()
                                } else {
                                    vault_dir.clone()
                                };
                                let _ = std::process::Command::new("explorer").arg(&target).spawn();
                            }))
                            .child(ui_icon(IconName::Folder, 13.0, p.text_secondary))
                            .child("폴더 열기"),
                    ),
            )
            .when(
                rec.integrity_status == IntegrityStatus::IncompleteCapture,
                |el| {
                    el.child(
                        div()
                            .id("btn-inspector-repair")
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(28.0))
                            .w_full()
                            .bg(p.accent_amber_soft)
                            .border_1()
                            .border_color(p.accent_amber_border)
                            .text_xs()
                            .text_color(p.accent_amber)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let id = mid_repair.clone();
                                this.store.update(cx, |s, cx| {
                                    s.send_cmd(DaemonCommand::RepairIncomplete { match_id: id });
                                    cx.notify();
                                });
                            }))
                            .child("손상 복구 사본 생성"),
                    )
                },
            );
        scroll_body = scroll_body.child(actions_sec);

        // B. Clean Memo & Tags (No collapsible clutter, no verbose hints)
        let mut preset_chips: Vec<String> = vec!["치킨".into(), "스나".into(), "클러치".into()];
        for t in &current_tags {
            if !preset_chips.contains(t) {
                preset_chips.push(t.clone());
            }
        }

        let mut tag_row = div().flex().flex_wrap().items_center().gap_1();
        for (idx, tag_label) in preset_chips.into_iter().enumerate() {
            let is_on = current_tags.contains(&tag_label);
            let tag_click = tag_label.clone();
            tag_row = tag_row.child(
                div()
                    .id(("tag-chip", idx))
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .cursor_pointer()
                    .bg(if is_on {
                        p.accent_blue_soft
                    } else {
                        p.bg_elevated
                    })
                    .border_1()
                    .border_color(if is_on {
                        p.accent_blue
                    } else {
                        p.border_strong
                    })
                    .text_color(if is_on {
                        p.accent_blue_text
                    } else {
                        p.text_secondary
                    })
                    .hover(|s| s.bg(p.bg_hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let t = tag_click.clone();
                        let updated_csv = this.store.update(cx, |s, cx| {
                            s.toggle_quick_tag_focused(&t);
                            cx.notify();
                            s.inspector_tags_draft.clone()
                        });
                        this.tags_input
                            .update(cx, |inp, cx| inp.set_value(updated_csv, window, cx));
                    }))
                    .child(tag_label),
            );
        }
        tag_row = tag_row.child(
            div()
                .id("btn-add-tag-chip")
                .px_2()
                .py_0p5()
                .bg(p.bg_deep)
                .border_1()
                .border_color(p.border_strong)
                .text_xs()
                .text_color(p.text_muted)
                .cursor_pointer()
                .hover(|s| s.text_color(p.text_primary))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.custom_tag_input_open = !s.custom_tag_input_open;
                        cx.notify();
                    });
                }))
                .child("+ 태그"),
        );

        let meta_sec = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(p.border_subtle)
            .child(Input::new(&view.title_input))
            .child(tag_row)
            .when(custom_tag_open, |el| el.child(Input::new(&view.tags_input)))
            .child(Textarea::new(&view.note_input).h(px(64.0)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("btn-inspector-delete")
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(p.text_muted)
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0x361618)).text_color(p.status_red))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let id = mid_delete.clone();
                                this.store.update(cx, |s, cx| {
                                    s.request_delete_matches(vec![id]);
                                    cx.notify();
                                });
                            }))
                            .child(ui_icon(IconName::Trash, 12.0, p.text_muted))
                            .child("삭제"),
                    )
                    .child(
                        div()
                            .id("btn-save-metadata")
                            .test_support()
                            .px_3()
                            .py_1()
                            .bg(p.bg_elevated)
                            .border_1()
                            .border_color(p.border_strong)
                            .text_xs()
                            .text_color(p.text_primary)
                            .cursor_pointer()
                            .hover(|s| s.bg(p.bg_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.save_focused_metadata_silent();
                                    cx.notify();
                                });
                            }))
                            .child("저장"),
                    ),
            );
        scroll_body = scroll_body.child(meta_sec);
    } else {
        // Secondary `타임라인` tab: Squad stats + Premiere-style Combat Timeline + Bookmark Editor
        if !rec.teammates.is_empty() {
            let mut squad_sec = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .border_b_1()
                .border_color(p.border_subtle)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text_secondary)
                        .pb_1()
                        .child("스쿼드"),
                );

            for tm in &rec.teammates {
                squad_sec = squad_sec.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_2()
                        .py_1()
                        .bg(if tm.is_recorder {
                            p.bg_selected
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .text_xs()
                        .child(
                            div()
                                .font_weight(if tm.is_recorder {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if tm.is_recorder {
                                    p.text_primary
                                } else {
                                    p.text_secondary
                                })
                                .child(tm.player_name.clone()),
                        )
                        .child(
                            div()
                                .text_color(if tm.is_recorder {
                                    p.accent_blue_text
                                } else {
                                    p.text_muted
                                })
                                .child(format!(
                                    "{}K · HS {} · {:.0}",
                                    tm.kills, tm.headshots, tm.damage
                                )),
                        ),
                );
            }
            scroll_body = scroll_body.child(squad_sec);
        }

        scroll_body = scroll_body.child(render_premiere_timeline(
            &rec.combat_events,
            &bookmarks,
            duration_ms,
            playhead_ms,
            &rec.record_user_nick,
            60,
            view,
            cx,
        ));
    }

    panel.child(scroll_body)
}

#[allow(clippy::too_many_arguments)]
fn render_premiere_timeline(
    events: &[CombatEvent],
    bookmarks: &[TimelineBookmark],
    duration_ms: i64,
    playhead_ms: i64,
    recorder_nick: &str,
    max_events: usize,
    view: &MainAppView,
    cx: &mut Context<MainAppView>,
) -> impl IntoElement {
    let p = palette();
    let duration_ms = duration_ms.max(1);
    let playhead_pct =
        (playhead_ms.clamp(0, duration_ms) as f32 / duration_ms as f32).clamp(0.0, 0.98);

    let ruler_labels: Vec<String> = (0..=4)
        .map(|i| format_duration_mm_ss((duration_ms * i) / 4))
        .collect();

    let mut ruler_row = div()
        .flex()
        .items_center()
        .justify_between()
        .text_xs()
        .text_color(p.text_muted);
    for lbl in ruler_labels {
        ruler_row = ruler_row.child(lbl);
    }

    let mut track = div()
        .relative()
        .h(px(24.0))
        .w_full()
        .bg(p.bg_deep)
        .border_1()
        .border_color(p.border_subtle)
        .overflow_hidden();

    for ev in events {
        let pct = (ev.time_ms.clamp(0, duration_ms) as f32 / duration_ms as f32).clamp(0.0, 0.99);
        let color = match ev.kind {
            CombatEventKind::Kill => p.status_red,
            CombatEventKind::Dbno => p.status_teal,
        };
        track = track.child(
            div()
                .absolute()
                .left(relative(pct))
                .top(px(3.0))
                .bottom(px(3.0))
                .w(px(2.0))
                .bg(color),
        );
    }

    for bm in bookmarks {
        let pct = (bm.offset_ms.clamp(0, duration_ms) as f32 / duration_ms as f32).clamp(0.0, 0.98);
        track = track.child(
            div()
                .absolute()
                .left(relative(pct))
                .top(px(2.0))
                .bottom(px(2.0))
                .w(px(3.0))
                .bg(p.accent_amber),
        );
    }

    track = track.child(
        div()
            .absolute()
            .left(relative(playhead_pct))
            .top_0()
            .bottom_0()
            .w(px(2.0))
            .bg(p.accent_blue),
    );

    let mut sec = div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(ruler_row)
                .child(track),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .w(px(58.0))
                        .child(Input::new(&view.bookmark_time_input)),
                )
                .child(div().flex_1().child(Input::new(&view.bookmark_label_input)))
                .child(
                    div()
                        .id("btn-add-bookmark")
                        .test_support()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(28.0))
                        .px_2p5()
                        .bg(p.accent_blue)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(0xFFFFFF))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.store.update(cx, |s, cx| {
                                s.add_bookmark_to_focused();
                                cx.notify();
                            });
                            this.bookmark_label_input
                                .update(cx, |inp, cx| inp.set_value("", window, cx));
                        }))
                        .child("추가"),
                ),
        );

    for (idx, bm) in bookmarks.iter().enumerate() {
        let match_id = bm.match_id.clone();
        let bm_id = bm.id.clone();
        let offset_ms = bm.offset_ms;
        sec = sec.child(
            div()
                .id(("bm-row", idx))
                .flex()
                .items_center()
                .justify_between()
                .px_2()
                .py_1()
                .bg(p.bg_elevated)
                .text_xs()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.playhead_ms = offset_ms;
                        cx.notify();
                    });
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.accent_amber)
                                .child(format_duration_mm_ss(bm.offset_ms)),
                        )
                        .child(div().text_color(p.text_primary).child(bm.label.clone())),
                )
                .child(
                    div()
                        .id(("bm-del", idx))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let m = match_id.clone();
                            let b = bm_id.clone();
                            this.store.update(cx, |s, cx| {
                                s.send_cmd(DaemonCommand::DeleteBookmark {
                                    match_id: m,
                                    bookmark_id: b,
                                });
                                cx.notify();
                            });
                        }))
                        .child(ui_icon(IconName::X, 11.0, p.text_muted)),
                ),
        );
    }

    let nick_lower = recorder_nick.to_ascii_lowercase();
    let mut visible_events: Vec<&CombatEvent> = events
        .iter()
        .filter(|e| {
            nick_lower.is_empty()
                || e.instigator_name.to_ascii_lowercase().contains(&nick_lower)
                || e.victim_name.to_ascii_lowercase().contains(&nick_lower)
        })
        .take(max_events)
        .collect();
    if visible_events.is_empty() {
        visible_events = events.iter().take(max_events).collect();
    }

    let mut feed = div().flex().flex_col().gap_0p5();
    for (idx, ev) in visible_events.into_iter().enumerate() {
        let is_kill = ev.kind == CombatEventKind::Kill;
        let kind_text = if is_kill { "킬" } else { "기절" };
        let kind_color = if is_kill { p.status_red } else { p.status_teal };
        let target_name = if !ev.victim_name.is_empty() {
            ev.victim_name.clone()
        } else {
            ev.instigator_name.clone()
        };
        let t_ms = ev.time_ms;
        let active_ev = (t_ms - playhead_ms).abs() < 500;

        feed = feed.child(
            div()
                .id(("ev-row", idx))
                .flex()
                .items_center()
                .gap_2()
                .px_1p5()
                .py_0p5()
                .bg(if active_ev {
                    p.bg_elevated
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(|s| s.bg(p.bg_elevated))
                .cursor_pointer()
                .text_xs()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.playhead_ms = t_ms;
                        cx.notify();
                    });
                }))
                .child(
                    div()
                        .w(px(36.0))
                        .text_color(p.text_muted)
                        .child(format_duration_mm_ss(ev.time_ms)),
                )
                .child(div().w(px(26.0)).text_color(kind_color).child(kind_text))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_color(p.text_primary)
                        .child(target_name),
                )
                .child(div().text_color(p.text_muted).child(ev.weapon.clone())),
        );
    }

    sec.child(feed)
}

fn inspector_tab_item(
    id: &'static str,
    label: String,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = palette();
    div()
        .id(id)
        .test_support()
        .relative()
        .flex()
        .items_center()
        .h_full()
        .text_xs()
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active { p.text_primary } else { p.text_muted })
        .cursor_pointer()
        .hover(|s| s.text_color(p.text_primary))
        .on_click(on_click)
        .child(label)
        .when(active, |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(2.0))
                    .bg(p.accent_blue),
            )
        })
}
