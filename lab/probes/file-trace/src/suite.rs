//! Commands whose reads and changes are known, run in each mode.
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use crate::{Mode, What, run, system};

struct Case {
    name: &'static str,
    setup: &'static str,
    cmd: &'static str,
    /// "r file", "c file" (created), "m file" (changed), "d file" (deleted),
    /// "s file" (opened for writing, the same after); relative to the case's
    /// folder. A folder's own row is only checked where it is listed.
    want: &'static str,
    timeout: f64,
}

const fn case(name: &'static str, setup: &'static str, cmd: &'static str, want: &'static str) -> Case {
    Case { name, setup, cmd, want, timeout: 20.0 }
}

/// Makes a file with IORING_OP_OPENAT and nothing else.
const URING: &str = r#"cat >u.c <<'X'
#include <linux/io_uring.h>
#include <sys/syscall.h>
#include <sys/mman.h>
#include <unistd.h>
#include <fcntl.h>
#include <string.h>
#include <stdio.h>
int main(){struct io_uring_params p;memset(&p,0,sizeof p);int r=syscall(SYS_io_uring_setup,4,&p);
if(r<0){puts("no io_uring: plain open");close(open("made",O_CREAT|O_WRONLY,0644));return 0;}
char*q=mmap(0,p.sq_off.array+p.sq_entries*4,3,MAP_SHARED|MAP_POPULATE,r,IORING_OFF_SQ_RING);
struct io_uring_sqe*e=mmap(0,p.sq_entries*sizeof*e,3,MAP_SHARED|MAP_POPULATE,r,IORING_OFF_SQES);
memset(e,0,sizeof*e);e->opcode=IORING_OP_OPENAT;e->fd=AT_FDCWD;e->addr=(unsigned long)"made";e->len=0644;e->open_flags=O_CREAT|O_WRONLY;
((unsigned*)(q+p.sq_off.array))[0]=0;*(unsigned*)(q+p.sq_off.tail)=1;__sync_synchronize();
return syscall(SYS_io_uring_enter,r,1,1,IORING_ENTER_GETEVENTS,0,0)!=1;}
X
gcc -o u u.c"#;

