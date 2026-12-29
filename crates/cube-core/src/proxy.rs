//! The network of a command that may reach some hosts only: an HTTP proxy that
//! answers on the command's own loopback (`platform::sandbox::Door`), which is
//! the only way out it has.
//!
//! - It takes `CONNECT` and plain HTTP, on ports 80 and 443, and doesn't look
//!   into what is encrypted.
//! - It finds the address of a host itself, and connects to the very address
//!   it checked: never this computer or a private network, whatever a name
//!   server says the second time.
//! - A host nobody named waits while you are asked, and the command's time
//!   limit with it. A refusal ends that connection, not the command.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::access::AskHost;

/// The most a request's head can have.
const HEAD: usize = 64 * 1024;
const CONNECT: Duration = Duration::from_secs(20);
/// How long a connection has to say what it wants.
const REQUEST: Duration = Duration::from_secs(10);
/// Connections one command has at a time. The rest wait for one to end.
const OPEN: usize = 128;
/// Hosts remembered for one command.
const HOSTS: usize = 1000;
/// Hosts you are asked about for one command. After that they are refused.
const ASKED: usize = 20;

/// Who a command may reach, and what came of asking.
#[derive(Default)]
pub(crate) struct Gate {
    /// The hosts that are open to it.
    hosts: Vec<String>,
    /// How to ask about another. None: those are refused.
    ask: Option<AskHost>,
    /// Set by session-wide shell approval.
    open: Arc<AtomicBool>,
    decided: Mutex<BTreeMap<String, bool>>,
    /// One question at a time.
    asking: Mutex<()>,
    waited: Mutex<Waited>,
    over: AtomicBool,
    /// The connections open now, to end with the command.
    servers: Mutex<BTreeMap<u64, TcpStream>>,
    /// How many connections there are, and word of one that ended.
    clients: Mutex<usize>,
    left: Condvar,
    /// Why connections to hosts that are open failed. A program shows little
    /// of what a proxy says.
    trouble: Mutex<Vec<String>>,
}

/// One of `OPEN`, until it is dropped.
struct Slot(Arc<Gate>);

impl Drop for Slot {
    fn drop(&mut self) {
        *lock(&self.0.clients) -= 1;
        self.0.left.notify_all();
    }
}

