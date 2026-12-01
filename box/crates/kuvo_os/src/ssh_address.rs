//! The SSH destinations a computer can tell its peers, and the syntax taken by Add Computer.

use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

pub fn problem(text: &str) -> Option<&'static str> {
    if text.is_empty() {
        Some("Give a host name, or user@host.")
    } else if text.encode_utf16().count() > 320 {
        Some("That's too long for a host's name.")
    } else if text.starts_with(['-', '@'])
        || text.ends_with('@')
        || text.bytes().filter(|b| *b == b'@').count() > 1
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._@%+=,~-".contains(&b))
    {
        Some(
            "Give a host name, or user@host. For a port or an IPv6 address, add a Host for the machine to ~/.ssh/config and give its name.",
        )
    } else if text.eq_ignore_ascii_case("this-mac.localhost") {
        Some("That’s this computer.")
    } else {
        None
    }
}

fn word(value: &str, limit: usize, punctuation: &[u8]) -> bool {
    value.len() <= limit
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || punctuation.contains(&b))
}

pub fn advertised_address(value: &str) -> bool {
    word(value, 100, b".-")
}

pub fn distro_name(value: &str) -> bool {
    word(value, 80, b"_.-")
}

fn windows_host(value: &str) -> bool {
    word(value, 63, b"-")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WslFacts {
    pub version: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distro: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

impl WslFacts {
    pub fn checked(mut self) -> Option<Self> {
        if self.version != 2 {
            return None;
        }
        self.distro = self.distro.filter(|name| distro_name(name));
        self.host = self
            .host
            .filter(|name| windows_host(name))
            .map(|name| name.to_ascii_lowercase());
        Some(self)
    }
}

#[derive(Default)]
pub struct Destinations {
    pub addresses: Vec<String>,
    pub wsl: Option<WslFacts>,
}

// Windows interop is checked once, before the peer resident starts serving its rows. A WSL
// distro may have its own hostname configured, which isn't the Windows OpenSSH host.
#[cfg(target_os = "linux")]
static WSL_HOST: tokio::sync::OnceCell<Option<String>> = tokio::sync::OnceCell::const_new();

#[cfg(target_os = "linux")]
async fn windows_hostname() -> Option<String> {
    use std::{path::Path, process::Stdio, time::Duration};
    async fn output(program: &Path, args: &[&str]) -> Option<String> {
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(3), command.output())
            .await
            .ok()?
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
    let program = output(
        Path::new("/usr/bin/wslpath"),
        &["-u", r"C:\Windows\System32\hostname.exe"],
    )
    .await?;
    let program = Path::new(&program);
    if !program.is_absolute() {
        return None;
    }
    output(program, &[]).await
}

fn preferred_windows_host(interop: Option<&str>, hostname: &str) -> Option<String> {
    interop
        .filter(|name| windows_host(name))
        .or_else(|| windows_host(hostname).then_some(hostname))
        .map(str::to_ascii_lowercase)
}

impl Destinations {
    pub async fn prepare() {
        #[cfg(target_os = "linux")]
        if crate::platform::Platform::current() == crate::platform::Platform::Wsl {
            WSL_HOST.get_or_init(windows_hostname).await;
        }
    }

    pub fn here() -> Self {
        let hostname = hostname::get()
            .ok()
            .and_then(|name| name.into_string().ok())
            .unwrap_or_default();
        if crate::platform::Platform::current() == crate::platform::Platform::Wsl {
            // WSL normally inherits its Windows host's name. Its VM's own network does not
            // accept connections to the Windows OpenSSH server.
            let distro = std::env::var("WSL_DISTRO_NAME")
                .ok()
                .filter(|name| distro_name(name));
            #[cfg(target_os = "linux")]
            let interop = WSL_HOST.get().and_then(|name| name.as_deref());
            #[cfg(not(target_os = "linux"))]
            let interop = None;
            let host = preferred_windows_host(interop, &hostname);
            let addresses = if distro.is_some() {
                host.clone().into_iter().collect()
            } else {
                vec![]
            };
            return Self {
                addresses,
                wsl: Some(WslFacts {
                    version: 2,
                    distro,
                    host,
                }),
            };
        }
        Self {
            addresses: ordered(&hostname, interfaces()),
            wsl: None,
        }
    }
}

fn ordered(hostname: &str, interfaces: Vec<(String, Ipv4Addr)>) -> Vec<String> {
    let virtuals = [
        "docker", "br-", "cni", "veth", "virbr", "vmnet", "vboxnet", "flannel", "lxc", "lxd",
        "podman", "kube", "cali", "weave", "tun", "utun", "bridge",
    ];
    let found: Vec<_> = interfaces
        .into_iter()
        .filter(|(name, ip)| {
            !virtuals
                .iter()
                .any(|prefix| name.to_ascii_lowercase().starts_with(prefix))
                && !ip.is_loopback()
                && !ip.is_link_local()
        })
        .map(|(_, ip)| ip)
        .collect();
    let tailnet = |ip: &&Ipv4Addr| ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]);
    let mut addresses = Vec::new();
    for address in found
        .iter()
        .filter(tailnet)
        .map(ToString::to_string)
        .chain(
            (advertised_address(hostname) && hostname != "localhost").then(|| hostname.to_owned()),
        )
        .chain(
            found
                .iter()
                .filter(|ip| !tailnet(ip))
                .map(ToString::to_string),
        )
    {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
        if addresses.len() == 8 {
            break;
        }
    }
    addresses
}

