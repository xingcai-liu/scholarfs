use super::remote::strip_markup;
use super::{
    CandidateAttachment, ImportCandidate, dedup_strings, extract_arxiv_id, guess_mime,
    normalize_doi, parse_year,
};
use crate::models::{Author, Group, GroupKind, ItemType, Publication};
use crate::store::LibraryStore;
use rusqlite::{Connection, OpenFlags};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// 只读打开 Zotero 数据目录，迁移条目元数据与 storage/ 中的附件（附件默认以链接方式挂载）
pub fn read_zotero(data_dir: &Path) -> anyhow::Result<Vec<ImportCandidate>> {
    let db_path = data_dir.join("zotero.sqlite");
    if !db_path.is_file() {
        anyhow::bail!("未找到 zotero.sqlite：{}", db_path.display());
    }
    let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|err| anyhow::anyhow!("无法打开 zotero.sqlite（请先退出 Zotero 再重试）：{err}"))?;
    let storage_dir = data_dir.join("storage");

    // 一次读取出全部字段，避免为每条文献写一长串 MAX(CASE WHEN ...) 聚合
    let mut entries: BTreeMap<i64, ZoteroEntry> = BTreeMap::new();
    let mut stmt = conn.prepare(
        "SELECT i.itemID, i.key, it.typeName, f.fieldName, v.value
         FROM items i
         JOIN itemTypes it ON it.itemTypeID = i.itemTypeID
         LEFT JOIN itemData d ON d.itemID = i.itemID
         LEFT JOIN fields f ON f.fieldID = d.fieldID
         LEFT JOIN itemDataValues v ON v.valueID = d.valueID
         WHERE it.typeName NOT IN ('attachment', 'note', 'annotation')
         ORDER BY i.itemID",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;
    for row in rows {
        let (item_id, key, type_name, field_name, value) = row?;
        let entry = entries.entry(item_id).or_insert_with(|| ZoteroEntry {
            key,
            type_name,
            fields: HashMap::new(),
        });
        if let (Some(field_name), Some(value)) = (field_name, value)
            && !value.trim().is_empty()
        {
            entry.fields.insert(field_name, value);
        }
    }

    let mut candidates: Vec<ImportCandidate> = Vec::new();
    let mut index_by_item: HashMap<i64, usize> = HashMap::new();

    for (item_id, entry) in entries {
        let title = entry.field("title").to_string();
        if title.is_empty() {
            continue;
        }

        let mut identifiers = HashMap::new();
        let doi = normalize_doi(entry.field("DOI"));
        if !doi.is_empty() {
            identifiers.insert("doi".to_string(), doi);
        }
        if let Some(arxiv) = extract_arxiv_id(entry.field("archiveID"))
            .or_else(|| extract_arxiv_id(entry.field("extra")))
            .or_else(|| extract_arxiv_id(entry.field("url")))
        {
            identifiers.insert("arxiv".to_string(), arxiv);
        }
        for (name, field_name) in [("pmid", "PMID"), ("pmcid", "PMCID"), ("isbn", "ISBN")] {
            let value = entry.field(field_name);
            if !value.is_empty() {
                identifiers.insert(name.to_string(), value.to_string());
            }
        }
        let url = entry.field("url");
        if !url.is_empty() {
            identifiers.insert("url".to_string(), url.to_string());
        }

        let venue = entry
            .first(&[
                "publicationTitle",
                "bookTitle",
                "proceedingsTitle",
                "conferenceName",
                "websiteTitle",
                "institution",
                "university",
                "repository",
            ])
            .to_string();

        let publication = entry.publication();
        let citekey = if entry.field("citationKey").is_empty() {
            entry.key.clone()
        } else {
            entry.field("citationKey").to_string()
        };

        index_by_item.insert(item_id, candidates.len());
        candidates.push(ImportCandidate {
            item_type: zotero_item_type(&entry.type_name),
            title,
            year: parse_year(entry.field("date")),
            venue,
            publication,
            identifiers,
            abstract_text: strip_markup(entry.field("abstractNote")),
            citekey,
            source: format!("zotero:{}", entry.key),
            ..Default::default()
        });
    }

    collect_authors(&conn, &mut candidates, &index_by_item)?;
    collect_tags(&conn, &mut candidates, &index_by_item)?;
    collect_notes(&conn, &mut candidates, &index_by_item)?;
    collect_attachments(&conn, &storage_dir, &mut candidates, &index_by_item)?;
    Ok(candidates)
}