/// How long the command has waited for you.
#[derive(Default)]
struct Waited {
    before: Duration,
    /// Questions open now, and since when there is one.
    open: usize,
    since: Option<Instant>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Gate {
    pub(crate) fn new(hosts: Vec<String>, ask: Option<AskHost>, open: Arc<AtomicBool>) -> Arc<Self> {
        Arc::new(Self { hosts, ask, open, ..Self::default() })
    }

    /// Answer on `listener` until `end`.
    pub(crate) fn serve(self: &Arc<Self>, listener: &TcpListener) -> std::io::Result<()> {
        let (gate, listener) = (self.clone(), listener.try_clone()?);
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                let Some(slot) = gate.slot() else { break };
                // Without a thread for it, that connection fails.
                let _ = std::thread::Builder::new().name("proxy".into()).spawn(move || slot.0.answer(stream));
            }
        });
        Ok(())
    }

    /// Room for a connection, once there is. None: the command is over.
    fn slot(self: &Arc<Self>) -> Option<Slot> {
        let mut n = lock(&self.clients);
        while *n >= OPEN && !self.over.load(Ordering::SeqCst) {
            n = self.left.wait(n).unwrap_or_else(|e| e.into_inner());
        }
        if self.over.load(Ordering::SeqCst) {
            return None;
        }
        *n += 1;
        Some(Slot(self.clone()))
    }

    /// The command is over: questions it left open close.
    pub(crate) fn end(&self, listener: &TcpListener) {
        {
            // Held, or `slot` could look before this and wait after it.
            let _n = lock(&self.clients);
            self.over.store(true, Ordering::SeqCst);
        }
        self.left.notify_all();
        for s in lock(&self.servers).values() {
            let _ = s.shutdown(Shutdown::Both);
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: a plain call on a descriptor that is open. It ends `accept`.
            unsafe { libc::shutdown(listener.as_raw_fd(), libc::SHUT_RDWR) };
        }
        #[cfg(not(unix))]
        let _ = listener;
    }

    /// How long the command has waited for you so far.
    pub(crate) fn waited(&self) -> Duration {
        let w = lock(&self.waited);
        w.before + w.since.map_or(Duration::ZERO, |s| s.elapsed())
    }

    /// The hosts it was refused, and whether that was your answer.
    pub(crate) fn refused(&self) -> (Vec<String>, bool) {
        (lock(&self.decided).iter().filter(|(_, ok)| !**ok).map(|(h, _)| h.clone()).collect(), self.ask.is_some())
    }

    /// Why connections failed that it was allowed.
    pub(crate) fn trouble(&self) -> Vec<String> {
        lock(&self.trouble).clone()
    }

    fn note(&self, why: &str) {
        let mut all = lock(&self.trouble);
        if all.len() < 3 && !all.iter().any(|w| w == why) {
            all.push(why.into());
        }
    }

    fn decide(&self, host: &str, ok: bool) {
        let mut all = lock(&self.decided);
        if all.len() < HOSTS {
            all.insert(host.into(), ok);
        }
    }

    /// Whether the command may reach `host`, once you have said if need be.
    fn allows(&self, host: &str) -> bool {
        if listed(&self.hosts, host) || self.open.load(Ordering::SeqCst) {
            return true;
        }
        let known = || lock(&self.decided).get(host).copied();
        if let Some(ok) = known() {
            return ok;
        }
        let Some(ask) = &self.ask else {
            self.decide(host, false);
            return false;
        };
        self.waits(1);
        let ok = {
            let _one = lock(&self.asking);
            // Another connection may have asked meanwhile.
            known().unwrap_or_else(|| {
                let open = self.open.load(Ordering::SeqCst);
                let full = lock(&self.decided).len() >= ASKED;
                let answer = if open { Some('y') } else if full { None } else { ask(&question(host), &|| self.over.load(Ordering::SeqCst)) };
                if answer == Some('s') {
                    self.open.store(true, Ordering::SeqCst);
                }
                let ok = matches!(answer, Some('y' | 's'));
                self.decide(host, ok);
                ok
            })
        };
        self.waits(-1);
        ok
    }

    fn waits(&self, by: isize) {
        let mut w = lock(&self.waited);
        w.open = w.open.saturating_add_signed(by);
        if w.open == 0 {
            let since = w.since.take();
            w.before += since.map_or(Duration::ZERO, |s| s.elapsed());
        } else {
            w.since.get_or_insert_with(Instant::now);
        }
    }

    fn answer(&self, mut client: TcpStream) {
        // The connection is the command's: what goes wrong with it is told there.
        if let Err((status, why)) = self.pass(&mut client) {
            let body = format!("Cube: {why}\n");
            let _ = client.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            let _ = client.shutdown(Shutdown::Write);
        }
    }

    fn pass(&self, client: &mut TcpStream) -> Result<(), (&'static str, String)> {
        let bad = |why: &str| ("400 Bad Request", why.to_string());
        let (head, rest) = read_head(client, REQUEST).ok_or_else(|| bad("this is an HTTP proxy, and that wasn't a request"))?;
        let _ = client.set_read_timeout(None);
        let r = Request::parse(&head).ok_or_else(|| bad("this is an HTTP proxy, and that request names no host"))?;
        if ![80, 443].contains(&r.port) {
            let why = format!("{}: only ports 80 and 443 are open, not {}, which takes `network *`", r.host, r.port);
            self.note(&why);
            return Err(("403 Forbidden", why));
        }
        if !self.allows(&r.host) {
            return Err(("403 Forbidden", format!("the sandbox has no access to {}", r.host)));
        }
        let mut server = connect(&r.host, r.port).map_err(|e| {
            let why = explain(e, cube_http::proxy_to(&format!("https://{}", r.host)).is_some());
            self.note(&why);
            ("502 Bad Gateway", why)
        })?;
        if let Some(head) = &r.forward {
            server.write_all(head).map_err(|e| ("502 Bad Gateway", e.to_string()))?;
        } else {
            client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").map_err(|e| ("502 Bad Gateway", e.to_string()))?;
        }
        let _ = server.write_all(&rest);
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        if let Ok(s) = server.try_clone() {
            lock(&self.servers).insert(n, s);
        }
        if !self.over.load(Ordering::SeqCst) {
            relay(client, &server);
        }
        lock(&self.servers).remove(&n);
        Ok(())
    }
}