const CASES: &[Case] = &[
    case("copy, python, sed -i, temp file", "echo a>in; echo x>old", "cp in t; python3 -c \"open('hid','w').write(open('in').read())\"; sed -i s/x/y/ old; rm t", "r in,c hid,m old"),
    case("read only", "mkdir d; echo a>d/a; echo b>d/b; echo c>c", "cat c; grep -r a d; find . -type f; ls; stat -c %s c", "r c,r d/a,r d/b"),
    case("redirects", "echo a>app; echo b>over; echo i>in", "echo x>>app; echo y>over; cat <in >new; echo z | tee t1 t2 >/dev/null; cat > here <<X\nhi\nX", "m app,m over,r in,c new,c t1,c t2,c here"),
    case("cd, then relative names", "mkdir -p a/b; echo 1 >a/b/f; echo 2 >a/g", "cd a/b && mv f f2 && rm ../g && echo n>../n", "d a/b/f,c a/b/f2,d a/g,c a/n"),
    case("cd in a subshell and a child", "mkdir a b; echo 1 >a/f; echo 2 >b/f", "(cd a; mv f x); sh -c 'cd b; rm f'", "d a/f,c a/x,d b/f"),
    case("move and remove folders", "mkdir -p src/in rmme; echo 1 >src/in/f; echo 2 >rmme/g", "mv src dst; rm -r rmme; mkdir new", "d src,c dst,d rmme/g,d rmme,c new"),
    case("links and ..", "mkdir real; echo 1 >real/f; ln -s real link; ln -s real/f lf", "cat lf; echo 2 >>link/f; echo x>link/../up; ln real/f hard", "m real/f,c up,c hard"),
    case("names with spaces, quotes, ü, newline", "echo a>'a b'; echo b>'q\"q'; echo c>'ü'", "cat 'a b' 'q\"q' 'ü' >$'n\\nl'", "r a b,r q\"q,r ü,c n\nl"),
    case("missing and unreadable", "echo s>no; chmod 0 no", "cat gone no; echo x>nodir/f; true", ""),
    case("written, but the same after", "echo a>f; echo b>g", ": >>f; python3 -c \"open('g','r+').read()\"", "s f,s g"),
    case("8 at once", "for i in $(seq 200); do echo $i>f$i; done", "mkdir o; ls f* | xargs -P8 -n5 sh -c 'cp \"$@\" o/' _; ls o | wc -l; rm -r o f*", "D200"),
    case("node", "echo a>in", "node -e \"const f=require('fs');f.readFile('in',(e,d)=>f.promises.writeFile('out',d))\"", "r in,c out"),
    case("static binary", "echo a>in; cat >m.c <<X\n#include <stdio.h>\nint main(){fclose(fopen(\"in\",\"r\"));fclose(fopen(\"out\",\"w\"));}\nX\ngcc -static -o m m.c", "./m", "r in,c out"),
    case("tar and gcc", "mkdir s; echo 'int main(){return 0;}'>s/m.c; tar cf s.tar s; rm -r s", "tar xf s.tar && gcc -o prog s/m.c && ./prog", "r s.tar,c s,c s/m.c,c prog"),
    case("exit code", "", "exit 7", ""),
    case("killed by a signal", "", "kill -SEGV $$", ""),
    Case { name: "leaves a background process", setup: "", cmd: "sleep 60 >/dev/null 2>&1 & echo x>f", want: "c f", timeout: 2.0 },
    Case { name: "leaves a detached process", setup: "", cmd: "setsid -f sleep 60 >/dev/null 2>&1; echo x>f", want: "c f", timeout: 2.0 },
    Case { name: "stopped at the timeout", setup: "echo a>in", cmd: "cat in; echo x>f; sleep 60", want: "r in,c f", timeout: 1.0 },
    case("gdb inside", "", "gdb -batch -ex run -ex bt /bin/true 2>&1 | grep -c 'exited normally'", ""),
    case("strace inside", "", "strace -o log /bin/true; echo $?; test -s log && echo traced", "c log"),
    case("io_uring set up", "", "python3 -c \"import ctypes; b=ctypes.create_string_buffer(120); print(ctypes.CDLL(None).syscall(425,4,b)>0)\"", ""),
    case("opened through io_uring", URING, "./u; ls made", "c made"),
    case("go build (signals interrupt its calls)", "cat >m.go <<X\npackage main\nimport \"os\"\nfunc main(){for i:=0;i<300;i++{go os.ReadFile(\"m.go\")};os.WriteFile(\"out\",nil,0644)}\nX", "GOFLAGS=-mod=mod go build -o m m.go && ./m", "r m.go,c m,c out"),
    case("same confinement", "", "cat /proc/self/attr/current; grep -E 'NoNewPrivs|CapEff' /proc/self/status; id -u", ""),
    case("another process does it (systemd)", "", "systemd-run --user --quiet --wait touch \"$PWD/by-systemd\"; ls by-systemd", "c by-systemd"),
];

fn sh(cmd: &str, dir: &Path) {
    let ok = Command::new("/usr/bin/bash").args(["-c", cmd]).current_dir(dir).status().unwrap();
    assert!(ok.success(), "setup failed: {cmd}");
}

