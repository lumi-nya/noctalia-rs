//! Pointer and keyboard injection into the private session.
//!
//! The private compositor exposes the wlroots virtual pointer and virtual
//! keyboard protocols, so a step drives the real shell the way a person does:
//! `zwlr_virtual_pointer_v1` for clicks and `zwp_virtual_keyboard_v1` for typing
//! and keys. The plugin and the shell run their real code paths.

use std::fmt::Write as _;
use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread::sleep;
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

type BoxError = Box<dyn std::error::Error>;

/// How long the shell gets to pick up an injected keymap.
const KEYMAP_SETTLE: Duration = Duration::from_millis(150);
/// How long the shell gets between two injected keys.
const KEY_GAP: Duration = Duration::from_millis(20);
/// How long the shell gets to react to a moving pointer.
const HOVER_SETTLE: Duration = Duration::from_millis(60);
/// How long a pressed button stays down.
const PRESS_HOLD: Duration = Duration::from_millis(40);
/// Evdev key code the harness assigns to the first injected keysym.
const FIRST_KEY: u32 = 2;
/// Evdev code of the left shift key. Pressing it arms the keymap without text.
const SHIFT: u32 = 42;
/// `XKB_KEYMAP_FORMAT_TEXT_V1`.
const KEYMAP_TEXT: u32 = 1;

/// One pointer button.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Button {
    /// Left button, `BTN_LEFT`.
    Left,
    /// Right button, `BTN_RIGHT`.
    Right,
    /// Middle button, `BTN_MIDDLE`.
    Middle,
}

impl Button {
    /// Reads a button name from a scenario.
    pub fn parse(name: &str) -> Result<Self, BoxError> {
        match name {
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "middle" => Ok(Self::Middle),
            other => Err(format!("{other} is not a pointer button").into()),
        }
    }

    /// The evdev code the protocol carries.
    fn code(self) -> u32 {
        match self {
            Self::Left => 0x110,
            Self::Right => 0x111,
            Self::Middle => 0x112,
        }
    }
}

/// A connection to the private session's Wayland display.
pub struct Session {
    socket: PathBuf,
    size: (u32, u32),
}

impl Session {
    /// Points the injector at one Wayland display socket and its output size.
    #[must_use]
    pub fn new(socket: PathBuf, size: (u32, u32)) -> Self {
        Self { socket, size }
    }

    /// The socket of a display inside a runtime directory.
    #[must_use]
    pub fn socket(runtime: &Path, display: &str) -> PathBuf {
        runtime.join(display)
    }

    /// Clicks `button` at output coordinates.
    ///
    /// # Errors
    /// The display must be reachable and expose a virtual pointer.
    pub fn click(
        &self,
        point: (u32, u32),
        button: Button,
    ) -> Result<(), BoxError> {
        let (x, y) = point;
        let size = self.size;
        if x >= size.0 || y >= size.1 {
            return Err(format!(
                "click ({x},{y}) is outside the {}x{} output",
                size.0, size.1
            )
            .into());
        }
        let mut client = self.connect()?;
        let seat = client.seat()?.clone();
        let manager = client
            .state
            .pointer_manager
            .clone()
            .ok_or("the session has no virtual pointer support")?;
        let pointer = manager.create_virtual_pointer(
            Some(&seat),
            &client.queue.handle(),
            (),
        );
        client.roundtrip()?;
        let now = millis();

        pointer.motion_absolute(now, x.saturating_sub(1), y, size.0, size.1);
        pointer.frame();
        client.roundtrip()?;
        sleep(HOVER_SETTLE);
        pointer.motion_absolute(now, x, y, size.0, size.1);
        pointer.frame();
        client.roundtrip()?;
        sleep(HOVER_SETTLE);

        pointer.button(
            now,
            button.code(),
            wayland_client::protocol::wl_pointer::ButtonState::Pressed,
        );
        pointer.frame();
        client.roundtrip()?;
        sleep(PRESS_HOLD);
        pointer.button(
            now,
            button.code(),
            wayland_client::protocol::wl_pointer::ButtonState::Released,
        );
        pointer.frame();
        client.roundtrip()?;
        sleep(HOVER_SETTLE);
        pointer.destroy();
        Ok(())
    }

