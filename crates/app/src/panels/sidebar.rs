use gpui_kit::component::{
    Sizable as _, WindowExt as _,
    button::Button,
    input::{Input, InputEvent, InputState},
    link::Link,
    list::ListItem,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    tree::{Tree, TreeEntry, TreeEvent, TreeItem, TreeState},
};
use gpui_kit::gpui::*;
use gpui_kit::prelude::FluentBuilder as _;
use scholarfs_core::models::GroupKind;
use std::collections::HashSet;

use crate::state::{DraggedItemIds, LibraryEvent, LibraryState, NavFilter};

use super::settings::open_settings;

const SECTION_SUBJECTS: &str = "__section_subjects";
const SECTION_GROUPS: &str = "__section_groups";
const SECTION_TAGS: &str = "__section_tags";
/// 标签节点的树 ID 前缀，避免与分组 ID 冲突
const TAG_NODE_PREFIX: &str = "tag:";
const DOCS_URL: &str = "https://gitee.com/xingcailiu/scholarfs/blob/master/README.md";
const GITEE_URL: &str = "https://gitee.com/xingcailiu/scholarfs";

/// 左栏：智能视图 + 学科分类树 + 自定义分组树
pub struct SidebarPanel {
    library: Entity<LibraryState>,
    tree: Entity<TreeState>,
    renaming: Option<RenameState>,
    /// 被用户收起的节点（分组或分区），标签分区默认收起
    collapsed: HashSet<String>,
    update_state: UpdateState,
    _rename_sub: Option<Subscription>,
    _library_sub: Subscription,
    _tree_sub: Subscription,
}

/// 帮助菜单中「检查更新」的状态
#[derive(Clone)]
enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
        url: String,
    },
    Failed {
        message: String,
    },
}

#[derive(Clone)]
struct RenameState {
    group_id: SharedString,
    input: Entity<InputState>,
}

impl SidebarPanel {
    pub fn new(library: Entity<LibraryState>, cx: &mut Context<Self>) -> Self {
        // 关键词会自动成为标签，数量可能很多，标签分区默认收起
        let collapsed: HashSet<String> = HashSet::from([SECTION_TAGS.to_string()]);
        let items = build_tree_items(&library.read(cx), &collapsed);
        let tree = cx.new(|cx| TreeState::new(cx).items(items));

        let library_events = cx.subscribe(&library, |this, _, event: &LibraryEvent, cx| {
            if matches!(
                event,
                LibraryEvent::GroupsChanged | LibraryEvent::TagsChanged
            ) {
                this.rebuild_tree(cx);
            }
            cx.notify();
        });

        // 点击行时 gpui-base 会自行展开/收起，这里同步折叠集合，避免刷新后被重置
        let tree_events = cx.subscribe(&tree, |this, _, event: &TreeEvent, cx| {
            match event {
                TreeEvent::Expanded(id) => {
                    this.collapsed.remove(id.as_ref());
                }
                TreeEvent::Collapsed(id) => {
                    this.collapsed.insert(id.to_string());
                }
            }
            cx.notify();
        });

        let mut panel = Self {
            library,
            tree,
            renaming: None,
            collapsed,
            update_state: UpdateState::Idle,
            _rename_sub: None,
            _library_sub: library_events,
            _tree_sub: tree_events,
        };
        // 启动时静默查询 Gitee 发布页，有新版本会在帮助菜单中加粗提示
        panel.check_updates(cx);
        panel
    }

