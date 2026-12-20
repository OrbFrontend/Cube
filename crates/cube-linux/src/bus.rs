//! D-Bus plumbing shared by the other modules: one session-bus connection
//! for the life of the process (portal sessions and the KWin callback object
//! are tied to it), a typed call helper, and signal subscriptions.
//!
//! zbus is async only; each helper here runs one call in `zbus::block_on`.
//! Between calls, zbus's runtime keeps the connections going on a helper
//! thread, so served objects answer while no thread is inside `block_on`.
//! These helpers block, so never call them from inside a `zbus::block_on`
//! future (zbus panics on the nested call): read what such a future needs
//! before it starts.

use std::num::NonZeroUsize;
use std::sync::OnceLock;

use futures_lite::StreamExt;
use serde::de::DeserializeOwned;
use zbus::{Connection, DynamicType, MatchRule, Message, MessageStream, OwnedVariant};

/// The session bus, connected on first use.
pub fn session() -> Result<&'static Connection, String> {
    static SESSION: OnceLock<Result<Connection, String>> = OnceLock::new();
    SESSION.get_or_init(|| zbus::block_on(Connection::session()).map_err(|e| format!("session bus: {e}"))).as_ref().map_err(Clone::clone)
}

/// The system bus (logind), connected on first use.
pub fn system() -> Result<&'static Connection, String> {
    static SYSTEM: OnceLock<Result<Connection, String>> = OnceLock::new();
    SYSTEM.get_or_init(|| zbus::block_on(Connection::system()).map_err(|e| format!("system bus: {e}"))).as_ref().map_err(Clone::clone)
}

/// Call a method and deserialize its reply body.
pub fn call<B, R>(conn: &Connection, dest: &str, path: &str, iface: &str, method: &str, body: &B) -> Result<R, String>
where
    B: serde::Serialize + DynamicType,
    R: DeserializeOwned + zbus::Type,
{
    let msg = zbus::block_on(conn.call_method(Some(dest), path, Some(iface), method, body)).map_err(|e| format!("{iface}.{method}: {e}"))?;
    msg.body().deserialize::<R>().map_err(|e| format!("{iface}.{method} reply: {e}"))
}

/// Read one property.
pub fn get_prop<R>(conn: &Connection, dest: &str, path: &str, iface: &str, name: &str) -> Result<R, String>
where
    R: TryFrom<OwnedVariant>,
    <R as TryFrom<OwnedVariant>>::Error: std::fmt::Display,
{
    let v: OwnedVariant = call(conn, dest, path, "org.freedesktop.DBus.Properties", "Get", &(iface, name))?;
    R::try_from(v).map_err(|e| format!("{iface}.{name}: {e}"))
}

/// Does some program own `name` on the session bus?
pub fn has_owner(name: &str) -> bool {
    session().is_ok_and(|c| call::<_, bool>(c, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner", &(name,)).unwrap_or(false))
}

/// The signals `rule` matches, from now on, keeping up to `queue` unread.
/// Subscribed when this returns, so nothing sent after is missed.
pub fn signals(conn: &Connection, rule: zbus::match_rule::Builder<'_>, queue: usize) -> Result<Signals, String> {
    let rule = rule.build().map_err(|e| format!("match rule: {e}"))?;
    let stream = zbus::block_on(MessageStream::for_match_rule(rule, conn, NonZeroUsize::new(queue))).map_err(|e| format!("subscribe: {e}"))?;
    Ok(Signals(stream))
}

/// A signal subscription, read one blocking message at a time.
pub struct Signals(MessageStream);

impl Iterator for Signals {
    type Item = zbus::Result<Message>;

    fn next(&mut self) -> Option<Self::Item> {
        zbus::block_on(self.0.next())
    }
}

/// A match rule for signals of `iface.member`.
pub fn signal_rule<'a>(iface: &'a str, member: &'a str) -> zbus::match_rule::Builder<'a> {
    MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(iface).member(member)
}
