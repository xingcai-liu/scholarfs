use crate::config::LibraryPaths;
use crate::models::{Attachment, Item};
use crate::store::LibraryStore;
use crate::tags;
use rusqlite::{Connection, params};
use std::fs;
use std::path::{Path, PathBuf};

/// FTS5 索引文件名（位于 .cache/ 下，可随时删除由 JSON 重建）
pub const INDEX_FILENAME: &str = "search_index.sqlite";

const CREATE_TABLE_SQL: &str = "
CREATE VIRTUAL TABLE IF NOT EXISTS items_fts USING fts5(
    item_id UNINDEXED,
    title,
    authors,
    venue,
    abstract,
    keywords,
    fulltext,
    tokenize = 'unicode61 remove_diacritics 2'
);
";

const INSERT_SQL: &str = "
INSERT INTO items_fts (item_id, title, authors, venue, abstract, keywords, fulltext)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
";

/// 全文索引：把条目元数据与 PDF 抽取文本写入 SQLite FTS5，供搜索与智能体检索
pub struct SearchIndex {
    conn: Connection,
}

impl SearchIndex {
    /// 打开（或创建）库内索引文件
    pub fn open(paths: &LibraryPaths) -> anyhow::Result<Self> {
        fs::create_dir_all(&paths.cache)?;
        Self::from_connection(Connection::open(paths.cache.join(INDEX_FILENAME))?)
    }

    /// 内存索引，主要用于测试
    pub fn open_in_memory() -> anyhow::Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(conn: Connection) -> anyhow::Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(CREATE_TABLE_SQL)?;
        Ok(Self { conn })
    }

    /// 同步单条文献：元数据 + .cache/extracted_text/<item_id>.md（若存在）
    pub fn sync_item(&self, paths: &LibraryPaths, item: &Item) -> anyhow::Result<()> {
        let fulltext = load_extracted_text(paths, &item.id);
        self.upsert(item, fulltext.as_deref())
    }

    pub fn upsert(&self, item: &Item, fulltext: Option<&str>) -> anyhow::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM items_fts WHERE item_id = ?1", params![item.id])?;
        tx.execute(
            INSERT_SQL,
            params![
                item.id,
                item.title,
                authors_text(item),
                item.venue,
                item.abstract_text,
                tags::effective_tags(item).join(" "),
                fulltext.unwrap_or(""),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete(&self, item_id: &str) -> anyhow::Result<()> {
        self.conn
            .execute("DELETE FROM items_fts WHERE item_id = ?1", params![item_id])?;
        Ok(())
    }

    /// 清空并按库内条目整体重建，返回索引条目数
    pub fn rebuild<'a>(
        &mut self,
        paths: &LibraryPaths,
        items: impl Iterator<Item = &'a Item>,
    ) -> anyhow::Result<usize> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM items_fts", [])?;
        let mut count = 0;
        {
            let mut stmt = tx.prepare(INSERT_SQL)?;
            for item in items {
                let fulltext = load_extracted_text(paths, &item.id).unwrap_or_default();
                stmt.execute(params![
                    item.id,
                    item.title,
                    authors_text(item),
                    item.venue,
                    item.abstract_text,
                    tags::effective_tags(item).join(" "),
                    fulltext,
                ])?;
                count += 1;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    /// 全文检索，按 bm25 相关度排序返回条目 ID
    pub fn search(&self, query: &str, limit: usize) -> anyhow::Result<Vec<String>> {
        let Some(match_query) = fts_match_query(query) else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(
            "SELECT item_id FROM items_fts WHERE items_fts MATCH ?1 ORDER BY bm25(items_fts) LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![match_query, limit as i64], |row| {
            row.get::<_, String>(0)
        })?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }
        Ok(ids)
    }
}

