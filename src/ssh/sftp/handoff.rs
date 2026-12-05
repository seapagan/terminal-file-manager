use std::io;

use russh::ChannelMsg;
use tokio::io::{self as aio, AsyncWrite, AsyncWriteExt, DuplexStream};

use crate::ssh::channels::SessionChannel;

#[derive(Default)]
pub(super) struct Subsystem {
    pub(super) needs_close: bool,
    pub(super) eof_sent: bool,
}

impl Subsystem {
    pub(super) fn set_needs_close(subsystem: &mut Option<&mut Self>, value: bool) {
        if let Some(state) = subsystem {
            state.needs_close = value;
        }
    }

    pub(super) async fn forward(
        &mut self,
        channel: &mut SessionChannel,
        stream: DuplexStream,
    ) -> io::Result<()> {
        let (mut input, mut output) = aio::split(stream);
        let mut writer = channel.make_writer();
        let send = async {
            aio::copy(&mut input, &mut writer).await?;
            writer.shutdown().await?;
            self.eof_sent = true;
            Ok(())
        };
        let receive = receive(channel, &mut output, &mut self.needs_close);
        tokio::try_join!(send, receive)?;
        Ok(())
    }
}

async fn receive(
    channel: &mut SessionChannel,
    output: &mut (impl AsyncWrite + Unpin),
    needs_close: &mut bool,
) -> io::Result<()> {
    // Russh's AsyncRead closes its message receiver on EOF, hiding a later CLOSE.
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Data { data }) => output.write_all(&data).await?,
            Some(ChannelMsg::Eof) => break,
            Some(ChannelMsg::Close) | None => {
                *needs_close = false;
                break;
            }
            _ => {}
        }
    }
    output.shutdown().await
}
