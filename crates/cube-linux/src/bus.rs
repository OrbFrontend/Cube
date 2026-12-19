//! D-Bus plumbing shared by the other modules: one session-bus connection
//! for the life of the process (portal sessions and the KWin callback object
//! are tied to it), and a typed call helper.

use std::sync::OnceLock;

use serde::de::DeserializeOwned;
use zbus::blocking::Connection;
use zbus::zvariant::DynamicType;

/// The session bus, connected on first use.
pub fn session() -> Result<&'static Connection, String> {
    static SESSION: OnceLock<Result<Connection, String>> = OnceLock::new();
    SESSION.get_or_init(|| Connection::session().map_err(|e| format!("session bus: {e}"))).as_ref().map_err(Clone::clone)
}

/// The system bus (logind), connected on first use.
pub fn system() -> Result<&'static Connection, String> {
    static SYSTEM: OnceLock<Result<Connection, String>> = OnceLock::new();
    SYSTEM.get_or_init(|| Connection::system().map_err(|e| format!("system bus: {e}"))).as_ref().map_err(Clone::clone)
}

/// Call a method and deserialize its reply body.
pub fn call<B, R>(conn: &Connection, dest: &str, path: &str, iface: &str, method: &str, body: &B) -> Result<R, String>
where
    B: serde::Serialize + DynamicType,
    R: DeserializeOwned + zbus::zvariant::Type,
{
    let msg = conn
        .call_method(Some(dest), path, Some(iface), method, body)
        .map_err(|e| format!("{iface}.{method}: {e}"))?;
    msg.body().deserialize::<R>().map_err(|e| format!("{iface}.{method} reply: {e}"))
}

/// Read one property.
pub fn get_prop<R>(conn: &Connection, dest: &str, path: &str, iface: &str, name: &str) -> Result<R, String>
where
    R: TryFrom<zbus::zvariant::OwnedValue>,
    <R as TryFrom<zbus::zvariant::OwnedValue>>::Error: std::fmt::Display,
{
    let v: zbus::zvariant::OwnedValue = call(conn, dest, path, "org.freedesktop.DBus.Properties", "Get", &(iface, name))?;
    R::try_from(v).map_err(|e| format!("{iface}.{name}: {e}"))
}

/// Does some program own `name` on the session bus?
pub fn has_owner(name: &str) -> bool {
    session().is_ok_and(|c| call::<_, bool>(c, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner", &(name,)).unwrap_or(false))
}