/// Zotero 分类（collection）及其条目成员
#[derive(Debug, Clone)]
pub struct ZoteroCollection {
    pub key: String,
    pub name: String,
    pub parent_key: Option<String>,
    pub item_keys: Vec<String>,
}

#[derive(Debug, Default)]
pub struct CollectionImportSummary {
    pub groups_created: usize,
    pub groups_updated: usize,
    pub memberships_added: usize,
}

/// 读取 Zotero 分类树与分类成员；重复执行时按 external_id 复用已有分组
pub fn read_zotero_collections(data_dir: &Path) -> anyhow::Result<Vec<ZoteroCollection>> {
    let db_path = data_dir.join("zotero.sqlite");
    if !db_path.is_file() {
        anyhow::bail!("未找到 zotero.sqlite：{}", db_path.display());
    }
    let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|err| anyhow::anyhow!("无法打开 zotero.sqlite（请先退出 Zotero 再重试）：{err}"))?;

    let mut stmt = conn.prepare(
        "SELECT collectionID, key, collectionName, parentCollectionID
         FROM collections
         ORDER BY collectionID",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<i64>>(3)?,
        ))
    })?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(row?);
    }

    let key_by_id: HashMap<i64, String> = entries
        .iter()
        .map(|(id, key, _, _)| (*id, key.clone()))
        .collect();
    let mut collections = Vec::with_capacity(entries.len());
    let mut index_by_id = HashMap::new();
    for (id, key, name, parent_id) in entries {
        index_by_id.insert(id, collections.len());
        collections.push(ZoteroCollection {
            key,
            name,
            parent_key: parent_id.and_then(|parent_id| key_by_id.get(&parent_id).cloned()),
            item_keys: Vec::new(),
        });
    }

    let mut stmt = conn.prepare(
        "SELECT ci.collectionID, i.key
         FROM collectionItems ci
         JOIN items i ON i.itemID = ci.itemID
         JOIN itemTypes it ON it.itemTypeID = i.itemTypeID
         WHERE it.typeName NOT IN ('attachment', 'note', 'annotation')",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (collection_id, item_key) = row?;
        if let Some(&index) = index_by_id.get(&collection_id) {
            collections[index].item_keys.push(item_key);
        }
    }
    Ok(collections)
}

/// 把 Zotero 分类树写入本地分组：按 external_id 复用已有分组，只增补成员不删除手工归类
pub fn apply_collections(
    store: &mut LibraryStore,
    collections: &[ZoteroCollection],
    item_ids_by_source: &HashMap<String, String>,
) -> CollectionImportSummary {
    let mut summary = CollectionImportSummary::default();
    let mut group_by_key: HashMap<String, String> = HashMap::new();

    for collection in collections {
        let external_id = format!("zotero:{}", collection.key);
        let existing_id = store
            .groups
            .values()
            .find(|group| group.external_id.as_deref() == Some(external_id.as_str()))
            .map(|group| group.id.clone());
        let group_id = if let Some(group_id) = existing_id {
            if let Some(mut group) = store.groups.get(&group_id).cloned() {
                if group.name != collection.name {
                    group.name = collection.name.clone();
                    if store.upsert_group(group).is_ok() {
                        summary.groups_updated += 1;
                    }
                }
            }
            group_id
        } else {
            let mut group = Group::new(collection.name.clone(), GroupKind::Collection, None);
            group.external_id = Some(external_id);
            let group_id = group.id.clone();
            if store.upsert_group(group).is_ok() {
                summary.groups_created += 1;
            }
            group_id
        };
        group_by_key.insert(collection.key.clone(), group_id);
    }

    // 父分组必须在全部分组创建完成后再绑定
    for collection in collections {
        let Some(child_id) = group_by_key.get(&collection.key) else {
            continue;
        };
        let desired_parent = collection
            .parent_key
            .as_ref()
            .and_then(|parent_key| group_by_key.get(parent_key))
            .cloned();
        if desired_parent.as_deref() == Some(child_id.as_str()) {
            continue;
        }
        if let Some(mut child) = store.groups.get(child_id).cloned() {
            if child.parent_id != desired_parent {
                child.parent_id = desired_parent;
                if store.upsert_group(child).is_ok() {
                    summary.groups_updated += 1;
                }
            }
        }
    }

    for collection in collections {
        let Some(group_id) = group_by_key.get(&collection.key) else {
            continue;
        };
        let item_ids: Vec<String> = collection
            .item_keys
            .iter()
            .filter_map(|item_key| {
                item_ids_by_source
                    .get(&format!("zotero:{item_key}"))
                    .cloned()
            })
            .collect();
        if !item_ids.is_empty()
            && let Ok(added) = store.add_items_to_group(group_id, &item_ids)
        {
            summary.memberships_added += added;
        }
    }
    summary
}

