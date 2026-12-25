//! How Cube reaches a server, for model calls, downloads, updates and speech.
//!
//! Certificates: the ones this computer trusts, not a list built into Cube.
//! Antivirus programs and company networks that check secure connections sign
//! them with a certificate they added to the system (opensky e1dcb22).
//!
//! Proxy: `ALL_PROXY`, `HTTPS_PROXY` or `HTTP_PROXY` with `NO_PROXY`, else the
//! one set in Windows or macOS. A server on this computer is always reached
//! directly, and so is one on the local network without encryption: a proxy
//! usually can't reach it, and could read the key and the screenshots
//! (opensky c3c5441, e215e74; lab 74).

use std::net::IpAddr;

use ureq::config::ConfigBuilder;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::typestate::AgentScope;
use ureq::{Agent, Proxy};

/// Settings for an agent that talks to `url`'s server. Add timeouts and build.
pub fn to(url: &str) -> ConfigBuilder<AgentScope> {
    config(proxy_to(url))
}

/// The same for servers on the internet: downloads and updates.
pub fn public() -> ConfigBuilder<AgentScope> {
    config(proxy())
}

/// The proxy on the way to `url`'s server, as set now: a VPN program can
/// change it while Cube runs.
pub fn proxy_to(url: &str) -> Option<Proxy> {
    if direct(url) { None } else { proxy() }
}

fn config(proxy: Option<Proxy>) -> ConfigBuilder<AgentScope> {
    let roots = if system_certificates() { RootCerts::PlatformVerifier } else { RootCerts::WebPki };
    Agent::config_builder().tls_config(TlsConfig::builder().root_certs(roots).build()).proxy(proxy)
}

