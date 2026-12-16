use gpui_kit::component::{
    ActiveTheme as _, IndexPath, Sizable as _, WindowExt as _,
    button::Button,
    checkbox::Checkbox,
    input::{Input, InputState},
    searchable_list::{SearchableListItem, SearchableVec},
    select::{Select, SelectState},
    switch::Switch,
    tab::{Tab, TabBar},
};
use gpui_kit::gpui::*;
use gpui_kit::prelude::FluentBuilder as _;
use scholarfs_core::citation::DEFAULT_STYLE_KEY;
use scholarfs_core::config::{
    LibraryConfig, ViewConfig, default_sort_ascending, default_sort_column,
    default_visible_columns,
};
use std::collections::HashSet;
use std::path::PathBuf;

use super::table::TABLE_COLUMNS;
use crate::state::{AUTO_PDF_EXTRACT_LIMIT, LibraryState};

/// 每次打开都从当前库创建独立草稿，取消或关闭时直接丢弃。
pub fn open_settings(library: Entity<LibraryState>, window: &mut Window, cx: &mut App) {
    let panel = cx.new(|cx| SettingsPanel::new(library, window, cx));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let panel = panel.clone();
        dialog
            .title("设置")
            .width(px(560.0))
            .centered()
            .close_button(true)
            .child(panel.clone())
            .show_cancel(true)
            .cancel_text("取消")
            .ok_text("保存")
            .on_ok(move |_, _, cx| panel.update(cx, |panel, cx| panel.save(cx)))
    });
}

/// 设置弹窗内的三个分面板
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Library,
    Citation,
    View,
}

/// 下拉框候选项：稳定配置键与显示名分离
#[derive(Clone)]
struct ChoiceItem {
    key: SharedString,
    label: SharedString,
}

impl SearchableListItem for ChoiceItem {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &SharedString {
        &self.key
    }
}

type ChoiceSelect = Entity<SelectState<SearchableVec<ChoiceItem>>>;

struct SettingsPanel {
    library: Entity<LibraryState>,
    tab: SettingsTab,
    name: Entity<InputState>,
    storage: Entity<InputState>,
    auto_extract: bool,
    format: ChoiceSelect,
    styles_path: PathBuf,
    styles_error: Option<SharedString>,
    visible_columns: HashSet<String>,
    sort_column: ChoiceSelect,
    sort_direction: ChoiceSelect,
    error: Option<SharedString>,
}

