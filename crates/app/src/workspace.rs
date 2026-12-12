use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::gpui::*;
use scholarfs_core::store::LibraryStore;
use scholarfs_core::watcher::LibraryWatcher;
use std::time::Duration;

use crate::panels::{detail::DetailPanel, sidebar::SidebarPanel, table::ItemTablePanel};
use crate::state::LibraryState;

/// 轮询监听队列的间隔（watcher 内部已做 300ms 防抖）
const WATCH_POLL_INTERVAL: Duration = Duration::from_millis(250);

actions!(scholarfs, [CopyCitation]);

/// 三栏主容器：左栏分组树、中栏虚拟表格、右栏条目详情
pub struct Workspace {
    library: Entity<LibraryState>,
    sidebar: Entity<SidebarPanel>,
    table: Entity<ItemTablePanel>,
    detail: Entity<DetailPanel>,
    /// 保持 watcher 存活；文件变化后由后台任务刷新 LibraryState
    watcher: Option<LibraryWatcher>,
    _watch_task: Option<Task<()>>,
    #[cfg(windows)]
    _connector_task: Option<Task<()>>,
}

impl Workspace {
    pub fn new(store: LibraryStore, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let library = cx.new(|_| LibraryState::new(store));
        let sidebar = cx.new(|cx| SidebarPanel::new(library.clone(), cx));
        let table = cx.new(|cx| ItemTablePanel::new(library.clone(), window, cx));
        let detail = cx.new(|cx| DetailPanel::new(library.clone(), window, cx));

        // Ctrl+Shift+C 全局生效：注册成 App 级动作监听，不依赖当前焦点在哪个面板
        let table_for_shortcut = table.downgrade();
        App::on_action(cx, move |_: &CopyCitation, cx: &mut App| {
            let _ = table_for_shortcut.update(cx, |panel, cx| panel.copy_default_citation(cx));
        });

        let watcher = match LibraryWatcher::start(
            &library.read(cx).store.paths,
            library.read(cx).store.recent_writes.clone(),
        ) {
            Ok(watcher) => Some(watcher),
            Err(err) => {
                eprintln!("启动文件监听失败，外部修改将不会自动刷新: {err}");
                None
            }
        };
        let watch_task = watcher.as_ref().map(|_| {
            cx.spawn(
                async move |this: WeakEntity<Workspace>, cx: &mut AsyncApp| loop {
                    cx.background_executor().timer(WATCH_POLL_INTERVAL).await;
                    let alive = this.update(cx, |workspace, cx| {
                        if let Some(change) =
                            workspace.watcher.as_ref().and_then(LibraryWatcher::poll)
                        {
                            workspace
                                .library
                                .update(cx, |state, cx| state.reload_from_disk(change, cx));
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                },
            )
        });

        #[cfg(windows)]
        let connector_task = match scholarfs_core::connector::Connector::start() {
            Ok(mut connector) => Some(cx.spawn(
                async move |this: WeakEntity<Workspace>, cx: &mut AsyncApp| loop {
                    cx.background_executor().timer(WATCH_POLL_INTERVAL).await;
                    let request = match connector.poll() {
                        Ok(None) => continue,
                        Ok(Some(request)) => request,
                        Err(err) => {
                            let _ = this.update(cx, |workspace, cx| {
                                workspace
                                    .table
                                    .update(cx, |panel, cx| panel.connector_error(err, cx));
                            });
                            break;
                        }
                    };
                    if this
                        .update(cx, |workspace, cx| {
                            workspace
                                .library
                                .update(cx, |state, cx| state.handle_connector(request, cx));
                        })
                        .is_err()
                    {
                        break;
                    }
                },
            )),
            Err(err) => {
                table.update(cx, |panel, cx| panel.connector_error(err, cx));
                None
            }
        };

        Self {
            library,
            sidebar,
            table,
            detail,
            watcher,
            _watch_task: watch_task,
            #[cfg(windows)]
            _connector_task: connector_task,
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .size_full()
            .bg(rgb(0xf7f7f8))
            .text_color(rgb(0x1e1e20))
            .child(
                h_resizable("workspace-split")
                    .child(
                        resizable_panel()
                            .size(px(240.0))
                            .size_range(px(180.0)..px(420.0))
                            .child(self.sidebar.clone()),
                    )
                    .child(resizable_panel().child(self.table.clone()))
                    .child(
                        resizable_panel()
                            .size(px(400.0))
                            .size_range(px(320.0)..px(760.0))
                            .child(self.detail.clone()),
                    ),
            )
    }
}
