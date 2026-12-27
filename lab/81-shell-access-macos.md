# 81 · Shell access on macOS

2026-12-27, on macOS 27.2.1 (arm64, SIP on). Question: can `sandbox-exec` hold commands to the same plan as bubblewrap does on Linux ([lab 80](80-shell-access.md), SANDBOX.md), for at most 10 ms more, and does it hold against commands that try to get out? Apple calls the program deprecated and doesn't document its rules, so everything below was tried, with decoys, not read.

## Time

Same measurement as in lab 80: release build, 200 runs each, started in this repository, with a real home folder (395 points in the plan).

| Median (p90) | `true` | `git status --short` | `echo $RANDOM > FILE` |
|---|---|---|---|
| Everything on Allow, as before | 13.8 ms (15.2) | 28.4 ms (29.3) | 14.1 ms (17.3) |
| Everything on Ask | **20.1 ms (21.7)** | **35.6 ms (36.5)** | **20.5 ms (22.6)** |
| The same, and may ask about hosts | 20.2 ms (20.9) | 36.2 ms (37.3) | 21.0 ms (21.8) |

- **The sandbox costs 6 to 7 ms**, 1.8 of them for the plan.
- **Each rule is compiled at every start.** The first version cost 17 ms more, not 6: one rule for each of 190 links that were readable anyway, and one for the way to each open folder. Many paths in one rule cost next to nothing.

## What gets around a rule, and what doesn't

The kernel looks at the path a file really has. A symbolic link, `/System/Volumes/Data/...`, `/.vol/DEVICE/INODE`, another letter case and the other Unicode form all led to a refusal. So did a hard link to a closed file. These did get out, and are closed now:

- **Moving a folder.** A rule stays with its path. `mv sub sub2` left `sub/AGENTS.md` free to change, and so did moving the whole work folder into another one that was open. Now `file-write-unlink` is denied for each folder from a closed path up to the one that is open. `renamex_np`, which swaps two folders, is held by the same rule.
- **Other processes' environment.** `(deny default)` doesn't cover it. A command could read that of any program of yours, and so Cube's model keys, with one `sysctl`. `(deny process-info*)` with an exception for the command's own closes it. With `desktop`, which allows by default, `kern.procargs` has to be denied as well: the kernel is content with either. A program of Apple's as the victim shows nothing, as the system hides those: the first test did, and looked fine.
- **The certificate service.** With no network, but `trustd` open, a command that had only the leaf of `incomplete-chain.badssl.com` got the whole chain checked, and `trustd`'s log showed it on the network. The log doesn't name the address. I take it to be the one in the certificate, where the missing link is. Anyone can make a certificate, so that would be a way to send data. It is open only with `network *`.

launchd was tried with a real job as the control: `bootstrap`, `submit`, `kickstart` and `setenv` are all refused.

## What programs need

- **Their own home and temporary folder.** Git stops if it may not read `~/.gitconfig`, but goes on if there is none. So `HOME` is a folder of links. zsh keeps here-documents in `/tmp` whatever `TMPDIR` says: `TMPPREFIX`.
- **Not to be told where your temporary folder is.** Programs ask the system (`confstr`) before they look at `TMPDIR`. Without `dirhelper` and `opendirectoryd.membership` they get no answer and use `TMPDIR`. With them, Apple's git complained at each start that it couldn't write its cache.
- **Certificates without `trustd`.** `/etc/ssl/cert.pem` lacks some of the system's roots: `curl https://example.com` failed. Cube writes the system's roots to a file once and names it in `CURL_CA_BUNDLE`, `SSL_CERT_FILE`, `GIT_SSL_CAINFO` and `CARGO_HTTP_CAINFO`. Apple's `python3` still fails for some hosts, and Go asks only the service.

By hand, with the real home folder: C, Swift and Go compiled and ran, and `git`, `node`, `npm`, `uv`, `brew --version`, `sqlite3`, `python3` with several processes, `man`, a terminal by `script`, and offline `cargo test -p cube-frame` worked. Cube's settings, `~/.ssh`, the keychains, documents and shell history were closed, by `~` and by their real path. `github.com` approved and `example.com` not gave 200 and a refusal (`real_hosts`).

## What stays different from Linux

- **localhost** is the computer's, and rules can't tell the command's own servers from yours. A test suite that listens there needs `network *`. This is the one most likely to be noticed.
- `ps`, `sudo` and `crontab` don't start: they run as root.
- Names in your home, hidden files too, can be listed by the real path, with their size. Not what is in them.
- What a command tried isn't recorded, so the "Blocked by" line is a guess from the errors.
- While a command with a network by host runs, any program on this computer can use its port, to reach the same hosts.

## Not tried

- Intel Macs, and macOS before 27.
- A day of ordinary work with a model, counting prompts.
