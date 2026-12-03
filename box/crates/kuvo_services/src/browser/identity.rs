//! How Kuvo's browser names itself: as the regular desktop Chrome of its real version on this
//! computer, without the word "Headless". The one place that knows the user agent and its client
//! hints. It changes nothing else about the browser.
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

/// The computer Chrome runs on, as far as regular Chrome tells sites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub os: Os,
    /// `std::env::consts::ARCH`.
    pub arch: String,
    /// The OS version regular Chrome reports in its client hints (`""` when it reports none).
    pub os_version: String,
}

impl Host {
    pub fn current() -> Self {
        let os = if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        };
        let os_version = match os {
            Os::Mac => mac_version().unwrap_or_else(|| "10.15.7".into()),
            // Chrome reports the Windows build (10.0.0 for Windows 10, 13.0.0 or more for 11)
            // and Kuvo doesn't read it: Windows 10's is the safe, older answer.
            Os::Windows => "10.0.0".into(),
            Os::Linux => linux_version(
                &std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default(),
            ),
        };
        Self {
            os,
            arch: std::env::consts::ARCH.into(),
            os_version,
        }
    }
}

fn mac_version() -> Option<String> {
    let plist = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
    let version = plist
        .split_once("<key>ProductVersion</key>")?
        .1
        .trim_start()
        .strip_prefix("<string>")?
        .split_once("</string>")?
        .0;
    let numeric = !version.is_empty()
        && version.len() <= 20
        && version.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    numeric.then(|| {
        // Chrome always gives three numbers.
        let mut parts: Vec<&str> = version.split('.').collect();
        while parts.len() < 3 {
            parts.push("0");
        }
        parts.join(".")
    })
}

/// A kernel release such as `6.8.0-45-generic` as the three numbers Chrome sends.
pub fn linux_version(release: &str) -> String {
    let mut numbers = release
        .trim()
        .split(|c: char| !c.is_ascii_digit())
        .take_while(|part| !part.is_empty())
        .take(3)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if numbers.is_empty() {
        return String::new();
    }
    while numbers.len() < 3 {
        numbers.push("0".into());
    }
    numbers.join(".")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    pub user_agent: String,
    pub metadata: Value,
}

impl Identity {
    /// Regular Chrome `full_version` (`158.0.8127.91`) on `host`; `None` for anything else.
    pub fn of(full_version: &str, host: &Host) -> Option<Self> {
        let valid = !full_version.is_empty()
            && full_version.split('.').all(|part| {
                !part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit())
            });
        if !valid {
            return None;
        }
        let major: u32 = full_version.split('.').next()?.parse().ok()?;
        let system = match host.os {
            // Chrome froze these parts of its user agent.
            Os::Mac => "Macintosh; Intel Mac OS X 10_15_7",
            Os::Windows => "Windows NT 10.0; Win64; x64",
            Os::Linux => "X11; Linux x86_64",
        };
        let user_agent = format!(
            "Mozilla/5.0 ({system}) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/{major}.0.0.0 Safari/537.36"
        );
        let brands = |version: &dyn Fn(&str) -> String| -> Vec<Value> {
            brands(major)
                .into_iter()
                .map(|(brand, number)| json!({"brand":brand,"version":version(&number)}))
                .collect()
        };
        let arm = host.arch.starts_with("aarch64") || host.arch.starts_with("arm");
        let metadata = json!({
            "brands": brands(&|number| number.into()),
            "fullVersionList": brands(&|number| {
                if number == major.to_string() { full_version.into() } else { format!("{number}.0.0.0") }
            }),
            "fullVersion": full_version,
            "platform": match host.os { Os::Mac => "macOS", Os::Windows => "Windows", Os::Linux => "Linux" },
            "platformVersion": host.os_version,
            "architecture": if arm { "arm" } else { "x86" },
            "bitness": if host.arch.contains("64") { "64" } else { "32" },
            "formFactors": ["Desktop"],
            "model": "",
            "mobile": false,
            "wow64": false,
        });
        Some(Self {
            user_agent,
            metadata,
        })
    }

    /// The version in a `Browser.getVersion` product, `HeadlessChrome/158.0.8127.91` or `Chrome/…`.
    pub fn version_in(product: &str) -> Option<&str> {
        product
            .strip_prefix("HeadlessChrome/")
            .or_else(|| product.strip_prefix("Chrome/"))
    }

    pub fn launch_argument(&self) -> String {
        format!("--user-agent={}", self.user_agent)
    }

    /// The call that makes one page say it too (its Sec-CH-UA headers and `navigator.userAgentData`).
    pub fn page_override(&self) -> Value {
        json!({"userAgent":self.user_agent,"userAgentMetadata":self.metadata})
    }
}

