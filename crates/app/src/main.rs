// Release 构建使用 Windows GUI 子系统，避免启动时弹出控制台窗口；
// Debug 构建保留控制台便于查看 eprintln 日志。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod panels;
mod state;
mod workspace;

use gpui_kit::component::{self, Root};
use gpui_kit::gpui::*;
use scholarfs_core::store::LibraryStore;
use std::path::PathBuf;

use workspace::Workspace;

fn main() {
    let default_lib = PathBuf::from("./MyScholarLibrary");
    let store = LibraryStore::open(&default_lib).expect("初始化索栈 ScholarFS 文献库失败");

    application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            // 初始化 gpui-component 主题、图标与组件上下文
            component::init(cx);
            // Ctrl+Shift+C：用「配置」中的默认格式复制引文
            cx.bind_keys([KeyBinding::new(
                "ctrl-shift-c",
                workspace::CopyCitation,
                None,
            )]);

            cx.open_window(
                WindowOptions {
                    titlebar: Some(TitlebarOptions {
                        title: Some("索栈 ScholarFS".into()),
                        ..Default::default()
                    }),
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(1280.0), px(800.0)),
                        cx,
                    ))),
                    ..Default::default()
                },
                move |window, cx| {
                    let workspace = cx.new(|cx| Workspace::new(store, window, cx));
                    // 使用 gpui-component 的 Root 包裹根视图，以支持后续弹窗 / 右键菜单 / Toast
                    cx.new(|cx| Root::new(workspace, window, cx))
                },
            )
            .detach_and_log_err(cx);
        });
}
