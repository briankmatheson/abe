//! A connection that does not speak TLS (someone poking the port with `nc`
//! or `curl http://`) gets a bright green thumbs up and a close, instead of
//! a TLS alert that shows as stray bytes; as xdebbied does.

use std::{future::Future, io, pin::Pin, time::Duration};

use axum_server::{accept::Accept, tls_rustls::RustlsAcceptor};
use tokio::{io::AsyncWriteExt, net::TcpStream};

/// What a connection that is not TLS gets.
pub const REPLY: &[u8] = "\x1b[1;92m\u{1F44D}\x1b[0m\r\n".as_bytes();

/// A TLS client speaks first, and its first byte is a handshake record
/// (0x16); anything else, or silence this long, is not TLS.
const FIRST_BYTE_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct ThumbsUp(pub RustlsAcceptor);

impl<S: Send + 'static> Accept<TcpStream, S> for ThumbsUp {
    type Stream = <RustlsAcceptor as Accept<TcpStream, S>>::Stream;
    type Service = <RustlsAcceptor as Accept<TcpStream, S>>::Service;
    type Future = Pin<Box<dyn Future<Output = io::Result<(Self::Stream, Self::Service)>> + Send>>;

    fn accept(&self, stream: TcpStream, service: S) -> Self::Future {
        let inner = self.0.clone();
        Box::pin(async move {
            let mut b = [0u8; 1];
            let tls = matches!(
                tokio::time::timeout(FIRST_BYTE_WAIT, stream.peek(&mut b)).await,
                Ok(Ok(1)) if b[0] == 0x16
            );
            if !tls {
                let mut s = stream;
                let _ = s.write_all(REPLY).await;
                let _ = s.shutdown().await;
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "not a TLS client",
                ));
            }
            inner.accept(stream, service).await
        })
    }
}