fn question(host: &str) -> String {
    format!("Allow this command to connect?\nNetwork: {host}\nThe command is waiting for your approval.")
}

/// Whether `host` is one of `hosts`, or under a `*.` one.
pub(crate) fn listed(hosts: &[String], host: &str) -> bool {
    hosts.iter().any(|h| {
        let h = h.trim().trim_end_matches('.');
        h.eq_ignore_ascii_case(host) || h.strip_prefix('*').is_some_and(|end| end.len() > 1 && host.len() > end.len() && host.to_ascii_lowercase().ends_with(&end.to_ascii_lowercase()))
    })
}

/// `why` a host couldn't be reached, and that a proxy of yours is the reason
/// if there is one: access by host doesn't go through it. That proxy would
/// find the address itself, and nobody could check that it isn't a private one.
fn explain(why: String, proxy: bool) -> String {
    if proxy { format!("{why}. This computer reaches the internet through a proxy (https_proxy), and access by host goes around it: `network *` uses it") } else { why }
}

/// A request's head, and what came after it. It has to come soon: a connection
/// that says nothing keeps others waiting.
fn read_head(from: &mut TcpStream, within: Duration) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut all = vec![];
    let mut some = [0; 4096];
    let start = Instant::now();
    loop {
        from.set_read_timeout(Some(within.checked_sub(start.elapsed()).filter(|t| !t.is_zero())?)).ok()?;
        let n = from.read(&mut some).ok().filter(|n| *n > 0)?;
        let new = all.len().saturating_sub(3);
        all.extend_from_slice(&some[..n]);
        if let Some(i) = all[new..].windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = all.split_off(new + i + 4);
            return Some((all, rest));
        }
        if all.len() > HEAD {
            return None;
        }
    }
}

struct Request {
    host: String,
    port: u16,
    /// The head to send on. None for CONNECT, where the rest is theirs.
    forward: Option<Vec<u8>>,
}

