//! Word / WPS 文档操作：枚举域、在光标处插入引文域、生成文献列表域。
//!
//! 实测结论：Word 不会为程序插入的 ADDIN 域生成可写的结果区（`Field.Result`
//! 始终是折叠区间，写入会落到域外或追加），所以渲染结果放在域后面的书签里，
//! 更新时按书签名定位、替换文字，再把书签重建到新文字上。

use super::com::{self, Dispatch, Value};
use super::fields::{self, FieldKind, FieldPayload};
use anyhow::{Result, anyhow};

/// wdFieldAddin：把域代码原样保存在文档里，不依赖任何已注册插件
const WD_FIELD_ADDIN: i32 = 81;
/// wdCollapseEnd
const WD_COLLAPSE_END: i32 = 0;
/// wdStory / wdMove：把光标移到文档末尾
const WD_STORY: i32 = 6;
const WD_MOVE: i32 = 0;
/// Word 书签名最多 40 个字符
const BOOKMARK_PREFIX: &str = "SCHOLARFS_";

/// 文档中一个可识别的 ScholarFS 域
pub struct WordField {
    pub kind: FieldKind,
    pub payload: FieldPayload,
    handle: Dispatch,
}

/// 已连接的文档句柄
pub struct WordDocument {
    app: Dispatch,
    doc: Dispatch,
    pub application: &'static str,
}

impl WordDocument {
    /// 连接当前正在运行的 Word 或 WPS 文字及其活动文档（不会自动启动它们）
    pub fn attach() -> Result<Self> {
        let (app, application) = com::attach()?;
        let doc = app
            .object("ActiveDocument")
            .map_err(|_| anyhow!("{application} 中没有打开的文档，请先新建或打开一个文档"))?;
        Ok(Self {
            app,
            doc,
            application,
        })
    }

    /// 按文档顺序返回所有本程序写入的域
    pub fn fields(&self) -> Result<Vec<WordField>> {
        let collection = self.doc.object("Fields")?;
        let count = collection.number("Count")?;
        let mut result = Vec::new();
        for index in 1..=count {
            let handle = collection
                .call("Item", vec![Value::Int(index)])?
                .into_object()?;
            let code = handle.object("Code")?.text("Text")?;
            if let Some((kind, payload)) = fields::parse_field_code(&code) {
                // 旧版本插入的域可能仍处于「显示域代码」状态，一并纠正
                let _ = handle.set("ShowCodes", Value::Bool(false));
                result.push(WordField {
                    kind,
                    payload,
                    handle,
                });
            }
        }
        Ok(result)
    }

    /// 在光标处插入引文域（先折叠选区，避免覆盖已选中的文字）
    pub fn insert_citation(&self, payload: &FieldPayload) -> Result<WordField> {
        let selection = self.app.object("Selection")?;
        selection.call("Collapse", vec![Value::Int(WD_COLLAPSE_END)])?;
        let range = selection.object("Range")?;
        self.add_field(range, FieldKind::Citation, payload)
    }

    /// 在文档末尾插入标题与文献列表域
    pub fn append_bibliography(
        &self,
        payload: &FieldPayload,
        title: &str,
    ) -> Result<WordField> {
        let selection = self.app.object("Selection")?;
        selection.call("EndKey", vec![Value::Int(WD_STORY), Value::Int(WD_MOVE)])?;
        selection.call("TypeParagraph", Vec::new())?;
        selection.call("TypeText", vec![Value::Text(format!("{title}\r"))])?;
        let range = selection.object("Range")?;
        self.add_field(range, FieldKind::Bibliography, payload)
    }

    fn add_field(
        &self,
        range: Dispatch,
        kind: FieldKind,
        payload: &FieldPayload,
    ) -> Result<WordField> {
        let collection = self.doc.object("Fields")?;
        let field = collection
            .call(
                "Add",
                vec![
                    Value::Object(range),
                    Value::Int(WD_FIELD_ADDIN),
                    Value::Text(fields::add_text(kind, payload)),
                ],
            )?
            .into_object()?;
        // 锁定域，避免 F9 或打印时被 Word 重新求值破坏载荷
        let _ = field.set("Locked", Value::Bool(true));
        // Fields.Add 创建后默认显示域代码，需显式关闭以显示结果文字
        let _ = field.set("ShowCodes", Value::Bool(false));
        Ok(WordField {
            kind,
            payload: payload.clone(),
            handle: field,
        })
    }

    /// 域结果位置：新引用的可见文字从这里开始写
    fn anchor(field: &WordField) -> Result<i32> {
        field.handle.object("Result")?.number("Start")
    }

    /// 写入或替换可见文字，返回承载它的书签名。
    /// 书签存在时替换其中文字；否则从域结果位置插入（新引用或书签被删）。
    pub fn write_text(&self, field: &WordField, text: &str) -> Result<String> {
        let bookmarks = self.doc.object("Bookmarks")?;
        let name = if field.payload.bm.is_empty() {
            new_bookmark_name()
        } else {
            field.payload.bm.clone()
        };
        let existing = if field.payload.bm.is_empty() {
            None
        } else {
            let exists = bookmarks
                .call("Exists", vec![Value::Text(name.clone())])?
                .into_bool()?;
            if exists {
                Some(
                    bookmarks
                        .call("Item", vec![Value::Text(name.clone())])?
                        .into_object()?
                        .object("Range")?,
                )
            } else {
                None
            }
        };

        let start = match existing {
            Some(range) => {
                // 整体替换会让 Word 删除书签，稍后按新长度重建
                let start = range.number("Start")?;
                range.set("Text", Value::Text(text.to_string()))?;
                start
            }
            None => {
                let start = Self::anchor(field)?;
                self.range(start, start)?
                    .set("Text", Value::Text(text.to_string()))?;
                start
            }
        };

        let end = start + utf16_len(text);
        if end > start {
            bookmarks.call(
                "Add",
                vec![
                    Value::Text(name.clone()),
                    Value::Object(self.range(start, end)?),
                ],
            )?;
        }
        Ok(name)
    }

    /// 把域代码改写成当前载荷（切换样式或新分配书签名时使用）
    pub fn rewrite_code(field: &WordField, payload: &FieldPayload) -> Result<()> {
        let _ = field.handle.set("Locked", Value::Bool(false));
        let outcome = field
            .handle
            .object("Code")?
            .set("Text", Value::Text(fields::code_text(field.kind, payload)));
        let _ = field.handle.set("Locked", Value::Bool(true));
        // 改写域代码会让 Word 重新显示代码，改完再切回结果文字
        let _ = field.handle.set("ShowCodes", Value::Bool(false));
        outcome
    }

    fn range(&self, start: i32, end: i32) -> Result<Dispatch> {
        self.doc
            .call("Range", vec![Value::Int(start), Value::Int(end)])?
            .into_object()
    }
}

fn new_bookmark_name() -> String {
    format!(
        "{BOOKMARK_PREFIX}{}",
        ulid::Ulid::new().to_string().to_lowercase()
    )
}

/// Word 的 Range 位置按 UTF-16 码元计数
fn utf16_len(text: &str) -> i32 {
    text.encode_utf16().count() as i32
}
