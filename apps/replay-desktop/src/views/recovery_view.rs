use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use replay_core::mode_display_name;
use replay_vault::{RecoveryGrade, RecoverySourceKind};

use crate::app_store::SidebarFilter;
use crate::theme::{format_bytes_human, palette, ui_icon, ui_spinner};
use crate::views::MainAppView;

pub fn render_recovery_view(
    view: &mut MainAppView,
    cx: &mut Context<MainAppView>,
) -> impl IntoElement {
    let p = palette();
    let store = view.store.read(cx);
    let scanning = store.recovery_scanning;
    let recovering = store.recovery_in_progress;
    let recovering_vault = store.recovery_import_to_vault;
    let recovering_set = store.recovering_candidate_ids.clone();
    let recovering_count = recovering_set.len();
    let tsl_running = store.snapshot.governor.tsl_game_running;
    let report = store.recovery_report.clone();
    let selected_ids: Vec<String> = store.selected_recovery_ids.iter().cloned().collect();
    let selected_set = store.selected_recovery_ids.clone();
    let selected_count = selected_ids.len();

    let mut root = div()
        .id("recovery-view")
        .test_support()
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .bg(p.bg_deep)
        .overflow_hidden();

    // 32px Panel Tab Strip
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
                .id("tab-switch-matches")
                .test_support()
                .flex()
                .items_center()
                .h_full()
                .text_xs()
                .text_color(p.text_muted)
                .cursor_pointer()
                .hover(|s| s.text_color(p.text_secondary))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.set_sidebar_filter(SidebarFilter::CurrentPatchCompatible);
                        cx.notify();
                    });
                }))
                .child("경기 목록"),
        )
        .child(
            div()
                .relative()
                .flex()
                .items_center()
                .h_full()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .child("삭제 복구")
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.0))
                        .bg(p.accent_blue),
                ),
        );
    root = root.child(tab_strip);

    // Action-First Toolbar with crisp GPU-animated Spinners during scan / restore
    let recover_vault_ids = selected_ids.clone();
    let recover_export_ids = selected_ids.clone();
    let has_candidates = report.as_ref().is_some_and(|r| !r.candidates.is_empty());
    let scan_can_click = !tsl_running && !scanning && !recovering;
    let vault_btn_spinning = recovering && recovering_vault;
    let vault_can_click = !recovering && !scanning && selected_count > 0;
    let export_btn_spinning = recovering && !recovering_vault;
    let export_can_click = !recovering && !scanning && selected_count > 0;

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
                    div()
                        .id("btn-start-recovery-scan")
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .h(px(28.0))
                        .px_3()
                        .bg(if scanning || scan_can_click {
                            p.accent_blue
                        } else {
                            p.bg_elevated
                        })
                        .border_1()
                        .border_color(if scanning || scan_can_click {
                            p.accent_blue
                        } else {
                            p.border_strong
                        })
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if scanning || scan_can_click {
                            Hsla::from(rgb(0xFFFFFF))
                        } else {
                            p.text_muted
                        })
                        .when(scan_can_click, |el| {
                            el.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| {
                                    s.trigger_recovery_scan();
                                    cx.notify();
                                });
                            }))
                        })
                        .child(if scanning {
                            ui_spinner(13.0, rgb(0xFFFFFF).into()).into_any_element()
                        } else {
                            ui_icon(
                                IconName::Search,
                                13.0,
                                if scan_can_click {
                                    rgb(0xFFFFFF).into()
                                } else {
                                    p.text_muted
                                },
                            )
                            .into_any_element()
                        })
                        .child(if scanning {
                            "스캔 중..."
                        } else {
                            "삭제 경기 스캔"
                        }),
                )
                .child(
                    div()
                        .id("btn-recover-selected")
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .h(px(28.0))
                        .px_3()
                        .bg(if vault_btn_spinning {
                            p.accent_blue
                        } else if vault_can_click {
                            p.status_green
                        } else {
                            p.bg_elevated
                        })
                        .border_1()
                        .border_color(if vault_btn_spinning {
                            p.accent_blue
                        } else if vault_can_click {
                            p.status_green
                        } else {
                            p.border_strong
                        })
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if vault_btn_spinning {
                            Hsla::from(rgb(0xFFFFFF))
                        } else if vault_can_click {
                            Hsla::from(rgb(0x0B1A10))
                        } else {
                            p.text_muted
                        })
                        .when(vault_can_click, |el| {
                            el.cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let ids = recover_vault_ids.clone();
                                    this.store.update(cx, |s, cx| {
                                        s.recover_candidates(ids, true);
                                        cx.notify();
                                    });
                                }))
                        })
                        .child(if vault_btn_spinning {
                            ui_spinner(13.0, rgb(0xFFFFFF).into()).into_any_element()
                        } else {
                            ui_icon(
                                IconName::ArchiveRestore,
                                13.0,
                                if vault_can_click {
                                    rgb(0x0B1A10).into()
                                } else {
                                    p.text_muted
                                },
                            )
                            .into_any_element()
                        })
                        .child(if vault_btn_spinning {
                            format!("복구 중... ({recovering_count})")
                        } else if selected_count > 0 {
                            format!("보관소 복구 ({selected_count})")
                        } else {
                            "보관소 복구".to_string()
                        }),
                )
                .child(
                    div()
                        .id("btn-recover-export")
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .h(px(28.0))
                        .px_2p5()
                        .bg(if export_btn_spinning {
                            p.accent_blue
                        } else {
                            p.bg_elevated
                        })
                        .border_1()
                        .border_color(if export_btn_spinning {
                            p.accent_blue
                        } else {
                            p.border_strong
                        })
                        .text_xs()
                        .font_weight(if export_btn_spinning {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if export_btn_spinning {
                            Hsla::from(rgb(0xFFFFFF))
                        } else if export_can_click {
                            p.text_primary
                        } else {
                            p.text_muted
                        })
                        .when(export_can_click, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(p.bg_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let ids = recover_export_ids.clone();
                                    this.store.update(cx, |s, cx| {
                                        s.recover_candidates(ids, false);
                                        cx.notify();
                                    });
                                }))
                        })
                        .when(export_btn_spinning, |el| {
                            el.child(ui_spinner(13.0, rgb(0xFFFFFF).into()))
                        })
                        .child(if export_btn_spinning {
                            format!("추출 중... ({recovering_count})")
                        } else {
                            "폴더 추출".to_string()
                        }),
                ),
        )
        .child(
            div()
                .id("btn-select-good-recovery")
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(28.0))
                .px_2p5()
                .bg(p.bg_panel)
                .border_1()
                .border_color(p.border_strong)
                .text_xs()
                .text_color(if has_candidates && !recovering {
                    p.text_primary
                } else {
                    p.text_muted
                })
                .when(has_candidates && !recovering, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(p.bg_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.select_all_good_recovery();
                                cx.notify();
                            });
                        }))
                })
                .child(ui_icon(
                    IconName::CircleCheck,
                    13.0,
                    if has_candidates && !recovering {
                        p.text_secondary
                    } else {
                        p.text_muted
                    },
                ))
                .child("복구 가능 선택"),
        );

    root = root.child(toolbar);

    // Live spinning progress banner when scanning or restoring
    if scanning || recovering {
        let banner_msg = if recovering {
            if recovering_vault {
                format!("선택한 {recovering_count}경기를 보관소로 복구 및 검증하는 중...")
            } else {
                format!("선택한 {recovering_count}경기를 폴더로 추출하는 중...")
            }
        } else {
            "삭제된 리플레이 스캔 중 (NTFS $MFT · VSS · 휴지통)...".to_string()
        };
        root = root.child(
            div()
                .id("recovery-progress-banner")
                .test_support()
                .flex()
                .items_center()
                .gap_2()
                .mx_3()
                .mb_2()
                .px_3()
                .py_1p5()
                .bg(p.bg_selected)
                .border_1()
                .border_color(p.accent_blue)
                .text_xs()
                .text_color(p.accent_blue_text)
                .child(ui_spinner(14.0, p.accent_blue_text))
                .child(banner_msg),
        );
    }

    // Essential safety alerts only (concise 1-line)
    if tsl_running {
        root = root.child(
            div()
                .id("recovery-tsl-warning")
                .test_support()
                .mx_3()
                .mb_2()
                .px_3()
                .py_1p5()
                .bg(rgb(0x361618))
                .border_1()
                .border_color(p.status_red)
                .text_xs()
                .text_color(rgb(0xFCA5A5))
                .child("PUBG 실행 중에는 NTFS 스캔이 잠깁니다. 게임 종료 후 스캔하세요."),
        );
    }

    if let Some(rep) = &report
        && let Some(warn) = &rep.warning_message
    {
        root = root.child(
            div()
                .id("recovery-admin-warning")
                .test_support()
                .mx_3()
                .mb_2()
                .px_3()
                .py_1p5()
                .bg(p.accent_amber_soft)
                .border_1()
                .border_color(p.accent_amber_border)
                .text_xs()
                .text_color(p.text_primary)
                .child(warn.clone()),
        );
    }

    // Sharp Right-Angled Table Card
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

    table_card = table_card.child(
        div()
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
            .child(div().w(px(34.0)).child("선택"))
            .child(div().w(px(88.0)).child("복구율"))
            .child(div().w(px(86.0)).child("출처"))
            .child(div().flex_1().child("맵 · 모드"))
            .child(div().w(px(90.0)).child("용량"))
            .child(div().w(px(110.0)).child("일시"))
            .child(div().w(px(92.0)).child("작업")),
    );

    let Some(rep) = report else {
        table_card = table_card.child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(p.text_muted)
                .child("[삭제 경기 스캔]을 눌러 복구 가능한 경기를 검색하세요"),
        );
        return root.child(table_card);
    };

    if rep.candidates.is_empty() {
        table_card = table_card.child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(p.text_muted)
                .child("복구 가능한 삭제 경기가 없습니다"),
        );
        return root.child(table_card);
    }

    let mut list_body = div()
        .id("recovery-list-body")
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .overflow_y_scroll();

    for (idx, cand) in rep.candidates.into_iter().enumerate() {
        let is_checked = selected_set.contains(&cand.candidate_id);
        let is_row_recovering = recovering_set.contains(&cand.candidate_id);
        let (grade_label, grade_color, grade_bg, grade_border) = match cand.grade {
            RecoveryGrade::Excellent => (
                format!("최상 {:.0}%", cand.intact_percent),
                p.status_green,
                Hsla::from(rgb(0x132A1C)),
                p.status_green,
            ),
            RecoveryGrade::Good => (
                format!("양호 {:.0}%", cand.intact_percent),
                p.accent_blue_text,
                p.accent_blue_soft,
                p.accent_blue,
            ),
            RecoveryGrade::Partial => (
                format!("부분 {:.0}%", cand.intact_percent),
                p.accent_amber,
                p.accent_amber_soft,
                p.accent_amber_border,
            ),
            RecoveryGrade::Poor => (
                format!("손상 {:.0}%", cand.intact_percent),
                p.status_red,
                Hsla::from(rgb(0x361618)),
                p.status_red,
            ),
        };
        let source_label = match cand.source_kind {
            RecoverySourceKind::ShadowCopy => "VSS",
            RecoverySourceKind::RecycleBin => "휴지통",
            RecoverySourceKind::NtfsMft => "NTFS MFT",
        };
        let date_str = cand
            .recorded_at
            .map(|t| t.format("%m-%d %H:%M").to_string())
            .unwrap_or_else(|| "-".to_string());
        let mode_str = cand
            .game_mode
            .as_deref()
            .map(mode_display_name)
            .unwrap_or_else(|| "-".to_string());
        let map_mode = format!("{} · {}", cand.map_display, mode_str);
        let size_str = format_bytes_human(cand.total_bytes);

        let cid_check = cand.candidate_id.clone();
        let cid_row = cand.candidate_id.clone();
        let cid_recover = cand.candidate_id.clone();

        list_body = list_body.child(
            div()
                .id(("recovery-row", idx))
                .test_support()
                .relative()
                .flex()
                .items_center()
                .w_full()
                .h(px(42.0))
                .px_3()
                .border_b_1()
                .border_color(p.border_subtle)
                .bg(if is_checked || is_row_recovering {
                    p.bg_selected
                } else {
                    p.bg_panel
                })
                .hover(|s| {
                    if is_checked || is_row_recovering {
                        s.bg(p.bg_selected)
                    } else {
                        s.bg(p.bg_elevated)
                    }
                })
                .text_xs()
                .when(is_checked || is_row_recovering, |el| {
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
                        .id(("recovery-check", idx))
                        .test_support()
                        .w(px(34.0))
                        .flex()
                        .items_center()
                        .when(!recovering, |el| {
                            el.cursor_pointer().on_click(cx.listener(
                                move |this, ev: &ClickEvent, _, cx| {
                                    let id = cid_check.clone();
                                    let shift = ev.modifiers().shift;
                                    this.store.update(cx, |s, cx| {
                                        s.handle_recovery_checkbox_click(&id, shift);
                                        cx.notify();
                                    });
                                },
                            ))
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(15.0))
                                .bg(if is_checked { p.accent_blue } else { p.bg_deep })
                                .border_1()
                                .border_color(if is_checked {
                                    p.accent_blue
                                } else {
                                    p.border_strong
                                })
                                .when(is_checked, |el| {
                                    el.child(ui_icon(IconName::Check, 11.0, rgb(0xFFFFFF).into()))
                                }),
                        ),
                )
                .child(
                    // Full clickable row body supporting Shift range-select and Ctrl multi-select
                    div()
                        .id(("recovery-focus", idx))
                        .test_support()
                        .flex()
                        .items_center()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .when(!recovering, |el| {
                            el.cursor_pointer().on_click(cx.listener(
                                move |this, ev: &ClickEvent, _, cx| {
                                    let id = cid_row.clone();
                                    let mods = ev.modifiers();
                                    let shift = mods.shift;
                                    let ctrl = mods.control || mods.platform;
                                    this.store.update(cx, |s, cx| {
                                        s.handle_recovery_row_click(&id, shift, ctrl);
                                        cx.notify();
                                    });
                                },
                            ))
                        })
                        .child(
                            div().w(px(88.0)).flex().items_center().child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .bg(grade_bg)
                                    .border_1()
                                    .border_color(grade_border)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(grade_color)
                                    .child(grade_label),
                            ),
                        )
                        .child(
                            div()
                                .w(px(86.0))
                                .text_color(p.text_secondary)
                                .child(source_label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text_primary)
                                .child(map_mode),
                        )
                        .child(
                            div()
                                .w(px(90.0))
                                .text_color(p.text_secondary)
                                .child(size_str),
                        )
                        .child(
                            div()
                                .w(px(110.0))
                                .text_color(p.text_secondary)
                                .child(date_str),
                        ),
                )
                .child(
                    div().w(px(92.0)).flex().justify_end().child(
                        div()
                            .id(("recovery-one", idx))
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2p5()
                            .py_1()
                            .bg(if is_row_recovering {
                                p.accent_blue
                            } else if recovering {
                                p.bg_elevated
                            } else {
                                p.accent_blue_soft
                            })
                            .border_1()
                            .border_color(if is_row_recovering {
                                p.accent_blue
                            } else if recovering {
                                p.border_subtle
                            } else {
                                p.accent_blue
                            })
                            .text_color(if is_row_recovering {
                                Hsla::from(rgb(0xFFFFFF))
                            } else if recovering {
                                p.text_muted
                            } else {
                                p.accent_blue_text
                            })
                            .font_weight(FontWeight::MEDIUM)
                            .when(!recovering, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.bg(p.accent_blue).text_color(rgb(0xFFFFFF)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = cid_recover.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.recover_candidates(vec![id], true);
                                            cx.notify();
                                        });
                                    }))
                            })
                            .when(is_row_recovering, |el| {
                                el.child(ui_spinner(12.0, rgb(0xFFFFFF).into()))
                            })
                            .child(if is_row_recovering {
                                "복구 중"
                            } else {
                                "복구"
                            }),
                    ),
                ),
        );
    }

    root.child(table_card.child(list_body))
}