impl Request {
    fn parse(head: &[u8]) -> Option<Self> {
        let head = std::str::from_utf8(head).ok()?;
        let (first, headers) = head.split_once("\r\n")?;
        let mut words = first.split(' ');
        let (method, target, version) = (words.next()?, words.next()?, words.next()?);
        if words.next().is_some() || !version.starts_with("HTTP/1.") {
            return None;
        }
        if method == "CONNECT" {
            let (host, port) = authority(target, None)?;
            return Some(Self { host, port, forward: None });
        }
        let rest = target.get(..7).filter(|s| s.eq_ignore_ascii_case("http://")).map(|_| &target[7..])?;
        let (at, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        let (host, port) = authority(at, Some(80))?;
        let slash = if path.starts_with('/') { "" } else { "/" };
        let mut out = format!("{method} {slash}{path} {version}\r\nHost: {at}\r\nConnection: close\r\n");
        for line in headers.split("\r\n").filter(|l| !l.is_empty()) {
            let name = line.split(':').next().unwrap_or("").trim();
            // One request for one host: the next one is a new connection.
            if !["host", "connection", "proxy-connection", "proxy-authorization", "keep-alive", "upgrade"].iter().any(|n| name.eq_ignore_ascii_case(n)) {
                out += &format!("{line}\r\n");
            }
        }
        Some(Self { host, port, forward: Some((out + "\r\n").into_bytes()) })
    }
}

/// `host:port`, where a v6 address is in brackets.
fn authority(at: &str, usual: Option<u16>) -> Option<(String, u16)> {
    let (host, port) = match at.strip_prefix('[') {
        Some(rest) => {
            let (host, port) = rest.split_once(']')?;
            (host, port.strip_prefix(':'))
        }
        None => at.rsplit_once(':').map_or((at, None), |(h, p)| (h, Some(p))),
    };
    let port = match port {
        Some(p) => p.parse().ok()?,
        None => usual?,
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let fits = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'));
    fits.then_some((host, port))
}

fn connect(host: &str, port: u16) -> Result<TcpStream, String> {
    let all: Vec<SocketAddr> = (host, port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.collect();
    let mut last = format!("{host} is on this computer or a private network, which takes `network *`");
    for at in all.iter().filter(|a| public(a.ip())) {
        match TcpStream::connect_timeout(at, CONNECT) {
            Ok(s) => return Ok(s),
            Err(e) => last = format!("{host}: {e}"),
        }
    }
    Err(last)
}

/// Pass bytes both ways until both sides are done.
fn relay(a: &TcpStream, b: &TcpStream) {
    let copy = |mut from: &TcpStream, mut to: &TcpStream| {
        let _ = std::io::copy(&mut from, &mut to);
        let _ = to.shutdown(Shutdown::Write);
        // Nothing more will be read: whoever still writes should know.
        let _ = from.shutdown(Shutdown::Read);
    };
    std::thread::scope(|s| {
        s.spawn(|| copy(a, b));
        copy(b, a);
    });
}

/// Whether an address is out on the internet: not this computer, a private
/// network, or a range that is for something else (RFC 6890).
pub(crate) fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let special = match (a, b, c) {
        // This network, loopback, multicast and what is reserved.
        (0 | 127 | 224.., ..) => true,
        (10, ..) | (172, 16..=31, _) | (192, 168, _) => true,
        // Carrier-grade NAT, link-local, benchmarks.
        (100, 64..=127, _) | (169, 254, _) | (198, 18 | 19, _) => true,
        // Protocol assignments, old 6to4 relays, documentation.
        (192, 0, 0 | 2) | (192, 88, 99) | (198, 51, 100) | (203, 0, 113) => true,
        _ => false,
    };
    !special
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let v4 = |hi: u16, lo: u16| public_v4(Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)));
    match s {
        // ::, ::1, and v4 addresses in the old and the mapped form.
        [0, 0, 0, 0, 0, 0 | 0xffff, ..] => s[5] == 0xffff && v4(s[6], s[7]),
        // A translator's: the v4 address is what counts.
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => v4(hi, lo),
        // 6to4 has one too, and Teredo hides one.
        [0x2002, hi, lo, ..] => v4(hi, lo),
        [0x2001, 0..=0x1ff, ..] | [0x2001, 0xdb8, ..] => false,
        // What is handed out: all else is local, multicast or reserved.
        _ => s[0] & 0xe000 == 0x2000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_on_the_internet_are_public() {
        for ip in ["8.8.8.8", "140.82.121.4", "172.32.0.1", "2606:4700::1111", "::ffff:8.8.8.8", "64:ff9b::808:808"] {
            assert!(public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "0.0.0.0", "10.1.2.3", "100.64.0.1", "127.0.0.1", "127.9.9.9", "169.254.169.254", "172.16.0.1", "192.168.1.1", "198.18.0.1", "224.0.0.1", "255.255.255.255",
            "::", "::1", "::127.0.0.1", "::ffff:127.0.0.1", "::ffff:192.168.1.1", "64:ff9b::7f00:1", "2002:7f00:1::", "2001:db8::1", "fc00::1", "fd12::1", "fe80::1", "ff02::1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_host_is_listed_by_name_or_by_its_end() {
        let hosts = ["github.com", "*.crates.io"].map(String::from);
        for h in ["github.com", "GitHub.com", "static.crates.io", "a.b.crates.io"] {
            assert!(listed(&hosts, h), "{h}");
        }
        for h in ["api.github.com", "notgithub.com", "crates.io", "evilcrates.io", "github.com.evil.io", ""] {
            assert!(!listed(&hosts, h), "{h}");
        }
        assert!(!listed(&["*".into()], "a.b"), "all of them is `network *`");
    }

    #[test]
    fn requests_are_read_and_sent_on() {
        let parse = |s: &str| Request::parse(s.as_bytes()).map(|r| (r.host, r.port, r.forward.map(|f| String::from_utf8(f).unwrap())));
        assert_eq!(parse("CONNECT Example.com:443 HTTP/1.1\r\nHost: x\r\n\r\n"), Some(("example.com".into(), 443, None)));
        assert_eq!(parse("CONNECT [::1]:443 HTTP/1.1\r\n\r\n"), Some(("::1".into(), 443, None)));
        let sent = "GET /a?b HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\nAccept: */*\r\n\r\n";
        assert_eq!(parse("GET http://example.com/a?b HTTP/1.1\r\nHost: other.com\r\nProxy-Connection: keep-alive\r\nAccept: */*\r\n\r\n"), Some(("example.com".into(), 80, Some(sent.into()))));
        for bad in ["CONNECT example.com HTTP/1.1\r\n\r\n", "GET / HTTP/1.1\r\n\r\n", "GET ftp://x/ HTTP/1.1\r\n\r\n", "CONNECT a@b:443 HTTP/1.1\r\n\r\n", "GET http://user@example.com/ HTTP/1.1\r\n\r\n", "nonsense\r\n\r\n"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    /// Two connections to one host ask once, and the clock stands meanwhile.
    #[test]
    fn a_host_is_asked_about_once() {
        let asked = Arc::new(Mutex::new(vec![]));
        let seen = asked.clone();
        let ask: AskHost = Arc::new(move |q, _| {
            seen.lock().unwrap().push(q.to_string());
            std::thread::sleep(Duration::from_millis(100));
            Some(if q.contains("good.io") { 'y' } else { 'n' })
        });
        let g = Gate::new(vec!["known.io".into()], Some(ask), Arc::default());
        assert!(g.allows("known.io") && g.waited().is_zero());
        let start = Instant::now();
        std::thread::scope(|s| {
            let both = [s.spawn(|| g.allows("good.io")), s.spawn(|| g.allows("good.io"))];
            assert!(both.into_iter().all(|t| t.join().unwrap()));
        });
        // No longer than it took: two that wait at once count once.
        let (waited, took) = (g.waited(), start.elapsed());
        assert!(waited >= Duration::from_millis(100) && waited <= took, "{waited:?} of {took:?}");
        assert!(!g.allows("bad.io") && !g.allows("bad.io"));
        assert_eq!(asked.lock().unwrap().len(), 2);
        assert_eq!(g.refused(), (vec!["bad.io".to_string()], true));
        assert!(!Gate::new(vec![], None, Arc::default()).allows("known.io"));
    }

    /// Behind a proxy of yours, the reason is said.
    #[test]
    fn a_proxy_of_yours_is_named_as_the_reason() {
        assert_eq!(explain("a.org: no route".into(), false), "a.org: no route");
        assert!(explain("a.org: no route".into(), true).contains("`network *` uses it"));
    }

    /// A connection that says nothing, or too slowly, ends.
    #[test]
    fn a_request_has_to_come_soon() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut slow = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let mut got = server.accept().unwrap().0;
        let start = Instant::now();
        std::thread::spawn(move || while slow.write_all(b"x").is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        });
        assert!(read_head(&mut got, Duration::from_millis(500)).is_none());
        assert!((500..2000).contains(&start.elapsed().as_millis()));
    }

    /// A name that leads to this computer is refused where it connects.
    #[test]
    fn a_name_for_this_computer_is_refused() {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let e = connect("localhost", server.local_addr().unwrap().port()).unwrap_err();
        assert!(e.contains("private network"), "{e}");
    }
}