struct ZoteroEntry {
    key: String,
    type_name: String,
    fields: HashMap<String, String>,
}

impl ZoteroEntry {
    fn field(&self, name: &str) -> &str {
        self.fields
            .get(name)
            .map(|value| value.trim())
            .unwrap_or("")
    }

    fn first(&self, names: &[&str]) -> &str {
        names
            .iter()
            .map(|name| self.field(name))
            .find(|value| !value.is_empty())
            .unwrap_or("")
    }

    /// 把 Zotero 字段映射到 Publication；未建模字段保留在 extra 中
    fn publication(&self) -> Publication {
        let mut publication = Publication {
            volume: self.field("volume").to_string(),
            issue: self.field("issue").to_string(),
            pages: self.field("pages").to_string(),
            num_pages: self.field("numPages").to_string(),
            publisher: self.field("publisher").to_string(),
            place: self.field("place").to_string(),
            edition: self.field("edition").to_string(),
            series: self.field("series").to_string(),
            series_number: self.field("seriesNumber").to_string(),
            journal_abbreviation: self.field("journalAbbreviation").to_string(),
            issn: self.field("ISSN").to_string(),
            isbn: self.field("ISBN").to_string(),
            language: self.field("language").to_string(),
            short_title: self.field("shortTitle").to_string(),
            section: self.field("section").to_string(),
            conference_name: self.field("conferenceName").to_string(),
            meeting_name: self.field("meetingName").to_string(),
            archive: self.field("archive").to_string(),
            archive_location: self.field("archiveLocation").to_string(),
            library_catalog: self.field("libraryCatalog").to_string(),
            call_number: self.field("callNumber").to_string(),
            rights: self.field("rights").to_string(),
            ..Default::default()
        };
        // 已映射到结构化字段的原始字段名，不再重复写入 extra
        const MAPPED: &[&str] = &[
            "title",
            "date",
            "DOI",
            "url",
            "abstractNote",
            "publicationTitle",
            "bookTitle",
            "proceedingsTitle",
            "conferenceName",
            "meetingName",
            "websiteTitle",
            "institution",
            "university",
            "repository",
            "archiveID",
            "citationKey",
            "volume",
            "issue",
            "pages",
            "numPages",
            "publisher",
            "place",
            "edition",
            "series",
            "seriesNumber",
            "journalAbbreviation",
            "ISSN",
            "ISBN",
            "language",
            "shortTitle",
            "section",
            "archive",
            "archiveLocation",
            "libraryCatalog",
            "callNumber",
            "rights",
            "PMID",
            "PMCID",
        ];
        for (name, value) in &self.fields {
            if MAPPED.contains(&name.as_str()) || value.trim().is_empty() {
                continue;
            }
            publication
                .extra
                .insert(name.clone(), value.trim().to_string());
        }
        publication
    }
}

