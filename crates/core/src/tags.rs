use crate::config::LibraryPaths;
use crate::models::Item;
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;

/// 标签索引文件名（位于 <库根>/indexes/ 下，删除后会由条目 JSON 自动重建）
pub const TAG_INDEX_FILENAME: &str = "tags.sqlite";

/// 每个标签一张反查表：tag -> item_ids。
/// 外部智能体可直接用 SQL 查询：
/// `SELECT item_id FROM tag_items WHERE tag = 'transformer'`
const CREATE_TABLE_SQL: &str = "
CREATE TABLE IF NOT EXISTS tag_items (
    tag TEXT NOT NULL,
    display_tag TEXT NOT NULL,
    item_id TEXT NOT NULL,
    PRIMARY KEY (tag, item_id)
);
CREATE INDEX IF NOT EXISTS idx_tag_items_tag ON tag_items(tag);
CREATE INDEX IF NOT EXISTS idx_tag_items_item ON tag_items(item_id);
";

/// 标签归一化：合并连续空白并转小写，作为查重与索引键
pub fn normalize_tag(tag: &str) -> String {
    tag.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// 条目生效标签：自定义标签优先，关键词自动作为默认标签，按归一化键去重
pub fn effective_tags(item: &Item) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut tags = Vec::new();
    for tag in item.tags.iter().chain(item.keywords.iter()) {
        let display = tag.trim();
        if display.is_empty() {
            continue;
        }
        if seen.insert(normalize_tag(display)) {
            tags.push(display.to_string());
        }
    }
    tags
}

/// 单个标签的内存反查桶
#[derive(Debug, Clone, Default)]
pub struct TagBucket {
    pub display: String,
    pub item_ids: BTreeSet<String>,
}

/// 左栏标签列表使用的摘要信息
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSummary {
    pub key: String,
    pub display: String,
    pub count: usize,
}

/// 把条目加入内存标签映射
pub fn insert_item(tags: &mut BTreeMap<String, TagBucket>, item: &Item) {
    for display in effective_tags(item) {
        let key = normalize_tag(&display);
        let bucket = tags.entry(key).or_default();
        if bucket.display.is_empty() {
            bucket.display = display;
        }
        bucket.item_ids.insert(item.id.clone());
    }
}

/// 从内存标签映射中移除一个条目，空标签桶一并清理
pub fn remove_item(tags: &mut BTreeMap<String, TagBucket>, item_id: &str) {
    tags.retain(|_, bucket| {
        bucket.item_ids.remove(item_id);
        !bucket.item_ids.is_empty()
    });
}

/// 标签反查索引：以 SQLite 表落盘，供应用内聚类与外部智能体按标签检索
pub struct TagIndex {
    conn: Connection,
}

impl TagIndex {
    pub fn open(paths: &LibraryPaths) -> anyhow::Result<Self> {
        fs::create_dir_all(&paths.indexes)?;
        let conn = Connection::open(&paths.tags_db)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(CREATE_TABLE_SQL)?;
        Ok(Self { conn })
    }

    /// 内存索引，主要用于单元测试
    #[cfg(test)]
    pub fn open_in_memory() -> anyhow::Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(CREATE_TABLE_SQL)?;
        Ok(Self { conn })
    }

    /// 清空并按条目整体重建（打开库或外部改动后调用）
    pub fn rebuild<'a>(
        &mut self,
        items: impl Iterator<Item = &'a Item>,
    ) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM tag_items", [])?;
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO tag_items (tag, display_tag, item_id) VALUES (?1, ?2, ?3)",
            )?;
            for item in items {
                for display in effective_tags(item) {
                    insert.execute(params![normalize_tag(&display), display, item.id])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 批量增量同步：重写这些条目的标签行，removed 中的条目仅删除
    pub fn sync<'a>(
        &mut self,
        items: impl Iterator<Item = &'a Item>,
        removed: &[String],
    ) -> anyhow::Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut delete = tx.prepare("DELETE FROM tag_items WHERE item_id = ?1")?;
            for item_id in removed {
                delete.execute(params![item_id])?;
            }
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO tag_items (tag, display_tag, item_id) VALUES (?1, ?2, ?3)",
            )?;
            for item in items {
                delete.execute(params![item.id])?;
                for display in effective_tags(item) {
                    insert.execute(params![normalize_tag(&display), display, item.id])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 按标签查条目（标签键为 normalize_tag 的结果）
    pub fn items_for_tag(&self, key: &str) -> anyhow::Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT item_id FROM tag_items WHERE tag = ?1 ORDER BY item_id")?;
        let rows = stmt.query_map(params![key], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ItemType;

    #[test]
    fn keywords_become_default_tags_without_duplicates() {
        let mut item = Item::new("Transformer", ItemType::JournalArticle);
        item.keywords = vec!["Deep Learning".into(), "  transformer ".into()];
        item.tags = vec!["Transformer".into(), "必读".into()];

        assert_eq!(
            effective_tags(&item),
            vec!["Transformer".to_string(), "必读".to_string(), "Deep Learning".to_string()]
        );
    }

    #[test]
    fn tag_index_rebuilds_and_syncs_single_item() {
        let mut index = TagIndex::open_in_memory().unwrap();
        let mut first = Item::new("第一篇文章", ItemType::JournalArticle);
        first.keywords = vec!["transformer".into()];
        let first_id = first.id.clone();
        let mut second = Item::new("第二篇文章", ItemType::JournalArticle);
        second.tags = vec!["Transformer".into()];

        index.rebuild([&first, &second].into_iter()).unwrap();
        let mut expected = vec![first_id.clone(), second.id.clone()];
        expected.sort();
        assert_eq!(index.items_for_tag("transformer").unwrap(), expected);

        // 修改标签后旧标签行被清理，新标签立即可查
        first.keywords.clear();
        first.tags = vec!["GNN".into()];
        index.sync([&first].into_iter(), &[]).unwrap();
        assert_eq!(index.items_for_tag("transformer").unwrap(), vec![second.id.clone()]);
        assert_eq!(index.items_for_tag("gnn").unwrap(), vec![first_id]);

        index.sync(std::iter::empty::<&Item>(), &[second.id.clone()]).unwrap();
        assert!(index.items_for_tag("transformer").unwrap().is_empty());
    }

    #[test]
    fn tag_buckets_track_membership() {
        let mut tags = BTreeMap::new();
        let mut item = Item::new("图神经网络", ItemType::JournalArticle);
        item.tags = vec!["GNN".into()];
        let item_id = item.id.clone();
        insert_item(&mut tags, &item);
        assert_eq!(tags["gnn"].item_ids.len(), 1);

        remove_item(&mut tags, &item_id);
        assert!(tags.is_empty());
    }
}