    fn check_updates(&mut self, cx: &mut Context<Self>) {
        if matches!(self.update_state, UpdateState::Checking) {
            return;
        }
        self.update_state = UpdateState::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async {
                    scholarfs_core::update::check_latest_release(env!("CARGO_PKG_VERSION"))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_update_result(result, cx);
            });
        })
        .detach();
    }

    /// 用户主动点击「检查更新」：检查完成后弹窗展示已是最新或有新版本
    fn check_updates_manually(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.update_state, UpdateState::Checking) {
            return;
        }
        self.update_state = UpdateState::Checking;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async {
                    scholarfs_core::update::check_latest_release(env!("CARGO_PKG_VERSION"))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.apply_update_result(result, cx);
                let state = this.update_state.clone();
                open_update_result_dialog(window, cx, &state);
            });
        })
        .detach();
    }

    fn apply_update_result(
        &mut self,
        result: anyhow::Result<Option<scholarfs_core::update::ReleaseInfo>>,
        cx: &mut Context<Self>,
    ) {
        self.update_state = match result {
            Ok(Some(info)) => UpdateState::Available {
                version: info.version,
                url: info.url,
            },
            Ok(None) => UpdateState::UpToDate,
            Err(err) => UpdateState::Failed {
                message: err.to_string(),
            },
        };
        cx.notify();
    }

    fn rebuild_tree(&mut self, cx: &mut Context<Self>) {
        let items = build_tree_items(&self.library.read(cx), &self.collapsed);
        let selected = self.library.read(cx).filter_tree_id();
        self.tree.update(cx, |tree, cx| {
            tree.set_items(items, cx);
            let index = selected.and_then(|id| tree.index_of(&id));
            tree.set_selected_index(index, cx);
        });
    }

    /// 展开/收起一个节点（➕ / ➖ 按钮）
    fn toggle_group(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        self.rebuild_tree(cx);
    }

    fn begin_rename(
        &mut self,
        group_id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current_name));
        let events = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, _window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let name = input.read(cx).value().to_string();
                    this.commit_rename(name, cx);
                }
                InputEvent::Blur => {
                    if this.renaming.is_some() {
                        this.renaming = None;
                        cx.notify();
                    }
                }
                _ => {}
            },
        );

        input.update(cx, |state, cx| state.focus(window, cx));
        self._rename_sub = Some(events);
        self.renaming = Some(RenameState {
            group_id: SharedString::from(group_id),
            input,
        });
        cx.notify();
    }

    fn commit_rename(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(rename) = self.renaming.take() else {
            return;
        };
        let name = name.trim().to_string();
        if !name.is_empty() {
            let group_id = rename.group_id.to_string();
            self.library
                .update(cx, |state, cx| state.rename_group(&group_id, &name, cx));
        }
        cx.notify();
    }
}

impl Render for SidebarPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (library_name, item_count, uncategorized, analyzed, active, group_count) = {
            let state = self.library.read(cx);
            (
                state.store.config.library_name.clone(),
                state.item_count(),
                state.uncategorized_count(),
                state.analyzed_count(),
                state.filter.clone(),
                state.store.groups.len(),
            )
        };

        let sidebar = cx.entity();
        let library = self.library.clone();
        let settings_library = self.library.clone();
        let renaming = self.renaming.clone();
        let menu_library = self.library.clone();
        let menu_sidebar = cx.entity();
        let update_state = self.update_state.clone();
        let help_panel = cx.entity().downgrade();
        // 有子节点的分组才显示 +/-；同时把当前折叠集合带进渲染闭包
        let parent_ids: HashSet<String> = self
            .library
            .read(cx)
            .store
            .groups
            .values()
            .filter_map(|group| group.parent_id.clone())
            .collect();
        let collapsed = self.collapsed.clone();

        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .border_r_1()
            .border_color(rgb(0xe2e2e5))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .h(px(40.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(library_name),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x8a8a90))
                            .child(format!("{item_count} 条 · {group_count} 个分组")),
                    ),
            )
            .child(nav_row(
                self.library.clone(),
                NavFilter::All,
                "全部条目",
                item_count,
                active == NavFilter::All,
                "nav-all",
            ))
            .child(nav_row(
                self.library.clone(),
                NavFilter::Uncategorized,
                "未分类",
                uncategorized,
                active == NavFilter::Uncategorized,
                "nav-uncategorized",
            ))
            .child(nav_row(
                self.library.clone(),
                NavFilter::Analyzed,
                "AI 已解析",
                analyzed,
                active == NavFilter::Analyzed,
                "nav-analyzed",
            ))
            .child(section_divider())
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        Tree::new(&self.tree, move |_ix, entry, _selected, _window, cx| {
                            render_tree_row(
                                entry,
                                &library,
                                &renaming,
                                &sidebar,
                                &parent_ids,
                                &collapsed,
                                cx,
                            )
                        })
                        .context_menu(move |_ix, entry, menu, _window, cx| {
                            build_tree_context_menu(menu, entry, &menu_library, &menu_sidebar, cx)
                        }),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .pt_1()
                    .border_t_1()
                    .border_color(rgb(0xe2e2e5))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div().flex_1().min_w_0().child(
                                    Button::new("sidebar-settings-button")
                                        .small()
                                        .w_full()
                                        .label("设置")
                                        .on_click(move |_, window, cx| {
                                            open_settings(settings_library.clone(), window, cx);
                                        }),
                                ),
                            )
                            .child(
                                Button::new("sidebar-help-button")
                                    .small()
                                    .label("帮助")
                                    .dropdown_caret(true)
                                    .dropdown_menu_with_anchor(
                                        Anchor::BottomLeft,
                                        move |menu, _window, _cx| {
                                            let update_item = build_update_menu_item(
                                                update_state.clone(),
                                                help_panel.clone(),
                                            );
                                            menu.item(
                                                PopupMenuItem::new("文档").on_click(|_, _, cx| {
                                                    cx.open_url(DOCS_URL);
                                                }),
                                            )
                                            .item(update_item)
                                            .separator()
                                            .item(
                                                PopupMenuItem::new("关于").on_click(
                                                    |_, window, cx| {
                                                        open_about(window, cx);
                                                    },
                                                ),
                                            )
                                        },
                                    ),
                            ),
                    ),
            )
    }
}