#[cfg(unix)]
fn interfaces() -> Vec<(String, Ipv4Addr)> {
    use std::ffi::CStr;
    let mut head = std::ptr::null_mut();
    // SAFETY: getifaddrs writes a linked list to the pointer on success. The list belongs to us
    // until freeifaddrs, and IPv4 entries contain sockaddr_in.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return Vec::new();
        }
        let mut found = Vec::new();
        let mut current = head;
        while let Some(entry) = current.as_ref() {
            if let Some(address) = entry.ifa_addr.as_ref()
                && i32::from(address.sa_family) == libc::AF_INET
                && entry.ifa_flags & libc::IFF_LOOPBACK as u32 == 0
            {
                let ipv4 = &*entry.ifa_addr.cast::<libc::sockaddr_in>();
                let name = CStr::from_ptr(entry.ifa_name)
                    .to_string_lossy()
                    .into_owned();
                found.push((name, Ipv4Addr::from(ipv4.sin_addr.s_addr.to_ne_bytes())));
            }
            current = entry.ifa_next;
        }
        libc::freeifaddrs(head);
        found
    }
}

#[cfg(windows)]
fn interfaces() -> Vec<(String, Ipv4Addr)> {
    use windows_sys::Win32::{
        Foundation::ERROR_BUFFER_OVERFLOW,
        NetworkManagement::IpHelper::*,
        Networking::WinSock::{AF_INET, SOCKADDR_IN},
    };
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 15_000u32;
    for _ in 0..3 {
        // Aligned allocation for API-owned records and their linked lists.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let head = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: the API fills the entire list and its pointed-to records within the aligned
        // buffer whose capacity is at least size bytes. Read them only after it succeeds.
        unsafe {
            let status =
                GetAdaptersAddresses(u32::from(AF_INET), flags, std::ptr::null(), head, &mut size);
            if status == ERROR_BUFFER_OVERFLOW {
                continue;
            }
            if status != 0 {
                break;
            }
            let mut rows = Vec::new();
            let mut current = head;
            while let Some(adapter) = current.as_ref() {
                if adapter.IfType != IF_TYPE_SOFTWARE_LOOPBACK {
                    let name = if adapter.FriendlyName.is_null() {
                        String::new()
                    } else {
                        let mut len = 0;
                        while *adapter.FriendlyName.add(len) != 0 {
                            len += 1;
                        }
                        String::from_utf16_lossy(std::slice::from_raw_parts(
                            adapter.FriendlyName,
                            len,
                        ))
                    };
                    let mut address = adapter.FirstUnicastAddress;
                    while let Some(unicast) = address.as_ref() {
                        let raw = unicast.Address.lpSockaddr;
                        if !raw.is_null() && (*raw).sa_family == AF_INET {
                            let ipv4 = &*raw.cast::<SOCKADDR_IN>();
                            rows.push((
                                name.clone(),
                                Ipv4Addr::from(ipv4.sin_addr.S_un.S_addr.to_ne_bytes()),
                            ));
                        }
                        address = unicast.Next;
                    }
                }
                current = adapter.Next;
            }
            return rows;
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wsl_distro_uses_the_windows_hostname_not_its_configured_linux_name() {
        assert_eq!(
            preferred_windows_host(Some("WINDOWS-PC"), "my-linux"),
            Some("windows-pc".into())
        );
        assert_eq!(
            preferred_windows_host(Some("not a hostname"), "my-linux"),
            Some("my-linux".into())
        );
    }

    #[test]
    fn only_other_computers_reachable_addresses_are_advertised() {
        let interfaces = [
            ("eth0", "192.168.0.1"),
            ("wlan0", "100.64.12.1"),
            ("eth1", "169.254.10.1"),
            ("bridge0", "192.168.3.1"),
            ("lo", "127.0.0.1"),
            ("eth2", "192.168.0.1"),
            ("wlan1", "100.128.0.1"),
        ]
        .map(|(name, ip)| (name.into(), ip.parse().unwrap()))
        .into();
        assert_eq!(
            ordered("computer.local", interfaces),
            vec![
                "100.64.12.1",
                "computer.local",
                "192.168.0.1",
                "100.128.0.1"
            ]
        );
    }
}
