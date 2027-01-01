//! A TCP listener outside the system's ephemeral range in a command's own
//! tree is evidence that it was left up. Tests often ask for port zero.
//! Snapshot only on changes, and check process identities across the two
//! reads. A sibling of the command or a reused PID is never its listener.

use std::collections::BTreeMap;

use kuvo_os::process::{self, ProcessIdentity, ProcessState};

use super::super::stalls::{SAID_START_SLACK_MS, Table};

#[cfg(any(target_os = "macos", windows))]
const SERVICE_PORTS: std::ops::Range<u16> = 1..49152;

pub(in crate::work) enum Root {
    Owned(ProcessIdentity),
    Named { pid: u32, started: u64 },
}

impl Root {
    fn tree(self, table: &Table) -> Option<Vec<ProcessIdentity>> {
        let pid = match self {
            Root::Owned(identity) if table.get(identity.pid)?.identity == identity => identity.pid,
            Root::Named { pid, started }
                if table.get(pid)?.started_ms?.abs_diff(started) <= SAID_START_SLACK_MS => pid,
            _ => return None,
        };
        Some(table.tree(&[pid]))
    }
}

pub(in crate::work) async fn ports(root: Root) -> Vec<u16> {
    let tree = tokio::task::spawn_blocking(move || {
        root.tree(&Table::new(process::process_table().ok()?))
    }).await.ok().flatten().unwrap_or_default();
    let mut found = listening_ports(&tree.iter().map(|row| row.pid).collect::<Vec<_>>()).await;
    let mut ports = Vec::new();
    for row in tree {
        if let Some(listening) = found.remove(&row.pid) && row.state() == ProcessState::Live {
            ports.extend(listening);
        }
    }
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// The TCP ports held by each process in this tree.
async fn listening_ports(pids: &[u32]) -> BTreeMap<u32, Vec<u16>> {
    let mut wanted: Vec<u32> = pids.iter().copied().filter(|pid| *pid > 1).collect();
    wanted.sort_unstable();
    wanted.dedup();
    if wanted.is_empty() {
        return BTreeMap::new();
    }
    found_in(wanted).await
}

fn add(found: &mut BTreeMap<u32, Vec<u16>>, pid: u32, port: u16) {
    let ports = found.entry(pid).or_default();
    if !ports.contains(&port) {
        ports.push(port);
        ports.sort_unstable();
    }
}

/// `lsof -F pn`: a process ID before each process's files, an address for each.
#[cfg(target_os = "macos")]
async fn found_in(pids: Vec<u32>) -> BTreeMap<u32, Vec<u16>> {
    let named: Vec<String> = pids.iter().map(u32::to_string).collect();
    let mut command = tokio::process::Command::new("lsof");
    command.args([
        "-nP",
        "-a",
        "-p",
        &named.join(","),
        "-iTCP",
        "-sTCP:LISTEN",
        "-F",
        "pn",
    ]);
    command
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let run = tokio::time::timeout(std::time::Duration::from_secs(5), command.output()).await;
    // (It exits 1 when nothing listens: what it printed says.)
    let printed = run
        .ok()
        .and_then(Result::ok)
        .map(|output| output.stdout)
        .unwrap_or_default();
    let (mut found, mut pid) = (BTreeMap::new(), 0);
    for line in String::from_utf8_lossy(&printed).lines() {
        if let Some(named) = line.strip_prefix('p') {
            pid = named.parse().unwrap_or(0);
        }
        let port = line
            .strip_prefix('n')
            .and_then(|address| address.rsplit_once(':')?.1.parse::<u16>().ok());
        if let Some(port) = port.filter(|port| SERVICE_PORTS.contains(port) && pids.contains(&pid)) {
            add(&mut found, pid, port);
        }
    }
    found
}

/// The listening sockets by inode, and which processes hold them.
#[cfg(target_os = "linux")]
async fn found_in(pids: Vec<u32>) -> BTreeMap<u32, Vec<u16>> {
    tokio::task::spawn_blocking(move || from_proc(&pids, std::path::Path::new("/proc")))
        .await
        .unwrap_or_default()
}

#[cfg(any(target_os = "linux", test))]
fn from_proc(pids: &[u32], proc: &std::path::Path) -> BTreeMap<u32, Vec<u16>> {
    use std::{collections::HashMap, fs};
    let ephemeral = fs::read_to_string(proc.join("sys/net/ipv4/ip_local_port_range"))
        .ok()
        .and_then(|text| {
            let mut bounds = text.split_whitespace();
            let first = bounds.next()?.parse::<u16>().ok()?;
            let last = bounds.next()?.parse::<u16>().ok()?;
            (first > 0 && first <= last && bounds.next().is_none()).then_some(first..=last)
        })
        .unwrap_or(32768..=60999);
    let mut listening: HashMap<String, u16> = HashMap::new();
    for table in ["tcp", "tcp6"] {
        let text = fs::read_to_string(proc.join("net").join(table)).unwrap_or_default();
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 10 || fields[3] != "0A" {
                continue;
            }
            let port = fields[1]
                .rsplit(':')
                .next()
                .and_then(|port| u16::from_str_radix(port, 16).ok());
            if let Some(port) = port.filter(|port| *port > 0 && !ephemeral.contains(port)) {
                listening.insert(fields[9].to_owned(), port);
            }
        }
    }
    let mut found = BTreeMap::new();
    if listening.is_empty() {
        return found;
    }
    for &pid in pids {
        for fd in fs::read_dir(proc.join(pid.to_string()).join("fd"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let target = fs::read_link(fd.path()).unwrap_or_default();
            let target = target.to_string_lossy();
            let inode = target
                .strip_prefix("socket:[")
                .and_then(|rest| rest.strip_suffix(']'));
            if let Some(port) = inode.and_then(|inode| listening.get(inode)) {
                add(&mut found, pid, *port);
            }
        }
    }
    found
}

#[cfg(windows)]
async fn found_in(pids: Vec<u32>) -> BTreeMap<u32, Vec<u16>> {
    tokio::task::spawn_blocking(move || {
        let mut found = BTreeMap::new();
        for (pid, port) in process::tcp_listeners().unwrap_or_default() {
            if pids.contains(&pid) && SERVICE_PORTS.contains(&port) {
                add(&mut found, pid, port);
            }
        }
        found
    }).await.unwrap_or_default()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
async fn found_in(_pids: Vec<u32>) -> BTreeMap<u32, Vec<u16>> {
    BTreeMap::new()
}

#[cfg(test)]
mod tests {
    use super::from_proc;

    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    #[tokio::test]
    async fn a_test_server_on_port_zero_does_not_make_its_command_a_service() {
        let server = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        let process = super::ProcessIdentity::read(std::process::id()).unwrap().unwrap();
        let ports = super::ports(super::Root::Owned(process)).await;
        assert!(!ports.contains(&port), "the system assigned {port} to a test");
    }

    #[test]
    fn a_command_owns_its_descendants_but_no_siblings_or_reused_pids() {
        use super::{Root, Table, process::{ProcessIdentity, ProcessInfo}};
        let identity = |pid, at: u64| ProcessIdentity { pid, start_identity: at.to_string() };
        let row = |pid, ppid, at| ProcessInfo {
            pid, ppid, started_ms: Some(at), cpu_ms: None, identity: identity(pid, at),
        };
        let table = Table::new(vec![
            row(70, 1, 100), row(71, 70, 110), row(72, 71, 120),
            row(80, 1, 150), row(81, 70, 90),
        ]);
        let tree = Root::Owned(identity(70, 100)).tree(&table).unwrap();
        assert_eq!(tree.iter().map(|row| row.pid).collect::<Vec<_>>(), [70, 71, 72]);
        assert!(Root::Owned(identity(70, 5)).tree(&table).is_none());
        assert!(Root::Named { pid: 70, started: 6000 }.tree(&table).is_none());
        assert_eq!(Root::Named { pid: 70, started: 100 }.tree(&table).unwrap(), tree);
    }

    #[test]
    fn only_a_listening_process_in_the_tree_counts() {
        let proc = tempfile::tempdir().unwrap();
        let root = proc.path();
        std::fs::create_dir_all(root.join("net")).unwrap();
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 00000000:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1\n";
        std::fs::write(root.join("net/tcp"), table).unwrap();
        std::fs::create_dir_all(root.join("77/fd")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("socket:[4242]", root.join("77/fd/3")).unwrap();
        let found = from_proc(&[70, 77], root);
        #[cfg(unix)]
        assert_eq!(found.get(&77), Some(&vec![5173]));
        #[cfg(not(unix))]
        assert!(found.is_empty());
        assert!(from_proc(&[71], root).is_empty());

        // Without a readable setting, both endpoints of the default range count.
        #[cfg(unix)]
        for port in [32767u16, 32768, 60999, 61000] {
            std::fs::write(root.join("net/tcp"), table.replace(":1435", &format!(":{port:04X}"))).unwrap();
            assert_eq!(from_proc(&[77], root).is_empty(), matches!(port, 32768 | 60999));
        }
        // Linux can assign even the preview port when its range is configured that way.
        std::fs::write(root.join("net/tcp"), table).unwrap();
        let ipv4 = root.join("sys/net/ipv4");
        std::fs::create_dir_all(&ipv4).unwrap();
        std::fs::write(ipv4.join("ip_local_port_range"), "5000\t5173\n").unwrap();
        assert!(from_proc(&[77], root).is_empty());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_server_a_windows_command_left_running_is_a_service() {
        use kuvo_os::{platform::git_bash_spawn, process::Stdio};
        use std::io::BufRead as _;
        let folder = tempfile::tempdir().unwrap();
        let source = "powershell.exe -NoProfile -Command 'foreach($port in 20000..20099){\
                      $l=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,$port);\
                      try{$l.Start();break}catch{}};if(!$l.Server.IsBound){exit 1};\
                      [Console]::WriteLine($l.LocalEndpoint.Port);Start-Sleep 60'";
        let env = std::env::vars_os().collect();
        let mut spawn = git_bash_spawn(env, folder.path(), source).unwrap();
        spawn.stdout = Stdio::Pipe;
        let mut child = spawn.spawn().unwrap();
        let root = super::Root::Owned(child.identity().clone());
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port: u16 = line.trim().parse().unwrap();
        let found = super::ports(root).await;
        child.stop(std::time::Duration::ZERO, |_| {}).unwrap();
        assert_eq!(found, [port]);
    }
}