/// A bare Linux (a container) can have none, and then nothing would connect:
/// there the list built into Cube does.
fn system_certificates() -> bool {
    #[cfg(target_os = "linux")]
    {
        static ANY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ANY.get_or_init(|| !rustls_native_certs::load_native_certs().certs.is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    true
}

/// The proxy from the environment, else (Windows: ureq reads it) the system's.
fn proxy() -> Option<Proxy> {
    Proxy::try_from_env().or_else(system)
}

#[cfg(target_os = "macos")]
fn system() -> Option<Proxy> {
    let out = std::process::Command::new("/usr/sbin/scutil").arg("--proxy").output().ok()?;
    scutil(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(target_os = "macos"))]
fn system() -> Option<Proxy> {
    None
}

/// The proxy `scutil --proxy` lists, for secure connections first. An
/// automatic configuration (PAC) isn't read.
#[cfg(any(target_os = "macos", test))]
fn scutil(listing: &str) -> Option<Proxy> {
    use ureq::ProxyProtocol;
    let lines = || listing.lines().filter_map(|l| l.trim().split_once(" : "));
    let value = |key: &str| lines().find(|(k, _)| *k == key).map(|(_, v)| v.trim());
    let (kind, protocol) = [("HTTPS", ProxyProtocol::Http), ("HTTP", ProxyProtocol::Http), ("SOCKS", ProxyProtocol::Socks5h)]
        .into_iter()
        .find(|(kind, _)| value(&format!("{kind}Enable")) == Some("1"))?;
    let mut p = Proxy::builder(protocol).host(value(&format!("{kind}Proxy"))?);
    if let Some(port) = value(&format!("{kind}Port")).and_then(|v| v.parse().ok()) {
        p = p.port(port);
    }
    // The exceptions are the only numbered lines: "0 : *.local".
    for (_, host) in lines().filter(|(k, _)| k.parse::<usize>().is_ok()) {
        p = p.no_proxy(host.trim());
    }
    p.build().ok()
}

/// Whether to go past any proxy to reach `url`'s server.
fn direct(url: &str) -> bool {
    let Ok(uri) = url.trim().parse::<ureq::http::Uri>() else { return false };
    let host = uri.host().unwrap_or("").trim_matches(['[', ']']).trim_end_matches('.').to_ascii_lowercase();
    let encrypted = uri.scheme_str() == Some("https");
    if let Ok(ip) = host.parse::<IpAddr>() {
        let ip = ip.to_canonical();
        return ip.is_loopback() || ip.is_unspecified() || !encrypted && local_ip(ip);
    }
    let under = |tops: &[&str]| tops.iter().any(|t| host.strip_suffix(t).is_some_and(|h| h.ends_with('.')));
    host == "localhost" || under(&["localhost"]) || !encrypted && !host.is_empty() && (!host.contains('.') || under(&["local", "lan", "internal", "home.arpa"]))
}

/// An address of a home, office or VPN network.
fn local_ip(ip: IpAddr) -> bool {
    match ip {
        // 100.64.0.0/10 is what Tailscale gives out.
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.octets()[0] == 100 && v4.octets()[1] & 0xc0 == 64,
        IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_servers_are_reached_past_the_proxy() {
        for url in [
            "http://localhost:11434/v1", "HTTP://nas:11434", "https://localhost/v1", "http://LOCALHOST", "http://127.0.0.1:8080", "https://127.1.2.3", "http://[::1]:1234/v1",
            "http://[::ffff:127.0.0.1]/", "http://0.0.0.0:8000", "http://models.localhost", "http://192.168.1.20:8080/v1", "http://10.0.0.2", "http://100.101.2.3:11434",
            "http://[fd00::1]:80", "http://nas:11434", "http://nas.local/v1", "http://box.home.arpa",
        ] {
            assert!(direct(url), "{url}");
        }
        for url in [
            "https://api.openai.com/v1", "HTTPS://nas.local/v1", "http://example.com/v1", "https://192.168.1.20/v1", "https://nas.local", "http://8.8.8.8", "http://100.128.0.1",
            "http://notlocalhost.com", "http://thelocal.com", "https://[2606:4700::1]/", "",
        ] {
            assert!(!direct(url), "{url}");
        }
    }

    #[test]
    fn reads_the_mac_proxy() {
        let listing = "<dictionary> {\n  ExceptionsList : <array> {\n    0 : *.local\n    1 : 169.254/16\n    2 : intranet.example.com\n  }\n  FTPPassive : 1\n  HTTPEnable : 1\n  HTTPPort : 7890\n  HTTPProxy : 127.0.0.1\n  HTTPSEnable : 1\n  HTTPSPort : 7891\n  HTTPSProxy : proxy.example.com\n  SOCKSEnable : 0\n}\n";
        let p = scutil(listing).unwrap();
        assert_eq!((p.host(), p.port(), p.protocol()), ("proxy.example.com", 7891, ureq::ProxyProtocol::Http));
        let past = |url: &str| p.is_no_proxy(&url.parse().unwrap());
        assert!(past("https://intranet.example.com/") && past("https://nas.local/"));
        assert!(!past("https://api.openai.com/"));

        let socks = scutil("<dictionary> {\n  HTTPEnable : 0\n  SOCKSEnable : 1\n  SOCKSPort : 1080\n  SOCKSProxy : 10.0.0.1\n}").unwrap();
        assert_eq!((socks.host(), socks.port(), socks.protocol()), ("10.0.0.1", 1080, ureq::ProxyProtocol::Socks5h));
        assert!(scutil("<dictionary> {\n  HTTPEnable : 0\n}").is_none());
        assert!(scutil("").is_none());
    }

    #[test]
    fn trusts_what_the_computer_trusts() {
        for c in [to("https://example.com").build(), public().build()] {
            assert!(matches!(c.tls_config().root_certs(), RootCerts::PlatformVerifier));
        }
        assert!(to("http://127.0.0.1:1").build().proxy().is_none());
    }

    /// Over the network (by hand): `cargo test -p cube-http -- --ignored`.
    #[test]
    #[ignore]
    fn live_certificates() {
        let agent = to("https://huggingface.co").build().new_agent();
        assert_eq!(agent.get("https://huggingface.co").call().unwrap().status(), 200);
        assert!(agent.get("https://untrusted-root.badssl.com").call().is_err());
    }
}
