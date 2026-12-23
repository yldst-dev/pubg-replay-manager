use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use replay_daemon::DaemonCommand;

use crate::app_store::SidebarFilter;
use crate::theme::{palette, ui_icon};
use crate::views::MainAppView;

pub fn render_sidebar(view: &mut MainAppView, cx: &mut Context<MainAppView>) -> impl IntoElement {
    let p = palette();
    let store = view.store.read(cx);
    let counts = store.filter_counts();
    let active_filter = store.filter.clone();
    let archive_expanded = store.archive_menu_expanded;
    let preset_creator_open = store.preset_creator_open;
    let old_eras = store.old_patch_eras_with_stats();
    let presets = store.snapshot.presets.clone();
    let active_slots = store.snapshot.active_demos_count;
    let fill_ratio = (active_slots.min(20) as f32) / 20.0;
    let recovery_count = store
        .recovery_report
        .as_ref()
        .map(|r| r.candidates.len())
        .unwrap_or(0);

    let mut sidebar = div()
        .id("sidebar")
        .test_support()
        .flex()
        .flex_col()
        .justify_between()
        .w(px(208.0))
        .h_full()
        .bg(p.bg_panel)
        .border_r_1()
        .border_color(p.border_subtle);

    // Top scrollable area: Sharp right-angled nav items + Slot Presets
    let mut top_section = div()
        .id("sidebar-top-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .overflow_y_scroll();

    let mut library_box = div().flex().flex_col().py_2();

    let nav_items: [(&str, IconName, &str, SidebarFilter, usize); 5] = [
        (
            "filter-current",
            IconName::Shield,
            "현재 패치",
            SidebarFilter::CurrentPatchCompatible,
            counts.current_compatible,
        ),
        (
            "filter-active",
            IconName::Gamepad2,
            "인게임 슬롯",
            SidebarFilter::ActiveInGameSlots,
            counts.active_in_game,
        ),
        (
            "filter-video",
            IconName::Video,
            "녹화 대기",
            SidebarFilter::NeedsVideoCapture,
            counts.needs_video,
        ),
        (
            "filter-favorites",
            IconName::Star,
            "즐겨찾기",
            SidebarFilter::Favorites,
            counts.favorites,
        ),
        (
            "filter-deleted-recovery",
            IconName::ArchiveRestore,
            "삭제 복구",
            SidebarFilter::DeletedRecovery,
            recovery_count,
        ),
    ];

    for (elem_id, icon_name, label, filter_kind, count) in nav_items {
        let is_selected = active_filter == filter_kind;
        let click_filter = filter_kind.clone();
        library_box = library_box.child(
            div()
                .id(elem_id)
                .test_support()
                .relative()
                .flex()
                .items_center()
                .justify_between()
                .w_full()
                .h(px(34.0))
                .px_3()
                .cursor_pointer()
                .bg(if is_selected {
                    p.bg_selected
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(|s| {
                    if is_selected {
                        s.bg(p.bg_selected)
                    } else {
                        s.bg(p.bg_elevated)
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    let target = click_filter.clone();
                    this.store.update(cx, |s, cx| {
                        s.set_sidebar_filter(target);
                        cx.notify();
                    });
                }))
                .when(is_selected, |el| {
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
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .child(ui_icon(
                            icon_name,
                            15.0,
                            if is_selected {
                                p.accent_blue_text
                            } else {
                                p.text_secondary
                            },
                        ))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(if is_selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if is_selected {
                                    p.text_primary
                                } else {
                                    p.text_secondary
                                })
                                .child(label),
                        ),
                )
                .child(
                    div()
                        .min_w(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .px_1p5()
                        .py_0p5()
                        .bg(if is_selected {
                            rgb(0x234570).into()
                        } else {
                            p.bg_elevated
                        })
                        .text_xs()
                        .text_color(if is_selected {
                            p.accent_blue_text
                        } else {
                            p.text_muted
                        })
                        .child(count.to_string()),
                ),
        );
    }

    // Collapsible `보관함` (이전 패치 아카이브 + 손상 격리함)
    let in_archive_family = matches!(
        active_filter,
        SidebarFilter::OldPatchArchive { .. } | SidebarFilter::DamagedAndRepaired
    );
    let archive_root_selected = matches!(
        active_filter,
        SidebarFilter::OldPatchArchive { era_id: None }
    );

    library_box = library_box.child(
        div()
            .id("filter-old-archive")
            .test_support()
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(34.0))
            .px_3()
            .cursor_pointer()
            .bg(if archive_root_selected {
                p.bg_selected
            } else {
                gpui_kit::transparent_black()
            })
            .hover(|s| {
                if archive_root_selected {
                    s.bg(p.bg_selected)
                } else {
                    s.bg(p.bg_elevated)
                }
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.store.update(cx, |s, cx| {
                    if matches!(s.filter, SidebarFilter::OldPatchArchive { era_id: None }) {
                        s.archive_menu_expanded = !s.archive_menu_expanded;
                    } else {
                        s.set_sidebar_filter(SidebarFilter::OldPatchArchive { era_id: None });
                        s.archive_menu_expanded = true;
                    }
                    cx.notify();
                });
            }))
            .when(archive_root_selected, |el| {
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
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(ui_icon(
                        IconName::Archive,
                        15.0,
                        if in_archive_family {
                            p.accent_blue_text
                        } else {
                            p.text_secondary
                        },
                    ))
                    .child(
                        div()
                            .text_xs()
                            .text_color(if in_archive_family {
                                p.text_primary
                            } else {
                                p.text_secondary
                            })
                            .child("보관함"),
                    ),
            )
            .child(ui_icon(
                if archive_expanded || in_archive_family {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                14.0,
                p.text_muted,
            )),
    );

    if archive_expanded || in_archive_family {
        let mut sub_list = div().flex().flex_col().bg(p.bg_deep);

        let dmg_active = active_filter == SidebarFilter::DamagedAndRepaired;
        sub_list = sub_list.child(
            div()
                .id("filter-damaged")
                .test_support()
                .relative()
                .flex()
                .items_center()
                .justify_between()
                .h(px(30.0))
                .pl_8()
                .pr_3()
                .cursor_pointer()
                .bg(if dmg_active {
                    p.bg_selected
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(|s| s.bg(p.bg_elevated))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.set_sidebar_filter(SidebarFilter::DamagedAndRepaired);
                        cx.notify();
                    });
                }))
                .when(dmg_active, |el| {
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
                        .text_xs()
                        .text_color(p.text_secondary)
                        .child("손상 격리함"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_muted)
                        .child(counts.damaged_or_repaired.to_string()),
                ),
        );

        for (idx, item) in old_eras.into_iter().enumerate() {
            let era_id = item.era.id;
            let is_era = active_filter
                == SidebarFilter::OldPatchArchive {
                    era_id: Some(era_id),
                };
            sub_list = sub_list.child(
                div()
                    .id(("old-era", idx))
                    .relative()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(30.0))
                    .pl_8()
                    .pr_3()
                    .cursor_pointer()
                    .bg(if is_era {
                        p.bg_selected
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(|s| s.bg(p.bg_elevated))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.set_sidebar_filter(SidebarFilter::OldPatchArchive {
                                era_id: Some(era_id),
                            });
                            cx.notify();
                        });
                    }))
                    .when(is_era, |el| {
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
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(format!("Net {}", item.era.network_version)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child(item.match_count.to_string()),
                    ),
            );
        }

        library_box = library_box.child(sub_list);
    }

    top_section = top_section.child(library_box);
    top_section = top_section.child(div().h(px(1.0)).w_full().bg(p.border_subtle));

    // Section 2: 슬롯 프리셋 + [+]
    let mut presets_box = div().flex().flex_col().gap_2().p_3().child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text_secondary)
                    .child("슬롯 프리셋"),
            )
            .child(
                div()
                    .id("btn-toggle-preset-creator")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.0))
                    .bg(p.bg_elevated)
                    .border_1()
                    .border_color(p.border_strong)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.bg_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.preset_creator_open = !s.preset_creator_open;
                            cx.notify();
                        });
                    }))
                    .child(ui_icon(IconName::Plus, 12.0, p.text_secondary)),
            ),
    );

    if preset_creator_open {
        presets_box = presets_box.child(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(Input::new(&view.preset_name_input))
                .child(
                    div()
                        .id("btn-create-preset")
                        .test_support()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(26.0))
                        .bg(p.accent_blue)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(0xFFFFFF))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.store.update(cx, |s, cx| {
                                s.save_preset_from_selection();
                                cx.notify();
                            });
                            this.preset_name_input
                                .update(cx, |inp, cx| inp.set_value("", window, cx));
                        }))
                        .child("프리셋 저장"),
                ),
        );
    }

    for (idx, preset) in presets.into_iter().enumerate() {
        let ids_swap = preset.match_ids.clone();
        let id_del = preset.id.clone();
        presets_box = presets_box.child(
            div()
                .id(("preset-row", idx))
                .flex()
                .items_center()
                .justify_between()
                .px_2p5()
                .py_1p5()
                .bg(p.bg_elevated)
                .border_1()
                .border_color(p.border_subtle)
                .hover(|s| s.bg(p.bg_hover))
                .child(
                    div()
                        .id(("preset-load", idx))
                        .flex_1()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let ids = ids_swap.clone();
                            this.store.update(cx, |s, cx| {
                                s.open_swap_drawer_for(ids);
                                cx.notify();
                            });
                        }))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text_primary)
                                .child(format!("{} ({})", preset.name, preset.match_ids.len())),
                        ),
                )
                .child(
                    div()
                        .id(("preset-del", idx))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let pid = id_del.clone();
                            this.store.update(cx, |s, cx| {
                                s.send_cmd(DaemonCommand::DeletePreset(pid));
                                cx.notify();
                            });
                        }))
                        .child(ui_icon(IconName::X, 12.0, p.text_muted)),
                ),
        );
    }

    top_section = top_section.child(presets_box);
    sidebar = sidebar.child(top_section);

    // Bottom sharp-edged `인게임 슬롯` gauge
    let bar_color = if active_slots >= 18 {
        p.accent_amber
    } else {
        p.accent_blue
    };

    let slot_card = div()
        .id("slot-gauge")
        .test_support()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .bg(p.bg_elevated)
        .border_t_1()
        .border_color(p.border_subtle)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .child(div().text_color(p.text_secondary).child("인게임 슬롯"))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_0p5()
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.text_primary)
                                .child(active_slots.to_string()),
                        )
                        .child(div().text_color(p.text_muted).child("/ 20")),
                ),
        )
        .child(
            div()
                .h(px(5.0))
                .w_full()
                .bg(p.bg_deep)
                .overflow_hidden()
                .child(div().h_full().w(relative(fill_ratio)).bg(bar_color)),
        );

    sidebar.child(slot_card)
}
