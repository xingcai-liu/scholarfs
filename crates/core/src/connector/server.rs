use super::{REQUEST_LIMIT, TIMEOUT, read_frame, socket_path, write_error, write_frame};
use crate::{
    importer::{self, ImportCandidate, remote},
    models::{Group, GroupKind},
    store::LibraryStore,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use uds_windows::{UnixListener, UnixStream};

/// 每个 Windows 用户只连接首先打开的文献库，避免多个实例争用同一地址。
pub struct Connector {
    listener: UnixListener,
    _lock: File,
    sender: SyncSender<LibraryRequest>,
    pending: Receiver<LibraryRequest>,
    sessions: Vec<JoinHandle<()>>,
}

impl Connector {
    pub fn start() -> Result<Self> {
        let path = socket_path()?;
        fs::create_dir_all(path.parent().context("未找到通信目录")?)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock()
            .context("已有索栈 ScholarFS 实例接收浏览器导入，或通信目录不可用")?;
        // 获得独占锁后才能清理上次退出遗留的套接字。
        if path.try_exists()? {
            fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let (sender, pending) = mpsc::sync_channel(8);
        Ok(Self {
            listener,
            _lock: lock,
            sender,
            pending,
            sessions: Vec::new(),
        })
    }

    /// 由桌面端事件循环轮询。套接字读写和网络抓取始终在工作线程运行。
    pub fn poll(&mut self) -> Result<Option<LibraryRequest>> {
        self.sessions.retain(|task| !task.is_finished());
        if self.sessions.len() < 8 {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let sender = self.sender.clone();
                    self.sessions.push(
                        thread::Builder::new()
                            .name("scholarfs-connector".into())
                            .spawn(move || {
                                if let Err(err) = session(&mut stream, &sender)
                                    && let Err(write) = write_error(&mut stream, &err)
                                {
                                    eprintln!("浏览器通信中断 error={err:#} reply_error={write:#}");
                                }
                            })?,
                    );
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => return Err(err.into()),
            }
        }
        match self.pending.try_recv() {
            Ok(request) => Ok(Some(request)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Message {
    Preview { identifier: String },
    Save { group_id: String },
}

#[derive(Serialize)]
struct Destination {
    id: String,
    label: String,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Reply {
    Preview {
        library: String,
        groups: Vec<Destination>,
        title: String,
        authors: Vec<String>,
        year: Option<i32>,
        venue: String,
    },
    Saved {
        created: bool,
    },
}

enum Action {
    Preview(Box<ImportCandidate>),
    Save {
        candidate: Box<ImportCandidate>,
        group_id: String,
    },
}

/// 仅桌面线程接触活动库，插件无法传入文件路径、附件或条目 JSON。
pub struct LibraryRequest {
    action: Action,
    reply: Sender<Result<Reply>>,
}

impl LibraryRequest {
    /// 返回需要刷新全文索引的条目。分组失败时已落盘的条目仍须刷新。
    pub fn apply(self, store: &mut LibraryStore) -> Option<String> {
        let (result, changed) = match self.action {
            Action::Preview(candidate) => (preview(store, &candidate), None),
            Action::Save {
                candidate,
                group_id,
            } => save(store, *candidate, &group_id),
        };
        if self.reply.send(result).is_err() {
            eprintln!("浏览器弹窗已关闭，无法返回操作结果 item_id={changed:?}");
        }
        changed
    }
}

fn session(stream: &mut UnixStream, sender: &SyncSender<LibraryRequest>) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let Some(raw) = read_frame(stream, REQUEST_LIMIT)? else {
        return Ok(());
    };
    let Message::Preview { identifier } = serde_json::from_slice(&raw)? else {
        bail!("请先预览文献");
    };
    let candidate = Box::new(resolve(&identifier)?);
    respond(stream, sender, Action::Preview(candidate.clone()))?;

    stream.set_read_timeout(Some(Duration::from_secs(300)))?;
    let Some(raw) = read_frame(stream, REQUEST_LIMIT)? else {
        return Ok(());
    };
    let Message::Save { group_id } = serde_json::from_slice(&raw)? else {
        bail!("请重新打开弹窗预览文献");
    };
    respond(
        stream,
        sender,
        Action::Save {
            candidate,
            group_id,
        },
    )
}

fn respond(
    stream: &mut UnixStream,
    sender: &SyncSender<LibraryRequest>,
    action: Action,
) -> Result<()> {
    let (reply, result) = mpsc::channel();
    sender
        .try_send(LibraryRequest { action, reply })
        .map_err(|err| anyhow::anyhow!("无法提交到索栈 ScholarFS，{err}"))?;
    let response = result
        .recv_timeout(TIMEOUT)
        .context("索栈 ScholarFS 未及时响应，请检查文献库")??;
    write_frame(stream, &serde_json::to_vec(&response)?)
}

fn resolve(identifier: &str) -> Result<ImportCandidate> {
    ensure!(
        identifier.len() <= 512
            && !identifier.contains(char::is_whitespace)
            && !identifier.contains(char::is_control),
        "论文编号过长或包含空白字符"
    );
    if let Some((prefix, suffix)) = identifier
        .strip_prefix("10.")
        .and_then(|s| s.split_once('/'))
    {
        ensure!(
            (4..=9).contains(&prefix.len())
                && prefix.bytes().all(|c| c.is_ascii_digit())
                && !suffix.is_empty(),
            "DOI 格式不正确"
        );
        return remote::fetch_doi(identifier);
    }
    if let Some(id) = importer::extract_arxiv_id(identifier)
        && id == importer::normalize_arxiv_id(identifier)
    {
        return remote::fetch_arxiv(&id);
    }
    bail!("无法识别 DOI 或 arXiv 编号")
}

fn preview(store: &LibraryStore, candidate: &ImportCandidate) -> Result<Reply> {
    let mut groups = store
        .groups
        .values()
        .map(|group| destination(store, group))
        .collect::<Result<Vec<_>>>()?;
    groups.sort_by(|left, right| left.label.cmp(&right.label));
    Ok(Reply::Preview {
        library: store.config.library_name.clone(),
        groups,
        title: candidate.title.clone(),
        authors: candidate
            .authors
            .iter()
            .map(|author| {
                format!("{} {}", author.first, author.last)
                    .trim()
                    .to_string()
            })
            .collect(),
        year: candidate.year,
        venue: candidate.venue.clone(),
    })
}

fn destination(store: &LibraryStore, group: &Group) -> Result<Destination> {
    let mut names = vec![group.name.as_str()];
    let mut seen = HashSet::from([group.id.as_str()]);
    let mut parent = group.parent_id.as_ref();
    while let Some(id) = parent {
        ensure!(seen.insert(id), "分组层级存在循环，分组 ID {id}");
        let ancestor = store
            .groups
            .get(id)
            .with_context(|| format!("父分组不存在，ID {id}"))?;
        names.push(&ancestor.name);
        parent = ancestor.parent_id.as_ref();
    }
    names.push(match group.kind {
        GroupKind::Collection => "分组",
        GroupKind::Subject => "学科",
    });
    names.reverse();
    Ok(Destination {
        id: group.id.clone(),
        label: names.join(" / "),
    })
}

fn save(
    store: &mut LibraryStore,
    candidate: ImportCandidate,
    group_id: &str,
) -> (Result<Reply>, Option<String>) {
    if !group_id.is_empty() && !store.groups.contains_key(group_id) {
        return (Err(anyhow::anyhow!("目标分组已不存在，请重新预览")), None);
    }
    let report = importer::commit_candidates(store, vec![candidate]);
    let Some(id) = report.item_ids.into_iter().next() else {
        return (
            Err(anyhow::anyhow!(
                "文献未入库，跳过 {} 条，错误 {}",
                report.skipped,
                report.errors.join("，")
            )),
            None,
        );
    };
    if !group_id.is_empty()
        && let Err(err) = store.add_item_to_group(group_id, &id)
    {
        return (
            Err(anyhow::anyhow!(
                "文献已在库中，但加入分组失败，请重试。{err}"
            )),
            Some(id),
        );
    }
    (
        Ok(Reply::Saved {
            created: report.imported == 1,
        }),
        Some(id),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_then_save_reuses_one_record_across_groups() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();
        let parent = Group::new("水文", GroupKind::Subject, None);
        let child = Group::new("积雪", GroupKind::Subject, Some(parent.id.clone()));
        store.upsert_group(parent.clone()).unwrap();
        store.upsert_group(child.clone()).unwrap();
        let candidate = remote::parse_crossref_response(
            r#"{"message":{"title":["Snow"],"DOI":"10.1234/snow"}}"#,
        )
        .unwrap();
        let Reply::Preview { groups, .. } = preview(&store, &candidate).unwrap() else {
            panic!("expected a preview")
        };
        assert_eq!(groups[1].label, "学科 / 水文 / 积雪");
        assert!(save(&mut store, candidate.clone(), "missing").0.is_err());
        assert!(store.items.is_empty());
        let (first, id) = save(&mut store, candidate.clone(), &child.id);
        assert!(matches!(first, Ok(Reply::Saved { created: true })));
        let (second, existing) = save(&mut store, candidate, &parent.id);
        assert!(matches!(second, Ok(Reply::Saved { created: false })));
        assert_eq!(existing, id);
        let reopened = LibraryStore::open(dir.path()).unwrap();
        assert_eq!(reopened.items.len(), 1);
        assert_eq!(
            reopened.item_to_groups[&id.unwrap()],
            HashSet::from([parent.id, child.id])
        );
    }
}