impl SettingsPanel {
    fn new(library: Entity<LibraryState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = library.read(cx).store.config.clone();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("文献库名称")
                .default_value(config.library_name)
        });
        let storage = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("相对文献库的路径或绝对路径")
                .default_value(config.storage_root.display().to_string())
        });
        let (items, selected, styles_path, styles_error) =
            Self::citation_format_items(&library, cx);
        let format = cx.new(|cx| {
            SelectState::new(SearchableVec::new(items), selected, window, cx)
        });
        let sort_items = Self::sort_column_items();
        let sort_key = if sort_items
            .iter()
            .any(|item| item.key.as_ref() == config.view.sort_column)
        {
            config.view.sort_column.as_str()
        } else {
            "year"
        };
        let sort_selected = sort_items
            .iter()
            .position(|item| item.key.as_ref() == sort_key)
            .map(IndexPath::new);
        let sort_column = cx.new(|cx| {
            SelectState::new(SearchableVec::new(sort_items), sort_selected, window, cx)
        });
        let direction_items = Self::sort_direction_items();
        let direction_key = if config.view.sort_ascending { "asc" } else { "desc" };
        let direction_selected = direction_items
            .iter()
            .position(|item| item.key.as_ref() == direction_key)
            .map(IndexPath::new);
        let sort_direction = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(direction_items),
                direction_selected,
                window,
                cx,
            )
        });
        let mut visible_columns: HashSet<String> = config
            .view
            .visible_columns
            .into_iter()
            .filter(|key| TABLE_COLUMNS.iter().any(|(col, _)| col == key))
            .collect();
        if visible_columns.is_empty() {
            visible_columns = default_visible_columns().into_iter().collect();
        }
        Self {
            name,
            storage,
            auto_extract: config.auto_extract_pdf_text,
            format,
            styles_path,
            styles_error,
            visible_columns,
            sort_column,
            sort_direction,
            library,
            tab: SettingsTab::Library,
            error: None,
        }
    }

    fn set_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let tab = match index {
            1 => SettingsTab::Citation,
            2 => SettingsTab::View,
            _ => SettingsTab::Library,
        };
        if tab != self.tab {
            self.tab = tab;
            cx.notify();
        }
    }

    /// 读取当前格式列表与选中项，供新建或重新加载下拉框使用
    fn citation_format_items(
        library: &Entity<LibraryState>,
        cx: &App,
    ) -> (
        Vec<ChoiceItem>,
        Option<IndexPath>,
        PathBuf,
        Option<SharedString>,
    ) {
        let state = library.read(cx);
        let items = state
            .store
            .citation_styles()
            .iter()
            .map(|style| ChoiceItem {
                key: style.key.clone().into(),
                label: style.label.clone().into(),
            })
            .collect::<Vec<_>>();
        let current = state.store.default_citation_style().key;
        let selected = items
            .iter()
            .position(|item| item.key.as_ref() == current)
            .map(IndexPath::new);
        (
            items,
            selected,
            state.store.paths.citation_styles_file.clone(),
            state
                .store
                .citation_styles_error()
                .map(|err| SharedString::from(err.to_string())),
        )
    }

    fn sort_column_items() -> Vec<ChoiceItem> {
        TABLE_COLUMNS
            .iter()
            .map(|(key, label)| ChoiceItem {
                key: (*key).into(),
                label: (*label).into(),
            })
            .collect()
    }

    fn sort_direction_items() -> Vec<ChoiceItem> {
        vec![
            ChoiceItem {
                key: "desc".into(),
                label: "降序".into(),
            },
            ChoiceItem {
                key: "asc".into(),
                label: "升序".into(),
            },
        ]
    }

    fn rebuild_format_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (items, selected, styles_path, styles_error) =
            Self::citation_format_items(&self.library, cx);
        self.format =
            cx.new(|cx| SelectState::new(SearchableVec::new(items), selected, window, cx));
        self.styles_path = styles_path;
        self.styles_error = styles_error;
        cx.notify();
    }

    fn open_styles_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self
            .library
            .update(cx, |state, _| state.store.ensure_citation_styles_file());
        match result {
            Ok(path) => {
                let _ = self
                    .library
                    .update(cx, |state, _| state.store.reload_citation_styles());
                self.rebuild_format_select(window, cx);
                super::open_path(&path);
            }
            Err(err) => {
                self.error = Some(format!("创建引文格式文件失败：{err}").into());
                cx.notify();
            }
        }
    }

    fn reload_styles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self
            .library
            .update(cx, |state, _| state.store.reload_citation_styles())
        {
            Ok(()) => self.error = None,
            Err(err) => {
                self.error = Some(format!("重新加载引文格式失败：{err:#}").into());
            }
        }
        self.rebuild_format_select(window, cx);
    }

    fn pick_storage(&self, window: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let Some(folder) = rfd::AsyncFileDialog::new()
                .set_title("选择附件存储目录")
                .pick_folder()
                .await
            else {
                return Ok(());
            };
            this.update_in(cx, |this, window, cx| {
                this.storage.update(cx, |input, cx| {
                    input.set_value(folder.path().display().to_string(), window, cx);
                });
            })
        })
        .detach_and_log_err(cx);
    }

    fn toggle_column(&mut self, key: &str, checked: bool, cx: &mut Context<Self>) {
        if checked {
            self.visible_columns.insert(key.to_string());
        } else if self.visible_columns.len() > 1 {
            // 至少保留一列，避免中间栏变成空白表
            self.visible_columns.remove(key);
        }
        cx.notify();
    }

    fn reset_sort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let column = SharedString::from(default_sort_column());
        self.sort_column
            .update(cx, |state, cx| state.set_selected_value(&column, window, cx));
        let direction = SharedString::from(if default_sort_ascending() { "asc" } else { "desc" });
        self.sort_direction
            .update(cx, |state, cx| state.set_selected_value(&direction, window, cx));
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let format = self
            .format
            .read(cx)
            .selected_value()
            .map(|key| key.to_string())
            .unwrap_or_else(|| DEFAULT_STYLE_KEY.to_string());
        let mut visible_columns: Vec<String> = TABLE_COLUMNS
            .iter()
            .filter(|(key, _)| self.visible_columns.contains(*key))
            .map(|(key, _)| (*key).to_string())
            .collect();
        if visible_columns.is_empty() {
            visible_columns = default_visible_columns();
        }
        let sort_column = self
            .sort_column
            .read(cx)
            .selected_value()
            .map(|key| key.to_string())
            .filter(|key| TABLE_COLUMNS.iter().any(|(col, _)| col == key))
            .unwrap_or_else(default_sort_column);
        let sort_ascending = match self.sort_direction.read(cx).selected_value() {
            Some(value) if value.as_ref() == "asc" => true,
            Some(value) if value.as_ref() == "desc" => false,
            _ => default_sort_ascending(),
        };
        let config = LibraryConfig {
            library_name: self.name.read(cx).value().trim().to_string(),
            storage_root: self.storage.read(cx).value().trim().into(),
            auto_extract_pdf_text: self.auto_extract,
            default_citation_format: format,
            view: ViewConfig {
                visible_columns,
                sort_column,
                sort_ascending,
            },
        };
        match self
            .library
            .update(cx, |state, cx| state.save_config(config, cx))
        {
            Ok(()) => true,
            Err(err) => {
                self.error = Some(format!("保存失败，{err}").into());
                cx.notify();
                false
            }
        }
    }

    fn render_library_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let hint = || div().text_xs().text_color(cx.theme().muted_foreground);
        let field = || div().flex().flex_col().gap_2();
        let root = &self.library.read(cx).store.paths.root;

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                field()
                    .child("文献库名称")
                    .child(Input::new(&self.name).id("config-library-name").w_full())
                    .child(hint().child(format!("库目录  {}", root.display()))),
            )
            .child(
                field()
                    .child("附件存储目录")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(
                                Input::new(&self.storage).id("config-storage-root").w_full(),
                            ))
                            .child(Button::new("config-browse").label("浏览…").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.pick_storage(window, cx);
                                }),
                            )),
                    )
                    .child(hint().child(
                        "可填写相对库目录的路径或绝对路径。新附件存入此处，已有附件保留原位。",
                    )),
            )
            .child(
                field()
                    .child(
                        Switch::new("config-auto-extract")
                            .label("自动提取 PDF 全文")
                            .checked(self.auto_extract)
                            .on_change(cx.listener(|this, checked, _, cx| {
                                this.auto_extract = *checked;
                                cx.notify();
                            })),
                    )
                    .child(hint().child(format!(
                        "适用于拖入的 PDF 和单次导入不超过 {AUTO_PDF_EXTRACT_LIMIT} 条的文献。"
                    ))),
            )
            .into_any_element()
    }

    fn render_citation_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let hint = || div().text_xs().text_color(cx.theme().muted_foreground);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child("默认引文格式")
            .child(Select::new(&self.format).w_full())
            .child(hint().child("使用 Ctrl+Shift+C 或「操作」菜单复制引文时采用此格式。"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("open-citation-styles")
                            .small()
                            .label("打开样式文件")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_styles_file(window, cx);
                            })),
                    )
                    .child(
                        Button::new("reload-citation-styles")
                            .small()
                            .label("重新加载")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reload_styles(window, cx);
                            })),
                    ),
            )
            .child(hint().child(format!(
                "自定义格式保存在 {}；编辑保存后点击「重新加载」。",
                self.styles_path.display()
            )))
            .when_some(self.styles_error.clone(), |this, error| {
                this.child(div().text_color(cx.theme().danger).child(error))
            })
            .into_any_element()
    }

    fn render_view_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let hint = || div().text_xs().text_color(cx.theme().muted_foreground);
        let field = || div().flex().flex_col().gap_2();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                field()
                    .child("中间栏显示的列")
                    .child(
                        div().flex().flex_wrap().gap_2().children(
                            TABLE_COLUMNS.iter().map(|(key, label)| {
                                let checked = self.visible_columns.contains(*key);
                                let toggle_key = (*key).to_string();
                                Checkbox::new(ElementId::Name(SharedString::from(format!(
                                    "view-column-{key}"
                                ))))
                                .small()
                                .label(*label)
                                .checked(checked)
                                .on_change(cx.listener(move |this, checked, _, cx| {
                                    this.toggle_column(&toggle_key, *checked, cx);
                                }))
                            }),
                        ),
                    )
                    .child(hint().child("至少保留一列；隐藏「类型」列时，勾选框会显示在标题前。")),
            )
            .child(
                field()
                    .child("排序字段")
                    .child(Select::new(&self.sort_column).w_full()),
            )
            .child(
                field()
                    .child("排序方向")
                    .child(Select::new(&self.sort_direction).w_full()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(hint().child("排序立即作用于中间栏条目列表，保存后持久化。"))
                    .child(
                        Button::new("reset-default-sort")
                            .small()
                            .label("恢复默认排序")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.reset_sort(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

impl Render for SettingsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = match self.tab {
            SettingsTab::Library => 0,
            SettingsTab::Citation => 1,
            SettingsTab::View => 2,
        };
        let panel = cx.entity().downgrade();
        let content = match self.tab {
            SettingsTab::Library => self.render_library_tab(cx),
            SettingsTab::Citation => self.render_citation_tab(cx),
            SettingsTab::View => self.render_view_tab(cx),
        };

        div()
            .id("library-settings")
            .flex()
            .flex_col()
            .gap_4()
            .text_sm()
            .child(
                TabBar::new("settings-tabs")
                    .underline()
                    .selected_index(selected)
                    .on_click(move |index: &usize, _window, cx| {
                        let _ = panel.update(cx, |this, cx| this.set_tab(*index, cx));
                    })
                    .child(Tab::new().label("文献库设置"))
                    .child(Tab::new().label("引文设置"))
                    .child(Tab::new().label("视图")),
            )
            .child(content)
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_color(cx.theme().danger).child(error))
            })
    }
}
