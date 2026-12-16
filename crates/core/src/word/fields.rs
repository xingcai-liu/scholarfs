//! Word 域代码中保存的载荷格式。
//!
//! 域里只记录条目 ID 与样式键，更新时再按 ID 取文献库中的最新元数据，
//! 因此条目改名、补全页码以后重新更新即可同步到文档。

use serde::{Deserialize, Serialize};

pub const CITATION_MARKER: &str = "SCHOLARFS_CITATION";
pub const BIBLIOGRAPHY_MARKER: &str = "SCHOLARFS_BIBLIOGRAPHY";
const PAYLOAD_VERSION: u32 = 1;

/// 域的种类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// 文内引文，域结果是 `(Vaswani & Shazeer, 2017)` 或 `[1]`
    Citation,
    /// 文末文献列表，域结果是多条参考文献
    Bibliography,
}

/// 域代码中的 JSON 载荷
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldPayload {
    #[serde(default = "payload_version")]
    pub v: u32,
    /// 写入时的引文格式键；更新时可以整体切换
    #[serde(default)]
    pub style: String,
    /// 这条引文包含的条目 ID，按勾选顺序
    #[serde(default)]
    pub items: Vec<String>,
    /// 可见文字所在的书签名：Word 不会为 ADDIN 域生成可写的结果区，
    /// 因此渲染结果放在紧随其后的书签里，更新时靠它定位
    #[serde(default)]
    pub bm: String,
}

fn payload_version() -> u32 {
    PAYLOAD_VERSION
}

impl FieldPayload {
    pub fn new(style: impl Into<String>, items: Vec<String>) -> Self {
        Self {
            v: PAYLOAD_VERSION,
            style: style.into(),
            items,
            bm: String::new(),
        }
    }

    pub fn with_bookmark(mut self, bookmark: impl Into<String>) -> Self {
        self.bm = bookmark.into();
        self
    }
}

/// `Fields.Add` 的 Text 参数：Word 会自动补上 `ADDIN` 关键字
pub fn add_text(kind: FieldKind, payload: &FieldPayload) -> String {
    format!("{} {}", marker(kind), encode(payload))
}

/// 改写 `Field.Code.Text` 时需要带完整的关键字
pub fn code_text(kind: FieldKind, payload: &FieldPayload) -> String {
    format!(" ADDIN {} {}", marker(kind), encode(payload))
}

fn marker(kind: FieldKind) -> &'static str {
    match kind {
        FieldKind::Citation => CITATION_MARKER,
        FieldKind::Bibliography => BIBLIOGRAPHY_MARKER,
    }
}

fn encode(payload: &FieldPayload) -> String {
    serde_json::to_string(payload).unwrap_or_default()
}

/// 解析域代码；不是本程序写入的域返回 None
pub fn parse_field_code(code: &str) -> Option<(FieldKind, FieldPayload)> {
    let citation = code.find(CITATION_MARKER);
    let bibliography = code.find(BIBLIOGRAPHY_MARKER);
    let (kind, marker) = match (citation, bibliography) {
        (Some(citation), Some(bibliography)) => {
            if citation <= bibliography {
                (FieldKind::Citation, CITATION_MARKER)
            } else {
                (FieldKind::Bibliography, BIBLIOGRAPHY_MARKER)
            }
        }
        (Some(_), None) => (FieldKind::Citation, CITATION_MARKER),
        (None, Some(_)) => (FieldKind::Bibliography, BIBLIOGRAPHY_MARKER),
        (None, None) => return None,
    };
    let start = code.find(marker)? + marker.len();
    let rest = code[start..].trim_start();
    // Word 会在域代码后附加段落标记等字符，这里只解析第一个 JSON 值
    let payload = serde_json::Deserializer::from_str(rest)
        .into_iter::<FieldPayload>()
        .next()?
        .ok()?;
    Some((kind, payload))
}

/// 按引用出现顺序给条目编号，同一文献只保留首次出现的编号
pub fn assign_numbers<'a>(cited: impl IntoIterator<Item = &'a str>) -> Vec<(String, usize)> {
    let mut ordered: Vec<String> = Vec::new();
    for id in cited {
        if !ordered.iter().any(|existing| existing == id) {
            ordered.push(id.to_string());
        }
    }
    ordered
        .into_iter()
        .enumerate()
        .map(|(index, id)| (id, index + 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_field_payloads() {
        let payload =
            FieldPayload::new("apa", vec!["itm_a".into(), "itm_b".into()]).with_bookmark("SCHOLARFS_X");
        let text = add_text(FieldKind::Citation, &payload);
        assert!(text.starts_with("SCHOLARFS_CITATION "));
        let (kind, parsed) = parse_field_code(&format!(" ADDIN {text} \\* MERGEFORMAT ")).unwrap();
        assert_eq!(kind, FieldKind::Citation);
        assert_eq!(parsed, payload);

        let list = FieldPayload::new("gbt7714", vec!["itm_a".into()]);
        let (kind, parsed) = parse_field_code(&code_text(FieldKind::Bibliography, &list)).unwrap();
        assert_eq!(kind, FieldKind::Bibliography);
        assert_eq!(parsed.style, "gbt7714");
    }

    #[test]
    fn ignores_other_fields_and_trailing_marks() {
        assert!(parse_field_code(" PAGE \\* MERGEFORMAT ").is_none());
        assert!(parse_field_code("").is_none());

        let payload = FieldPayload::new("mla", vec!["itm_a".into()]);
        let code = format!(
            "{}{}",
            add_text(FieldKind::Citation, &payload),
            "\r\u{7}"
        );
        let (kind, parsed) = parse_field_code(&code).unwrap();
        assert_eq!(kind, FieldKind::Citation);
        assert_eq!(parsed.items, vec!["itm_a".to_string()]);
    }

    #[test]
    fn assigns_numbers_by_first_appearance() {
        let numbers = assign_numbers(["itm_b", "itm_a", "itm_b", "itm_c"]);
        assert_eq!(
            numbers,
            vec![
                ("itm_b".to_string(), 1),
                ("itm_a".to_string(), 2),
                ("itm_c".to_string(), 3),
            ]
        );
    }
}
