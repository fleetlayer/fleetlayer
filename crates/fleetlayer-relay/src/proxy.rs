//! The PROXY protocol header a TCP load balancer puts before each connection (v1 text or v2 binary, as HAProxy
//! defines them), giving the client's address. Only the address is kept: limits count by it.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use tokio::io::{AsyncRead, AsyncReadExt};

const V2_SIGNATURE: &[u8; 12] = b"\r\n\r\n\0\r\nQUIT\n";
/// The longest v1 line, CRLF included (the specification's own bound).
const V1_MAX: usize = 107;
/// The longest v2 header accepted: addresses and a few TLVs. Load balancers send far less.
const V2_MAX: usize = 16 + 512;

/// Reads the header from `r`. Returns the client's address (none for a LOCAL or UNKNOWN header: a health check from
/// the load balancer itself) and any bytes read past the header, which belong to the connection.
pub async fn read<R: AsyncRead + Unpin>(r: &mut R) -> anyhow::Result<(Option<IpAddr>, Vec<u8>)> {
    let mut buf = Vec::with_capacity(256);
    loop {
        if let Some((addr, used)) = parse(&buf)? {
            return Ok((addr, buf.split_off(used)));
        }
        anyhow::ensure!(buf.len() < V2_MAX, "PROXY header too long");
        let mut chunk = [0u8; 256];
        let n = r.read(&mut chunk).await?;
        anyhow::ensure!(n > 0, "connection closed inside the PROXY header");
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// The header in `buf`: `None` while more bytes are needed, else the address and how many bytes it took.
pub fn parse(buf: &[u8]) -> anyhow::Result<Option<(Option<IpAddr>, usize)>> {
    if buf.len() < 6 {
        anyhow::ensure!(V2_SIGNATURE.starts_with(buf) || b"PROXY ".starts_with(buf), "no PROXY header");
        return Ok(None);
    }
    if buf.starts_with(b"PROXY ") {
        return v1(buf);
    }
    anyhow::ensure!(V2_SIGNATURE.starts_with(&buf[..buf.len().min(12)]), "no PROXY header");
    v2(buf)
}

fn v1(buf: &[u8]) -> anyhow::Result<Option<(Option<IpAddr>, usize)>> {
    let Some(end) = buf.windows(2).take(V1_MAX - 1).position(|w| w == b"\r\n") else {
        anyhow::ensure!(buf.len() < V1_MAX, "PROXY v1 line too long");
        return Ok(None);
    };
    let line = std::str::from_utf8(&buf[..end])?;
    let parts: Vec<&str> = line.split(' ').collect();
    let addr = match parts.get(1).copied() {
        Some("UNKNOWN") => None,
        Some("TCP4" | "TCP6") => {
            anyhow::ensure!(parts.len() == 6, "PROXY v1 line has {} fields", parts.len());
            Some(parts[2].parse::<IpAddr>()?)
        }
        other => anyhow::bail!("PROXY v1 protocol {other:?}"),
    };
    Ok(Some((addr, end + 2)))
}

fn v2(buf: &[u8]) -> anyhow::Result<Option<(Option<IpAddr>, usize)>> {
    if buf.len() < 16 {
        return Ok(None);
    }
    let (ver_cmd, family) = (buf[12], buf[13]);
    anyhow::ensure!(ver_cmd >> 4 == 2, "PROXY v2 version {}", ver_cmd >> 4);
    let len = u16::from_be_bytes([buf[14], buf[15]]) as usize;
    anyhow::ensure!(16 + len <= V2_MAX, "PROXY v2 header too long");
    if buf.len() < 16 + len {
        return Ok(None);
    }
    let body = &buf[16..16 + len];
    let addr = match (ver_cmd & 0x0f, family >> 4) {
        (0, _) => None, // LOCAL: the load balancer's own connection
        (1, 1) => {
            anyhow::ensure!(body.len() >= 12, "PROXY v2 IPv4 addresses cut short");
            Some(IpAddr::V4(Ipv4Addr::new(body[0], body[1], body[2], body[3])))
        }
        (1, 2) => {
            anyhow::ensure!(body.len() >= 36, "PROXY v2 IPv6 addresses cut short");
            let octets: [u8; 16] = body[..16].try_into().expect("16 bytes");
            Some(IpAddr::V6(Ipv6Addr::from(octets)))
        }
        (1, 0) => None, // UNSPEC
        (cmd, fam) => anyhow::bail!("PROXY v2 command {cmd} family {fam}"),
    };
    Ok(Some((addr, 16 + len)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v2_header(cmd: u8, family: u8, body: &[u8]) -> Vec<u8> {
        let mut h = V2_SIGNATURE.to_vec();
        h.push(0x20 | cmd);
        h.push(family);
        h.extend_from_slice(&(body.len() as u16).to_be_bytes());
        h.extend_from_slice(body);
        h
    }

    #[tokio::test]
    async fn v1_gives_the_address_and_keeps_what_follows() {
        let mut input: &[u8] = b"PROXY TCP4 203.0.113.7 198.51.100.1 51234 443\r\n\x16\x03\x01rest";
        let (addr, rest) = read(&mut input).await.unwrap();
        assert_eq!(addr, Some("203.0.113.7".parse().unwrap()));
        assert_eq!(rest, b"\x16\x03\x01rest");
        let mut input: &[u8] = b"PROXY TCP6 2001:db8::1 2001:db8::2 1 443\r\n";
        assert_eq!(read(&mut input).await.unwrap().0, Some("2001:db8::1".parse().unwrap()));
        let mut input: &[u8] = b"PROXY UNKNOWN\r\nX";
        assert_eq!(read(&mut input).await.unwrap(), (None, b"X".to_vec()));
    }

    #[tokio::test]
    async fn v2_gives_the_address_for_both_families_and_none_for_local() {
        let mut body = vec![203, 0, 113, 9, 198, 51, 100, 1, 0xc8, 0x1e, 0x01, 0xbb];
        body.extend_from_slice(&[0x04, 0x00, 0x01, 0x00]); // a TLV, skipped
        let mut input = v2_header(1, 0x11, &body);
        input.extend_from_slice(b"\x16tls");
        let (addr, rest) = read(&mut input.as_slice()).await.unwrap();
        assert_eq!(addr, Some("203.0.113.9".parse().unwrap()));
        assert_eq!(rest, b"\x16tls");

        let mut body = "2001:db8::5".parse::<Ipv6Addr>().unwrap().octets().to_vec();
        body.extend_from_slice(&[0; 20]);
        assert_eq!(
            read(&mut v2_header(1, 0x21, &body).as_slice()).await.unwrap().0,
            Some("2001:db8::5".parse().unwrap())
        );
        assert_eq!(read(&mut v2_header(0, 0x00, &[]).as_slice()).await.unwrap(), (None, vec![]));
    }

    #[tokio::test]
    async fn anything_else_is_refused() {
        for bad in [
            &b"\x16\x03\x01\x02\x00\x01\x00"[..],
            b"GET / HTTP/1.1\r\n",
            b"PROXY HTTP x\r\n",
            b"PROXY TCP4 nonsense\r\n",
        ] {
            assert!(read(&mut &bad[..]).await.is_err(), "{bad:?}");
        }
        let long = [b"PROXY TCP4 ".as_slice(), &[b'1'; 200]].concat();
        assert!(read(&mut long.as_slice()).await.is_err());
        let mut cut: &[u8] = b"PROXY TCP4 1.2.3.4";
        assert!(read(&mut cut).await.is_err(), "closed before the end");
    }

    #[test]
    fn a_header_arriving_a_byte_at_a_time_waits_for_the_rest() {
        let full = b"PROXY TCP4 203.0.113.7 198.51.100.1 51234 443\r\n";
        for n in 0..full.len() {
            assert_eq!(parse(&full[..n]).unwrap(), None, "{n}");
        }
        assert!(parse(full).unwrap().is_some());
    }
}
