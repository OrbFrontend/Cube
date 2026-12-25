//! Lab 73: how quiet a healthy streamed reply gets, and how ureq ends a dead
//! one. Prints times, counts and sizes, never what a model wrote.
//!
//!   stream local                                    a fake server, no model
//!   stream live <messages url> <model> <case> [eager]
//!     cases: short | command (a long `shell` argument) | think
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn agent(per_read: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(20))).timeout_per_read(per_read).http_status_as_error(false).build().new_agent()
}

/// One event: when its last byte came, and its data.
type Event = (Duration, Value);

/// Read a stream to its end: the events, the time of every read, and how it ended.
fn read_events(body: impl Read, start: Instant) -> (Vec<Event>, Vec<Duration>, Result<(), String>) {
    let (mut body, mut buf, mut line) = (body, [0; 16384], vec![]);
    let (mut events, mut reads) = (vec![], vec![]);
    loop {
        let n = match body.read(&mut buf) {
            Ok(0) => return (events, reads, Ok(())),
            Ok(n) => n,
            Err(e) => return (events, reads, Err(format!("{:?}: {e}", e.kind()))),
        };
        reads.push(start.elapsed());
        for &b in &buf[..n] {
            if b != b'\n' {
                line.push(b);
                continue;
            }
            if let Some(v) = line.strip_prefix(b"data:").and_then(|d| serde_json::from_slice(d).ok()) {
                events.push((start.elapsed(), v));
            }
            line.clear();
        }
    }
}

/// The events put together as the reply a request without `stream` gets.
fn rebuild(events: &[Event]) -> Value {
    let mut m = json!({});
    let mut parts: Vec<String> = vec![];
    for (_, e) in events {
        let i = e["index"].as_u64().unwrap_or(0) as usize;
        match e["type"].as_str().unwrap_or("") {
            "message_start" => m = e["message"].clone(),
            "content_block_start" => {
                m["content"].as_array_mut().unwrap().push(e["content_block"].clone());
                parts.push(String::new());
            }
            "content_block_delta" => {
                let d = &e["delta"];
                for (kind, key) in [("text_delta", "text"), ("thinking_delta", "thinking"), ("signature_delta", "signature")] {
                    if d["type"] == kind {
                        let old = m["content"][i][key].as_str().unwrap_or("").to_string();
                        m["content"][i][key] = (old + d[key].as_str().unwrap_or("")).into();
                    }
                }
                parts[i] += d["partial_json"].as_str().unwrap_or("");
            }
            "message_delta" => {
                m["stop_reason"] = e["delta"]["stop_reason"].clone();
                for (k, v) in e["usage"].as_object().into_iter().flatten() {
                    m["usage"][k] = v.clone();
                }
            }
            _ => {}
        }
    }
    for (i, p) in parts.iter().enumerate().filter(|(_, p)| !p.is_empty()) {
        m["content"][i]["input"] = serde_json::from_str(p).unwrap_or(Value::Null);
    }
    m
}

fn live(url: &str, model: &str, case: &str, eager: bool) {
    let mut tool = json!({"name":"shell","description":"Run a shell command.","input_schema":{"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}});
    if eager {
        tool["eager_input_streaming"] = true.into();
    }
    let ask = match case {
        "short" => "Call shell once to print the date.",
        "command" => "Call shell once. Its command writes notes.txt with a single here-document: 250 numbered lines, each a different full sentence of about 15 words on the history of sailing. Write every line out yourself, no loops.",
        "think" => "How many ways are there to tile a 4 by 10 board with 1 by 2 dominoes so that no straight line cuts the whole board without crossing a domino? Work it out carefully in your head and check it a second way, then call shell once to echo the number.",
        _ => panic!("short, command or think"),
    };
    let mut body = json!({"model":model,"max_tokens":32000,"stream":true,"tools":[tool],"messages":[{"role":"user","content":ask}]});
    if case == "think" {
        body["output_config"] = json!({"effort":"high"});
    }
    let start = Instant::now();
    let resp = agent(Some(Duration::from_secs(300))).post(url).header("anthropic-version", "2023-06-01").send_json(&body).unwrap();
    println!("{model} {case}{}: HTTP {}, headers after {} ms", if eager { " eager" } else { "" }, resp.status().as_u16(), start.elapsed().as_millis());
    let (events, reads, end) = read_events(resp.into_body().into_reader(), start);
    let kind = |e: &Value| match e["type"].as_str().unwrap_or("?") {
        "content_block_delta" => e["delta"]["type"].as_str().unwrap_or("?").to_string(),
        "content_block_start" => format!("start of {}", e["content_block"]["type"].as_str().unwrap_or("?")),
        k => k.to_string(),
    };
    let m = rebuild(&events);
    let shape: Vec<String> = m["content"].as_array().into_iter().flatten().map(|b| match b["type"].as_str() {
        Some("tool_use") => format!("tool_use ({} chars of command)", b["input"]["command"].as_str().map_or(-1, |c| c.len() as i64)),
        t => format!("{} (signed: {})", t.unwrap_or("?"), b["signature"].as_str().is_some_and(|s| !s.is_empty())),
    }).collect();
    println!("  first byte {} ms, end {} ms, {end:?}, stop {}, {} tokens out", reads.first().map_or(0, |t| t.as_millis()), start.elapsed().as_millis(), m["stop_reason"], m["usage"]["output_tokens"]);
    println!("  rebuilt: {}", shape.join(", "));
    let pings: Vec<u128> = events.iter().filter(|(_, e)| e["type"] == "ping").map(|(t, _)| t.as_millis()).collect();
    println!("  {} reads, {} events, {} pings at {:?} ms", reads.len(), events.len(), pings.len(), &pings[..pings.len().min(12)]);
    let mut gaps: Vec<(Duration, String, String)> = events.windows(2).map(|w| (w[1].0 - w[0].0, kind(&w[0].1), kind(&w[1].1))).collect();
    gaps.sort_by_key(|g| std::cmp::Reverse(g.0));
    for (d, a, b) in gaps.iter().take(4) {
        println!("  quiet {:>6} ms: {a} -> {b}", d.as_millis());
    }
}

fn request(stream: &mut BufReader<TcpStream>) -> bool {
    let (mut head, mut len) = (String::new(), 0);
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).unwrap_or(0) == 0 {
            return false;
        }
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            len = n.trim().parse().unwrap();
        }
        head += &line;
        if line == "\r\n" {
            break;
        }
    }
    stream.read_exact(&mut vec![0; len]).is_ok()
}

