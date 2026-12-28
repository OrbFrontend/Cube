//! Input methods. One such as Pinyin gets the keys Cube sends too, and makes
//! something else of them: "hello world" became 合理咯我人类的 (opensky 5ebdc70).
//! So Fcitx or IBus is off while Cube types, and on again after.

use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use zbus::connection::Builder;
use zbus::{Connection, OwnedVariant, Variant};

use crate::bus;

/// One that hangs mustn't take Cube along.
const ANSWER: Duration = Duration::from_secs(1);
/// The app can still be busy with the last characters.
const REST: Duration = Duration::from_millis(100);

/// IBus calls everything an engine, plain keyboards too. This one takes the
/// keys as they are, and asked for this way the keyboard layout stays.
const PLAIN: &str = "xkb:us::eng";

/// An input method that was on and is off until this is dropped, so also
/// after an error or a stop partway.
pub(crate) struct Off {
    bus: Connection,
    was: Was,
}

enum Was {
    Fcitx,
    Ibus(String),
}

/// Switch the input method off, if one is on. None: nothing to switch, or it
/// can't be asked, and then the keys go out as they always did.
pub(crate) fn off() -> Option<Off> {
    fcitx().or_else(ibus)
}

impl Drop for Off {
    fn drop(&mut self) {
        sleep(REST);
        let _ = match &self.was {
            Was::Fcitx => fcitx_call::<()>(&self.bus, "Activate"),
            Was::Ibus(engine) => use_engine(&self.bus, engine),
        };
    }
}

fn connect(to: Builder<'_>) -> Option<Connection> {
    zbus::block_on(to.method_timeout(ANSWER).build()).ok()
}

fn fcitx_call<R: serde::de::DeserializeOwned + zbus::Type>(bus: &Connection, method: &str) -> Result<R, String> {
    bus::call(bus, "org.fcitx.Fcitx5", "/controller", "org.fcitx.Fcitx.Controller1", method, &())
}

fn fcitx() -> Option<Off> {
    const ON: i32 = 2; // 1: off, 0: closed
    if !bus::has_owner("org.fcitx.Fcitx5") {
        return None;
    }
    let bus = connect(Builder::session())?;
    if fcitx_call::<i32>(&bus, "State").ok()? != ON {
        return None;
    }
    // Made first: one that answers too late is switched back too.
    let off = Off { bus, was: Was::Fcitx };
    let _ = fcitx_call::<()>(&off.bus, "Deactivate");
    Some(off)
}

fn use_engine(bus: &Connection, name: &str) -> Result<(), String> {
    bus::call(bus, "org.freedesktop.IBus", "/org/freedesktop/IBus", "org.freedesktop.IBus", "SetGlobalEngine", &(name,))
}

fn ibus() -> Option<Off> {
    // IBus has a bus of its own; without IBus this says "(null)" or isn't there.
    let said = Command::new("ibus").arg("address").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let address = String::from_utf8(said.stdout).ok()?;
    let address = address.trim();
    if !address.starts_with("unix:") {
        return None;
    }
    let bus = connect(Builder::address(address))?;
    let now: OwnedVariant = bus::get_prop(&bus, "org.freedesktop.IBus", "/org/freedesktop/IBus", "org.freedesktop.IBus", "GlobalEngine").ok()?;
    let engine = engine_name(&now).filter(|e| !e.starts_with("xkb:"))?;
    let off = Off { bus, was: Was::Ibus(engine) };
    let _ = use_engine(&off.bus, PLAIN);
    Some(off)
}

/// The name in IBus's description of an engine: ("IBusEngineDesc", {…}, name, …).
fn engine_name(v: &Variant<'_>) -> Option<String> {
    match v {
        Variant::Variant(inner) => engine_name(inner),
        Variant::Structure(s) => match s.fields().get(2)? {
            Variant::Str(name) if !name.is_empty() => Some(name.to_string()),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn reads_the_engine_from_its_description() {
        let none = HashMap::<String, Variant<'_>>::new();
        let engine = |name: &'static str| Variant::from(("IBusEngineDesc", none.clone(), name, "Pinyin"));
        assert_eq!(engine_name(&engine("libpinyin")).as_deref(), Some("libpinyin"));
        assert_eq!(engine_name(&Variant::Variant(Box::new(engine("xkb:de::ger")))).as_deref(), Some("xkb:de::ger"));
        assert_eq!(engine_name(&engine("")), None);
        assert_eq!(engine_name(&Variant::from("libpinyin")), None);
    }
}
