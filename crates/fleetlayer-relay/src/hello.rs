//! The name a TLS client asks for (SNI), read from its ClientHello without answering it. Every byte read is kept,
//! so the connection can be passed on whole to whoever holds the name's certificate.

use tokio::io::{AsyncRead, AsyncReadExt};

/// The most read while looking for a ClientHello. Real ones, post-quantum key shares included, are a few kilobytes.
const MAX_HELLO: usize = 32 * 1024;

/// Reads from `r`, appending to `buf` (which may already hold bytes read past a PROXY header), until a whole
/// ClientHello is in. Returns its server name, normalised, or none when it names none.
pub async fn read_sni<R: AsyncRead + Unpin>(r: &mut R, buf: &mut Vec<u8>) -> anyhow::Result<Option<String>> {
    let mut acceptor = rustls::server::Acceptor::default();
    let mut fed = 0;
    loop {
        while fed < buf.len() {
            let mut rest = &buf[fed..];
            let n = acceptor.read_tls(&mut rest)?;
            anyhow::ensure!(n > 0, "the ClientHello doesn't fit");
            fed += n;
            match acceptor.accept() {
                Ok(Some(accepted)) => {
                    return Ok(match accepted.client_hello().server_name() {
                        Some(name) => Some(fleetlayer_tls::normalise(name)?),
                        None => None,
                    });
                }
                Ok(None) => {}
                Err((e, _alert)) => anyhow::bail!("not a TLS ClientHello: {e}"),
            }
        }
        anyhow::ensure!(buf.len() < MAX_HELLO, "no ClientHello in the first {MAX_HELLO} bytes");
        let mut chunk = [0u8; 4096];
        let n = r.read(&mut chunk).await?;
        anyhow::ensure!(n > 0, "connection closed before its ClientHello");
        buf.extend_from_slice(&chunk[..n]);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::*;

    /// The bytes a real rustls client sends first, asking for `name`.
    pub(crate) fn client_hello(name: &str) -> Vec<u8> {
        let roots = rustls::RootCertStore::empty();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut conn = rustls::ClientConnection::new(Arc::new(config), name.to_owned().try_into().unwrap()).unwrap();
        let mut out = Vec::new();
        while conn.wants_write() {
            conn.write_tls(&mut out).unwrap();
        }
        out
    }

    #[tokio::test]
    async fn the_name_comes_out_and_every_byte_is_kept() {
        let hello = client_hello("K7M2QX9FPA.Fleetlayer.Link");
        let input = [hello.as_slice(), b"after"].concat();
        let mut buf = Vec::new();
        let name = read_sni(&mut input.as_slice(), &mut buf).await.unwrap();
        assert_eq!(name.as_deref(), Some("k7m2qx9fpa.fleetlayer.link"));
        assert!(input.starts_with(&buf), "kept bytes are the stream's own, in order");
        assert!(buf.len() >= hello.len());
    }

    #[tokio::test]
    async fn a_hello_split_into_pieces_or_after_proxy_leftovers_still_reads() {
        let hello = client_hello("a.example.com");
        let (first, rest) = hello.split_at(7);
        let mut buf = first.to_vec();
        let (mut tx, mut rx) = tokio::io::duplex(64);
        let rest = rest.to_vec();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            for piece in rest.chunks(5) {
                tx.write_all(piece).await.unwrap();
            }
        });
        assert_eq!(read_sni(&mut rx, &mut buf).await.unwrap().as_deref(), Some("a.example.com"));
        assert_eq!(buf, hello);
    }

    #[tokio::test]
    async fn plain_http_and_closed_connections_are_refused() {
        let mut buf = Vec::new();
        assert!(read_sni(&mut &b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"[..], &mut buf).await.is_err());
        let hello = client_hello("a.example.com");
        let mut buf = Vec::new();
        assert!(read_sni(&mut &hello[..hello.len() - 3], &mut buf).await.is_err());
    }
}
