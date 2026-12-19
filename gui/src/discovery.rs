//! Find FTP servers on the local /24 network, and flag the ones that look
//! like an Xbox 360 dashboard (Aurora, FreeStyle Dash, DashLaunch, XeX menu).

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Found {
    pub ip: Ipv4Addr,
    pub banner: String,
    pub likely_xbox: bool,
}

/// The address of the interface that would carry traffic to the internet.
/// No packet is sent: connecting a UDP socket only picks a route.
pub fn local_ipv4() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?; // TEST-NET-1, never routed anywhere
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

pub fn looks_like_xbox(banner: &str) -> bool {
    let b = banner.to_lowercase();
    ["aurora", "fsd", "freestyle", "xbox", "dashlaunch", "xex", "xbdm", "360"]
        .iter()
        .any(|k| b.contains(k))
}

fn probe(ip: Ipv4Addr, port: u16) -> Option<Found> {
    let addr = SocketAddr::new(IpAddr::V4(ip), port);
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(400)).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(1500))).ok()?;
    let mut buf = [0u8; 512];
    let n = s.read(&mut buf).unwrap_or(0);
    let banner = String::from_utf8_lossy(&buf[..n]).trim().to_string();
    if n > 0 && !banner.starts_with("220") {
        return None; // something on port 21 that isn't FTP
    }
    Some(Found {
        ip,
        likely_xbox: looks_like_xbox(&banner),
        banner,
    })
}

/// Probe every address of the local /24 on `port`. Takes a few seconds.
pub fn scan(port: u16) -> Result<Vec<Found>, String> {
    let me = local_ipv4().ok_or("could not determine this computer's network address")?;
    let [a, b, c, _] = me.octets();
    let found = Arc::new(Mutex::new(Vec::new()));
    let next = Arc::new(Mutex::new(1u8));
    let workers: Vec<_> = (0..48)
        .map(|_| {
            let found = found.clone();
            let next = next.clone();
            std::thread::spawn(move || {
                loop {
                    let host = {
                        let mut n = next.lock().unwrap();
                        if *n == 255 {
                            return;
                        }
                        let h = *n;
                        *n += 1;
                        h
                    };
                    let ip = Ipv4Addr::new(a, b, c, host);
                    if ip == me {
                        continue;
                    }
                    if let Some(f) = probe(ip, port) {
                        found.lock().unwrap().push(f);
                    }
                }
            })
        })
        .collect();
    for w in workers {
        let _ = w.join();
    }
    let mut v = std::mem::take(&mut *found.lock().unwrap());
    v.sort_by(|x, y| y.likely_xbox.cmp(&x.likely_xbox).then(x.ip.cmp(&y.ip)));
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn banners() {
        assert!(looks_like_xbox("220 Aurora FTP server ready"));
        assert!(looks_like_xbox("220 FSD FTP"));
        assert!(!looks_like_xbox("220 ProFTPD Server"));
    }
}