    /// Types `text` into the focused widget.
    ///
    /// # Errors
    /// The display must be reachable and expose a virtual keyboard.
    pub fn type_text(&self, text: &str) -> Result<(), BoxError> {
        let (keymap, codes) = keymap_for_text(text);
        self.press(&keymap, &codes)
    }

    /// Presses and releases one key, named as an XKB keysym such as `Return`.
    ///
    /// # Errors
    /// The display must be reachable and expose a virtual keyboard.
    pub fn press_key(&self, name: &str) -> Result<(), BoxError> {
        let (keymap, codes) = keymap_for_keys(&[name.to_owned()]);
        self.press(&keymap, &codes)
    }

    fn press(&self, keymap: &str, codes: &[u32]) -> Result<(), BoxError> {
        let mut client = self.connect()?;
        let seat = client.seat()?.clone();
        let manager = client
            .state
            .keyboard_manager
            .clone()
            .ok_or("the session has no virtual keyboard support")?;
        let keyboard =
            manager.create_virtual_keyboard(&seat, &client.queue.handle(), ());
        let mut file = tempfile::tempfile()?;
        file.write_all(keymap.as_bytes())?;
        let size = u32::try_from(keymap.len())?;
        keyboard.keymap(KEYMAP_TEXT, file.as_fd(), size);
        client.roundtrip()?;
        sleep(KEYMAP_SETTLE);

        // A keymap that lands while the shell is mid-key can drop the first
        // event. Shift produces no text, so it absorbs that one.
        keyboard.key(millis(), SHIFT, 1);
        keyboard.key(millis(), SHIFT, 0);
        client.roundtrip()?;
        sleep(KEY_GAP);

        for code in codes {
            keyboard.key(millis(), *code, 1);
            keyboard.key(millis(), *code, 0);
            client.roundtrip()?;
            sleep(KEY_GAP);
        }
        sleep(KEYMAP_SETTLE);
        keyboard.destroy();
        Ok(())
    }

    fn connect(&self) -> Result<Client, BoxError> {
        let stream = UnixStream::connect(&self.socket).map_err(|error| {
            format!(
                "could not reach the Wayland display at {}: {error}",
                self.socket.display()
            )
        })?;
        let connection = Connection::from_socket(stream).map_err(|error| {
            format!("could not open the Wayland display: {error}")
        })?;
        let queue = connection.new_event_queue::<State>();
        connection.display().get_registry(&queue.handle(), ());
        let mut client = Client {
            connection,
            queue,
            state: State::default(),
        };
        client.roundtrip()?;
        Ok(client)
    }
}

struct Client {
    connection: Connection,
    queue: wayland_client::EventQueue<State>,
    state: State,
}

impl Client {
    fn roundtrip(&mut self) -> Result<(), BoxError> {
        self.queue.roundtrip(&mut self.state)?;
        self.connection.flush()?;
        Ok(())
    }

    fn seat(&self) -> Result<&wl_seat::WlSeat, BoxError> {
        self.state
            .seat
            .as_ref()
            .ok_or_else(|| "the session has no seat".into())
    }
}