fn collect_authors(
    conn: &Connection,
    candidates: &mut [ImportCandidate],
    index_by_item: &HashMap<i64, usize>,
) -> anyhow::Result<()> {
    let mut stmt = conn.prepare(
        "SELECT ic.itemID, ct.creatorType, c.firstName, c.lastName, c.fieldMode
         FROM itemCreators ic
         JOIN creators c ON c.creatorID = ic.creatorID
         JOIN creatorTypes ct ON ct.creatorTypeID = ic.creatorTypeID
         ORDER BY ic.itemID, ic.orderIndex",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, i64>(4).unwrap_or(0),
        ))
    })?;

    let mut grouped: HashMap<i64, Vec<(String, Author)>> = HashMap::new();
    for row in rows {
        let (item_id, creator_type, first_name, last_name, field_mode) = row?;
        let last = last_name.unwrap_or_default().trim().to_string();
        if last.is_empty() {
            continue;
        }
        let author = if field_mode == 1 {
            // 单字段模式：整个名字存在 lastName
            Author {
                first: String::new(),
                last,
                orcid: None,
            }
        } else {
            Author {
                first: first_name.unwrap_or_default().trim().to_string(),
                last,
                orcid: None,
            }
        };
        grouped
            .entry(item_id)
            .or_default()
            .push((creator_type, author));
    }

    for (item_id, entries) in grouped {
        let Some(&index) = index_by_item.get(&item_id) else {
            continue;
        };
        let authors: Vec<Author> = entries
            .iter()
            .filter(|(creator_type, _)| creator_type == "author")
            .map(|(_, author)| author.clone())
            .collect();
        let chosen = if authors.is_empty() {
            entries
                .iter()
                .filter(|(creator_type, _)| creator_type == "editor")
                .map(|(_, author)| author.clone())
                .collect()
        } else {
            authors
        };
        candidates[index].authors = chosen;
    }
    Ok(())
}

