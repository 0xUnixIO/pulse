//! 消息帧读写：4 字节大端长度加一段 JSON。

use pulse_api::wire::{self, FrameError};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::LinkError;

pub struct FrameReader<R> {
    inner: R,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub fn new(inner: R) -> Self {
        Self { inner }
    }

    /// 读下一条消息。对方在两条消息之间正常关闭时返回 `None`。
    pub async fn read<T: DeserializeOwned>(&mut self) -> Result<Option<T>, LinkError> {
        let mut header = [0u8; 4];
        match self.inner.read(&mut header[..1]).await? {
            0 => return Ok(None),
            _ => self.inner.read_exact(&mut header[1..]).await?,
        };
        let len = wire::frame_len(header)?;
        let mut body = vec![0; len];
        self.inner.read_exact(&mut body).await?;
        Ok(Some(wire::decode(&body)?))
    }
}

pub struct FrameWriter<W> {
    inner: W,
}

impl<W: AsyncWrite + Unpin> FrameWriter<W> {
    pub fn new(inner: W) -> Self {
        Self { inner }
    }

    pub async fn write<T: Serialize>(&mut self, msg: &T) -> Result<(), LinkError> {
        self.write_encoded(&encode(msg)?).await
    }

    /// 写一条已经用 [`encode`] 编好的消息。
    pub async fn write_encoded(&mut self, frame: &[u8]) -> Result<(), LinkError> {
        self.inner.write_all(frame).await?;
        self.inner.flush().await?;
        Ok(())
    }

    pub async fn shutdown(&mut self) -> Result<(), LinkError> {
        Ok(self.inner.shutdown().await?)
    }
}

pub fn encode<T: Serialize>(msg: &T) -> Result<Vec<u8>, FrameError> {
    wire::encode(msg)
}

#[cfg(test)]
mod tests {
    use pulse_api::wire::{NodeMessage, PanelMessage};

    use super::*;

    #[tokio::test]
    async fn frames_round_trip_and_eof_is_clean() {
        let (a, b) = tokio::io::duplex(64);
        let (mut w, mut r) = (FrameWriter::new(a), FrameReader::new(b));
        let send = tokio::spawn(async move {
            // 比管道缓冲大的消息要分多次读写
            for nonce in [1, u64::MAX] {
                w.write(&PanelMessage::Ping { nonce }).await.unwrap();
            }
            w.write(&NodeMessage::Pong { nonce: 7 }).await.unwrap();
        });
        assert_eq!(r.read::<PanelMessage>().await.unwrap(), Some(PanelMessage::Ping { nonce: 1 }));
        assert_eq!(r.read::<PanelMessage>().await.unwrap(), Some(PanelMessage::Ping { nonce: u64::MAX }));
        assert_eq!(r.read::<NodeMessage>().await.unwrap(), Some(NodeMessage::Pong { nonce: 7 }));
        send.await.unwrap();
        assert_eq!(r.read::<NodeMessage>().await.unwrap(), None);
    }

    #[tokio::test]
    async fn bad_frames_are_errors() {
        let (mut a, b) = tokio::io::duplex(64);
        let mut r = FrameReader::new(b);
        a.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
        assert!(matches!(r.read::<NodeMessage>().await, Err(LinkError::Frame(FrameError::TooLarge(_)))));

        let (mut a, b) = tokio::io::duplex(64);
        let mut r = FrameReader::new(b);
        a.write_all(&[0, 0, 0, 2, b'{', b'}']).await.unwrap();
        assert!(matches!(r.read::<NodeMessage>().await, Err(LinkError::Frame(FrameError::Json(_)))));

        // 长度头写到一半断开
        let (mut a, b) = tokio::io::duplex(64);
        let mut r = FrameReader::new(b);
        a.write_all(&[0, 0]).await.unwrap();
        drop(a);
        assert!(matches!(r.read::<NodeMessage>().await, Err(LinkError::Io(_))));
    }
}
