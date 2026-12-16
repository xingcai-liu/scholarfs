use anyhow::Context as _;
use serde::Deserialize;
use std::cmp::Ordering;
use std::time::Duration;

/// Gitee 仓库地址与发布页面
const GITEE_REPO_API: &str = "https://gitee.com/api/v5/repos/xingcailiu/scholarfs";
const GITEE_RELEASES_PAGE: &str = "https://gitee.com/xingcailiu/scholarfs/releases";
const USER_AGENT: &str = concat!("ScholarFS/", env!("CARGO_PKG_VERSION"));
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// 规范化后的版本号，不含前导 v
    pub version: String,
    /// 发布页面或发布说明链接
    pub url: String,
}

#[derive(Debug, Deserialize)]
struct GiteeRelease {
    tag_name: Option<String>,
    name: Option<String>,
    html_url: Option<String>,
}

/// 查询 Gitee 发布页的最新 Release；仅当版本高于当前版本时返回 Some
pub fn check_latest_release(current_version: &str) -> anyhow::Result<Option<ReleaseInfo>> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(TIMEOUT)
        .build()?;
    let body = fetch_latest_body(&client)?;
    let release = parse_latest_release(&body)?;
    let version = normalize_version(&release_version(&release));
    if version.is_empty() {
        anyhow::bail!("Gitee 发布信息缺少版本号");
    }
    if !is_newer_version(&version, current_version) {
        return Ok(None);
    }
    let url = release
        .html_url
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        .unwrap_or_else(|| GITEE_RELEASES_PAGE.to_string());
    Ok(Some(ReleaseInfo { version, url }))
}

/// 优先使用 latest 接口，失败时回退到发布列表第一条
fn fetch_latest_body(client: &reqwest::blocking::Client) -> anyhow::Result<String> {
    let latest_url = format!("{GITEE_REPO_API}/releases/latest");
    let response = client
        .get(&latest_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .context("请求 Gitee 发布页失败")?;
    let status = response.status();
    let body = response.text().context("读取 Gitee 发布页响应失败")?;
    if status.is_success() && parse_latest_release(&body).is_ok() {
        return Ok(body);
    }

    let list_url = format!("{GITEE_REPO_API}/releases?page=1&per_page=1");
    let response = client
        .get(&list_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .context("请求 Gitee 发布列表失败")?;
    let status = response.status();
    let body = response.text().context("读取 Gitee 发布列表响应失败")?;
    if !status.is_success() {
        anyhow::bail!("Gitee 接口返回 HTTP {status}");
    }
    Ok(body)
}

/// 兼容 latest 接口的对象响应与列表接口的数组响应
fn parse_latest_release(body: &str) -> anyhow::Result<GiteeRelease> {
    let value: serde_json::Value =
        serde_json::from_str(body).context("解析 Gitee 发布信息失败")?;
    let item = match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("Gitee 仓库暂未发布任何版本"))?,
        other => other,
    };
    serde_json::from_value(item).context("解析 Gitee 发布信息失败")
}

fn release_version(release: &GiteeRelease) -> String {
    release
        .tag_name
        .as_deref()
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .or_else(|| release.name.as_deref().map(str::trim))
        .unwrap_or_default()
        .to_string()
}

/// 移除前导 v/V，得到用于展示与比较的版本号
pub fn normalize_version(raw: &str) -> String {
    raw.trim()
        .trim_start_matches(['v', 'V'])
        .trim()
        .to_string()
}

/// 比较点分数字版本号，忽略 -beta / +meta 等后缀，缺失段按 0 处理
pub fn compare_versions(candidate: &str, current: &str) -> Ordering {
    let parse = |version: &str| {
        normalize_version(version)
            .split(['-', '+', ' '])
            .next()
            .unwrap_or_default()
            .split('.')
            .map(|part| part.trim().parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    let left = parse(candidate);
    let right = parse(current);
    let len = left.len().max(right.len());
    for index in 0..len {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        if a != b {
            return a.cmp(&b);
        }
    }
    Ordering::Equal
}

pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Ordering::Greater
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison_handles_prefix_and_missing_segments() {
        assert!(is_newer_version("v0.4.0", "0.3.0"));
        assert!(is_newer_version("0.3.1", "0.3"));
        assert!(is_newer_version("1.0", "0.9.9"));
        assert!(is_newer_version("v0.4.0-beta.1", "0.3.0"));
        assert!(!is_newer_version("v0.3.0", "0.3.0"));
        assert!(!is_newer_version("0.2.9", "0.3.0"));
    }

    #[test]
    fn parse_release_accepts_object_and_array() {
        let object = r#"{"tag_name":"v0.4.0","html_url":"https://gitee.com/xingcailiu/scholarfs/releases/tag/v0.4.0"}"#;
        let release = parse_latest_release(object).unwrap();
        assert_eq!(release_version(&release), "v0.4.0");

        let array = r#"[{"name":"0.5.0","html_url":"https://gitee.com/xingcailiu/scholarfs/releases/tag/v0.5.0"}]"#;
        let release = parse_latest_release(array).unwrap();
        assert_eq!(release_version(&release), "0.5.0");

        assert!(parse_latest_release("[]").is_err());
    }
}
