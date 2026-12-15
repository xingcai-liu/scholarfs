//! 由浏览器启动的 Native Messaging 进程。标准输出仅用于带长度前缀的 JSON。
#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use anyhow::Context;
    use scholarfs_core::connector::{relay, write_error};

    let origin = std::env::args().nth(1).context("缺少浏览器扩展来源")?;
    let mut output = std::io::stdout().lock();
    if let Err(err) = relay(&origin, &mut std::io::stdin().lock(), &mut output) {
        write_error(&mut output, &err)?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!("索栈 ScholarFS Connector 目前仅支持 Windows")
}