/// 导航分类之间的浅色分割线，与面板边框保持同一视觉层级
fn section_divider() -> AnyElement {
    div()
        .h(px(1.0))
        .mx_3()
        .my_1()
        .flex_none()
        .bg(rgb(0xe2e2e5))
        .into_any_element()
}

fn nav_row(
    library: Entity<LibraryState>,
    filter: NavFilter,
    label: &'static str,
    count: usize,
    active: bool,
    id: &'static str,
) -> AnyElement {
    let target = filter;
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .h(px(30.0))
        .px_2()
        .rounded_md()
        .text_sm()
        .when(active, |this| this.bg(rgb(0xe7e7ec)))
        .on_click(move |_, _, cx| {
            library.update(cx, |state, cx| state.set_filter(target.clone(), cx));
        })
        .child(label)
        .child(
            div()
                .text_xs()
                .text_color(rgb(0x8a8a90))
                .child(count.to_string()),
        )
        .into_any_element()
}

fn render_tree_row(
    entry: &TreeEntry,
    library: &Entity<LibraryState>,
    renaming: &Option<RenameState>,
    sidebar: &Entity<SidebarPanel>,
    parent_ids: &HashSet<String>,
    collapsed: &HashSet<String>,
    cx: &mut App,
) -> ListItem {
    let id = entry.item().id.clone();
    let label = entry.item().label.clone();
    let depth = entry.depth();

    if id.as_ref() == SECTION_TAGS {
        let expanded = !collapsed.contains(id.as_ref());
        let toggle_id = id.to_string();
        return ListItem::new(ElementId::Name(id))
            .h(px(30.0))
            .child(
                div()
                    .w_full()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_1()
                    .border_t_1()
                    .border_color(rgb(0xe2e2e5))
                    .child(expand_indicator(sidebar, toggle_id, expanded))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .child(label),
                    ),
            );
    }

    // 标签节点：点击后中栏只显示该标签下的条目（关键词自动计入标签）
    if let Some(tag_key) = id.as_ref().strip_prefix(TAG_NODE_PREFIX) {
        let tag_key = tag_key.to_string();
        let count = library
            .read(cx)
            .store
            .tags
            .get(&tag_key)
            .map(|bucket| bucket.item_ids.len())
            .unwrap_or(0);
        let click_library = library.clone();
        let filter = NavFilter::Tag(tag_key.clone());
        return ListItem::new(ElementId::Name(id))
            .h(px(28.0))
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!("tag-{tag_key}"))))
                    .w_full()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl(px(6.0 + depth as f32 * 12.0))
                    .overflow_hidden()
                    .on_click(move |_, _, cx| {
                        click_library
                            .update(cx, |state, cx| state.set_filter(filter.clone(), cx));
                    })
                    .child(expand_spacer())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_sm()
                            .child(label),
                    )
                    .child(
                        div()
                            .ml_auto()
                            .text_xs()
                            .text_color(rgb(0x8a8a90))
                            .child(count.to_string()),
                    ),
            );
    }
    if id.as_ref() == SECTION_SUBJECTS || id.as_ref() == SECTION_GROUPS {
        let kind = if id.as_ref() == SECTION_SUBJECTS {
            GroupKind::Subject
        } else {
            GroupKind::Collection
        };
        let add_library = library.clone();
        let add_sidebar = sidebar.clone();
        let add_id = id.clone();
        let expanded = !collapsed.contains(id.as_ref());
        // 学科分类紧跟工具栏，不需要额外分割线；自定义分组与标签分区之间加线
        let divider = id.as_ref() != SECTION_SUBJECTS;

        return ListItem::new(ElementId::Name(id.clone()))
            .h(px(30.0))
            .child(
                div()
                    .w_full()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(divider, |this| {
                        this.border_t_1().border_color(rgb(0xe2e2e5))
                    })
                    .child(expand_indicator(sidebar, id.to_string(), expanded))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .child(label),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "add-{add_id}"
                            ))))
                            .px_2()
                            .rounded_md()
                            .text_color(rgb(0x6b6b70))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                let (group_id, name) = add_library
                                    .update(cx, |state, cx| state.create_group(kind, None, cx));
                                add_sidebar.update(cx, |panel, cx| {
                                    panel.begin_rename(group_id, name, window, cx)
                                });
                            })
                            .child("➕"),
                    ),
            );
    }

    let group_id = id.to_string();
    let count = library
        .read(cx)
        .group(&group_id)
        .map(|group| group.item_ids.len())
        .unwrap_or(0);
    let has_children = parent_ids.contains(&group_id);
    let expanded = !collapsed.contains(&group_id);

    if let Some(rename) = renaming
        .as_ref()
        .filter(|rename| rename.group_id == id)
    {
        let input = rename.input.clone();
        return ListItem::new(ElementId::Name(id))
            .h(px(32.0))
            .child(
                div()
                    .w_full()
                    .pl(px(6.0 + depth as f32 * 12.0))
                    .child(Input::new(&input).small()),
            );
    }

    let click_library = library.clone();
    let drop_library = library.clone();
    let filter = NavFilter::Group(group_id.clone());
    let drop_group_id = group_id.clone();

    ListItem::new(ElementId::Name(id))
        .h(px(28.0))
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "group-{group_id}"
                ))))
                .w_full()
                .h_full()
                .flex()
                .items_center()
                .gap_2()
                .pl(px(6.0 + depth as f32 * 12.0))
                .overflow_hidden()
                .on_click(move |_, _, cx| {
                    click_library
                        .update(cx, |state, cx| state.set_filter(filter.clone(), cx));
                })
                .on_drop(move |drag: &DraggedItemIds, _window, cx| {
                    drop_library.update(cx, |state, cx| {
                        state.add_items_to_group(&drop_group_id, &drag.0, cx)
                    });
                })
                .child(if has_children {
                    expand_indicator(sidebar, group_id.clone(), expanded)
                } else {
                    expand_spacer()
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_sm()
                        .child(label),
                )
                .child(
                    div()
                        .ml_auto()
                        .text_xs()
                        .text_color(rgb(0x8a8a90))
                        .child(count.to_string()),
                ),
        )
}

