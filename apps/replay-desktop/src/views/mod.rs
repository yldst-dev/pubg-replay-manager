pub mod header_bar;
pub mod inspector_panel;
pub mod match_table;
pub mod recovery_view;
pub mod settings_modal;
pub mod sidebar;
pub mod status_bar;
pub mod swap_drawer;

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::{TitleBar, VirtualListScrollHandle};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use replay_core::{IntegrityStatus, PatchCompatibility};
use replay_daemon::{DaemonCommand, ToastLevel};

use crate::app_store::{AppStore, SidebarFilter};
use crate::theme::{APP_FONT_FAMILY, format_bytes_human, palette, ui_icon};

const APP_ICON_SVG: &[u8] = include_bytes!("../../assets/app-icon.svg");

pub struct MainAppView {
    pub store: Entity<AppStore>,
    pub app_icon: Arc<Image>,
    pub list_scroll_handle: VirtualListScrollHandle,
    pub search_input: Entity<InputState>,
    pub title_input: Entity<InputState>,
    pub tags_input: Entity<InputState>,
    pub note_input: Entity<TextareaState>,
    pub bookmark_time_input: Entity<InputState>,
    pub bookmark_label_input: Entity<InputState>,
    pub preset_name_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl MainAppView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let initial_title = store.read(cx).inspector_title_draft.clone();
        let initial_tags = store.read(cx).inspector_tags_draft.clone();
        let initial_note = store.read(cx).inspector_note_draft.clone();
        let initial_bm_time = store.read(cx).bookmark_time_draft.clone();

        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("검색... (Ctrl+K)"));
        let title_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("제목 입력...")
                .default_value(initial_title)
        });
        let tags_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("태그 (쉼표 구분)")
                .default_value(initial_tags)
        });
        let note_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("메모...")
                .default_value(initial_note)
                .rows(3)
        });
        let bookmark_time_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("MM:SS")
                .default_value(initial_bm_time)
        });
        let bookmark_label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("북마크 메모 (예: 4킬 클러치)"));
        let preset_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("새 프리셋 이름..."));

        let mut subs = Vec::new();
        subs.push(cx.observe(&store, |_, _, cx| cx.notify()));

        subs.push(cx.subscribe_in(
            &search_input,
            window,
            |this, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    this.store.update(cx, |s, cx| {
                        s.search_query = val;
                        cx.notify();
                    });
                }
            },
        ));

        subs.push(cx.subscribe_in(
            &title_input,
            window,
            |this, state, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => {
                    let val = state.read(cx).value().to_string();
                    this.store.update(cx, |s, _| {
                        s.inspector_title_draft = val;
                    });
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => {
                    this.store.update(cx, |s, cx| {
                        s.save_focused_metadata_silent();
                        cx.notify();
                    });
                }
                _ => {}
            },
        ));

        subs.push(cx.subscribe_in(
            &tags_input,
            window,
            |this, state, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => {
                    let val = state.read(cx).value().to_string();
                    this.store.update(cx, |s, _| {
                        s.inspector_tags_draft = val;
                    });
                }
                InputEvent::Blur | InputEvent::PressEnter { .. } => {
                    this.store.update(cx, |s, cx| {
                        s.save_focused_metadata_silent();
                        cx.notify();
                    });
                }
                _ => {}
            },
        ));

        subs.push(cx.subscribe_in(
            &note_input,
            window,
            |this, state, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => {
                    let val = state.read(cx).value().to_string();
                    this.store.update(cx, |s, _| {
                        s.inspector_note_draft = val;
                    });
                }
                InputEvent::Blur => {
                    this.store.update(cx, |s, cx| {
                        s.save_focused_metadata_silent();
                        cx.notify();
                    });
                }
                _ => {}
            },
        ));

        subs.push(cx.subscribe_in(
            &bookmark_time_input,
            window,
            |this, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    this.store.update(cx, |s, _| s.bookmark_time_draft = val);
                }
            },
        ));

        subs.push(cx.subscribe_in(
            &bookmark_label_input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let val = state.read(cx).value().to_string();
                    this.store.update(cx, |s, _| s.bookmark_label_draft = val);
                }
                InputEvent::PressEnter { .. } => {
                    this.store.update(cx, |s, cx| {
                        s.add_bookmark_to_focused();
                        cx.notify();
                    });
                    state.update(cx, |inp, cx| inp.set_value("", window, cx));
                }
                _ => {}
            },
        ));

        subs.push(cx.subscribe_in(
            &preset_name_input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let val = state.read(cx).value().to_string();
                    this.store.update(cx, |s, _| s.preset_name_draft = val);
                }
                InputEvent::PressEnter { .. } => {
                    this.store.update(cx, |s, cx| {
                        s.save_preset_from_selection();
                        cx.notify();
                    });
                    state.update(cx, |inp, cx| inp.set_value("", window, cx));
                }
                _ => {}
            },
        ));

        Self {
            store,
            app_icon: Arc::new(Image::from_bytes(ImageFormat::Svg, APP_ICON_SVG.to_vec())),
            list_scroll_handle: VirtualListScrollHandle::new(),
            search_input,
            title_input,
            tags_input,
            note_input,
            bookmark_time_input,
            bookmark_label_input,
            preset_name_input,
            _subscriptions: subs,
        }
    }

    pub fn focus_and_sync_inputs(
        &mut self,
        match_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, tags, note) = self.store.update(cx, |s, cx| {
            s.focus_match(match_id);
            cx.notify();
            (
                s.inspector_title_draft.clone(),
                s.inspector_tags_draft.clone(),
                s.inspector_note_draft.clone(),
            )
        });
        self.title_input
            .update(cx, |inp, cx| inp.set_value(title, window, cx));
        self.tags_input
            .update(cx, |inp, cx| inp.set_value(tags, window, cx));
        self.note_input
            .update(cx, |inp, cx| inp.set_value(note, window, cx));
    }

    fn render_account_dropdown_overlay(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let p = palette();
        let store = self.store.read(cx);
        if !store.account_menu_open {
            return None;
        }
        let accounts = store.distinct_accounts();
        let current_account = store.account_filter.clone();
        let total_matches = store.snapshot.replays.len();
        let mut counts_by_uid: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for r in &store.snapshot.replays {
            *counts_by_uid.entry(r.record_user_id.clone()).or_insert(0) += 1;
        }

        let all_active = current_account.is_none();

        let mut menu_box =
            div()
                .id("account-dropdown-menu")
                .test_support()
                .occlude()
                .absolute()
                .top(px(69.0))
                .right(px(46.0))
                .w(px(230.0))
                .flex()
                .flex_col()
                .bg(p.bg_panel)
                .border_1()
                .border_color(p.border_strong)
                .shadow_md()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .id("account-filter-all")
                        .test_support()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(px(32.0))
                        .px_3()
                        .bg(if all_active {
                            p.bg_selected
                        } else {
                            p.bg_panel
                        })
                        .hover(|s| {
                            if all_active {
                                s.bg(p.bg_selected)
                            } else {
                                s.bg(p.bg_hover)
                            }
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |s, cx| {
                                s.account_filter = None;
                                s.account_menu_open = false;
                                cx.notify();
                            });
                        }))
                        .when(all_active, |el| {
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
                                .gap_2()
                                .child(div().w(px(14.0)).flex().items_center().when(
                                    all_active,
                                    |el| {
                                        el.child(ui_icon(IconName::Check, 13.0, p.accent_blue_text))
                                    },
                                ))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(if all_active {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if all_active {
                                            p.text_primary
                                        } else {
                                            p.text_secondary
                                        })
                                        .child("전체 계정"),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_muted)
                                .child(total_matches.to_string()),
                        ),
                );

        if !accounts.is_empty() {
            menu_box = menu_box.child(div().h(px(1.0)).w_full().bg(p.border_subtle));
        }

        for (idx, (uid, nick, plat)) in accounts.into_iter().enumerate() {
            let is_active = current_account.as_deref() == Some(uid.as_str());
            let count = counts_by_uid.get(&uid).copied().unwrap_or(0);
            let uid_click = uid.clone();
            let plat_label = match plat.to_ascii_lowercase().as_str() {
                "steam" => "Steam",
                "kakao" => "Kakao",
                _ => "PC",
            };

            menu_box =
                menu_box.child(
                    div()
                        .id(("account-opt", idx))
                        .test_support()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(px(32.0))
                        .px_3()
                        .bg(if is_active { p.bg_selected } else { p.bg_panel })
                        .hover(|s| {
                            if is_active {
                                s.bg(p.bg_selected)
                            } else {
                                s.bg(p.bg_hover)
                            }
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let target = uid_click.clone();
                            this.store.update(cx, |s, cx| {
                                s.account_filter = Some(target);
                                s.account_menu_open = false;
                                cx.notify();
                            });
                        }))
                        .when(is_active, |el| {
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
                                .gap_2()
                                .overflow_hidden()
                                .child(div().w(px(14.0)).flex().items_center().when(
                                    is_active,
                                    |el| {
                                        el.child(ui_icon(IconName::Check, 13.0, p.accent_blue_text))
                                    },
                                ))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(if is_active {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if is_active {
                                            p.text_primary
                                        } else {
                                            p.text_secondary
                                        })
                                        .child(format!("{nick} ({plat_label})")),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_muted)
                                .child(count.to_string()),
                        ),
                );
        }

        Some(
            div()
                .id("account-dropdown-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.account_menu_open = false;
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.account_menu_open = false;
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }),
                )
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(menu_box),
        )
    }

    fn render_row_context_menu_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let p = palette();
        let store = self.store.read(cx);
        let menu_state = store.context_menu.clone()?;
        let targets: Vec<_> = menu_state
            .target_match_ids
            .iter()
            .filter_map(|id| {
                store
                    .snapshot
                    .replays
                    .iter()
                    .find(|r| &r.match_id == id)
                    .cloned()
            })
            .collect();
        if targets.is_empty() {
            return None;
        }

        let target_count = targets.len();
        let is_multi = target_count > 1;
        let target_ids: Vec<String> = targets.iter().map(|r| r.match_id.clone()).collect();
        let compatible_ids: Vec<String> = targets
            .iter()
            .filter(|r| store.compatibility_of(r) != PatchCompatibility::MajorMismatch)
            .map(|r| r.match_id.clone())
            .collect();
        let evict_folders: Vec<String> = targets
            .iter()
            .filter(|r| r.is_in_active_demos)
            .map(|r| r.folder_name.clone())
            .collect();
        let all_pinned = targets.iter().all(|r| r.is_pinned);
        let all_video = targets.iter().all(|r| r.needs_video_capture);
        let single_rec = if target_count == 1 {
            Some(targets[0].clone())
        } else {
            None
        };
        let single_is_major_mismatch = single_rec
            .as_ref()
            .is_some_and(|r| store.compatibility_of(r) == PatchCompatibility::MajorMismatch);
        let single_is_incomplete = single_rec
            .as_ref()
            .is_some_and(|r| r.integrity_status == IntegrityStatus::IncompleteCapture);
        let single_vault_dir = single_rec
            .as_ref()
            .map(|r| store.snapshot.config.vault_root.join(&r.vault_rel_path));

        // Clamp floating menu inside current viewport bounds so it never clips off-screen
        let vp = window.viewport_size();
        let vp_w: f32 = vp.width.into();
        let vp_h: f32 = vp.height.into();
        let menu_w = 216.0_f32;
        let menu_h = 264.0_f32;
        let left_px = menu_state
            .position
            .0
            .min((vp_w - menu_w - 8.0).max(8.0))
            .max(8.0);
        let top_px = menu_state
            .position
            .1
            .min((vp_h - menu_h - 8.0).max(8.0))
            .max(8.0);

        let mut menu_box = div()
            .id("row-context-menu")
            .test_support()
            .occlude()
            .absolute()
            .left(px(left_px))
            .top(px(top_px))
            .w(px(menu_w))
            .flex()
            .flex_col()
            .bg(p.bg_panel)
            .border_1()
            .border_color(p.border_strong)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        if is_multi {
            menu_box = menu_box.child(
                div()
                    .px_3()
                    .py_1p5()
                    .bg(p.bg_deep)
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.accent_blue_text)
                    .child(format!("선택된 {target_count}경기")),
            );
        }

        // 1. 인게임 적재 / 격리 실험 적재
        if !compatible_ids.is_empty() {
            let ids = compatible_ids.clone();
            let lbl = if is_multi {
                format!("인게임 적재 ({})", ids.len())
            } else {
                "인게임 적재".to_string()
            };
            menu_box = menu_box.child(context_menu_item(
                "ctx-menu-load",
                IconName::Gamepad2,
                lbl,
                p.accent_blue_text,
                false,
                cx.listener(move |this, _, _, cx| {
                    let list = ids.clone();
                    this.store.update(cx, |s, cx| {
                        s.context_menu = None;
                        s.open_swap_drawer_for(list);
                        cx.notify();
                    });
                }),
            ));
        } else if single_is_major_mismatch && let Some(rec) = &single_rec {
            let id = rec.match_id.clone();
            menu_box = menu_box.child(context_menu_item(
                "ctx-menu-exp",
                IconName::Gamepad2,
                "격리 실험 적재".to_string(),
                p.accent_amber,
                false,
                cx.listener(move |this, _, _, cx| {
                    let target = id.clone();
                    this.store.update(cx, |s, cx| {
                        s.context_menu = None;
                        s.experimental_confirm_match_id = Some(target);
                        cx.notify();
                    });
                }),
            ));
        }

        // 2. 슬롯 비우기 (if any target is active in Demos)
        if !evict_folders.is_empty() {
            let folders = evict_folders.clone();
            let lbl = if is_multi {
                format!("슬롯 비우기 ({})", folders.len())
            } else {
                "슬롯 비우기".to_string()
            };
            menu_box = menu_box.child(context_menu_item(
                "ctx-menu-evict",
                IconName::Archive,
                lbl,
                p.text_primary,
                false,
                cx.listener(move |this, _, _, cx| {
                    let f = folders.clone();
                    this.store.update(cx, |s, cx| {
                        s.context_menu = None;
                        s.send_cmd(DaemonCommand::EvictFromDemos { folder_names: f });
                        cx.notify();
                    });
                }),
            ));
        }

        menu_box = menu_box.child(div().h(px(1.0)).w_full().bg(p.border_subtle));

        // 3. 즐겨찾기 / 녹화 대기 일괄 토글
        {
            let ids_pin = target_ids.clone();
            let next_pin = !all_pinned;
            let pin_lbl = if next_pin {
                if is_multi {
                    format!("즐겨찾기 설정 ({target_count})")
                } else {
                    "즐겨찾기 설정".to_string()
                }
            } else if is_multi {
                format!("즐겨찾기 해제 ({target_count})")
            } else {
                "즐겨찾기 해제".to_string()
            };
            menu_box = menu_box.child(context_menu_item(
                "ctx-menu-pin",
                IconName::Star,
                pin_lbl,
                if all_pinned {
                    p.accent_amber
                } else {
                    p.text_primary
                },
                false,
                cx.listener(move |this, _, _, cx| {
                    let list = ids_pin.clone();
                    this.store.update(cx, |s, cx| {
                        s.context_menu = None;
                        s.batch_set_pin(&list, next_pin);
                        cx.notify();
                    });
                }),
            ));
        }

        {
            let ids_vid = target_ids.clone();
            let next_vid = !all_video;
            let vid_lbl = if next_vid {
                if is_multi {
                    format!("녹화 대기 표시 ({target_count})")
                } else {
                    "녹화 대기 표시".to_string()
                }
            } else if is_multi {
                format!("녹화 대기 해제 ({target_count})")
            } else {
                "녹화 대기 해제".to_string()
            };
            menu_box = menu_box.child(context_menu_item(
                "ctx-menu-video",
                IconName::Video,
                vid_lbl,
                if all_video {
                    p.accent_blue_text
                } else {
                    p.text_primary
                },
                false,
                cx.listener(move |this, _, _, cx| {
                    let list = ids_vid.clone();
                    this.store.update(cx, |s, cx| {
                        s.context_menu = None;
                        s.batch_set_video_capture(&list, next_vid);
                        cx.notify();
                    });
                }),
            ));
        }

        menu_box = menu_box.child(div().h(px(1.0)).w_full().bg(p.border_subtle));

        // 4. 공유 내보내기 / 폴더 열기 / 손상 복구
        {
            let ids_exp = target_ids.clone();
            let lbl = if is_multi {
                format!(".pubgreplay 공유 ({target_count})")
            } else {
                ".pubgreplay 공유".to_string()
            };
            menu_box = menu_box.child(context_menu_item(
                "ctx-menu-export",
                IconName::Share2,
                lbl,
                p.text_primary,
                false,
                cx.listener(move |this, _, _, cx| {
                    let list = ids_exp.clone();
                    this.store.update(cx, |s, cx| {
                        s.context_menu = None;
                        s.export_matches_default_location(list);
                        cx.notify();
                    });
                }),
            ));
        }

        if let Some(vault_dir) = single_vault_dir {
            menu_box = menu_box.child(context_menu_item(
                "ctx-menu-folder",
                IconName::Folder,
                "폴더 열기".to_string(),
                p.text_primary,
                false,
                cx.listener(move |this, _, _, cx| {
                    let open_target = if vault_dir.is_file() {
                        vault_dir.parent().unwrap_or(&vault_dir).to_path_buf()
                    } else {
                        vault_dir.clone()
                    };
                    let _ = std::process::Command::new("explorer")
                        .arg(&open_target)
                        .spawn();
                    this.store.update(cx, |s, cx| {
                        s.context_menu = None;
                        cx.notify();
                    });
                }),
            ));
        }

        if single_is_incomplete && let Some(rec) = &single_rec {
            let id = rec.match_id.clone();
            menu_box = menu_box.child(context_menu_item(
                "ctx-menu-repair",
                IconName::ArchiveRestore,
                "손상 복구 사본".to_string(),
                p.status_teal,
                false,
                cx.listener(move |this, _, _, cx| {
                    let target = id.clone();
                    this.store.update(cx, |s, cx| {
                        s.context_menu = None;
                        s.send_cmd(DaemonCommand::RepairIncomplete { match_id: target });
                        cx.notify();
                    });
                }),
            ));
        }

        menu_box = menu_box.child(div().h(px(1.0)).w_full().bg(p.border_subtle));

        // 5. 삭제 (단일/다중 선택 일괄 삭제)
        {
            let ids_del = target_ids.clone();
            let del_lbl = if is_multi {
                format!("{target_count}경기 삭제")
            } else {
                "삭제".to_string()
            };
            menu_box = menu_box.child(context_menu_item(
                "ctx-menu-delete",
                IconName::Trash,
                del_lbl,
                p.status_red,
                true,
                cx.listener(move |this, _, _, cx| {
                    let list = ids_del.clone();
                    this.store.update(cx, |s, cx| {
                        s.request_delete_matches(list);
                        cx.notify();
                    });
                }),
            ));
        }

        Some(
            div()
                .id("row-context-menu-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.context_menu = None;
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            s.context_menu = None;
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }),
                )
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(menu_box),
        )
    }

    fn render_batch_delete_confirm_modal(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let p = palette();
        let store = self.store.read(cx);
        if store.batch_delete_confirm_ids.is_empty() {
            return None;
        }
        let ids = &store.batch_delete_confirm_ids;
        let targets: Vec<_> = ids
            .iter()
            .filter_map(|id| store.snapshot.replays.iter().find(|r| &r.match_id == id))
            .collect();
        let count = targets.len();
        if count == 0 {
            return None;
        }
        let in_demos = targets.iter().filter(|r| r.is_in_active_demos).count();
        let total_bytes: u64 = targets.iter().map(|r| r.total_bytes).sum();

        Some(
            div()
                .id("batch-delete-modal-backdrop")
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
                .child(
                    div()
                        .id("batch-delete-confirm-modal")
                        .test_support()
                        .occlude()
                        .flex()
                        .flex_col()
                        .w(px(400.0))
                        .bg(p.bg_panel)
                        .border_1()
                        .border_color(p.status_red)
                        .p_4()
                        .gap_3()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.status_red)
                                .child(ui_icon(IconName::Trash, 15.0, p.status_red))
                                .child("선택 리플레이 일괄 삭제"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .p_3()
                                .bg(p.bg_deep)
                                .border_1()
                                .border_color(p.border_subtle)
                                .text_xs()
                                .child(div().text_color(p.text_primary).child(format!(
                                    "삭제 대상: {count}경기 ({} · 인게임 슬롯 {in_demos}건 포함)",
                                    format_bytes_human(total_bytes)
                                )))
                                .child(
                                    div()
                                        .text_color(p.text_secondary)
                                        .child("보관소와 인게임 슬롯(Demos)에서 함께 삭제됩니다."),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    div()
                                        .id("btn-batch-del-cancel")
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
                                                s.batch_delete_confirm_ids.clear();
                                                cx.notify();
                                            });
                                        }))
                                        .child("취소"),
                                )
                                .child(
                                    div()
                                        .id("btn-batch-del-confirm")
                                        .test_support()
                                        .px_3()
                                        .py_1p5()
                                        .bg(p.status_red)
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xFFFFFF))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.store.update(cx, |s, cx| {
                                                s.confirm_batch_delete();
                                                cx.notify();
                                            });
                                        }))
                                        .child(format!("{count}경기 삭제")),
                                ),
                        ),
                ),
        )
    }

    fn render_zero_kill_confirm_modal(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let p = palette();
        let store = self.store.read(cx);
        if !store.zero_kill_confirm_open {
            return None;
        }
        let targets = store.deletable_zero_kill_replays();
        let count = targets.len();
        let in_demos_count = targets.iter().filter(|r| r.is_in_active_demos).count();
        let total_bytes: u64 = targets.iter().map(|r| r.total_bytes).sum();
        let protected = store.protected_zero_kill_count();

        Some(
            div()
                .id("zero-kill-modal-backdrop")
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
                .child(
                    div()
                        .id("zero-kill-confirm-modal")
                        .test_support()
                        .occlude()
                        .flex()
                        .flex_col()
                        .w(px(420.0))
                        .bg(p.bg_panel)
                        .border_1()
                        .border_color(p.status_red)
                        .p_4()
                        .gap_3()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.status_red)
                                .child(ui_icon(IconName::Trash, 15.0, p.status_red))
                                .child("0킬 리플레이 일괄 삭제"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .p_3()
                                .bg(p.bg_deep)
                                .border_1()
                                .border_color(p.border_subtle)
                                .text_xs()
                                .child(div().text_color(p.text_primary).child(format!(
                                    "삭제 대상: {count}경기 ({} · 인게임 슬롯 {in_demos_count}건 포함)",
                                    format_bytes_human(total_bytes)
                                )))
                                .child(
                                    div()
                                        .text_color(p.text_secondary)
                                        .child("보관소와 인게임 슬롯(Demos)에서 함께 삭제됩니다."),
                                )
                                .child(div().text_color(p.text_muted).child(if protected > 0 {
                                    format!("즐겨찾기·녹화 대기 {protected}건은 자동 보호됩니다.")
                                } else {
                                    "즐겨찾기·녹화 대기 경기는 자동 보호됩니다.".to_string()
                                })),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    div()
                                        .id("btn-zero-kill-cancel")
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
                                                s.zero_kill_confirm_open = false;
                                                cx.notify();
                                            });
                                        }))
                                        .child("취소"),
                                )
                                .child(
                                    div()
                                        .id("btn-zero-kill-confirm")
                                        .test_support()
                                        .px_3()
                                        .py_1p5()
                                        .bg(p.status_red)
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xFFFFFF))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.store.update(cx, |s, cx| {
                                                s.confirm_delete_zero_kill_replays();
                                                cx.notify();
                                            });
                                        }))
                                        .child(format!("{count}건 삭제")),
                                ),
                        ),
                ),
        )
    }

    fn render_experimental_confirm_modal(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let p = palette();
        let target_id = self.store.read(cx).experimental_confirm_match_id.clone()?;
        let confirm_id = target_id.clone();

        Some(
            div()
                .id("experimental-modal-backdrop")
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
                .child(
                    div()
                        .id("experimental-confirm-modal")
                        .occlude()
                        .flex()
                        .flex_col()
                        .w(px(420.0))
                        .bg(p.bg_panel)
                        .border_1()
                        .border_color(p.accent_amber_border)
                        .p_4()
                        .gap_3()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(p.accent_amber)
                                .child("격리 실험 적재"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_secondary)
                                .child("구 패치 경기입니다. 원본은 유지하고 Demos 사본 헤더만 맞춰 적재합니다."),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .pt_1()
                                .child(
                                    div()
                                        .id("btn-exp-cancel")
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
                                                s.experimental_confirm_match_id = None;
                                                cx.notify();
                                            });
                                        }))
                                        .child("취소"),
                                )
                                .child(
                                    div()
                                        .id("btn-exp-confirm")
                                        .px_3()
                                        .py_1p5()
                                        .bg(p.accent_amber)
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0x111111))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let id = confirm_id.clone();
                                            this.store.update(cx, |s, cx| {
                                                s.experimental_confirm_match_id = None;
                                                s.send_cmd(DaemonCommand::RestoreExperimental {
                                                    match_id: id,
                                                });
                                                cx.notify();
                                            });
                                        }))
                                        .child("적재"),
                                ),
                        ),
                ),
        )
    }

    fn render_toasts(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let p = palette();
        let toasts = self.store.read(cx).toasts.clone();
        if toasts.is_empty() {
            return None;
        }
        let now = std::time::Instant::now();
        let mut stack = div()
            .absolute()
            .right_4()
            .bottom_10()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(340.0));

        for (idx, t) in toasts.into_iter().enumerate() {
            let alpha = t.opacity(now);
            if alpha <= 0.01 {
                continue;
            }
            let remaining = t.remaining_ratio(now);
            let accent = match t.level {
                ToastLevel::Success => p.status_green,
                ToastLevel::Warning => p.accent_amber,
                ToastLevel::Error => p.status_red,
                ToastLevel::Info => p.accent_blue_text,
            };
            let tid = t.id.clone();
            stack = stack.child(
                div()
                    .id(("toast", idx))
                    .flex()
                    .flex_col()
                    .bg(p.bg_elevated)
                    .border_1()
                    .border_color(accent)
                    .shadow_md()
                    .opacity(alpha)
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap_2()
                            .p_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(accent)
                                            .child(t.title),
                                    )
                                    .child(
                                        div().text_xs().text_color(p.text_primary).child(t.message),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("toast-close", idx))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let id = tid.clone();
                                        this.store.update(cx, |s, cx| {
                                            s.dismiss_toast(&id);
                                            cx.notify();
                                        });
                                    }))
                                    .child(ui_icon(IconName::X, 13.0, p.text_muted)),
                            ),
                    )
                    .child(
                        div()
                            .h(px(2.0))
                            .w_full()
                            .bg(p.bg_deep)
                            .child(div().h_full().w(relative(remaining)).bg(accent)),
                    ),
            );
        }
        Some(stack)
    }
}

