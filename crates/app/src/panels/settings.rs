use gpui_kit::component::{
    ActiveTheme as _, IndexPath, Sizable as _, WindowExt as _,
    button::Button,
    input::{Input, InputState},
    searchable_list::{SearchableListItem, SearchableVec},
    select::{Select, SelectState},
    switch::Switch,
};
use gpui_kit::gpui::*;
use gpui_kit::prelude::FluentBuilder as _;
use scholarfs_core::citation::DEFAULT_STYLE_KEY;
use scholarfs_core::config::LibraryConfig;
use std::path::PathBuf;

use crate::state::{AUTO_PDF_EXTRACT_LIMIT, LibraryState};

/// 每次打开都从当前库创建独立草稿，取消或关闭时直接丢弃。
pub fn open_settings(library: Entity<LibraryState>, window: &mut Window, cx: &mut App) {
    let panel = cx.new(|cx| SettingsPanel::new(library, window, cx));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let panel = panel.clone();
        dialog
            .title("文献库配置")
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

struct SettingsPanel {
    library: Entity<LibraryState>,
    name: Entity<InputState>,
    storage: Entity<InputState>,
    auto_extract: bool,
    format: Entity<SelectState<SearchableVec<CitationStyleItem>>>,
    styles_path: PathBuf,
    styles_error: Option<SharedString>,
    error: Option<SharedString>,
}

/// 引文格式下拉框的一项：显示名称与稳定配置键分离
#[derive(Clone)]
struct CitationStyleItem {
    key: SharedString,
    label: SharedString,
}

impl SearchableListItem for CitationStyleItem {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &SharedString {
        &self.key
    }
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
        Self {
            name,
            storage,
            auto_extract: config.auto_extract_pdf_text,
            format,
            styles_path,
            styles_error,
            library,
            error: None,
        }
    }

    /// 读取当前格式列表与选中项，供新建或重新加载下拉框使用
    fn citation_format_items(
        library: &Entity<LibraryState>,
        cx: &App,
    ) -> (
        Vec<CitationStyleItem>,
        Option<IndexPath>,
        PathBuf,
        Option<SharedString>,
    ) {
        let state = library.read(cx);
        let items = state
            .store
            .citation_styles()
            .iter()
            .map(|style| CitationStyleItem {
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

    fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let format = self
            .format
            .read(cx)
            .selected_value()
            .map(|key| key.to_string())
            .unwrap_or_else(|| DEFAULT_STYLE_KEY.to_string());
        let config = LibraryConfig {
            library_name: self.name.read(cx).value().trim().to_string(),
            storage_root: self.storage.read(cx).value().trim().into(),
            auto_extract_pdf_text: self.auto_extract,
            default_citation_format: format,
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
}

impl Render for SettingsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hint = || div().text_xs().text_color(cx.theme().muted_foreground);
        let field = || div().flex().flex_col().gap_2();
        let root = &self.library.read(cx).store.paths.root;

        div()
            .id("library-settings")
            .flex()
            .flex_col()
            .gap_4()
            .text_sm()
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
            .child(
                field()
                    .child("默认引文格式")
                    .child(Select::new(&self.format).w_full())
                    .child(hint().child(
                        "使用 Ctrl+Shift+C 或「操作」菜单复制引文时采用此格式。",
                    ))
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
                    }),
            )
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_color(cx.theme().danger).child(error))
            })
    }
}