/// 折叠指示器：有子节点时显示 ➕ / ➖，点击只切换展开状态，不改变当前筛选
fn expand_indicator(
    sidebar: &Entity<SidebarPanel>,
    node_id: String,
    expanded: bool,
) -> AnyElement {
    let toggle_id = SharedString::from(format!("toggle-{node_id}"));
    let sidebar = sidebar.clone();
    div()
        .id(ElementId::Name(toggle_id))
        .w(px(14.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .text_xs()
        .text_color(rgb(0x6b6b70))
        .cursor_pointer()
        .hover(|this| this.bg(rgb(0xe7e7ec)))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let node_id = node_id.clone();
            sidebar.update(cx, |panel, cx| panel.toggle_group(node_id, cx));
        })
        .child(if expanded { "➖" } else { "➕" })
        .into_any_element()
}

/// 没有子节点时留出同宽占位，保证同层文字左对齐
fn expand_spacer() -> AnyElement {
    div().w(px(14.0)).flex_none().into_any_element()
}

fn build_tree_context_menu(
    menu: PopupMenu,
    entry: &TreeEntry,
    library: &Entity<LibraryState>,
    sidebar: &Entity<SidebarPanel>,
    cx: &App,
) -> PopupMenu {
    let id = entry.item().id.to_string();

    if id == SECTION_SUBJECTS || id == SECTION_GROUPS {
        let kind = if id == SECTION_SUBJECTS {
            GroupKind::Subject
        } else {
            GroupKind::Collection
        };
        let label = match kind {
            GroupKind::Subject => "新建学科",
            GroupKind::Collection => "新建分组",
        };
        let add_library = library.clone();
        let add_sidebar = sidebar.clone();

        return menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
            let (group_id, name) =
                add_library.update(cx, |state, cx| state.create_group(kind, None, cx));
            add_sidebar.update(cx, |panel, cx| {
                panel.begin_rename(group_id, name, window, cx)
            });
        }));
    }

    let Some(group) = library.read(cx).group(&id).cloned() else {
        return menu;
    };

    let (new_label, delete_label) = match group.kind {
        GroupKind::Subject => ("新建子学科", "删除学科"),
        GroupKind::Collection => ("新建子分组", "删除分组"),
    };

    let add_library = library.clone();
    let add_sidebar = sidebar.clone();
    let parent_id = group.id.clone();
    let kind = group.kind;
    let menu = menu.item(PopupMenuItem::new(new_label).on_click(move |_, window, cx| {
        let (group_id, name) = add_library.update(cx, |state, cx| {
            state.create_group(kind, Some(parent_id.clone()), cx)
        });
        add_sidebar.update(cx, |panel, cx| {
            panel.begin_rename(group_id, name, window, cx)
        });
    }));

    let rename_sidebar = sidebar.clone();
    let rename_id = group.id.clone();
    let current_name = group.name.clone();
    let menu = menu.item(PopupMenuItem::new("重命名").on_click(move |_, window, cx| {
        rename_sidebar.update(cx, |panel, cx| {
            panel.begin_rename(rename_id.clone(), current_name.clone(), window, cx)
        });
    }));

    let delete_library = library.clone();
    let delete_id = group.id.clone();
    menu.separator()
        .item(PopupMenuItem::new(delete_label).on_click(move |_, _, cx| {
            delete_library.update(cx, |state, cx| state.delete_group(&delete_id, cx));
        }))
}