fn chunk(s: &mut TcpStream, text: &str) -> bool {
    write!(s, "{:x}\r\n{text}\r\n", text.len()).and_then(|_| s.flush()).is_ok()
}

const HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
const PING: &str = "event: ping\ndata: {\"type\":\"ping\"}\n\n";
const STOP: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

/// A server that handles each connection with `f`, and tells how many came.
fn serve(f: impl Fn(&mut BufReader<TcpStream>) + Send + Sync + 'static) -> (String, mpsc::Receiver<()>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (url, (tx, rx)) = (format!("http://{}/", l.local_addr().unwrap()), mpsc::channel());
    let f = std::sync::Arc::new(f);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let (f, _) = (f.clone(), tx.send(()));
            std::thread::spawn(move || f(&mut BufReader::new(s.unwrap())));
        }
    });
    (url, rx)
}

fn local() {
    const QUIET: Duration = Duration::from_millis(500);
    let go = |a: &ureq::Agent, url: &str| {
        let start = Instant::now();
        match a.post(url).send("{}") {
            Ok(r) => {
                let (events, _, end) = read_events(r.into_body().into_reader(), start);
                (events.len(), end, start.elapsed().as_millis())
            }
            Err(e) => (0, Err(format!("before the headers: {e}")), start.elapsed().as_millis()),
        }
    };
    let (url, _rx) = serve(|s| {
        request(s);
        let s = s.get_mut();
        s.write_all(HEAD.as_bytes()).unwrap();
        for _ in 0..20 {
            chunk(s, PING);
            std::thread::sleep(Duration::from_millis(150));
        }
        chunk(s, STOP);
        let _ = s.write_all(b"0\r\n\r\n");
    });
    println!("3 s of events 150 ms apart, 500 ms per read: {:?}", go(&agent(Some(QUIET)), &url));

    let (url, _rx) = serve(|s| {
        request(s);
        let s = s.get_mut();
        s.write_all(HEAD.as_bytes()).unwrap();
        chunk(s, PING);
        std::thread::sleep(Duration::from_secs(5));
    });
    println!("quiet after one event, 500 ms per read:      {:?}", go(&agent(Some(QUIET)), &url));

    let (url, _rx) = serve(|s| {
        request(s);
        std::thread::sleep(Duration::from_secs(5));
    });
    println!("quiet before the headers, 500 ms per read:   {:?}", go(&agent(Some(QUIET)), &url));

    let (url, _rx) = serve(|s| {
        request(s);
        let s = s.get_mut();
        s.write_all(HEAD.as_bytes()).unwrap();
        chunk(s, PING);
    });
    println!("chunked, closed after one event:             {:?}", go(&agent(Some(QUIET)), &url));

    let (url, _rx) = serve(|s| {
        request(s);
        let _ = write!(s.get_mut(), "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{PING}");
    });
    println!("not chunked, closed after one event:         {:?}", go(&agent(Some(QUIET)), &url));

    let (url, _rx) = serve(|s| {
        request(s);
        let s = s.get_mut();
        s.write_all(HEAD.as_bytes()).unwrap();
        while chunk(s, PING) {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let a = agent(None);
    let cut = a.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        cut.shutdown();
    });
    println!("agent shut down after 300 ms, mid-stream:    {:?}", go(&a, &url));

    let (url, rx) = serve(|s| {
        while request(s) {
            let s = s.get_mut();
            s.write_all(HEAD.as_bytes()).unwrap();
            chunk(s, STOP);
            let _ = s.write_all(b"0\r\n\r\n");
        }
    });
    let a = agent(Some(QUIET));
    let both = (go(&a, &url).0, go(&a, &url).0);
    println!("two streams read to their end: {both:?} events, {} connection(s)", rx.try_iter().count());
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["local"] => local(),
        ["live", url, model, case] => live(url, model, case, false),
        ["live", url, model, case, "eager"] => live(url, model, case, true),
        _ => eprintln!("stream local | stream live <messages url> <model> short|command|think [eager]"),
    }
}