pub fn suite(root: &Path, modes: &[&str]) {
    let modes: Vec<Mode> = if modes.is_empty() { vec![Mode::Strace, Mode::Notify, Mode::NotifyNoRing] } else { modes.iter().map(|m| Mode::parse(m).expect("mode")).collect() };
    let mut good = vec![0; modes.len()];
    for c in CASES {
        let mut base = None;
        println!("\n{}", c.name);
        for (i, mode) in std::iter::once(Mode::Plain).chain(modes.iter().copied()).enumerate() {
            let dir = root.join("case");
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let dir = dir.canonicalize().unwrap();
            sh(c.setup, &dir);
            let r = run(mode, c.cmd, &dir, c.timeout);
            // Process ids differ under a tracer.
            let how = (r.status.clone(), r.stopped, r.out.replace(|c: char| c.is_ascii_digit(), ""));
            if mode == Mode::Plain { println!("  {:<10} {} · stopped {} · {:.0?}", "plain", r.status, r.stopped, r.wall); base = Some(how); continue; }
            let same = base.as_ref() == Some(&how);
            let all = r.log.result();
            let mut got = BTreeMap::new();
            for (p, w) in &all {
                if let Ok(rel) = p.strip_prefix(&dir) { got.insert(rel.display().to_string(), *w); }
            }
            let bad = if c.want == "D200" {
                let n = got.values().filter(|w| **w == What::Deleted).count();
                if n == 200 && got.len() == 200 { vec![] } else { vec![format!("{n} deleted of {} listed, not 200", got.len())] }
            } else { compare(c.want, &got, &dir) };
            let mut notes = bad.clone();
            if !same { notes.push(format!("BEHAVES DIFFERENTLY: {} · stopped {}{}", how.0, how.1, if base.as_ref().unwrap().2 != how.2 { format!(" · other output: {:?}", r.out.chars().take(90).collect::<String>()) } else { String::new() })); }
            if r.log.uring { notes.push("(says io_uring)".into()); }
            if r.log.blind > 0 { notes.push(format!("({} paths unread)", r.log.blind)); }
            let ok = bad.is_empty() && same;
            good[i - 1] += ok as usize;
            let outside = all.keys().filter(|p| !p.starts_with(&dir)).count();
            let sys = all.keys().filter(|p| system(p)).count();
            println!("  {:<10} {} · {:.0?} · {} events, {sys} system files, {} other · {}", mode.name(), if ok { "ok" } else { "NO" }, r.wall, r.log.events, outside - sys, notes.join("; "));
        }
    }
    println!("\nof {}: {}", CASES.len(), modes.iter().zip(good).map(|(m, g)| format!("{} {g}", m.name())).collect::<Vec<_>>().join(", "));
}

fn compare(want: &str, got: &BTreeMap<String, What>, dir: &Path) -> Vec<String> {
    let want: BTreeMap<String, char> = want.split(',').filter(|s| !s.is_empty()).map(|s| (s[2..].to_string(), s.chars().next().unwrap())).collect();
    let mut bad = Vec::new();
    for (p, k) in &want {
        let ok = match (k, got.get(p)) {
            ('r', Some(What::Read)) | ('c', Some(What::Created)) | ('m', Some(What::Changed)) | ('d', Some(What::Deleted)) | ('s', Some(What::Same)) => true,
            // Without a look beforehand these can't be told apart: not held against strace here.
            ('c' | 'm' | 's', Some(What::Wrote)) => true,
            _ => false,
        };
        if !ok { bad.push(format!("{p:?} is {k}, got {:?}", got.get(p))); }
    }
    for (p, w) in got {
        if !want.contains_key(p) && !dir.join(p).is_dir() { bad.push(format!("{p:?} not expected: {w:?}")); }
    }
    bad
}

pub fn bench(dir: &Path, n: usize, cmd: &str) {
    for mode in [Mode::Plain, Mode::Strace, Mode::Notify] {
        let mut t = Vec::new();
        let mut last = None;
        for _ in 0..n { let r = run(mode, cmd, dir, 600.0); t.push(r.wall.as_secs_f64() * 1e3); last = Some(r); }
        t.sort_by(f64::total_cmp);
        let r = last.unwrap();
        let all = r.log.result();
        println!("{:<8} median {:>8.1} ms  min {:>8.1}  max {:>8.1} · {} · {} events, {} system, {} other files", mode.name(), t[n / 2], t[0], t[n - 1], r.status, r.log.events,
            all.keys().filter(|p| system(p)).count(), all.keys().filter(|p| !system(p)).count());
    }
}