/// 帮助菜单中的「检查更新」项：有新版本时加粗并显示版本号，点击弹出检查结果对话框
fn build_update_menu_item(
    state: UpdateState,
    panel: WeakEntity<SidebarPanel>,
) -> PopupMenuItem {
    match state {
        UpdateState::Available { version, url } => {
            let label = format!("检查更新（发现新版本 v{version}）");
            let state = UpdateState::Available { version, url };
            PopupMenuItem::element(move |_, _| {
                div().font_weight(FontWeight::BOLD).child(label.clone())
            })
            .accessibility_label("发现新版本")
            .on_click(move |_, window, cx| {
                open_update_result_dialog(window, cx, &state);
            })
        }
        UpdateState::Checking => PopupMenuItem::new("检查更新中…").disabled(true),
        UpdateState::UpToDate => {
            PopupMenuItem::new("检查更新").on_click(move |_, window, cx| {
                let _ = panel.update(cx, |this, cx| {
                    this.check_updates_manually(window, cx)
                });
            })
        }
        UpdateState::Failed { message } => {
            let label = format!("检查更新（失败：{message}，点击重试）");
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                let _ = panel.update(cx, |this, cx| {
                    this.check_updates_manually(window, cx)
                });
            })
        }
        UpdateState::Idle => {
            PopupMenuItem::new("检查更新").on_click(move |_, window, cx| {
                let _ = panel.update(cx, |this, cx| {
                    this.check_updates_manually(window, cx)
                });
            })
        }
    }
}

