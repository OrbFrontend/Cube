//! What a shell command may reach, as cube-core decides it (`access`) and a
//! platform carries it out (`sandbox`). A `Plan` says what is at each path, as
//! the command sees it; what it doesn't name isn't there. The same plan
//! answers for Cube's own reads (`Plan::find`), so that both follow one rule.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// What a command can be allowed, each on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Privilege {
    /// Changing files outside the work folder.
    Write,
    /// Changing the work folder's `.git`.
    Git,
    /// Reading the user's files outside the work folder.
    Read,
    Network,
    /// D-Bus, the display, audio, agents, Docker, systemd.
    Desktop,
    /// Environment variables that aren't on the short list.
    Env,
}

impl Privilege {
    pub const ALL: [Self; 6] = [Self::Write, Self::Git, Self::Read, Self::Network, Self::Desktop, Self::Env];
}

/// For each privilege, whether commands are held to it here, or why not.
pub type Limits = [(Privilege, Result<(), &'static str>); 6];

/// The same answer for all of them.
pub fn all(limit: Result<(), &'static str>) -> Limits {
    Privilege::ALL.map(|p| (p, limit))
}

/// What a command finds at a path, and under it until the next point.
#[derive(Clone, Debug, PartialEq)]
pub enum Point {
    /// This file or folder of the machine's.
    Real { at: PathBuf, write: bool },
    /// The same, but what the command changes goes to `changes`.
    Over { at: PathBuf, changes: PathBuf, scratch: PathBuf },
    /// A folder on the way to another point. It holds nothing else.
    Way,
    /// There by name: opening it fails with "Permission denied".
    Shut { dir: bool },
    /// A link, and where it leads.
    Link(PathBuf),
}

/// Where a path of the command's leads.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// To this path on the machine.
    Open { at: PathBuf, write: bool },
    /// To something of the sandbox's own: `/proc`, `/dev`, a folder on the way.
    Own,
    /// Nowhere the command may go.
    Shut,
}

/// How a command reaches the network.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Net {
    /// Not at all.
    #[default]
    Off,
    /// Only through a socket of Cube's, on this port of its own loopback. Where
    /// the loopback is everyone's (macOS), the platform takes a free port
    /// instead, and names that one in the environment.
    Door(u16),
    /// As the user does.
    On,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub points: BTreeMap<PathBuf, Point>,
    /// Points in places that a command could change meanwhile, or that you
    /// agreed to: what is mounted there has to be what was looked at.
    pub held: BTreeSet<PathBuf>,
    /// All of its environment.
    pub env: Vec<(OsString, OsString)>,
    pub net: Net,
    /// A folder no command can reach, to keep what every command's sandbox has
    /// in common.
    pub frames: Option<PathBuf>,
    /// Whether it may use the desktop: the display's and the sound's devices,
    /// and sockets that have no path.
    pub desktop: bool,
    /// The folder that stands for home where nothing can be put in another's
    /// place (macOS). The links and folders `points` has in it are the
    /// platform's to make. None: home is where it always is.
    pub home: Option<PathBuf>,
    /// Folders whose Unix sockets it may use without `desktop`, and those whose
    /// sockets it may never use, where that is a matter of its own (macOS).
    /// Elsewhere, what it finds it can connect to.
    pub sockets: Vec<PathBuf>,
    pub no_sockets: Vec<PathBuf>,
}

/// Links followed for one path, as many as Linux does.
const LINKS: usize = 40;

impl Plan {
    /// The deepest point `path` is at or under.
    fn point(&self, path: &Path) -> Option<(&Path, &Point)> {
        path.ancestors().find_map(|a| self.points.get_key_value(a)).map(|(p, point)| (p.as_path(), point))
    }