#[derive(Default)]
struct State {
    seat: Option<wl_seat::WlSeat>,
    pointer_manager: Option<ZwlrVirtualPointerManagerV1>,
    keyboard_manager: Option<ZwpVirtualKeyboardManagerV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_seat" => {
                state.seat =
                    Some(registry.bind(name, version.min(7), queue, ()));
            }
            "zwlr_virtual_pointer_manager_v1" => {
                state.pointer_manager =
                    Some(registry.bind(name, version.min(2), queue, ()));
            }
            "zwp_virtual_keyboard_manager_v1" => {
                state.keyboard_manager =
                    Some(registry.bind(name, version.min(1), queue, ()));
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: <ZwlrVirtualPointerManagerV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerV1,
        _: <ZwlrVirtualPointerV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardManagerV1,
        _: <ZwpVirtualKeyboardManagerV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwpVirtualKeyboardV1,
        _: <ZwpVirtualKeyboardV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// The keymap that types `text`, one keysym per key, and the codes to press.
fn keymap_for_text(text: &str) -> (String, Vec<u32>) {
    let keys = text
        .chars()
        .map(|character| {
            let code = u32::from(character);
            if code < 0x100 {
                format!("0x{code:x}")
            } else {
                format!("0x{:x}", 0x0100_0000 + code)
            }
        })
        .collect::<Vec<_>>();
    keymap_for_keys(&keys)
}

/// The keymap for already written keysyms, and the codes to press.
fn keymap_for_keys(keys: &[String]) -> (String, Vec<u32>) {
    let mut symbols = Vec::new();
    let mut codes = Vec::new();
    for key in keys {
        let index =
            symbols
                .iter()
                .position(|seen| seen == key)
                .unwrap_or_else(|| {
                    symbols.push(key.clone());
                    symbols.len() - 1
                });
        codes.push(FIRST_KEY.saturating_add(u32::try_from(index).unwrap_or(0)));
    }
    let mut keymap =
        String::from("xkb_keymap {\n  xkb_keycodes \"harness\" {\n");
    let _ = writeln!(
        keymap,
        "    minimum = 8;\n    maximum = 255;\n    <K0> = {};",
        FIRST_KEY.saturating_add(8)
    );
    for index in 1..symbols.len() {
        let _ = writeln!(
            keymap,
            "    <K{index}> = {};",
            FIRST_KEY
                .saturating_add(8)
                .saturating_add(u32::try_from(index).unwrap_or(0))
        );
    }
    keymap
        .push_str("  };\n  xkb_types \"harness\" { include \"complete\" };\n");
    keymap.push_str(
        "  xkb_compatibility \"harness\" { include \"complete\" };\n",
    );
    keymap.push_str(
        "  xkb_symbols \"harness\" {\n    name[Group1] = \"harness\";\n",
    );
    for (index, symbol) in symbols.iter().enumerate() {
        let _ = writeln!(keymap, "    key <K{index}> {{ [ {symbol} ] }};");
    }
    keymap.push_str("  };\n};\n");
    (keymap, codes)
}

/// Milliseconds on the monotonic clock the input events carry.
fn millis() -> u32 {
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed().as_millis();
    u32::try_from(elapsed % u128::from(u32::MAX)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{Button, keymap_for_keys, keymap_for_text};

    #[test]
    fn text_keymap_reuses_one_key_per_character() {
        let (keymap, codes) = keymap_for_text("5mm");
        assert_eq!(codes, vec![2, 3, 3]);
        assert!(keymap.contains("key <K0> { [ 0x35 ] };"), "{keymap}");
        assert!(keymap.contains("key <K1> { [ 0x6d ] };"), "{keymap}");
        assert_eq!(keymap.matches("    key <K").count(), 2, "{keymap}");
    }

    #[test]
    fn key_keymap_carries_keysym_names() {
        let (keymap, codes) = keymap_for_keys(&["Return".to_owned()]);
        assert_eq!(codes, vec![2]);
        assert!(keymap.contains("key <K0> { [ Return ] };"), "{keymap}");
    }

    #[test]
    fn non_latin_text_uses_the_unicode_keysym_range() {
        let (keymap, _) = keymap_for_text("日");
        assert!(keymap.contains("key <K0> { [ 0x10065e5 ] };"), "{keymap}");
    }

    #[test]
    fn buttons_parse_by_name() {
        assert_eq!(Button::parse("left").expect("left"), Button::Left);
        assert_eq!(Button::parse("right").expect("right"), Button::Right);
        assert_eq!(Button::parse("middle").expect("middle"), Button::Middle);
        assert!(Button::parse("side").is_err());
    }
}