/// 展示手动检查更新结果：已是最新、发现新版本或检查失败
fn open_update_result_dialog(window: &mut Window, cx: &mut App, state: &UpdateState) {
    let current = env!("CARGO_PKG_VERSION");
    match state {
        UpdateState::UpToDate => {
            window.open_alert_dialog(cx, move |dialog, _, _| {
                dialog
                    .title("检查更新")
                    .description(SharedString::from(format!(
                        "当前已是最新版本 v{current}。"
                    )))
                    .centered()
                    .close_button(true)
                    .ok_text("确定")
            });
        }
        UpdateState::Available { version, url } => {
            let version = version.clone();
            let url = url.clone();
            window.open_alert_dialog(cx, move |dialog, _, _| {
                let download_url = url.clone();
                dialog
                    .title("发现新版本")
                    .description(SharedString::from(format!(
                        "当前版本 v{current}，最新版本 v{version}。"
                    )))
                    .centered()
                    .close_button(true)
                    .show_cancel(true)
                    .cancel_text("关闭")
                    .ok_text("前往下载")
                    .on_ok(move |_, _, cx| {
                        cx.open_url(&download_url);
                        true
                    })
            });
        }
        UpdateState::Failed { message } => {
            let message = message.clone();
            window.open_alert_dialog(cx, move |dialog, _, _| {
                dialog
                    .title("检查更新失败")
                    .description(SharedString::from(message.clone()))
                    .centered()
                    .close_button(true)
                    .ok_text("确定")
            });
        }
        UpdateState::Idle | UpdateState::Checking => {}
    }
}

/// 帮助 → 关于：展示软件名称、版本、许可、版权、作者与仓库链接
fn open_about(window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let info_row = |label: &'static str, value: SharedString| {
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .w(px(56.0))
                        .flex_none()
                        .text_color(rgb(0x6b6b70))
                        .child(label),
                )
                .child(value)
        };
        dialog
            .title("关于")
            .width(px(460.0))
            .centered()
            .close_button(true)
            .ok_text("确定")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .text_size(px(18.0))
                            .font_weight(FontWeight::BOLD)
                            .child("索栈 ScholarFS"),
                    )
                    .child(info_row("版本", env!("CARGO_PKG_VERSION").into()))
                    .child(info_row(
                        "许可",
                        "木兰宽松许可证，第2版（Mulan PSL v2）".into(),
                    ))
                    .child(info_row("版权", "Copyright © 2026 Xingcai Liu".into()))
                    .child(info_row("作者", "Xingcai Liu".into()))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(56.0))
                                    .flex_none()
                                    .text_color(rgb(0x6b6b70))
                                    .child("Gitee"),
                            )
                            .child(
                                Link::new("about-gitee-link")
                                    .href(GITEE_URL)
                                    .child(GITEE_URL),
                            ),
                    ),
            )
    });
}

fn build_tree_items(state: &LibraryState, collapsed: &HashSet<String>) -> Vec<TreeItem> {
    let subject_count = state
        .store
        .groups
        .values()
        .filter(|group| group.kind == GroupKind::Subject)
        .count();
    let collection_count = state
        .store
        .groups
        .values()
        .filter(|group| group.kind == GroupKind::Collection)
        .count();
    let tags = state.store.tag_summary();

    vec![
        TreeItem::new(SECTION_SUBJECTS, format!("学科分类 ({subject_count})"))
            .expanded(!collapsed.contains(SECTION_SUBJECTS))
            .children(build_group_items(state, GroupKind::Subject, None, collapsed)),
        TreeItem::new(SECTION_GROUPS, format!("自定义分组 ({collection_count})"))
            .expanded(!collapsed.contains(SECTION_GROUPS))
            .children(build_group_items(
                state,
                GroupKind::Collection,
                None,
                collapsed,
            )),
        TreeItem::new(SECTION_TAGS, format!("标签 ({})", tags.len()))
            .expanded(!collapsed.contains(SECTION_TAGS))
            .children(
                tags.into_iter()
                    .map(|tag| {
                        TreeItem::new(
                            format!("{TAG_NODE_PREFIX}{}", tag.key),
                            tag.display,
                        )
                    })
                    .collect::<Vec<TreeItem>>(),
            ),
    ]
}

fn build_group_items(
    state: &LibraryState,
    kind: GroupKind,
    parent_id: Option<&str>,
    collapsed: &HashSet<String>,
) -> Vec<TreeItem> {
    let mut groups: Vec<_> = state
        .store
        .groups
        .values()
        .filter(|group| group.kind == kind && group.parent_id.as_deref() == parent_id)
        .collect();
    groups.sort_by(|left, right| left.name.cmp(&right.name));

    groups
        .into_iter()
        .map(|group| {
            TreeItem::new(group.id.clone(), group.name.clone())
                .expanded(!collapsed.contains(&group.id))
                .children(build_group_items(
                    state,
                    kind,
                    Some(&group.id),
                    collapsed,
                ))
        })
        .collect()
}
