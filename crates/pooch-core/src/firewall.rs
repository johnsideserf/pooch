//! What can be known about this computer's own firewall without being its
//! administrator, and the lines that let members in.
//!
//! Many Linux desktops come with `ufw` switched on and closed. A host there
//! waits for members who never arrive, and its router's answer may not
//! arrive either. Which ports are open only root may read, so Pooch says
//! what it needs and leaves the rest to the person. It never changes a
//! firewall.

use std::net::Ipv4Addr;
use std::path::Path;

pub use pooch_doctor::Ufw;

/// Whether `ufw` is installed and switched on, as its own files say.
/// `root` is `/`, except in tests.
pub fn ufw(root: &Path) -> Ufw {
    let programs = ["usr/sbin/ufw", "usr/bin/ufw"];
    if !programs.iter().any(|p| root.join(p).exists()) {
        return Ufw::Absent;
    }
    let Ok(conf) = std::fs::read_to_string(root.join("etc/ufw/ufw.conf")) else {
        return Ufw::Unknown;
    };
    let on = conf
        .lines()
        .filter_map(|l| l.trim().strip_prefix("ENABLED="))
        .next_back()
        .map(|v| v.trim().trim_matches('"').eq_ignore_ascii_case("yes"));
    match on {
        Some(true) => Ufw::On,
        Some(false) => Ufw::Off,
        None => Ufw::Unknown,
    }
}

/// The router's address, from the text of `/proc/net/route`.
pub fn router(table: &str) -> Option<Ipv4Addr> {
    table.lines().skip(1).find_map(|l| {
        let mut f = l.split_whitespace();
        let (to, via) = (f.nth(1)?, f.next()?);
        let via = u32::from_str_radix(via, 16).ok()?;
        // (Written the way this computer keeps numbers.)
        (to == "00000000" && via != 0).then(|| Ipv4Addr::from(via.to_ne_bytes()))
    })
}

/// What to type so that `ufw` lets members in. `silent`: the router gave no
/// answer, so its answers are let in as well.
pub fn lines(
    relay_port: u16,
    quic_port: u16,
    silent: bool,
    router: Option<Ipv4Addr>,
) -> Vec<String> {
    let mut all = vec![
        format!("sudo ufw allow {relay_port}/tcp comment 'Pooch'"),
        format!("sudo ufw allow {quic_port}/udp comment 'Pooch'"),
    ];
    if let (true, Some(r)) = (silent, router) {
        all.push(format!(
            "sudo ufw allow proto udp from {r} port 1900 comment 'Pooch asks the router'"
        ));
    }
    all
}

/// [`lines()`] for this computer, if its `ufw` is on or may be.
pub fn here(relay_port: u16, quic_port: u16, silent: bool) -> (Ufw, Vec<String>) {
    let is = if cfg!(target_os = "linux") {
        ufw(Path::new("/"))
    } else {
        Ufw::Absent
    };
    if matches!(is, Ufw::Absent | Ufw::Off) {
        return (is, Vec::new());
    }
    let table = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    (is, lines(relay_port, quic_port, silent, router(&table)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn ufw_is_found_and_read_without_root() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        assert_eq!(ufw(root), Ufw::Absent);
        // Left behind after it was removed.
        std::fs::create_dir_all(root.join("etc/ufw")).unwrap();
        let conf = root.join("etc/ufw/ufw.conf");
        std::fs::write(&conf, "ENABLED=yes\n").unwrap();
        assert_eq!(ufw(root), Ufw::Absent);
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        std::fs::write(root.join("usr/bin/ufw"), "").unwrap();
        for (text, is) in [
            ("# ENABLED=no\nENABLED=yes\nLOGLEVEL=low\n", Ufw::On),
            ("ENABLED=no\n", Ufw::Off),
            ("LOGLEVEL=low\n", Ufw::Unknown),
        ] {
            std::fs::write(&conf, text).unwrap();
            assert_eq!(ufw(root), is, "{text}");
        }
        std::fs::remove_file(&conf).unwrap();
        assert_eq!(ufw(root), Ufw::Unknown);
    }

    #[test]
    fn the_lines_name_both_ports_and_a_router_that_gave_no_answer() {
        let via = u32::from_ne_bytes([192, 168, 1, 1]);
        let table = format!(
            "Iface\tDestination\tGateway\tFlags\n\
             wlan0\t0001A8C0\t00000000\t0001\n\
             wlan0\t00000000\t{via:08X}\t0003\n"
        );
        let r = router(&table);
        assert_eq!(r, Some(Ipv4Addr::new(192, 168, 1, 1)));
        assert_eq!(router("Iface\tDestination\tGateway\n"), None);
        assert_eq!(
            lines(26248, 22342, false, r),
            [
                "sudo ufw allow 26248/tcp comment 'Pooch'",
                "sudo ufw allow 22342/udp comment 'Pooch'"
            ]
        );
        let all = lines(26248, 22342, true, r);
        assert_eq!(all.len(), 3);
        assert!(all[2].contains("from 192.168.1.1 port 1900"));
        assert_eq!(lines(1, 2, true, None).len(), 2);
    }
}
