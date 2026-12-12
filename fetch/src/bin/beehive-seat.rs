//! A keyboard and a mouse for a desktop that has none.
//!
//! Each account's sway runs headless, so its seat has no input devices, and a
//! Roblox client connecting to it is told there is no keyboard and no pointer.
//! Games read that: Bee Swarm's control script finds no way to move and its
//! start-up stops. This client creates one virtual keyboard and one virtual
//! pointer on the seat and then waits, so the desktop looks like every other.
//! It never sends input; the macro's input goes into the game through Cordial.

use std::io::{Seek, Write};
use std::os::fd::AsFd;

use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

#[derive(Default)]
struct Globals {
    seat: Option<wl_seat::WlSeat>,
    keyboards: Option<ZwpVirtualKeyboardManagerV1>,
    pointers: Option<ZwlrVirtualPointerManagerV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
    fn event(
        g: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, .. } = event {
            match interface.as_str() {
                "wl_seat" if g.seat.is_none() => g.seat = Some(registry.bind(name, 1, qh, ())),
                "zwp_virtual_keyboard_manager_v1" => g.keyboards = Some(registry.bind(name, 1, qh, ())),
                "zwlr_virtual_pointer_manager_v1" => g.pointers = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

wayland_client::delegate_noop!(Globals: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(Globals: ZwpVirtualKeyboardManagerV1);
wayland_client::delegate_noop!(Globals: ZwpVirtualKeyboardV1);
wayland_client::delegate_noop!(Globals: ZwlrVirtualPointerManagerV1);
wayland_client::delegate_noop!(Globals: ZwlrVirtualPointerV1);

/// A US keymap, compiled by xkbcommon from the system's layout data.
fn us_keymap() -> Result<String, String> {
    let context = xkbcommon::xkb::Context::new(xkbcommon::xkb::CONTEXT_NO_FLAGS);
    let keymap = xkbcommon::xkb::Keymap::new_from_names(
        &context,
        "evdev",
        "pc105",
        "us",
        "",
        None,
        xkbcommon::xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
    .ok_or("xkbcommon could not compile a US keymap")?;
    Ok(keymap.get_as_string(xkbcommon::xkb::KEYMAP_FORMAT_TEXT_V1))
}

fn run() -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland desktop: {e}"))?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut g = Globals::default();
    queue.roundtrip(&mut g).map_err(|e| e.to_string())?;

    let seat = g.seat.clone().ok_or("the desktop has no seat")?;
    let keyboards = g.keyboards.clone().ok_or("the desktop offers no virtual keyboards")?;
    let pointers = g.pointers.clone().ok_or("the desktop offers no virtual pointers")?;

    let keyboard = keyboards.create_virtual_keyboard(&seat, &qh, ());
    let text = us_keymap()?;
    let mut file = tempfile().map_err(|e| format!("no file for the keymap: {e}"))?;
    file.write_all(text.as_bytes()).and_then(|()| file.write_all(b"\0")).map_err(|e| e.to_string())?;
    file.rewind().map_err(|e| e.to_string())?;
    // 1 = WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1
    let size = u32::try_from(text.len() + 1).map_err(|_| "the keymap is too big")?;
    keyboard.keymap(1, file.as_fd(), size);
    let _pointer = pointers.create_virtual_pointer(Some(&seat), &qh, ());
    queue.roundtrip(&mut g).map_err(|e| e.to_string())?;
    println!("beehive-seat: a keyboard and a pointer are on the seat");

    // Stay connected: the devices live as long as this client does.
    loop {
        queue.blocking_dispatch(&mut g).map_err(|e| format!("the desktop went away: {e}"))?;
    }
}

/// An unlinked file in `$XDG_RUNTIME_DIR`, which the compositor reads the keymap from.
fn tempfile() -> std::io::Result<std::fs::File> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let path = dir.join(format!("beehive-seat-keymap-{}", std::process::id()));
    let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("beehive-seat: {e}");
        std::process::exit(1);
    }
}
