//! How the network stands, for the report: whether there is a way out by
//! IPv4 and IPv6, who names are asked of, and what the programs that
//! download for the system (`pkg`, `flatpak`) wait for. No address of a
//! site a person opened, nor their own, is in it.

use std::fmt::Write;
use std::fs;
use std::path::Path;

/// The programs whose connections are said one by one.
const OURS: [&str; 2] = ["pkg", "flatpak"];

pub fn describe(proc: &Path, resolv: &Path) -> String {
    let mut text = String::new();
    let read = |path: &str| fs::read_to_string(proc.join(path)).unwrap_or_default();
    // `Iface Destination Gateway …`, all zeros the way to everywhere.
    let ways = read("net/route").lines().skip(1).filter(|l| l.split_whitespace().nth(1) == Some("00000000")).count();
    // `destination length …`, but for the kernel's own unreachable one.
    let ways6 = read("net/ipv6_route")
        .lines()
        .filter(|l| l.starts_with(&"0".repeat(32)) && l.split_whitespace().nth(1) == Some("00") && !l.trim_end().ends_with(" lo"))
        .count();
    let asked = fs::read_to_string(resolv).unwrap_or_default();
    let asked: Vec<&str> = asked.lines().filter_map(|l| l.strip_prefix("nameserver")).map(str::trim).collect();
    let _ = writeln!(text, "network: ways out {ways} by IPv4, {ways6} by IPv6; names asked of {}", asked.join(" "));
    let snmp = read("net/snmp");
    let mut tcp = snmp.lines().filter(|l| l.starts_with("Tcp:"));
    if let (Some(names), Some(values)) = (tcp.next(), tcp.next()) {
        let said: Vec<String> = names
            .split_whitespace()
            .zip(values.split_whitespace())
            .filter(|(name, _)| ["ActiveOpens", "AttemptFails", "EstabResets", "CurrEstab", "InSegs", "OutSegs", "RetransSegs"].contains(name))
            .map(|(name, value)| format!("{name} {value}"))
            .collect();
        let _ = writeln!(text, "network: TCP {}", said.join(", "));
    }
    let sockets: Vec<Socket> = ["net/tcp", "net/tcp6"]
        .iter()
        .flat_map(|file| read(file).lines().skip(1).filter_map(|l| Socket::read(l, file.ends_with('6'))).collect::<Vec<_>>())
        .collect();
    let mut pids: Vec<u32> = fs::read_dir(proc)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse().ok())
        .collect();
    pids.sort_unstable();
    for pid in pids {
        let name = read(&format!("{pid}/comm")).trim().to_string();
        if !OURS.contains(&name.as_str()) {
            continue;
        }
        let waits = read(&format!("{pid}/wchan"));
        let mut has: Vec<String> = Vec::new();
        for link in fs::read_dir(proc.join(format!("{pid}/fd"))).into_iter().flatten().flatten() {
            let to = fs::read_link(link.path()).unwrap_or_default().to_string_lossy().into_owned();
            let Some(inode) = to.strip_prefix("socket:[").and_then(|t| t.strip_suffix(']')) else {
                continue;
            };
            has.extend(sockets.iter().filter(|s| s.inode == inode).map(Socket::said));
        }
        has.sort();
        let has = if has.is_empty() { "no connection".into() } else { has.join("; ") };
        let _ = writeln!(text, "network: {name} {pid} in {}: {has}", if waits.is_empty() { "-" } else { waits.trim() });
    }
    text
}

struct Socket {
    six: bool,
    state: &'static str,
    port: u16,
    /// Bytes not taken by the other end yet, and not read by the program.
    out: u64,
    unread: u64,
    retried: String,
    inode: String,
}

impl Socket {
    fn read(line: &str, six: bool) -> Option<Socket> {
        let f: Vec<&str> = line.split_whitespace().collect();
        let (out, unread) = f.get(4)?.split_once(':')?;
        Some(Socket {
            six,
            state: match *f.get(3)? {
                "01" => "open",
                "02" => "connecting",
                "04" | "05" | "06" | "07" | "09" | "0B" => "closing",
                "08" => "closed by the server",
                _ => "waiting",
            },
            port: u16::from_str_radix(f.get(2)?.rsplit(':').next()?, 16).ok()?,
            out: u64::from_str_radix(out, 16).ok()?,
            unread: u64::from_str_radix(unread, 16).ok()?,
            retried: (*f.get(6)?).trim_start_matches('0').to_string(),
            inode: (*f.get(9)?).to_string(),
        })
    }

    fn said(&self) -> String {
        let six = if self.six { "IPv6" } else { "IPv4" };
        let retried = if self.retried.is_empty() { "0" } else { &self.retried };
        format!("{six} port {} {}, {} unsent, {} unread, sent again {retried}", self.port, self.state, self.out, self.unread)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_standing_still_says_what_it_waits_for() {
        let proc = std::env::temp_dir().join(format!("saule-network-{}", std::process::id()));
        let _ = fs::remove_dir_all(&proc);
        let put = |path: &str, text: &str| {
            fs::create_dir_all(proc.join(path).parent().unwrap()).unwrap();
            fs::write(proc.join(path), text).unwrap();
        };
        put("net/route", "Iface\tDestination\tGateway\nwlan0\t00000000\t0100A8C0\nwlan0\t0000A8C0\t00000000\n");
        put("net/ipv6_route", &format!("{0} 00 {0} 00 {0} ffffffff 1 0 200200 lo\n", "0".repeat(32)));
        put("net/snmp", "Tcp: RtoAlgorithm ActiveOpens RetransSegs\nTcp: 1 40 7\n");
        put(
            "net/tcp",
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             \x20  0: 0A00A8C0:C350 5BF56597:01BB 01 00000205:00000000 01:00000010 00000003  1000 0 7788 1\n\
             \x20  1: 0A00A8C0:C351 5BF56597:01BB 01 00000000:00000000 00:00000000 00000000  1000 0 9900 1\n",
        );
        put("resolv", "nameserver 192.168.0.1\n");
        put("41/comm", "pkg\n");
        put("41/wchan", "wait_woken");
        fs::create_dir_all(proc.join("41/fd")).unwrap();
        std::os::unix::fs::symlink("socket:[7788]", proc.join("41/fd/5")).unwrap();
        // A browser's is not said.
        put("52/comm", "WPENetworkProce\n");
        fs::create_dir_all(proc.join("52/fd")).unwrap();
        std::os::unix::fs::symlink("socket:[9900]", proc.join("52/fd/5")).unwrap();
        let text = describe(&proc, &proc.join("resolv"));
        assert_eq!(
            text,
            "network: ways out 1 by IPv4, 0 by IPv6; names asked of 192.168.0.1\n\
             network: TCP ActiveOpens 40, RetransSegs 7\n\
             network: pkg 41 in wait_woken: IPv4 port 443 open, 517 unsent, 0 unread, sent again 3\n"
        );
        let _ = fs::remove_dir_all(&proc);
    }
}