/// Chrome's own brand list for a major version: the real names and one made-up brand whose
/// spelling, number and place change with the version (so no site can match a fixed list).
fn brands(major: u32) -> Vec<(String, String)> {
    const CHARS: [&str; 11] = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];
    const NUMBERS: [&str; 3] = ["8", "99", "24"];
    const ORDERS: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let seed = major as usize;
    let made_up = format!(
        "Not{}A{}Brand",
        CHARS[seed % CHARS.len()],
        CHARS[(seed + 1) % CHARS.len()]
    );
    let order = ORDERS[seed % ORDERS.len()];
    let mut list = vec![(String::new(), String::new()); 3];
    list[order[0]] = (made_up, NUMBERS[seed % NUMBERS.len()].into());
    list[order[1]] = ("Chromium".into(), major.to_string());
    list[order[2]] = ("Google Chrome".into(), major.to_string());
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(os: Os, arch: &str, version: &str) -> Host {
        Host {
            os,
            arch: arch.into(),
            os_version: version.into(),
        }
    }
    const V: &str = "158.0.8127.91";
    fn names(identity: &Identity, list: &str) -> Vec<(String, String)> {
        identity.metadata[list]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                (
                    b["brand"].as_str().unwrap().to_owned(),
                    b["version"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn mac_names_itself_as_chrome_on_a_mac() {
        let id = Identity::of(V, &host(Os::Mac, "aarch64", "26.1.0")).unwrap();
        assert_eq!(
            id.user_agent,
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36"
        );
        assert_eq!(id.metadata["platform"], "macOS");
        assert_eq!(id.metadata["platformVersion"], "26.1.0");
        assert_eq!(id.metadata["architecture"], "arm");
        assert_eq!(id.metadata["bitness"], "64");
        assert_eq!(id.metadata["mobile"], false);
        assert_eq!(id.metadata["fullVersion"], V);
        assert_eq!(
            id.page_override()["userAgent"].as_str().unwrap(),
            id.user_agent
        );
    }

    #[test]
    fn windows_and_linux_name_their_own_system() {
        let win = Identity::of(V, &host(Os::Windows, "x86_64", "10.0.0")).unwrap();
        assert_eq!(
            win.user_agent,
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36"
        );
        assert_eq!(win.metadata["platform"], "Windows");
        assert_eq!(win.metadata["architecture"], "x86");
        let linux = Identity::of(V, &host(Os::Linux, "aarch64", "6.8.0")).unwrap();
        assert_eq!(
            linux.user_agent,
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36"
        );
        assert_eq!(linux.metadata["platform"], "Linux");
        assert_eq!(linux.metadata["platformVersion"], "6.8.0");
        assert_eq!(linux.metadata["architecture"], "arm");
        assert_eq!(
            Identity::of(V, &host(Os::Linux, "x86", "")).unwrap().metadata["bitness"],
            "32"
        );
    }

    #[test]
    fn brands_name_chrome_and_chromium_with_the_real_version() {
        let id = Identity::of(V, &host(Os::Mac, "aarch64", "26.1.0")).unwrap();
        let brands = names(&id, "brands");
        assert_eq!(
            brands,
            [
                ("Chromium".into(), "158".into()),
                ("Not.A/Brand".into(), "24".into()),
                ("Google Chrome".into(), "158".into()),
            ]
        );
        let full = names(&id, "fullVersionList");
        assert_eq!(
            full,
            [
                ("Chromium".into(), V.into()),
                ("Not.A/Brand".into(), "24.0.0.0".into()),
                ("Google Chrome".into(), V.into()),
            ]
        );
        for list in [brands, full] {
            assert!(list.iter().all(|(brand, _)| !brand.contains("Headless")));
        }
    }

    #[test]
    fn the_made_up_brand_changes_with_the_major_version() {
        let brands = |version: &str| {
            names(
                &Identity::of(version, &host(Os::Linux, "x86_64", "")).unwrap(),
                "brands",
            )
        };
        assert_ne!(brands("158.0.1.1"), brands("159.0.1.1"));
        assert_eq!(
            brands("130.0.6723.58"),
            [
                ("Chromium".into(), "130".into()),
                ("Google Chrome".into(), "130".into()),
                ("Not?A_Brand".into(), "99".into()),
            ]
        );
    }

    #[test]
    fn only_a_real_version_makes_an_identity() {
        let host = host(Os::Linux, "x86_64", "");
        for bad in ["", "0.", "abc", "158..1", "158.0.x", "-1.0", "158.0.1; evil"] {
            assert_eq!(Identity::of(bad, &host), None, "{bad:?}");
        }
        assert!(Identity::of("158", &host).is_some());
    }

    #[test]
    fn reads_the_version_from_the_product() {
        assert_eq!(Identity::version_in("HeadlessChrome/158.0.1.2"), Some("158.0.1.2"));
        assert_eq!(Identity::version_in("Chrome/158.0.1.2"), Some("158.0.1.2"));
        assert_eq!(Identity::version_in("Firefox/1"), None);
    }

    #[test]
    fn kernel_releases_become_three_numbers() {
        assert_eq!(linux_version("6.8.0-45-generic\n"), "6.8.0");
        assert_eq!(linux_version("5.15.167.4-microsoft-standard-WSL2"), "5.15.167");
        assert_eq!(linux_version("6.1"), "6.1.0");
        assert_eq!(linux_version(""), "");
    }
}
