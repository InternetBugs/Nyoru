//! STUN Binding (RFC 8489) for the desktop address picker.
//! The circle listens on TCP, so only the IP from a UDP response is relevant.
use std::{net::IpAddr, time::Duration};
use tokio::{
    net::{UdpSocket, lookup_host},
    task::JoinSet,
    time::timeout,
};

const DOMESTIC: [&str; 2] = ["stun.miwifi.com:3478", "stun.chat.bilibili.com:3478"];
const OVERSEAS: [&str; 2] = ["stun.cloudflare.com:3478", "stun.l.google.com:19302"];
const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];

pub async fn discover(region: &str, ipv6: bool) -> Result<String, String> {
    let servers = match region {
        "domestic" => DOMESTIC,
        "overseas" => OVERSEAS,
        _ => return Err("未知的 STUN 区域".into()),
    };
    if std::env::var_os("NYORU_CIRCLE_LOOPBACK").is_some() {
        return Ok(String::new());
    }
    let mut probes = JoinSet::new();
    for server in servers {
        probes.spawn(query(server, ipv6));
    }
    // Dropping the set cancels the other probe, including a stalled DNS lookup.
    let first = async {
        while let Some(result) = probes.join_next().await {
            if let Ok(Some(address)) = result {
                return address.to_string();
            }
        }
        String::new()
    };
    Ok(timeout(Duration::from_secs(3), first)
        .await
        .unwrap_or_default())
}

async fn query(server: &str, ipv6: bool) -> Option<IpAddr> {
    let endpoint = lookup_host(server)
        .await
        .ok()?
        .find(|addr| addr.is_ipv6() == ipv6)?;
    let socket = UdpSocket::bind(if ipv6 { "[::]:0" } else { "0.0.0.0:0" })
        .await
        .ok()?;
    socket.connect(endpoint).await.ok()?;

    let mut request = [0u8; 20];
    request[1] = 1;
    request[4..8].copy_from_slice(&COOKIE);
    getrandom::fill(&mut request[8..]).ok()?;
    let mut buf = [0u8; 2048];
    for wait in [600, 1200] {
        socket.send(&request).await.ok()?;
        let receive = async {
            loop {
                let len = socket.recv(&mut buf).await.ok()?;
                if let Some(ip) = mapped_ip(&buf[..len], &request) {
                    return Some(ip);
                }
            }
        };
        if let Ok(result) = timeout(Duration::from_millis(wait), receive).await {
            return result;
        }
    }
    None
}

fn mapped_ip(packet: &[u8], request: &[u8; 20]) -> Option<IpAddr> {
    let (header, mut attrs) = packet.split_at_checked(20)?;
    if header[..2] != [0x01, 0x01]
        || header[4..] != request[4..]
        || attrs.len() != u16::from_be_bytes([header[2], header[3]]) as usize
        || !attrs.len().is_multiple_of(4)
    {
        return None;
    }
    let mut mapped = None;
    let mut xor_mapped = None;
    while !attrs.is_empty() {
        let (attr, rest) = attrs.split_at_checked(4)?;
        let kind = u16::from_be_bytes([attr[0], attr[1]]);
        let len = u16::from_be_bytes([attr[2], attr[3]]) as usize;
        let value = rest.get(..len)?;
        attrs = rest.get(len.next_multiple_of(4)..)?;
        if !matches!(kind, 0x0001 | 0x0020) {
            continue;
        }
        let mut bytes = [0; 16];
        let ip = value.get(4..)?;
        match (value[1], ip.len()) {
            (1, 4) | (2, 16) => {}
            _ => return None,
        }
        bytes[..ip.len()].copy_from_slice(ip);
        if kind == 0x0020 {
            for (byte, mask) in bytes.iter_mut().zip(&header[4..]) {
                *byte ^= mask;
            }
        }
        let address = if ip.len() == 4 {
            IpAddr::from([bytes[0], bytes[1], bytes[2], bytes[3]])
        } else {
            IpAddr::from(bytes).to_canonical()
        };
        if kind == 0x0020 {
            xor_mapped = Some(address);
        } else {
            mapped = Some(address);
        }
    }
    let ip = xor_mapped.or(mapped)?;
    let usable = match ip {
        IpAddr::V4(v4) => !v4.is_link_local() && !v4.is_broadcast(),
        IpAddr::V6(v6) => !v6.is_unicast_link_local(),
    };
    (usable && !ip.is_unspecified() && !ip.is_multicast() && !ip.is_loopback()).then_some(ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn success(request: &[u8], attrs: &[u8]) -> Vec<u8> {
        let mut message = request.to_vec();
        message[..2].copy_from_slice(&[1, 1]);
        message[2..4].copy_from_slice(&(attrs.len() as u16).to_be_bytes());
        message.extend_from_slice(attrs);
        message
    }

    #[tokio::test]
    async fn ignores_unrelated_responses_and_uses_xor_address_over_legacy() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let endpoint = server.local_addr().unwrap().to_string();
        let reply = async {
            let mut request = [0; 20];
            let (n, peer) = server.recv_from(&mut request).await.unwrap();
            assert_eq!(n, 20);
            assert_eq!(request[..4], [0, 1, 0, 0]);
            assert_eq!(request[4..8], COOKIE);
            let mut attrs = vec![0x80, 0x22, 0, 1, b'A', 0, 0, 0]; // padded SOFTWARE
            attrs.extend([0, 1, 0, 8, 0, 1, 1, 2, 192, 0, 2, 1]);
            attrs.extend([0, 0x20, 0, 8, 0, 1, 3, 4]);
            attrs.extend([203 ^ 0x21, 0x12, 113 ^ 0xa4, 9 ^ 0x42]);
            let mut packet = success(&request, &attrs);
            packet[19] ^= 1;
            server.send_to(&packet, peer).await.unwrap();
            packet[19] ^= 1;
            server.send_to(&packet, peer).await.unwrap();
        };
        let (ip, _) = tokio::join!(query(&endpoint, false), reply);
        assert_eq!(ip, Some(IpAddr::from([203, 0, 113, 9])));
    }

    #[test]
    fn decodes_ipv6_and_rejects_truncation_or_wrong_transaction() {
        let mut request = [0x55; 20];
        request[4..8].copy_from_slice(&COOKIE);
        let mut attr = vec![0, 0x20, 0, 20, 0, 2, 1, 2];
        let ip = "2001:db8::8".parse::<std::net::Ipv6Addr>().unwrap();
        attr.extend(
            ip.octets()
                .iter()
                .zip(&request[4..])
                .map(|(byte, mask)| byte ^ mask),
        );
        let packet = success(&request, &attr);
        assert_eq!(mapped_ip(&packet, &request), Some(IpAddr::V6(ip)));
        for n in 0..packet.len() {
            assert!(mapped_ip(&packet[..n], &request).is_none());
        }
        request[8] ^= 1;
        assert!(mapped_ip(&packet, &request).is_none());
    }

    #[test]
    fn accepts_legacy_mapped_ip_and_discards_invalid_or_local_values() {
        let request = [0; 20];
        let mut attr = [0, 1, 0, 8, 0, 1, 1, 2, 192, 0, 2, 7];
        let parse = |a: &[u8]| mapped_ip(&success(&request, a), &request);
        assert_eq!(parse(&attr), Some(IpAddr::from([192, 0, 2, 7])));
        attr[8] = 127;
        assert_eq!(parse(&attr), None);
        attr[3] = 20;
        assert_eq!(parse(&attr), None);
    }
}