fn collect_tags(
    conn: &Connection,
    candidates: &mut [ImportCandidate],
    index_by_item: &HashMap<i64, usize>,
) -> anyhow::Result<()> {
    let mut stmt = conn.prepare(
        "SELECT it.itemID, t.name
         FROM itemTags it
         JOIN tags t ON t.tagID = it.tagID
         ORDER BY it.itemID",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut grouped: HashMap<i64, Vec<String>> = HashMap::new();
    for row in rows {
        let (item_id, name) = row?;
        grouped.entry(item_id).or_default().push(name);
    }
    for (item_id, names) in grouped {
        if let Some(&index) = index_by_item.get(&item_id) {
            candidates[index].keywords = dedup_strings(&names);
        }
    }
    Ok(())
}

fn collect_notes(
    conn: &Connection,
    candidates: &mut [ImportCandidate],
    index_by_item: &HashMap<i64, usize>,
) -> anyhow::Result<()> {
    let mut stmt =
        conn.prepare("SELECT parentItemID, note FROM itemNotes WHERE parentItemID IS NOT NULL")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut grouped: HashMap<i64, Vec<String>> = HashMap::new();
    for row in rows {
        let (item_id, note) = row?;
        let text = strip_markup(&note);
        if !text.is_empty() {
            grouped.entry(item_id).or_default().push(text);
        }
    }
    for (item_id, notes) in grouped {
        if let Some(&index) = index_by_item.get(&item_id) {
            candidates[index].notes = notes.join("\n\n");
        }
    }
    Ok(())
}

fn collect_attachments(
    conn: &Connection,
    storage_dir: &Path,
    candidates: &mut [ImportCandidate],
    index_by_item: &HashMap<i64, usize>,
) -> anyhow::Result<()> {
    let mut stmt = conn.prepare(
        "SELECT ia.parentItemID, ia.path, ia.contentType, i.key
         FROM itemAttachments ia
         JOIN items i ON i.itemID = ia.itemID
         WHERE ia.parentItemID IS NOT NULL",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;

    for row in rows {
        let (parent_id, path, content_type, attachment_key) = row?;
        let Some(&index) = index_by_item.get(&parent_id) else {
            continue;
        };
        let Some(path) = path else {
            continue;
        };
        let resolved = resolve_attachment_path(&path, storage_dir, &attachment_key);
        let Some(resolved) = resolved else {
            continue;
        };
        let mime = content_type
            .filter(|mime| !mime.is_empty())
            .unwrap_or_else(|| guess_mime(&resolved));
        let role = if mime.eq_ignore_ascii_case("application/pdf") {
            "primary_pdf"
        } else {
            "supplement"
        };
        candidates[index].attachments.push(CandidateAttachment {
            path: resolved,
            role: role.to_string(),
            mime_type: mime,
            // Zotero storage 常有数 GB：只登记原始路径，不复制到当前库
            link: true,
        });
    }
    Ok(())
}

fn resolve_attachment_path(
    path: &str,
    storage_dir: &Path,
    attachment_key: &str,
) -> Option<PathBuf> {
    if let Some(relative) = path.strip_prefix("storage:") {
        let relative = relative.trim_start_matches(['/', '\\']);
        return Some(storage_dir.join(attachment_key).join(relative));
    }
    let candidate = PathBuf::from(path);
    if candidate.is_absolute() {
        Some(candidate)
    } else {
        None
    }
}

fn zotero_item_type(type_name: &str) -> ItemType {
    match type_name {
        "journalArticle" => ItemType::JournalArticle,
        "conferencePaper" => ItemType::ConferencePaper,
        "preprint" => ItemType::Preprint,
        "book" | "bookSection" => ItemType::Book,
        "report" | "thesis" => ItemType::Report,
        "dataset" => ItemType::Dataset,
        "computerProgram" => ItemType::Software,
        _ => ItemType::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn create_fixture(data_dir: &Path) {
        let conn = Connection::open(data_dir.join("zotero.sqlite")).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE itemTypes (itemTypeID INTEGER PRIMARY KEY, typeName TEXT);
            CREATE TABLE items (
                itemID INTEGER PRIMARY KEY,
                key TEXT NOT NULL,
                itemTypeID INTEGER NOT NULL
            );
            CREATE TABLE fields (fieldID INTEGER PRIMARY KEY, fieldName TEXT);
            CREATE TABLE itemDataValues (valueID INTEGER PRIMARY KEY, value TEXT);
            CREATE TABLE itemData (itemID INTEGER, fieldID INTEGER, valueID INTEGER);
            CREATE TABLE creators (
                creatorID INTEGER PRIMARY KEY,
                firstName TEXT,
                lastName TEXT,
                fieldMode INTEGER DEFAULT 0
            );
            CREATE TABLE creatorTypes (creatorTypeID INTEGER PRIMARY KEY, creatorType TEXT);
            CREATE TABLE itemCreators (
                itemID INTEGER,
                creatorID INTEGER,
                creatorTypeID INTEGER,
                orderIndex INTEGER
            );
            CREATE TABLE tags (tagID INTEGER PRIMARY KEY, name TEXT);
            CREATE TABLE itemTags (itemID INTEGER, tagID INTEGER);
            CREATE TABLE itemNotes (itemID INTEGER PRIMARY KEY, parentItemID INTEGER, note TEXT);
            CREATE TABLE itemAttachments (
                itemID INTEGER PRIMARY KEY,
                parentItemID INTEGER,
                path TEXT,
                contentType TEXT
            );
            CREATE TABLE collections (
                collectionID INTEGER PRIMARY KEY,
                key TEXT,
                collectionName TEXT,
                parentCollectionID INTEGER
            );
            CREATE TABLE collectionItems (collectionID INTEGER, itemID INTEGER);
            INSERT INTO collections VALUES (1, 'COLLPARENT', '机器学习', NULL),
                (2, 'COLLCHILD', 'Transformer', 1);
            INSERT INTO collectionItems VALUES (1, 1), (2, 1);
            INSERT INTO itemTypes VALUES (1, 'journalArticle'), (2, 'attachment');
            INSERT INTO items VALUES (1, 'ABCD1234', 1), (2, 'PDFKEY', 2);
            INSERT INTO fields VALUES (1, 'title'), (2, 'date'), (3, 'DOI'), (4, 'publicationTitle'),
                (5, 'volume'), (6, 'issue'), (7, 'pages'), (8, 'publisher'), (9, 'ISSN'), (10, 'language');
            INSERT INTO itemDataValues VALUES (1, 'Attention Is All You Need'), (2, '2017'), (3, '10.5555/attention'),
                (4, 'NeurIPS'), (5, '30'), (6, '2'), (7, '5998-6008'), (8, 'Curran Associates'), (9, '1049-5258'),
                (10, 'en');
            INSERT INTO itemData VALUES (1, 1, 1), (1, 2, 2), (1, 3, 3), (1, 4, 4),
                (1, 5, 5), (1, 6, 6), (1, 7, 7), (1, 8, 8), (1, 9, 9), (1, 10, 10);
            INSERT INTO creators VALUES (1, 'Ashish', 'Vaswani', 0);
            INSERT INTO creatorTypes VALUES (1, 'author');
            INSERT INTO itemCreators VALUES (1, 1, 1, 0);
            INSERT INTO tags VALUES (1, 'transformer');
            INSERT INTO itemTags VALUES (1, 1);
            INSERT INTO itemNotes VALUES (10, 1, '<p>Key note</p>');
            INSERT INTO itemAttachments VALUES (2, 1, 'storage:paper.pdf', 'application/pdf');
            ",
        )
        .unwrap();

        let attachment_dir = data_dir.join("storage").join("PDFKEY");
        fs::create_dir_all(&attachment_dir).unwrap();
        fs::write(attachment_dir.join("paper.pdf"), b"%PDF-1.4").unwrap();
    }

    #[test]
    fn migrates_zotero_library() {
        let dir = tempfile::tempdir().unwrap();
        create_fixture(dir.path());
        let candidates = read_zotero(dir.path()).unwrap();
        assert_eq!(candidates.len(), 1);
        let candidate = &candidates[0];
        assert_eq!(candidate.title, "Attention Is All You Need");
        assert_eq!(candidate.year, Some(2017));
        assert_eq!(candidate.authors.len(), 1);
        assert_eq!(candidate.authors[0].last, "Vaswani");
        assert_eq!(
            candidate.identifiers.get("doi").map(String::as_str),
            Some("10.5555/attention")
        );
        assert_eq!(candidate.keywords, vec!["transformer"]);
        assert_eq!(candidate.notes, "Key note");
        assert_eq!(candidate.publication.volume, "30");
        assert_eq!(candidate.publication.issue, "2");
        assert_eq!(candidate.publication.pages, "5998-6008");
        assert_eq!(candidate.publication.publisher, "Curran Associates");
        assert_eq!(candidate.publication.issn, "1049-5258");
        assert_eq!(candidate.publication.language, "en");
        assert_eq!(candidate.attachments.len(), 1);
        assert!(candidate.attachments[0].path.is_file());
        assert!(candidate.attachments[0].link);
        assert_eq!(candidate.attachments[0].role, "primary_pdf");
    }

    #[test]
    fn imports_zotero_collections_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        create_fixture(dir.path());

        let collections = read_zotero_collections(dir.path()).unwrap();
        assert_eq!(collections.len(), 2);
        let child = collections
            .iter()
            .find(|collection| collection.key == "COLLCHILD")
            .unwrap();
        assert_eq!(child.name, "Transformer");
        assert_eq!(child.parent_key.as_deref(), Some("COLLPARENT"));
        assert_eq!(child.item_keys, vec!["ABCD1234"]);

        let mut store = LibraryStore::open(dir.path()).unwrap();
        let item = crate::models::Item::new(
            "Attention Is All You Need",
            crate::models::ItemType::JournalArticle,
        );
        let item_id = item.id.clone();
        store.upsert_item(item).unwrap();
        let mut mapping = HashMap::new();
        mapping.insert("zotero:ABCD1234".to_string(), item_id.clone());

        let summary = apply_collections(&mut store, &collections, &mapping);
        assert_eq!(summary.groups_created, 2);
        assert_eq!(summary.memberships_added, 2);

        let parent = store
            .groups
            .values()
            .find(|group| group.external_id.as_deref() == Some("zotero:COLLPARENT"))
            .unwrap();
        let child_group = store
            .groups
            .values()
            .find(|group| group.external_id.as_deref() == Some("zotero:COLLCHILD"))
            .unwrap();
        assert_eq!(child_group.parent_id.as_deref(), Some(parent.id.as_str()));
        assert_eq!(child_group.item_ids, vec![item_id.clone()]);

        let summary = apply_collections(&mut store, &collections, &mapping);
        assert_eq!(summary.groups_created, 0);
        assert_eq!(summary.groups_updated, 0);
        assert_eq!(summary.memberships_added, 0);
        assert_eq!(store.groups.len(), 2);
    }
}