impl Render for MainAppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let store = self.store.read(cx);
        let is_recovery_view = store.filter == SidebarFilter::DeletedRecovery;
        let is_portable = store.snapshot.app_mode == replay_vault::AppMode::Portable;

        div()
            .id("main-app-root")
            .test_support()
            .font_family(APP_FONT_FAMILY)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(p.bg_deep)
            .text_color(p.text_primary)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.control
                    && event.keystroke.key.eq_ignore_ascii_case("k")
                {
                    let handle = this.search_input.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                } else if event.keystroke.key.eq_ignore_ascii_case("escape") {
                    this.store.update(cx, |s, cx| {
                        let changed = s.account_menu_open
                            || s.context_menu.is_some()
                            || s.settings_modal_open
                            || s.swap_drawer_open
                            || s.zero_kill_confirm_open
                            || !s.batch_delete_confirm_ids.is_empty()
                            || s.experimental_confirm_match_id.is_some();
                        s.account_menu_open = false;
                        s.context_menu = None;
                        s.settings_modal_open = false;
                        s.swap_drawer_open = false;
                        s.zero_kill_confirm_open = false;
                        s.batch_delete_confirm_ids.clear();
                        s.experimental_confirm_match_id = None;
                        if changed {
                            cx.notify();
                        }
                    });
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let dropped = paths.paths().to_vec();
                this.store.update(cx, |s, cx| {
                    s.handle_dropped_paths(&dropped);
                    cx.notify();
                });
            }))
            .child(
                TitleBar::new().child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(img(self.app_icon.clone()).size(px(16.0)))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text_primary)
                                .child(if is_portable {
                                    "PUBG 리플레이 매니저 [USB]"
                                } else {
                                    "PUBG 리플레이 매니저"
                                }),
                        ),
                ),
            )
            .child(header_bar::render_header_bar(self, cx))
            .child(if is_recovery_view {
                div()
                    .flex()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .child(sidebar::render_sidebar(self, cx))
                    .child(recovery_view::render_recovery_view(self, cx))
            } else {
                div()
                    .flex()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .child(sidebar::render_sidebar(self, cx))
                    .child(match_table::render_match_table(self, cx))
                    .child(inspector_panel::render_inspector_panel(self, cx))
            })
            .child(status_bar::render_status_bar(self, cx))
            .children(self.render_account_dropdown_overlay(cx))
            .children(self.render_row_context_menu_overlay(window, cx))
            .children(swap_drawer::render_swap_drawer(self, cx))
            .children(settings_modal::render_settings_modal(self, cx))
            .children(self.render_zero_kill_confirm_modal(cx))
            .children(self.render_batch_delete_confirm_modal(cx))
            .children(self.render_experimental_confirm_modal(cx))
            .children(self.render_toasts(cx))
    }
}

fn context_menu_item(
    id: &'static str,
    icon: IconName,
    label: String,
    color: Hsla,
    danger: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = palette();
    div()
        .id(id)
        .test_support()
        .flex()
        .items_center()
        .gap_2()
        .h(px(30.0))
        .px_3()
        .text_xs()
        .text_color(color)
        .cursor_pointer()
        .hover(move |s| {
            if danger {
                s.bg(rgb(0x361618)).text_color(rgb(0xFCA5A5))
            } else {
                s.bg(p.bg_hover)
            }
        })
        .on_click(on_click)
        .child(ui_icon(icon, 13.0, color))
        .child(label)
}