fn authors_text(item: &Item) -> String {
    item.authors
        .iter()
        .map(|author| {
            format!("{} {}", author.first, author.last)
                .trim()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// 把用户输入转成安全的 FTS5 MATCH 表达式：每个词加引号并做前缀匹配，整句 AND 连接
pub fn fts_match_query(raw: &str) -> Option<String> {
    let terms: Vec<String> = raw
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';' || c == '、')
        .map(str::trim)
        .filter(|term| !term.is_empty())
        .map(|term| format!("\"{}\"*", term.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" AND "))
    }
}

/// PDF 文本缓存文件的库内相对路径
pub fn extracted_text_rel_path(item_id: &str) -> String {
    format!(".cache/extracted_text/{item_id}.md")
}

/// 读取已抽取的 PDF 文本（Markdown）
pub fn load_extracted_text(paths: &LibraryPaths, item_id: &str) -> Option<String> {
    fs::read_to_string(paths.cache_extracted.join(format!("{item_id}.md"))).ok()
}

/// 抽取 PDF 纯文本并写入 .cache/extracted_text/<item_id>.md，返回库内相对路径。
/// pdf-extract 对少数损坏/特殊字体 PDF 会直接 panic，这里必须隔离，
/// 否则后台抽取任务会把整个界面进程带崩。
pub fn extract_pdf_to_cache(
    paths: &LibraryPaths,
    item_id: &str,
    title: &str,
    pdf: &Path,
) -> anyhow::Result<String> {
    let extracted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text(pdf)
    }))
    .map_err(|_| anyhow::anyhow!("PDF 解析器内部错误，已跳过：{}", pdf.display()))?;
    let text = extracted.map_err(|err| anyhow::anyhow!("{err}"))?;
    fs::create_dir_all(&paths.cache_extracted)?;
    let target = paths.cache_extracted.join(format!("{item_id}.md"));
    let body = format!("# {title}\n\n{text}\n");
    let tmp = target.with_extension(format!("tmp.{}", ulid::Ulid::new()));
    fs::write(&tmp, body)?;
    fs::rename(&tmp, &target)?;
    Ok(extracted_text_rel_path(item_id))
}

/// 对某个 PDF 附件执行抽取，并把结果路径回填到条目 JSON
pub fn extract_attachment_text(
    store: &mut LibraryStore,
    item_id: &str,
    attachment_id: &str,
) -> anyhow::Result<Option<String>> {
    let Some(item) = store.items.get(item_id).cloned() else {
        return Ok(None);
    };
    let Some(attachment) = item
        .attachments
        .iter()
        .find(|a| a.id == attachment_id)
        .cloned()
    else {
        return Ok(None);
    };
    if attachment.extracted_text_path.is_some() || !is_pdf_attachment(&attachment) {
        return Ok(None);
    }
    let pdf = store.resolve_attachment_path(&attachment);
    let rel = extract_pdf_to_cache(&store.paths, item_id, &item.title, &pdf)?;
    store.set_attachment_text_path(item_id, attachment_id, &rel)?;
    Ok(Some(rel))
}

pub fn is_pdf_attachment(attachment: &Attachment) -> bool {
    attachment.mime_type.eq_ignore_ascii_case("application/pdf")
        || PathBuf::from(&attachment.filename)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Item, ItemType};

    fn item(title: &str, abstract_text: &str, keywords: &[&str]) -> Item {
        let mut item = Item::new(title, ItemType::JournalArticle);
        item.abstract_text = abstract_text.to_string();
        item.keywords = keywords.iter().map(|k| k.to_string()).collect();
        item
    }

    #[test]
    fn fts_search_and_delete() {
        let index = SearchIndex::open_in_memory().unwrap();
        let transformer = item(
            "Attention Is All You Need",
            "We propose the Transformer architecture.",
            &["deep learning", "transformer"],
        );
        let other = item("Graph Neural Networks", "A survey of GNNs.", &["graph"]);
        index
            .upsert(&transformer, Some("Transformer 全文内容"))
            .unwrap();
        index.upsert(&other, None).unwrap();

        let hits = index.search("transformer", 10).unwrap();
        assert_eq!(hits, vec![transformer.id.clone()]);

        let fulltext_hits = index.search("全文内容", 10).unwrap();
        assert_eq!(fulltext_hits, vec![transformer.id.clone()]);

        index.delete(&transformer.id).unwrap();
        assert!(index.search("transformer", 10).unwrap().is_empty());
    }

    #[test]
    fn fts_query_escapes_syntax() {
        assert_eq!(fts_match_query("a\"b"), Some("\"a\"\"b\"*".to_string()));
        assert_eq!(fts_match_query("  "), None);
        assert_eq!(
            fts_match_query("graph neural"),
            Some("\"graph\"* AND \"neural\"*".to_string())
        );
    }

    #[test]
    fn rebuild_indexes_every_item() {
        let dir = tempfile::tempdir().unwrap();
        let (paths, _) = LibraryPaths::ensure_initialized(dir.path()).unwrap();
        let mut store = LibraryStore::open(dir.path()).unwrap();
        let first = item("First Paper", "", &[]);
        let second = item("Second Paper", "", &[]);
        store.upsert_item(first.clone()).unwrap();
        store.upsert_item(second.clone()).unwrap();

        let mut index = SearchIndex::open(&paths).unwrap();
        assert_eq!(index.rebuild(&paths, store.items.values()).unwrap(), 2);
        assert_eq!(index.search("second", 10).unwrap(), vec![second.id]);
    }
}
