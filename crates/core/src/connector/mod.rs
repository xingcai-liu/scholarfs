//! Chromium Native Messaging 与桌面端复用同一帧格式，均不打开网络监听端口。
mod server;
pub use server::{Connector, LibraryRequest};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;
use uds_windows::UnixStream;

const REQUEST_LIMIT: usize = 4096;
const RESPONSE_LIMIT: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(90);

fn socket_path() -> Result<PathBuf> {
    let profile = std::env::var_os("LOCALAPPDATA").context("未找到 LOCALAPPDATA")?;
    Ok(PathBuf::from(profile)
        .join("ScholarFS")
        .join("connector.sock"))
}

fn read_frame(reader: &mut impl Read, limit: usize) -> Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    if reader.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..])?;
    let size = u32::from_ne_bytes(header) as usize;
    ensure!(
        (1..=limit).contains(&size),
        "消息长度 {size} 不在 1 到 {limit} 字节范围内"
    );
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    Ok(Some(body))
}

fn write_frame(writer: &mut impl Write, body: &[u8]) -> Result<()> {
    ensure!(
        body.len() <= RESPONSE_LIMIT,
        "消息超过 1 MiB，请减少分组数量或名称长度"
    );
    writer.write_all(&(body.len() as u32).to_ne_bytes())?;
    writer.write_all(body)?;
    writer.flush()?;
    Ok(())
}

#[derive(Serialize)]
struct Failure<'a> {
    error: &'a str,
}

pub fn write_error(writer: &mut impl Write, error: &anyhow::Error) -> Result<()> {
    let details = format!("{error:#}");
    write_frame(writer, &serde_json::to_vec(&Failure { error: &details })?)
}

#[derive(Deserialize)]
struct Manifest {
    allowed_origins: Vec<String>,
}

/// 一个扩展弹窗独占一条连接。确认时不会重新定位文献库或重新获取文献。
pub fn relay(origin: &str, input: &mut impl Read, output: &mut impl Write) -> Result<()> {
    let manifest: Manifest =
        serde_json::from_str(include_str!("../../../../browser/native-host.json"))?;
    ensure!(
        manifest.allowed_origins.iter().any(|entry| entry == origin),
        "未授权的浏览器扩展"
    );
    let Some(preview) = read_frame(input, REQUEST_LIMIT)? else {
        return Ok(());
    };
    let mut stream = UnixStream::connect(socket_path()?)
        .context("无法连接索栈 ScholarFS，请先启动支持浏览器导入的桌面版")?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    exchange(&mut stream, &preview, output)?;
    if let Some(save) = read_frame(input, REQUEST_LIMIT)? {
        exchange(&mut stream, &save, output)?;
    }
    Ok(())
}

fn exchange(stream: &mut UnixStream, request: &[u8], output: &mut impl Write) -> Result<()> {
    write_frame(stream, request)?;
    let body =
        read_frame(stream, RESPONSE_LIMIT)?.context("与索栈 ScholarFS 的连接已关闭，请重新预览")?;
    write_frame(output, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_host_rejects_untrusted_origins_and_bad_frames() {
        let mut out = Vec::new();
        assert!(relay("chrome-extension://untrusted/", &mut &[0; 4][..], &mut out).is_err());
        assert!(out.is_empty());
        for header in [0_u32, REQUEST_LIMIT as u32 + 1, u32::MAX] {
            assert!(read_frame(&mut &header.to_ne_bytes()[..], REQUEST_LIMIT).is_err());
        }
        let mut frame = Vec::new();
        let payload = r#"{"action":"save","group_id":"积雪"}"#.as_bytes();
        write_frame(&mut frame, payload).unwrap();
        assert_eq!(
            read_frame(&mut &frame[..], REQUEST_LIMIT).unwrap().unwrap(),
            payload
        );
        assert!(read_frame(&mut &frame[..frame.len() - 1], REQUEST_LIMIT).is_err());
    }
}
