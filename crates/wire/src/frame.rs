//! Length-prefixed messages on reliable streams.

use anyhow::{Result, bail};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_MESSAGE: usize = 1 << 20;

pub async fn read(r: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    read_max(r, MAX_MESSAGE).await
}

pub async fn read_max(r: &mut (impl AsyncRead + Unpin), max: usize) -> Result<Vec<u8>> {
    let n = r.read_u32().await? as usize;
    if n > max {
        bail!("message of {n} bytes exceeds the {max} byte limit");
    }
    let mut buf = vec![0; n];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}

pub async fn write(w: &mut (impl AsyncWrite + Unpin), msg: &[u8]) -> Result<()> {
    let mut buf = Vec::with_capacity(msg.len() + 4);
    buf.extend((msg.len() as u32).to_be_bytes());
    buf.extend(msg);
    w.write_all(&buf).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_json<T: serde::de::DeserializeOwned>(r: &mut (impl AsyncRead + Unpin)) -> Result<T> {
    Ok(serde_json::from_slice(&read_max(r, 16 << 10).await?)?)
}

pub async fn write_json(w: &mut (impl AsyncWrite + Unpin), v: &impl serde::Serialize) -> Result<()> {
    write(w, &serde_json::to_vec(v)?).await
}
