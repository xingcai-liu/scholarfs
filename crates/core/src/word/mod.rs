//! 与 Word / WPS 文字联动：把文献条目作为域插入文档，并按文献库中的最新元数据
//! 更新文内引文与文献列表。
//!
//! 文档里只保存条目 ID 与样式键，因此修改条目后重新「更新」即可同步；
//! 不需要安装 Office 插件，也不会打开任何网络端口。

mod com;
mod document;
mod fields;

pub use fields::{FieldKind, FieldPayload};

use crate::citation::{CitationStyle, sort_items_for_bibliography};
use crate::models::Item;
use anyhow::{Result, bail};
use document::WordDocument;
use std::collections::{HashMap, HashSet};

/// 生成文献列表时写在列表上方的小标题
const BIBLIOGRAPHY_TITLE: &str = "参考文献";

/// 文档现状：调用方据此准备条目快照
#[derive(Debug, Clone, Default)]
pub struct DocumentInfo {
    pub application: String,
    /// 文内引文域的数量
    pub citations: usize,
    /// 文档中引用到的条目 ID（按首次出现顺序）
    pub cited_ids: Vec<String>,
    pub has_bibliography: bool,
}

/// 一次插入或更新的结果
#[derive(Debug, Clone, Default)]
pub struct WordOutcome {
    pub application: String,
    /// 更新过的文内引文域数量
    pub citations: usize,
    /// 更新过的文献列表域数量
    pub bibliography: usize,
    /// 引用到、但已不在文献库中的条目数量
    pub missing: usize,
}

/// 连接当前文档并读出其中用到的条目 ID，不修改文档内容
pub fn inspect() -> Result<DocumentInfo> {
    let _apartment = com::Apartment::new()?;
    let word = WordDocument::attach()?;
    let fields = word.fields()?;
    let mut citations = 0;
    let mut has_bibliography = false;
    let mut cited = Vec::new();
    for field in &fields {
        match field.kind {
            FieldKind::Citation => {
                citations += 1;
                cited.extend(field.payload.items.iter().cloned());
            }
            FieldKind::Bibliography => has_bibliography = true,
        }
    }
    Ok(DocumentInfo {
        application: word.application.to_string(),
        citations,
        cited_ids: unique_ids(&cited),
        has_bibliography,
    })
}

/// 在光标处插入一条文内引文（可包含多条文献）
pub fn insert_citations(
    style: &CitationStyle,
    item_ids: &[String],
    known: &[Item],
) -> Result<WordOutcome> {
    ensure_style(style)?;
    if item_ids.is_empty() {
        bail!("请先勾选或选中至少一条文献");
    }
    let _apartment = com::Apartment::new()?;
    let word = WordDocument::attach()?;
    word.insert_citation(&FieldPayload::new(style.key.clone(), item_ids.to_vec()))?;
    apply(&word, style, known)
}

/// 按当前引文格式重新渲染文档中的全部引用与文献列表
pub fn refresh(style: &CitationStyle, known: &[Item]) -> Result<WordOutcome> {
    ensure_style(style)?;
    let _apartment = com::Apartment::new()?;
    let word = WordDocument::attach()?;
    apply(&word, style, known)
}

/// 在文末插入文献列表；已存在列表时只做更新
pub fn insert_bibliography(style: &CitationStyle, known: &[Item]) -> Result<WordOutcome> {
    ensure_style(style)?;
    let _apartment = com::Apartment::new()?;
    let word = WordDocument::attach()?;
    let fields = word.fields()?;
    let cited = unique_ids(
        &fields
            .iter()
            .filter(|field| field.kind == FieldKind::Citation)
            .flat_map(|field| field.payload.items.iter().cloned())
            .collect::<Vec<_>>(),
    );
    if cited.is_empty() {
        bail!("文档中还没有文内引文，请先插入至少一条引用");
    }
    if !fields
        .iter()
        .any(|field| field.kind == FieldKind::Bibliography)
    {
        word.append_bibliography(
            &FieldPayload::new(style.key.clone(), cited),
            BIBLIOGRAPHY_TITLE,
        )?;
    }
    apply(&word, style, known)
}

/// 重算编号、重新渲染每条引文与已有文献列表
fn apply(word: &WordDocument, style: &CitationStyle, known: &[Item]) -> Result<WordOutcome> {
    let fields = word.fields()?;
    let library: HashMap<&str, &Item> = known.iter().map(|item| (item.id.as_str(), item)).collect();

    // 数字制按文献在文档中首次出现的顺序编号
    let cited = unique_ids(
        &fields
            .iter()
            .filter(|field| field.kind == FieldKind::Citation)
            .flat_map(|field| field.payload.items.iter().cloned())
            .collect::<Vec<_>>(),
    );
    let numbers: HashMap<&str, usize> = cited
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index + 1))
        .collect();

    let mut missing = HashSet::new();
    let mut citations = 0;
    for field in &fields {
        if field.kind != FieldKind::Citation {
            continue;
        }
        let mut entries = Vec::new();
        for id in &field.payload.items {
            match library.get(id.as_str()) {
                Some(item) => entries.push((*item, numbers[id.as_str()])),
                None => {
                    missing.insert(id.clone());
                }
            }
        }
        let text = if entries.is_empty() {
            "（文献已从库中删除）".to_string()
        } else {
            style.format_in_text(&entries)
        };
        let bookmark = word.write_text(field, &text)?;
        let payload = FieldPayload::new(style.key.clone(), field.payload.items.clone())
            .with_bookmark(bookmark);
        if payload != field.payload {
            WordDocument::rewrite_code(field, &payload)?;
        }
        citations += 1;
    }

    let mut bibliography = 0;
    let list_fields: Vec<_> = fields
        .iter()
        .filter(|field| field.kind == FieldKind::Bibliography)
        .collect();
    if !list_fields.is_empty() {
        let mut items: Vec<&Item> = cited
            .iter()
            .filter_map(|id| library.get(id.as_str()).copied())
            .collect();
        if !style.is_numeric() {
            sort_items_for_bibliography(&mut items);
        }
        let entries: Vec<(&Item, usize)> = items
            .iter()
            .map(|item| {
                let number = numbers.get(item.id.as_str()).copied().unwrap_or(1);
                (*item, number)
            })
            .collect();
        // Word 里段间分隔用 \r，一个书签即可承载整段列表
        let text = style.format_numbered_items(&entries).replace("\n\n", "\r");
        for field in list_fields {
            let bookmark = word.write_text(field, &text)?;
            let payload =
                FieldPayload::new(style.key.clone(), cited.clone()).with_bookmark(bookmark);
            if payload != field.payload {
                WordDocument::rewrite_code(field, &payload)?;
            }
            bibliography += 1;
        }
    }

    Ok(WordOutcome {
        application: word.application.to_string(),
        citations,
        bibliography,
        missing: missing.len(),
    })
}

fn unique_ids(ids: &[String]) -> Vec<String> {
    fields::assign_numbers(ids.iter().map(String::as_str))
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

fn ensure_style(style: &CitationStyle) -> Result<()> {
    if !style.supports_in_text() {
        bail!(
            "{} 是整库交换格式，没有文内引文；请先在「设置」中改用 APA、GB/T 7714 等格式",
            style.label
        );
    }
    Ok(())
}