    /// What is at `path`, which has no links in it.
    pub fn at(&self, path: &Path) -> Place {
        if ["/proc", "/dev"].iter().any(|d| path.starts_with(d)) {
            return Place::Own;
        }
        let Some((top, point)) = self.point(path) else { return Place::Shut };
        match point {
            Point::Real { at, write } => {
                let rest = path.strip_prefix(top).expect("it is under it");
                // Joining nothing would end in a slash, which a file can't have.
                Place::Open { at: if rest.as_os_str().is_empty() { at.clone() } else { at.join(rest) }, write: *write }
            }
            Point::Over { .. } => Place::Own,
            Point::Way if top == path => Place::Own,
            Point::Way | Point::Shut { .. } | Point::Link(_) => Place::Shut,
        }
    }

    /// Where `path`, which is absolute, leads the command: the path without
    /// links and dots, and what is there. A link at its end is followed only
    /// if `follow`. A link leads where the command would get, not where it
    /// leads outside.
    pub fn find(&self, path: &Path, follow: bool) -> (PathBuf, Place) {
        let mut out = PathBuf::from("/");
        let mut rest: VecDeque<OsString> = names(path).collect();
        let mut links = 0;
        while let Some(name) = rest.pop_front() {
            if name == ".." {
                out.pop();
                continue;
            }
            let next = out.join(&name);
            let to = if follow || !rest.is_empty() { self.link(&next) } else { None };
            match to {
                Some(_) if links == LINKS => return (next, Place::Shut),
                Some(to) => {
                    links += 1;
                    if to.is_absolute() {
                        out = PathBuf::from("/");
                    }
                    for name in names(&to).collect::<Vec<_>>().into_iter().rev() {
                        rest.push_front(name);
                    }
                }
                None => out = next,
            }
        }
        let place = self.at(&out);
        (out, place)
    }

    /// Where the link at `path` leads, if there is one.
    fn link(&self, path: &Path) -> Option<PathBuf> {
        match self.points.get(path) {
            Some(Point::Link(to)) => return Some(to.clone()),
            Some(_) => return None,
            None => {}
        }
        match self.at(path) {
            Place::Open { at, .. } => std::fs::read_link(at).ok(),
            _ => None,
        }
    }
}

/// The names in a path, `..` included.
fn names(path: &Path) -> impl Iterator<Item = OsString> + '_ {
    path.components().filter_map(|c| match c {
        Component::Normal(n) => Some(n.to_os_string()),
        Component::ParentDir => Some("..".into()),
        _ => None,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_path_leads_where_the_command_would_get() {
        let dir = std::env::temp_dir().join(format!("cube-plan-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        for (to, name) in [("/secret", "out"), ("b", "in"), ("/work/a", "back"), ("loop", "loop"), ("../../..", "up")] {
            let _ = std::os::unix::fs::symlink(to, dir.join("a").join(name));
        }
        let mut plan = Plan::default();
        plan.points.insert("/".into(), Point::Way);
        plan.points.insert("/work".into(), Point::Real { at: dir.clone(), write: true });
        plan.points.insert("/work/a/b".into(), Point::Real { at: dir.join("a/b"), write: false });
        plan.points.insert("/secret".into(), Point::Shut { dir: true });
        plan.points.insert("/short".into(), Point::Link("work/a".into()));
        let find = |p: &str| plan.find(Path::new(p), true);
        let open = |p: &str, write| (PathBuf::from("/work").join(p), Place::Open { at: dir.join(p), write });
        assert_eq!(find("/work/a/f"), open("a/f", true));
        assert_eq!(find("/short/in/./f"), open("a/b/f", false));
        assert_eq!(find("/work/a/back/x/../f"), open("a/f", true));
        assert_eq!(find("/work/a/out/key"), ("/secret/key".into(), Place::Shut), "a link out leads to what is shut");
        assert_eq!(find("/work/a/up/secret/key").1, Place::Shut);
        assert_eq!(find("/work/a/loop").1, Place::Shut);
        assert_eq!((find("/").1, find("/proc/self/fd").1, find("/etc/x").1), (Place::Own, Place::Own, Place::Shut));
        assert_eq!(plan.find(Path::new("/work/a/out"), false), open("a/out", true), "the link itself");
        let _ = std::fs::remove_dir_all(dir);
    }
}
