use gpui_kit::component::{
    ActiveTheme as _, WindowExt as _,
    button::Button,
    input::{Input, InputState},
    radio::{Radio, RadioGroup},
    switch::Switch,
};
use gpui_kit::gpui::*;
use gpui_kit::prelude::FluentBuilder as _;
use scholarfs_core::citation::CitationFormat;
use scholarfs_core::config::LibraryConfig;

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
    format: CitationFormat,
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
        Self {
            name,
            storage,
            auto_extract: config.auto_extract_pdf_text,
            format: library.read(cx).default_citation_format(),
            library,
            error: None,
        }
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
        let config = LibraryConfig {
            library_name: self.name.read(cx).value().trim().to_string(),
            storage_root: self.storage.read(cx).value().trim().into(),
            auto_extract_pdf_text: self.auto_extract,
            default_citation_format: self.format.storage_key().into(),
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
        let formats = CitationFormat::ALL;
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
                    .child(
                        RadioGroup::horizontal("config-citation-format")
                            .selected_index(
                                formats.iter().position(|format| *format == self.format),
                            )
                            .children(formats.map(|format| {
                                Radio::new(format.storage_key()).label(format.label())
                            }))
                            .on_change(cx.listener(|this, index, _, cx| {
                                this.format = CitationFormat::ALL[*index];
                                cx.notify();
                            })),
                    )
                    .child(hint().child("使用 Ctrl+Shift+C 复制引文时采用此格式。")),
            )
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_color(cx.theme().danger).child(error))
            })
    }
}
